//! Chat session and content-addressed attachment helpers for peer-to-peer mesh sync.
//!
//! Keeps machine-local paths (`cwd`, `{config_dir}`), scratch chats, API keys,
//! pairing/mesh tokens, and secret files off the wire. Chat messages merge
//! append-only by deterministic id; attachments transfer as chunked,
//! SHA-256-addressed blobs only to targets previously declared in a synced delta.
//!
//! Lock order (never hold across network I/O):
//! 1. `chat_sync_policy` gate
//! 2. `ITEM_LOG_LOCK` in `mesh_sync`
//! 3. per-session lock (`with_session_lock`)
//! 4. `PENDING_LOCK` (pending attachments, pending merges, alias map)

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use base64::Engine as _;
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::fleet_sync_crypto::{SyncChunkAad, SyncEnvelope, SyncRootKey};
use crate::hub_sync::{
    AttachmentSyncRecord, BlobChunk, ChatSyncHeader, ChatSyncMessage, ChatSyncRecord,
    ATTACH_BLOB_CHUNK_PREFIX,
};

/// Maximum attachment size synced across the mesh (matches composer image cap: 8 MiB).
/// A bigger 3D model stays on the device it was attached on.
pub const MAX_ATTACHMENT_BYTES: u64 = crate::attach::IMAGE_FILE_CAP;
/// Default raw payload bytes per attachment blob chunk (128 KiB).
pub const BLOB_CHUNK_BYTES: usize = 128 * 1024;
/// Minimum and maximum raw bytes allowed per blob chunk request/response.
pub const MIN_BLOB_CHUNK_BYTES: usize = 1024;
pub const MAX_BLOB_CHUNK_BYTES: usize = 256 * 1024;
/// Inline `data:image/...` payloads larger than this are replaced by the placeholder
/// on OUTBOUND WIRE COPIES ONLY so one message can never blow up a delta page.
/// Local disk storage always keeps the full raw inline image.
const MAX_INLINE_IMAGE_BYTES: usize = 256 * 1024;
/// Prefix for local scratch sessions (never synced, never indexed).
const SCRATCH_PREFIX: &str = "shell-scratch-";
/// Pending attachment target manifest under `{config_dir}`.
pub const PENDING_ATTACHMENTS_FILE: &str = "mesh-pending-attachments.json";
/// Durable pending chat-merge queue directory under `{config_dir}`.
pub const PENDING_MERGES_DIR: &str = "mesh-pending-merges";
/// Persistent legacy-to-new message ID alias map under `{config_dir}`.
pub const SYNC_ALIASES_FILE: &str = "mesh-sync-aliases.json";
/// Staging folder for partial chunked blob downloads under `{config_dir}`.
pub const BLOBS_DIR: &str = "mesh-blobs";
/// Initial default settle window (seconds) before exporting a trailing unclosed
/// legacy turn that has no `turn_open` marker.
pub const LEGACY_UNCLOSED_SETTLE_SECS: u64 = 5;
/// Stale cross-process session lock age (broken if older — crashed writer).
const SESSION_LOCK_STALE: Duration = Duration::from_secs(10);
/// Maximum wait for another writer holding a session lock.
const SESSION_LOCK_WAIT: Duration = Duration::from_secs(12);
/// Matches `nyx-agent`'s `image_budget::OLD_IMAGE_PLACEHOLDER`.
const OLD_IMAGE_PLACEHOLDER: &str = "[An earlier image was removed to save space and is no longer visible. Do not describe or reason about its contents from memory; take a new screenshot or ask the user to re-share it if you need to see it again.]";
const WRAPPER_START: &str = "<cabin-volatile>\n";
const WRAPPER_END: &str = "\n</cabin-volatile>";
const AT_MARKER: &str = "is on this computer at ";

static PENDING_LOCK: Mutex<()> = Mutex::new(());
static SESSION_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

fn session_lock_registry() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    SESSION_LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct SessionFileLock(PathBuf);

impl Drop for SessionFileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn session_lock_path(config_dir: &Path, session_id: &str) -> PathBuf {
    config_dir
        .join("sessions")
        .join(format!("{session_id}.jsonl.lock"))
}

fn acquire_session_file_lock(
    config_dir: &Path,
    session_id: &str,
) -> Result<SessionFileLock, String> {
    let lock = session_lock_path(config_dir, session_id);
    if let Some(dir) = lock.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("create sessions dir: {e}"))?;
    }
    let mut start = Instant::now();
    let mut holder = None;
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&lock) {
            Ok(mut f) => {
                let _ = write!(f, "{}", std::process::id());
                return Ok(SessionFileLock(lock));
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    || (cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied) =>
            {
                let taken_at = fs::metadata(&lock).and_then(|m| m.modified()).ok();
                let stale = taken_at
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age >= SESSION_LOCK_STALE);
                if stale {
                    let _ = fs::remove_file(&lock);
                    continue;
                }
                if taken_at.is_some() && taken_at != holder {
                    holder = taken_at;
                    start = Instant::now();
                }
                if start.elapsed() >= SESSION_LOCK_WAIT {
                    return Err(format!("session {session_id} is locked by another writer"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("lock session {session_id}: {e}")),
        }
    }
}

/// Run `f` holding BOTH the in-process per-session mutex and the cross-process
/// `<session>.jsonl.lock` file lock. Never hold across network I/O.
pub fn with_session_lock<R>(
    config_dir: &Path,
    session_id: &str,
    f: impl FnOnce() -> Result<R, String>,
) -> Result<R, String> {
    let key = session_path(config_dir, session_id);
    let mutex = {
        let mut map = session_lock_registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
    };
    let _in_proc = mutex.lock().unwrap_or_else(|e| e.into_inner());
    let _file_lock = acquire_session_file_lock(config_dir, session_id)?;
    f()
}

/// Generate a persistent 16-hex-char turn identifier at write time.
pub fn new_sync_turn_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        panic!("getrandom failed — refusing to mint a predictable syncTurn");
    }
    hex::encode(bytes)
}

/// Generate a persistent 24-hex-char message identifier at write time.
pub fn new_sync_msg_id() -> String {
    let mut bytes = [0u8; 12];
    if getrandom::fill(&mut bytes).is_err() {
        panic!("getrandom failed — refusing to mint a predictable syncId");
    }
    hex::encode(bytes)
}

/// Stamp persistent `syncId`, `syncTs`, `syncTurn`, and `syncSeq` onto a JSON
/// record object at append time. Never overwrites existing non-empty stamps,
/// and never stamps `turn_open` crash-recovery markers.
pub fn stamp_record_value(val: &mut Value, turn_id: &str, seq: u32, ts_ms: u64) {
    let Some(map) = val.as_object_mut() else {
        return;
    };
    if map.get("type").and_then(Value::as_str) == Some("turn_open") {
        return;
    }
    let has_id = map
        .get("syncId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    if !has_id {
        map.insert("syncId".into(), json!(new_sync_msg_id()));
    }
    if map.get("syncTs").and_then(Value::as_u64).is_none() {
        map.insert("syncTs".into(), json!(ts_ms));
    }
    let has_turn = map
        .get("syncTurn")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    if !has_turn {
        map.insert("syncTurn".into(), json!(turn_id));
    }
    if map.get("syncSeq").and_then(Value::as_u64).is_none() {
        map.insert("syncSeq".into(), json!(seq));
    }
}

/// A parsed native chat session keeping raw local headers, raw local payloads
/// (including >256 KiB inline images and local paths), `turn_open` crash
/// recovery markers, and unknown lines intact. Wire sanitization is applied ONLY
/// on outbound export copies via [`export_wire_header`] / [`export_wire_message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChat {
    pub header: ChatSyncHeader,
    /// Full raw local header JSON object preserving unknown keys (`pinned`,
    /// `archived`, etc.) and device-local `cwd`, `model`, `engine`.
    pub raw_header: Map<String, Value>,
    /// Strictly device-local working directory; never placed on the wire.
    pub local_cwd: String,
    /// Raw local messages (unsanitized payloads; `sync*` wrapper keys stripped
    /// from `payload` and stored in the struct fields).
    pub messages: Vec<ChatSyncMessage>,
    /// IDs of messages belonging to a trailing unclosed turn (not ended by `usage`).
    pub trailing_unclosed_ids: BTreeSet<String>,
    /// True when a `turn_open` marker appears after the last `usage` record.
    pub has_open_turn: bool,
    /// Local `turn_open` crash-recovery records preserved on disk, never exported.
    pub turn_open_records: Vec<Value>,
    /// Any unknown JSON lines without a `"type"` field, preserved on disk, never exported.
    pub extra_raw_lines: Vec<Value>,
    pub updated_ms: u64,
}

/// An attachment metadata entry waiting for its content-addressed blob bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAttachment {
    pub session_id: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error_category: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_retry_ms: u64,
}

/// Outcome of receiving one chunk into `{config_dir}/mesh-blobs/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlobReceiveOutcome {
    pub complete: bool,
    /// `(session_id, name, sha256, size)` tuples newly written to `sessions/<id>/attach/<name>`.
    pub written_targets: Vec<(String, String, String, u64)>,
}

/// Whether `id` is a safe, non-scratch session id that may sync.
pub fn safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('.')
        && !id.starts_with(SCRATCH_PREFIX)
        && !id.contains(['/', '\\', '\0'])
        && !id.contains("..")
}

/// Whether `name` is a safe single-segment attachment filename that may sync.
pub fn safe_attach_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 160
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '\0'])
        && !name.contains("..")
}

/// Whether `s` is a 64-character lowercase hexadecimal SHA-256 digest.
pub fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Length-prefixed SHA-256 digest over multiple slices.
pub fn digest_parts(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for part in parts {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part);
    }
    hex::encode(h.finalize())
}

/// Canonical JSON encoding with object keys sorted recursively.
pub fn canonical_json(val: &Value) -> String {
    let mut out = String::new();
    write_canonical(val, &mut out);
    out
}

fn write_canonical(val: &Value, out: &mut String) {
    match val {
        Value::Object(map) => {
            let sorted: BTreeMap<&str, &Value> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            out.push('{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if let Ok(encoded) = serde_json::to_string(k) {
                    out.push_str(&encoded);
                }
                out.push(':');
                write_canonical(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => {
            if let Ok(encoded) = serde_json::to_string(other) {
                out.push_str(&encoded);
            }
        }
    }
}

/// Stable digest of merge-owned chat header fields for the item log.
/// Device-local `model` is excluded so peers running different models never echo.
pub fn header_digest(header: &ChatSyncHeader) -> String {
    let owned = json!({
        "id": header.id,
        "title": header.title,
        "created": header.created,
        "renamed": header.renamed,
        "titleUpdatedMs": header.title_updated_ms,
        "forkedFrom": header.forked_from,
    });
    let raw = canonical_json(&owned);
    digest_parts(&[b"chat-header", raw.as_bytes()])
}

/// Stable digest of one chat message record for the item log.
pub fn message_digest(msg: &ChatSyncMessage) -> String {
    let payload = canonical_json(&msg.payload);
    digest_parts(&[
        b"chat-msg",
        msg.id.as_bytes(),
        &msg.ts_ms.to_le_bytes(),
        msg.turn_id.as_bytes(),
        &msg.seq.to_le_bytes(),
        payload.as_bytes(),
    ])
}

/// Stable digest of an attachment record (content hash + size only, never mtime).
pub fn attachment_digest(sha256: &str, size: u64) -> String {
    digest_parts(&[b"attach", sha256.as_bytes(), &size.to_le_bytes()])
}

/// Redact `mesh_<32+ hex>` tokens at word boundaries.
pub fn redact_mesh_tokens(input: &str) -> String {
    let needle = "mesh_";
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(needle) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + needle.len()..];
        let starts_word = !out
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        let hex_len = after.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
        if !starts_word || hex_len < 32 {
            out.push_str(needle);
            rest = after;
            continue;
        }
        out.push_str("[redacted]");
        rest = &after[hex_len..];
    }
    out.push_str(rest);
    out
}

/// Normalize attachment send-line paths to canonical `sessions/<id>/attach/<name>`.
fn normalize_attach_send_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(AT_MARKER) {
        let after_start = idx + AT_MARKER.len();
        out.push_str(&rest[..after_start]);
        let after = &rest[after_start..];
        let end = find_send_line_path_end(after);
        let raw_path = &after[..end];
        if let Some(canon) = canonical_attach_rel(raw_path) {
            out.push_str(&canon);
        } else {
            out.push_str(raw_path);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn find_send_line_path_end(s: &str) -> usize {
    if let Some(pos) = s.find(". ") {
        return pos;
    }
    if let Some(stripped) = s.strip_suffix('.') {
        return stripped.len();
    }
    s.find(['\n', '\r']).unwrap_or(s.len())
}

fn canonical_attach_rel(raw_path: &str) -> Option<String> {
    let normalized = raw_path.trim().replace('\\', "/");
    let tail = if let Some(rest) = normalized.strip_prefix("sessions/") {
        rest
    } else if let Some((_, rest)) = normalized.rsplit_once("/sessions/") {
        rest
    } else {
        return None;
    };
    let mut parts = tail.split('/');
    let id = parts.next()?;
    let folder = parts.next()?;
    let name = parts.next()?;
    if parts.next().is_some() || folder != "attach" {
        return None;
    }
    if !safe_session_id(id) || !safe_attach_name(name) {
        return None;
    }
    Some(format!("sessions/{id}/attach/{name}"))
}

fn strip_config_dir_prefix(input: &str, config_dir: &Path) -> String {
    let raw = config_dir.to_string_lossy();
    let raw = raw.trim_end_matches(['/', '\\']);
    if raw.len() <= 1 {
        return input.to_string();
    }
    let mut candidates = vec![raw.to_string()];
    let fwd = raw.replace('\\', "/");
    let mut s = input.to_string();
    if fwd != raw {
        // A tool call keeps its arguments as JSON text, which writes each
        // backslash of a Windows path twice.
        let escaped = raw.replace('\\', r"\\");
        s = s.replace(&format!(r"{escaped}\\"), "");
        candidates.extend([escaped, fwd]);
    }
    // A backslash is a separator only after a Windows path written plainly.
    // Anywhere else it starts a JSON escape, such as the `\"` that ends a
    // quoted path, and taking it would break the arguments.
    if raw.contains('\\') {
        s = s.replace(&format!("{raw}\\"), "");
    }
    for base in candidates {
        s = s.replace(&format!("{base}/"), "");
        if base.len() > 4 {
            s = strip_standalone_prefix(&s, &base);
        }
    }
    s
}

fn strip_standalone_prefix(input: &str, needle: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(needle) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + needle.len()..];
        let continues_name = after
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if continues_name {
            out.push_str(needle);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Remove machine-local paths, secrets, and mesh tokens from text leaving this device.
pub fn sanitize_sync_text(input: &str, config_dir: &Path) -> String {
    // The folder first: a ". " in it (a Windows user called "A. User") would
    // end the send line's path early.
    let stripped = strip_config_dir_prefix(input, config_dir);
    let normalized = normalize_attach_send_paths(&stripped);
    let shared = crate::redact::redact_for_share(&normalized);
    let paths = strip_machine_paths(&shared);
    redact_mesh_tokens(&paths)
}

/// Strip Windows drive/UNC, `/home/user`, `/Users/user`, `/Volumes`, `file://`,
/// and workspace roots. Leave `https://` URLs and already-canonical local copies.
fn strip_machine_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &input[i..];
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let end = rest
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>'))
                .unwrap_or(rest.len());
            out.push_str(&rest[..end]);
            i += end;
            continue;
        }
        if rest.starts_with("sessions/") {
            let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
            out.push_str(&rest[..end]);
            i += end;
            continue;
        }
        if let Some(len) = machine_path_len(rest) {
            out.push_str("[path]");
            i += len;
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn machine_path_len(s: &str) -> Option<usize> {
    let prefixes = [
        "file://",
        "/home/user/",
        "/Users/user/",
        "/Volumes/",
        "\\\\",
    ];
    for p in prefixes {
        if s.starts_with(p) {
            if p == "\\\\" {
                let rest = &s[2..];
                if !(rest.contains('\\') || rest.contains('/')) {
                    continue;
                }
            }
            return Some(path_token_len(s));
        }
    }
    let b = s.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        return Some(path_token_len(s));
    }
    None
}

fn path_token_len(s: &str) -> usize {
    s.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | ','))
        .unwrap_or(s.len())
}

