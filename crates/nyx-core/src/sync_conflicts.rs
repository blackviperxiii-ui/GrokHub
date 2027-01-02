//! Conflict copy persistence, local version history (10 versions / 30 days),
//! deterministic conflict IDs, and single-click resolution (`Keep this` /
//! `Keep other` / `Keep both`) for editable synced items.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::amr::AmrStore;
use crate::hub_sync::{SyncConflictCopy, SyncHlc, VersionVector};

/// Persisted conflict copies file under `{config_dir}`.
pub const CONFLICTS_FILE: &str = "sync-conflicts.json";

/// Persisted local version history file under `{config_dir}`.
pub const VERSION_HISTORY_FILE: &str = "sync-version-history.json";

/// Maximum number of saved local versions kept per item.
pub const MAX_VERSIONS_PER_ITEM: usize = 10;

/// Maximum retention for local version history (30 days).
pub const VERSION_HISTORY_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;

static CONFLICTS_LOCK: Mutex<()> = Mutex::new(());
static HISTORY_LOCK: Mutex<()> = Mutex::new(());

/// User's choice when resolving an inline `"2 versions"` conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictChoice {
    KeepThis,
    KeepOther,
    KeepBoth,
}

impl ConflictChoice {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "keep_this" | "keepthis" | "this" => Some(Self::KeepThis),
            "keep_other" | "keepother" | "other" => Some(Self::KeepOther),
            "keep_both" | "keepboth" | "both" => Some(Self::KeepBoth),
            _ => None,
        }
    }
}

/// One saved local version snapshot kept for rollback/inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionHistoryEntry {
    pub kind: String,
    pub item_id: String,
    pub body: String,
    pub content_hash: String,
    pub source_device: String,
    pub saved_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConflictStore {
    #[serde(default)]
    conflicts: BTreeMap<String, SyncConflictCopy>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionHistoryStore {
    #[serde(default)]
    items: BTreeMap<String, Vec<VersionHistoryEntry>>,
}

fn conflicts_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CONFLICTS_FILE)
}

fn history_path(config_dir: &Path) -> PathBuf {
    config_dir.join(VERSION_HISTORY_FILE)
}

fn item_history_key(kind: &str, item_id: &str) -> String {
    format!("{kind}:{item_id}")
}

/// Canonical SHA-256 hex digest of a body string.
pub fn body_hash(body: &str) -> String {
    hex::encode(Sha256::digest(body.as_bytes()))
}

/// Order-independent deterministic conflict ID so both peers compute the exact
/// same identifier for the same colliding pair of edits.
pub fn stable_conflict_id(kind: &str, item_id: &str, hash_a: &str, hash_b: &str) -> String {
    let (lo, hi) = if hash_a <= hash_b {
        (hash_a, hash_b)
    } else {
        (hash_b, hash_a)
    };
    let mut h = Sha256::new();
    h.update(b"nyx:sync-conflict:v1:");
    h.update(kind.as_bytes());
    h.update(b":");
    h.update(item_id.as_bytes());
    h.update(b":");
    h.update(lo.as_bytes());
    h.update(b":");
    h.update(hi.as_bytes());
    hex::encode(&h.finalize()[..8])
}

fn read_store(config_dir: &Path) -> ConflictStore {
    match fs::read_to_string(conflicts_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => serde_json::from_str(&raw).unwrap_or_default(),
        _ => ConflictStore::default(),
    }
}

fn write_store(config_dir: &Path, store: &ConflictStore) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&conflicts_path(config_dir), &body)
}

fn read_history(config_dir: &Path) -> VersionHistoryStore {
    match fs::read_to_string(history_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => serde_json::from_str(&raw).unwrap_or_default(),
        _ => VersionHistoryStore::default(),
    }
}

fn write_history(config_dir: &Path, store: &VersionHistoryStore) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&history_path(config_dir), &body)
}

