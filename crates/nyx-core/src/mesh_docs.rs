//! Encrypted mesh sync helpers for `SOUL.md` and `USER.md`.
//!
//! Only `SOUL.md` (assistant voice/persona) and `USER.md` (user profile) are
//! allowlisted here under `ItemKind::MemoryDoc` (`doc:` prefix).
//!
//! `MEMORY.md` is intentionally excluded from `ItemKind::MemoryDoc` to avoid
//! two competing copies: durable learned facts already sync through the AMR
//! CRDT (`amr/nodes/`), and project `MEMORY.md` files are workspace-local.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::amr::AmrStore;
use crate::hub_sync::{MemoryDocSyncRecord, SyncConflictCopy, SyncHlc};
use crate::mesh_chat::sha256_bytes;
use crate::mesh_sync::MeshError;
use crate::sync_conflicts;

/// Strict allowlist of synced memory document filenames under `{config_dir}/memory/`.
pub const SYNCED_MEMORY_DOCS: [&str; 2] = ["SOUL.md", "USER.md"];

/// Sync state file under `{config_dir}`.
pub const MEMORY_DOCS_STATE_FILE: &str = "mesh-memory-docs.json";

/// Encrypted conflict-copy folder under `{config_dir}/memory/`.
pub const CONFLICTS_DIR: &str = ".sync-conflicts";

/// Maximum size accepted for a synced memory document (matches editor cap: 1 MiB).
pub const MAX_MEMORY_DOC_BYTES: u64 = 1024 * 1024;

const CONFLICT_AAD_PREFIX: &str = "nyx-memory-doc-conflict:";

static MEMORY_DOC_LOCK: Mutex<()> = Mutex::new(());

/// Whether `name` is one of the strictly allowlisted synced memory documents.
pub fn is_allowed_memory_doc(name: &str) -> bool {
    SYNCED_MEMORY_DOCS.contains(&name)
}

/// Canonical path to `{config_dir}/memory/{name}` for allowlisted doc names.
pub fn memory_doc_path(config_dir: &Path, name: &str) -> Option<PathBuf> {
    if !is_allowed_memory_doc(name) {
        return None;
    }
    Some(config_dir.join("memory").join(name))
}

fn state_path(config_dir: &Path) -> PathBuf {
    config_dir.join(MEMORY_DOCS_STATE_FILE)
}

fn conflicts_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("memory").join(CONFLICTS_DIR)
}

/// Whether `memory_writes` is enabled in `{config_dir}/app.json`.
/// Missing, unreadable, or non-boolean values default to `true` (matching `nyx-agent`).
pub fn memory_writes_enabled_in(config_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(config_dir.join("app.json")) else {
        return true;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return true;
    };
    v.get("memory_writes")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

/// Strip OS user-home prefixes (`/Users/<name>/...`, `/home/<name>/...`,
/// `C:\Users\<name>\...`, `C:/Users/<name>/...`) from outbound text.
fn redact_os_home_paths(input: &str) -> String {
    let mut out = input.to_string();
    for prefix in ["/Users/", "/home/"] {
        out = replace_home_segment(&out, prefix, '/');
    }
    out = replace_windows_users_path(&out);
    out
}

fn replace_home_segment(input: &str, prefix: &str, sep: char) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(prefix) {
        // Ensure we start at a path boundary (not mid-identifier like "foo/home/bar").
        let preceded_by_ident = idx > 0
            && rest[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
        if preceded_by_ident {
            out.push_str(&rest[..idx + prefix.len()]);
            rest = &rest[idx + prefix.len()..];
            continue;
        }
        out.push_str(&rest[..idx]);
        let after = &rest[idx + prefix.len()..];
        let seg_len = after
            .find(|c: char| {
                c == sep || c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | ',' | ';')
            })
            .unwrap_or(after.len());
        if seg_len == 0 {
            out.push_str(prefix);
            rest = after;
            continue;
        }
        out.push_str(prefix);
        out.push_str("user");
        rest = &after[seg_len..];
    }
    out.push_str(rest);
    out
}

