//! Chat tab strip + Hangout TALK/TYPE for the Tauri shell (parity card 732).
//!
//! Soft archive / soft-delete live in `{config}/shell-chat-tabs.json` so the
//! session files stay on disk until trash is purged (30 days, cabin window).
//! Pin and rename reuse `history` / `shell-pins.json`.
//!
//! One chat is **Main**: always there, first in the strip, opened at launch.
//! The store names it (`mainId`); it can't be archived, deleted, renamed or
//! unpinned. Clear swaps in a fresh empty Main, because a deleted session id
//! is never written again in this run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::history;

/// Soft-deleted chats stay on disk this long before permanent purge (cabin).
pub const TRASH_RETAIN_MS: u64 = 30 * 24 * 60 * 60 * 1000;

const STORE_FILE: &str = "shell-chat-tabs.json";

pub const NOT_ARCHIVED: &str = "That chat is not archived.";
pub const NOT_DELETED: &str = "That chat is not in Recently deleted.";
pub const ALREADY_ARCHIVED: &str = "That chat is already archived.";
pub const ALREADY_DELETED: &str = "That chat is already deleted.";
pub const NO_CHAT: &str = "That chat isn't one of this app's chats.";
pub const MAIN_TITLE: &str = "Main";
pub const MAIN_FIXED: &str =
    "Main always stays: it can't be archived, deleted, renamed or unpinned. Clear empties it.";

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TabMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archived_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_at: Option<u64>,
    /// Local, device-specific: this chat does not leave or enter the mesh.
    #[serde(default, skip_serializing_if = "is_false")]
    sync_disabled: bool,
    /// Resume generation stamped when sync was last re-enabled on this tab.
    #[serde(default, skip_serializing_if = "is_zero")]
    sync_resume_generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Store {
    #[serde(default)]
    tabs: HashMap<String, TabMeta>,
    /// The Main chat's session id; none until the first launch makes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    main_id: Option<String>,
    /// Bumped once whenever any chat is re-enabled for sync.
    #[serde(default, skip_serializing_if = "is_zero")]
    sync_resume_generation: u64,
}

/// One row on the tab strip or a restore menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTab {
    pub id: String,
    pub title: String,
    pub pinned: bool,
    pub updated: u64,
    /// The permanent Main chat.
    pub main: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// True when this chat does not sync (Main always; regular chats when opted out).
    #[serde(default, skip_serializing_if = "is_false")]
    pub sync_disabled: bool,
    /// True when sync cannot be enabled (Main and previously received Main copies).
    #[serde(default, skip_serializing_if = "is_false")]
    pub sync_locked: bool,
}

fn store_path(config_dir: &Path) -> PathBuf {
    config_dir.join(STORE_FILE)
}

/// Every load-change-save of the store runs under this lock. Tab commands run
/// side by side on the blocking pool, and a writer saving a stale copy would
/// drop another's change, `mainId` included.
static STORE_LOCK: Mutex<()> = Mutex::new(());

fn store_lock() -> MutexGuard<'static, ()> {
    STORE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn load_store(config_dir: &Path) -> Store {
    std::fs::read_to_string(store_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Load the store or return an error when the file exists but is unreadable.
fn load_store_checked(config_dir: &Path) -> Result<Store, String> {
    match std::fs::read_to_string(store_path(config_dir)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Store::default()),
        Err(e) => Err(format!("{STORE_FILE}: {e}")),
        Ok(raw) if raw.trim().is_empty() => Ok(Store::default()),
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("{STORE_FILE}: {e}")),
    }
}

fn save_store(config_dir: &Path, store: &Store) -> Result<(), String> {
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let raw = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{STORE_FILE}.tmp"));
    std::fs::write(&tmp, raw).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, store_path(config_dir)).map_err(|e| e.to_string())
}

fn shell_id(id: &str) -> Result<&str, String> {
    let id = id.trim();
    if id.starts_with(history::PREFIX) {
        Ok(id)
    } else {
        Err(NO_CHAT.into())
    }
}

fn meta_of<'a>(store: &'a Store, id: &str) -> Option<&'a TabMeta> {
    store.tabs.get(id)
}

fn is_archived(store: &Store, id: &str) -> bool {
    meta_of(store, id).and_then(|m| m.archived_at).is_some()
}

fn is_deleted(store: &Store, id: &str) -> bool {
    meta_of(store, id).and_then(|m| m.deleted_at).is_some()
}