/// Extract 64-char lowercase SHA-256 hex blob references embedded in text.
pub fn extract_blob_refs(body: &str) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for token in body.split(|c: char| !c.is_ascii_hexdigit()) {
        if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            let lower = token.to_ascii_lowercase();
            if crate::mesh_chat::valid_sha256_hex(&lower) {
                refs.insert(lower);
            }
        }
    }
    refs.into_iter().collect()
}

/// Return all blob SHA-256 hashes referenced by unresolved conflict copies.
pub fn referenced_conflict_blob_hashes(config_dir: &Path) -> BTreeSet<String> {
    let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let store = read_store(config_dir);
    let mut out = BTreeSet::new();
    for copy in store.conflicts.values() {
        if copy.resolved {
            continue;
        }
        for sha in &copy.blob_refs {
            let lower = sha.to_ascii_lowercase();
            if crate::mesh_chat::valid_sha256_hex(&lower) {
                out.insert(lower);
            }
        }
        for sha in extract_blob_refs(&copy.other_body) {
            out.insert(sha);
        }
    }
    out
}

/// Insert or merge a local conflict copy. Returns `true` if a new unresolved
/// conflict was created.
pub fn record_conflict_copy(config_dir: &Path, mut copy: SyncConflictCopy) -> Result<bool, String> {
    if copy.conflict_id.trim().is_empty() {
        return Err("conflict_id is required".into());
    }
    if copy.blob_refs.is_empty() {
        copy.blob_refs = extract_blob_refs(&copy.other_body);
    }
    let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = read_store(config_dir);
    if let Some(existing) = store.conflicts.get_mut(&copy.conflict_id) {
        let mut changed = false;
        if let Some(vv) = &copy.other_vv {
            let merged = existing.other_vv.get_or_insert_with(VersionVector::default);
            if *merged != *vv {
                merged.merge(vv);
                changed = true;
            }
        }
        if copy.resolved && !existing.resolved {
            existing.resolved = true;
            existing.resolved_hlc = copy.resolved_hlc;
            existing.resolved_vv = copy.resolved_vv;
            changed = true;
        }
        if changed {
            write_store(config_dir, &store)?;
        }
        return Ok(false);
    }
    let created = !copy.resolved;
    store.conflicts.insert(copy.conflict_id.clone(), copy);
    write_store(config_dir, &store)?;
    Ok(created)
}

/// Merge a conflict copy received from a peer. Resolved dominates unresolved;
/// concurrent resolutions converge deterministically by HLC.
/// Returns `(created_unresolved, became_resolved)`.
pub fn merge_remote_conflict_copy(
    config_dir: &Path,
    mut remote: SyncConflictCopy,
) -> Result<(bool, bool), String> {
    if remote.conflict_id.trim().is_empty() {
        return Ok((false, false));
    }
    if remote.blob_refs.is_empty() {
        remote.blob_refs = extract_blob_refs(&remote.other_body);
    }
    let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = read_store(config_dir);
    if let Some(existing) = store.conflicts.get_mut(&remote.conflict_id) {
        let mut changed = false;
        let mut became_resolved = false;
        if let Some(rvv) = &remote.other_vv {
            let slot = existing.other_vv.get_or_insert_with(VersionVector::default);
            let before = slot.clone();
            slot.merge(rvv);
            changed |= *slot != before;
        }
        if remote.resolved {
            if !existing.resolved {
                existing.resolved = true;
                existing.resolved_hlc = remote.resolved_hlc.clone();
                existing.resolved_vv = remote.resolved_vv.clone();
                changed = true;
                became_resolved = true;
            } else {
                let win = match (&remote.resolved_hlc, &existing.resolved_hlc) {
                    (Some(r), Some(l)) => r > l,
                    (Some(_), None) => true,
                    _ => false,
                };
                if win {
                    existing.resolved_hlc = remote.resolved_hlc.clone();
                    changed = true;
                }
                if let Some(rvv) = &remote.resolved_vv {
                    let slot = existing
                        .resolved_vv
                        .get_or_insert_with(VersionVector::default);
                    let before = slot.clone();
                    slot.merge(rvv);
                    changed |= *slot != before;
                }
            }
        }
        for sha in &remote.blob_refs {
            if !existing.blob_refs.contains(sha) {
                existing.blob_refs.push(sha.clone());
                changed = true;
            }
        }
        if changed {
            write_store(config_dir, &store)?;
        }
        return Ok((false, became_resolved));
    }
    let created = !remote.resolved;
    store.conflicts.insert(remote.conflict_id.clone(), remote);
    write_store(config_dir, &store)?;
    Ok((created, false))
}