fn replace_windows_users_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 9 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && matches!(bytes[i + 2], b'\\' | b'/')
            && bytes[i + 3..].len() >= 6
            && bytes[i + 3..i + 8].eq_ignore_ascii_case(b"Users")
            && matches!(bytes[i + 8], b'\\' | b'/')
        {
            let sep = bytes[i + 8] as char;
            out.push_str(&input[i..i + 9]);
            let after = &input[i + 9..];
            let seg_len = after
                .find(|c: char| {
                    matches!(c, '\\' | '/')
                        || c.is_whitespace()
                        || matches!(c, '"' | '\'' | ')' | ']' | ',' | ';')
                })
                .unwrap_or(after.len());
            if seg_len > 0 {
                out.push_str("user");
                i += 9 + seg_len;
                let _ = sep;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Sanitize an outbound copy of `SOUL.md` or `USER.md`.
/// Strips local config paths, OS home paths, `mesh_` tokens, and secrets.
/// Local originals on disk are never modified.
pub fn sanitize_memory_doc_outbound(raw: &str, config_dir: &Path) -> String {
    let base = crate::mesh_chat::sanitize_sync_text(raw, config_dir);
    let paths_clean = redact_os_home_paths(&base);
    let shared = crate::redact::redact_for_share(&paths_clean);
    crate::mesh_chat::redact_mesh_tokens(&shared)
}

/// True when `content` is an untouched fresh-install default or empty template.
/// Untouched defaults must never overwrite a peer's customized document.
pub fn is_default_memory_doc(name: &str, content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.is_empty() || crate::onboard_identity::is_seed(content) {
        return true;
    }
    if name == "USER.md" && trimmed.starts_with(crate::amr::USER_MD_HEAD) {
        let has_fact = content.lines().any(|line| {
            let l = line.trim();
            l.starts_with("- ") && l.len() > 2
        });
        return !has_fact;
    }
    false
}

/// Encrypted metadata for one saved conflict copy of a memory document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocConflictRecord {
    pub doc_name: String,
    pub file_name: String,
    pub hlc: SyncHlc,
    pub content_hash: String,
    pub sealed: bool,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocSyncState {
    #[serde(default)]
    last_local_hash: String,
    #[serde(default)]
    rev_hash: String,
    #[serde(default)]
    hlc: SyncHlc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_rev: Option<String>,
    #[serde(default)]
    is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tombstone: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deferred: Option<MemoryDocSyncRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MemoryDocsState {
    #[serde(default)]
    docs: BTreeMap<String, DocSyncState>,
    #[serde(default)]
    conflicts: Vec<DocConflictRecord>,
}

fn read_state(config_dir: &Path) -> Result<MemoryDocsState, String> {
    match fs::read_to_string(state_path(config_dir)) {
        Ok(raw) if raw.trim().is_empty() => Ok(MemoryDocsState::default()),
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("{MEMORY_DOCS_STATE_FILE}: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(MemoryDocsState::default()),
        Err(e) => Err(format!("{MEMORY_DOCS_STATE_FILE}: {e}")),
    }
}

fn write_state(config_dir: &Path, state: &MemoryDocsState) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&state_path(config_dir), &body)
}

fn next_hlc(prev: Option<&SyncHlc>, now_ms: u64, device_id: &str) -> SyncHlc {
    let prev_wall = prev.map_or(0, |h| h.physical_ms);
    let wall_ms = now_ms.max(prev_wall);
    let logical = if wall_ms == prev_wall {
        prev.map_or(0, |h| h.logical.saturating_add(1))
    } else {
        0
    };
    SyncHlc {
        physical_ms: wall_ms,
        logical,
        node_id: device_id.to_string(),
    }
}

fn advance_hlc_past(a: &SyncHlc, b: &SyncHlc, now_ms: u64, device_id: &str) -> SyncHlc {
    let max_prev = if a >= b { a } else { b };
    next_hlc(Some(max_prev), now_ms, device_id)
}

/// Safely read a local memory doc if it is a regular file (never a symlink) under the cap.
fn read_local_doc(path: &Path) -> Result<Option<String>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > MAX_MEMORY_DOC_BYTES {
        return Ok(None);
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|e| e.to_string())
}

fn write_local_doc_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    crate::work_file::write_private_atomic(path, content.as_bytes())
}

