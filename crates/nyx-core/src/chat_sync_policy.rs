//! Per-device chat sync policy: Main chats never sync, and regular chats may
//! opt out via `syncDisabled` in `{config}/shell-chat-tabs.json`.
//!
//! Lock order (never hold across network I/O):
//! 1. [`POLICY_GATE`] — load/save coordination for this store
//! 2. item-log / pending locks in `mesh_sync` / `mesh_chat`
//! 3. chat-tab `STORE_LOCK` in the desktop shell (taken only while saving)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

/// Filename under `{config_dir}` owned by the desktop shell; this crate only reads it.
pub const STORE_FILE: &str = "shell-chat-tabs.json";

/// Legacy Main id and the `shell-main-<hex>` prefix used by every device's Main.
pub const LEGACY_MAIN_ID: &str = "shell-main";
pub const MAIN_ID_PREFIX: &str = "shell-main-";

/// Shared gate so a sync preference save cannot interleave with an in-flight
/// mesh apply/export that already loaded an older policy. Never hold across
/// network I/O.
static POLICY_GATE: Mutex<()> = Mutex::new(());

fn policy_gate() -> MutexGuard<'static, ()> {
    POLICY_GATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How `{config}/shell-chat-tabs.json` loaded for this pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyLoadState {
    /// File missing: defaults (Main by id pattern only, everything else syncs).
    Missing,
    /// Parsed successfully.
    Ok,
    /// File exists but is unreadable or corrupt: pause all chat/attachment sync
    /// for this pass; memory, skills, and prefs keep syncing.
    Corrupt,
}

/// One chat's local sync preference and resume bookkeeping.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabSyncMeta {
    #[serde(default, skip_serializing_if = "is_false")]
    pub sync_disabled: bool,
    /// Resume generation stamped onto this tab when sync was last re-enabled.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sync_resume_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<u64>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

/// On-disk shape of `shell-chat-tabs.json` (subset this crate needs).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreFile {
    #[serde(default)]
    tabs: BTreeMap<String, TabSyncMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    main_id: Option<String>,
    /// Bumped once whenever any chat is re-enabled for sync.
    #[serde(default, skip_serializing_if = "is_zero")]
    sync_resume_generation: u64,
}

/// Loaded policy for one scan/page/export pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSyncPolicy {
    pub load_state: PolicyLoadState,
    pub main_id: Option<String>,
    /// Store-level resume generation (incoming peer replay watermark).
    pub sync_resume_generation: u64,
    /// Per-tab sync-disabled flag and that tab's resume generation.
    pub tabs: BTreeMap<String, TabSyncMeta>,
}

impl Default for ChatSyncPolicy {
    fn default() -> Self {
        Self {
            load_state: PolicyLoadState::Missing,
            main_id: None,
            sync_resume_generation: 0,
            tabs: BTreeMap::new(),
        }
    }
}

impl ChatSyncPolicy {
    /// Whether chat/attachment sync for this pass must pause entirely.
    pub fn chats_paused(&self) -> bool {
        self.load_state == PolicyLoadState::Corrupt
    }

    /// Per-tab resume generation stamped when that chat was last re-enabled.
    pub fn tab_resume_generation(&self, id: &str) -> u64 {
        self.tabs
            .get(id)
            .map(|m| m.sync_resume_generation)
            .unwrap_or(0)
    }

    /// Ids that stay excluded even after their session file is gone (opted-out
    /// permanently deleted chats, Main ids). Used so `gone_chats` never
    /// tombstones them.
    pub fn retained_excluded_ids(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        if let Some(main) = &self.main_id {
            out.insert(main.clone());
        }
        for (id, meta) in &self.tabs {
            if meta.sync_disabled || is_main_chat_id(id) {
                out.insert(id.clone());
            }
        }
        out
    }
}

/// True when `id` is a Main chat by id alone (never by title): local Main,
/// legacy `shell-main`, or any `shell-main-*` (including other computers' Main
/// and Main ids left behind by Clear).
pub fn is_main_chat_id(id: &str) -> bool {
    let id = id.trim();
    id == LEGACY_MAIN_ID || id.starts_with(MAIN_ID_PREFIX)
}

/// Whether this chat may leave or enter the mesh / manual `/sync` snapshot.
pub fn chat_sync_allowed(policy: &ChatSyncPolicy, id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() {
        return false;
    }
    if policy.chats_paused() {
        return false;
    }
    if is_main_chat_id(id) {
        return false;
    }
    if policy.main_id.as_deref() == Some(id) {
        return false;
    }
    !policy
        .tabs
        .get(id)
        .is_some_and(|m| m.sync_disabled)
}