/// Expand canonical `sessions/<id>/attach/<name>` inside attachment send lines back
/// to this device's `{config_dir}` path so the local agent can open synced files.
pub fn localize_sync_text(input: &str, config_dir: &Path) -> String {
    let marker = "is on this computer at sessions/";
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(marker) {
        let path_start = idx + AT_MARKER.len();
        out.push_str(&rest[..path_start]);
        let after = &rest[path_start..];
        let end = find_send_line_path_end(after);
        let rel = &after[..end];
        if let Some(canon) = canonical_attach_rel(rel) {
            let mut parts = canon.split('/');
            let _ = parts.next(); // "sessions"
            if let (Some(id), Some("attach"), Some(name), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                let local = config_dir
                    .join("sessions")
                    .join(id)
                    .join("attach")
                    .join(name);
                out.push_str(&local.display().to_string());
                rest = &after[end..];
                continue;
            }
        }
        out.push_str(rel);
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn sanitize_record_value(val: &Value, config_dir: &Path) -> Value {
    match val {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("input_image") {
                if let Some(url) = map.get("image_url").and_then(Value::as_str) {
                    if url.starts_with("data:") {
                        if url.len() > MAX_INLINE_IMAGE_BYTES {
                            return json!({
                                "type": "input_text",
                                "text": OLD_IMAGE_PLACEHOLDER,
                            });
                        }
                        let mut clean = Map::new();
                        for (k, v) in map {
                            if k == "image_url" {
                                clean.insert(k.clone(), v.clone());
                            } else {
                                clean.insert(k.clone(), sanitize_nested_value(v, config_dir));
                            }
                        }
                        return Value::Object(clean);
                    }
                }
            }
            let mut clean = Map::new();
            for (k, v) in map {
                if matches!(k.as_str(), "syncId" | "syncTs" | "syncTurn" | "syncSeq") {
                    continue;
                }
                clean.insert(k.clone(), sanitize_nested_value(v, config_dir));
            }
            Value::Object(clean)
        }
        other => sanitize_nested_value(other, config_dir),
    }
}

fn sanitize_nested_value(val: &Value, config_dir: &Path) -> Value {
    match val {
        Value::String(s) => Value::String(sanitize_sync_text(s, config_dir)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| sanitize_record_value(item, config_dir))
                .collect(),
        ),
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("input_image") {
                if let Some(url) = map.get("image_url").and_then(Value::as_str) {
                    if url.starts_with("data:") {
                        if url.len() > MAX_INLINE_IMAGE_BYTES {
                            return json!({
                                "type": "input_text",
                                "text": OLD_IMAGE_PLACEHOLDER,
                            });
                        }
                        let mut clean = Map::new();
                        for (k, v) in map {
                            if k == "image_url" {
                                clean.insert(k.clone(), v.clone());
                            } else {
                                clean.insert(k.clone(), sanitize_nested_value(v, config_dir));
                            }
                        }
                        return Value::Object(clean);
                    }
                }
            }
            let mut clean = Map::new();
            for (k, v) in map {
                clean.insert(k.clone(), sanitize_nested_value(v, config_dir));
            }
            Value::Object(clean)
        }
        other => other.clone(),
    }
}

fn localize_record_value(val: &Value, config_dir: &Path) -> Value {
    match val {
        Value::String(s) => Value::String(localize_sync_text(s, config_dir)),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| localize_record_value(item, config_dir))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if k == "image_url" && v.as_str().is_some_and(|u| u.starts_with("data:")) {
                    out.insert(k.clone(), v.clone());
                } else {
                    out.insert(k.clone(), localize_record_value(v, config_dir));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Whether an attachment filename and bytes are safe to sync across paired devices.
pub fn attachment_safe_to_sync(name: &str, bytes: &[u8]) -> bool {
    if !safe_attach_name(name) || bytes.len() as u64 > MAX_ATTACHMENT_BYTES {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        ".env"
            | "secrets.json"
            | "hub-join.json"
            | "hub-state.json"
            | "fleet-sync-cursors.json"
            | "id_rsa"
            | "id_ed25519"
    ) {
        return false;
    }
    if let Some(ext) = Path::new(&lower).extension().and_then(|e| e.to_str()) {
        if matches!(ext, "env" | "pem" | "key" | "p12" | "pfx") {
            return false;
        }
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        if crate::redact::holds_secret(text) || redact_mesh_tokens(text) != text {
            return false;
        }
        return true;
    }
    !binary_holds_secret(bytes)
}

fn binary_holds_secret(bytes: &[u8]) -> bool {
    if find_subslice(bytes, b"BEGIN PRIVATE KEY").is_some()
        || find_subslice(bytes, b"BEGIN RSA PRIVATE KEY").is_some()
        || find_subslice(bytes, b"BEGIN OPENSSH PRIVATE KEY").is_some()
    {
        return true;
    }
    const PREFIXES: &[(&[u8], usize, bool)] = &[
        (b"sk-", 16, false),
        (b"xai-", 16, false),
        (b"ghp_", 16, false),
        (b"github_pat_", 16, false),
        (b"gho_", 16, false),
        (b"ghu_", 16, false),
        (b"ghs_", 16, false),
        (b"AKIA", 16, false),
        (b"ASIA", 16, false),
        (b"mesh_", 32, true),
    ];
    for &(prefix, min_len, hex_only) in PREFIXES {
        let mut start = 0usize;
        while let Some(rel) = find_subslice(&bytes[start..], prefix) {
            let pos = start + rel;
            let after = &bytes[pos + prefix.len()..];
            let run = after
                .iter()
                .take_while(|&&b| {
                    if hex_only {
                        b.is_ascii_hexdigit()
                    } else {
                        crate::redact::is_key_char(b as char)
                    }
                })
                .count();
            if run >= min_len {
                return true;
            }
            start = pos + prefix.len();
        }
    }
    false
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(unix)]
fn private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("create {}: {e}", dir.display()))?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    Ok(())
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))
}

fn file_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

pub fn session_path(config_dir: &Path, id: &str) -> PathBuf {
    config_dir.join("sessions").join(format!("{id}.jsonl"))
}

pub fn attach_dir(config_dir: &Path, session_id: &str) -> PathBuf {
    config_dir.join("sessions").join(session_id).join("attach")
}

pub fn attach_file_path(config_dir: &Path, session_id: &str, name: &str) -> PathBuf {
    attach_dir(config_dir, session_id).join(name)
}

pub(crate) fn blobs_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(BLOBS_DIR)
}

fn part_blob_path(config_dir: &Path, sha256: &str) -> PathBuf {
    blobs_dir(config_dir).join(format!(".part-{sha256}"))
}

fn pending_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PENDING_ATTACHMENTS_FILE)
}

fn strip_sync_wrapper_keys(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut clean = Map::new();
            for (k, v) in map {
                if matches!(k.as_str(), "syncId" | "syncTs" | "syncTurn" | "syncSeq") {
                    continue;
                }
                clean.insert(k.clone(), v.clone());
            }
            Value::Object(clean)
        }
        other => other.clone(),
    }
}

/// Produce an outbound wire copy of a chat header with machine-local paths and
/// secrets stripped. Never writes back to local disk.
pub fn export_wire_header(chat: &ParsedChat, config_dir: &Path) -> ChatSyncHeader {
    let title = sanitize_sync_text(&chat.header.title, config_dir);
    let title = if title.trim().is_empty() {
        "Chat".to_string()
    } else {
        title
    };
    let forked_from = if chat.header.forked_from.is_empty() {
        String::new()
    } else {
        sanitize_sync_text(&chat.header.forked_from, config_dir)
    };
    ChatSyncHeader {
        id: chat.header.id.clone(),
        title,
        created: chat.header.created,
        model: String::new(), // device-local; never force onto peers
        renamed: chat.header.renamed,
        title_updated_ms: chat.header.title_updated_ms,
        forked_from,
    }
}

/// Produce an outbound wire copy of one chat message with secrets, local paths,
/// and >256 KiB inline images sanitized. Never writes back to local disk.
pub fn export_wire_message(msg: &ChatSyncMessage, config_dir: &Path) -> ChatSyncMessage {
    ChatSyncMessage {
        id: msg.id.clone(),
        ts_ms: msg.ts_ms,
        turn_id: msg.turn_id.clone(),
        seq: msg.seq,
        payload: sanitize_record_value(&msg.payload, config_dir),
    }
}

/// Return outbound wire-sanitized messages while gating any trailing unclosed
/// turn. While `turn_open` is present, trailing unclosed messages are never
/// exported. For legacy sessions without `turn_open`, defer export if the file
/// was modified less than [`LEGACY_UNCLOSED_SETTLE_SECS`] seconds ago.
/// Returns `(wire_messages, deferred)`.
pub fn exportable_wire_messages(
    chat: &ParsedChat,
    path: &Path,
    config_dir: &Path,
) -> (Vec<ChatSyncMessage>, bool) {
    let defer = if chat.has_open_turn {
        !chat.trailing_unclosed_ids.is_empty()
    } else if !chat.trailing_unclosed_ids.is_empty() {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < Duration::from_secs(LEGACY_UNCLOSED_SETTLE_SECS))
    } else {
        false
    };
    let out = chat
        .messages
        .iter()
        .filter(|m| !(defer && chat.trailing_unclosed_ids.contains(&m.id)))
        .map(|m| export_wire_message(m, config_dir))
        .collect();
    (out, defer)
}

/// Parse one local native session file keeping raw local headers, raw local
/// message payloads (full >256 KiB inline images & local paths), `turn_open`
/// markers, and unknown lines intact.
///
/// Legacy unstamped completed turns compute their IDs from the exact same
/// sanitized canonical JSON formula as pre-Sync-01 builds so message IDs
/// stay identical after upgrade.
pub fn parse_local_session(path: &Path, id: &str, config_dir: &Path) -> Option<ParsedChat> {
    if !safe_session_id(id) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let mut lines = raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    let head = lines.next()?;
    if head.get("engine").and_then(Value::as_str) != Some("native") {
        return None;
    }
    let raw_header = head.as_object().cloned().unwrap_or_default();
    let header_id = head
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| safe_session_id(s))
        .unwrap_or(id)
        .to_string();
    let created = head.get("created").and_then(Value::as_u64).unwrap_or(0);
    let raw_title = head
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let title = if raw_title.trim().is_empty() {
        "Chat".to_string()
    } else {
        raw_title
    };
    let model = head
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let renamed = head
        .get("renamed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let title_updated_ms = head
        .get("titleUpdatedMs")
        .and_then(Value::as_u64)
        .unwrap_or(created);
    let forked_from = head
        .get("forkedFrom")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_default();
    let local_cwd = head
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    let header = ChatSyncHeader {
        id: header_id.clone(),
        title,
        created,
        model,
        renamed,
        title_updated_ms,
        forked_from,
    };

    let mut groups: Vec<Vec<Value>> = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut has_open_turn = false;
    let mut turn_open_records: Vec<Value> = Vec::new();
    let mut extra_raw_lines: Vec<Value> = Vec::new();
    for val in lines {
        let Some(kind) = val.get("type").and_then(Value::as_str) else {
            extra_raw_lines.push(val);
            continue;
        };
        if kind == "turn_open" {
            has_open_turn = true;
            turn_open_records.push(val);
            continue;
        }
        let is_usage = kind == "usage";
        if is_usage {
            has_open_turn = false;
            turn_open_records.clear();
        }
        current.push(val);
        if is_usage {
            groups.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        for item in current {
            let standalone = matches!(
                item.get("type").and_then(Value::as_str),
                Some("reaction" | "reply_link" | "turn_route")
            );
            if standalone {
                groups.push(vec![item]);
            } else if let Some(last) = groups.last_mut()
                && last
                    .last()
                    .and_then(|v| v.get("type"))
                    .and_then(Value::as_str)
                    != Some("usage")
                && !matches!(
                    last.last()
                        .and_then(|v| v.get("type"))
                        .and_then(Value::as_str),
                    Some("reaction" | "reply_link" | "turn_route")
                )
            {
                last.push(item);
            } else {
                groups.push(vec![item]);
            }
        }
    }

    let mut messages = Vec::new();
    let mut trailing_unclosed_ids = BTreeSet::new();
    let mut prev_ts = created;
    let mut turn_dups: HashMap<String, usize> = HashMap::new();
    let mut line_dups: HashMap<String, usize> = HashMap::new();
    let group_count = groups.len();

    for (g_idx, group) in groups.into_iter().enumerate() {
        let is_trailing_unclosed = g_idx + 1 == group_count && {
            let last_type = group
                .last()
                .and_then(|v| v.get("type"))
                .and_then(Value::as_str);
            last_type != Some("usage")
                && !matches!(last_type, Some("reaction" | "reply_link" | "turn_route"))
        };
        let all_stamped = group.iter().all(|v| {
            v.get("syncId")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty())
                && v.get("syncTs").and_then(Value::as_u64).is_some()
                && v.get("syncTurn")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                && v.get("syncSeq").and_then(Value::as_u64).is_some()
        });
        if all_stamped {
            for raw_val in group {
                let Some(sync_id) = raw_val
                    .get("syncId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    continue;
                };
                let Some(ts_ms) = raw_val.get("syncTs").and_then(Value::as_u64) else {
                    continue;
                };
                let Some(turn_id) = raw_val
                    .get("syncTurn")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    continue;
                };
                let Some(seq_u64) = raw_val.get("syncSeq").and_then(Value::as_u64) else {
                    continue;
                };
                let payload = strip_sync_wrapper_keys(&raw_val);
                prev_ts = prev_ts.max(ts_ms);
                if is_trailing_unclosed {
                    trailing_unclosed_ids.insert(sync_id.clone());
                }
                messages.push(ChatSyncMessage {
                    id: sync_id,
                    ts_ms,
                    turn_id,
                    seq: u32::try_from(seq_u64).unwrap_or(u32::MAX),
                    payload,
                });
            }
            continue;
        }

        let group_ts = group
            .last()
            .and_then(|v| match v.get("type").and_then(Value::as_str) {
                Some("usage") => v.get("at").and_then(Value::as_u64),
                Some("reaction") if group.len() == 1 => v.get("tsMs").and_then(Value::as_u64),
                _ => None,
            })
            .unwrap_or(prev_ts.max(created));
        prev_ts = prev_ts.max(group_ts);

        // Compute legacy IDs from sanitized canonical JSON for upgrade stability,
        // while keeping the RAW local payload intact inside `ParsedChat`.
        let canons: Vec<String> = group
            .iter()
            .map(|v| canonical_json(&sanitize_record_value(v, config_dir)))
            .collect();
        let mut turn_base_parts: Vec<&[u8]> = vec![header_id.as_bytes()];
        let ts_bytes = group_ts.to_le_bytes();
        turn_base_parts.push(&ts_bytes);
        for c in &canons {
            turn_base_parts.push(c.as_bytes());
        }
        let turn_base = digest_parts(&turn_base_parts);
        let turn_dup = *turn_dups.entry(turn_base.clone()).or_insert(0);
        *turn_dups.entry(turn_base.clone()).or_insert(0) += 1;
        let turn_id_full = digest_parts(&[turn_base.as_bytes(), &(turn_dup as u64).to_le_bytes()]);
        let turn_id = turn_id_full[..16].to_string();

        for (seq_idx, raw_val) in group.into_iter().enumerate() {
            let seq = u32::try_from(seq_idx).unwrap_or(u32::MAX);
            let payload = strip_sync_wrapper_keys(&raw_val);
            if let (Some(sync_id), Some(ts_ms), Some(existing_turn), Some(existing_seq)) = (
                raw_val
                    .get("syncId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                raw_val.get("syncTs").and_then(Value::as_u64),
                raw_val
                    .get("syncTurn")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                raw_val.get("syncSeq").and_then(Value::as_u64),
            ) {
                prev_ts = prev_ts.max(ts_ms);
                if is_trailing_unclosed {
                    trailing_unclosed_ids.insert(sync_id.clone());
                }
                messages.push(ChatSyncMessage {
                    id: sync_id,
                    ts_ms,
                    turn_id: existing_turn,
                    seq: u32::try_from(existing_seq).unwrap_or(seq),
                    payload,
                });
                continue;
            }
            let canon = &canons[seq_idx];
            let line_base = digest_parts(&[
                header_id.as_bytes(),
                turn_id.as_bytes(),
                &seq.to_le_bytes(),
                canon.as_bytes(),
            ]);
            let line_dup = *line_dups.entry(line_base.clone()).or_insert(0);
            *line_dups.entry(line_base.clone()).or_insert(0) += 1;
            let msg_id_full =
                digest_parts(&[line_base.as_bytes(), &(line_dup as u64).to_le_bytes()]);
            let msg_id = msg_id_full[..24].to_string();
            if is_trailing_unclosed {
                trailing_unclosed_ids.insert(msg_id.clone());
            }
            messages.push(ChatSyncMessage {
                id: msg_id,
                ts_ms: group_ts,
                turn_id: turn_id.clone(),
                seq,
                payload,
            });
        }
    }

    messages.sort_by(|a, b| {
        a.ts_ms
            .cmp(&b.ts_ms)
            .then_with(|| a.turn_id.cmp(&b.turn_id))
            .then_with(|| a.seq.cmp(&b.seq))
            .then_with(|| a.id.cmp(&b.id))
    });
    let max_msg_ts = messages.iter().map(|m| m.ts_ms).max().unwrap_or(0);
    let updated_ms = header.created.max(header.title_updated_ms).max(max_msg_ts);

    Some(ParsedChat {
        header,
        raw_header,
        local_cwd,
        messages,
        trailing_unclosed_ids,
        has_open_turn,
        turn_open_records,
        extra_raw_lines,
        updated_ms,
    })
}