fn safe_device_segment(id: &str) -> String {
    let clean: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(40)
        .collect();
    if clean.is_empty() {
        "peer".to_string()
    } else {
        clean
    }
}

fn conflict_aad(doc_name: &str, file_name: &str) -> String {
    format!("{CONFLICT_AAD_PREFIX}{doc_name}:{file_name}")
}

fn save_conflict_copy(
    store: &AmrStore,
    config_dir: &Path,
    state: &mut MemoryDocsState,
    doc_name: &str,
    content: &str,
    hlc: &SyncHlc,
    now_ms: u64,
) -> Result<DocConflictRecord, MeshError> {
    let hash = sha256_bytes(content.as_bytes());
    let dev = safe_device_segment(&hlc.node_id);
    let file_name = format!("{doc_name}.{}.{}.{dev}.conflict", hlc.physical_ms, hlc.logical);
    let dir = conflicts_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|e| MeshError::Failed(e.to_string()))?;
    let aad = conflict_aad(doc_name, &file_name);
    let (stored, sealed) = store.seal_optional(&aad, content).map_err(|e| match e {
        crate::amr::AmrError::Paused(why) => MeshError::Locked(why),
        other => MeshError::Failed(other.to_string()),
    })?;
    let path = dir.join(&file_name);
    crate::work_file::write_private_atomic(&path, stored.as_bytes()).map_err(MeshError::Failed)?;
    let rec = DocConflictRecord {
        doc_name: doc_name.to_string(),
        file_name,
        hlc: hlc.clone(),
        content_hash: hash,
        sealed,
        created_at_ms: now_ms,
    };
    state.conflicts.push(rec.clone());
    Ok(rec)
}

/// Offer the losing side of a collision between two hand-written documents
/// for review. Defaults and two generated USER.md views need no review.
fn offer_review(
    config_dir: &Path,
    doc_name: &str,
    kept: &str,
    lost: &str,
    lost_hlc: &SyncHlc,
    now_ms: u64,
) {
    let generated =
        |t: &str| doc_name == "USER.md" && t.trim().starts_with(crate::amr::USER_MD_HEAD);
    if is_default_memory_doc(doc_name, kept)
        || is_default_memory_doc(doc_name, lost)
        || (generated(kept) && generated(lost))
    {
        return;
    }
    let kept = sanitize_memory_doc_outbound(kept, config_dir);
    let lost = sanitize_memory_doc_outbound(lost, config_dir);
    if kept == lost {
        return;
    }
    let lost_hash = sync_conflicts::body_hash(&lost);
    let id = sync_conflicts::stable_conflict_id(
        "memory_doc",
        doc_name,
        &sync_conflicts::body_hash(&kept),
        &lost_hash,
    );
    let _ = sync_conflicts::record_version_history(
        config_dir,
        "memory_doc",
        doc_name,
        &lost,
        &lost_hash,
        &lost_hlc.node_id,
        now_ms,
    );
    let _ = sync_conflicts::record_conflict_copy(
        config_dir,
        SyncConflictCopy {
            conflict_id: id,
            kind: "memory_doc".into(),
            item_id: doc_name.into(),
            title: doc_name.into(),
            other_body: lost,
            other_hash: lost_hash,
            other_device: lost_hlc.node_id.clone(),
            other_updated_ms: lost_hlc.physical_ms,
            other_hlc: Some(lost_hlc.clone()),
            ..SyncConflictCopy::default()
        },
    );
}