/// Load the policy under the shared gate. Call once per scan/page, not once
/// per message. Missing file → defaults; corrupt/unreadable → pause chats.
pub fn load_policy(config_dir: &Path) -> ChatSyncPolicy {
    let _gate = policy_gate();
    load_policy_unlocked(config_dir)
}

/// Run `f` while holding the policy gate (for desktop saves that must not
/// interleave with an in-flight mesh pass).
pub fn with_policy_gate<R>(f: impl FnOnce() -> R) -> R {
    let _gate = policy_gate();
    f()
}

fn store_path(config_dir: &Path) -> PathBuf {
    config_dir.join(STORE_FILE)
}

fn load_policy_unlocked(config_dir: &Path) -> ChatSyncPolicy {
    let path = store_path(config_dir);
    match fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ChatSyncPolicy::default(),
        Err(_) => ChatSyncPolicy {
            load_state: PolicyLoadState::Corrupt,
            ..ChatSyncPolicy::default()
        },
        Ok(raw) if raw.trim().is_empty() => ChatSyncPolicy::default(),
        Ok(raw) => match serde_json::from_str::<StoreFile>(&raw) {
            Ok(store) => ChatSyncPolicy {
                load_state: PolicyLoadState::Ok,
                main_id: store.main_id.filter(|id| !id.trim().is_empty()),
                sync_resume_generation: store.sync_resume_generation,
                tabs: store.tabs,
            },
            Err(_) => ChatSyncPolicy {
                load_state: PolicyLoadState::Corrupt,
                ..ChatSyncPolicy::default()
            },
        },
    }
}

/// Filter a hub snapshot's threads by chat id. Keeps memory, skills, board.
pub fn filter_hub_snapshot_threads(
    policy: &ChatSyncPolicy,
    threads: Vec<serde_json::Value>,
) -> Vec<serde_json::Value> {
    threads
        .into_iter()
        .filter(|t| {
            t.get("id")
                .and_then(|v| v.as_str())
                .is_some_and(|id| chat_sync_allowed(policy, id))
        })
        .collect()
}

/// Strip excluded thread ids from an already-held hub snapshot value.
pub fn prune_hub_snapshot_value(
    policy: &ChatSyncPolicy,
    snap: &serde_json::Value,
) -> Option<serde_json::Value> {
    let mut owned = snap.clone();
    let threads = owned.get_mut("threads")?.as_array_mut()?;
    threads.retain(|t| {
        t.get("id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| chat_sync_allowed(policy, id))
    });
    Some(owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_ids_are_recognized_by_prefix_only() {
        assert!(is_main_chat_id("shell-main"));
        assert!(is_main_chat_id("shell-main-abc"));
        assert!(is_main_chat_id("shell-main-1a2b"));
        assert!(!is_main_chat_id("shell-abc"));
        assert!(!is_main_chat_id("shell-scratch-x"));
    }

    #[test]
    fn missing_store_allows_regular_chats_and_blocks_main() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-chat-sync-policy-missing-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let policy = load_policy(&dir);
        assert_eq!(policy.load_state, PolicyLoadState::Missing);
        assert!(chat_sync_allowed(&policy, "shell-abc"));
        assert!(!chat_sync_allowed(&policy, "shell-main-1"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_store_pauses_all_chats() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-chat-sync-policy-corrupt-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(STORE_FILE), "{not json").unwrap();
        let policy = load_policy(&dir);
        assert_eq!(policy.load_state, PolicyLoadState::Corrupt);
        assert!(policy.chats_paused());
        assert!(!chat_sync_allowed(&policy, "shell-abc"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn opted_out_chat_is_blocked_and_main_id_is_blocked() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-chat-sync-policy-optout-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(STORE_FILE),
            r#"{
              "mainId": "shell-main-deadbeef",
              "syncResumeGeneration": 2,
              "tabs": {
                "shell-keep": { "syncDisabled": true, "syncResumeGeneration": 2 },
                "shell-ok": {}
              }
            }"#,
        )
        .unwrap();
        let policy = load_policy(&dir);
        assert_eq!(policy.load_state, PolicyLoadState::Ok);
        assert_eq!(policy.sync_resume_generation, 2);
        assert!(!chat_sync_allowed(&policy, "shell-main-deadbeef"));
        assert!(!chat_sync_allowed(&policy, "shell-keep"));
        assert!(chat_sync_allowed(&policy, "shell-ok"));
        // A regular chat titled Main still syncs: identity is by id only.
        assert!(chat_sync_allowed(&policy, "shell-renamed-main"));
        let _ = fs::remove_dir_all(&dir);
    }
}