fn is_main(store: &Store, id: &str) -> bool {
    store.main_id.as_deref() == Some(id)
}

/// The Main chat's id, when there is one. Read-only: [`ensure_main`] makes it.
pub fn main_id(config_dir: &Path) -> Option<String> {
    load_store(config_dir).main_id
}

/// Refuses an id that is Main: the guard for archive, delete, rename and pin.
pub fn refuse_main(config_dir: &Path, id: &str) -> Result<(), String> {
    if is_main(&load_store(config_dir), id.trim()) {
        Err(MAIN_FIXED.into())
    } else {
        Ok(())
    }
}

/// Main's id, making Main when the store names none or its file is gone (an
/// old install, or a file removed by hand). A Main that is somehow archived
/// or in the trash comes back live.
pub fn ensure_main(config_dir: &Path, now_ms: u64) -> Result<String, String> {
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    if let Some(id) = store.main_id.clone() {
        if history::saved(config_dir, &id).is_ok() {
            if store.tabs.remove(&id).is_some() {
                save_store(config_dir, &store)?;
            }
            return Ok(id);
        }
    }
    make_main(config_dir, &mut store, now_ms)
}

/// Clear on Main: a fresh, empty Main takes over first, then the old Main's
/// file goes. In that order a crash or a failed delete never leaves the store
/// naming a Main that can't be written. A delete that fails (a file held open
/// elsewhere) leaves the old Main behind as an ordinary chat the user can
/// delete; the empty Main still opens. Returns the new Main's id.
pub fn clear_main(config_dir: &Path, now_ms: u64) -> Result<String, String> {
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    let old = store.main_id.clone();
    let id = make_main(config_dir, &mut store, now_ms)?;
    if let Some(old) = old.filter(|old| *old != id) {
        let _ = history::delete(config_dir, &old);
    }
    Ok(id)
}

/// Writes an empty session titled Main under a new id and names it in the
/// store. Call under [`store_lock`].
fn make_main(config_dir: &Path, store: &mut Store, now_ms: u64) -> Result<String, String> {
    let mut stamp = now_ms;
    let id = loop {
        let id = format!("{}main-{stamp:x}", history::PREFIX);
        if store.main_id.as_deref() != Some(id.as_str()) && history::saved(config_dir, &id).is_err()
        {
            break id;
        }
        stamp += 1;
    };
    {
        let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
        nyx_agent::rename_session(&id, MAIN_TITLE)?;
    }
    // A deleted id is never written again in this run, so prove the file is there.
    history::saved(config_dir, &id)?;
    store.tabs.remove(&id);
    store.main_id = Some(id.clone());
    save_store(config_dir, store)?;
    Ok(id)
}

fn sync_locked_for(id: &str, store: &Store) -> bool {
    is_main(store, id) || nyx_core::chat_sync_policy::is_main_chat_id(id)
}

fn row_from(history: &history::ChatRow, store: &Store) -> ChatTab {
    let meta = meta_of(store, &history.id);
    let main = is_main(store, &history.id);
    let sync_locked = sync_locked_for(&history.id, store);
    let sync_disabled = sync_locked || meta.is_some_and(|m| m.sync_disabled);
    ChatTab {
        id: history.id.clone(),
        title: history.title.clone(),
        pinned: history.pinned || main,
        updated: history.updated,
        main,
        archived_at: meta.and_then(|m| m.archived_at),
        deleted_at: meta.and_then(|m| m.deleted_at),
        project: if main { None } else { history.project.clone() },
        sync_disabled,
        sync_locked,
    }
}

fn ensure_known(config_dir: &Path, id: &str) -> Result<(), String> {
    let id = shell_id(id)?;
    history::saved(config_dir, id).map(|_| ())
}

/// Live tabs: not archived, not soft-deleted. Main first, then pinned, then
/// newest.
pub fn list_tabs(config_dir: &Path) -> Vec<ChatTab> {
    let store = purged_store(config_dir);
    let mut tabs: Vec<ChatTab> = history::list(config_dir)
        .into_iter()
        .filter(|row| !is_archived(&store, &row.id) && !is_deleted(&store, &row.id))
        .map(|row| row_from(&row, &store))
        .collect();
    // Stable: the rest keep history's order.
    tabs.sort_by_key(|tab| !tab.main);
    tabs
}

pub fn list_archived(config_dir: &Path) -> Vec<ChatTab> {
    let store = load_store(config_dir);
    history::list(config_dir)
        .into_iter()
        .filter(|row| is_archived(&store, &row.id) && !is_deleted(&store, &row.id))
        .map(|row| row_from(&row, &store))
        .collect()
}

