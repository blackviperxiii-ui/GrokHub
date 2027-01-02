//! Scan local stores into collection envelopes and apply remote envelopes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::hub_sync::{CollectionSyncRecord, SyncHlc};
use crate::mesh_chat;
use crate::workboard::BoardCard;

use super::category::{category_enabled, peer_accepts_kind, SyncCategory};
use super::hlc::{hlc_cmp, hlc_dominates, hlc_now};
use std::cmp::Ordering;
use super::payloads::{
    AutomationPayload, ChatStatePayload, LearningBeliefPayload, LearningHabitPayload,
    NoticeStatePayload, OpenLoopPayload, PrintPayload, RoutinePayload, WorkCardPayload,
    SCHEMA_VERSION,
};

pub const CHAT_STATE_FILE: &str = "mesh-chat-state.json";
pub const NOTICE_STATE_FILE: &str = "mesh-notice-state.json";
pub const PRINT_PRINTERS_FILE: &str = "mesh-print-printers.json";
pub const PRINT_USAGE_FILE: &str = "mesh-print-usage.json";
pub const ROUTINE_SYNC_SIDECAR: &str = "routine.sync.json";
pub const AUTOMATION_OWNERS_FILE: &str = "mesh-automation-owners.json";
pub const PINS_FILE: &str = "shell-pins.json";
pub const UPDATES_FILE: &str = "updates.json";
pub const WORKBOARD_FILE: &str = "workboard.json";
/// Stable per-item content digests + HLCs so rescans do not bump clocks.
pub const COLLECTION_META_FILE: &str = "mesh-collection-meta.json";
/// Workboard card ids deleted via sync (survive local rescans).
pub const WORK_DELETED_FILE: &str = "mesh-work-deleted.json";
/// Optional loop key → source chat id (for exclusion filtering).
pub const LOOP_META_FILE: &str = "mesh-loop-meta.json";

/// Every id this computer has synced under, newest last. Ownership stamps
/// outlive the pairing that minted the id.
const LOCAL_IDS_FILE: &str = "mesh-local-device-ids.json";
const SYNC_CURSORS_FILE: &str = "fleet-sync-cursors.json";
const ROUTINE_PORTABLE: &str = "routine.portable.json";