/// Scan all non-scratch native sessions on disk. Returns `(present_ids, parsed_chats)`
/// so unreadable files are never falsely tombstoned.
pub fn scan_live_chats(config_dir: &Path) -> (BTreeSet<String>, BTreeMap<String, ParsedChat>) {
    let mut present = BTreeSet::new();
    let mut parsed = BTreeMap::new();
    let Ok(entries) = fs::read_dir(config_dir.join("sessions")) else {
        return (present, parsed);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !safe_session_id(id) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        present.insert(id.to_string());
        if let Some(chat) = parse_local_session(&path, id, config_dir) {
            parsed.insert(id.to_string(), chat);
        }
    }
    (present, parsed)
}

fn aliases_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SYNC_ALIASES_FILE)
}

fn read_all_aliases_locked(
    config_dir: &Path,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, String> {
    match crate::sync_recovery::read_json_checked::<BTreeMap<String, BTreeMap<String, String>>>(
        &aliases_path(config_dir),
    ) {
        Ok(Some(map)) => Ok(map),
        Ok(None) => Ok(BTreeMap::new()),
        Err(crate::sync_recovery::StoreReadError::Corrupt(_)) => Ok(BTreeMap::new()),
        Err(crate::sync_recovery::StoreReadError::Io(e)) => {
            Err(format!("{SYNC_ALIASES_FILE}: {e}"))
        }
    }
}

/// Load persisted message-ID aliases (`old_id -> canonical_id`) for `session_id`.
pub fn load_sync_aliases(config_dir: &Path, session_id: &str) -> BTreeMap<String, String> {
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_all_aliases_locked(config_dir)
        .ok()
        .and_then(|mut all| all.remove(session_id))
        .unwrap_or_default()
}

/// Persist new message-ID aliases (`old_id -> canonical_id`) for `session_id`.
pub fn record_sync_aliases(
    config_dir: &Path,
    session_id: &str,
    pairs: &[(String, String)],
) -> Result<(), String> {
    if pairs.is_empty() {
        return Ok(());
    }
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read_all_aliases_locked(config_dir)?;
    let entry = all.entry(session_id.to_string()).or_default();
    for (old_id, new_id) in pairs {
        if old_id != new_id {
            entry.insert(old_id.clone(), new_id.clone());
        }
    }
    private_dir(config_dir)?;
    let body = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&aliases_path(config_dir), &body)
}

/// Resolve a message ID through up to 8 alias hops to guard against cycles.
pub fn resolve_alias<'a>(aliases: &'a BTreeMap<String, String>, mut id: &'a str) -> &'a str {
    for _ in 0..8 {
        match aliases.get(id) {
            Some(next) if next != id => id = next.as_str(),
            _ => break,
        }
    }
    id
}

fn legacy_turn_id(header_id: &str, ts_ms: u64, canons: &[String]) -> String {
    let mut parts: Vec<&[u8]> = vec![header_id.as_bytes()];
    let ts_bytes = ts_ms.to_le_bytes();
    parts.push(&ts_bytes);
    for c in canons {
        parts.push(c.as_bytes());
    }
    let turn_base = digest_parts(&parts);
    let full = digest_parts(&[turn_base.as_bytes(), &0u64.to_le_bytes()]);
    full[..16].to_string()
}

/// Repair ONLY provable pre-Sync-01 partial+completed turn duplicates where:
/// 1. `P` has no `usage`, `C` ends with `usage`, and `P.len() < C.len()`,
/// 2. `P`'s `turn_id` equals the legacy unstamped hash of `P`'s sanitized payloads,
/// 3. `C`'s `turn_id` equals the legacy unstamped hash of `C`'s sanitized payloads, and
/// 4. every message in `P` matches the corresponding prefix message in `C`.
///
/// Two legitimate identical user messages never match these conditions and are
/// always preserved. Returns `(old_id, canonical_id)` alias pairs removed.
pub fn repair_provable_partial_duplicates(
    chat: &mut ParsedChat,
    config_dir: &Path,
) -> Vec<(String, String)> {
    let mut by_turn: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, msg) in chat.messages.iter().enumerate() {
        by_turn.entry(msg.turn_id.clone()).or_default().push(idx);
    }
    struct TurnInfo {
        turn_id: String,
        ts_ms: u64,
        indices: Vec<usize>,
        canons: Vec<String>,
        has_usage: bool,
        is_legacy_hash: bool,
    }
    let mut turns: Vec<TurnInfo> = by_turn
        .into_iter()
        .map(|(turn_id, mut indices)| {
            indices.sort_by_key(|&i| (chat.messages[i].seq, i));
            let ts_ms = chat.messages[indices[0]].ts_ms;
            let canons: Vec<String> = indices
                .iter()
                .map(|&i| {
                    canonical_json(&sanitize_record_value(
                        &chat.messages[i].payload,
                        config_dir,
                    ))
                })
                .collect();
            let has_usage = indices.iter().any(|&i| {
                chat.messages[i].payload.get("type").and_then(Value::as_str) == Some("usage")
            });
            let is_legacy_hash = legacy_turn_id(&chat.header.id, ts_ms, &canons) == turn_id;
            TurnInfo {
                turn_id,
                ts_ms,
                indices,
                canons,
                has_usage,
                is_legacy_hash,
            }
        })
        .collect();
    turns.sort_by_key(|t| (t.ts_ms, t.turn_id.clone()));

    let mut drop_indices = BTreeSet::new();
    let mut aliases = Vec::new();
    for p_idx in 0..turns.len() {
        let p = &turns[p_idx];
        if p.has_usage || !p.is_legacy_hash || p.indices.is_empty() {
            continue;
        }
        let matched = turns.iter().enumerate().find(|(c_idx, c)| {
            *c_idx != p_idx
                && c.has_usage
                && c.is_legacy_hash
                && c.ts_ms >= p.ts_ms
                && p.canons.len() < c.canons.len()
                && p.canons.iter().zip(c.canons.iter()).all(|(a, b)| a == b)
        });
        if let Some((_, c)) = matched {
            for (pos, &old_i) in p.indices.iter().enumerate() {
                drop_indices.insert(old_i);
                aliases.push((
                    chat.messages[old_i].id.clone(),
                    chat.messages[c.indices[pos]].id.clone(),
                ));
            }
        }
    }
    if !drop_indices.is_empty() {
        let mut idx = 0usize;
        chat.messages.retain(|_| {
            let keep = !drop_indices.contains(&idx);
            idx += 1;
            keep
        });
        chat.trailing_unclosed_ids
            .retain(|id| chat.messages.iter().any(|m| m.id == *id));
    }
    aliases
}

fn min_nonzero(a: u64, b: u64) -> u64 {
    match (a, b) {
        (0, x) | (x, 0) => x,
        (x, y) => x.min(y),
    }
}

fn title_rank_str(renamed: bool, title: &str, title_updated_ms: u64) -> (bool, bool, u64, &str) {
    (
        renamed,
        !title.trim().is_empty() && title != "Chat",
        title_updated_ms,
        title,
    )
}

fn payload_contains_old_image_placeholder(val: &Value) -> bool {
    match val {
        Value::String(s) => s == OLD_IMAGE_PLACEHOLDER,
        Value::Array(items) => items.iter().any(payload_contains_old_image_placeholder),
        Value::Object(map) => map.values().any(payload_contains_old_image_placeholder),
        _ => false,
    }
}

fn payload_has_inline_image(val: &Value) -> bool {
    match val {
        Value::Array(items) => items.iter().any(payload_has_inline_image),
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("input_image")
                && map
                    .get("image_url")
                    .and_then(Value::as_str)
                    .is_some_and(|u| u.starts_with("data:"))
            {
                return true;
            }
            map.values().any(payload_has_inline_image)
        }
        _ => false,
    }
}

/// Conflict-safe, commutative, associative, idempotent merge of a remote chat
/// delta into an optional local [`ParsedChat`].
///
/// - Starts from the existing local `raw_header`, updating only merge-owned
///   fields (`id`, `title`, `created`, `renamed`, `titleUpdatedMs`,
///   `forkedFrom`) while preserving ALL unknown header keys (`pinned`,
///   `archived`, etc.) and device-local `cwd`, `model`, and `engine`.
/// - Retains full raw local message payloads (including >256 KiB inline images
///   and local paths) whenever the incoming copy is sanitized or carries
///   `OLD_IMAGE_PLACEHOLDER`.
/// - Preserves local `turn_open` crash-recovery markers and unknown raw lines.
pub fn merge_chat_with_config(
    local: Option<ParsedChat>,
    remote: &ChatSyncRecord,
    config_dir: &Path,
    aliases: &BTreeMap<String, String>,
) -> (ParsedChat, bool) {
    let orig_raw_header = local.as_ref().map(|c| c.raw_header.clone());
    let orig_messages = local.as_ref().map(|c| c.messages.clone());
    let local_cwd = local
        .as_ref()
        .map(|c| c.local_cwd.clone())
        .unwrap_or_default();
    let has_open_turn = local.as_ref().is_some_and(|c| c.has_open_turn);
    let turn_open_records = local
        .as_ref()
        .map(|c| c.turn_open_records.clone())
        .unwrap_or_default();
    let extra_raw_lines = local
        .as_ref()
        .map(|c| c.extra_raw_lines.clone())
        .unwrap_or_default();
    let trailing_unclosed_ids = local
        .as_ref()
        .map(|c| c.trailing_unclosed_ids.clone())
        .unwrap_or_default();

    let local_header = local.as_ref().map(|c| &c.header);
    let remote_header = remote.header.as_ref();

    let mut raw_header = local
        .as_ref()
        .map(|c| c.raw_header.clone())
        .unwrap_or_default();

    let mut header = match (local_header, remote_header) {
        (Some(lh), Some(rh)) => {
            let lh_wire_title = sanitize_sync_text(&lh.title, config_dir);
            let (title, renamed, title_updated_ms) =
                if title_rank_str(rh.renamed, &rh.title, rh.title_updated_ms)
                    > title_rank_str(lh.renamed, &lh_wire_title, lh.title_updated_ms)
                {
                    (rh.title.clone(), rh.renamed, rh.title_updated_ms)
                } else {
                    (lh.title.clone(), lh.renamed, lh.title_updated_ms)
                };
            let _ = remote.updated_ms;
            // Model stays on this device: ignore remote ChatSyncHeader.model.
            let model = lh.model.clone();
            let lh_wire_fork = sanitize_sync_text(&lh.forked_from, config_dir);
            let forked_from = match (lh_wire_fork.is_empty(), rh.forked_from.is_empty()) {
                (true, false) => rh.forked_from.clone(),
                (false, true) => lh.forked_from.clone(),
                _ if rh.forked_from > lh_wire_fork => rh.forked_from.clone(),
                _ => lh.forked_from.clone(),
            };
            ChatSyncHeader {
                id: remote.id.clone(),
                title,
                created: min_nonzero(lh.created, rh.created),
                model,
                renamed,
                title_updated_ms,
                forked_from,
            }
        }
        (Some(lh), None) => lh.clone(),
        (None, Some(rh)) => {
            let mut h = rh.clone();
            h.id = remote.id.clone();
            h.model.clear();
            if h.title.trim().is_empty() {
                h.title = "Chat".to_string();
            }
            h
        }
        (None, None) => ChatSyncHeader {
            id: remote.id.clone(),
            title: "Chat".to_string(),
            created: remote.updated_ms,
            model: String::new(),
            renamed: false,
            title_updated_ms: 0,
            forked_from: String::new(),
        },
    };
    if header.title.trim().is_empty() {
        header.title = "Chat".to_string();
    }

    // Update ONLY merge-owned fields in raw_header; preserve ALL unknown keys
    // and device-local `cwd`, `model`, `engine` on existing local sessions.
    raw_header.insert("id".into(), json!(header.id));
    raw_header.insert("title".into(), json!(header.title));
    raw_header.insert("created".into(), json!(header.created));
    if header.renamed || raw_header.contains_key("renamed") {
        raw_header.insert("renamed".into(), json!(header.renamed));
    }
    if header.title_updated_ms != header.created || raw_header.contains_key("titleUpdatedMs") {
        raw_header.insert("titleUpdatedMs".into(), json!(header.title_updated_ms));
    }
    if !header.forked_from.is_empty() {
        raw_header.insert("forkedFrom".into(), json!(header.forked_from));
    }
    raw_header
        .entry("cwd".to_string())
        .or_insert_with(|| json!(local_cwd));
    if !header.model.is_empty() {
        raw_header
            .entry("model".to_string())
            .or_insert_with(|| json!(header.model));
    }
    raw_header
        .entry("engine".to_string())
        .or_insert_with(|| json!("native"));

    let mut by_id: BTreeMap<String, ChatSyncMessage> = BTreeMap::new();
    if let Some(loc) = local {
        for msg in loc.messages {
            let canon_id = resolve_alias(aliases, &msg.id).to_string();
            by_id.entry(canon_id).or_insert(msg);
        }
    }
    for msg in &remote.messages {
        let canon_id = resolve_alias(aliases, &msg.id).to_string();
        match by_id.get(&canon_id) {
            None => {
                let mut localized = msg.clone();
                localized.id = canon_id.clone();
                localized.payload = localize_record_value(&msg.payload, config_dir);
                by_id.insert(canon_id, localized);
            }
            Some(existing) => {
                // Never overwrite a local raw payload (inline image or local path)
                // with a sanitized wire copy or OLD_IMAGE_PLACEHOLDER.
                let local_has_img = payload_has_inline_image(&existing.payload);
                let remote_placeholder = payload_contains_old_image_placeholder(&msg.payload);
                if local_has_img && remote_placeholder {
                    continue;
                }
                let local_wire = sanitize_record_value(&existing.payload, config_dir);
                let remote_wire = sanitize_record_value(&msg.payload, config_dir);
                if local_wire == remote_wire
                    && existing.ts_ms == msg.ts_ms
                    && existing.turn_id == msg.turn_id
                    && existing.seq == msg.seq
                {
                    continue;
                }
                let inc_key = (
                    msg.ts_ms,
                    msg.turn_id.as_str(),
                    msg.seq,
                    canonical_json(&remote_wire),
                );
                let cur_key = (
                    existing.ts_ms,
                    existing.turn_id.as_str(),
                    existing.seq,
                    canonical_json(&local_wire),
                );
                if inc_key > cur_key {
                    let mut localized = msg.clone();
                    localized.id = canon_id.clone();
                    localized.payload = localize_record_value(&msg.payload, config_dir);
                    by_id.insert(canon_id, localized);
                }
            }
        }
    }

    let mut messages: Vec<ChatSyncMessage> = by_id.into_values().collect();
    messages.sort_by(|a, b| {
        a.ts_ms
            .cmp(&b.ts_ms)
            .then_with(|| a.turn_id.cmp(&b.turn_id))
            .then_with(|| a.seq.cmp(&b.seq))
            .then_with(|| a.id.cmp(&b.id))
    });
    let max_msg_ts = messages.iter().map(|m| m.ts_ms).max().unwrap_or(0);
    let updated_ms = header.created.max(header.title_updated_ms).max(max_msg_ts);

    let changed =
        orig_raw_header.as_ref() != Some(&raw_header) || orig_messages.as_ref() != Some(&messages);

    let merged = ParsedChat {
        header,
        raw_header,
        local_cwd,
        messages,
        trailing_unclosed_ids,
        has_open_turn,
        turn_open_records,
        extra_raw_lines,
        updated_ms,
    };
    (merged, changed)
}