/// A conflict copy fit to cross between computers: `None` for raw routine
/// copies and for memory copies while memory sync is off.
pub(crate) fn shareable_conflict(
    config_dir: &Path,
    mut copy: SyncConflictCopy,
    memory_on: bool,
) -> Option<SyncConflictCopy> {
    match copy.kind.as_str() {
        "routine" => None,
        "memory_doc" => {
            if !memory_on || !is_allowed_memory_doc(&copy.item_id) {
                return None;
            }
            let clean = sanitize_memory_doc_outbound(&copy.other_body, config_dir);
            if clean != copy.other_body {
                copy.other_hash = sync_conflicts::body_hash(&clean);
                copy.other_body = clean;
            }
            Some(copy)
        }
        _ => Some(copy),
    }
}

/// List recorded conflict copies for `doc_name` (or all synced docs when `None`).
pub fn list_conflict_copies(config_dir: &Path, doc_name: Option<&str>) -> Vec<DocConflictRecord> {
    let _guard = MEMORY_DOC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_state(config_dir)
        .map(|st| {
            st.conflicts
                .into_iter()
                .filter(|c| doc_name.is_none_or(|want| c.doc_name == want))
                .collect()
        })
        .unwrap_or_default()
}

/// Decrypt and read one saved conflict copy using `store`'s sealer.
pub fn read_conflict_copy(
    store: &AmrStore,
    config_dir: &Path,
    record: &DocConflictRecord,
) -> Result<String, MeshError> {
    let path = conflicts_dir(config_dir).join(&record.file_name);
    let stored = fs::read_to_string(&path).map_err(|e| MeshError::Failed(e.to_string()))?;
    let aad = conflict_aad(&record.doc_name, &record.file_name);
    store
        .open_optional(&aad, &stored, record.sealed)
        .map_err(|e| match e {
            crate::amr::AmrError::Paused(why) => MeshError::Locked(why),
            other => MeshError::Failed(other.to_string()),
        })
}

/// Scan allowlisted `SOUL.md` and `USER.md` for outbound mesh export.
/// Missing files never emit a tombstone unless explicitly tombstoned via
/// [`tombstone_memory_doc`]. Local files are never modified.
pub fn scan_live_memory_docs(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
) -> Result<BTreeMap<String, MemoryDocSyncRecord>, String> {
    let _guard = MEMORY_DOC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_state(config_dir)?;
    let mut dirty = false;
    let mut out = BTreeMap::new();

    for name in SYNCED_MEMORY_DOCS {
        let Some(path) = memory_doc_path(config_dir, name) else {
            continue;
        };
        let local_raw = read_local_doc(&path)?;
        match local_raw {
            Some(raw) => {
                let raw_hash = sha256_bytes(raw.as_bytes());
                let sanitized = sanitize_memory_doc_outbound(&raw, config_dir);
                let content_hash = sha256_bytes(sanitized.as_bytes());
                let is_default = is_default_memory_doc(name, &raw);
                let entry = state.docs.entry(name.to_string()).or_default();
                if entry.last_local_hash != raw_hash || entry.tombstone.is_some() {
                    let prev_rev = if !entry.rev_hash.is_empty() && entry.tombstone.is_none() {
                        Some(entry.rev_hash.clone())
                    } else {
                        None
                    };
                    let prev_hlc = (!entry.hlc.node_id.is_empty()).then_some(&entry.hlc);
                    let hlc = next_hlc(prev_hlc, now_ms, device_id);
                    entry.last_local_hash = raw_hash;
                    entry.rev_hash = content_hash.clone();
                    entry.hlc = hlc;
                    entry.parent_rev = prev_rev;
                    entry.is_default = is_default;
                    entry.tombstone = None;
                    dirty = true;
                }
                out.insert(
                    name.to_string(),
                    MemoryDocSyncRecord {
                        name: name.to_string(),
                        content: sanitized,
                        content_hash: entry.rev_hash.clone(),
                        hlc: entry.hlc.clone(),
                        parent_rev: entry.parent_rev.clone(),
                        is_default: entry.is_default,
                        deleted: false,
                        deleted_at_ms: 0,
                    },
                );
            }
            None => {
                // Only an explicit tombstone deletes on peers; a missing file on
                // first startup or migration must not propagate a deletion.
                if let Some(tomb_hlc) = state.docs.get(name).and_then(|d| d.tombstone.clone()) {
                    out.insert(
                        name.to_string(),
                        MemoryDocSyncRecord {
                            name: name.to_string(),
                            content: String::new(),
                            content_hash: String::new(),
                            hlc: tomb_hlc.clone(),
                            parent_rev: None,
                            is_default: false,
                            deleted: true,
                            deleted_at_ms: tomb_hlc.physical_ms,
                        },
                    );
                }
            }
        }
    }

    if dirty {
        write_state(config_dir, &state)?;
    }
    Ok(out)
}