pub fn list_deleted(config_dir: &Path) -> Vec<ChatTab> {
    let store = purged_store(config_dir);
    history::list(config_dir)
        .into_iter()
        .filter(|row| is_deleted(&store, &row.id))
        .map(|row| row_from(&row, &store))
        .collect()
}

/// Switch focus: proves the chat exists and is live (not trash). UI loads it.
pub fn switch_tab(config_dir: &Path, id: &str) -> Result<ChatTab, String> {
    let id = shell_id(id)?;
    let store = load_store(config_dir);
    if is_deleted(&store, id) {
        return Err(ALREADY_DELETED.into());
    }
    if is_archived(&store, id) {
        return Err(ALREADY_ARCHIVED.into());
    }
    let row = history::list(config_dir)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| NO_CHAT.to_string())?;
    Ok(row_from(&row, &store))
}

pub fn pin_tab(config_dir: &Path, id: &str) -> Result<bool, String> {
    ensure_known(config_dir, id)?;
    history::toggle_pin(config_dir, id)
}

pub fn rename_tab(config_dir: &Path, id: &str, title: &str) -> Result<(), String> {
    ensure_known(config_dir, id)?;
    history::rename(config_dir, id, title)
}

pub fn archive_tab(config_dir: &Path, id: &str, now_ms: u64) -> Result<ChatTab, String> {
    let id = shell_id(id)?;
    ensure_known(config_dir, id)?;
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    if is_main(&store, id) {
        return Err(MAIN_FIXED.into());
    }
    if is_deleted(&store, id) {
        return Err(ALREADY_DELETED.into());
    }
    if is_archived(&store, id) {
        return Err(ALREADY_ARCHIVED.into());
    }
    store.tabs.entry(id.to_string()).or_default().archived_at = Some(now_ms);
    save_store(config_dir, &store)?;
    let _ = nyx_core::chat_state::stamp_local(config_dir, id, now_ms, "local");
    let row = history::list(config_dir)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| NO_CHAT.to_string())?;
    Ok(row_from(&row, &store))
}

pub fn unarchive_tab(config_dir: &Path, id: &str) -> Result<ChatTab, String> {
    let id = shell_id(id)?;
    ensure_known(config_dir, id)?;
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    {
        let meta = store.tabs.entry(id.to_string()).or_default();
        if meta.archived_at.take().is_none() {
            return Err(NOT_ARCHIVED.into());
        }
    }
    tidy_meta(&mut store, id);
    save_store(config_dir, &store)?;
    let _ = nyx_core::chat_state::stamp_local(config_dir, id, now_ms(), "local");
    let row = history::list(config_dir)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| NO_CHAT.to_string())?;
    Ok(row_from(&row, &load_store(config_dir)))
}

pub fn soft_delete_tab(config_dir: &Path, id: &str, now_ms: u64) -> Result<ChatTab, String> {
    let id = shell_id(id)?;
    ensure_known(config_dir, id)?;
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    if is_main(&store, id) {
        return Err(MAIN_FIXED.into());
    }
    if is_deleted(&store, id) {
        return Err(ALREADY_DELETED.into());
    }
    let meta = store.tabs.entry(id.to_string()).or_default();
    meta.archived_at = None;
    meta.deleted_at = Some(now_ms);
    save_store(config_dir, &store)?;
    let _ = nyx_core::chat_state::stamp_local(config_dir, id, now_ms, "local");
    drop(_lock);
    #[cfg(desktop)]
    crate::proactive::conversations::chats_deleted(config_dir, &[id.to_string()]);
    #[cfg(desktop)]
    crate::creative_moments::chats_deleted(config_dir, &[id.to_string()]);
    let row = history::list(config_dir)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| NO_CHAT.to_string())?;
    Ok(row_from(&row, &store))
}

pub fn restore_deleted_tab(config_dir: &Path, id: &str) -> Result<ChatTab, String> {
    let id = shell_id(id)?;
    ensure_known(config_dir, id)?;
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    {
        let meta = store.tabs.entry(id.to_string()).or_default();
        if meta.deleted_at.take().is_none() {
            return Err(NOT_DELETED.into());
        }
    }
    tidy_meta(&mut store, id);
    save_store(config_dir, &store)?;
    let _ = nyx_core::chat_state::stamp_local(config_dir, id, now_ms(), "local");
    let row = history::list(config_dir)
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| NO_CHAT.to_string())?;
    Ok(row_from(&row, &load_store(config_dir)))
}