/// Mark a conflict resolved after observing a resolution edit from a peer.
pub fn mark_conflict_resolved_remote(
    config_dir: &Path,
    conflict_id: &str,
    resolved_hlc: Option<SyncHlc>,
    resolved_vv: Option<VersionVector>,
) -> Result<bool, String> {
    let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = read_store(config_dir);
    let Some(entry) = store.conflicts.get_mut(conflict_id) else {
        return Ok(false);
    };
    let newly_resolved = !entry.resolved;
    entry.resolved = true;
    let take_hlc = match (&resolved_hlc, &entry.resolved_hlc) {
        (Some(r), Some(l)) => r > l,
        (Some(_), None) => true,
        _ => false,
    };
    if take_hlc {
        entry.resolved_hlc = resolved_hlc;
    }
    if let Some(vv) = resolved_vv {
        let slot = entry.resolved_vv.get_or_insert_with(VersionVector::default);
        slot.merge(&vv);
    }
    write_store(config_dir, &store)?;
    Ok(newly_resolved)
}

/// Return all unresolved conflict copies sorted newest-first.
pub fn list_unresolved_conflicts(config_dir: &Path) -> Vec<SyncConflictCopy> {
    let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let store = read_store(config_dir);
    let mut out: Vec<SyncConflictCopy> = store
        .conflicts
        .into_values()
        .filter(|c| !c.resolved)
        .collect();
    out.sort_by(|a, b| {
        b.other_updated_ms
            .cmp(&a.other_updated_ms)
            .then_with(|| a.conflict_id.cmp(&b.conflict_id))
    });
    out
}

/// UI-only view of an unresolved conflict copy paired with the current local
/// item body. Never persisted to disk or sent over the cross-device sync wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncConflictView {
    #[serde(flatten)]
    pub copy: SyncConflictCopy,
    pub current_body: String,
}

/// Return all unresolved conflict copies sorted newest-first, enriched with the
/// current local item body for side-by-side UI comparison. Read-only: never
/// mutates the conflict store or persists `current_body`.
pub fn list_unresolved_conflicts_with_current(
    config_dir: &Path,
    store: &AmrStore,
) -> Vec<SyncConflictView> {
    list_unresolved_conflicts(config_dir)
        .into_iter()
        .map(|copy| {
            let current_body = read_current_item_body(config_dir, store, &copy.kind, &copy.item_id);
            SyncConflictView { copy, current_body }
        })
        .collect()
}

/// Return all conflict copies (resolved and unresolved) for sync export.
pub fn list_all_conflicts(config_dir: &Path) -> Vec<SyncConflictCopy> {
    let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_store(config_dir).conflicts.into_values().collect()
}

/// Record one local version snapshot, keeping at most 10 versions and 30 days.
pub fn record_version_history(
    config_dir: &Path,
    kind: &str,
    item_id: &str,
    body: &str,
    content_hash: &str,
    source_device: &str,
    now_ms: u64,
) -> Result<(), String> {
    let _guard = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = read_history(config_dir);
    let key = item_history_key(kind, item_id);
    let cutoff = now_ms.saturating_sub(VERSION_HISTORY_MAX_AGE_MS);
    let list = store.items.entry(key).or_default();
    if list
        .last()
        .is_some_and(|last| last.content_hash == content_hash)
    {
        return Ok(());
    }
    list.push(VersionHistoryEntry {
        kind: kind.to_string(),
        item_id: item_id.to_string(),
        body: body.to_string(),
        content_hash: content_hash.to_string(),
        source_device: source_device.to_string(),
        saved_at_ms: now_ms,
    });
    list.retain(|e| e.saved_at_ms >= cutoff);
    if list.len() > MAX_VERSIONS_PER_ITEM {
        let drop_n = list.len() - MAX_VERSIONS_PER_ITEM;
        list.drain(0..drop_n);
    }
    write_history(config_dir, &store)
}