/// Explicitly delete an allowlisted memory document and record a tombstone HLC
/// so the deletion propagates across paired devices.
pub fn tombstone_memory_doc(
    config_dir: &Path,
    name: &str,
    device_id: &str,
    now_ms: u64,
) -> Result<MemoryDocSyncRecord, String> {
    let Some(path) = memory_doc_path(config_dir, name) else {
        return Err(format!("Cannot tombstone unsupported memory doc: {name}"));
    };
    let _guard = MEMORY_DOC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_state(config_dir)?;
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let entry = state.docs.entry(name.to_string()).or_default();
    let prev_hlc = (!entry.hlc.node_id.is_empty()).then_some(&entry.hlc);
    let hlc = next_hlc(prev_hlc, now_ms, device_id);
    entry.last_local_hash.clear();
    entry.rev_hash.clear();
    entry.parent_rev = None;
    entry.is_default = false;
    entry.hlc = hlc.clone();
    entry.tombstone = Some(hlc.clone());
    entry.deferred = None;
    write_state(config_dir, &state)?;
    Ok(MemoryDocSyncRecord {
        name: name.to_string(),
        content: String::new(),
        content_hash: String::new(),
        hlc,
        parent_rev: None,
        is_default: false,
        deleted: true,
        deleted_at_ms: now_ms,
    })
}

/// Outcome of applying one incoming [`MemoryDocSyncRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocApplyOutcome {
    Unchanged,
    Applied,
    Deleted,
    Conflict { winner_changed: bool },
    Deferred,
}