const SENSITIVE_LEARN_PREFIXES: &[&str] = &[
    "health:",
    "location:",
    "geo:",
    "medical:",
    "situational:",
    "gpu:",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatStateStore {
    #[serde(default)]
    chats: BTreeMap<String, ChatStateRow>,
    #[serde(default)]
    folders: BTreeMap<String, FolderRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatStateRow {
    pinned: bool,
    #[serde(default)]
    pinned_hlc: SyncHlc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder_hlc: Option<SyncHlc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FolderRow {
    name: String,
    #[serde(default)]
    order_key: String,
    #[serde(default)]
    hlc: SyncHlc,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoticeStore {
    #[serde(default)]
    notices: BTreeMap<String, NoticeRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NoticeRow {
    #[serde(default)]
    source: String,
    read: bool,
    dismissed: bool,
    #[serde(default)]
    state_hlc: SyncHlc,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrinterMap {
    /// local printer key → random sync id
    #[serde(default)]
    local_to_sync: BTreeMap<String, String>,
    /// sync id → local printer key (optional mapping on receivers)
    #[serde(default)]
    sync_to_local: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageLedger {
    /// entry_id → usage
    #[serde(default)]
    entries: BTreeMap<String, UsageEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageEntry {
    printer_sync_id: String,
    job_id: String,
    #[serde(default)]
    spool_id: String,
    #[serde(default)]
    grams_delta: f32,
    #[serde(default)]
    at_ms: u64,
}

/// How long a pending claim waits for the owner before the claimant may take over.
pub const ROUTINE_CLAIM_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineSyncMeta {
    pub owner_device_id: String,
    #[serde(default)]
    pub ownership_epoch: u64,
    /// Claimant waiting for the current owner to acknowledge a handoff.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pending_owner: String,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub pending_epoch: u64,
    /// When the pending claim was filed (wall ms). Used for offline timeout takeover.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub pending_claimed_at_ms: u64,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoutineClaimOutcome {
    /// Ownership assigned or refreshed on this device.
    Taken { epoch: u64 },
    /// Claim queued; current owner must acknowledge before ownership moves.
    Pending { epoch: u64 },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CollectionMetaEntry {
    content_digest: String,
    hlc: SyncHlc,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CollectionMetaStore {
    #[serde(default)]
    entries: BTreeMap<String, CollectionMetaEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkDeletedStore {
    #[serde(default)]
    ids: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoopMetaStore {
    /// loop key → source chat session id
    #[serde(default)]
    source_chats: BTreeMap<String, String>,
}

/// Placeholder device ids must never be persisted as routine owners.
pub fn is_placeholder_device_id(id: &str) -> bool {
    let t = id.trim();
    t.is_empty() || t.eq_ignore_ascii_case("local")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutomationOwners {
    #[serde(default)]
    owners: BTreeMap<String, RoutineSyncMeta>,
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    match fs::read_to_string(path) {
        Ok(raw) if !raw.trim().is_empty() => {
            serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
        }
        _ => T::default(),
    }
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(path, &body)
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn order_key_from_rank(rank: i64) -> String {
    // Lexicographic fractional-ish key from rank (negative ranks sort first).
    let biased = rank.saturating_add(i64::MAX / 4);
    format!("{:020}", biased.max(0) as u64)
}

fn sanitize_value(config_dir: &Path, value: &mut Value) {
    match value {
        Value::String(s) => {
            *s = mesh_chat::sanitize_sync_text(s, config_dir);
        }
        Value::Array(items) => {
            for item in items {
                sanitize_value(config_dir, item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                sanitize_value(config_dir, v);
            }
        }
        _ => {}
    }
}

fn envelope(
    kind: &str,
    id: &str,
    device_id: &str,
    now_ms: u64,
    last: Option<&SyncHlc>,
    payload: Value,
) -> CollectionSyncRecord {
    CollectionSyncRecord {
        kind: kind.to_string(),
        id: id.to_string(),
        schema_version: SCHEMA_VERSION,
        hlc: hlc_now(device_id, now_ms, last),
        parents: last.cloned().into_iter().collect(),
        origin_device: device_id.to_string(),
        deleted: false,
        deleted_at_ms: 0,
        payload: Some(payload),
    }
}

/// Content digest excludes volatile HLC / parents / origin so rescans at a new
/// wall clock do not look like content changes (echo suppression).
pub fn collection_digest(rec: &CollectionSyncRecord) -> String {
    let stable = json!({
        "kind": rec.kind,
        "id": rec.id,
        "schemaVersion": rec.schema_version,
        "deleted": rec.deleted,
        "deletedAtMs": rec.deleted_at_ms,
        "payload": rec.payload,
    });
    let body = serde_json::to_vec(&stable).unwrap_or_default();
    mesh_chat::digest_parts(&[&body])
}

fn load_collection_meta(config_dir: &Path) -> CollectionMetaStore {
    read_json(&config_dir.join(COLLECTION_META_FILE))
}

fn save_collection_meta(config_dir: &Path, store: &CollectionMetaStore) -> Result<(), String> {
    write_json(&config_dir.join(COLLECTION_META_FILE), store)
}

/// Reuse the prior HLC when content is unchanged; otherwise advance past it.
fn stabilize_envelope(
    config_dir: &Path,
    key: &str,
    device_id: &str,
    now_ms: u64,
    mut rec: CollectionSyncRecord,
) -> CollectionSyncRecord {
    let digest = collection_digest(&rec);
    let mut store = load_collection_meta(config_dir);
    if let Some(prev) = store.entries.get(key) {
        if prev.content_digest == digest {
            rec.hlc = prev.hlc.clone();
            rec.parents.clear();
            return rec;
        }
        rec.hlc = hlc_now(device_id, now_ms, Some(&prev.hlc));
        rec.parents = vec![prev.hlc.clone()];
    }
    store.entries.insert(
        key.to_string(),
        CollectionMetaEntry {
            content_digest: digest,
            hlc: rec.hlc.clone(),
        },
    );
    let _ = save_collection_meta(config_dir, &store);
    rec
}

/// Map ItemKind-like token to category.
pub fn category_for_kind_token(kind: &str) -> Option<SyncCategory> {
    match kind {
        "work" | "loop" => Some(SyncCategory::Workboard),
        "chatpin" => Some(SyncCategory::ChatOrg),
        "notice" => Some(SyncCategory::Notices),
        "print" => Some(SyncCategory::PrintLab),
        "learnbelief" | "learnhabit" => Some(SyncCategory::Learning),
        "routine" | "automation" => Some(SyncCategory::Routines),
        _ => None,
    }
}

fn kind_enabled(config_dir: &Path, kind: &str) -> bool {
    category_for_kind_token(kind)
        .map(|c| category_enabled(config_dir, c))
        .unwrap_or(false)
}

fn finalize(
    config_dir: &Path,
    key: &str,
    device_id: &str,
    now_ms: u64,
    mut rec: CollectionSyncRecord,
) -> CollectionSyncRecord {
    if let Some(payload) = rec.payload.as_mut() {
        sanitize_value(config_dir, payload);
    }
    stabilize_envelope(config_dir, key, device_id, now_ms, rec)
}

fn work_deleted_ids(config_dir: &Path) -> BTreeSet<String> {
    let store: WorkDeletedStore = read_json(&config_dir.join(WORK_DELETED_FILE));
    store.ids
}

fn mark_work_deleted(config_dir: &Path, id: &str) -> Result<(), String> {
    let mut store: WorkDeletedStore = read_json(&config_dir.join(WORK_DELETED_FILE));
    store.ids.insert(id.to_string());
    write_json(&config_dir.join(WORK_DELETED_FILE), &store)
}

fn clear_work_deleted(config_dir: &Path, id: &str) -> Result<(), String> {
    let mut store: WorkDeletedStore = read_json(&config_dir.join(WORK_DELETED_FILE));
    if store.ids.remove(id) {
        write_json(&config_dir.join(WORK_DELETED_FILE), &store)?;
    }
    Ok(())
}

fn workboard_unreadable(config_dir: &Path) -> bool {
    let path = config_dir.join(WORKBOARD_FILE);
    match crate::work_file::read_board(&path) {
        Ok(_) => false,
        Err(_) => path.exists(),
    }
}

fn open_loops_unreadable(config_dir: &Path) -> bool {
    let path = crate::anticipation::open_loops_path(config_dir);
    match fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
        Ok(raw) if raw.trim().is_empty() => false,
        Ok(raw) => {
            serde_json::from_str::<crate::anticipation::OpenLoopsStore>(
                raw.trim_start_matches('\u{feff}'),
            )
            .is_err()
        }
    }
}

fn print_ledger_unreadable(config_dir: &Path) -> bool {
    match crate::print_ledger::load(config_dir) {
        Ok(_) => false,
        Err(_) => config_dir.join(crate::print_ledger::LEDGER_FILE).exists(),
    }
}

fn loop_source_chat(config_dir: &Path, key: &str) -> Option<String> {
    let store: LoopMetaStore = read_json(&config_dir.join(LOOP_META_FILE));
    store
        .source_chats
        .get(key)
        .cloned()
        .or_else(|| store.source_chats.get(&crate::anticipation::normalize_loop_key(key)).cloned())
}

fn remember_loop_source_chat(config_dir: &Path, key: &str, source_chat: Option<&str>) {
    let Some(chat) = source_chat.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let mut store: LoopMetaStore = read_json(&config_dir.join(LOOP_META_FILE));
    store
        .source_chats
        .insert(key.to_string(), chat.to_string());
    let _ = write_json(&config_dir.join(LOOP_META_FILE), &store);
}

/// Resolve the source chat for a loop: OpenLoop field first, then mesh meta.
fn resolved_loop_source_chat(
    config_dir: &Path,
    key: &str,
    open_loop_source: Option<&str>,
) -> Option<String> {
    open_loop_source
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| loop_source_chat(config_dir, key))
}

/// True when this open-loop must stay local (excluded chat / Main / paused chats).
fn loop_excluded_from_sync(
    config_dir: &Path,
    policy: &crate::chat_sync_policy::ChatSyncPolicy,
    key: &str,
    open_loop_source: Option<&str>,
) -> bool {
    let canonical = crate::anticipation::normalize_loop_key(key);
    if let Some(chat) = resolved_loop_source_chat(config_dir, key, open_loop_source) {
        if !crate::chat_sync_policy::chat_sync_allowed(policy, &chat) {
            return true;
        }
    }
    for candidate in [key, canonical.as_str()] {
        if let Some(rest) = candidate.strip_prefix("chat:") {
            let sid = rest.split('/').next().unwrap_or(rest);
            if !crate::chat_sync_policy::chat_sync_allowed(policy, sid) {
                return true;
            }
        }
    }
    for excluded in policy.retained_excluded_ids() {
        if key.contains(&excluded) || canonical.contains(&excluded) {
            return true;
        }
    }
    false
}

/// Portable trigger labels — never raw Debug or local filesystem paths.
pub fn portable_trigger_label(trigger: &crate::routine::Trigger) -> String {
    match trigger {
        crate::routine::Trigger::Timer(timer) => {
            format!("timer:{}", String::from(*timer))
        }
        crate::routine::Trigger::Webhook(_) => "webhook".into(),
        crate::routine::Trigger::File { glob, .. } => {
            // Folder paths stay local; only the glob pattern is portable.
            format!("file:{glob}")
        }
        crate::routine::Trigger::Chat => "chat".into(),
    }
}

fn load_pins(config_dir: &Path) -> BTreeSet<String> {
    read_json::<Vec<String>>(&config_dir.join(PINS_FILE))
        .into_iter()
        .collect()
}

fn save_pins(config_dir: &Path, pins: &BTreeSet<String>) -> Result<(), String> {
    let mut ids: Vec<String> = pins.iter().cloned().collect();
    ids.sort();
    write_json(&config_dir.join(PINS_FILE), &ids)
}

fn scan_workboard(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::Workboard) {
        return;
    }
    let path = config_dir.join(WORKBOARD_FILE);
    // Unreadable board must not look empty — retained_present_keys keeps prior items.
    let Ok(cards) = crate::work_file::read_board(&path) else {
        return;
    };
    let deleted = work_deleted_ids(config_dir);
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    for card in cards {
        if deleted.contains(&card.id) {
            continue;
        }
        let thread_id = card.thread_id.as_ref().and_then(|tid| {
            if crate::chat_sync_policy::chat_sync_allowed(&policy, tid) {
                Some(tid.clone())
            } else {
                None
            }
        });
        let payload = WorkCardPayload {
            id: card.id.clone(),
            title: mesh_chat::sanitize_sync_text(&card.title, config_dir),
            detail: mesh_chat::sanitize_sync_text(&card.detail, config_dir),
            status: card.status.as_str().to_string(),
            order_key: order_key_from_rank(card.rank),
            notes: mesh_chat::sanitize_sync_text(&card.notes, config_dir),
            priority: card.priority.clone(),
            due_at: card.due_at,
            thread_id,
            plan_id: card.plan_id.clone(),
            step_titles: card
                .steps
                .iter()
                .map(|s| mesh_chat::sanitize_sync_text(&s.text, config_dir))
                .collect(),
            labels: Vec::new(),
        };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let key = format!("work:{}", card.id);
        let wall = now_ms.max(card.rev);
        let rec = finalize(
            config_dir,
            &key,
            device_id,
            wall,
            envelope("work", &card.id, device_id, wall, None, value),
        );
        out.insert(key, rec);
    }
}

fn scan_loops(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::Workboard) {
        return;
    }
    if open_loops_unreadable(config_dir) {
        return;
    }
    let store = crate::anticipation::load(config_dir);
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    for loop_item in store.loops {
        // Persist OpenLoop provenance into mesh meta so export exclusion
        // survives even if the store is later rewritten without the field.
        if let Some(chat) = loop_item.source_chat.as_deref() {
            remember_loop_source_chat(config_dir, &loop_item.key, Some(chat));
        }
        if loop_excluded_from_sync(
            config_dir,
            &policy,
            &loop_item.key,
            loop_item.source_chat.as_deref(),
        ) {
            continue;
        }
        let source_chat = resolved_loop_source_chat(
            config_dir,
            &loop_item.key,
            loop_item.source_chat.as_deref(),
        )
        .filter(|sid| crate::chat_sync_policy::chat_sync_allowed(&policy, sid));
        let payload = OpenLoopPayload {
            key: loop_item.key.clone(),
            summary: mesh_chat::sanitize_sync_text(&loop_item.summary, config_dir),
            next_action: loop_item
                .next_action
                .as_ref()
                .map(|s| mesh_chat::sanitize_sync_text(s, config_dir)),
            status: loop_item.status.as_str().to_string(),
            opened_ms: loop_item.opened_ms,
            closed_ms: loop_item.closed_ms,
            pinned: loop_item.pinned,
            accepted: loop_item.accepted,
            source_chat,
        };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let key = format!("loop:{}", loop_item.key);
        let wall = now_ms.max(loop_item.opened_ms);
        let rec = finalize(
            config_dir,
            &key,
            device_id,
            wall,
            envelope("loop", &loop_item.key, device_id, wall, None, value),
        );
        out.insert(key, rec);
    }
}

fn ensure_chat_state_from_pins(config_dir: &Path, device_id: &str, now_ms: u64) -> ChatStateStore {
    let mut store: ChatStateStore = read_json(&config_dir.join(CHAT_STATE_FILE));
    let pins = load_pins(config_dir);
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let mut dirty = false;
    for id in &pins {
        if crate::chat_sync_policy::is_main_chat_id(id)
            || !crate::chat_sync_policy::chat_sync_allowed(&policy, id)
        {
            continue;
        }
        let row = store
            .chats
            .entry(id.clone())
            .or_insert_with(|| ChatStateRow {
                pinned: true,
                pinned_hlc: hlc_now(device_id, now_ms, None),
                folder_id: None,
                folder_hlc: None,
            });
        if !row.pinned {
            row.pinned = true;
            row.pinned_hlc = hlc_now(device_id, now_ms, Some(&row.pinned_hlc));
            dirty = true;
        }
    }
    for (id, row) in store.chats.iter_mut() {
        if row.pinned && !pins.contains(id) {
            // Pin list is source of truth for local shell pins; keep HLC history.
            row.pinned = false;
            row.pinned_hlc = hlc_now(device_id, now_ms, Some(&row.pinned_hlc));
            dirty = true;
        }
    }
    if dirty {
        let _ = write_json(&config_dir.join(CHAT_STATE_FILE), &store);
    }
    store
}

fn scan_chat_state(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::ChatOrg) {
        return;
    }
    let store = ensure_chat_state_from_pins(config_dir, device_id, now_ms);
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    for (id, row) in store.chats {
        if crate::chat_sync_policy::is_main_chat_id(&id)
            || !crate::chat_sync_policy::chat_sync_allowed(&policy, &id)
        {
            continue;
        }
        let payload = ChatStatePayload {
            session_id: id.clone(),
            pinned: row.pinned,
            pinned_hlc: row.pinned_hlc.clone(),
            folder_id: row.folder_id.clone(),
            folder_hlc: row.folder_hlc.clone(),
        };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let key = format!("chatpin:{id}");
        let wall = now_ms.max(row.pinned_hlc.physical_ms);
        let rec = finalize(
            config_dir,
            &key,
            device_id,
            wall,
            envelope(
                "chatpin",
                &id,
                device_id,
                wall,
                Some(&row.pinned_hlc),
                value,
            ),
        );
        out.insert(key, rec);
    }
}

fn scan_notices(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::Notices) {
        return;
    }
    let mut store: NoticeStore = read_json(&config_dir.join(NOTICE_STATE_FILE));
    // Fold durable Pulse/update card read state into notice records when present.
    if let Ok(raw) = fs::read_to_string(config_dir.join(UPDATES_FILE)) {
        if let Ok(cards) = serde_json::from_str::<Vec<Value>>(&raw) {
            for card in cards {
                let id = card.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let source_id = card.get("sourceId").and_then(|v| v.as_str()).unwrap_or("");
                let key = if !source_id.is_empty() {
                    source_id.to_string()
                } else if !id.is_empty() {
                    id.to_string()
                } else {
                    continue;
                };
                // Exclude permission / consent / decision inbox style keys.
                let kind = card.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if kind.contains("permission")
                    || kind.contains("consent")
                    || key.starts_with("inbox:")
                    || key.starts_with("decision:")
                {
                    continue;
                }
                let status = card
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unread");
                let read = status == "opened" || status == "dismissed";
                let dismissed = status == "dismissed";
                let row = store
                    .notices
                    .entry(key.clone())
                    .or_insert_with(|| NoticeRow {
                        source: kind.to_string(),
                        read,
                        dismissed,
                        state_hlc: hlc_now(device_id, now_ms, None),
                    });
                if read && !row.read {
                    row.read = true;
                    row.state_hlc = hlc_now(device_id, now_ms, Some(&row.state_hlc));
                }
                if dismissed && !row.dismissed {
                    row.dismissed = true;
                    row.state_hlc = hlc_now(device_id, now_ms, Some(&row.state_hlc));
                }
            }
            let _ = write_json(&config_dir.join(NOTICE_STATE_FILE), &store);
        }
    }
    for (key, row) in store.notices {
        let payload = NoticeStatePayload {
            key: key.clone(),
            source: row.source.clone(),
            read: row.read,
            dismissed: row.dismissed,
            state_hlc: row.state_hlc.clone(),
        };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let item_key = format!("notice:{key}");
        let wall = now_ms.max(row.state_hlc.physical_ms);
        let rec = finalize(
            config_dir,
            &item_key,
            device_id,
            wall,
            envelope(
                "notice",
                &key,
                device_id,
                wall,
                Some(&row.state_hlc),
                value,
            ),
        );
        out.insert(item_key, rec);
    }
}

fn printer_map(config_dir: &Path) -> PrinterMap {
    read_json(&config_dir.join(PRINT_PRINTERS_FILE))
}

fn ensure_printer_sync_id(config_dir: &Path, local_key: &str) -> Result<String, String> {
    if local_key.trim().is_empty() {
        return Ok(String::new());
    }
    let mut map = printer_map(config_dir);
    if let Some(id) = map.local_to_sync.get(local_key) {
        return Ok(id.clone());
    }
    let id = format!("psync-{}", random_id());
    map.local_to_sync.insert(local_key.to_string(), id.clone());
    map.sync_to_local.insert(id.clone(), local_key.to_string());
    write_json(&config_dir.join(PRINT_PRINTERS_FILE), &map)?;
    Ok(id)
}

fn looks_like_network_secret(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("://")
        || lower.contains("token")
        || lower.contains("access")
        || lower.starts_with("http")
        || lower.contains(".local")
        || lower.contains("192.168.")
        || lower.contains("10.")
        || lower.contains(":8080")
        || lower.contains(":443")
}

fn scan_print(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::PrintLab) {
        return;
    }
    let Ok(ledger) = crate::print_ledger::load(config_dir) else {
        return;
    };
    for spool in &ledger.spools {
        if looks_like_network_secret(&spool.printer) || looks_like_network_secret(&spool.name) {
            continue;
        }
        let Ok(sync_id) = ensure_printer_sync_id(config_dir, &spool.printer) else {
            continue;
        };
        let payload = PrintPayload {
            subtype: "spool".into(),
            printer_sync_id: sync_id,
            spool_id: Some(spool.id.clone()),
            job_id: None,
            name: Some(mesh_chat::sanitize_sync_text(&spool.name, config_dir)),
            vendor: Some(spool.vendor.clone()),
            material: Some(spool.material.clone()),
            color: Some(spool.color.clone()),
            grams: Some(spool.grams),
            capacity: spool.capacity,
            grams_delta: None,
            entry_id: None,
            rating: None,
            calibration: None,
        };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let id = format!("spool:{}", spool.id);
        let key = format!("print:{id}");
        let rec = finalize(
            config_dir,
            &key,
            device_id,
            now_ms,
            envelope("print", &id, device_id, now_ms, None, value),
        );
        out.insert(key, rec);
    }
    let usage: UsageLedger = read_json(&config_dir.join(PRINT_USAGE_FILE));
    for (entry_id, entry) in usage.entries {
        let payload = PrintPayload {
            subtype: "usage".into(),
            printer_sync_id: entry.printer_sync_id.clone(),
            spool_id: Some(entry.spool_id.clone()),
            job_id: Some(entry.job_id.clone()),
            name: None,
            vendor: None,
            material: None,
            color: None,
            grams: None,
            capacity: None,
            grams_delta: Some(entry.grams_delta),
            entry_id: Some(entry_id.clone()),
            rating: None,
            calibration: None,
        };
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let id = format!("usage:{entry_id}");
        let key = format!("print:{id}");
        let rec = finalize(
            config_dir,
            &key,
            device_id,
            now_ms,
            envelope("print", &id, device_id, now_ms, None, value),
        );
        out.insert(key, rec);
    }
}

fn belief_portable(subject: &str) -> bool {
    let lower = subject.to_ascii_lowercase();
    !SENSITIVE_LEARN_PREFIXES.iter().any(|p| {
        let stem = p.trim_end_matches(':');
        lower.starts_with(p) || lower.contains(&format!(":{stem}:"))
    }) && !lower.contains("health")
        && !lower.contains("location")
        && !lower.contains("situational")
}

fn emit_learning_belief(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    payload: LearningBeliefPayload,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !belief_portable(&payload.subject) {
        return;
    }
    let sub = payload.subject.clone();
    let wall = now_ms.max(payload.last_ms);
    let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
    let key = format!("learnbelief:{sub}");
    let rec = finalize(
        config_dir,
        &key,
        device_id,
        wall,
        envelope("learnbelief", &sub, device_id, wall, None, value),
    );
    out.insert(key, rec);
}

fn scan_learning(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::Learning) {
        return;
    }
    if crate::learn::store::paused(config_dir) {
        // Paused store must not look empty — retained_present_keys keeps prior items.
        return;
    }
    let beliefs = crate::learn::store::load_beliefs(config_dir);
    let mut overlay = crate::learn::store::synced_beliefs(config_dir);
    for (subject, belief) in beliefs.iter() {
        let sub = subject.as_str();
        if !belief_portable(sub) {
            continue;
        }
        let (standing, last_ms) = match belief.standing {
            crate::learn::belief::Standing::Live => ("live", belief.last_ms),
            crate::learn::belief::Standing::Wrong => ("wrong", belief.last_ms),
            crate::learn::belief::Standing::Pinned => ("pinned", belief.last_ms),
            crate::learn::belief::Standing::Forgotten { at_ms } => {
                ("forgotten", at_ms.max(belief.last_ms))
            }
        };
        // An unchanged synced belief goes out as it came, so it is no new edit.
        let payload = match overlay.remove(sub) {
            Some(got)
                if got.standing == standing
                    && got.last_ms == last_ms
                    && crate::learn::store::from_synced(&got)
                        .is_some_and(|b| b.shape == belief.shape) =>
            {
                got
            }
            _ => LearningBeliefPayload {
                subject: sub.to_string(),
                source: belief.source.clone(),
                standing: standing.to_string(),
                first_ms: belief.first_ms,
                last_ms,
                origin_digests: vec![format!("{device_id}:{last_ms}")],
                shape: serde_json::to_value(belief.shape).ok(),
            },
        };
        emit_learning_belief(config_dir, device_id, now_ms, payload, out);
    }
    // Received mesh overlays must be re-exported so refresh does not tombstone them.
    for (_, payload) in overlay {
        emit_learning_belief(config_dir, device_id, now_ms, payload, out);
    }
    let habits_path = config_dir.join("learn").join("mesh-habits.json");
    let habits: BTreeMap<String, LearningHabitPayload> = read_json(&habits_path);
    for (subject, payload) in habits {
        let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
        let key = format!("learnhabit:{subject}");
        let rec = finalize(
            config_dir,
            &key,
            device_id,
            now_ms,
            envelope("learnhabit", &subject, device_id, now_ms, None, value),
        );
        out.insert(key, rec);
    }
}

fn assign_owner_if_unassigned(meta: &mut RoutineSyncMeta, device_id: &str) -> bool {
    if !meta.owner_device_id.trim().is_empty() {
        return false;
    }
    if is_placeholder_device_id(device_id) {
        // Leave unassigned so local routines keep running.
        return false;
    }
    meta.owner_device_id = device_id.to_string();
    meta.ownership_epoch = meta.ownership_epoch.max(1);
    true
}

fn scan_routines(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
    out: &mut BTreeMap<String, CollectionSyncRecord>,
) {
    if !category_enabled(config_dir, SyncCategory::Routines) {
        return;
    }
    recover_lost_local_ids(config_dir);
    remember_local_device_id(config_dir, device_id);
    let mine = local_device_ids(config_dir);
    let is_me = |id: &str| {
        !is_placeholder_device_id(device_id) && (id == device_id || mine.iter().any(|m| m == id))
    };
    let routines_dir = config_dir.join("routines");
    let entries = fs::read_dir(&routines_dir).into_iter().flatten();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let key = format!("routine:{name}");
        let meta_path = entry.path().join(ROUTINE_SYNC_SIDECAR);
        let mut meta: RoutineSyncMeta = read_json(&meta_path);
        // Owner auto-acks a pending claim on scan so the next export carries
        // the completed handoff without a separate UI step.
        if !meta.pending_owner.trim().is_empty() && is_me(&meta.owner_device_id) {
            if let Ok(epoch) = acknowledge_routine_claim(config_dir, &name, &meta.owner_device_id) {
                meta = read_json(&meta_path);
                let _ = epoch;
            }
        } else if !meta.pending_owner.trim().is_empty() && is_me(&meta.pending_owner) {
            let _ = finalize_routine_claim_if_due(config_dir, &name, &meta.pending_owner, now_ms);
            meta = read_json(&meta_path);
        }
        let routine_path = entry.path().join(crate::routine::FILE);
        if let Ok(raw) = fs::read_to_string(&routine_path) {
            if let Ok(routine) = serde_json::from_str::<crate::routine::Routine>(&raw) {
                if assign_owner_if_unassigned(&mut meta, device_id) {
                    let _ = write_json(&meta_path, &meta);
                }
                let portable_steps: Vec<String> = routine
                    .steps
                    .iter()
                    .filter_map(|s| {
                        let label = s.id.clone();
                        if label.is_empty() {
                            None
                        } else {
                            Some(mesh_chat::sanitize_sync_text(&label, config_dir))
                        }
                    })
                    .collect();
                let trigger_labels: Vec<String> = routine
                    .triggers
                    .iter()
                    .map(portable_trigger_label)
                    .collect();
                let owner = if is_placeholder_device_id(&meta.owner_device_id) {
                    String::new()
                } else {
                    meta.owner_device_id.clone()
                };
                // Skip export until we have a real owner — still keep unassigned local.
                if owner.is_empty() {
                    continue;
                }
                let payload = RoutinePayload {
                    name: routine.name.clone(),
                    about: mesh_chat::sanitize_sync_text(&routine.about, config_dir),
                    owner_device_id: owner,
                    ownership_epoch: meta.ownership_epoch.max(1),
                    pending_owner: meta.pending_owner.clone(),
                    pending_epoch: meta.pending_epoch,
                    pending_claimed_at_ms: meta.pending_claimed_at_ms,
                    trigger_labels,
                    portable_steps,
                    timezone: String::new(),
                };
                let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
                let rec = finalize(
                    config_dir,
                    &key,
                    device_id,
                    now_ms,
                    envelope("routine", &name, device_id, now_ms, None, value),
                );
                out.insert(key, rec);
                continue;
            }
        }
        // Received portable definition without local scripts — still export so
        // refresh does not tombstone the synced routine.
        let portable_path = entry.path().join("routine.portable.json");
        if let Ok(raw) = fs::read_to_string(&portable_path) {
            if let Ok(mut parsed) = serde_json::from_str::<RoutinePayload>(&raw) {
                if parsed.owner_device_id.trim().is_empty() {
                    parsed.owner_device_id = meta.owner_device_id.clone();
                }
                if parsed.ownership_epoch == 0 {
                    parsed.ownership_epoch = meta.ownership_epoch.max(1);
                }
                // Sidecar meta is authoritative for ownership + pending claims.
                if !meta.owner_device_id.trim().is_empty() {
                    parsed.owner_device_id = meta.owner_device_id.clone();
                    parsed.ownership_epoch = meta.ownership_epoch.max(1);
                }
                parsed.pending_owner = meta.pending_owner.clone();
                parsed.pending_epoch = meta.pending_epoch;
                parsed.pending_claimed_at_ms = meta.pending_claimed_at_ms;
                if is_placeholder_device_id(&parsed.owner_device_id) {
                    continue;
                }
                let value = serde_json::to_value(&parsed).unwrap_or(Value::Null);
                let rec = finalize(
                    config_dir,
                    &key,
                    device_id,
                    now_ms,
                    envelope("routine", &name, device_id, now_ms, None, value),
                );
                out.insert(key, rec);
            }
        }
    }
    // Automations
    let autos_path = config_dir.join("automations.json");
    if let Ok(raw) = fs::read_to_string(&autos_path) {
        if let Ok(list) = serde_json::from_str::<Vec<crate::automation::Automation>>(&raw) {
            let mut owners: AutomationOwners = read_json(&config_dir.join(AUTOMATION_OWNERS_FILE));
            let mut dirty = false;
            for auto in list {
                let id = if auto.id.is_empty() {
                    auto.name.clone()
                } else {
                    auto.id.clone()
                };
                let meta = owners.owners.entry(id.clone()).or_insert_with(|| {
                    if is_placeholder_device_id(device_id) {
                        RoutineSyncMeta::default()
                    } else {
                        dirty = true;
                        RoutineSyncMeta {
                            owner_device_id: device_id.to_string(),
                            ownership_epoch: 1,
                            ..RoutineSyncMeta::default()
                        }
                    }
                });
                if assign_owner_if_unassigned(meta, device_id) {
                    dirty = true;
                }
                if is_placeholder_device_id(&meta.owner_device_id) {
                    continue;
                }
                let payload = AutomationPayload {
                    id: id.clone(),
                    name: auto.name.clone(),
                    schedule: auto.schedule.clone(),
                    time: auto.time.clone(),
                    instructions: mesh_chat::sanitize_sync_text(&auto.instructions, config_dir),
                    owner_device_id: meta.owner_device_id.clone(),
                    ownership_epoch: meta.ownership_epoch,
                    enabled: auto.enabled,
                };
                let value = serde_json::to_value(&payload).unwrap_or(Value::Null);
                let key = format!("automation:{id}");
                let rec = finalize(
                    config_dir,
                    &key,
                    device_id,
                    now_ms,
                    envelope("automation", &id, device_id, now_ms, None, value),
                );
                out.insert(key, rec);
            }
            if dirty {
                let _ = write_json(&config_dir.join(AUTOMATION_OWNERS_FILE), &owners);
            }
        }
    }
    // Synced automation payloads without a local automations.json entry.
    if let Ok(entries) = fs::read_dir(config_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(id) = name
                .strip_prefix("mesh-automation-")
                .and_then(|s| s.strip_suffix(".json"))
            else {
                continue;
            };
            let key = format!("automation:{id}");
            if out.contains_key(&key) {
                continue;
            }
            let Ok(raw) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<AutomationPayload>(&raw) else {
                continue;
            };
            if is_placeholder_device_id(&parsed.owner_device_id) {
                continue;
            }
            let value = serde_json::to_value(&parsed).unwrap_or(Value::Null);
            let rec = finalize(
                config_dir,
                &key,
                device_id,
                now_ms,
                envelope("automation", id, device_id, now_ms, None, value),
            );
            out.insert(key, rec);
        }
    }
}

/// Scan every enabled category into live collection records keyed like the item log.
pub fn scan_live_collections(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
) -> BTreeMap<String, CollectionSyncRecord> {
    let mut out = BTreeMap::new();
    scan_workboard(config_dir, device_id, now_ms, &mut out);
    scan_loops(config_dir, device_id, now_ms, &mut out);
    scan_chat_state(config_dir, device_id, now_ms, &mut out);
    scan_notices(config_dir, device_id, now_ms, &mut out);
    scan_print(config_dir, device_id, now_ms, &mut out);
    scan_learning(config_dir, device_id, now_ms, &mut out);
    scan_routines(config_dir, device_id, now_ms, &mut out);
    out
}

/// Keys that must stay present (no tombstone) even when not exported.
pub fn retained_present_keys(config_dir: &Path, log_keys: &BTreeSet<String>) -> BTreeSet<String> {
    let mut keep = BTreeSet::new();
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let learning_paused =
        category_enabled(config_dir, SyncCategory::Learning) && crate::learn::store::paused(config_dir);
    let work_bad = category_enabled(config_dir, SyncCategory::Workboard)
        && (workboard_unreadable(config_dir) || open_loops_unreadable(config_dir));
    let print_bad =
        category_enabled(config_dir, SyncCategory::PrintLab) && print_ledger_unreadable(config_dir);
    for key in log_keys {
        let Some((kind, id)) = key.split_once(':') else {
            continue;
        };
        if let Some(cat) = category_for_kind_token(kind) {
            if !category_enabled(config_dir, cat) {
                keep.insert(key.clone());
                continue;
            }
        }
        match kind {
            "chatpin" => {
                if crate::chat_sync_policy::is_main_chat_id(id)
                    || !crate::chat_sync_policy::chat_sync_allowed(&policy, id)
                {
                    keep.insert(key.clone());
                }
            }
            "loop" => {
                if loop_excluded_from_sync(config_dir, &policy, id, None) || work_bad {
                    keep.insert(key.clone());
                }
            }
            "work" => {
                if work_bad {
                    keep.insert(key.clone());
                }
            }
            "learnbelief" | "learnhabit" if learning_paused => {
                keep.insert(key.clone());
            }
            "print" if print_bad => {
                keep.insert(key.clone());
            }
            _ => {}
        }
    }
    keep
}

fn apply_work(config_dir: &Path, rec: &CollectionSyncRecord) -> Result<bool, String> {
    let Some(payload) = rec.payload.as_ref().filter(|_| !rec.deleted) else {
        // True deletion: remove the card and remember the id so rescans stay deleted.
        let path = config_dir.join(WORKBOARD_FILE);
        let _ = crate::work_file::update_board(&path, |cards| {
            cards.retain(|c| c.id != rec.id);
            Ok(())
        });
        mark_work_deleted(config_dir, &rec.id)?;
        return Ok(true);
    };
    let parsed: WorkCardPayload =
        serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
    clear_work_deleted(config_dir, &parsed.id)?;
    let path = config_dir.join(WORKBOARD_FILE);
    crate::work_file::update_board(&path, |cards| {
        let status = crate::workboard::BoardStatus::parse(&parsed.status)
            .unwrap_or(crate::workboard::BoardStatus::Todo);
        let rank = parsed
            .order_key
            .parse::<u64>()
            .ok()
            .map(|v| v as i64 - (i64::MAX / 4))
            .unwrap_or(0);
        if let Some(card) = cards.iter_mut().find(|c| c.id == parsed.id) {
            // Field-wise merge; never touch run_state / leases / queued_ms.
            card.title = parsed.title.clone();
            card.detail = parsed.detail.clone();
            card.status = status;
            card.rank = rank;
            card.notes = parsed.notes.clone();
            card.priority = parsed.priority.clone();
            card.due_at = parsed.due_at;
            if let Some(tid) = &parsed.thread_id {
                card.thread_id = Some(tid.clone());
            }
            card.plan_id = parsed.plan_id.clone();
        } else {
            let mut card = BoardCard::new(&parsed.title, &parsed.detail, &parsed.priority);
            card.id = parsed.id.clone();
            card.status = status;
            card.rank = rank;
            card.notes = parsed.notes.clone();
            card.due_at = parsed.due_at;
            card.thread_id = parsed.thread_id.clone();
            card.plan_id = parsed.plan_id.clone();
            // Receiving must never start an agent.
            card.run_state = crate::work_resume::RunState::default();
            card.queued_ms = 0;
            cards.push(card);
        }
        Ok(())
    })?;
    Ok(true)
}

fn apply_loop(config_dir: &Path, rec: &CollectionSyncRecord) -> Result<bool, String> {
    if rec.deleted {
        let _ = crate::anticipation::update_store(config_dir, |store| {
            store.loops.retain(|l| l.key != rec.id);
            if !store.dismissed.contains(&rec.id) {
                store.dismissed.push(rec.id.clone());
            }
            Ok(())
        });
        return Ok(true);
    }
    let Some(payload) = rec.payload.as_ref() else {
        return Ok(false);
    };
    let parsed: OpenLoopPayload =
        serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
    remember_loop_source_chat(config_dir, &parsed.key, parsed.source_chat.as_deref());
    crate::anticipation::update_store(config_dir, |store| {
        let status = crate::anticipation::LoopStatus::parse(&parsed.status);
        if let Some(existing) = store.loops.iter_mut().find(|l| l.key == parsed.key) {
            // Completed never reopens from an older copy.
            if existing.status == crate::anticipation::LoopStatus::Closed
                && status == crate::anticipation::LoopStatus::Open
            {
                return Ok(());
            }
            if status == crate::anticipation::LoopStatus::Closed {
                existing.status = crate::anticipation::LoopStatus::Closed;
                existing.closed_ms = parsed
                    .closed_ms
                    .or(existing.closed_ms)
                    .or(Some(rec.hlc.physical_ms));
            } else if existing.status != crate::anticipation::LoopStatus::Closed {
                existing.status = status;
            }
            existing.summary = parsed.summary.clone();
            existing.next_action = parsed.next_action.clone();
            existing.pinned = parsed.pinned;
            existing.accepted = parsed.accepted;
            existing.opened_ms = existing.opened_ms.min(parsed.opened_ms.max(1));
            if existing.source_chat.as_ref().is_none_or(|s| s.trim().is_empty()) {
                existing.source_chat = parsed.source_chat.clone();
            }
        } else {
            store.loops.push(crate::anticipation::OpenLoop {
                key: parsed.key.clone(),
                summary: parsed.summary.clone(),
                next_action: parsed.next_action.clone(),
                why_now: None,
                target_artifact: None,
                status,
                opened_ms: parsed.opened_ms,
                closed_ms: parsed.closed_ms,
                expires_ms: parsed
                    .opened_ms
                    .saturating_add(crate::anticipation::EXPIRE_MS),
                pinned: parsed.pinned,
                accepted: parsed.accepted,
                time_bound: false,
                extended_window_start_ms: None,
                snoozed_until_ms: None,
                content_fingerprint: None,
                source_chat: parsed.source_chat.clone(),
            });
        }
        Ok(())
    })?;
    Ok(true)
}

fn apply_chat_state(config_dir: &Path, rec: &CollectionSyncRecord) -> Result<bool, String> {
    if crate::chat_sync_policy::is_main_chat_id(&rec.id) {
        return Ok(false);
    }
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    if !crate::chat_sync_policy::chat_sync_allowed(&policy, &rec.id) {
        return Ok(false);
    }
    let mut store: ChatStateStore = read_json(&config_dir.join(CHAT_STATE_FILE));
    if rec.deleted {
        store.chats.remove(&rec.id);
        let mut pins = load_pins(config_dir);
        pins.remove(&rec.id);
        save_pins(config_dir, &pins)?;
        write_json(&config_dir.join(CHAT_STATE_FILE), &store)?;
        return Ok(true);
    }
    let Some(payload) = rec.payload.as_ref() else {
        return Ok(false);
    };
    let parsed: ChatStatePayload =
        serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
    let row = store.chats.entry(parsed.session_id.clone()).or_default();
    // Explicit pin value with HLC — never toggle.
    if hlc_dominates(&parsed.pinned_hlc, &row.pinned_hlc)
        || (row.pinned_hlc.physical_ms == 0 && row.pinned_hlc.logical == 0)
    {
        row.pinned = parsed.pinned;
        row.pinned_hlc = parsed.pinned_hlc.clone();
    }
    if let (Some(fid), Some(fhlc)) = (&parsed.folder_id, &parsed.folder_hlc) {
        let take = row
            .folder_hlc
            .as_ref()
            .map(|h| hlc_dominates(fhlc, h))
            .unwrap_or(true);
        if take {
            // Deleted folder on this device → unfiled.
            if store.folders.contains_key(fid) || fid.is_empty() {
                row.folder_id = if fid.is_empty() {
                    None
                } else {
                    Some(fid.clone())
                };
            } else {
                row.folder_id = None;
            }
            row.folder_hlc = Some(fhlc.clone());
        }
    }
    let mut pins = load_pins(config_dir);
    if row.pinned {
        pins.insert(parsed.session_id.clone());
    } else {
        pins.remove(&parsed.session_id);
    }
    save_pins(config_dir, &pins)?;
    write_json(&config_dir.join(CHAT_STATE_FILE), &store)?;
    Ok(true)
}

fn apply_notice(config_dir: &Path, rec: &CollectionSyncRecord) -> Result<bool, String> {
    if rec.id.starts_with("inbox:") || rec.id.starts_with("decision:") {
        return Ok(false);
    }
    let mut store: NoticeStore = read_json(&config_dir.join(NOTICE_STATE_FILE));
    if rec.deleted {
        store.notices.remove(&rec.id);
        write_json(&config_dir.join(NOTICE_STATE_FILE), &store)?;
        return Ok(true);
    }
    let Some(payload) = rec.payload.as_ref() else {
        return Ok(false);
    };
    let parsed: NoticeStatePayload =
        serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
    {
        let row = store.notices.entry(parsed.key.clone()).or_default();
        if hlc_dominates(&parsed.state_hlc, &row.state_hlc)
            || (row.state_hlc.physical_ms == 0 && row.state_hlc.logical == 0)
        {
            // Monotonic read/dismissed; explicit unread needs newer HLC (already checked).
            row.read = parsed.read;
            row.dismissed = parsed.dismissed;
            row.state_hlc = parsed.state_hlc.clone();
            row.source = parsed.source.clone();
        } else {
            // Never clear read/dismissed from an older copy.
            row.read |= parsed.read;
            row.dismissed |= parsed.dismissed;
        }
    }
    let merged = store.notices.get(&parsed.key).cloned().unwrap_or_default();
    write_json(&config_dir.join(NOTICE_STATE_FILE), &store)?;
    // Apply onto existing update cards only — never create cards (no OS notifications).
    let updates_path = config_dir.join(UPDATES_FILE);
    if let Ok(raw) = fs::read_to_string(&updates_path) {
        if let Ok(mut cards) = serde_json::from_str::<Vec<Value>>(&raw) {
            let mut dirty = false;
            for card in &mut cards {
                let id = card.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let source_id = card.get("sourceId").and_then(|v| v.as_str()).unwrap_or("");
                let key = if !source_id.is_empty() { source_id } else { id };
                if key != parsed.key {
                    continue;
                }
                if merged.dismissed {
                    card["status"] = json!("dismissed");
                    card["dismissedAt"] = json!(merged.state_hlc.physical_ms);
                } else if merged.read {
                    card["status"] = json!("opened");
                }
                dirty = true;
            }
            if dirty {
                let _ = write_json(&updates_path, &cards);
            }
        }
    }
    Ok(true)
}

fn edit_print_ledger<R>(
    config_dir: &Path,
    change: impl FnOnce(&mut crate::print_ledger::Ledger) -> Result<R, String>,
) -> Result<R, String> {
    // Local mesh helper: load/modify/save through the public load API and atomic write.
    // Receiving sync must never talk to a printer.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = config_dir.join(crate::print_ledger::LEDGER_FILE);
    let mut ledger = crate::print_ledger::load(config_dir)?;
    let out = change(&mut ledger)?;
    let body = serde_json::to_vec_pretty(&ledger).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&path, &body)?;
    Ok(out)
}

fn apply_print(config_dir: &Path, rec: &CollectionSyncRecord) -> Result<bool, String> {
    let Some(payload) = rec.payload.as_ref() else {
        return Ok(rec.deleted);
    };
    let parsed: PrintPayload =
        serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
    // Strict privacy: reject network/token fields if they sneak in.
    for s in [
        parsed.printer_sync_id.as_str(),
        parsed.name.as_deref().unwrap_or(""),
        parsed.vendor.as_deref().unwrap_or(""),
    ] {
        if looks_like_network_secret(s) {
            return Ok(false);
        }
    }
    if parsed.subtype == "usage" {
        let entry_id = parsed.entry_id.clone().unwrap_or_else(|| {
            format!(
                "{}:{}",
                parsed.printer_sync_id,
                parsed.job_id.clone().unwrap_or_default()
            )
        });
        let mut usage: UsageLedger = read_json(&config_dir.join(PRINT_USAGE_FILE));
        // Dedup by printer_sync_id + job_id via unique entry ids.
        let dup = usage.entries.values().any(|e| {
            e.printer_sync_id == parsed.printer_sync_id
                && e.job_id == parsed.job_id.clone().unwrap_or_default()
        });
        if !dup {
            usage.entries.insert(
                entry_id,
                UsageEntry {
                    printer_sync_id: parsed.printer_sync_id.clone(),
                    job_id: parsed.job_id.clone().unwrap_or_default(),
                    spool_id: parsed.spool_id.clone().unwrap_or_default(),
                    grams_delta: parsed.grams_delta.unwrap_or(0.0),
                    at_ms: rec.hlc.physical_ms,
                },
            );
            write_json(&config_dir.join(PRINT_USAGE_FILE), &usage)?;
            // Apply grams to local spool when mapped; never send printer commands.
            if let (Some(spool_id), Some(delta)) = (&parsed.spool_id, parsed.grams_delta) {
                let _ = edit_print_ledger(config_dir, |ledger| {
                    if let Some(spool) = ledger.spools.iter_mut().find(|s| s.id == *spool_id) {
                        spool.grams = (spool.grams - delta).max(0.0);
                    }
                    Ok(())
                });
            }
        }
        return Ok(true);
    }
    if parsed.subtype == "spool" {
        let spool_id = parsed.spool_id.clone().unwrap_or_else(|| rec.id.clone());
        let _ = edit_print_ledger(config_dir, |ledger| {
            if let Some(spool) = ledger.spools.iter_mut().find(|s| s.id == spool_id) {
                if let Some(name) = &parsed.name {
                    spool.name = name.clone();
                }
                if let Some(vendor) = &parsed.vendor {
                    spool.vendor = vendor.clone();
                }
                if let Some(material) = &parsed.material {
                    spool.material = material.clone();
                }
                if let Some(color) = &parsed.color {
                    spool.color = color.clone();
                }
                if let Some(grams) = parsed.grams {
                    spool.grams = grams;
                }
                if parsed.capacity.is_some() {
                    spool.capacity = parsed.capacity;
                }
                // Keep local printer mapping; never overwrite with LAN identity.
            } else {
                ledger.spools.push(crate::print_ledger::Spool {
                    id: spool_id.clone(),
                    name: parsed.name.clone().unwrap_or_default(),
                    vendor: parsed.vendor.clone().unwrap_or_default(),
                    material: parsed.material.clone().unwrap_or_default(),
                    color: parsed.color.clone().unwrap_or_default(),
                    grams: parsed.grams.unwrap_or(0.0),
                    capacity: parsed.capacity,
                    printer: String::new(),
                    slot: None,
                    reading: None,
                    since: rec.hlc.physical_ms,
                    placed: rec.hlc.physical_ms,
                    calibrations: Vec::new(),
                });
            }
            Ok(())
        });
        // Remember unmatched printer sync id.
        let mut map = printer_map(config_dir);
        map.sync_to_local
            .entry(parsed.printer_sync_id.clone())
            .or_default();
        let _ = write_json(&config_dir.join(PRINT_PRINTERS_FILE), &map);
        return Ok(true);
    }
    if parsed.subtype == "calibration" || parsed.subtype == "rating" {
        // Store under print sync sidecar; applying calibration never sends printer commands.
        let path = config_dir.join(format!(
            "mesh-print-{}-{}.json",
            parsed.subtype, parsed.printer_sync_id
        ));
        write_json(&path, payload)?;
        return Ok(true);
    }
    Ok(false)
}

fn apply_learning(config_dir: &Path, rec: &CollectionSyncRecord) -> Result<bool, String> {
    if !category_enabled(config_dir, SyncCategory::Learning) {
        return Ok(false);
    }
    if crate::learn::store::paused(config_dir) {
        return Ok(false);
    }
    if rec.kind == "learnbelief" {
        if !belief_portable(&rec.id) {
            return Ok(false);
        }
        if rec.deleted {
            // Tombstone / forget propagates under learn.lock.
            let _lock = crate::learn::store::hold_lock(config_dir);
            let overlay_path = config_dir.join("learn").join("mesh-beliefs.json");
            let mut overlay: BTreeMap<String, LearningBeliefPayload> = read_json(&overlay_path);
            overlay.remove(&rec.id);
            write_json(&overlay_path, &overlay)?;
            return Ok(true);
        }
        let Some(payload) = rec.payload.as_ref() else {
            return Ok(false);
        };
        let parsed: LearningBeliefPayload =
            serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
        if !belief_portable(&parsed.subject) {
            return Ok(false);
        }
        let _lock = crate::learn::store::hold_lock(config_dir);
        let forgotten = crate::learn::store::forgotten_at(config_dir);
        if forgotten > 0 && parsed.last_ms <= forgotten {
            // Learned before the user forgot everything here.
            return Ok(false);
        }
        // Per-origin digests: skip if we already recorded this contribution.
        let overlay_path = config_dir.join("learn").join("mesh-beliefs.json");
        let mut overlay: BTreeMap<String, LearningBeliefPayload> = read_json(&overlay_path);
        if let Some(existing) = overlay.get(&parsed.subject) {
            let mut digests: BTreeSet<String> = existing.origin_digests.iter().cloned().collect();
            let before = digests.len();
            for d in &parsed.origin_digests {
                digests.insert(d.clone());
            }
            // Forgetting or ruling out a line can keep its clock.
            let ruled = existing.standing != parsed.standing && parsed.last_ms >= existing.last_ms;
            if digests.len() == before && existing.last_ms >= parsed.last_ms && !ruled {
                return Ok(true);
            }
            let mut merged = parsed.clone();
            merged.origin_digests = digests.into_iter().collect();
            merged.last_ms = merged.last_ms.max(existing.last_ms);
            overlay.insert(parsed.subject.clone(), merged);
        } else {
            overlay.insert(parsed.subject.clone(), parsed.clone());
        }
        write_json(&overlay_path, &overlay)?;
        return Ok(true);
    }
    if rec.kind == "learnhabit" {
        if rec.deleted {
            let path = config_dir.join("learn").join("mesh-habits.json");
            let mut overlay: BTreeMap<String, LearningHabitPayload> = read_json(&path);
            overlay.remove(&rec.id);
            write_json(&path, &overlay)?;
            return Ok(true);
        }
        let Some(payload) = rec.payload.as_ref() else {
            return Ok(false);
        };
        let parsed: LearningHabitPayload =
            serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
        let path = config_dir.join("learn").join("mesh-habits.json");
        let mut overlay: BTreeMap<String, LearningHabitPayload> = read_json(&path);
        overlay.insert(parsed.subject.clone(), parsed);
        write_json(&path, &overlay)?;
        return Ok(true);
    }
    Ok(false)
}

fn apply_routine(
    config_dir: &Path,
    rec: &CollectionSyncRecord,
    now_ms: u64,
) -> Result<bool, String> {
    if !category_enabled(config_dir, SyncCategory::Routines) {
        return Ok(false);
    }
    let Some(payload) = rec.payload.as_ref() else {
        if rec.deleted && safe_name(&rec.id) {
            drop_remote_copy(config_dir, &rec.kind, &rec.id);
        }
        return Ok(rec.deleted);
    };
    if rec.kind == "routine" {
        let parsed: RoutinePayload =
            serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
        if is_placeholder_device_id(&parsed.owner_device_id) {
            return Err("routine requires a real ownerDeviceId".into());
        }
        let dir = config_dir.join("routines").join(&parsed.name);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let meta_path = dir.join(ROUTINE_SYNC_SIDECAR);
        let existing: RoutineSyncMeta = read_json(&meta_path);
        // Local pending claim with a higher base epoch must not be clobbered
        // by a stale remote that lacks the claim.
        if existing.ownership_epoch > parsed.ownership_epoch
            && existing.pending_epoch >= existing.ownership_epoch
            && !existing.pending_owner.is_empty()
            && parsed.pending_owner.is_empty()
        {
            return Ok(false);
        }
        if existing.ownership_epoch > parsed.ownership_epoch
            && existing.pending_owner.is_empty()
            && parsed.pending_owner.is_empty()
        {
            // Newer local ownership wins; ignore stale transfer.
            return Ok(false);
        }
        let mine = local_device_ids(config_dir);
        let mut next = RoutineSyncMeta {
            owner_device_id: parsed.owner_device_id.clone(),
            ownership_epoch: parsed.ownership_epoch,
            pending_owner: parsed.pending_owner.clone(),
            pending_epoch: parsed.pending_epoch,
            pending_claimed_at_ms: parsed.pending_claimed_at_ms,
        };
        // Prefer the fresher pending claim when both sides have one.
        if !existing.pending_owner.is_empty()
            && (parsed.pending_owner.is_empty()
                || existing.pending_epoch > parsed.pending_epoch
                || (existing.pending_epoch == parsed.pending_epoch
                    && existing.pending_claimed_at_ms > parsed.pending_claimed_at_ms))
        {
            next.pending_owner = existing.pending_owner.clone();
            next.pending_epoch = existing.pending_epoch;
            next.pending_claimed_at_ms = existing.pending_claimed_at_ms;
            // Keep the higher known ownership epoch as the base.
            next.ownership_epoch = existing.ownership_epoch.max(parsed.ownership_epoch);
            next.owner_device_id = if existing.ownership_epoch >= parsed.ownership_epoch {
                existing.owner_device_id.clone()
            } else {
                parsed.owner_device_id.clone()
            };
        }
        write_json(&meta_path, &next)?;
        // Current owner receiving a pending claim auto-acks immediately.
        if !next.pending_owner.is_empty() {
            if mine.contains(&next.owner_device_id) {
                let _ = acknowledge_routine_claim(config_dir, &parsed.name, &next.owner_device_id);
            } else if mine.contains(&next.pending_owner) {
                let _ = finalize_routine_claim_if_due(
                    config_dir,
                    &parsed.name,
                    &next.pending_owner,
                    now_ms,
                );
            }
        }
        // Portable definition sidecar for non-owner read-only display.
        let mut portable = parsed.clone();
        let meta_after: RoutineSyncMeta = read_json(&meta_path);
        portable.owner_device_id = meta_after.owner_device_id.clone();
        portable.ownership_epoch = meta_after.ownership_epoch;
        portable.pending_owner = meta_after.pending_owner.clone();
        portable.pending_epoch = meta_after.pending_epoch;
        portable.pending_claimed_at_ms = meta_after.pending_claimed_at_ms;
        write_json(&dir.join("routine.portable.json"), &portable)?;
        // Do not write shell/scripts; local scripts stay on the owner.
        return Ok(true);
    }
    if rec.kind == "automation" {
        let parsed: AutomationPayload =
            serde_json::from_value(payload.clone()).map_err(|e| e.to_string())?;
        if is_placeholder_device_id(&parsed.owner_device_id) {
            return Err("automation requires a real ownerDeviceId".into());
        }
        let mut owners: AutomationOwners = read_json(&config_dir.join(AUTOMATION_OWNERS_FILE));
        let prev = owners.owners.get(&parsed.id).cloned().unwrap_or_default();
        if prev.ownership_epoch > parsed.ownership_epoch {
            return Ok(false);
        }
        owners.owners.insert(
            parsed.id.clone(),
            RoutineSyncMeta {
                owner_device_id: parsed.owner_device_id.clone(),
                ownership_epoch: parsed.ownership_epoch,
                pending_owner: prev.pending_owner,
                pending_epoch: prev.pending_epoch,
                pending_claimed_at_ms: prev.pending_claimed_at_ms,
            },
        );
        write_json(&config_dir.join(AUTOMATION_OWNERS_FILE), &owners)?;
        write_json(
            &config_dir.join(format!("mesh-automation-{}.json", parsed.id)),
            &parsed,
        )?;
        return Ok(true);
    }
    Ok(false)
}

/// Apply remote collection records. Never starts agents, prints, or routines.
///
/// Last-writer-wins by envelope HLC: stale or equal envelopes are ignored so
/// replays cannot overwrite newer local data.
pub fn apply_collections(
    config_dir: &Path,
    _device_id: &str,
    records: &[CollectionSyncRecord],
    now_ms: u64,
) -> Result<usize, String> {
    let mut applied = 0usize;
    let mut meta = load_collection_meta(config_dir);
    let mut meta_dirty = false;
    for rec in records {
        if !kind_enabled(config_dir, &rec.kind) {
            continue;
        }
        let key = format!("{}:{}", rec.kind, rec.id);
        if let Some(prev) = meta.entries.get(&key) {
            if hlc_cmp(&rec.hlc, &prev.hlc) != Ordering::Greater {
                // Stale or equal envelope — ignore (last-writer-wins by HLC).
                continue;
            }
        }
        let ok = match rec.kind.as_str() {
            "work" => apply_work(config_dir, rec)?,
            "loop" => apply_loop(config_dir, rec)?,
            "chatpin" => apply_chat_state(config_dir, rec)?,
            "notice" => apply_notice(config_dir, rec)?,
            "print" => apply_print(config_dir, rec)?,
            "learnbelief" | "learnhabit" => apply_learning(config_dir, rec)?,
            "routine" | "automation" => apply_routine(config_dir, rec, now_ms)?,
            _ => false,
        };
        if ok {
            meta.entries.insert(
                key,
                CollectionMetaEntry {
                    content_digest: collection_digest(rec),
                    hlc: rec.hlc.clone(),
                },
            );
            meta_dirty = true;
            applied += 1;
        }
    }
    if meta_dirty {
        save_collection_meta(config_dir, &meta)?;
        if records.iter().any(|r| r.kind == "learnbelief") {
            crate::learn::hub::refresh(config_dir);
        }
    }
    Ok(applied)
}

/// Drop collection records a legacy/incapable peer cannot understand.
///
/// An empty `peer_id`, or a peer with no capability record yet, leaves
/// collections alone (older peers ignore unknown `AmrDelta` fields). Once a
/// peer has advertised kinds, only those kinds are sent.
pub fn strip_unsupported_collections(
    delta: &mut crate::hub_sync::AmrDelta,
    config_dir: &Path,
    peer_id: &str,
) {
    if peer_id.trim().is_empty() || !super::category::peer_has_caps(config_dir, peer_id) {
        return;
    }
    delta
        .collections
        .retain(|rec| peer_accepts_kind(config_dir, peer_id, &rec.kind));
}

fn safe_name(name: &str) -> bool {
    !name.trim().is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':'])
}

/// A job deleted on its owner leaves this computer's read-only list.
fn drop_remote_copy(config_dir: &Path, kind: &str, id: &str) {
    if kind == "routine" {
        let dir = config_dir.join("routines").join(id);
        let _ = fs::remove_file(dir.join(ROUTINE_PORTABLE));
        if !dir.join(crate::routine::FILE).exists() {
            let _ = fs::remove_file(dir.join(ROUTINE_SYNC_SIDECAR));
            let _ = fs::remove_dir(&dir);
        }
    } else if kind == "automation" {
        let _ = fs::remove_file(config_dir.join(format!("mesh-automation-{id}.json")));
    }
}

fn hub_state_id(config_dir: &Path) -> Option<String> {
    crate::load_hub_state(&config_dir.join("hub-state.json"))
        .map(|s| s.device_id)
        .filter(|id| !id.trim().is_empty())
}

fn paired_ids(config_dir: &Path) -> Vec<String> {
    let cursors: BTreeMap<String, Value> = read_json(&config_dir.join(SYNC_CURSORS_FILE));
    cursors
        .values()
        .filter_map(|m| m.get("localDeviceId")?.as_str())
        .map(|id| id.trim().to_string())
        .filter(|id| !is_placeholder_device_id(id))
        .collect()
}

fn saved_ids(config_dir: &Path) -> Vec<String> {
    read_json(&config_dir.join(LOCAL_IDS_FILE))
}

/// Keep `id` as one of this computer's own ids, past unpairing and restarts.
pub fn remember_local_device_id(config_dir: &Path, id: &str) {
    let id = id.trim();
    let mut saved = saved_ids(config_dir);
    let before = saved.len();
    for one in paired_ids(config_dir)
        .into_iter()
        .chain(std::iter::once(id.to_string()))
    {
        if !is_placeholder_device_id(&one) && !saved.contains(&one) {
            saved.push(one);
        }
    }
    if saved.len() != before {
        let _ = write_json(&config_dir.join(LOCAL_IDS_FILE), &saved);
    }
}

/// Every id this computer syncs under or synced under before.
fn local_device_ids(config_dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = hub_state_id(config_dir).into_iter().collect();
    ids.extend(paired_ids(config_dir));
    ids.extend(saved_ids(config_dir).into_iter().rev());
    ids
}

fn is_local_device(config_dir: &Path, id: &str) -> bool {
    !is_placeholder_device_id(id) && local_device_ids(config_dir).iter().any(|m| m == id)
}

/// This computer's device id: from `hub-state.json`, else the one a pairing
/// gave it.
pub fn local_hub_device_id(config_dir: &Path) -> Option<String> {
    local_device_ids(config_dir).into_iter().next()
}

/// Older builds stamped a job with a pairing id they later lost. A first
/// owner on a job made here, with no copy received from a peer, was this
/// computer.
fn recover_lost_local_ids(config_dir: &Path) {
    let first = |m: &RoutineSyncMeta| {
        m.ownership_epoch <= 1 && !is_placeholder_device_id(&m.owner_device_id)
    };
    let mut stamped = Vec::new();
    for entry in fs::read_dir(config_dir.join("routines"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = entry.path();
        if dir.join(crate::routine::FILE).is_file() && !dir.join(ROUTINE_PORTABLE).exists() {
            let meta: RoutineSyncMeta = read_json(&dir.join(ROUTINE_SYNC_SIDECAR));
            if first(&meta) {
                stamped.push(meta.owner_device_id);
            }
        }
    }
    let owners: AutomationOwners = read_json(&config_dir.join(AUTOMATION_OWNERS_FILE));
    if !owners.owners.is_empty() {
        for id in local_automation_ids(config_dir) {
            if let Some(meta) = owners.owners.get(&id)
                && first(meta)
                && !config_dir
                    .join(format!("mesh-automation-{id}.json"))
                    .exists()
            {
                stamped.push(meta.owner_device_id.clone());
            }
        }
    }
    if stamped.is_empty() {
        return;
    }
    let mut mine = local_device_ids(config_dir);
    for id in stamped {
        if !mine.contains(&id) {
            remember_local_device_id(config_dir, &id);
            mine.push(id);
        }
    }
}

fn local_automation_ids(config_dir: &Path) -> BTreeSet<String> {
    let list: Vec<crate::automation::Automation> = read_json(&config_dir.join("automations.json"));
    list.into_iter()
        .map(|a| if a.id.is_empty() { a.name } else { a.id })
        .collect()
}

/// Routines that live on another paired computer, for read-only display.
pub fn remote_routines(config_dir: &Path) -> Vec<RoutinePayload> {
    let mut out = Vec::new();
    for entry in fs::read_dir(config_dir.join("routines"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = entry.path();
        if dir.join(crate::routine::FILE).exists() {
            continue;
        }
        let Some(mut r) = fs::read_to_string(dir.join(ROUTINE_PORTABLE))
            .ok()
            .and_then(|raw| serde_json::from_str::<RoutinePayload>(&raw).ok())
        else {
            continue;
        };
        r.name = entry.file_name().to_string_lossy().to_string();
        let meta: RoutineSyncMeta = read_json(&dir.join(ROUTINE_SYNC_SIDECAR));
        if !meta.owner_device_id.trim().is_empty() {
            r.owner_device_id = meta.owner_device_id;
            r.ownership_epoch = meta.ownership_epoch;
        }
        out.push(r);
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Automations that live on another paired computer, for read-only display.
pub fn remote_automations(config_dir: &Path) -> Vec<AutomationPayload> {
    let local = local_automation_ids(config_dir);
    let mut out: Vec<AutomationPayload> = fs::read_dir(config_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with("mesh-automation-")
                && name.ends_with(".json")
                && name != AUTOMATION_OWNERS_FILE
        })
        .filter_map(|e| {
            serde_json::from_str::<AutomationPayload>(&fs::read_to_string(e.path()).ok()?).ok()
        })
        .filter(|a| !local.contains(&a.id))
        .collect();
    out.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
    out
}

/// Owner sidecar for a routine, if any.
pub fn routine_owner_meta(config_dir: &Path, routine_name: &str) -> Option<RoutineSyncMeta> {
    let path = config_dir
        .join("routines")
        .join(routine_name)
        .join(ROUTINE_SYNC_SIDECAR);
    let meta: RoutineSyncMeta = read_json(&path);
    if meta.owner_device_id.trim().is_empty() {
        None
    } else {
        Some(meta)
    }
}

/// Whether this device may execute a routine/automation (owner gate).
pub fn this_device_owns_routine(
    config_dir: &Path,
    this_device_id: &str,
    routine_name: &str,
) -> bool {
    let meta: RoutineSyncMeta = read_json(
        &config_dir
            .join("routines")
            .join(routine_name)
            .join(ROUTINE_SYNC_SIDECAR),
    );
    if is_placeholder_device_id(&meta.owner_device_id) {
        // Unassigned / placeholder: any local device may run it.
        return true;
    }
    meta.owner_device_id == this_device_id
}

pub fn this_device_owns_automation(
    config_dir: &Path,
    this_device_id: &str,
    automation_id: &str,
) -> bool {
    let owners: AutomationOwners = read_json(&config_dir.join(AUTOMATION_OWNERS_FILE));
    match owners.owners.get(automation_id) {
        None => true,
        Some(meta) => meta.owner_device_id == this_device_id,
    }
}

/// Whether this computer may run the routine: nobody owns it, or one of
/// this computer's ids does.
pub fn local_device_may_run_routine(config_dir: &Path, routine_name: &str) -> bool {
    let Some(meta) = routine_owner_meta(config_dir, routine_name) else {
        return true;
    };
    owns_here(config_dir, &meta)
}

pub fn local_device_may_run_automation(config_dir: &Path, automation_id: &str) -> bool {
    let owners: AutomationOwners = read_json(&config_dir.join(AUTOMATION_OWNERS_FILE));
    owners
        .owners
        .get(automation_id)
        .is_none_or(|meta| owns_here(config_dir, meta))
}

fn owns_here(config_dir: &Path, meta: &RoutineSyncMeta) -> bool {
    let owner = &meta.owner_device_id;
    if is_placeholder_device_id(owner) || is_local_device(config_dir, owner) {
        return true;
    }
    if meta.ownership_epoch > 1 {
        return false;
    }
    recover_lost_local_ids(config_dir);
    is_local_device(config_dir, owner)
}

/// Claim routine ownership. Unassigned routines (or re-claims by the current
/// owner) take effect immediately. Claims against another active owner are
/// queued as `pending_*` until that owner acknowledges — never a silent hijack.
///
/// `now_ms` stamps `pending_claimed_at_ms` so an offline owner past
/// [`ROUTINE_CLAIM_TIMEOUT_MS`] lets the claimant finish the handoff.
pub fn claim_routine_owner(
    config_dir: &Path,
    routine_name: &str,
    claimer: &str,
    now_ms: u64,
) -> Result<RoutineClaimOutcome, String> {
    if is_placeholder_device_id(claimer) {
        return Err("cannot claim a routine as device \"local\"".into());
    }
    let path = config_dir
        .join("routines")
        .join(routine_name)
        .join(ROUTINE_SYNC_SIDECAR);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut meta: RoutineSyncMeta = read_json(&path);
    let mine = local_device_ids(config_dir);
    let same = meta.owner_device_id == claimer
        || (mine.iter().any(|m| m == claimer) && mine.contains(&meta.owner_device_id));
    if meta.owner_device_id.trim().is_empty() || same {
        meta.owner_device_id = claimer.to_string();
        meta.ownership_epoch = meta.ownership_epoch.max(1);
        meta.pending_owner.clear();
        meta.pending_epoch = 0;
        meta.pending_claimed_at_ms = 0;
        write_json(&path, &meta)?;
        return Ok(RoutineClaimOutcome::Taken {
            epoch: meta.ownership_epoch,
        });
    }
    // Re-filing the same pending claim refreshes the timeout clock.
    meta.pending_owner = claimer.to_string();
    meta.pending_epoch = meta.ownership_epoch.saturating_add(1).max(1);
    meta.pending_claimed_at_ms = now_ms.max(1);
    write_json(&path, &meta)?;
    Ok(RoutineClaimOutcome::Pending {
        epoch: meta.pending_epoch,
    })
}

/// Current owner acknowledges a pending claim, transferring ownership.
pub fn acknowledge_routine_claim(
    config_dir: &Path,
    routine_name: &str,
    as_owner: &str,
) -> Result<u64, String> {
    let path = config_dir
        .join("routines")
        .join(routine_name)
        .join(ROUTINE_SYNC_SIDECAR);
    let mut meta: RoutineSyncMeta = read_json(&path);
    if meta.owner_device_id != as_owner {
        return Err("only the current owner can acknowledge a claim".into());
    }
    if meta.pending_owner.trim().is_empty() {
        return Err("no pending ownership claim".into());
    }
    if is_placeholder_device_id(&meta.pending_owner) {
        return Err("pending claim has an invalid device id".into());
    }
    meta.owner_device_id = meta.pending_owner.clone();
    meta.ownership_epoch = meta.pending_epoch.max(meta.ownership_epoch.saturating_add(1));
    meta.pending_owner.clear();
    meta.pending_epoch = 0;
    meta.pending_claimed_at_ms = 0;
    write_json(&path, &meta)?;
    Ok(meta.ownership_epoch)
}

/// Apply a pending claim when the owner is offline past the safe timeout, or
/// the routine is unassigned. Returns the new epoch when takeover succeeded.
pub fn finalize_routine_claim_if_due(
    config_dir: &Path,
    routine_name: &str,
    claimer: &str,
    now_ms: u64,
) -> Result<Option<u64>, String> {
    let path = config_dir
        .join("routines")
        .join(routine_name)
        .join(ROUTINE_SYNC_SIDECAR);
    let mut meta: RoutineSyncMeta = read_json(&path);
    if meta.pending_owner != claimer || is_placeholder_device_id(claimer) {
        return Ok(None);
    }
    let owner_gone = meta.owner_device_id.trim().is_empty()
        || is_placeholder_device_id(&meta.owner_device_id);
    let timed_out = meta.pending_claimed_at_ms > 0
        && now_ms.saturating_sub(meta.pending_claimed_at_ms) >= ROUTINE_CLAIM_TIMEOUT_MS;
    if !(owner_gone || timed_out) {
        return Ok(None);
    }
    meta.owner_device_id = claimer.to_string();
    meta.ownership_epoch = meta.pending_epoch.max(meta.ownership_epoch.saturating_add(1));
    meta.pending_owner.clear();
    meta.pending_epoch = 0;
    meta.pending_claimed_at_ms = 0;
    write_json(&path, &meta)?;
    Ok(Some(meta.ownership_epoch))
}

/// Explicit ownership handoff by the current owner (or bootstrap when unassigned).
/// Non-owners are routed through [`claim_routine_owner`] so they cannot hijack.
pub fn transfer_routine_owner(
    config_dir: &Path,
    routine_name: &str,
    new_owner: &str,
) -> Result<u64, String> {
    if is_placeholder_device_id(new_owner) {
        return Err("cannot assign routine ownership to device \"local\"".into());
    }
    let path = config_dir
        .join("routines")
        .join(routine_name)
        .join(ROUTINE_SYNC_SIDECAR);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut meta: RoutineSyncMeta = read_json(&path);
    let me = local_hub_device_id(config_dir);
    if !meta.owner_device_id.trim().is_empty() {
        match me.as_deref() {
            Some(_) if is_local_device(config_dir, &meta.owner_device_id) => {
                // Voluntary handoff by current owner.
            }
            Some(_) => {
                // Not the owner — queue a claim instead of hijacking.
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(1);
                return match claim_routine_owner(config_dir, routine_name, new_owner, now_ms)? {
                    RoutineClaimOutcome::Taken { epoch } => Ok(epoch),
                    RoutineClaimOutcome::Pending { epoch } => Ok(epoch),
                };
            }
            None => {
                return Err(
                    "Start share once so this computer has a device id before transferring a routine."
                        .into(),
                );
            }
        }
    }
    meta.owner_device_id = new_owner.to_string();
    meta.ownership_epoch = meta.ownership_epoch.saturating_add(1).max(1);
    if !is_local_device(config_dir, new_owner) {
        // Epoch 1 on a local job means this computer made it.
        meta.ownership_epoch = meta.ownership_epoch.max(2);
    }
    meta.pending_owner.clear();
    meta.pending_epoch = 0;
    meta.pending_claimed_at_ms = 0;
    write_json(&path, &meta)?;
    Ok(meta.ownership_epoch)
}

/// Record a print usage entry (unique id) for filament accounting tests/helpers.
pub fn record_print_usage(
    config_dir: &Path,
    printer_sync_id: &str,
    job_id: &str,
    spool_id: &str,
    grams_delta: f32,
    at_ms: u64,
) -> Result<String, String> {
    let entry_id = format!("{printer_sync_id}:{job_id}");
    let mut usage: UsageLedger = read_json(&config_dir.join(PRINT_USAGE_FILE));
    if usage.entries.contains_key(&entry_id) {
        return Ok(entry_id);
    }
    usage.entries.insert(
        entry_id.clone(),
        UsageEntry {
            printer_sync_id: printer_sync_id.to_string(),
            job_id: job_id.to_string(),
            spool_id: spool_id.to_string(),
            grams_delta,
            at_ms,
        },
    );
    write_json(&config_dir.join(PRINT_USAGE_FILE), &usage)?;
    Ok(entry_id)
}

pub fn set_chat_pin_explicit(
    config_dir: &Path,
    device_id: &str,
    session_id: &str,
    pinned: bool,
    now_ms: u64,
) -> Result<(), String> {
    if crate::chat_sync_policy::is_main_chat_id(session_id) {
        return Err("Main chat pin is device-local and never syncs".into());
    }
    let mut store: ChatStateStore = read_json(&config_dir.join(CHAT_STATE_FILE));
    let row = store.chats.entry(session_id.to_string()).or_default();
    row.pinned = pinned;
    row.pinned_hlc = hlc_now(device_id, now_ms, Some(&row.pinned_hlc));
    let mut pins = load_pins(config_dir);
    if pinned {
        pins.insert(session_id.to_string());
    } else {
        pins.remove(session_id);
    }
    save_pins(config_dir, &pins)?;
    write_json(&config_dir.join(CHAT_STATE_FILE), &store)
}