/// Convenience wrapper for callers without a config dir or alias map.
pub fn merge_chat(local: Option<ParsedChat>, remote: &ChatSyncRecord) -> (ParsedChat, bool) {
    let empty_aliases = BTreeMap::new();
    merge_chat_with_config(local, remote, Path::new(""), &empty_aliases)
}

/// Write a merged chat session atomically using its preserved `raw_header`,
/// raw local message payloads (with `syncId`/`syncTs`/`syncTurn`/`syncSeq`),
/// unknown lines, and `turn_open` crash-recovery markers.
/// Caller must hold [`with_session_lock`].
pub fn write_merged_session_locked(config_dir: &Path, chat: &ParsedChat) -> Result<(), String> {
    if !safe_session_id(&chat.header.id) {
        return Err("invalid session id".into());
    }
    let sessions = config_dir.join("sessions");
    private_dir(&sessions)?;
    let mut buf = Vec::new();
    serde_json::to_writer(&mut buf, &Value::Object(chat.raw_header.clone()))
        .map_err(|e| e.to_string())?;
    buf.push(b'\n');
    for msg in &chat.messages {
        let mut obj = strip_sync_wrapper_keys(&msg.payload);
        if let Some(map) = obj.as_object_mut() {
            map.insert("syncId".into(), json!(msg.id));
            map.insert("syncTs".into(), json!(msg.ts_ms));
            map.insert("syncTurn".into(), json!(msg.turn_id));
            map.insert("syncSeq".into(), json!(msg.seq));
        }
        serde_json::to_writer(&mut buf, &obj).map_err(|e| e.to_string())?;
        buf.push(b'\n');
    }
    for extra in &chat.extra_raw_lines {
        serde_json::to_writer(&mut buf, extra).map_err(|e| e.to_string())?;
        buf.push(b'\n');
    }
    if chat.has_open_turn {
        for rec in &chat.turn_open_records {
            serde_json::to_writer(&mut buf, rec).map_err(|e| e.to_string())?;
            buf.push(b'\n');
        }
    }
    crate::work_file::write_private_atomic(&session_path(config_dir, &chat.header.id), &buf)
}

/// Write a merged chat session under [`with_session_lock`].
pub fn write_merged_session(config_dir: &Path, chat: &ParsedChat) -> Result<(), String> {
    with_session_lock(config_dir, &chat.header.id, || {
        write_merged_session_locked(config_dir, chat)
    })
}

fn pending_merges_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(PENDING_MERGES_DIR)
}

fn pending_merge_path(config_dir: &Path, session_id: &str) -> PathBuf {
    pending_merges_dir(config_dir).join(format!("{session_id}.json"))
}

fn read_pending_merges_locked(
    config_dir: &Path,
    session_id: &str,
) -> Result<Vec<ChatSyncRecord>, String> {
    match crate::sync_recovery::read_json_checked::<Vec<ChatSyncRecord>>(&pending_merge_path(
        config_dir, session_id,
    )) {
        Ok(Some(list)) => Ok(list),
        Ok(None) => Ok(Vec::new()),
        Err(crate::sync_recovery::StoreReadError::Corrupt(_)) => Ok(Vec::new()),
        Err(crate::sync_recovery::StoreReadError::Io(e)) => {
            Err(format!("pending merge queue {session_id}: {e}"))
        }
    }
}

fn append_pending_merge_locked(config_dir: &Path, rec: &ChatSyncRecord) -> Result<(), String> {
    let dir = pending_merges_dir(config_dir);
    private_dir(&dir)?;
    let mut queue = read_pending_merges_locked(config_dir, &rec.id)?;
    queue.push(rec.clone());
    let body = serde_json::to_vec_pretty(&queue).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&pending_merge_path(config_dir, &rec.id), &body)
}

fn remove_pending_merge_locked(config_dir: &Path, session_id: &str) {
    let path = pending_merge_path(config_dir, session_id);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    prune_empty_dir(&pending_merges_dir(config_dir));
}

/// Number of queued incoming chat merges waiting for `session_id`'s open turn to close.
pub fn pending_merge_count(config_dir: &Path, session_id: &str) -> usize {
    if !safe_session_id(session_id) {
        return 0;
    }
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_pending_merges_locked(config_dir, session_id)
        .map(|q| q.len())
        .unwrap_or(0)
}

/// Outcome of applying an incoming remote chat record under the per-session lock.
#[derive(Debug, Clone)]
pub enum ChatApplyOutcome {
    /// Local session has an open turn; record was durably queued in
    /// `mesh-pending-merges/<id>.json` and will drain when the turn closes or on startup.
    Deferred,
    /// Merge produced no change; file was NOT rewritten.
    NoOp(Option<ParsedChat>),
    /// Merge changed the session and wrote it atomically.
    Applied(ParsedChat, Vec<(String, String)>),
    /// Remote deletion tombstone applied under the session lock (`true` if local files existed).
    Deleted(bool),
}

/// Safely apply one remote chat record under [`with_session_lock`]:
/// Lock -> re-read raw local session -> defer if `turn_open` (unless
/// `allow_open_turn_merge`) -> merge with any queued records -> atomic temp write
/// + flush + rename (skipping rewrite on no-op) -> unlock.
pub fn apply_remote_chat_locked(
    config_dir: &Path,
    rec: &ChatSyncRecord,
    allow_open_turn_merge: bool,
) -> Result<ChatApplyOutcome, String> {
    if !safe_session_id(&rec.id) {
        return Ok(ChatApplyOutcome::NoOp(None));
    }
    with_session_lock(config_dir, &rec.id, || {
        let path = session_path(config_dir, &rec.id);
        let local = parse_local_session(&path, &rec.id, config_dir);
        if !allow_open_turn_merge && local.as_ref().is_some_and(|c| c.has_open_turn) {
            let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            append_pending_merge_locked(config_dir, rec)?;
            return Ok(ChatApplyOutcome::Deferred);
        }
        if rec.deleted {
            if local
                .as_ref()
                .is_some_and(|c| c.updated_ms > rec.deleted_at_ms)
            {
                return Ok(ChatApplyOutcome::NoOp(local));
            }
            let removed = remove_session_files(config_dir, &rec.id)?;
            let _ = remove_pending_for_session(config_dir, &rec.id);
            let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            remove_pending_merge_locked(config_dir, &rec.id);
            return Ok(ChatApplyOutcome::Deleted(removed));
        }
        let (queued, aliases) = {
            let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let q = read_pending_merges_locked(config_dir, &rec.id)?;
            let a = read_all_aliases_locked(config_dir)
                .ok()
                .and_then(|mut all| all.remove(&rec.id))
                .unwrap_or_default();
            (q, a)
        };
        let mut current = local;
        let mut any_changed = false;
        let mut newest_tombstone_ms = 0u64;
        for pending in queued.iter().chain(std::iter::once(rec)) {
            if pending.deleted {
                newest_tombstone_ms = newest_tombstone_ms.max(pending.deleted_at_ms);
                continue;
            }
            let (merged, changed) = merge_chat_with_config(current, pending, config_dir, &aliases);
            any_changed |= changed;
            current = Some(merged);
        }
        // Process queued deletions with the same timestamp rules as drain:
        // a tombstone wins only when it is at least as new as the final merge.
        if newest_tombstone_ms > 0
            && current
                .as_ref()
                .is_none_or(|c| c.updated_ms <= newest_tombstone_ms)
        {
            let removed = remove_session_files(config_dir, &rec.id)?;
            let _ = remove_pending_for_session(config_dir, &rec.id);
            let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            remove_pending_merge_locked(config_dir, &rec.id);
            return Ok(ChatApplyOutcome::Deleted(removed));
        }
        let mut alias_pairs = Vec::new();
        if let Some(ref mut chat) = current {
            let repaired = repair_provable_partial_duplicates(chat, config_dir);
            if !repaired.is_empty() {
                any_changed = true;
                alias_pairs = repaired;
            }
        }
        if any_changed && let Some(ref chat) = current {
            write_merged_session_locked(config_dir, chat)?;
            if !alias_pairs.is_empty() {
                let _ = record_sync_aliases(config_dir, &rec.id, &alias_pairs);
            }
        }
        if !queued.is_empty() {
            let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            remove_pending_merge_locked(config_dir, &rec.id);
        }
        if any_changed && let Some(chat) = current {
            Ok(ChatApplyOutcome::Applied(chat, alias_pairs))
        } else {
            Ok(ChatApplyOutcome::NoOp(current))
        }
    })
}

/// Drain durably queued remote merges for `session_id` (called when a turn
/// closes, or on startup after a crash). Returns `Ok(true)` if the session file
/// changed. Honors `chat_sync_policy` exclusions unconditionally.
pub fn drain_pending_merges_for_session(
    config_dir: &Path,
    session_id: &str,
    allow_open_turn_merge: bool,
) -> Result<bool, String> {
    if !safe_session_id(session_id) {
        return Ok(false);
    }
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    if !crate::chat_sync_policy::chat_sync_allowed(&policy, session_id) {
        let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        remove_pending_merge_locked(config_dir, session_id);
        return Ok(false);
    }
    let changed = with_session_lock(config_dir, session_id, || {
        let (queued, aliases) = {
            let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let q = read_pending_merges_locked(config_dir, session_id)?;
            if q.is_empty() {
                return Ok(false);
            }
            let a = read_all_aliases_locked(config_dir)
                .ok()
                .and_then(|mut all| all.remove(session_id))
                .unwrap_or_default();
            (q, a)
        };
        let path = session_path(config_dir, session_id);
        let local = parse_local_session(&path, session_id, config_dir);
        if !allow_open_turn_merge && local.as_ref().is_some_and(|c| c.has_open_turn) {
            return Ok(false);
        }
        let mut current = local;
        let mut any_changed = false;
        let mut newest_tombstone_ms = 0u64;
        for pending in &queued {
            if pending.deleted {
                newest_tombstone_ms = newest_tombstone_ms.max(pending.deleted_at_ms);
                continue;
            }
            let (merged, ch) = merge_chat_with_config(current, pending, config_dir, &aliases);
            any_changed |= ch;
            current = Some(merged);
        }
        // Resolve queued tombstones against the FINAL merged timestamp so a
        // newer live update after a tombstone in the queue still wins.
        let deleted = newest_tombstone_ms > 0
            && current
                .as_ref()
                .is_none_or(|c| c.updated_ms <= newest_tombstone_ms);
        if deleted {
            let _ = remove_session_files(config_dir, session_id);
            any_changed = true;
        } else if any_changed && let Some(ref chat) = current {
            let mut chat = chat.clone();
            let repaired = repair_provable_partial_duplicates(&mut chat, config_dir);
            write_merged_session_locked(config_dir, &chat)?;
            if !repaired.is_empty() {
                let _ = record_sync_aliases(config_dir, session_id, &repaired);
            }
        }
        let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        remove_pending_merge_locked(config_dir, session_id);
        Ok(any_changed)
    })?;
    if changed {
        let _ = rebuild_session_search_index(config_dir);
    }
    Ok(changed)
}

/// Drain every pending chat merge queued before a restart/crash (preserving any
/// `turn_open` markers intact). Returns the number of sessions updated.
pub fn drain_pending_merges_on_startup(config_dir: &Path) -> Result<usize, String> {
    let dir = pending_merges_dir(config_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(0);
    };
    let mut updated = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if drain_pending_merges_for_session(config_dir, id, true)? {
            updated += 1;
        }
    }
    Ok(updated)
}