/// Apply one incoming `SOUL.md` or `USER.md` record against local disk state.
/// Re-reads the file under `MEMORY_DOC_LOCK` so concurrent local edits are
/// preserved rather than silently overwritten.
pub fn apply_memory_doc(
    store: &AmrStore,
    config_dir: &Path,
    rec: &MemoryDocSyncRecord,
    local_device_id: &str,
    now_ms: u64,
) -> Result<DocApplyOutcome, MeshError> {
    let Some(path) = memory_doc_path(config_dir, &rec.name) else {
        return Ok(DocApplyOutcome::Unchanged);
    };
    let _guard = MEMORY_DOC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = read_state(config_dir).map_err(MeshError::Failed)?;

    if !store.memory_writes() || !memory_writes_enabled_in(config_dir) {
        let entry = state.docs.entry(rec.name.clone()).or_default();
        let replace = entry
            .deferred
            .as_ref()
            .is_none_or(|prev| rec.hlc >= prev.hlc);
        if replace {
            entry.deferred = Some(rec.clone());
            write_state(config_dir, &state).map_err(MeshError::Failed)?;
        }
        return Ok(DocApplyOutcome::Deferred);
    }

    // Re-read the local file right before merging to catch concurrent editor saves.
    let local_raw = read_local_doc(&path).map_err(MeshError::Failed)?;
    let entry = state.docs.entry(rec.name.clone()).or_default();
    if let Some(ref raw) = local_raw {
        let raw_hash = sha256_bytes(raw.as_bytes());
        if entry.last_local_hash != raw_hash {
            let sanitized_local = sanitize_memory_doc_outbound(raw, config_dir);
            let local_content_hash = sha256_bytes(sanitized_local.as_bytes());
            let prev_rev = if !entry.rev_hash.is_empty() && entry.tombstone.is_none() {
                Some(entry.rev_hash.clone())
            } else {
                None
            };
            let prev_hlc = (!entry.hlc.node_id.is_empty()).then_some(&entry.hlc);
            entry.hlc = next_hlc(prev_hlc, now_ms, local_device_id);
            entry.last_local_hash = raw_hash;
            entry.rev_hash = local_content_hash;
            entry.parent_rev = prev_rev;
            entry.is_default = is_default_memory_doc(&rec.name, raw);
            entry.tombstone = None;
        }
    }

    if rec.deleted {
        if let Some(ref existing_tomb) = entry.tombstone
            && existing_tomb >= &rec.hlc
        {
            return Ok(DocApplyOutcome::Unchanged);
        }
        if local_raw.is_some() && !entry.is_default && entry.hlc > rec.hlc {
            return Ok(DocApplyOutcome::Unchanged);
        }
        let existed = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(MeshError::Failed(e.to_string())),
        };
        entry.last_local_hash.clear();
        entry.rev_hash.clear();
        entry.parent_rev = None;
        entry.is_default = false;
        entry.hlc = rec.hlc.clone();
        entry.tombstone = Some(rec.hlc.clone());
        entry.deferred = None;
        write_state(config_dir, &state).map_err(MeshError::Failed)?;
        return Ok(if existed {
            DocApplyOutcome::Deleted
        } else {
            DocApplyOutcome::Unchanged
        });
    }

    // Ignore stale live records superseded by an explicit tombstone.
    if let Some(ref tomb_hlc) = entry.tombstone
        && tomb_hlc >= &rec.hlc
    {
        return Ok(DocApplyOutcome::Unchanged);
    }

    let incoming_hash = if rec.content_hash.is_empty() {
        sha256_bytes(rec.content.as_bytes())
    } else {
        rec.content_hash.clone()
    };

    // Fresh-install default protection: an untouched default never overwrites a customized doc.
    if rec.is_default && local_raw.is_some() && !entry.is_default {
        return Ok(DocApplyOutcome::Unchanged);
    }

    let accept_remote_direct = match &local_raw {
        None => true,
        Some(_) if entry.is_default && !rec.is_default => true,
        Some(raw) => {
            if raw == &rec.content || entry.rev_hash == incoming_hash {
                if rec.hlc > entry.hlc {
                    entry.hlc = rec.hlc.clone();
                    entry.deferred = None;
                    write_state(config_dir, &state).map_err(MeshError::Failed)?;
                }
                return Ok(DocApplyOutcome::Unchanged);
            }
            if rec.parent_rev.as_deref() == Some(entry.rev_hash.as_str()) {
                true
            } else if entry.parent_rev.as_deref() == Some(incoming_hash.as_str()) {
                return Ok(DocApplyOutcome::Unchanged);
            } else {
                false
            }
        }
    };

    if accept_remote_direct {
        write_local_doc_atomic(&path, &rec.content).map_err(MeshError::Failed)?;
        entry.last_local_hash = sha256_bytes(rec.content.as_bytes());
        entry.rev_hash = incoming_hash;
        entry.parent_rev = rec.parent_rev.clone();
        entry.hlc = rec.hlc.clone();
        entry.is_default = rec.is_default;
        entry.tombstone = None;
        entry.deferred = None;
        write_state(config_dir, &state).map_err(MeshError::Failed)?;
        return Ok(DocApplyOutcome::Applied);
    }

    // Concurrent edit: neither causally follows the other and contents differ.
    // Keep the deterministic HLC winner active and preserve the losing version encrypted at rest.
    let local_text = local_raw.unwrap_or_default();
    let local_hlc = entry.hlc.clone();
    let local_is_winner = local_hlc >= rec.hlc;
    let doc_name = rec.name.clone();
    if local_is_winner {
        offer_review(
            config_dir,
            &doc_name,
            &local_text,
            &rec.content,
            &rec.hlc,
            now_ms,
        );
        let remote_hlc = rec.hlc.clone();
        let remote_content = rec.content.clone();
        let merged_hlc = advance_hlc_past(&local_hlc, &remote_hlc, now_ms, local_device_id);
        let entry = state.docs.entry(doc_name.clone()).or_default();
        entry.hlc = merged_hlc;
        // The peer holding the losing text takes this one without a second conflict.
        entry.parent_rev = Some(incoming_hash);
        entry.deferred = None;
        save_conflict_copy(
            store,
            config_dir,
            &mut state,
            &doc_name,
            &remote_content,
            &remote_hlc,
            now_ms,
        )?;
        write_state(config_dir, &state).map_err(MeshError::Failed)?;
        Ok(DocApplyOutcome::Conflict {
            winner_changed: false,
        })
    } else {
        write_local_doc_atomic(&path, &rec.content).map_err(MeshError::Failed)?;
        offer_review(
            config_dir,
            &doc_name,
            &rec.content,
            &local_text,
            &local_hlc,
            now_ms,
        );
        let entry = state.docs.entry(doc_name.clone()).or_default();
        entry.last_local_hash = sha256_bytes(rec.content.as_bytes());
        entry.rev_hash = incoming_hash;
        entry.parent_rev = rec.parent_rev.clone();
        entry.hlc = rec.hlc.clone();
        entry.is_default = rec.is_default;
        entry.tombstone = None;
        entry.deferred = None;
        save_conflict_copy(
            store,
            config_dir,
            &mut state,
            &doc_name,
            &local_text,
            &local_hlc,
            now_ms,
        )?;
        write_state(config_dir, &state).map_err(MeshError::Failed)?;
        Ok(DocApplyOutcome::Conflict {
            winner_changed: true,
        })
    }
}