/// Read saved version history for one item, newest-first.
pub fn list_version_history(
    config_dir: &Path,
    kind: &str,
    item_id: &str,
) -> Vec<VersionHistoryEntry> {
    let _guard = HISTORY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let store = read_history(config_dir);
    let mut out = store
        .items
        .get(&item_history_key(kind, item_id))
        .cloned()
        .unwrap_or_default();
    out.reverse();
    out
}

fn memory_doc_path(config_dir: &Path, item_id: &str) -> Option<PathBuf> {
    match item_id {
        "SOUL.md" | "USER.md" | "MEMORY.md" => Some(config_dir.join("memory").join(item_id)),
        _ => None,
    }
}

fn read_current_item_body(
    config_dir: &Path,
    store: &AmrStore,
    kind: &str,
    item_id: &str,
) -> String {
    match kind {
        "skill" => {
            let p = config_dir
                .join("skills")
                .join(crate::skill::skill_dir_name(item_id))
                .join("SKILL.md");
            fs::read_to_string(p).unwrap_or_default()
        }
        "amr_node" => store
            .load_live()
            .nodes
            .into_iter()
            .find(|n| n.id == item_id)
            .map(|n| n.to_markdown())
            .unwrap_or_default(),
        "memory_doc" => memory_doc_path(config_dir, item_id)
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default(),
        "workboard_card" => {
            let p = config_dir.join("workboard.json");
            let Ok(raw) = fs::read_to_string(p) else {
                return String::new();
            };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return String::new();
            };
            val.get("items")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter()
                        .find(|c| c.get("id").and_then(|id| id.as_str()) == Some(item_id))
                })
                .and_then(|c| serde_json::to_string_pretty(c).ok())
                .unwrap_or_default()
        }
        "routine" => {
            let p = crate::routine::routines_dir(config_dir)
                .join(item_id)
                .join(crate::routine::FILE);
            fs::read_to_string(p).unwrap_or_default()
        }
        _ => String::new(),
    }
}

fn write_unique_routine_disabled_copy(
    config_dir: &Path,
    base_name: &str,
    body: &str,
) -> Result<String, String> {
    let dir_root = crate::routine::routines_dir(config_dir);
    fs::create_dir_all(&dir_root).map_err(|e| e.to_string())?;
    let mut copy_name = format!("{base_name}-copy");
    let mut idx = 2u32;
    while dir_root.join(&copy_name).exists() {
        copy_name = format!("{base_name}-copy-{idx}");
        idx += 1;
    }
    let copy_dir = dir_root.join(&copy_name);
    fs::create_dir_all(&copy_dir).map_err(|e| e.to_string())?;
    let mut parsed: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("invalid routine JSON: {e}"))?;
    if let Some(obj) = parsed.as_object_mut() {
        obj.insert("name".into(), serde_json::Value::String(copy_name.clone()));
    }
    let text = serde_json::to_vec_pretty(&parsed).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&copy_dir.join(crate::routine::FILE), &text)?;

    // Mark the copy disabled (`off: true`) in `routines/state.json`.
    let state_path = dir_root.join("state.json");
    let mut state_val: serde_json::Value = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({ "routines": {} }));
    if !state_val.is_object() {
        state_val = serde_json::json!({ "routines": {} });
    }
    let routines_obj = state_val
        .as_object_mut()
        .ok_or_else(|| "invalid routine state".to_string())?
        .entry("routines")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(map) = routines_obj.as_object_mut() {
        let entry = map
            .entry(copy_name.clone())
            .or_insert_with(|| serde_json::json!({}));
        if let Some(eobj) = entry.as_object_mut() {
            eobj.insert("off".into(), serde_json::Value::Bool(true));
        }
    }
    let state_text = serde_json::to_vec_pretty(&state_val).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&state_path, &state_text)?;
    Ok(copy_name)
}