/// The store after expired trash is purged.
fn purged_store(config_dir: &Path) -> Store {
    let _lock = store_lock();
    let mut store = load_store(config_dir);
    let _ = purge_expired(config_dir, &mut store, now_ms());
    store
}

/// Drop soft-deleted rows older than the retain window and hard-delete their
/// session files. Returns the purged ids.
fn purge_expired(config_dir: &Path, store: &mut Store, now_ms: u64) -> Result<Vec<String>, String> {
    let mut purged = Vec::new();
    let mut cleared_main = false;
    let stale: Vec<String> = store
        .tabs
        .iter()
        .filter_map(|(id, meta)| {
            meta.deleted_at.and_then(|at| {
                if now_ms.saturating_sub(at) >= TRASH_RETAIN_MS {
                    Some(id.clone())
                } else {
                    None
                }
            })
        })
        .collect();
    for id in stale {
        if store.main_id.as_deref() == Some(id.as_str()) {
            store.tabs.remove(&id);
            cleared_main = true;
            continue;
        }
        let keep_exclusion = store.tabs.get(&id).is_some_and(|m| m.sync_disabled)
            || nyx_core::chat_sync_policy::is_main_chat_id(&id);
        if history::delete(config_dir, &id).is_err() {
            continue;
        }
        crate::code_sessions::remove_session_dir(config_dir, &id);
        if keep_exclusion {
            // Retain the exclusion marker so late incoming pages cannot recreate
            // an opted-out chat, and never emit a mesh deletion tombstone.
            if let Some(meta) = store.tabs.get_mut(&id) {
                meta.archived_at = None;
                meta.deleted_at = None;
                meta.sync_disabled = true;
            }
        } else {
            store.tabs.remove(&id);
        }
        purged.push(id);
    }
    if !purged.is_empty() || cleared_main {
        save_store(config_dir, store)?;
    }
    Ok(purged)
}

fn tidy_meta(store: &mut Store, id: &str) {
    let empty = store.tabs.get(id).is_some_and(|m| {
        m.archived_at.is_none()
            && m.deleted_at.is_none()
            && !m.sync_disabled
            && m.sync_resume_generation == 0
    });
    if empty {
        store.tabs.remove(id);
    }
}

pub const MAIN_SYNC_FIXED: &str = "Main chat doesn't sync.";
pub const STORE_UNREADABLE: &str =
    "Chat tab preferences could not be read. Sync was left unchanged.";

/// Set whether a regular chat syncs. Main can never be enabled. Repeating the
/// same value is success. Unknown ids and a corrupt store return an error.
pub fn set_tab_sync(config_dir: &Path, id: &str, sync_disabled: bool) -> Result<ChatTab, String> {
    let id = shell_id(id)?;
    ensure_known(config_dir, id)?;
    nyx_core::chat_sync_policy::with_policy_gate(|| {
        let _lock = store_lock();
        let mut store = load_store_checked(config_dir).map_err(|_| STORE_UNREADABLE.to_string())?;
        if sync_locked_for(id, &store) {
            if sync_disabled {
                // Informational: Main is already not syncing.
                let row = history::list(config_dir)
                    .into_iter()
                    .find(|r| r.id == id)
                    .ok_or_else(|| NO_CHAT.to_string())?;
                return Ok(row_from(&row, &store));
            }
            return Err(MAIN_SYNC_FIXED.into());
        }
        let current = store.tabs.get(id).is_some_and(|m| m.sync_disabled);
        if current == sync_disabled {
            let row = history::list(config_dir)
                .into_iter()
                .find(|r| r.id == id)
                .ok_or_else(|| NO_CHAT.to_string())?;
            return Ok(row_from(&row, &store));
        }
        let meta = store.tabs.entry(id.to_string()).or_default();
        meta.sync_disabled = sync_disabled;
        if !sync_disabled {
            store.sync_resume_generation = store.sync_resume_generation.saturating_add(1);
            meta.sync_resume_generation = store.sync_resume_generation;
        }
        tidy_meta(&mut store, id);
        // Keep an exclusion marker entry when disabled even with no archive/delete.
        if sync_disabled {
            store.tabs.entry(id.to_string()).or_default().sync_disabled = true;
        }
        save_store(config_dir, &store)?;
        let _ = nyx_core::mesh_chat::remove_pending_for_session(config_dir, id);
        let row = history::list(config_dir)
            .into_iter()
            .find(|r| r.id == id)
            .ok_or_else(|| NO_CHAT.to_string())?;
        Ok(row_from(&row, &store))
    })
}