/// Apply any incoming memory doc writes that were deferred while `memory_writes = false`.
pub fn apply_deferred_memory_docs(
    store: &AmrStore,
    config_dir: &Path,
    local_device_id: &str,
    now_ms: u64,
) -> Result<Vec<(MemoryDocSyncRecord, DocApplyOutcome)>, MeshError> {
    if !store.memory_writes() || !memory_writes_enabled_in(config_dir) {
        return Ok(Vec::new());
    }
    let pending: Vec<MemoryDocSyncRecord> = {
        let _guard = MEMORY_DOC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let state = read_state(config_dir).map_err(MeshError::Failed)?;
        state
            .docs
            .values()
            .filter_map(|d| d.deferred.clone())
            .collect()
    };
    let mut results = Vec::new();
    for rec in pending {
        let outcome = apply_memory_doc(store, config_dir, &rec, local_device_id, now_ms)?;
        results.push((rec, outcome));
    }
    Ok(results)
}

/// True when `name` has a deferred incoming write waiting on `memory_writes = true`.
pub fn has_deferred_memory_doc(config_dir: &Path, name: &str) -> bool {
    let _guard = MEMORY_DOC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_state(config_dir)
        .ok()
        .and_then(|st| {
            st.docs
                .get(name)
                .and_then(|d| d.deferred.as_ref())
                .map(|_| true)
        })
        .unwrap_or(false)
}