fn write_unique_skill_copy(
    config_dir: &Path,
    base_name: &str,
    body: &str,
) -> Result<String, String> {
    let root = config_dir.join("skills");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let base = crate::skill::skill_dir_name(base_name);
    let mut copy_name = format!("{base}-copy");
    let mut idx = 2u32;
    while root.join(&copy_name).exists() {
        copy_name = format!("{base}-copy-{idx}");
        idx += 1;
    }
    let dir = root.join(&copy_name);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let updated = if body.contains(&format!("name: {base_name}")) {
        body.replacen(
            &format!("name: {base_name}"),
            &format!("name: {copy_name}"),
            1,
        )
    } else {
        body.to_string()
    };
    crate::work_file::write_private_atomic(&dir.join("SKILL.md"), updated.as_bytes())?;
    Ok(copy_name)
}

fn write_workboard_card_body(
    config_dir: &Path,
    item_id: &str,
    body: &str,
    as_copy: bool,
) -> Result<(), String> {
    let path = config_dir.join("workboard.json");
    let mut doc: serde_json::Value = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({ "items": [] }));
    let mut card: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("invalid workboard card JSON: {e}"))?;
    let arr = doc
        .as_object_mut()
        .ok_or_else(|| "workboard.json must be an object".to_string())?
        .entry("items")
        .or_insert_with(|| serde_json::json!([]));
    let list = arr
        .as_array_mut()
        .ok_or_else(|| "workboard.json items must be an array".to_string())?;
    if as_copy {
        let mut copy_id = format!("{item_id}-copy");
        let mut idx = 2u32;
        while list
            .iter()
            .any(|c| c.get("id").and_then(|v| v.as_str()) == Some(copy_id.as_str()))
        {
            copy_id = format!("{item_id}-copy-{idx}");
            idx += 1;
        }
        if let Some(obj) = card.as_object_mut() {
            obj.insert("id".into(), serde_json::Value::String(copy_id));
            let title = obj
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(item_id)
                .to_string();
            obj.insert(
                "title".into(),
                serde_json::Value::String(format!("{title} (copy)")),
            );
        }
        list.push(card);
    } else if let Some(slot) = list
        .iter_mut()
        .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(item_id))
    {
        *slot = card;
    } else {
        list.push(card);
    }
    let text = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&path, &text)
}