fn now_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_agent::perm::ConfigGuard;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-chat-tabs-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_session(config: &Path, id: &str, title: &str, created: u64) {
        let _guard = ConfigGuard::set(config);
        let sessions = config.join("sessions");
        std::fs::create_dir_all(&sessions).expect("sessions");
        let line = serde_json::json!({
            "id": id,
            "title": title,
            "created": created,
            "cwd": "/home/user",
            "model": "test",
            "engine": "native",
            "renamed": true,
        });
        std::fs::write(sessions.join(format!("{id}.jsonl")), format!("{line}\n")).expect("session");
    }

    #[test]
    fn archive_then_restore_brings_a_tab_back() {
        let config = temp_dir("archive");
        write_session(&config, "shell-archive-a", "Alpha chat", 1_000);
        write_session(&config, "shell-archive-b", "Beta chat", 2_000);

        let live = list_tabs(&config);
        assert_eq!(live.len(), 2, "{live:?}");

        let archived = archive_tab(&config, "shell-archive-a", 9_000).expect("archive");
        assert_eq!(archived.archived_at, Some(9_000));
        assert_eq!(list_tabs(&config).len(), 1);
        assert_eq!(list_archived(&config).len(), 1);

        let restored = unarchive_tab(&config, "shell-archive-a").expect("restore");
        assert!(restored.archived_at.is_none());
        let live = list_tabs(&config);
        assert_eq!(live.len(), 2, "{live:?}");
        assert!(live.iter().any(|t| t.id == "shell-archive-a"));
    }

    #[test]
    fn soft_delete_then_restore_within_window() {
        let config = temp_dir("trash");
        write_session(&config, "shell-trash-a", "Gone soon", 1_000);
        let now = nyx_core::now_ms();

        let gone = soft_delete_tab(&config, "shell-trash-a", now).expect("soft delete");
        assert_eq!(gone.deleted_at, Some(now));
        assert!(list_tabs(&config).is_empty());
        assert_eq!(list_deleted(&config).len(), 1);

        let back = restore_deleted_tab(&config, "shell-trash-a").expect("restore");
        assert!(back.deleted_at.is_none());
        assert_eq!(list_tabs(&config).len(), 1);
        assert!(list_deleted(&config).is_empty());
    }

    #[test]
    fn expired_trash_is_purged() {
        let config = temp_dir("purge");
        write_session(&config, "shell-purge-a", "Old trash", 1_000);
        let deleted_at = 1_000u64;
        soft_delete_tab(&config, "shell-purge-a", deleted_at).expect("soft delete");

        // Drive purge with an explicit clock so list_deleted's real-now sweep
        // is not required: call purge_expired through list_deleted by aging
        // the flag past the retain window via a direct store rewrite.
        let mut store = load_store(&config);
        store
            .tabs
            .get_mut("shell-purge-a")
            .expect("meta")
            .deleted_at = Some(deleted_at);
        let purged =
            purge_expired(&config, &mut store, deleted_at + TRASH_RETAIN_MS).expect("purge");
        assert_eq!(purged, vec!["shell-purge-a".to_string()]);
        assert!(list_tabs(&config).is_empty());
        assert!(
            !config
                .join("sessions")
                .join("shell-purge-a.jsonl")
                .is_file(),
            "session file should be gone"
        );
    }

    #[test]
    fn pins_persist_across_list() {
        let config = temp_dir("pins");
        write_session(&config, "shell-pin-a", "Pinned", 1_000);
        write_session(&config, "shell-pin-b", "Loose", 2_000);

        assert!(pin_tab(&config, "shell-pin-a").expect("pin"));
        let tabs = list_tabs(&config);
        assert_eq!(tabs[0].id, "shell-pin-a");
        assert!(tabs[0].pinned);
        assert!(!tabs[1].pinned);

        // Sidecar reload still sees the pin file.
        let again = list_tabs(&config);
        assert!(again.iter().find(|t| t.id == "shell-pin-a").unwrap().pinned);
    }

    #[test]
    fn main_is_made_once_and_listed_first_and_pinned() {
        let config = temp_dir("main-first");
        // An old install: chats from before Main stay as they are.
        write_session(&config, "shell-old-a", "Old one", 1_000);
        write_session(&config, "shell-old-b", "Old two", 2_000);
        assert_eq!(main_id(&config), None);

        let main = ensure_main(&config, 0xabc).expect("main");
        assert_eq!(main, "shell-main-abc");
        assert_eq!(
            ensure_main(&config, 0xdef).expect("again"),
            "shell-main-abc"
        );

        let tabs = list_tabs(&config);
        let shape: Vec<(&str, &str, bool, bool)> = tabs
            .iter()
            .map(|t| (t.id.as_str(), t.title.as_str(), t.main, t.pinned))
            .collect();
        assert_eq!(shape[0], ("shell-main-abc", "Main", true, true));
        assert_eq!(shape.len(), 3, "{shape:?}");
        assert!(shape[1..]
            .iter()
            .all(|(_, _, main, pinned)| !main && !pinned));
    }

    #[test]
    fn main_refuses_archive_delete_rename_and_unpin_everywhere() {
        let config = temp_dir("main-fixed");
        let main = ensure_main(&config, 0x10).expect("main");
        let now = 5_000;

        assert_eq!(
            archive_tab(&config, &main, now),
            Err(MAIN_FIXED.to_string())
        );
        assert_eq!(
            soft_delete_tab(&config, &main, now),
            Err(MAIN_FIXED.to_string())
        );
        assert_eq!(
            rename_tab(&config, &main, "Other"),
            Err(MAIN_FIXED.to_string())
        );
        assert_eq!(pin_tab(&config, &main), Err(MAIN_FIXED.to_string()));
        // The History page's own paths refuse too.
        assert_eq!(history::delete(&config, &main), Err(MAIN_FIXED.to_string()));
        assert_eq!(
            history::rename(&config, &main, "Other"),
            Err(MAIN_FIXED.to_string())
        );
        assert_eq!(
            history::toggle_pin(&config, &main),
            Err(MAIN_FIXED.to_string())
        );

        let tabs = list_tabs(&config);
        assert_eq!(tabs.len(), 1);
        assert_eq!(
            (tabs[0].id.as_str(), tabs[0].title.as_str()),
            (main.as_str(), "Main")
        );
        assert!(list_archived(&config).is_empty());
        assert!(list_deleted(&config).is_empty());
    }

    #[test]
    fn delete_all_leaves_main() {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        let config = temp_dir("main-delete-all");
        write_session(&config, "shell-loose-a", "Loose", 1_000);
        let main = ensure_main(&config, 0x20).expect("main");
        let arm = Mutex::new(history::DeleteArm::default());
        let t0 = Instant::now();
        let asked = history::delete_all(&config, &arm, t0).expect("arms");
        assert_eq!(asked.count, 1, "only the loose chat is named");
        let done =
            history::delete_all(&config, &arm, t0 + Duration::from_secs(1)).expect("deletes");
        assert_eq!(done.ids, ["shell-loose-a"]);
        let left: Vec<String> = list_tabs(&config).into_iter().map(|t| t.id).collect();
        assert_eq!(left, [main]);
    }

    #[test]
    fn main_is_remade_when_its_file_is_gone_or_it_was_put_away() {
        let config = temp_dir("main-remade");
        let first = ensure_main(&config, 0x30).expect("main");
        std::fs::remove_file(config.join("sessions").join(format!("{first}.jsonl"))).expect("rm");
        let second = ensure_main(&config, 0x31).expect("remade");
        assert_eq!(second, "shell-main-31");
        assert_eq!(main_id(&config).as_deref(), Some("shell-main-31"));
        assert_eq!(list_tabs(&config)[0].title, "Main");

        // A store from before the guards that has Main archived: it comes back live.
        let mut store = load_store(&config);
        store.tabs.entry(second.clone()).or_default().archived_at = Some(1);
        save_store(&config, &store).expect("save");
        assert!(list_tabs(&config).is_empty());
        assert_eq!(ensure_main(&config, 0x32).expect("back"), second);
        assert_eq!(list_tabs(&config)[0].id, second);

        // Even long-expired trash never takes Main's file.
        let mut store = load_store(&config);
        store.tabs.entry(second.clone()).or_default().deleted_at = Some(1);
        save_store(&config, &store).expect("save");
        assert_eq!(list_tabs(&config)[0].id, second);
        assert!(config
            .join("sessions")
            .join(format!("{second}.jsonl"))
            .is_file());
    }

    #[test]
    fn clear_on_main_swaps_in_an_empty_main() {
        let config = temp_dir("main-clear");
        write_session(&config, "shell-other", "Other", 1_000);
        let old = ensure_main(&config, 0x40).expect("main");
        let old_file = config.join("sessions").join(format!("{old}.jsonl"));
        // A turn on Main, as a send writes it.
        {
            let _guard = ConfigGuard::set(&config);
            nyx_agent::record_turn(
                &old,
                "/home/user",
                "test",
                &[],
                &Default::default(),
                "",
                "hi",
            )
            .expect("turn");
        }
        assert!(old_file.is_file());

        let fresh = clear_main(&config, 0x41).expect("clear");
        assert_eq!(fresh, "shell-main-41");
        assert!(!old_file.is_file(), "the old Main's file goes");
        let tabs = list_tabs(&config);
        let ids: Vec<(&str, bool)> = tabs.iter().map(|t| (t.id.as_str(), t.main)).collect();
        assert_eq!(ids, [("shell-main-41", true), ("shell-other", false)]);
        assert!(history::load(&config, &fresh, 10)
            .expect("load")
            .lines
            .is_empty());
    }

    #[test]
    fn main_lists_ahead_of_pinned_and_newer_chats() {
        let config = temp_dir("main-order");
        let main = ensure_main(&config, 0x60).expect("main");
        // Both outrank Main in history's own order: one pinned, one newer.
        // History orders pinned chats by last change, and Main is pinned, so
        // the pinned chat's time is set past Main's: file times written in
        // the same clock tick tie, and the tie would put Main first.
        write_session(&config, "shell-pinned", "Pinned", u64::MAX / 8);
        history::toggle_pin(&config, "shell-pinned").expect("pin");
        write_session(&config, "shell-newer", "Newer", u64::MAX / 4);
        let history_order: Vec<String> = history::list(&config).into_iter().map(|r| r.id).collect();
        assert_ne!(history_order[0], main, "{history_order:?}");

        let ids: Vec<String> = list_tabs(&config).into_iter().map(|t| t.id).collect();
        assert_eq!(ids[0], main, "{ids:?}");
        assert_eq!(ids.len(), 3, "{ids:?}");
        // History marks Main, so its page offers no pin, rename or delete.
        let flags: Vec<(String, bool, bool)> = history::list(&config)
            .into_iter()
            .map(|r| (r.id, r.main, r.pinned))
            .filter(|(_, main, _)| *main)
            .collect();
        assert_eq!(flags, [(main.clone(), true, true)]);
    }

    #[test]
    fn clear_in_the_same_millisecond_still_gets_a_new_main() {
        let config = temp_dir("main-same-ms");
        let old = ensure_main(&config, 0x70).expect("main");
        let fresh = clear_main(&config, 0x70).expect("clear");
        assert_eq!(
            (old.as_str(), fresh.as_str()),
            ("shell-main-70", "shell-main-71")
        );
        assert!(!config
            .join("sessions")
            .join(format!("{old}.jsonl"))
            .is_file());
        assert!(config
            .join("sessions")
            .join(format!("{fresh}.jsonl"))
            .is_file());
        assert_eq!(main_id(&config).as_deref(), Some("shell-main-71"));
    }

    #[test]
    fn a_chat_with_a_project_shows_on_the_strip_with_its_project() {
        let config = temp_dir("tabs-bound");
        let main = ensure_main(&config, 0x80).expect("main");
        let pier = temp_dir("tabs-pier");
        write_session(&config, "shell-plain", "Plain chat", 0x81);
        write_session(&config, "shell-bound", "Bound chat", 0x82);
        crate::projects::chat::attach(&config, "shell-bound", &pier).expect("attach");
        let tabs = list_tabs(&config);
        let ids: Vec<&str> = tabs.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&main.as_str()), "{ids:?}");
        assert!(ids.contains(&"shell-plain"), "{ids:?}");
        let bound = tabs.iter().find(|t| t.id == "shell-bound").expect("bound");
        let name = pier.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(bound.project, Some(name));
        let plain = tabs.iter().find(|t| t.id == "shell-plain").expect("plain");
        assert_eq!(plain.project, None);
    }

    #[test]
    fn a_purged_chat_takes_its_old_session_folder_with_it() {
        let config = temp_dir("purge-dir");
        let pier = temp_dir("purge-dir-pier");
        write_session(&config, "shell-code", "Old session", 1_000);
        let dir = config.join("sessions").join("shell-code");
        std::fs::create_dir_all(&dir).expect("session dir");
        std::fs::write(dir.join("workspace"), pier.to_string_lossy().as_bytes())
            .expect("workspace");
        std::fs::write(dir.join("plan.md"), "keep this").expect("plan");

        soft_delete_tab(&config, "shell-code", 1_500).expect("soft delete");
        assert!(config.join("sessions").join("shell-code.jsonl").is_file());
        assert!(dir.join("plan.md").exists());

        let mut store = load_store(&config);
        let deleted_at = 2_000u64;
        store.tabs.get_mut("shell-code").expect("meta").deleted_at = Some(deleted_at);
        let purged =
            purge_expired(&config, &mut store, deleted_at + TRASH_RETAIN_MS).expect("purge");
        assert_eq!(purged, vec!["shell-code".to_string()]);
        assert!(!config.join("sessions").join("shell-code.jsonl").is_file());
        assert!(!dir.exists());
    }

    #[test]
    fn purge_expired_never_drops_main() {
        let config = temp_dir("purge-main");
        write_session(&config, "shell-main", "Main", 1_000);
        let mut store = Store {
            main_id: Some("shell-main".into()),
            tabs: HashMap::from([(
                "shell-main".into(),
                TabMeta {
                    archived_at: None,
                    deleted_at: Some(1_000),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        let purged = purge_expired(&config, &mut store, 1_000 + TRASH_RETAIN_MS).expect("purge");
        assert!(purged.is_empty());
        assert!(config.join("sessions").join("shell-main.jsonl").is_file());
        assert!(!store.tabs.contains_key("shell-main"));
    }

    #[test]
    fn chat_sync_preference_persists_across_reload_archive_and_restore() {
        let config = temp_dir("sync-pref");
        write_session(&config, "shell-sync-a", "Alpha", 1_000);
        let row = set_tab_sync(&config, "shell-sync-a", true).expect("disable");
        assert!(row.sync_disabled);
        assert!(!row.sync_locked);
        let listed = list_tabs(&config);
        assert!(listed
            .iter()
            .any(|t| t.id == "shell-sync-a" && t.sync_disabled));
        let archived = archive_tab(&config, "shell-sync-a", 9_000).expect("archive");
        assert!(archived.sync_disabled);
        let restored = unarchive_tab(&config, "shell-sync-a").expect("unarchive");
        assert!(restored.sync_disabled);
        let soft = soft_delete_tab(&config, "shell-sync-a", 10_000).expect("soft");
        assert!(soft.sync_disabled);
        let back = restore_deleted_tab(&config, "shell-sync-a").expect("restore");
        assert!(back.sync_disabled);
        let enabled = set_tab_sync(&config, "shell-sync-a", false).expect("enable");
        assert!(!enabled.sync_disabled);
        assert!(load_store(&config).sync_resume_generation >= 1);
    }

    #[test]
    fn legacy_chat_tab_store_defaults_to_sync_enabled() {
        let config = temp_dir("sync-legacy");
        write_session(&config, "shell-legacy-a", "Main", 1_000);
        std::fs::write(store_path(&config), r#"{"tabs":{},"mainId":null}"#).expect("legacy store");
        let tabs = list_tabs(&config);
        let row = tabs.iter().find(|t| t.id == "shell-legacy-a").expect("row");
        assert!(!row.sync_disabled);
        assert!(!row.sync_locked);
        assert_eq!(row.title, "Main");
    }

    #[test]
    fn main_chat_sync_cannot_be_enabled_and_clear_keeps_main_local() {
        let config = temp_dir("sync-main");
        let main = ensure_main(&config, 5_000).expect("main");
        assert!(main.starts_with("shell-main-"));
        let tabs = list_tabs(&config);
        let row = tabs.iter().find(|t| t.main).expect("main row");
        assert!(row.sync_disabled);
        assert!(row.sync_locked);
        let err = set_tab_sync(&config, &main, false).expect_err("cannot enable");
        assert!(err.contains("doesn't sync"), "{err}");
        let same = set_tab_sync(&config, &main, true).expect("already off");
        assert!(same.sync_locked);
        let fresh = clear_main(&config, 6_000).expect("clear");
        assert_ne!(fresh, main);
        assert!(nyx_core::chat_sync_policy::is_main_chat_id(&fresh));
        let policy = nyx_core::chat_sync_policy::load_policy(&config);
        assert!(!nyx_core::chat_sync_policy::chat_sync_allowed(
            &policy, &fresh
        ));
        assert!(!nyx_core::chat_sync_policy::chat_sync_allowed(
            &policy, &main
        ));
    }
}