/// Scan all valid attachments under `sessions/<id>/attach/<name>`. Returns
/// `(present_keys, safe_records)` where `present_keys` includes skipped secret
/// or oversized files so they are never falsely tombstoned.
pub fn scan_live_attachments(
    config_dir: &Path,
) -> (BTreeSet<String>, BTreeMap<String, AttachmentSyncRecord>) {
    let mut present = BTreeSet::new();
    let mut safe = BTreeMap::new();
    let mut cache = crate::mesh_scan_cache::load(config_dir);
    let mut cache_dirty = false;
    let mut index = crate::mesh_blob_index::load(config_dir);
    let mut index_dirty = false;
    let now = crate::mesh_blob_index::now_ms();
    let Ok(sessions) = fs::read_dir(config_dir.join("sessions")) else {
        return (present, safe);
    };
    for session_entry in sessions.flatten() {
        let Some(session_id) = session_entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !safe_session_id(&session_id) {
            continue;
        }
        let s_path = session_entry.path();
        let Ok(s_meta) = fs::symlink_metadata(&s_path) else {
            continue;
        };
        if s_meta.file_type().is_symlink() || !s_meta.is_dir() {
            continue;
        }
        let dir = s_path.join("attach");
        let Ok(d_meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if d_meta.file_type().is_symlink() || !d_meta.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        for file_entry in files.flatten() {
            let Some(name) = file_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !safe_attach_name(&name) {
                continue;
            }
            let f_path = file_entry.path();
            let Some((size, mtime_ns, file_id)) = crate::mesh_scan_cache::file_stat(&f_path) else {
                continue;
            };
            let key = format!("{session_id}/{name}");
            present.insert(key.clone());
            let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
            if size > max_bytes {
                continue;
            }
            let rel = crate::mesh_scan_cache::ScanCache::rel_key(config_dir, &f_path);
            let (sha256, eligible) = if let Some(hit) =
                crate::mesh_scan_cache::cached_if_fresh(&cache, &rel, size, mtime_ns, file_id)
            {
                (hit.sha256.clone(), hit.eligible)
            } else {
                crate::mesh_scan_cache::note_content_read();
                let Ok(bytes) = fs::read(&f_path) else {
                    continue;
                };
                let eligible = attachment_safe_to_sync(&name, &bytes);
                let sha256 = if eligible {
                    crate::mesh_scan_cache::note_content_hash();
                    sha256_bytes(&bytes)
                } else {
                    String::new()
                };
                cache.entries.insert(
                    rel.clone(),
                    crate::mesh_scan_cache::ScanCacheEntry {
                        size,
                        mtime_ns,
                        sha256: sha256.clone(),
                        eligible,
                        file_id,
                    },
                );
                cache_dirty = true;
                (sha256, eligible)
            };
            if !eligible || sha256.is_empty() {
                continue;
            }
            index.insert(&sha256, &rel, now);
            index_dirty = true;
            safe.insert(
                key,
                AttachmentSyncRecord {
                    session_id: session_id.clone(),
                    name,
                    sha256,
                    size,
                    updated_ms: file_mtime_ms(&f_path),
                    deleted: false,
                    deleted_at_ms: 0,
                },
            );
        }
    }
    if cache_dirty {
        let _ = crate::mesh_scan_cache::save(config_dir, &cache);
    }
    if index_dirty {
        let _ = crate::mesh_blob_index::save(config_dir, &index);
    }
    (present, safe)
}

/// Find any safe local attachment copy whose content hash equals `sha256`.
/// Only an allowed (syncing) chat can serve bytes; if an allowed chat has
/// identical bytes, that copy is used even when an excluded chat also has them.
pub fn find_local_blob_path(config_dir: &Path, sha256: &str) -> Option<PathBuf> {
    if !valid_sha256_hex(sha256) {
        return None;
    }
    let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    if let Some(path) = crate::mesh_blob_index::lookup(config_dir, sha256) {
        if let Ok(meta) = fs::symlink_metadata(&path) {
            if !meta.file_type().is_symlink() && meta.is_file() && meta.len() <= max_bytes {
                return Some(path);
            }
        }
    }
    // Controlled single rebuild when the index misses.
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let sessions = fs::read_dir(config_dir.join("sessions")).ok()?;
    let mut index = crate::mesh_blob_index::load(config_dir);
    let now = crate::mesh_blob_index::now_ms();
    let mut found = None;
    for session_entry in sessions.flatten() {
        let session_id = session_entry.file_name().to_str()?.to_string();
        if !safe_session_id(&session_id) {
            continue;
        }
        if !crate::chat_sync_policy::chat_sync_allowed(&policy, &session_id) {
            continue;
        }
        let dir = session_entry.path().join("attach");
        let Ok(d_meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if d_meta.file_type().is_symlink() || !d_meta.is_dir() {
            continue;
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        for file_entry in files.flatten() {
            let Some(name) = file_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if !safe_attach_name(&name) {
                continue;
            }
            let path = file_entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > max_bytes {
                continue;
            }
            let Ok((head, total)) =
                crate::mesh_blob_index::read_range(&path, 0, max_bytes as usize + 1)
            else {
                continue;
            };
            if total > max_bytes {
                continue;
            }
            if attachment_safe_to_sync(&name, &head) && sha256_bytes(&head) == sha256 {
                let rel = crate::mesh_scan_cache::ScanCache::rel_key(config_dir, &path);
                index.insert(sha256, &rel, now);
                found = Some(path);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    if found.is_some() {
        let _ = crate::mesh_blob_index::save(config_dir, &index);
    }
    found
}

/// If the target file or any safe local attachment already has `sha256`, ensure
/// `sessions/<session_id>/attach/<name>` exists with those bytes. Returns `Ok(true)`
/// if the target is satisfied locally (no transfer needed).
pub fn copy_existing_blob_to_target(
    config_dir: &Path,
    sha256: &str,
    session_id: &str,
    name: &str,
) -> Result<bool, String> {
    if !valid_sha256_hex(sha256) || !safe_session_id(session_id) || !safe_attach_name(name) {
        return Err("invalid attachment target".into());
    }
    let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    let target = attach_file_path(config_dir, session_id, name);
    if target.is_file()
        && let Ok(meta) = fs::symlink_metadata(&target)
        && !meta.file_type().is_symlink()
        && meta.len() <= max_bytes
        && let Ok(bytes) = fs::read(&target)
        && sha256_bytes(&bytes) == sha256
    {
        return Ok(true);
    }
    let Some(src) = find_local_blob_path(config_dir, sha256) else {
        return Ok(false);
    };
    let Ok(src_meta) = fs::symlink_metadata(&src) else {
        return Ok(false);
    };
    if src_meta.file_type().is_symlink() || !src_meta.is_file() {
        return Ok(false);
    }
    let bytes = fs::read(&src).map_err(|e| format!("read blob: {e}"))?;
    // Never copy bytes that no longer match the requested content hash.
    if sha256_bytes(&bytes) != sha256 {
        return Ok(false);
    }
    if !attachment_safe_to_sync(name, &bytes) {
        return Ok(false);
    }
    private_dir(&attach_dir(config_dir, session_id))?;
    crate::work_file::write_private_atomic(&target, &bytes)?;
    Ok(true)
}

/// Read one chunk of a safe local content-addressed attachment blob.
pub fn read_local_blob_chunk(
    config_dir: &Path,
    sha256: &str,
    offset: u64,
    max_bytes: usize,
) -> Result<Option<BlobChunk>, String> {
    if !valid_sha256_hex(sha256) {
        return Err("invalid blob sha256".into());
    }
    let max_bytes = max_bytes.clamp(MIN_BLOB_CHUNK_BYTES, MAX_BLOB_CHUNK_BYTES);
    let Some(path) = find_local_blob_path(config_dir, sha256) else {
        return Ok(None);
    };
    let (bytes, total_size) = crate::mesh_blob_index::read_range(&path, offset, max_bytes)?;
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(Some(BlobChunk {
        sha256: sha256.to_string(),
        total_size,
        offset,
        data_b64,
    }))
}

fn read_pending_locked(config_dir: &Path) -> Result<Vec<PendingAttachment>, String> {
    match fs::read_to_string(pending_path(config_dir)) {
        Ok(raw) if raw.trim().is_empty() => Ok(Vec::new()),
        Ok(raw) => {
            serde_json::from_str(&raw).map_err(|e| format!("{PENDING_ATTACHMENTS_FILE}: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{PENDING_ATTACHMENTS_FILE}: {e}")),
    }
}

fn write_pending_locked(config_dir: &Path, list: &[PendingAttachment]) -> Result<(), String> {
    if list.is_empty() {
        let path = pending_path(config_dir);
        if path.exists() {
            let _ = fs::remove_file(path);
        }
        return Ok(());
    }
    private_dir(config_dir)?;
    let body = serde_json::to_vec_pretty(list).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&pending_path(config_dir), &body)
}

/// Record a pending attachment target awaiting blob download.
pub fn add_pending_attachment(config_dir: &Path, rec: &AttachmentSyncRecord) -> Result<(), String> {
    let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    if !safe_session_id(&rec.session_id)
        || !safe_attach_name(&rec.name)
        || !valid_sha256_hex(&rec.sha256)
        || rec.size > max_bytes
    {
        return Err("invalid pending attachment".into());
    }
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    if !crate::chat_sync_policy::chat_sync_allowed(&policy, &rec.session_id) {
        return Ok(());
    }
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read_pending_locked(config_dir)?;
    if let Some(existing) = list
        .iter_mut()
        .find(|p| p.session_id == rec.session_id && p.name == rec.name)
    {
        if existing.sha256 == rec.sha256
            && existing.size == rec.size
            && existing.updated_ms >= rec.updated_ms
        {
            return Ok(());
        }
        existing.sha256 = rec.sha256.clone();
        existing.size = rec.size;
        existing.updated_ms = rec.updated_ms;
    } else {
        list.push(PendingAttachment {
            session_id: rec.session_id.clone(),
            name: rec.name.clone(),
            sha256: rec.sha256.clone(),
            size: rec.size,
            updated_ms: rec.updated_ms,
            error_category: String::new(),
            attempts: 0,
            next_retry_ms: 0,
        });
    }
    write_pending_locked(config_dir, &list)
}

/// Remove one pending target (e.g. deleted locally or by peer tombstone).
pub fn remove_pending_attachment(
    config_dir: &Path,
    session_id: &str,
    name: &str,
) -> Result<(), String> {
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read_pending_locked(config_dir)?;
    let before = list.len();
    list.retain(|p| !(p.session_id == session_id && p.name == name));
    if list.len() != before {
        write_pending_locked(config_dir, &list)?;
    }
    Ok(())
}

/// Remove all pending targets belonging to `session_id`.
pub fn remove_pending_for_session(config_dir: &Path, session_id: &str) -> Result<(), String> {
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read_pending_locked(config_dir)?;
    let before = list.len();
    list.retain(|p| p.session_id != session_id);
    if list.len() != before {
        write_pending_locked(config_dir, &list)?;
    }
    Ok(())
}

/// Record a per-blob pull failure and schedule the next retry (1–60s, jittered).
pub fn note_blob_retry(config_dir: &Path, sha256: &str, category: &str, now_ms: u64) {
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut list) = read_pending_locked(config_dir) else {
        return;
    };
    let mut dirty = false;
    for p in &mut list {
        if p.sha256 != sha256 {
            continue;
        }
        p.attempts = p.attempts.saturating_add(1);
        p.error_category = category.to_string();
        let shift = p.attempts.min(6);
        let base = 1000u64.saturating_mul(1u64 << shift).min(60_000);
        let jitter = (now_ms ^ (p.attempts as u64).wrapping_mul(1103515245)) % 500;
        // First miss retries on the next sync so a dropped chunk can resume at once.
        p.next_retry_ms = if p.attempts <= 1 {
            now_ms
        } else {
            now_ms.saturating_add(base.saturating_add(jitter).clamp(1000, 60_000))
        };
        dirty = true;
    }
    if dirty {
        let _ = write_pending_locked(config_dir, &list);
    }
}

/// True when this hash is still waiting and its retry window has not opened.
pub fn blob_retry_waiting(config_dir: &Path, sha256: &str, now_ms: u64) -> bool {
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_pending_locked(config_dir)
        .ok()
        .into_iter()
        .flatten()
        .any(|p| p.sha256 == sha256 && p.next_retry_ms > now_ms)
}

/// Unique blob hashes currently waiting to be pulled for allowed chats only.
/// Large attachments are deferred until [`request_blob_download`] unless
/// `include_lazy` is true (manual open / Sync-now force).
pub fn pending_blob_hashes(config_dir: &Path) -> Vec<String> {
    pending_blob_hashes_filtered(config_dir, false)
}

/// Like [`pending_blob_hashes`], optionally including deferred lazy blobs.
pub fn pending_blob_hashes_filtered(config_dir: &Path, include_lazy: bool) -> Vec<String> {
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let requested = load_blob_requests(config_dir);
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut list) = read_pending_locked(config_dir) else {
        return Vec::new();
    };
    let before = list.len();
    list.retain(|p| crate::chat_sync_policy::chat_sync_allowed(&policy, &p.session_id));
    if list.len() != before {
        let _ = write_pending_locked(config_dir, &list);
    }
    let mut seen = BTreeSet::new();
    for p in list {
        let auto = crate::mesh_blob_index::should_auto_pull(p.size);
        if include_lazy || auto || requested.contains(&p.sha256) {
            seen.insert(p.sha256);
        }
    }
    seen.into_iter().collect()
}

const BLOB_REQUESTS_FILE: &str = "mesh-blob-requests.json";

fn blob_requests_path(config_dir: &Path) -> PathBuf {
    config_dir.join(BLOB_REQUESTS_FILE)
}

fn load_blob_requests(config_dir: &Path) -> BTreeSet<String> {
    match fs::read_to_string(blob_requests_path(config_dir)) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => BTreeSet::new(),
    }
}

fn save_blob_requests(config_dir: &Path, set: &BTreeSet<String>) -> Result<(), String> {
    if set.is_empty() {
        let _ = fs::remove_file(blob_requests_path(config_dir));
        return Ok(());
    }
    private_dir(config_dir)?;
    let body = serde_json::to_vec_pretty(set).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&blob_requests_path(config_dir), &body)
}

/// Mark a deferred (lazy) attachment for download on the next sync or immediate pull.
pub fn request_blob_download(config_dir: &Path, sha256: &str) -> Result<(), String> {
    if !valid_sha256_hex(sha256) {
        return Err("invalid blob sha256".into());
    }
    let mut set = load_blob_requests(config_dir);
    set.insert(sha256.to_string());
    save_blob_requests(config_dir, &set)
}

/// Outcome of asking for a deferred attachment's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BlobFetchStatus {
    /// File is already on this computer.
    Ready,
    /// Download was requested; sync will pull when a peer that holds it is online.
    Pulling,
    /// No paired peer is reachable to serve the bytes.
    UnavailableOffline,
}

/// Pending deferred attachments for one chat (metadata present, bytes not yet local).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferredAttachment {
    pub session_id: String,
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

/// List deferred (lazy) attachments still waiting for bytes in `session_id`.
pub fn list_deferred_attachments(config_dir: &Path, session_id: &str) -> Vec<DeferredAttachment> {
    if !safe_session_id(session_id) {
        return Vec::new();
    }
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    if !crate::chat_sync_policy::chat_sync_allowed(&policy, session_id) {
        return Vec::new();
    }
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(list) = read_pending_locked(config_dir) else {
        return Vec::new();
    };
    list.into_iter()
        .filter(|p| {
            p.session_id == session_id
                && !crate::mesh_blob_index::should_auto_pull(p.size)
                && !attach_file_path(config_dir, &p.session_id, &p.name).is_file()
        })
        .map(|p| DeferredAttachment {
            session_id: p.session_id,
            name: p.name,
            sha256: p.sha256,
            size: p.size,
        })
        .collect()
}

/// Look up a pending attachment by chat + filename.
pub fn pending_attachment_for(
    config_dir: &Path,
    session_id: &str,
    name: &str,
) -> Option<PendingAttachment> {
    if !safe_session_id(session_id) || !safe_attach_name(name) {
        return None;
    }
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(list) = read_pending_locked(config_dir) else {
        return None;
    };
    list.into_iter()
        .find(|p| p.session_id == session_id && p.name == name)
}

/// Request (or confirm) bytes for a deferred attachment. Callers wake sync after
/// [`BlobFetchStatus::Pulling`]. When `any_peer_online` is false, returns
/// [`BlobFetchStatus::UnavailableOffline`] after recording the request so Retry works later.
pub fn ensure_attachment_bytes(
    config_dir: &Path,
    session_id: &str,
    name: &str,
    any_peer_online: bool,
) -> Result<BlobFetchStatus, String> {
    if attach_file_path(config_dir, session_id, name).is_file() {
        return Ok(BlobFetchStatus::Ready);
    }
    let Some(pending) = pending_attachment_for(config_dir, session_id, name) else {
        return Err("That attachment is not waiting on another device.".into());
    };
    request_blob_download(config_dir, &pending.sha256)?;
    if !any_peer_online {
        return Ok(BlobFetchStatus::UnavailableOffline);
    }
    Ok(BlobFetchStatus::Pulling)
}

/// Whether a pending hash is waiting but deferred as lazy (too large for auto-pull).
pub fn lazy_blob_waiting(config_dir: &Path, sha256: &str) -> bool {
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(list) = read_pending_locked(config_dir) else {
        return false;
    };
    list.iter().any(|p| {
        p.sha256 == sha256
            && crate::chat_sync_policy::chat_sync_allowed(&policy, &p.session_id)
            && !crate::mesh_blob_index::should_auto_pull(p.size)
    })
}

/// Length of an already-downloaded partial blob on disk (for resume).
pub fn partial_blob_len(config_dir: &Path, sha256: &str) -> u64 {
    if !valid_sha256_hex(sha256) {
        return 0;
    }
    // Prefer first-missing from bitmap when present.
    if let Some(manifest) = crate::mesh_blob_index::load_manifest(config_dir, sha256) {
        let (offset, _) =
            crate::mesh_blob_index::resume_offset(config_dir, sha256, manifest.total_size);
        return offset;
    }
    fs::symlink_metadata(part_blob_path(config_dir, sha256))
        .ok()
        .filter(|m| !m.file_type().is_symlink() && m.is_file())
        .map_or(0, |m| m.len())
}

/// Append one chunk of an expected pending attachment blob and finalize all
/// matching targets once the SHA-256 matches.
///
/// Upgraded peers may send out-of-order chunks tracked by a persisted bitmap.
/// Legacy sequential peers keep appending from `partial_blob_len`. Per-chunk
/// `fsync` is skipped; the part file is synced once before the atomic rename.
pub fn receive_blob_chunk(
    config_dir: &Path,
    chunk: &BlobChunk,
) -> Result<BlobReceiveOutcome, String> {
    if !valid_sha256_hex(&chunk.sha256) {
        return Err("invalid blob sha256".into());
    }
    let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    if chunk.total_size > max_bytes {
        return Err("attachment blob exceeds size cap".into());
    }
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let _guard = PENDING_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read_pending_locked(config_dir)?;
    let targets: Vec<PendingAttachment> = list
        .iter()
        .filter(|p| {
            p.sha256 == chunk.sha256
                && crate::chat_sync_policy::chat_sync_allowed(&policy, &p.session_id)
        })
        .cloned()
        .collect();
    let any_for_hash = list.iter().any(|p| p.sha256 == chunk.sha256);
    if !any_for_hash {
        return Err("unrequested attachment blob".into());
    }
    if targets.is_empty() {
        list.retain(|p| p.sha256 != chunk.sha256);
        write_pending_locked(config_dir, &list)?;
        return Ok(BlobReceiveOutcome {
            complete: true,
            written_targets: Vec::new(),
        });
    }
    if targets.iter().any(|t| t.size != chunk.total_size) {
        return Err("attachment blob size mismatch".into());
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(chunk.data_b64.trim())
        .map_err(|_| "invalid blob chunk base64".to_string())?;
    if decoded.len() > MAX_BLOB_CHUNK_BYTES {
        return Err("blob chunk exceeds max chunk size".into());
    }
    let end = chunk
        .offset
        .checked_add(decoded.len() as u64)
        .ok_or_else(|| "blob chunk offset overflow".to_string())?;
    if end > chunk.total_size {
        return Err("blob chunk extends past total size".into());
    }

    let dir = blobs_dir(config_dir);
    private_dir(&dir)?;
    let part = part_blob_path(config_dir, &chunk.sha256);
    let chunks_n = crate::mesh_blob_index::chunk_count(chunk.total_size);
    let idx = crate::mesh_blob_index::chunk_index(chunk.offset);
    let chunk_hash = crate::mesh_blob_index::chunk_sha256(&decoded);

    let mut bitmap = crate::mesh_blob_index::load_bitmap(config_dir, &chunk.sha256);
    let mut manifest = crate::mesh_blob_index::load_manifest(config_dir, &chunk.sha256)
        .unwrap_or_else(|| crate::mesh_blob_index::ChunkManifest {
            total_size: chunk.total_size,
            chunk_hashes: vec![String::new(); chunks_n.max(1)],
        });
    if manifest.chunk_hashes.len() != chunks_n.max(1) && chunks_n > 0 {
        manifest.chunk_hashes = vec![String::new(); chunks_n];
        manifest.total_size = chunk.total_size;
    }

    let using_bitmap = !bitmap.bits.is_empty() || chunk.offset == 0;
    if !using_bitmap || (bitmap.bits.is_empty() && chunk.offset > 0) {
        // Legacy sequential: offset must equal current length.
        let cur_len = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if cur_len != chunk.offset {
            return Err(format!(
                "blob chunk offset mismatch: expected {cur_len}, got {}",
                chunk.offset
            ));
        }
    } else if !bitmap.bits.is_empty() && bitmap.get(idx) {
        // Idempotent replay of an already-verified chunk.
        let part_len = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if bitmap.all_set(chunks_n) && part_len >= chunk.total_size {
            // Fall through to finalize.
        } else {
            return Ok(BlobReceiveOutcome::default());
        }
    }

    crate::mesh_blob_index::write_chunk_at(&part, chunk.offset, &decoded, chunk.total_size)?;

    // Only mark a chunk complete when writes have reached the end of its
    // span. Do not persist an empty bitmap: sequential mid-chunk progress
    // resumes from the part file's length instead.
    let chunk_start = (idx as u64) * BLOB_CHUNK_BYTES as u64;
    let chunk_end = chunk_start
        .saturating_add(BLOB_CHUNK_BYTES as u64)
        .min(chunk.total_size);
    let covers_chunk = end >= chunk_end;
    if chunks_n > 0 && covers_chunk {
        if bitmap.bits.is_empty() {
            bitmap = crate::mesh_blob_index::ChunkBitmap::new(chunks_n);
        }
        bitmap.set(idx);
        if idx < manifest.chunk_hashes.len() {
            use std::io::Seek;
            let span_len = chunk_end.saturating_sub(chunk_start) as usize;
            let mut full = vec![0u8; span_len];
            let mut file = fs::File::open(&part).map_err(|e| format!("open part: {e}"))?;
            file.seek(std::io::SeekFrom::Start(chunk_start))
                .map_err(|e| format!("seek part: {e}"))?;
            file.read_exact(&mut full)
                .map_err(|e| format!("read part span: {e}"))?;
            manifest.chunk_hashes[idx] = crate::mesh_blob_index::chunk_sha256(&full);
        } else {
            let _ = chunk_hash;
        }
        crate::mesh_blob_index::save_bitmap(config_dir, &chunk.sha256, &bitmap)?;
        crate::mesh_blob_index::save_manifest(config_dir, &chunk.sha256, &manifest)?;
    }

    let part_len = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let complete = if chunks_n == 0 {
        chunk.total_size == 0
    } else if !bitmap.bits.is_empty() {
        bitmap.all_set(chunks_n) && part_len >= chunk.total_size
    } else {
        part_len >= chunk.total_size && end >= chunk.total_size
    };
    if !complete {
        return Ok(BlobReceiveOutcome::default());
    }

    // Single fsync before finalize / atomic rename into attach/.
    crate::mesh_blob_index::fsync_path(&part)?;

    let mut all = Vec::with_capacity(chunk.total_size as usize);
    fs::File::open(&part)
        .and_then(|f| f.take(max_bytes + 1).read_to_end(&mut all))
        .map_err(|e| format!("read completed blob: {e}"))?;
    if all.len() as u64 != chunk.total_size || sha256_bytes(&all) != chunk.sha256 {
        let _ = fs::remove_file(&part);
        let _ = fs::remove_file(crate::mesh_blob_index::bitmap_path(
            config_dir,
            &chunk.sha256,
        ));
        let _ = fs::remove_file(crate::mesh_blob_index::manifest_path(
            config_dir,
            &chunk.sha256,
        ));
        return Err("attachment blob hash mismatch".into());
    }

    let mut written_targets = Vec::new();
    for target in &targets {
        if !attachment_safe_to_sync(&target.name, &all) {
            continue;
        }
        private_dir(&attach_dir(config_dir, &target.session_id))?;
        let dest = attach_file_path(config_dir, &target.session_id, &target.name);
        crate::work_file::write_private_atomic(&dest, &all)?;
        crate::mesh_blob_index::record(
            config_dir,
            &chunk.sha256,
            &dest,
            crate::mesh_blob_index::now_ms(),
        );
        let mut cache = crate::mesh_scan_cache::load(config_dir);
        cache.invalidate_path(&crate::mesh_scan_cache::ScanCache::rel_key(
            config_dir, &dest,
        ));
        let _ = crate::mesh_scan_cache::save(config_dir, &cache);
        written_targets.push((
            target.session_id.clone(),
            target.name.clone(),
            target.sha256.clone(),
            target.size,
        ));
    }
    let _ = fs::remove_file(&part);
    let _ = fs::remove_file(crate::mesh_blob_index::bitmap_path(
        config_dir,
        &chunk.sha256,
    ));
    let _ = fs::remove_file(crate::mesh_blob_index::manifest_path(
        config_dir,
        &chunk.sha256,
    ));
    list.retain(|p| p.sha256 != chunk.sha256);
    write_pending_locked(config_dir, &list)?;
    Ok(BlobReceiveOutcome {
        complete: true,
        written_targets,
    })
}

/// Remove orphaned files from `mesh-blobs/` that are not referenced by any
/// pending attachment OR any unresolved synced conflict copy.
pub fn gc_unreferenced_blobs(config_dir: &Path) -> usize {
    let dir = blobs_dir(config_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return 0;
    };
    let mut keep: BTreeSet<String> = pending_blob_hashes(config_dir).into_iter().collect();
    for sha in crate::sync_conflicts::referenced_conflict_blob_hashes(config_dir) {
        keep.insert(sha);
    }
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let hash = name
            .strip_prefix(".part-")
            .unwrap_or(&name)
            .to_ascii_lowercase();
        if !valid_sha256_hex(&hash) {
            continue;
        }
        if !keep.contains(&hash) && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Remove one attachment file and prune empty parent directories.
pub fn remove_attachment_file(
    config_dir: &Path,
    session_id: &str,
    name: &str,
) -> Result<bool, String> {
    if !safe_session_id(session_id) || !safe_attach_name(name) {
        return Ok(false);
    }
    let file = attach_file_path(config_dir, session_id, name);
    let mut removed = false;
    if let Ok(meta) = fs::symlink_metadata(&file)
        && !meta.file_type().is_symlink()
        && meta.is_file()
    {
        fs::remove_file(&file).map_err(|e| format!("remove attachment: {e}"))?;
        removed = true;
    }
    prune_empty_dir(&attach_dir(config_dir, session_id));
    prune_empty_dir(&config_dir.join("sessions").join(session_id));
    Ok(removed)
}

/// Remove a chat JSONL file and its session folder (`attach/`, etc.).
pub fn remove_session_files(config_dir: &Path, session_id: &str) -> Result<bool, String> {
    if !safe_session_id(session_id) {
        return Ok(false);
    }
    let mut removed = false;
    let jsonl = session_path(config_dir, session_id);
    if let Ok(meta) = fs::symlink_metadata(&jsonl)
        && !meta.file_type().is_symlink()
        && meta.is_file()
    {
        fs::remove_file(&jsonl).map_err(|e| format!("remove session file: {e}"))?;
        removed = true;
    }
    let dir = config_dir.join("sessions").join(session_id);
    if let Ok(meta) = fs::symlink_metadata(&dir)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        fs::remove_dir_all(&dir).map_err(|e| format!("remove session dir: {e}"))?;
        removed = true;
    }
    Ok(removed)
}

fn prune_empty_dir(dir: &Path) {
    if let Ok(mut rd) = fs::read_dir(dir)
        && rd.next().is_none()
    {
        let _ = fs::remove_dir(dir);
    }
}

/// AAD chunk identifier for one attachment blob chunk.
pub fn blob_chunk_id(sha256: &str, offset: u64) -> String {
    format!("{ATTACH_BLOB_CHUNK_PREFIX}{sha256}:{offset}")
}

/// Seal one [`BlobChunk`] under the pairing root key and epoch, matching
/// [`crate::amr::AmrStore::seal_delta`] key derivation.
pub fn seal_blob_chunk(
    chunk: &BlobChunk,
    root_key: &SyncRootKey,
    epoch: u64,
    hub_id: &str,
    sender_id: &str,
    recipient_id: &str,
) -> Result<SyncEnvelope, String> {
    let peer_id = if sender_id == hub_id {
        recipient_id
    } else {
        sender_id
    };
    let epoch_key = root_key
        .derive_epoch_key(epoch, hub_id, peer_id)
        .map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(chunk).map_err(|e| e.to_string())?;
    let aad = SyncChunkAad {
        hub_id: hub_id.to_string(),
        sender_id: sender_id.to_string(),
        recipient_id: recipient_id.to_string(),
        chunk_id: blob_chunk_id(&chunk.sha256, chunk.offset),
        seq: chunk.offset,
    };
    epoch_key
        .seal_chunk(&aad, &bytes)
        .map_err(|e| e.to_string())
}

/// Open and authenticate an E2EE [`SyncEnvelope`] carrying a [`BlobChunk`].
pub fn open_sealed_blob_chunk(
    envelope: &SyncEnvelope,
    root_key: &SyncRootKey,
    min_epoch: u64,
    expected_aad: &SyncChunkAad,
) -> Result<BlobChunk, String> {
    let peer_id = if expected_aad.sender_id == expected_aad.hub_id {
        &expected_aad.recipient_id
    } else {
        &expected_aad.sender_id
    };
    let epoch_key = root_key
        .derive_epoch_key(envelope.epoch, &expected_aad.hub_id, peer_id)
        .map_err(|e| e.to_string())?;
    let plain = epoch_key
        .open_chunk(min_epoch, expected_aad, envelope)
        .map_err(|e| e.to_string())?;
    let chunk: BlobChunk = serde_json::from_slice(&plain).map_err(|e| e.to_string())?;
    if blob_chunk_id(&chunk.sha256, chunk.offset) != expected_aad.chunk_id
        || chunk.offset != expected_aad.seq
    {
        return Err("blob chunk AAD mismatch".into());
    }
    Ok(chunk)
}

/// Rebuild or refresh `{config_dir}/session_search.sqlite` using the exact schema
/// and stamp format consumed by `nyx-agent`'s `session_search` tool.
/// Routes confirmed runtime corruption (`SQLITE_CORRUPT` / `SQLITE_NOTADB`)
/// through quarantine + rebuild.
pub fn rebuild_session_search_index(config_dir: &Path) -> Result<(), String> {
    private_dir(config_dir)?;
    let db_path = config_dir.join("session_search.sqlite");
    match rebuild_session_search_index_inner(config_dir) {
        Ok(()) => Ok(()),
        Err(err) if crate::sqlite_wal::is_corruption_error(&err) => {
            let summary = format!("runtime session_search error: {err}");
            crate::sqlite_wal::recover_corrupt_sqlite_runtime(
                config_dir,
                &db_path,
                "session_search.sqlite",
                crate::now_ms(),
                &summary,
                || rebuild_session_search_index_inner(config_dir).map_err(|e| e.to_string()),
            )
            .map(|_| ())
        }
        Err(err) => Err(format!("session_search.sqlite: {err}")),
    }
}

fn rebuild_session_search_index_inner(config_dir: &Path) -> rusqlite::Result<()> {
    // The agent's search tool opens the same file, maybe right now.
    let mut db = crate::sqlite_wal::open_wal(&config_dir.join("session_search.sqlite"))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chats(id TEXT PRIMARY KEY, stamp TEXT NOT NULL, title TEXT NOT NULL, created INTEGER NOT NULL);
         CREATE VIRTUAL TABLE IF NOT EXISTS said USING fts5(chat UNINDEXED, line UNINDEXED, role UNINDEXED, text, tokenize='trigram');",
    )?;

    let sessions_dir = config_dir.join("sessions");
    let mut disk: HashMap<String, (String, PathBuf)> = HashMap::new();
    if let Ok(rd) = fs::read_dir(&sessions_dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if id.starts_with(SCRATCH_PREFIX) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            disk.insert(id, (format!("{}-{modified}", meta.len()), path));
        }
    }

    let known: HashMap<String, String> = {
        let mut stmt = db.prepare("SELECT id, stamp FROM chats")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    if known.len() == disk.len() && disk.iter().all(|(id, (s, _))| known.get(id) == Some(s)) {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for id in known.keys().filter(|id| !disk.contains_key(*id)) {
        tx.execute("DELETE FROM said WHERE chat = ?1", [id])?;
        tx.execute("DELETE FROM chats WHERE id = ?1", [id])?;
    }
    for (id, (stamp, path)) in &disk {
        if known.get(id) == Some(stamp) {
            continue;
        }
        tx.execute("DELETE FROM said WHERE chat = ?1", [id])?;
        tx.execute("DELETE FROM chats WHERE id = ?1", [id])?;
        let Some(indexed) = read_session_pairs_for_index(path) else {
            continue;
        };
        for (line, (role, text)) in indexed.pairs.iter().enumerate() {
            let redacted = crate::redact::redact_secrets(text);
            if redacted.trim().is_empty() {
                continue;
            }
            tx.execute(
                "INSERT INTO said(chat, line, role, text) VALUES (?1, ?2, ?3, ?4)",
                params![id, line as i64, role, redacted],
            )?;
        }
        tx.execute(
            "INSERT INTO chats(id, stamp, title, created) VALUES (?1, ?2, ?3, ?4)",
            params![id, stamp, indexed.title, indexed.created as i64],
        )?;
    }
    tx.commit()
}

struct IndexedSession {
    title: String,
    created: u64,
    pairs: Vec<(String, String)>,
}

fn read_session_pairs_for_index(path: &Path) -> Option<IndexedSession> {
    let raw = fs::read_to_string(path).ok()?;
    let mut lines = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let head = lines.next()?;
    if head.get("engine").and_then(Value::as_str) != Some("native") {
        return None;
    }
    let title = head
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Chat")
        .to_string();
    let created = head.get("created").and_then(Value::as_u64).unwrap_or(0);

    let mut visible: Vec<Value> = Vec::new();
    for rec in lines {
        match rec.get("type").and_then(Value::as_str) {
            Some("compaction") => {
                visible.clear();
                if let Some(items) = rec.get("items").and_then(Value::as_array) {
                    visible.extend(items.iter().cloned());
                }
            }
            Some("message") => visible.push(rec),
            _ => {}
        }
    }

    let mut pairs = Vec::new();
    for msg in visible {
        let role_raw = msg.get("role").and_then(Value::as_str).unwrap_or("user");
        if role_raw == "system" {
            continue;
        }
        let mut text_parts = Vec::new();
        if let Some(parts) = msg.get("content").and_then(Value::as_array) {
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some("input_text") => {
                        if let Some(t) = part.get("text").and_then(Value::as_str)
                            && !t.is_empty()
                        {
                            text_parts.push(t);
                        }
                    }
                    Some("input_image") => text_parts.push("[image]"),
                    _ => {}
                }
            }
        }
        let mut text = text_parts.join("\n");
        if text.trim().is_empty() {
            continue;
        }
        let role = if role_raw == "assistant" {
            "assistant"
        } else {
            text = visible_user_text_for_index(&text);
            "user"
        };
        if crate::harness_view::hide_from_transcript(role, &text) {
            continue;
        }
        if role == "assistant" {
            text = crate::harness_view::scrub_visible_assistant_text(&text);
        }
        if text.trim().is_empty() {
            continue;
        }
        pairs.push((role.to_string(), text));
    }
    Some(IndexedSession {
        title,
        created,
        pairs,
    })
}