fn write_active_item(
    config_dir: &Path,
    store: &AmrStore,
    kind: &str,
    item_id: &str,
    body: &str,
    now_ms: u64,
) -> Result<(), String> {
    match kind {
        "skill" => {
            let dir = config_dir
                .join("skills")
                .join(crate::skill::skill_dir_name(item_id));
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            crate::work_file::write_private_atomic(&dir.join("SKILL.md"), body.as_bytes())
        }
        "amr_node" => {
            let parsed = crate::amr::Node::from_markdown(body)
                .map_err(|e| format!("invalid AMR node: {e}"))?;
            let draft = crate::amr::NodeDraft {
                id: parsed.id,
                node_type: parsed.node_type,
                created: parsed.created,
                updated: parsed.updated,
                source: parsed.source,
                confidence: parsed.confidence,
                tags: parsed.tags,
                body: parsed.body,
                sensitivity: parsed.sensitivity,
                consent_ref: parsed.consent_ref,
            };
            let meta = crate::amr::ContextMeta {
                why_saved: parsed.why_saved,
                learned: parsed.learned,
                continue_learning: parsed.continue_learning,
                category: parsed.category,
            };
            let _ = now_ms;
            store
                .remember_with_meta(&draft, &parsed.profile, &meta)
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        "memory_doc" => {
            let path = memory_doc_path(config_dir, item_id)
                .ok_or_else(|| format!("unsupported memory doc {item_id}"))?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            crate::work_file::write_private_atomic(&path, body.as_bytes())
        }
        "workboard_card" => write_workboard_card_body(config_dir, item_id, body, false),
        "routine" => {
            let dir = crate::routine::routines_dir(config_dir).join(item_id);
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            crate::work_file::write_private_atomic(&dir.join(crate::routine::FILE), body.as_bytes())
        }
        other => Err(format!("unsupported conflict kind: {other}")),
    }
}

/// Resolve an unresolved conflict with `KeepThis`, `KeepOther`, or `KeepBoth`.
/// Writes a descending resolution stamp so peers converge and clear the badge.
pub fn resolve_conflict(
    config_dir: &Path,
    store: &AmrStore,
    conflict_id: &str,
    choice: ConflictChoice,
    device_id: &str,
    now_ms: u64,
) -> Result<SyncConflictCopy, String> {
    let conflict = {
        let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let s = read_store(config_dir);
        s.conflicts
            .get(conflict_id)
            .cloned()
            .ok_or_else(|| format!("Conflict `{conflict_id}` not found."))?
    };

    let current_body = read_current_item_body(config_dir, store, &conflict.kind, &conflict.item_id);
    if !current_body.is_empty() {
        let _ = record_version_history(
            config_dir,
            &conflict.kind,
            &conflict.item_id,
            &current_body,
            &body_hash(&current_body),
            device_id,
            now_ms,
        );
    }

    match choice {
        ConflictChoice::KeepThis => {
            // Keep active item as-is.
        }
        ConflictChoice::KeepOther => {
            write_active_item(
                config_dir,
                store,
                &conflict.kind,
                &conflict.item_id,
                &conflict.other_body,
                now_ms,
            )?;
        }
        ConflictChoice::KeepBoth => match conflict.kind.as_str() {
            "routine" => {
                write_unique_routine_disabled_copy(
                    config_dir,
                    &conflict.item_id,
                    &conflict.other_body,
                )?;
            }
            "skill" => {
                write_unique_skill_copy(config_dir, &conflict.item_id, &conflict.other_body)?;
            }
            "workboard_card" => {
                write_workboard_card_body(
                    config_dir,
                    &conflict.item_id,
                    &conflict.other_body,
                    true,
                )?;
            }
            "amr_node" => {
                let mut parsed = crate::amr::Node::from_markdown(&conflict.other_body)
                    .map_err(|e| format!("invalid AMR node: {e}"))?;
                let copy_id_str = format!(
                    "{}-conflict-{}",
                    parsed.id,
                    &conflict_id[..6.min(conflict_id.len())]
                );
                let copy_id = crate::amr::NodeId::parse(&copy_id_str)
                    .map(|id| id.to_string())
                    .unwrap_or_else(|_| parsed.id.clone());
                parsed.id = copy_id;
                let draft = crate::amr::NodeDraft {
                    id: parsed.id,
                    node_type: parsed.node_type,
                    created: parsed.created,
                    updated: parsed.updated,
                    source: parsed.source,
                    confidence: parsed.confidence,
                    tags: parsed.tags,
                    body: parsed.body,
                    sensitivity: parsed.sensitivity,
                    consent_ref: parsed.consent_ref,
                };
                let meta = crate::amr::ContextMeta {
                    why_saved: parsed.why_saved,
                    learned: parsed.learned,
                    continue_learning: parsed.continue_learning,
                    category: parsed.category,
                };
                store
                    .remember_with_meta(&draft, &parsed.profile, &meta)
                    .map(|_| ())
                    .map_err(|e| e.to_string())?;
            }
            "memory_doc" => {
                let combined = if current_body.trim().is_empty() {
                    conflict.other_body.clone()
                } else {
                    format!(
                        "{}\n\n---\n\n{}",
                        current_body.trim_end(),
                        conflict.other_body.trim_start()
                    )
                };
                write_active_item(
                    config_dir,
                    store,
                    &conflict.kind,
                    &conflict.item_id,
                    &combined,
                    now_ms,
                )?;
            }
            other => return Err(format!("unsupported conflict kind: {other}")),
        },
    }

    let hlc = crate::sync_clock::tick_now(config_dir, device_id, now_ms)
        .unwrap_or_else(|_| crate::sync_clock::Hlc::from_ms(now_ms, device_id));
    let wire_hlc = SyncHlc::from(&hlc);
    let mut resolved_vv = conflict.other_vv.clone().unwrap_or_default();
    resolved_vv.bump(device_id);

    let updated = {
        let _guard = CONFLICTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = read_store(config_dir);
        let entry = s
            .conflicts
            .get_mut(conflict_id)
            .ok_or_else(|| format!("Conflict `{conflict_id}` disappeared."))?;
        entry.resolved = true;
        entry.resolved_hlc = Some(wire_hlc.clone());
        entry.resolved_vv = Some(resolved_vv.clone());
        let cloned = entry.clone();
        write_store(config_dir, &s)?;
        cloned
    };

    // Bump the item log so the resolved conflict and active edit sync out cleanly.
    crate::mesh_sync::bump_conflict_resolution(
        config_dir,
        &updated.conflict_id,
        &updated.kind,
        &updated.item_id,
        wire_hlc,
        resolved_vv,
        now_ms,
    );
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nyx-sync-conflicts-{label}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_copy(
        id: &str,
        kind: &str,
        item_id: &str,
        other_body: &str,
        updated_ms: u64,
    ) -> SyncConflictCopy {
        SyncConflictCopy {
            conflict_id: id.into(),
            kind: kind.into(),
            item_id: item_id.into(),
            title: format!("Title {item_id}"),
            other_body: other_body.into(),
            other_hash: body_hash(other_body),
            other_device: "Studio".into(),
            other_updated_ms: updated_ms,
            resolved: false,
            ..SyncConflictCopy::default()
        }
    }

    #[test]
    fn view_includes_current_body_across_kinds_and_never_persists_it() {
        let tmp = TempDir::new("views");
        let dir = &tmp.0;
        let store = AmrStore::at(dir.join("amr"));

        // Skill
        let skill_dir = dir
            .join("skills")
            .join(crate::skill::skill_dir_name("notes"));
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(skill_dir.join("SKILL.md"), "local skill body").unwrap();
        record_conflict_copy(
            dir,
            make_copy("c-skill", "skill", "notes", "remote skill body", 500),
        )
        .unwrap();

        // Memory doc
        let mem_dir = dir.join("memory");
        fs::create_dir_all(&mem_dir).unwrap();
        fs::write(mem_dir.join("USER.md"), "local user doc").unwrap();
        record_conflict_copy(
            dir,
            make_copy("c-doc", "memory_doc", "USER.md", "remote user doc", 400),
        )
        .unwrap();

        // Workboard card
        let card_json = serde_json::json!({
            "items": [{ "id": "card-1", "title": "Ship fix" }]
        });
        fs::write(
            dir.join("workboard.json"),
            serde_json::to_string(&card_json).unwrap(),
        )
        .unwrap();
        record_conflict_copy(
            dir,
            make_copy(
                "c-card",
                "workboard_card",
                "card-1",
                r#"{"id":"card-1","title":"Remote"}"#,
                300,
            ),
        )
        .unwrap();

        // Routine
        let routine_dir = crate::routine::routines_dir(dir).join("morning");
        fs::create_dir_all(&routine_dir).unwrap();
        fs::write(
            routine_dir.join(crate::routine::FILE),
            r#"{"name":"morning","local":true}"#,
        )
        .unwrap();
        record_conflict_copy(
            dir,
            make_copy(
                "c-routine",
                "routine",
                "morning",
                r#"{"name":"morning","remote":true}"#,
                200,
            ),
        )
        .unwrap();

        // AMR node
        let node = store
            .remember(&crate::amr::NodeDraft {
                id: "fact-1".into(),
                node_type: crate::amr::NodeType::Fact,
                created: "2027-01-01".into(),
                updated: "2027-01-01".into(),
                source: "user".into(),
                confidence: 0.9,
                tags: vec![],
                body: "Local AMR fact".into(),
                sensitivity: crate::amr::Sensitivity::Plain,
                consent_ref: String::new(),
            })
            .unwrap();
        record_conflict_copy(
            dir,
            make_copy(
                "c-amr",
                "amr_node",
                &node.to_string(),
                "Remote AMR fact",
                150,
            ),
        )
        .unwrap();

        // Missing local item
        record_conflict_copy(
            dir,
            make_copy("c-missing", "skill", "gone", "remote only body", 100),
        )
        .unwrap();

        // Resolved conflict should be excluded from views
        let mut resolved_copy = make_copy("c-resolved", "skill", "notes", "old body", 600);
        resolved_copy.resolved = true;
        record_conflict_copy(dir, resolved_copy).unwrap();

        let disk_before = fs::read_to_string(conflicts_path(dir)).unwrap();
        let views = list_unresolved_conflicts_with_current(dir, &store);
        let disk_after = fs::read_to_string(conflicts_path(dir)).unwrap();

        // Read-only: disk file unchanged and never contains currentBody
        assert_eq!(disk_before, disk_after);
        assert!(!disk_after.contains("currentBody"));
        assert!(!disk_after.contains("current_body"));

        // Exported / stored records never contain currentBody
        let exported_json = serde_json::to_string(&list_all_conflicts(dir)).unwrap();
        assert!(!exported_json.contains("currentBody"));
        assert!(!exported_json.contains("current_body"));
        let raw_unresolved_json = serde_json::to_string(&list_unresolved_conflicts(dir)).unwrap();
        assert!(!raw_unresolved_json.contains("currentBody"));

        // Sorted newest-first, resolved excluded
        let ids: Vec<&str> = views.iter().map(|v| v.copy.conflict_id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "c-skill",
                "c-doc",
                "c-card",
                "c-routine",
                "c-amr",
                "c-missing"
            ]
        );

        // Flattened JSON exposes both SyncConflictCopy fields and currentBody
        let skill_json = serde_json::to_value(&views[0]).unwrap();
        assert_eq!(skill_json["conflictId"], "c-skill");
        assert_eq!(skill_json["kind"], "skill");
        assert_eq!(skill_json["itemId"], "notes");
        assert_eq!(skill_json["otherBody"], "remote skill body");
        assert_eq!(skill_json["otherDevice"], "Studio");
        assert_eq!(skill_json["currentBody"], "local skill body");

        assert_eq!(views[1].current_body, "local user doc");
        assert!(views[2].current_body.contains("Ship fix"));
        assert_eq!(views[3].current_body, r#"{"name":"morning","local":true}"#);
        assert!(views[4].current_body.contains("Local AMR fact"));
        assert_eq!(views[5].current_body, "");

        // After resolving one conflict, only remaining unresolved conflicts are returned
        resolve_conflict(
            dir,
            &store,
            "c-skill",
            ConflictChoice::KeepThis,
            "dev-local",
            1_000,
        )
        .unwrap();
        let after_resolve = list_unresolved_conflicts_with_current(dir, &store);
        let remaining_ids: Vec<&str> = after_resolve
            .iter()
            .map(|v| v.copy.conflict_id.as_str())
            .collect();
        assert_eq!(
            remaining_ids,
            vec!["c-doc", "c-card", "c-routine", "c-amr", "c-missing"]
        );
        assert_eq!(after_resolve[0].current_body, "local user doc");

        let disk_final = fs::read_to_string(conflicts_path(dir)).unwrap();
        assert!(!disk_final.contains("currentBody"));
    }
}
