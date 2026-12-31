//! Chat archive, trash, restore, and purge state for mesh sync.
//!
//! Main ids and per-chat `syncDisabled` stay on this device. Remote
//! `deleted_at` is preserved so trash retention is the original time.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::chat_sync_policy::{self, STORE_FILE};
use crate::hub_sync::{ChatStateRecord, SyncHlc};
use crate::sync_clock::{self, Hlc};

const META_FILE: &str = "sync-chatstate-meta.json";

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatStateMeta {
    #[serde(default)]
    keys: BTreeMap<String, ChatStateStamp>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatStateStamp {
    state: String,
    archived_at_ms: u64,
    deleted_at_ms: u64,
    hlc: Hlc,
}

fn store_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join(STORE_FILE)
}

fn meta_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join(META_FILE)
}

fn read_store(config_dir: &Path) -> Map<String, Value> {
    fs::read_to_string(store_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_store(config_dir: &Path, map: &Map<String, Value>) -> Result<(), String> {
    let text =
        serde_json::to_string_pretty(&Value::Object(map.clone())).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&store_path(config_dir), text.as_bytes())
}

fn read_meta(config_dir: &Path) -> ChatStateMeta {
    fs::read_to_string(meta_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_meta(config_dir: &Path, meta: &ChatStateMeta) -> Result<(), String> {
    let text = serde_json::to_string_pretty(meta).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&meta_path(config_dir), text.as_bytes())
}

fn local_state(tab: &Value) -> (String, u64, u64) {
    let deleted = tab.get("deletedAt").and_then(Value::as_u64).unwrap_or(0);
    let archived = tab.get("archivedAt").and_then(Value::as_u64).unwrap_or(0);
    if deleted > 0 {
        ("trashed".into(), archived, deleted)
    } else if archived > 0 {
        ("archived".into(), archived, 0)
    } else {
        ("active".into(), 0, 0)
    }
}

/// Stamp HLC when local archive/trash/restore changes a chat.
pub fn stamp_local(config_dir: &Path, id: &str, now_ms: u64, node_id: &str) -> Result<(), String> {
    if chat_sync_policy::is_main_chat_id(id) {
        return Ok(());
    }
    let store = read_store(config_dir);
    let tabs = store.get("tabs").and_then(Value::as_object);
    let tab = tabs.and_then(|t| t.get(id)).cloned().unwrap_or(json!({}));
    let (state, archived, deleted) = local_state(&tab);
    let mut meta = read_meta(config_dir);
    let prev = meta.keys.get(id);
    if prev.is_some_and(|p| {
        p.state == state && p.archived_at_ms == archived && p.deleted_at_ms == deleted
    }) {
        return Ok(());
    }
    let hlc = sync_clock::tick_now(config_dir, node_id, now_ms)?;
    meta.keys.insert(
        id.to_string(),
        ChatStateStamp {
            state,
            archived_at_ms: archived,
            deleted_at_ms: deleted,
            hlc,
        },
    );
    write_meta(config_dir, &meta)
}

/// Export chat states for sessions that may sync. Main and opted-out stay local.
pub fn export_chat_states(config_dir: &Path, now_ms: u64, node_id: &str) -> Vec<ChatStateRecord> {
    let policy = chat_sync_policy::load_policy(config_dir);
    if policy.chats_paused() {
        return Vec::new();
    }
    let store = read_store(config_dir);
    let Some(tabs) = store.get("tabs").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut meta = read_meta(config_dir);
    let mut dirty = false;
    let mut out = Vec::new();
    for (id, tab) in tabs {
        if !chat_sync_policy::chat_sync_allowed(&policy, id) {
            continue;
        }
        let (state, archived, deleted) = local_state(tab);
        let stamp = match meta.keys.get(id) {
            Some(prev)
                if prev.state == state
                    && prev.archived_at_ms == archived
                    && prev.deleted_at_ms == deleted =>
            {
                prev.hlc.clone()
            }
            _ => {
                let hlc = sync_clock::tick_now(config_dir, node_id, now_ms)
                    .unwrap_or_else(|_| Hlc::from_ms(now_ms, node_id));
                meta.keys.insert(
                    id.clone(),
                    ChatStateStamp {
                        state: state.clone(),
                        archived_at_ms: archived,
                        deleted_at_ms: deleted,
                        hlc: hlc.clone(),
                    },
                );
                dirty = true;
                hlc
            }
        };
        out.push(ChatStateRecord {
            id: id.clone(),
            state,
            archived_at_ms: archived,
            deleted_at_ms: deleted,
            hlc: Some((&stamp).into()),
        });
    }
    if dirty {
        let _ = write_meta(config_dir, &meta);
    }
    out
}

fn hlc_of(rec: &ChatStateRecord) -> Hlc {
    rec.hlc
        .as_ref()
        .map(Hlc::from)
        .unwrap_or_else(|| Hlc::from_ms(rec.deleted_at_ms.max(rec.archived_at_ms), ""))
}

/// Apply remote chat state. Never writes Main or `syncDisabled`.
pub fn apply_chat_states(
    config_dir: &Path,
    incoming: &[ChatStateRecord],
    now_ms: u64,
    node_id: &str,
) -> Result<usize, String> {
    if incoming.is_empty() {
        return Ok(0);
    }
    let policy = chat_sync_policy::load_policy(config_dir);
    let mut store = read_store(config_dir);
    let mut meta = read_meta(config_dir);
    let mut applied = 0usize;
    {
        let tabs = store
            .entry("tabs")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| "tabs is not an object".to_string())?;
        for rec in incoming {
            if rec.id.trim().is_empty() || !chat_sync_policy::chat_sync_allowed(&policy, &rec.id) {
                continue;
            }
            let remote = hlc_of(rec);
            let _ = sync_clock::observe_remote(config_dir, node_id, &remote, now_ms);
            if let Some(local) = meta.keys.get(&rec.id)
                && local.hlc.cmp_total(&remote) != std::cmp::Ordering::Less
            {
                continue;
            }
            let tab = tabs.entry(rec.id.clone()).or_insert_with(|| json!({}));
            let obj = tab
                .as_object_mut()
                .ok_or_else(|| "tab is not an object".to_string())?;
            match rec.state.as_str() {
                "trashed" => {
                    obj.remove("archivedAt");
                    obj.insert("deletedAt".into(), json!(rec.deleted_at_ms));
                }
                "archived" => {
                    obj.remove("deletedAt");
                    obj.insert("archivedAt".into(), json!(rec.archived_at_ms));
                }
                "active" => {
                    obj.remove("archivedAt");
                    obj.remove("deletedAt");
                }
                _ => continue,
            }
            meta.keys.insert(
                rec.id.clone(),
                ChatStateStamp {
                    state: rec.state.clone(),
                    archived_at_ms: rec.archived_at_ms,
                    deleted_at_ms: rec.deleted_at_ms,
                    hlc: remote,
                },
            );
            applied += 1;
        }
    }
    if applied > 0 {
        write_store(config_dir, &store)?;
        write_meta(config_dir, &meta)?;
    }
    Ok(applied)
}

/// Wire conversion used by tests.
pub fn hlc_wire(h: &Hlc) -> SyncHlc {
    h.into()
}