fn visible_user_text_for_index(text: &str) -> String {
    let shown = if let Some(trimmed) = text.strip_prefix(WRAPPER_START)
        && let Some((_, rest)) = trimmed.split_once(WRAPPER_END)
    {
        rest.strip_prefix("\n\n").unwrap_or(rest)
    } else {
        text
    };
    crate::shell_line::command_of(shown)
        .unwrap_or(shown)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-mesh-chat-{tag}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_rebuilt_search_index_is_wal() {
        let dir = tmp("search-wal");
        rebuild_session_search_index(&dir).unwrap();
        let mode: String = rusqlite::Connection::open(dir.join("session_search.sqlite"))
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_and_localize_round_trip_attach_paths_and_strip_secrets() {
        let a = Path::new("/tmp/device-a");
        let b = Path::new("/tmp/device-b");
        let key = "sk-test-secret-0123456789abcdef012345";
        let mesh_tok = format!("mesh_{}", "ab".repeat(32));
        let raw = format!(
            "Look here:\nFile notes.md is on this computer at /tmp/device-a/sessions/shell-1/attach/notes.md. Read it yourself. Do not ask for the contents to be pasted.\nDir /tmp/device-a/local.txt key={key} tok={mesh_tok}"
        );
        let wire = sanitize_sync_text(&raw, a);
        assert!(wire.contains("sessions/shell-1/attach/notes.md."));
        assert!(!wire.contains("/tmp/device-a"));
        assert!(!wire.contains(key));
        assert!(!wire.contains(&mesh_tok));

        let local_b = localize_sync_text(&wire, b);
        // B's own separators, so its agent can open the file.
        let on_b = attach_file_path(b, "shell-1", "notes.md");
        assert!(
            local_b.contains(&format!("{}.", on_b.display())),
            "{local_b}"
        );
        let re_wire = sanitize_sync_text(&local_b, b);
        assert_eq!(re_wire, wire);
    }

    #[test]
    fn a_windows_data_folder_never_reaches_the_other_device() {
        let cfg = Path::new(r"C:\Users\A. User\AppData\Roaming\NyxAgent");
        let line = |path: &str| format!("File n.md is on this computer at {path}. Read it.");
        assert_eq!(
            sanitize_sync_text(
                &line(r"C:\Users\A. User\AppData\Roaming\NyxAgent\sessions\shell-1\attach\n.md"),
                cfg
            ),
            line("sessions/shell-1/attach/n.md")
        );
        // A tool call's arguments are JSON inside a string.
        let arguments = json!({"path": format!(r"{}\notes\a.txt", cfg.display())}).to_string();
        let wire = sanitize_sync_text(&arguments, cfg);
        assert_eq!(wire, r#"{"path":"notes\\a.txt"}"#);
        let bare = json!({"dir": cfg}).to_string();
        assert_eq!(sanitize_sync_text(&bare, cfg), r#"{"dir":""}"#);
        // The folder in quotes: what is left is still JSON.
        for cfg in [cfg, Path::new("/home/user/.config/NyxAgent")] {
            let command = |dir: &str| json!({"command": format!("ls \"{dir}\"\nls")}).to_string();
            let wire = sanitize_sync_text(&command(&cfg.display().to_string()), cfg);
            assert_eq!(wire, command(""));
        }
    }

    #[test]
    fn merge_chat_is_commutative_idempotent_and_keeps_local_cwd() {
        let cfg_a = tmp("merge-a");
        let cfg_b = tmp("merge-b");
        let s_a = session_path(&cfg_a, "shell-m1");
        fs::create_dir_all(s_a.parent().unwrap()).unwrap();
        fs::write(
            &s_a,
            concat!(
                r#"{"id":"shell-m1","title":"First title","created":100,"cwd":"/work/a","model":"m1","engine":"native","renamed":false}"#,
                "\n",
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"hi from a"}]}"#,
                "\n",
                r#"{"type":"usage","input_tokens":1,"output_tokens":1,"reasoning_tokens":0,"cost_in_usd_ticks":0,"cached_tokens":0,"meter":"","at":200}"#,
                "\n",
            ),
        )
        .unwrap();
        let s_b = session_path(&cfg_b, "shell-m1");
        fs::create_dir_all(s_b.parent().unwrap()).unwrap();
        fs::write(
            &s_b,
            concat!(
                r#"{"id":"shell-m1","title":"Renamed title","created":100,"cwd":"/work/b","model":"m2","engine":"native","renamed":true,"titleUpdatedMs":300}"#,
                "\n",
                r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"hi from b"}]}"#,
                "\n",
                r#"{"type":"usage","input_tokens":2,"output_tokens":2,"reasoning_tokens":0,"cost_in_usd_ticks":0,"cached_tokens":0,"meter":"","at":250}"#,
                "\n",
            ),
        )
        .unwrap();
        let chat_a = parse_local_session(&s_a, "shell-m1", &cfg_a).unwrap();
        let chat_b = parse_local_session(&s_b, "shell-m1", &cfg_b).unwrap();
        let rec_b = ChatSyncRecord {
            id: "shell-m1".into(),
            header: Some(chat_b.header.clone()),
            messages: chat_b.messages.clone(),
            updated_ms: chat_b.updated_ms,
            deleted: false,
            deleted_at_ms: 0,
        };
        let rec_a = ChatSyncRecord {
            id: "shell-m1".into(),
            header: Some(chat_a.header.clone()),
            messages: chat_a.messages.clone(),
            updated_ms: chat_a.updated_ms,
            deleted: false,
            deleted_at_ms: 0,
        };
        let (ab, changed_ab) = merge_chat(Some(chat_a.clone()), &rec_b);
        let (ba, changed_ba) = merge_chat(Some(chat_b.clone()), &rec_a);
        assert!(changed_ab && changed_ba);
        assert_eq!(ab.header.id, ba.header.id);
        assert_eq!(ab.header.title, ba.header.title);
        assert_eq!(ab.header.created, ba.header.created);
        assert_eq!(ab.header.renamed, ba.header.renamed);
        assert_eq!(ab.header.title_updated_ms, ba.header.title_updated_ms);
        assert_eq!(ab.header.forked_from, ba.header.forked_from);
        assert_eq!(ab.header.model, "m1");
        assert_eq!(ba.header.model, "m2");
        assert_eq!(ab.messages, ba.messages);
        assert_eq!(ab.local_cwd, "/work/a");
        assert_eq!(ba.local_cwd, "/work/b");
        assert_eq!(ab.header.title, "Renamed title");
        assert_eq!(ab.header.model, "m1");
        assert_eq!(ba.header.model, "m2");

        let (again, changed_again) = merge_chat(Some(ab.clone()), &rec_b);
        assert!(!changed_again);
        assert_eq!(again, ab);

        let _ = fs::remove_dir_all(&cfg_a);
        let _ = fs::remove_dir_all(&cfg_b);
    }

    #[test]
    fn blob_chunks_seal_open_reject_unrequested_and_verify_hash() {
        let cfg = tmp("blob");
        let payload = b"hello chunked attachment world".to_vec();
        let sha = sha256_bytes(&payload);
        let rec = AttachmentSyncRecord {
            session_id: "shell-b1".into(),
            name: "hello.txt".into(),
            sha256: sha.clone(),
            size: payload.len() as u64,
            updated_ms: 500,
            deleted: false,
            deleted_at_ms: 0,
        };
        let chunk0 = BlobChunk {
            sha256: sha.clone(),
            total_size: payload.len() as u64,
            offset: 0,
            data_b64: base64::engine::general_purpose::STANDARD.encode(&payload[..10]),
        };
        // Unrequested blob must be rejected.
        assert!(receive_blob_chunk(&cfg, &chunk0).is_err());

        add_pending_attachment(&cfg, &rec).unwrap();
        let out0 = receive_blob_chunk(&cfg, &chunk0).unwrap();
        assert!(!out0.complete);
        assert_eq!(partial_blob_len(&cfg, &sha), 10);

        let chunk1 = BlobChunk {
            sha256: sha.clone(),
            total_size: payload.len() as u64,
            offset: 10,
            data_b64: base64::engine::general_purpose::STANDARD.encode(&payload[10..]),
        };
        let root = SyncRootKey::from_bytes([7u8; 32]);
        let env = seal_blob_chunk(&chunk1, &root, 1, "hub", "peer", "hub").unwrap();
        let aad = SyncChunkAad {
            hub_id: "hub".into(),
            sender_id: "peer".into(),
            recipient_id: "hub".into(),
            chunk_id: blob_chunk_id(&sha, 10),
            seq: 10,
        };
        let opened = open_sealed_blob_chunk(&env, &root, 1, &aad).unwrap();
        assert_eq!(opened, chunk1);

        let out1 = receive_blob_chunk(&cfg, &opened).unwrap();
        assert!(out1.complete);
        assert_eq!(out1.written_targets.len(), 1);
        assert_eq!(
            fs::read(attach_file_path(&cfg, "shell-b1", "hello.txt")).unwrap(),
            payload
        );
        assert!(pending_blob_hashes(&cfg).is_empty());

        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn secret_files_and_unsafe_names_are_refused() {
        assert!(!attachment_safe_to_sync(".env", b"FOO=bar"));
        assert!(!attachment_safe_to_sync("id_rsa", b"data"));
        assert!(!attachment_safe_to_sync("cert.pem", b"data"));
        assert!(!attachment_safe_to_sync("hub-join.json", b"{}"));
        assert!(!attachment_safe_to_sync("../escape.txt", b"ok"));
        assert!(!attachment_safe_to_sync(
            "notes.txt",
            b"api_key=sk-0123456789abcdef012345"
        ));
        assert!(!attachment_safe_to_sync(
            "tok.txt",
            format!("mesh_{}", "01".repeat(32)).as_bytes()
        ));
        let mut bin_leak = vec![0xffu8, 0xfe, 0x00];
        bin_leak.extend_from_slice(b"xai-0123456789abcdef0123");
        assert!(!attachment_safe_to_sync("blob.pdf", &bin_leak));
        assert!(attachment_safe_to_sync("notes.txt", b"normal travel plan"));
        assert!(!safe_session_id("shell-scratch-abc"));
        assert!(!safe_session_id("../evil"));
        assert!(safe_session_id("shell-abc-123"));
    }

    fn temp_cfg(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sync01-{label}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sessions")).unwrap();
        dir
    }

    fn write_jsonl(path: &Path, lines: &[Value]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut out = String::new();
        for v in lines {
            out.push_str(&serde_json::to_string(v).unwrap());
            out.push('\n');
        }
        fs::write(path, out).unwrap();
    }

    fn read_jsonl(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect()
    }

    #[test]
    fn sync_merge_concurrent_append_preserves_all_lines() {
        use std::sync::Arc;
        use std::thread;

        let cfg = Arc::new(temp_cfg("concurrent-append"));
        let id = "shell-concurrent-1";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[json!({
                "id": id,
                "engine": "native",
                "title": "Concurrent",
                "created": 1000,
                "model": "local-m",
                "cwd": "/home/user/proj"
            })],
        );

        let cfg_a = Arc::clone(&cfg);
        let cfg_m = Arc::clone(&cfg);
        let appender = thread::spawn(move || {
            for i in 0..25u32 {
                with_session_lock(&cfg_a, id, || {
                    let p = session_path(&cfg_a, id);
                    let mut raw = fs::read_to_string(&p).unwrap();
                    let line = json!({
                        "type": "message",
                        "role": "user",
                        "content": format!("local-line-{i}"),
                        "syncId": format!("local-{i}"),
                        "syncTs": 1000 + i as u64,
                        "syncTurn": format!("lt-{i}"),
                        "syncSeq": 0
                    });
                    raw.push_str(&serde_json::to_string(&line).unwrap());
                    raw.push('\n');
                    crate::work_file::write_private_atomic(&p, raw.as_bytes()).unwrap();
                    Ok(())
                })
                .unwrap();
            }
        });

        let merger = thread::spawn(move || {
            for i in 0..25u32 {
                let rec = ChatSyncRecord {
                    id: id.into(),
                    header: Some(ChatSyncHeader {
                        id: id.into(),
                        title: "Concurrent".into(),
                        created: 1000,
                        model: "remote-m".into(),
                        renamed: false,
                        title_updated_ms: 1000,
                        forked_from: String::new(),
                    }),
                    messages: vec![ChatSyncMessage {
                        id: format!("remote-{i}"),
                        ts_ms: 2000 + i as u64,
                        turn_id: format!("rt-{i}"),
                        seq: 0,
                        payload: json!({
                            "type": "message",
                            "role": "user",
                            "content": format!("remote-line-{i}")
                        }),
                    }],
                    updated_ms: 2000 + i as u64,
                    deleted: false,
                    deleted_at_ms: 0,
                };
                let _ = apply_remote_chat_locked(&cfg_m, &rec, false).unwrap();
            }
        });

        appender.join().unwrap();
        merger.join().unwrap();

        let parsed = parse_local_session(&path, id, &cfg).expect("parsed");
        let contents: Vec<String> = parsed
            .messages
            .iter()
            .filter_map(|m| m.payload.get("content").and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        for i in 0..25 {
            assert!(
                contents.contains(&format!("local-line-{i}")),
                "missing local-line-{i}"
            );
            assert!(
                contents.contains(&format!("remote-line-{i}")),
                "missing remote-line-{i}"
            );
        }
        assert_eq!(parsed.messages.len(), 50);
        let _ = fs::remove_dir_all(&*cfg);
    }

    #[test]
    fn sync_merge_defers_until_turn_closed_and_survives_crash() {
        let cfg = temp_cfg("defer-turn");
        let id = "shell-defer-1";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[
                json!({ "id": id, "engine": "native", "title": "Defer", "created": 1000 }),
                json!({
                    "type": "message", "role": "user", "content": "working",
                    "syncId": "u1", "syncTs": 1100, "syncTurn": "t1", "syncSeq": 0
                }),
                json!({ "type": "turn_open", "turn": "t1", "at": 1100 }),
            ],
        );

        let rec = ChatSyncRecord {
            id: id.into(),
            header: Some(ChatSyncHeader {
                id: id.into(),
                title: "Defer Renamed".into(),
                created: 1000,
                model: "remote-m".into(),
                renamed: true,
                title_updated_ms: 2000,
                forked_from: String::new(),
            }),
            messages: vec![ChatSyncMessage {
                id: "r1".into(),
                ts_ms: 1900,
                turn_id: "rt1".into(),
                seq: 0,
                payload: json!({ "type": "message", "role": "user", "content": "from peer" }),
            }],
            updated_ms: 2000,
            deleted: false,
            deleted_at_ms: 0,
        };

        // Active turn defers merge to durable queue without mutating the open file.
        let outcome = apply_remote_chat_locked(&cfg, &rec, false).unwrap();
        assert!(matches!(outcome, ChatApplyOutcome::Deferred));
        assert_eq!(pending_merge_count(&cfg, id), 1);
        let before = parse_local_session(&path, id, &cfg).unwrap();
        assert!(before.has_open_turn);
        assert_eq!(before.messages.len(), 1);

        // Simulated restart/crash recovery drains the durable pending merge queue.
        let drained = drain_pending_merges_on_startup(&cfg).unwrap();
        assert_eq!(drained, 1);
        assert_eq!(pending_merge_count(&cfg, id), 0);
        let after = parse_local_session(&path, id, &cfg).unwrap();
        assert!(after.has_open_turn, "turn_open marker must survive drain");
        assert_eq!(after.header.title, "Defer Renamed");
        assert_eq!(after.messages.len(), 2);
        assert!(after
            .messages
            .iter()
            .any(|m| m.payload.get("content").and_then(Value::as_str) == Some("from peer")));

        // Closing the turn also drains any newly queued merge under the session lock.
        let rec2 = ChatSyncRecord {
            messages: vec![ChatSyncMessage {
                id: "r2".into(),
                ts_ms: 2100,
                turn_id: "rt2".into(),
                seq: 0,
                payload: json!({ "type": "message", "role": "user", "content": "after close" }),
            }],
            updated_ms: 2100,
            ..rec
        };
        assert!(matches!(
            apply_remote_chat_locked(&cfg, &rec2, false).unwrap(),
            ChatApplyOutcome::Deferred
        ));
        assert_eq!(pending_merge_count(&cfg, id), 1);
        // Replace turn_open with usage (closed turn) and drain.
        let mut lines = read_jsonl(&path);
        lines.retain(|v| v.get("type").and_then(Value::as_str) != Some("turn_open"));
        lines.push(json!({ "type": "usage", "input": 1, "output": 1 }));
        write_jsonl(&path, &lines);
        let drained2 = drain_pending_merges_for_session(&cfg, id, false).unwrap();
        assert!(drained2);
        assert_eq!(pending_merge_count(&cfg, id), 0);
        let final_chat = parse_local_session(&path, id, &cfg).unwrap();
        assert!(!final_chat.has_open_turn);
        assert!(final_chat.messages.iter().any(|m| m
            .payload
            .get("content")
            .and_then(Value::as_str)
            == Some("after close")));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn sync_merge_preserves_unknown_headers_and_turn_open() {
        let cfg = temp_cfg("unknown-headers");
        let id = "shell-headers-1";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[
                json!({
                    "id": id,
                    "title": "Local Title",
                    "created": 1000,
                    "cwd": "/home/user/local-project",
                    "model": "local-model-x",
                    "engine": "native",
                    "pinned": true,
                    "archived": false,
                    "customUnknownFlag": { "nested": 42 }
                }),
                json!({
                    "type": "message", "role": "user", "content": "hi",
                    "syncId": "u1", "syncTs": 1000, "syncTurn": "t1", "syncSeq": 0
                }),
                json!({ "type": "turn_open", "turn": "t1", "extra": "keep" }),
            ],
        );
        let remote = ChatSyncRecord {
            id: id.into(),
            header: Some(ChatSyncHeader {
                id: id.into(),
                title: "Remote Title".into(),
                created: 1000,
                model: "remote-model-y".into(),
                renamed: true,
                title_updated_ms: 5000,
                forked_from: String::new(),
            }),
            messages: vec![ChatSyncMessage {
                id: "r1".into(),
                ts_ms: 2000,
                turn_id: "rt1".into(),
                seq: 0,
                payload: json!({ "type": "message", "role": "user", "content": "remote msg" }),
            }],
            updated_ms: 5000,
            deleted: false,
            deleted_at_ms: 0,
        };
        let outcome = apply_remote_chat_locked(&cfg, &remote, true).unwrap();
        assert!(matches!(outcome, ChatApplyOutcome::Applied(_, _)));

        let lines = read_jsonl(&path);
        let hdr = &lines[0];
        assert_eq!(hdr["title"], "Remote Title");
        assert_eq!(hdr["cwd"], "/home/user/local-project");
        assert_eq!(hdr["model"], "local-model-x");
        assert_eq!(hdr["engine"], "native");
        assert_eq!(hdr["pinned"], true);
        assert_eq!(hdr["archived"], false);
        assert_eq!(hdr["customUnknownFlag"], json!({ "nested": 42 }));
        assert!(lines.iter().any(
            |l| l.get("type").and_then(Value::as_str) == Some("turn_open")
                && l.get("extra").and_then(Value::as_str) == Some("keep")
        ));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn sync_merge_preserves_local_inline_images_and_paths() {
        let cfg = temp_cfg("preserve-local");
        let id = "shell-media-1";
        let path = session_path(&cfg, id);
        let big_img = format!("data:image/png;base64,{}", "A".repeat(300 * 1024));
        let cfg_str = cfg.display().to_string();
        let local_path_text = format!(
            "The file photo.png is on this computer at {cfg_str}/sessions/{id}/attach/photo.png. Check it."
        );
        write_jsonl(
            &path,
            &[
                json!({
                    "id": id,
                    "engine": "native",
                    "title": "Media",
                    "created": 1000,
                    "cwd": cfg_str
                }),
                json!({
                    "type": "message",
                    "role": "user",
                    "content": [
                        { "type": "input_text", "text": local_path_text },
                        { "type": "input_image", "image_url": big_img }
                    ],
                    "syncId": "img-1",
                    "syncTs": 1100,
                    "syncTurn": "t1",
                    "syncSeq": 0
                }),
                json!({ "type": "usage", "input": 10, "output": 5 }),
            ],
        );

        let parsed = parse_local_session(&path, id, &cfg).expect("parsed");
        let (wire_msgs, deferred) = exportable_wire_messages(&parsed, &path, &cfg);
        assert!(!deferred);
        let wire_json = serde_json::to_string(&wire_msgs).unwrap();
        assert!(
            wire_json.contains(OLD_IMAGE_PLACEHOLDER),
            "wire copy should replace >256 KiB inline image"
        );
        assert!(
            !wire_json.contains(&cfg_str),
            "wire copy must scrub local config_dir path"
        );

        // Local file and merge round-trip with wire copy must preserve full raw local image & path.
        let rec = ChatSyncRecord {
            id: id.into(),
            header: Some(export_wire_header(&parsed, &cfg)),
            messages: wire_msgs,
            updated_ms: 2000,
            deleted: false,
            deleted_at_ms: 0,
        };
        let outcome = apply_remote_chat_locked(&cfg, &rec, false).unwrap();
        assert!(matches!(outcome, ChatApplyOutcome::NoOp(_)));
        let disk = fs::read_to_string(&path).unwrap();
        assert!(
            disk.contains(&big_img),
            "local inline image must stay intact"
        );
        assert!(
            disk.contains(&local_path_text),
            "local filesystem path must stay intact"
        );
        assert!(!disk.contains(OLD_IMAGE_PLACEHOLDER));
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn sync_legacy_message_ids_remain_stable_after_upgrade() {
        let cfg = temp_cfg("legacy-ids");
        let id = "shell-legacy-1";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[
                json!({ "id": id, "engine": "native", "title": "Legacy", "created": 1000 }),
                json!({ "type": "message", "role": "user", "content": "hello legacy" }),
                json!({ "type": "message", "role": "assistant", "content": "hi there" }),
                json!({ "type": "usage", "input": 3, "output": 2 }),
            ],
        );
        let first = parse_local_session(&path, id, &cfg).unwrap();
        let ids_first: Vec<String> = first.messages.iter().map(|m| m.id.clone()).collect();
        assert_eq!(ids_first.len(), 3);

        // Appending a later turn must never change the IDs computed for earlier legacy turns.
        let mut lines = read_jsonl(&path);
        lines.push(json!({
            "type": "message",
            "role": "user",
            "content": "second question",
            "syncId": "new-u2",
            "syncTs": 2000,
            "syncTurn": "t2",
            "syncSeq": 0
        }));
        lines.push(json!({ "type": "usage", "input": 5, "output": 4 }));
        write_jsonl(&path, &lines);

        let second = parse_local_session(&path, id, &cfg).unwrap();
        for old_id in &ids_first {
            assert!(
                second.messages.iter().any(|m| &m.id == old_id),
                "legacy id {old_id} changed after upgrade: {:?}",
                second.messages.iter().map(|m| &m.id).collect::<Vec<_>>()
            );
        }
        assert!(
            second.messages.iter().any(|m| m.id == "new-u2"),
            "stamped new-u2 id must be preserved even when grouped with unstamped usage"
        );
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn sync_duplicate_identical_user_messages_both_preserved() {
        let cfg = temp_cfg("dup-user");
        let id = "shell-dup-user-1";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[
                json!({ "id": id, "engine": "native", "title": "DupUser", "created": 1000 }),
                json!({
                    "type": "message", "role": "user", "content": "retry",
                    "syncId": "u1", "syncTs": 1000, "syncTurn": "t1", "syncSeq": 0
                }),
                json!({
                    "type": "message", "role": "assistant", "content": "first try",
                    "syncId": "a1", "syncTs": 1050, "syncTurn": "t1", "syncSeq": 1
                }),
                json!({
                    "type": "usage", "input": 1, "output": 1,
                    "syncId": "g1", "syncTs": 1060, "syncTurn": "t1", "syncSeq": 2
                }),
                json!({
                    "type": "message", "role": "user", "content": "retry",
                    "syncId": "u2", "syncTs": 2000, "syncTurn": "t2", "syncSeq": 0
                }),
                json!({
                    "type": "message", "role": "assistant", "content": "second try",
                    "syncId": "a2", "syncTs": 2050, "syncTurn": "t2", "syncSeq": 1
                }),
                json!({
                    "type": "usage", "input": 1, "output": 1,
                    "syncId": "g2", "syncTs": 2060, "syncTurn": "t2", "syncSeq": 2
                }),
            ],
        );

        let mut parsed = parse_local_session(&path, id, &cfg).unwrap();
        let repaired = repair_provable_partial_duplicates(&mut parsed, &cfg);
        assert!(
            repaired.is_empty(),
            "two legitimate identical user messages must never be deduplicated: {repaired:?}"
        );
        let retries = parsed
            .messages
            .iter()
            .filter(|m| m.payload.get("content").and_then(Value::as_str) == Some("retry"))
            .count();
        assert_eq!(retries, 2);

        // Merge round-trip keeps both.
        let rec = ChatSyncRecord {
            id: id.into(),
            header: Some(export_wire_header(&parsed, &cfg)),
            messages: parsed.messages.clone(),
            updated_ms: 3000,
            deleted: false,
            deleted_at_ms: 0,
        };
        let (merged, _) = merge_chat_with_config(Some(parsed), &rec, &cfg, &BTreeMap::new());
        let retries_after = merged
            .messages
            .iter()
            .filter(|m| m.payload.get("content").and_then(Value::as_str) == Some("retry"))
            .count();
        assert_eq!(retries_after, 2);
    }


    #[test]
    fn apply_live_record_honors_queued_tombstone_timestamp() {
        let cfg = temp_cfg("apply-queued-tomb");
        let id = "shell-apply-tomb";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[
                json!({"id": id, "title": "T", "created": 1000, "cwd": "/home/user", "model": "m", "engine": "native"}),
                json!({"type": "message", "role": "user", "content": "old", "syncId": "u1", "syncTs": 1100, "syncTurn": "t1", "syncSeq": 0}),
                json!({"type": "usage", "syncId": "g1", "syncTs": 1200, "syncTurn": "t1", "syncSeq": 1}),
            ],
        );
        let tomb = ChatSyncRecord {
            id: id.into(),
            header: None,
            messages: vec![],
            updated_ms: 0,
            deleted: true,
            deleted_at_ms: 5000,
        };
        {
            let _g = PENDING_LOCK.lock().unwrap();
            append_pending_merge_locked(&cfg, &tomb).unwrap();
        }
        // Live peer edit older than the queued tombstone must still lose.
        let live = ChatSyncRecord {
            id: id.into(),
            header: Some(ChatSyncHeader {
                id: id.into(),
                title: "Older live".into(),
                created: 1000,
                model: String::new(),
                renamed: true,
                title_updated_ms: 2000,
                forked_from: String::new(),
            }),
            messages: vec![ChatSyncMessage {
                id: "u2".into(),
                ts_ms: 2000,
                turn_id: "t2".into(),
                seq: 0,
                payload: json!({"type": "message", "role": "user", "content": "stale"}),
            }],
            updated_ms: 2000,
            deleted: false,
            deleted_at_ms: 0,
        };
        let outcome = apply_remote_chat_locked(&cfg, &live, true).unwrap();
        assert!(
            matches!(outcome, ChatApplyOutcome::Deleted(_)),
            "queued tombstone must win over older live apply: {outcome:?}"
        );
        assert!(!path.is_file(), "session must be removed when tombstone wins");
        assert_eq!(pending_merge_count(&cfg, id), 0);
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn drain_pending_tombstone_yields_to_newer_live_update() {
        let cfg = temp_cfg("tomb-after-live");
        let id = "shell-tomb-live";
        let path = session_path(&cfg, id);
        write_jsonl(
            &path,
            &[
                json!({"id": id, "title": "T", "created": 1000, "cwd": "/home/user", "model": "m", "engine": "native"}),
                json!({"type": "message", "role": "user", "content": "keep", "syncId": "u1", "syncTs": 1100, "syncTurn": "t1", "syncSeq": 0}),
                json!({"type": "message", "role": "assistant", "content": "ok", "syncId": "a1", "syncTs": 1200, "syncTurn": "t1", "syncSeq": 1}),
                json!({"type": "usage", "syncId": "g1", "syncTs": 1200, "syncTurn": "t1", "syncSeq": 2}),
            ],
        );
        // Queue tombstone then a newer live edit.
        let tomb = ChatSyncRecord {
            id: id.into(),
            header: None,
            messages: vec![],
            updated_ms: 0,
            deleted: true,
            deleted_at_ms: 2000,
        };
        let live = ChatSyncRecord {
            id: id.into(),
            header: Some(ChatSyncHeader {
                id: id.into(),
                title: "T2".into(),
                created: 1000,
                model: String::new(),
                renamed: true,
                title_updated_ms: 3000,
                forked_from: String::new(),
            }),
            messages: vec![ChatSyncMessage {
                id: "u2".into(),
                ts_ms: 3000,
                turn_id: "t2".into(),
                seq: 0,
                payload: json!({"type": "message", "role": "user", "content": "newer"}),
            }],
            updated_ms: 3000,
            deleted: false,
            deleted_at_ms: 0,
        };
        {
            let _g = PENDING_LOCK.lock().unwrap();
            append_pending_merge_locked(&cfg, &tomb).unwrap();
            append_pending_merge_locked(&cfg, &live).unwrap();
        }
        assert!(drain_pending_merges_for_session(&cfg, id, true).unwrap());
        assert!(path.is_file(), "newer live update must beat earlier tombstone");
        let parsed = parse_local_session(&path, id, &cfg).unwrap();
        assert_eq!(parsed.header.title, "T2");
        let _ = fs::remove_dir_all(&cfg);
    }

    #[test]
    fn copy_existing_blob_refuses_stale_indexed_bytes() {
        let cfg = std::env::temp_dir().join(format!(
            "nyx-mesh-chat-copy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&cfg);
        fs::create_dir_all(&cfg).unwrap();
        let src_sid = "shell-src";
        let dst_sid = "shell-dst";
        let original = b"attachment bytes version-one";
        let sha = sha256_bytes(original);
        let src = attach_file_path(&cfg, src_sid, "photo.txt");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, original).unwrap();
        crate::mesh_blob_index::record(&cfg, &sha, &src, crate::mesh_blob_index::now_ms());

        // Healthy copy works.
        assert!(copy_existing_blob_to_target(&cfg, &sha, dst_sid, "photo.txt").unwrap());
        assert_eq!(
            fs::read(attach_file_path(&cfg, dst_sid, "photo.txt")).unwrap(),
            original
        );

        // Corrupt the indexed source without updating the index hash.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&src, b"attachment bytes VERSION-TWO-stale").unwrap();
        fs::remove_file(attach_file_path(&cfg, dst_sid, "photo.txt")).unwrap();
        assert!(
            !copy_existing_blob_to_target(&cfg, &sha, dst_sid, "copy.txt").unwrap(),
            "must not copy bytes that no longer match sha256"
        );
        assert!(!attach_file_path(&cfg, dst_sid, "copy.txt").exists());
        let _ = fs::remove_dir_all(&cfg);
    }
}
