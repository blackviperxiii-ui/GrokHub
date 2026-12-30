//! Peer-to-peer mesh sync engine: paged, incremental deltas between any two
//! paired devices, with no primary hub.
//!
//! Every device keeps two local, append-only change logs, each with its own
//! monotonic revision counter:
//!
//! - the AMR memory log (`amr/sync-meta`, owned by [`AmrStore`]), and
//! - the item log ([`ITEMS_FILE`]) for skills, safe settings, chats, and
//!   attachments, one entry per item with the revision of its last change and
//!   a tombstone when deleted or archived.
//!
//! A device remembers, per peer, how far it has read that peer's logs
//! ([`PeerCursors::pulled`]) and how far the peer has read its own
//! ([`PeerCursors::pushed`]). That pair of [`SyncCursor`]s per peer is the
//! device's version vector: it names exactly which of each peer's changes it
//! has seen. Merges are state-based and order-free (last-writer-wins with a
//! content tie-break, tombstones dominate), and a merged change bumps the
//! receiver's own log, so it flows on to the receiver's other peers. Any two
//! paired devices therefore converge directly, and an update reaches a device
//! through any online relay when its author is offline.
//!
//! Pages are bounded by a JSON byte budget, so no reply has a fixed size cap.
//! Attachment blobs transfer separately in content-addressed chunks.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::amr::{AmrError, AmrStore};
use crate::hub_sync::{
    AmrDelta, AmrMergeSummary, AttachmentSyncRecord, BlobChunk, ChatSyncHeader, ChatSyncMessage,
    ChatSyncRecord, ResetRequired, SkillSyncRecord, SyncLogIds, SyncPrefEntry,
};
use crate::mesh_chat;
use crate::sync_recovery::{self, RecoveryPhase, StoreReadError};

/// Item-log file in the config directory.
pub const ITEMS_FILE: &str = "mesh-sync-items.json";
/// Rolling verified healthy backup of [`ITEMS_FILE`] (tombstones only restored on recovery).
pub const ITEMS_BACKUP_FILE: &str = "mesh-sync-items.json.bak";

/// Plaintext JSON budget for one page. Matches the order of Syncthing's index
/// batches (250 KiB) and keeps a sealed, base64 page well under 1 MiB.
pub const PAGE_BYTES: usize = 256 * 1024;

/// Smallest and largest page a peer may ask for.
pub const MIN_PAGE_BYTES: usize = 1024;
pub const MAX_PAGE_BYTES: usize = 1024 * 1024;

/// Page size for a peer that does not send `maxBytes` (an older build that
/// reads at most 64 KiB of a reply). Sealed and base64'd it stays below that.
pub const LEGACY_PAGE_BYTES: usize = 32 * 1024;

/// Pages pulled or pushed per direction in one sync run; the rest waits for
/// the next run, so one large first sync can't hold a peer's lock forever.
pub const MAX_PAGES_PER_RUN: usize = 64;

/// How far a device has read one log pair: the AMR log and the item log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCursor {
    #[serde(default)]
    pub amr: u64,
    #[serde(default)]
    pub items: u64,
}

/// One device's view of one peer: how far it has pulled the peer's logs,
/// how far the peer has received its own, and the last-seen `logId` generation
/// UUIDs for each direction.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerCursors {
    #[serde(default)]
    pub pulled: SyncCursor,
    #[serde(default)]
    pub pushed: SyncCursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulled_amr_log_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulled_items_log_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_amr_log_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_items_log_id: Option<String>,
    /// True once a peer responded without `logId` fields (legacy build).
    #[serde(default)]
    pub legacy_peer: bool,
    /// True while a staged snapshot sync from cursor 0 is still paging.
    #[serde(default)]
    pub snapshot_in_progress: bool,
}

/// Current local cursor and generation UUID for both sync logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLogState {
    pub amr_cursor: u64,
    pub amr_log_id: String,
    pub items_cursor: u64,
    pub items_log_id: String,
}

/// One page of a device's changes after a [`SyncCursor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPage {
    /// AMR nodes and edges plus skills, prefs, chats, and attachments.
    /// `next_cursor` is the AMR part of [`Self::next`].
    pub delta: AmrDelta,
    /// The cursor after this page.
    pub next: SyncCursor,
    /// Whether later changes remain after [`Self::next`].
    pub more: bool,
}

/// Kinds of non-memory items on the item log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Skill,
    Pref,
    Chat,
    ChatMsg,
    Attachment,
}

impl ItemKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Skill => "skill:",
            Self::Pref => "pref:",
            Self::Chat => "chat:",
            Self::ChatMsg => "chatmsg:",
            Self::Attachment => "attach:",
        }
    }

    fn key(self, name: &str) -> String {
        format!("{}{name}", self.prefix())
    }

    fn parse(key: &str) -> Option<(Self, &str)> {
        [
            Self::Skill,
            Self::Pref,
            Self::Chat,
            Self::ChatMsg,
            Self::Attachment,
        ]
        .into_iter()
        .find_map(|kind| key.strip_prefix(kind.prefix()).map(|name| (kind, name)))
    }
}

fn chat_msg_key(session_id: &str, msg_id: &str) -> String {
    format!("{}{session_id}/{msg_id}", ItemKind::ChatMsg.prefix())
}

fn attach_key(session_id: &str, name: &str) -> String {
    format!("{}{session_id}/{name}", ItemKind::Attachment.prefix())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemMeta {
    rev: u64,
    digest: String,
    /// When an item was deleted/archived (its tombstone), else `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gone_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemLog {
    /// Persistent random UUID identifying this log generation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    log_id: String,
    cursor: u64,
    items: BTreeMap<String, ItemMeta>,
    /// Highest store-level `syncResumeGeneration` already applied as a one-time
    /// re-export bump. Missing on legacy logs (defaults to 0).
    #[serde(default)]
    applied_sync_resume_generation: u64,
    /// Per-chat resume generation already bumped into this log (one-time).
    #[serde(default)]
    applied_chat_resume_generations: BTreeMap<String, u64>,
}

/// Wire-sanitized snapshot of a live chat ready for outbound delta export.
struct LiveWireChat {
    id: String,
    header: ChatSyncHeader,
    messages: Vec<ChatSyncMessage>,
    updated_ms: u64,
}

/// The current body of every live item, keyed like the item log.
struct LiveItems {
    skills: BTreeMap<String, SkillSyncRecord>,
    prefs: BTreeMap<String, SyncPrefEntry>,
    chats: BTreeMap<String, LiveWireChat>,
    chat_msgs: BTreeMap<String, (String, ChatSyncMessage)>,
    attachments: BTreeMap<String, AttachmentSyncRecord>,
}

static ITEM_LOG_LOCK: Mutex<()> = Mutex::new(());

fn items_path(config_dir: &Path) -> PathBuf {
    config_dir.join(ITEMS_FILE)
}

fn items_backup_path(config_dir: &Path) -> PathBuf {
    config_dir.join(ITEMS_BACKUP_FILE)
}

fn skills_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("skills")
}

/// Read `mesh-sync-items.json`, distinguishing I/O errors (returned without
/// quarantining) from corrupt or empty JSON (quarantined to `.corrupt.<ts>` and
/// replaced with a fresh `logId`, restoring ONLY verified tombstones from
/// `mesh-sync-items.json.bak` if healthy). Never salvages rows from the corrupt file.
/// Returns `(log, needs_save, recovered_from_corrupt)`.
fn read_or_recover_item_log(
    config_dir: &Path,
    now_ms: u64,
) -> Result<(ItemLog, bool, bool), String> {
    let path = items_path(config_dir);
    match sync_recovery::read_json_checked::<ItemLog>(&path) {
        Ok(None) => Ok((
            ItemLog {
                log_id: sync_recovery::new_uuid_v4(),
                ..ItemLog::default()
            },
            true,
            false,
        )),
        Ok(Some(mut log)) => {
            let migrated = log.log_id.trim().is_empty();
            if migrated {
                log.log_id = sync_recovery::new_uuid_v4();
            }
            Ok((log, migrated, false))
        }
        Err(StoreReadError::Io(e)) => Err(format!("{ITEMS_FILE}: {e}")),
        Err(StoreReadError::Corrupt(why)) => {
            let quarantined = sync_recovery::quarantine_file(&path, now_ms)?;
            let q_name = quarantined
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            let mut fresh = ItemLog {
                log_id: sync_recovery::new_uuid_v4(),
                ..ItemLog::default()
            };
            // Restore ONLY verified tombstones from a healthy rolling backup —
            // never salvage rows from the quarantined file.
            if let Ok(Some(bak)) =
                sync_recovery::read_json_checked::<ItemLog>(&items_backup_path(config_dir))
            {
                for (key, meta) in bak.items {
                    if let Some(gone_at) = meta.gone_at_ms {
                        fresh.cursor = fresh.cursor.saturating_add(1);
                        let rev = fresh.cursor;
                        fresh.items.insert(
                            key,
                            ItemMeta {
                                rev,
                                digest: String::new(),
                                gone_at_ms: Some(gone_at),
                            },
                        );
                    }
                }
            }
            write_item_log_file(config_dir, &fresh, false)?;
            sync_recovery::record_store_repaired(
                config_dir,
                ITEMS_FILE,
                &q_name,
                now_ms,
                RecoveryPhase::Recovering,
                Some(why),
                true,
            );
            Ok((fresh, false, true))
        }
    }
}

fn write_item_log(config_dir: &Path, log: &ItemLog) -> Result<(), String> {
    write_item_log_file(config_dir, log, true)
}

fn write_item_log_file(
    config_dir: &Path,
    log: &ItemLog,
    update_backup: bool,
) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(log).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&items_path(config_dir), &body)?;
    if update_backup {
        let _ = crate::work_file::write_private_atomic(&items_backup_path(config_dir), &body);
    }
    Ok(())
}

/// Rotate the item log's generation UUID (e.g. after a backup restore), forcing
/// peers to take an explicit snapshot reset.
pub fn rotate_item_log_id(config_dir: &Path) -> Result<String, String> {
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut log, _, _) = read_or_recover_item_log(config_dir, crate::now_ms())?;
    log.log_id = sync_recovery::new_uuid_v4();
    write_item_log(config_dir, &log)?;
    Ok(log.log_id)
}

/// Read current cursors and generation UUIDs for both local sync logs.
pub fn current_log_state(
    store: &AmrStore,
    config_dir: &Path,
    now_ms: u64,
) -> Result<LocalLogState, MeshError> {
    let (amr_cursor, amr_log_id) = store.sync_cursor_and_log_id().map_err(amr_err)?;
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (log, needs_save, _) =
        read_or_recover_item_log(config_dir, now_ms).map_err(MeshError::Failed)?;
    if needs_save {
        write_item_log(config_dir, &log).map_err(MeshError::Failed)?;
    }
    Ok(LocalLogState {
        amr_cursor,
        amr_log_id,
        items_cursor: log.cursor,
        items_log_id: log.log_id,
    })
}

fn digest(parts: &[&[u8]]) -> String {
    mesh_chat::digest_parts(parts)
}

fn bump_item(log: &mut ItemLog, key: &str, digest: String, gone_at_ms: Option<u64>) -> bool {
    let unchanged = log
        .items
        .get(key)
        .is_some_and(|m| m.digest == digest && m.gone_at_ms.is_some() == gone_at_ms.is_some());
    if unchanged {
        return false;
    }
    log.cursor = log.cursor.saturating_add(1);
    let rev = log.cursor;
    log.items.insert(
        key.to_string(),
        ItemMeta {
            rev,
            digest,
            gone_at_ms,
        },
    );
    true
}

/// Session id for a chat / chat-msg / attachment item-log key, if any.
fn excluded_session_for_key(key: &str) -> Option<&str> {
    match ItemKind::parse(key) {
        Some((ItemKind::Chat, id)) => Some(id),
        Some((ItemKind::ChatMsg, rest)) => rest.split_once('/').map(|(sid, _)| sid),
        Some((ItemKind::Attachment, rel)) => rel.split_once('/').map(|(sid, _)| sid),
        _ => None,
    }
}

/// Scan skills, safe prefs, chats, and safe attachments, bump the item log for
/// every change, and return the log with the live bodies.
///
/// Lock order: [`crate::chat_sync_policy`] gate (inside `load_policy`), then
/// [`ITEM_LOG_LOCK`]. Never hold the policy gate across network I/O.
fn refresh_items(config_dir: &Path, now_ms: u64) -> Result<(ItemLog, LiveItems), String> {
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut log, needs_save, recovered) = read_or_recover_item_log(config_dir, now_ms)?;
    let skills_dir = skills_dir(config_dir);
    let mut live = LiveItems {
        skills: BTreeMap::new(),
        prefs: BTreeMap::new(),
        chats: BTreeMap::new(),
        chat_msgs: BTreeMap::new(),
        attachments: BTreeMap::new(),
    };
    for rec in crate::skill::export_sync_skills(&skills_dir) {
        live.skills.insert(ItemKind::Skill.key(&rec.name), rec);
    }
    for entry in crate::app_json::export_safe_app_prefs(config_dir, now_ms)? {
        live.prefs.insert(ItemKind::Pref.key(&entry.key), entry);
    }
    // Excluded chats stay in `present_*` so stopping sync never tombstones them.
    // Corrupt policy pauses chat/attachment export while memory/skills/prefs continue.
    let (mut present_chats, parsed_chats) = mesh_chat::scan_live_chats(config_dir);
    for id in policy.retained_excluded_ids() {
        present_chats.insert(id);
    }
    let mut stale_chatmsg_keys: Vec<String> = Vec::new();
    if !policy.chats_paused() {
        for (id, mut chat) in parsed_chats {
            if crate::chat_sync_policy::chat_sync_allowed(&policy, &id) {
                let aliases = mesh_chat::repair_provable_partial_duplicates(&mut chat, config_dir);
                if !aliases.is_empty() {
                    let _ = mesh_chat::record_sync_aliases(config_dir, &id, &aliases);
                    for (old_id, _) in &aliases {
                        stale_chatmsg_keys.push(chat_msg_key(&id, old_id));
                    }
                }
                let path = mesh_chat::session_path(config_dir, &id);
                let wire_header = mesh_chat::export_wire_header(&chat, config_dir);
                let (wire_messages, _deferred) =
                    mesh_chat::exportable_wire_messages(&chat, &path, config_dir);
                let max_wire_ts = wire_messages.iter().map(|m| m.ts_ms).max().unwrap_or(0);
                let updated_ms = wire_header
                    .created
                    .max(wire_header.title_updated_ms)
                    .max(max_wire_ts);
                live.chats.insert(
                    ItemKind::Chat.key(&id),
                    LiveWireChat {
                        id: wire_header.id.clone(),
                        header: wire_header,
                        messages: wire_messages,
                        updated_ms,
                    },
                );
            } else {
                let _ = mesh_chat::remove_pending_for_session(config_dir, &id);
            }
        }
    } else {
        for id in present_chats.iter() {
            let _ = mesh_chat::remove_pending_for_session(config_dir, id);
        }
    }
    let (mut present_attaches, safe_attaches) = mesh_chat::scan_live_attachments(config_dir);
    for rel in safe_attaches.keys() {
        present_attaches.insert(rel.clone());
    }
    // Keep excluded attachment keys present so they are never tombstoned.
    for key in log.items.keys() {
        if let Some((ItemKind::Attachment, rel)) = ItemKind::parse(key)
            && let Some((sid, _)) = rel.split_once('/')
            && !crate::chat_sync_policy::chat_sync_allowed(&policy, sid)
        {
            present_attaches.insert(rel.to_string());
        }
    }
    if !policy.chats_paused() {
        for (rel, rec) in safe_attaches {
            if crate::chat_sync_policy::chat_sync_allowed(&policy, &rec.session_id) {
                live.attachments
                    .insert(format!("{}{rel}", ItemKind::Attachment.prefix()), rec);
            }
        }
    }

    let mut dirty = needs_save;
    for key in stale_chatmsg_keys {
        if log.items.remove(&key).is_some() {
            dirty = true;
        }
    }
    for (key, rec) in &live.skills {
        let enabled: &[u8] = if rec.enabled { b"on" } else { b"off" };
        dirty |= bump_item(
            &mut log,
            key,
            digest(&[rec.skill_md.as_bytes(), enabled]),
            None,
        );
    }
    for (key, entry) in &live.prefs {
        let value = serde_json::to_vec(&entry.value).unwrap_or_default();
        dirty |= bump_item(&mut log, key, digest(&[&value]), None);
    }
    for (key, chat) in &live.chats {
        dirty |= bump_item(&mut log, key, mesh_chat::header_digest(&chat.header), None);
        for msg in &chat.messages {
            let mkey = chat_msg_key(&chat.id, &msg.id);
            dirty |= bump_item(&mut log, &mkey, mesh_chat::message_digest(msg), None);
            live.chat_msgs.insert(mkey, (chat.id.clone(), msg.clone()));
        }
    }
    for (key, rec) in &live.attachments {
        dirty |= bump_item(
            &mut log,
            key,
            mesh_chat::attachment_digest(&rec.sha256, rec.size),
            None,
        );
    }
    // One-time re-export after a chat is re-enabled: bump header, messages, and
    // attachments exactly once per resume generation so missed changes leave.
    dirty |= apply_resume_bumps(&mut log, &live, &policy);
    // When recovering from a corrupt item log, never synthesize mass deletion
    // tombstones because rebuilt metadata is incomplete; wait for a healthy peer.
    if !recovered {
        // A skill whose folder is gone (deleted, or archived by the curator) gets a
        // tombstone. One that only stopped exporting (quarantined, unsafe, too big)
        // keeps its last entry, so a local problem never deletes it on peers.
        let present = present_skill_keys(&skills_dir);
        let gone_skills: Vec<String> = log
            .items
            .iter()
            .filter(|(key, meta)| meta.gone_at_ms.is_none() && !live.skills.contains_key(*key))
            .filter_map(|(key, _)| match ItemKind::parse(key) {
                Some((ItemKind::Skill, name)) if !present.contains(name) => Some(key.clone()),
                _ => None,
            })
            .collect();
        for key in gone_skills {
            dirty |= bump_item(&mut log, &key, String::new(), Some(now_ms));
        }
        // A chat whose `.jsonl` file is gone gets a tombstone; unreadable files and
        // excluded/opted-out chats stay in `present_chats` so they are never
        // falsely deleted. Permanently deleted opted-out chats keep their
        // exclusion marker and never emit a deletion tombstone.
        let gone_chats: Vec<String> = log
            .items
            .iter()
            .filter(|(_, meta)| meta.gone_at_ms.is_none())
            .filter_map(|(key, _)| match ItemKind::parse(key) {
                Some((ItemKind::Chat, id)) if !present_chats.contains(id) => {
                    if !crate::chat_sync_policy::chat_sync_allowed(&policy, id) {
                        None
                    } else {
                        Some(id.to_string())
                    }
                }
                _ => None,
            })
            .collect();
        for id in gone_chats {
            dirty |= bump_item(
                &mut log,
                &ItemKind::Chat.key(&id),
                String::new(),
                Some(now_ms),
            );
            let msg_prefix = format!("{}{id}/", ItemKind::ChatMsg.prefix());
            let old_len = log.items.len();
            log.items.retain(|k, _| !k.starts_with(&msg_prefix));
            dirty |= log.items.len() != old_len;
            let _ = mesh_chat::remove_pending_for_session(config_dir, &id);
            let attach_prefix = format!("{}{id}/", ItemKind::Attachment.prefix());
            let live_attaches: Vec<String> = log
                .items
                .iter()
                .filter(|(k, m)| k.starts_with(&attach_prefix) && m.gone_at_ms.is_none())
                .map(|(k, _)| k.clone())
                .collect();
            for akey in live_attaches {
                dirty |= bump_item(&mut log, &akey, String::new(), Some(now_ms));
            }
        }
        // An attachment whose file is gone gets a tombstone; skipped secret/oversized
        // files and excluded-chat attachments stay in `present_attaches`.
        let gone_attaches: Vec<(String, String, String)> = log
            .items
            .iter()
            .filter(|(_, meta)| meta.gone_at_ms.is_none())
            .filter_map(|(key, _)| match ItemKind::parse(key) {
                Some((ItemKind::Attachment, rel)) if !present_attaches.contains(rel) => {
                    let (sid, name) = rel.split_once('/')?;
                    if !crate::chat_sync_policy::chat_sync_allowed(&policy, sid) {
                        return None;
                    }
                    Some((key.clone(), sid.to_string(), name.to_string()))
                }
                _ => None,
            })
            .collect();
        for (key, sid, name) in gone_attaches {
            dirty |= bump_item(&mut log, &key, String::new(), Some(now_ms));
            let _ = mesh_chat::remove_pending_attachment(config_dir, &sid, &name);
        }
    }
    if dirty {
        write_item_log(config_dir, &log)?;
    }
    Ok((log, live))
}

/// Force a one-time revision bump for chats that were just re-enabled.
fn apply_resume_bumps(
    log: &mut ItemLog,
    live: &LiveItems,
    policy: &crate::chat_sync_policy::ChatSyncPolicy,
) -> bool {
    let mut dirty = false;
    let mut chats_to_bump: Vec<String> = Vec::new();
    for (key, chat) in &live.chats {
        let id = &chat.id;
        let resume_gen = policy.tab_resume_generation(id);
        if resume_gen == 0 {
            continue;
        }
        let applied = log
            .applied_chat_resume_generations
            .get(id)
            .copied()
            .unwrap_or(0);
        if resume_gen > applied {
            chats_to_bump.push(id.clone());
            let _ = key;
        }
    }
    for id in chats_to_bump {
        let resume_gen = policy.tab_resume_generation(&id);
        let ckey = ItemKind::Chat.key(&id);
        if let Some(chat) = live.chats.get(&ckey) {
            // Force a one-time cursor advance so re-enabled chats re-export
            // even when digests are unchanged.
            log.cursor = log.cursor.saturating_add(1);
            let rev = log.cursor;
            log.items.insert(
                ckey.clone(),
                ItemMeta {
                    rev,
                    digest: mesh_chat::header_digest(&chat.header),
                    gone_at_ms: None,
                },
            );
            for msg in &chat.messages {
                let mkey = chat_msg_key(&chat.id, &msg.id);
                log.cursor = log.cursor.saturating_add(1);
                let rev = log.cursor;
                log.items.insert(
                    mkey,
                    ItemMeta {
                        rev,
                        digest: mesh_chat::message_digest(msg),
                        gone_at_ms: None,
                    },
                );
            }
            let attach_prefix = format!("{}{id}/", ItemKind::Attachment.prefix());
            let attach_keys: Vec<String> = live
                .attachments
                .keys()
                .filter(|k| k.starts_with(&attach_prefix))
                .cloned()
                .collect();
            for akey in attach_keys {
                if let Some(rec) = live.attachments.get(&akey) {
                    log.cursor = log.cursor.saturating_add(1);
                    let rev = log.cursor;
                    log.items.insert(
                        akey,
                        ItemMeta {
                            rev,
                            digest: mesh_chat::attachment_digest(&rec.sha256, rec.size),
                            gone_at_ms: None,
                        },
                    );
                }
            }
        }
        log.applied_chat_resume_generations.insert(id, resume_gen);
        dirty = true;
    }
    if policy.sync_resume_generation > log.applied_sync_resume_generation {
        log.applied_sync_resume_generation = policy.sync_resume_generation;
        dirty = true;
    }
    dirty
}

/// Every key a skill folder could export under, whether or not it exports
/// now: its folder name and its frontmatter `name:`, as
/// [`crate::skill::export_sync_skills`] derives them.
fn present_skill_keys(skills_dir: &Path) -> std::collections::BTreeSet<String> {
    let mut keys = std::collections::BTreeSet::new();
    let Ok(entries) = fs::read_dir(skills_dir) else {
        return keys;
    };
    for entry in entries.flatten() {
        let Some(raw) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if raw.starts_with('.') || !entry.path().is_dir() {
            continue;
        }
        keys.insert(crate::skill::skill_dir_name(&raw));
        if let Ok(text) = fs::read_to_string(entry.path().join("SKILL.md")) {
            let name = crate::skill::parse_skill_md(&text).name;
            if !name.trim().is_empty() {
                keys.insert(crate::skill::skill_dir_name(&name));
            }
        }
    }
    keys
}

fn amr_err(e: AmrError) -> MeshError {
    match e {
        AmrError::Paused(why) => MeshError::Locked(format!("Private memory is locked: {why}")),
        other => MeshError::Failed(other.to_string()),
    }
}

/// Export this device's changes after `since`, at most about `max_bytes` of
/// JSON. Memory goes first; skills and prefs fill the page once memory is
/// caught up.
pub fn export_page(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
) -> Result<SyncPage, MeshError> {
    export_page_in(
        store, config_dir, since, None, device_id, now_ms, max_bytes, false,
    )
}

/// Like [`export_page`], but validates the requester's expected `logId`s and
/// cursors against this device's current logs. On mismatch or cursor ahead of
/// this device, returns [`MeshError::ResetRequired`].
pub fn export_page_with_expected(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    expected: Option<&SyncLogIds>,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
) -> Result<SyncPage, MeshError> {
    export_page_in(
        store, config_dir, since, expected, device_id, now_ms, max_bytes, false,
    )
}

/// A page for an older peer that sends no `maxBytes` (it reads at most 64 KiB
/// and has no items cursor): [`LEGACY_PAGE_BYTES`], with the newest skill and
/// pref changes first, so recent edits still reach it.
pub fn export_legacy_page(
    store: &AmrStore,
    config_dir: &Path,
    since_amr: u64,
    device_id: &str,
    now_ms: u64,
) -> Result<SyncPage, MeshError> {
    let since = SyncCursor {
        amr: since_amr,
        items: 0,
    };
    export_page_in(
        store,
        config_dir,
        since,
        None,
        device_id,
        now_ms,
        LEGACY_PAGE_BYTES,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn export_page_in(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    expected: Option<&SyncLogIds>,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    newest_first: bool,
) -> Result<SyncPage, MeshError> {
    let max_bytes = max_bytes.clamp(MIN_PAGE_BYTES, MAX_PAGE_BYTES);
    // Run startup SQLite integrity checks once per process before first export.
    let _ = crate::sqlite_wal::run_startup_sync_db_checks(config_dir, Some(store), now_ms);
    // Read current log IDs and cursors (migrating or recovering corrupt stores).
    let (local_amr_cursor, local_amr_log_id) = store.sync_cursor_and_log_id().map_err(amr_err)?;
    let (log, live) = refresh_items(config_dir, now_ms).map_err(MeshError::Failed)?;
    let local_items_cursor = log.cursor;
    let local_items_log_id = log.log_id.clone();

    if let Some(exp) = expected {
        let amr_mismatch = exp
            .amr
            .as_deref()
            .is_some_and(|id| !id.is_empty() && id != local_amr_log_id)
            || (exp.amr.as_deref().is_none_or(str::is_empty) && since.amr > 0)
            || since.amr > local_amr_cursor;
        let items_mismatch = exp
            .items
            .as_deref()
            .is_some_and(|id| !id.is_empty() && id != local_items_log_id)
            || (exp.items.as_deref().is_none_or(str::is_empty) && since.items > 0)
            || since.items > local_items_cursor;
        if amr_mismatch || items_mismatch {
            let reason = match (amr_mismatch, items_mismatch) {
                (true, true) => "both AMR and item sync logs reset or diverged",
                (true, false) => "AMR sync log reset or cursor ahead of sender",
                (false, true) => "item sync log reset or cursor ahead of sender",
                (false, false) => unreachable!(),
            };
            return Err(MeshError::ResetRequired(ResetRequired {
                reason: reason.to_string(),
                amr_log_id: Some(local_amr_log_id),
                items_log_id: Some(local_items_log_id),
                reset_amr: amr_mismatch,
                reset_items: items_mismatch,
            }));
        }
    }

    // While recovering from a corrupt store (or paused after repeated rebuild
    // failure), hold outbound export so incomplete reconstructed data never
    // leaves before a healthy peer pull reconciles.
    if sync_recovery::is_outbound_paused(config_dir) {
        let mut delta = AmrDelta {
            version: crate::hub_sync::AMR_DELTA_VERSION,
            source_device_id: device_id.trim().to_string(),
            since_cursor: since.amr,
            next_cursor: since.amr,
            amr_log_id: Some(local_amr_log_id),
            items_log_id: Some(local_items_log_id),
            snapshot: false,
            ..AmrDelta::default()
        };
        let _ = &mut delta;
        return Ok(SyncPage {
            delta,
            next: since,
            more: false,
        });
    }

    let (mut delta, amr_more) = store
        .export_delta_page_at(since.amr, device_id, now_ms, max_bytes)
        .map_err(amr_err)?;
    delta.amr_log_id = Some(local_amr_log_id);
    delta.items_log_id = Some(local_items_log_id);
    let mut next = SyncCursor {
        amr: delta.next_cursor,
        items: since.items,
    };
    if amr_more {
        return Ok(SyncPage {
            delta,
            next,
            more: true,
        });
    }
    // Re-read policy for this page so a mid-sync opt-out is honored before send.
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let mut changed: Vec<(&String, &ItemMeta)> = log
        .items
        .iter()
        .filter(|(_, meta)| meta.rev > since.items)
        .collect();
    changed.sort_by_key(|(_, meta)| meta.rev);
    if newest_first {
        changed.reverse();
    }
    let mut used = serde_json::to_vec(&delta).map_or(0, |v| v.len());
    let mut more = false;
    let mut last_rev = since.items;
    for (key, meta) in changed {
        // Skip excluded chats (and their messages/attachments/tombstones) while
        // advancing `last_rev` so pagination never stalls on old Main entries.
        if let Some(sid) = excluded_session_for_key(key) {
            if !crate::chat_sync_policy::chat_sync_allowed(&policy, sid) {
                last_rev = meta.rev;
                continue;
            }
        }
        let taken = !delta.skills.is_empty()
            || !delta.prefs.is_empty()
            || !delta.chats.is_empty()
            || !delta.attachments.is_empty();
        let fits = |len: usize| !taken || used.saturating_add(len) <= max_bytes;
        match ItemKind::parse(key) {
            Some((ItemKind::Skill, name)) => {
                let rec = match (&meta.gone_at_ms, live.skills.get(key)) {
                    (None, Some(rec)) => rec.clone(),
                    (Some(at), _) => SkillSyncRecord {
                        name: name.to_string(),
                        skill_md: String::new(),
                        updated_ms: *at,
                        enabled: false,
                        archived: true,
                    },
                    (None, None) => {
                        last_rev = meta.rev;
                        continue;
                    }
                };
                let len = serde_json::to_vec(&rec).map_or(0, |v| v.len());
                if !fits(len) {
                    more = true;
                    break;
                }
                used = used.saturating_add(len);
                delta.skills.push(rec);
            }
            Some((ItemKind::Pref, _)) => {
                if let Some(entry) = live.prefs.get(key) {
                    let len = serde_json::to_vec(entry).map_or(0, |v| v.len());
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    delta.prefs.push(entry.clone());
                }
            }
            Some((ItemKind::Chat, id)) => {
                if newest_first {
                    last_rev = meta.rev;
                    continue;
                }
                if let Some(at) = meta.gone_at_ms {
                    let rec = ChatSyncRecord {
                        id: id.to_string(),
                        header: None,
                        messages: Vec::new(),
                        updated_ms: at,
                        deleted: true,
                        deleted_at_ms: at,
                    };
                    let len = serde_json::to_vec(&rec).map_or(0, |v| v.len());
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    if let Some(existing) = delta.chats.iter_mut().find(|c| c.id == id) {
                        *existing = rec;
                    } else {
                        delta.chats.push(rec);
                    }
                } else if let Some(chat) = live.chats.get(key) {
                    let existing_idx = delta.chats.iter().position(|c| c.id == id && !c.deleted);
                    let len = if let Some(idx) = existing_idx {
                        if delta.chats[idx].header.is_some() {
                            0
                        } else {
                            serde_json::to_vec(&chat.header).map_or(0, |v| v.len())
                        }
                    } else {
                        let rec = ChatSyncRecord {
                            id: id.to_string(),
                            header: Some(chat.header.clone()),
                            messages: Vec::new(),
                            updated_ms: chat.updated_ms,
                            deleted: false,
                            deleted_at_ms: 0,
                        };
                        serde_json::to_vec(&rec).map_or(0, |v| v.len())
                    };
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    if let Some(idx) = existing_idx {
                        delta.chats[idx].header = Some(chat.header.clone());
                        delta.chats[idx].updated_ms =
                            delta.chats[idx].updated_ms.max(chat.updated_ms);
                    } else {
                        delta.chats.push(ChatSyncRecord {
                            id: id.to_string(),
                            header: Some(chat.header.clone()),
                            messages: Vec::new(),
                            updated_ms: chat.updated_ms,
                            deleted: false,
                            deleted_at_ms: 0,
                        });
                    }
                }
            }
            Some((ItemKind::ChatMsg, _)) => {
                if newest_first {
                    last_rev = meta.rev;
                    continue;
                }
                if meta.gone_at_ms.is_none()
                    && let Some((sid, msg)) = live.chat_msgs.get(key)
                {
                    let existing_idx = delta.chats.iter().position(|c| c.id == *sid && !c.deleted);
                    let chat_meta = live.chats.get(&ItemKind::Chat.key(sid));
                    let len = if existing_idx.is_some() {
                        serde_json::to_vec(msg).map_or(0, |v| v.len())
                    } else {
                        let rec = ChatSyncRecord {
                            id: sid.clone(),
                            header: chat_meta.map(|c| c.header.clone()),
                            messages: vec![msg.clone()],
                            updated_ms: chat_meta.map_or(msg.ts_ms, |c| c.updated_ms),
                            deleted: false,
                            deleted_at_ms: 0,
                        };
                        serde_json::to_vec(&rec).map_or(0, |v| v.len())
                    };
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    if let Some(idx) = existing_idx {
                        if delta.chats[idx].header.is_none()
                            && let Some(c) = chat_meta
                        {
                            delta.chats[idx].header = Some(c.header.clone());
                        }
                        delta.chats[idx].updated_ms = delta.chats[idx]
                            .updated_ms
                            .max(chat_meta.map_or(msg.ts_ms, |c| c.updated_ms));
                        delta.chats[idx].messages.push(msg.clone());
                    } else {
                        delta.chats.push(ChatSyncRecord {
                            id: sid.clone(),
                            header: chat_meta.map(|c| c.header.clone()),
                            messages: vec![msg.clone()],
                            updated_ms: chat_meta.map_or(msg.ts_ms, |c| c.updated_ms),
                            deleted: false,
                            deleted_at_ms: 0,
                        });
                    }
                }
            }
            Some((ItemKind::Attachment, rel)) => {
                if newest_first {
                    last_rev = meta.rev;
                    continue;
                }
                let rec = match (&meta.gone_at_ms, live.attachments.get(key)) {
                    (None, Some(rec)) => rec.clone(),
                    (Some(at), _) => {
                        let Some((sid, name)) = rel.split_once('/') else {
                            last_rev = meta.rev;
                            continue;
                        };
                        AttachmentSyncRecord {
                            session_id: sid.to_string(),
                            name: name.to_string(),
                            sha256: String::new(),
                            size: 0,
                            updated_ms: *at,
                            deleted: true,
                            deleted_at_ms: *at,
                        }
                    }
                    (None, None) => {
                        last_rev = meta.rev;
                        continue;
                    }
                };
                let len = serde_json::to_vec(&rec).map_or(0, |v| v.len());
                if !fits(len) {
                    more = true;
                    break;
                }
                used = used.saturating_add(len);
                delta.attachments.push(rec);
            }
            None => {}
        }
        last_rev = meta.rev;
    }
    if newest_first {
        // An older peer keeps no items cursor; it gets the newest that fit.
        return Ok(SyncPage {
            delta,
            next: SyncCursor {
                amr: next.amr,
                items: log.cursor,
            },
            more: false,
        });
    }
    next.items = if more {
        last_rev
    } else {
        log.cursor.max(since.items)
    };
    Ok(SyncPage { delta, next, more })
}

/// What one applied page changed here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub memory: AmrMergeSummary,
    pub skills_applied: usize,
    pub skills_archived: usize,
    pub quarantined_skills: Vec<String>,
    pub prefs_applied: usize,
    pub chats_applied: usize,
    pub chats_deleted: usize,
    pub attachments_applied: usize,
    pub attachments_deleted: usize,
    pub missing_blobs: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, val: String) {
    if !list.contains(&val) {
        list.push(val);
    }
}

fn bump_tombstone(log: &mut ItemLog, key: &str, deleted_at_ms: u64) -> bool {
    if let Some(meta) = log.items.get(key)
        && meta.gone_at_ms.is_some_and(|at| at >= deleted_at_ms)
    {
        return false;
    }
    log.cursor = log.cursor.saturating_add(1);
    let rev = log.cursor;
    log.items.insert(
        key.to_string(),
        ItemMeta {
            rev,
            digest: String::new(),
            gone_at_ms: Some(deleted_at_ms),
        },
    );
    true
}

fn target_has_hash(config_dir: &Path, session_id: &str, name: &str, sha256: &str) -> bool {
    let target = mesh_chat::attach_file_path(config_dir, session_id, name);
    fs::symlink_metadata(&target)
        .ok()
        .filter(|m| !m.file_type().is_symlink() && m.is_file())
        .filter(|m| m.len() <= mesh_chat::MAX_ATTACHMENT_BYTES)
        .and_then(|_| fs::read(&target).ok())
        .is_some_and(|bytes| mesh_chat::sha256_bytes(&bytes) == sha256)
}

fn file_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

/// Merge one page from a peer: memory through the AMR CRDT, skills through the
/// mandatory verify-and-quarantine path (a tombstone archives the local copy,
/// never deletes it), allowlisted prefs by last-writer-wins, chats by
/// append-only message merge with tombstones, and content-addressed attachments.
pub fn apply_page(
    store: &AmrStore,
    config_dir: &Path,
    delta: &AmrDelta,
    now_ms: u64,
) -> Result<ApplyReport, MeshError> {
    let mut report = ApplyReport::default();
    if !delta.nodes.is_empty() || !delta.edges.is_empty() {
        let memory = AmrDelta {
            version: delta.version,
            source_device_id: delta.source_device_id.clone(),
            since_cursor: delta.since_cursor,
            next_cursor: delta.next_cursor,
            amr_log_id: delta.amr_log_id.clone(),
            items_log_id: None,
            snapshot: delta.snapshot,
            nodes: delta.nodes.clone(),
            edges: delta.edges.clone(),
            skills: Vec::new(),
            prefs: Vec::new(),
            chats: Vec::new(),
            attachments: Vec::new(),
        };
        report.memory = store.merge_delta(&memory, now_ms).map_err(amr_err)?;
    }
    let skills_dir = skills_dir(config_dir);
    let (gone, live): (Vec<&SkillSyncRecord>, Vec<&SkillSyncRecord>) =
        delta.skills.iter().partition(|rec| rec.archived);
    if !live.is_empty() {
        let live: Vec<SkillSyncRecord> = live.into_iter().cloned().collect();
        let merged =
            crate::skill::merge_sync_skills(&skills_dir, &live).map_err(MeshError::Failed)?;
        report.skills_applied = merged.applied;
        report.quarantined_skills = merged.quarantined_names;
    }
    for rec in gone {
        if archive_synced_skill(&skills_dir, &rec.name, rec.updated_ms)
            .map_err(MeshError::Failed)?
        {
            report.skills_archived += 1;
        }
    }
    if !delta.prefs.is_empty() {
        report.prefs_applied =
            crate::app_json::merge_safe_app_prefs(config_dir, &delta.prefs, now_ms)
                .map_err(MeshError::Failed)?;
    }
    if !delta.chats.is_empty() || !delta.attachments.is_empty() {
        // Lock order: POLICY_GATE -> ITEM_LOG_LOCK -> SESSION_LOCK -> PENDING_LOCK.
        // Skipping excluded records advances the peer cursor quietly so other chats keep syncing.
        let policy = crate::chat_sync_policy::load_policy(config_dir);
        let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mut log, needs_save, _) =
            read_or_recover_item_log(config_dir, now_ms).map_err(MeshError::Failed)?;
        let mut log_dirty = needs_save;
        for rec in &delta.chats {
            if !mesh_chat::safe_session_id(&rec.id) {
                continue;
            }
            let header_id = rec.header.as_ref().map(|h| h.id.as_str());
            if !crate::chat_sync_policy::chat_sync_allowed(&policy, &rec.id)
                || header_id
                    .is_some_and(|hid| !crate::chat_sync_policy::chat_sync_allowed(&policy, hid))
            {
                continue;
            }
            let ckey = ItemKind::Chat.key(&rec.id);
            if rec.deleted {
                let existing_tomb = log.items.get(&ckey).and_then(|m| m.gone_at_ms);
                if existing_tomb.is_some_and(|at| at >= rec.deleted_at_ms) {
                    continue;
                }
                match mesh_chat::apply_remote_chat_locked(config_dir, rec, false)
                    .map_err(MeshError::Failed)?
                {
                    mesh_chat::ChatApplyOutcome::Deferred => {
                        // Durably queued; cursor may safely advance and drain runs on turn close / startup.
                    }
                    mesh_chat::ChatApplyOutcome::Deleted(removed) => {
                        log_dirty |= bump_tombstone(&mut log, &ckey, rec.deleted_at_ms);
                        let msg_prefix = format!("{}{}/", ItemKind::ChatMsg.prefix(), rec.id);
                        let old_len = log.items.len();
                        log.items.retain(|k, _| !k.starts_with(&msg_prefix));
                        log_dirty |= log.items.len() != old_len;
                        let attach_prefix = format!("{}{}/", ItemKind::Attachment.prefix(), rec.id);
                        let live_attaches: Vec<String> = log
                            .items
                            .iter()
                            .filter(|(k, m)| {
                                k.starts_with(&attach_prefix) && m.gone_at_ms.is_none()
                            })
                            .map(|(k, _)| k.clone())
                            .collect();
                        for akey in live_attaches {
                            log_dirty |= bump_tombstone(&mut log, &akey, rec.deleted_at_ms);
                        }
                        if removed || existing_tomb.is_none() {
                            report.chats_deleted += 1;
                        }
                    }
                    mesh_chat::ChatApplyOutcome::NoOp(_)
                    | mesh_chat::ChatApplyOutcome::Applied(_, _) => {}
                }
                continue;
            }
            let incoming_ts = rec
                .updated_ms
                .max(
                    rec.header
                        .as_ref()
                        .map_or(0, |h| h.created.max(h.title_updated_ms)),
                )
                .max(rec.messages.iter().map(|m| m.ts_ms).max().unwrap_or(0));
            if log
                .items
                .get(&ckey)
                .and_then(|m| m.gone_at_ms)
                .is_some_and(|at| at >= incoming_ts)
            {
                continue;
            }
            match mesh_chat::apply_remote_chat_locked(config_dir, rec, false)
                .map_err(MeshError::Failed)?
            {
                mesh_chat::ChatApplyOutcome::Deferred => {
                    // Durably persisted in mesh-pending-merges/<id>.json; cursor may advance.
                }
                mesh_chat::ChatApplyOutcome::NoOp(_) => {}
                mesh_chat::ChatApplyOutcome::Applied(merged, alias_pairs) => {
                    if !alias_pairs.is_empty() {
                        for (old_id, _) in &alias_pairs {
                            let stale_key = chat_msg_key(&merged.header.id, old_id);
                            if log.items.remove(&stale_key).is_some() {
                                log_dirty = true;
                            }
                        }
                    }
                    let wire_header = mesh_chat::export_wire_header(&merged, config_dir);
                    log_dirty |= bump_item(
                        &mut log,
                        &ckey,
                        mesh_chat::header_digest(&wire_header),
                        None,
                    );
                    for msg in &merged.messages {
                        let wire_msg = mesh_chat::export_wire_message(msg, config_dir);
                        let mkey = chat_msg_key(&merged.header.id, &wire_msg.id);
                        log_dirty |=
                            bump_item(&mut log, &mkey, mesh_chat::message_digest(&wire_msg), None);
                    }
                    report.chats_applied += 1;
                }
                mesh_chat::ChatApplyOutcome::Deleted(_) => {}
            }
        }
        for rec in &delta.attachments {
            if !mesh_chat::safe_session_id(&rec.session_id)
                || !mesh_chat::safe_attach_name(&rec.name)
            {
                continue;
            }
            if !crate::chat_sync_policy::chat_sync_allowed(&policy, &rec.session_id) {
                continue;
            }
            let akey = attach_key(&rec.session_id, &rec.name);
            let ckey = ItemKind::Chat.key(&rec.session_id);
            if rec.deleted {
                let existing_tomb = log.items.get(&akey).and_then(|m| m.gone_at_ms);
                if existing_tomb.is_some_and(|at| at >= rec.deleted_at_ms) {
                    continue;
                }
                let local_file =
                    mesh_chat::attach_file_path(config_dir, &rec.session_id, &rec.name);
                if local_file.is_file() && file_mtime_ms(&local_file) > rec.deleted_at_ms {
                    continue;
                }
                let removed =
                    mesh_chat::remove_attachment_file(config_dir, &rec.session_id, &rec.name)
                        .map_err(MeshError::Failed)?;
                let _ =
                    mesh_chat::remove_pending_attachment(config_dir, &rec.session_id, &rec.name);
                log_dirty |= bump_tombstone(&mut log, &akey, rec.deleted_at_ms);
                if removed || existing_tomb.is_none() {
                    report.attachments_deleted += 1;
                }
                continue;
            }
            if !mesh_chat::valid_sha256_hex(&rec.sha256)
                || rec.size > mesh_chat::MAX_ATTACHMENT_BYTES
            {
                continue;
            }
            if log
                .items
                .get(&ckey)
                .and_then(|m| m.gone_at_ms)
                .is_some_and(|at| at >= rec.updated_ms)
            {
                continue;
            }
            if log
                .items
                .get(&akey)
                .and_then(|m| m.gone_at_ms)
                .is_some_and(|at| at >= rec.updated_ms)
            {
                continue;
            }
            let already_present =
                target_has_hash(config_dir, &rec.session_id, &rec.name, &rec.sha256);
            if mesh_chat::copy_existing_blob_to_target(
                config_dir,
                &rec.sha256,
                &rec.session_id,
                &rec.name,
            )
            .map_err(MeshError::Failed)?
            {
                log_dirty |= bump_item(
                    &mut log,
                    &akey,
                    mesh_chat::attachment_digest(&rec.sha256, rec.size),
                    None,
                );
                let _ =
                    mesh_chat::remove_pending_attachment(config_dir, &rec.session_id, &rec.name);
                if !already_present {
                    report.attachments_applied += 1;
                }
            } else {
                mesh_chat::add_pending_attachment(config_dir, rec).map_err(MeshError::Failed)?;
                push_unique(&mut report.missing_blobs, rec.sha256.clone());
            }
        }
        if log_dirty {
            write_item_log(config_dir, &log).map_err(MeshError::Failed)?;
        }
    }
    if report.chats_applied > 0 || report.chats_deleted > 0 {
        mesh_chat::rebuild_session_search_index(config_dir).map_err(MeshError::Failed)?;
    }
    Ok(report)
}

/// Apply one incoming attachment blob chunk and record newly materialized
/// targets in the item log so they relay on and track future local deletes.
/// Returns `(complete, written_targets_count)`.
pub fn apply_blob_chunk(config_dir: &Path, chunk: &BlobChunk) -> Result<(bool, usize), MeshError> {
    let outcome = mesh_chat::receive_blob_chunk(config_dir, chunk).map_err(MeshError::Failed)?;
    if !outcome.complete {
        return Ok((false, 0));
    }
    if !outcome.written_targets.is_empty() {
        let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (mut log, needs_save, _) =
            read_or_recover_item_log(config_dir, crate::now_ms()).map_err(MeshError::Failed)?;
        let mut dirty = needs_save;
        for (sid, name, sha256, size) in &outcome.written_targets {
            dirty |= bump_item(
                &mut log,
                &attach_key(sid, name),
                mesh_chat::attachment_digest(sha256, *size),
                None,
            );
        }
        if dirty {
            write_item_log(config_dir, &log).map_err(MeshError::Failed)?;
        }
    }
    Ok((true, outcome.written_targets.len()))
}

/// Move `skills/<name>` into `skills/.archived/` when a peer's tombstone is
/// newer than the local copy. Returns whether it moved.
fn archive_synced_skill(skills_dir: &Path, name: &str, gone_at_ms: u64) -> Result<bool, String> {
    let key = crate::skill::skill_dir_name(name);
    if key.is_empty()
        || key.starts_with('.')
        || key.contains(['/', '\\', '\0'])
        || key.contains("..")
    {
        return Ok(false);
    }
    let dir = skills_dir.join(&key);
    let Ok(meta) = fs::symlink_metadata(&dir) else {
        return Ok(false);
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Ok(false);
    }
    let local_ms = fs::metadata(dir.join("SKILL.md"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    if local_ms > gone_at_ms {
        return Ok(false);
    }
    let archive = crate::skill_curator::archived_dir(skills_dir);
    fs::create_dir_all(&archive).map_err(|e| format!("create archive dir: {e}"))?;
    let mut target = archive.join(&key);
    if target.exists() {
        target = archive.join(format!("{key}-{gone_at_ms}"));
    }
    fs::rename(&dir, &target).map_err(|e| format!("archive skill `{key}`: {e}"))?;
    Ok(true)
}

/// Why a sync run stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeshError {
    /// Private memory is locked on one side; retry once it unlocks.
    Locked(String),
    /// The peer has no encrypted sync for this device (not set up, or an
    /// older pairing); nothing is wrong on this side.
    Unavailable(String),
    /// Peer's `logId` changed or our cursor is ahead of the peer's current log;
    /// requester must transition to a staged snapshot sync from cursor 0.
    ResetRequired(ResetRequired),
    /// Anything else, in words for the Devices page.
    Failed(String),
}

impl std::fmt::Display for MeshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Locked(why) | Self::Unavailable(why) | Self::Failed(why) => f.write_str(why),
            Self::ResetRequired(r) => write!(f, "sync reset required: {}", r.reason),
        }
    }
}

/// A page as a peer answered a pull.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulledPage {
    pub delta: AmrDelta,
    pub next: SyncCursor,
    pub more: bool,
    pub amr_log_id: Option<String>,
    pub items_log_id: Option<String>,
}

/// Receipt returned by a peer after accepting a pushed page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushReceipt {
    /// Content-addressed attachment hashes referenced in the page that the
    /// peer does not yet have locally and expects via [`PeerLink::push_blob_chunk`].
    pub missing_blobs: Vec<String>,
}

/// The wire to one peer. HTTP+E2EE in the app; direct calls in tests.
pub trait PeerLink {
    /// The peer's changes after `since`, about `max_bytes` of JSON at most.
    /// `expected` carries the requester's last-seen `logId`s for the peer's logs.
    fn pull(
        &mut self,
        since: SyncCursor,
        expected: &SyncLogIds,
        max_bytes: usize,
    ) -> Result<PulledPage, MeshError>;
    /// Deliver one page of this device's changes; `Ok` once the peer merged it.
    fn push(&mut self, page: &SyncPage) -> Result<PushReceipt, MeshError>;
    /// Fetch one chunk of an attachment blob starting at `offset`.
    fn pull_blob_chunk(
        &mut self,
        _sha256: &str,
        _offset: u64,
        _max_bytes: usize,
    ) -> Result<BlobChunk, MeshError> {
        Err(MeshError::Unavailable(
            "Peer does not support attachment blob sync.".into(),
        ))
    }
    /// Deliver one chunk of an attachment blob the peer requested.
    fn push_blob_chunk(&mut self, _chunk: &BlobChunk) -> Result<(), MeshError> {
        Err(MeshError::Unavailable(
            "Peer does not support attachment blob sync.".into(),
        ))
    }
}

/// This device, as one side of a sync.
pub struct Replica<'a> {
    pub config_dir: &'a Path,
    pub store: &'a AmrStore,
    /// The id this device has on the peer it syncs with.
    pub device_id: &'a str,
}

/// What one [`sync_with_peer`] run moved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncRun {
    pub pages_pulled: usize,
    pub pages_pushed: usize,
    pub applied: ApplyReport,
    /// Pages were left for the next run (see [`MAX_PAGES_PER_RUN`]).
    pub more_pending: bool,
    /// True when a `logId` mismatch or cursor-ahead reset triggered a snapshot pull.
    pub snapshot_reset: bool,
}

/// Pull the peer's pages after `cursors.pulled` and merge them, fetch any
/// pending content-addressed attachment blobs, then push this device's pages
/// after `cursors.pushed` (uploading any missing blobs before advancing the
/// cursor). `save` runs strictly AFTER each page's data is durably committed.
pub fn sync_with_peer(
    me: &Replica<'_>,
    link: &mut dyn PeerLink,
    cursors: &mut PeerCursors,
    now_ms: u64,
    page_bytes: usize,
    save: &mut dyn FnMut(&PeerCursors, &ApplyReport),
) -> Result<SyncRun, MeshError> {
    let mut run = SyncRun::default();
    let chunk_bytes =
        page_bytes.clamp(mesh_chat::MIN_BLOB_CHUNK_BYTES, mesh_chat::BLOB_CHUNK_BYTES);
    let mut did_reset_pull = false;
    loop {
        if run.pages_pulled == MAX_PAGES_PER_RUN {
            run.more_pending = true;
            break;
        }
        let expected = if cursors.legacy_peer {
            SyncLogIds::default()
        } else {
            SyncLogIds {
                amr: cursors.pulled_amr_log_id.clone(),
                items: cursors.pulled_items_log_id.clone(),
            }
        };
        let page = match link.pull(cursors.pulled, &expected, page_bytes) {
            Ok(p) => p,
            Err(MeshError::ResetRequired(reset)) => {
                if did_reset_pull {
                    return Err(MeshError::Failed(format!(
                        "Peer sync log reset repeatedly: {}",
                        reset.reason
                    )));
                }
                did_reset_pull = true;
                run.snapshot_reset = true;
                // Discard incomplete page progress from this run and snapshot from 0.
                if reset.reset_amr {
                    cursors.pulled.amr = 0;
                }
                if reset.reset_items {
                    cursors.pulled.items = 0;
                }
                if reset.amr_log_id.is_some() {
                    cursors.pulled_amr_log_id = reset.amr_log_id;
                }
                if reset.items_log_id.is_some() {
                    cursors.pulled_items_log_id = reset.items_log_id;
                }
                cursors.legacy_peer = false;
                cursors.snapshot_in_progress = true;
                save(cursors, &ApplyReport::default());
                continue;
            }
            Err(e) => return Err(e),
        };
        let peer_amr = page
            .amr_log_id
            .clone()
            .or_else(|| page.delta.amr_log_id.clone());
        let peer_items = page
            .items_log_id
            .clone()
            .or_else(|| page.delta.items_log_id.clone());
        if peer_amr.is_none() && peer_items.is_none() {
            // Legacy peer: keep legacy mode and never trigger an infinite reset loop.
            cursors.legacy_peer = true;
        } else {
            let amr_changed = (peer_amr.is_some()
                && cursors.pulled_amr_log_id.is_some()
                && cursors.pulled_amr_log_id != peer_amr)
                || (peer_amr.is_some()
                    && cursors.pulled_amr_log_id.is_none()
                    && cursors.pulled.amr > 0);
            let items_changed = (peer_items.is_some()
                && cursors.pulled_items_log_id.is_some()
                && cursors.pulled_items_log_id != peer_items)
                || (peer_items.is_some()
                    && cursors.pulled_items_log_id.is_none()
                    && cursors.pulled.items > 0);
            if (amr_changed || items_changed) && !did_reset_pull {
                did_reset_pull = true;
                run.snapshot_reset = true;
                if amr_changed {
                    cursors.pulled.amr = 0;
                }
                if items_changed {
                    cursors.pulled.items = 0;
                }
                cursors.pulled_amr_log_id = peer_amr;
                cursors.pulled_items_log_id = peer_items;
                cursors.legacy_peer = false;
                cursors.snapshot_in_progress = true;
                save(cursors, &ApplyReport::default());
                continue;
            }
            if peer_amr.is_some() {
                cursors.pulled_amr_log_id = peer_amr;
            }
            if peer_items.is_some() {
                cursors.pulled_items_log_id = peer_items;
            }
            cursors.legacy_peer = false;
        }
        // Apply page data durably FIRST; persist cursor strictly AFTER.
        let report = apply_page(me.store, me.config_dir, &page.delta, now_ms)?;
        run.pages_pulled += 1;
        cursors.pulled = page.next;
        if !page.more {
            cursors.snapshot_in_progress = false;
        }
        save(cursors, &report);
        merge_report(&mut run.applied, report);
        if !page.more {
            break;
        }
    }
    // Once a healthy peer pull finishes without pending pages, settle recovery
    // (unless repeated rebuild failure paused sync in PausedError).
    if !run.more_pending {
        let rec_status = sync_recovery::load_recovery_status(me.config_dir);
        if matches!(
            rec_status.phase,
            RecoveryPhase::Recovering | RecoveryPhase::Resyncing
        ) {
            sync_recovery::mark_recovery_settled(me.config_dir);
        }
    }
    for sha256 in mesh_chat::pending_blob_hashes(me.config_dir) {
        let mut offset = mesh_chat::partial_blob_len(me.config_dir, &sha256);
        loop {
            match link.pull_blob_chunk(&sha256, offset, chunk_bytes) {
                Ok(chunk) => {
                    let raw_len = base64::engine::general_purpose::STANDARD
                        .decode(chunk.data_b64.trim())
                        .map_err(|_| MeshError::Failed("invalid blob chunk base64".into()))?
                        .len() as u64;
                    let (complete, written) = apply_blob_chunk(me.config_dir, &chunk)?;
                    if complete {
                        run.applied.attachments_applied += written;
                        break;
                    }
                    if raw_len == 0 {
                        return Err(MeshError::Failed(
                            "peer returned empty incomplete blob chunk".into(),
                        ));
                    }
                    offset = chunk.offset.saturating_add(raw_len);
                }
                Err(MeshError::Unavailable(_)) => break,
                Err(e) => return Err(e),
            }
        }
    }
    // Check if either local log was reset since we last pushed to this peer.
    let local_state = current_log_state(me.store, me.config_dir, now_ms)?;
    let mut push_snapshot = false;
    if (cursors.pushed_amr_log_id.is_some()
        && cursors.pushed_amr_log_id.as_deref() != Some(local_state.amr_log_id.as_str()))
        || cursors.pushed.amr > local_state.amr_cursor
    {
        cursors.pushed.amr = 0;
        push_snapshot = true;
    }
    if (cursors.pushed_items_log_id.is_some()
        && cursors.pushed_items_log_id.as_deref() != Some(local_state.items_log_id.as_str()))
        || cursors.pushed.items > local_state.items_cursor
    {
        cursors.pushed.items = 0;
        push_snapshot = true;
    }
    cursors.pushed_amr_log_id = Some(local_state.amr_log_id);
    cursors.pushed_items_log_id = Some(local_state.items_log_id);

    let mut pushed = 0usize;
    loop {
        if pushed == MAX_PAGES_PER_RUN {
            run.more_pending = true;
            break;
        }
        let mut page = export_page(
            me.store,
            me.config_dir,
            cursors.pushed,
            me.device_id,
            now_ms,
            page_bytes,
        )?;
        page.delta.snapshot = push_snapshot;
        // Recheck immediately before push: if any included chat became
        // excluded since export started, strip those records.
        strip_excluded_from_page(me.config_dir, &mut page);
        if page.delta.is_empty() {
            cursors.pushed = page.next;
            save(cursors, &ApplyReport::default());
            break;
        }
        let receipt = link.push(&page)?;
        for sha256 in receipt.missing_blobs {
            let mut offset = 0u64;
            let mut unavailable = false;
            while let Some(chunk) =
                mesh_chat::read_local_blob_chunk(me.config_dir, &sha256, offset, chunk_bytes)
                    .map_err(MeshError::Failed)?
            {
                let raw_len = base64::engine::general_purpose::STANDARD
                    .decode(chunk.data_b64.trim())
                    .map_err(|_| MeshError::Failed("invalid local blob chunk".into()))?
                    .len() as u64;
                let total = chunk.total_size;
                match link.push_blob_chunk(&chunk) {
                    Ok(()) => {
                        offset = offset.saturating_add(raw_len);
                        if offset >= total || raw_len == 0 {
                            break;
                        }
                    }
                    Err(MeshError::Unavailable(_)) => {
                        unavailable = true;
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if unavailable {
                break;
            }
        }
        pushed += 1;
        cursors.pushed = page.next;
        save(cursors, &ApplyReport::default());
        if !page.more {
            break;
        }
    }
    run.pages_pushed = pushed;
    Ok(run)
}

/// Drop chat/attachment records that the current policy excludes from a page
/// that was already built (preference may have changed mid-run).
fn strip_excluded_from_page(config_dir: &Path, page: &mut SyncPage) {
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    page.delta.chats.retain(|c| {
        crate::chat_sync_policy::chat_sync_allowed(&policy, &c.id)
            && c.header
                .as_ref()
                .is_none_or(|h| crate::chat_sync_policy::chat_sync_allowed(&policy, &h.id))
    });
    page.delta
        .attachments
        .retain(|a| crate::chat_sync_policy::chat_sync_allowed(&policy, &a.session_id));
}

fn merge_report(total: &mut ApplyReport, page: ApplyReport) {
    total.memory.added += page.memory.added;
    total.memory.updated += page.memory.updated;
    total.memory.tombstoned += page.memory.tombstoned;
    total.memory.paused_updated += page.memory.paused_updated;
    total.memory.edges_added += page.memory.edges_added;
    total.memory.skipped_locked += page.memory.skipped_locked;
    total.skills_applied += page.skills_applied;
    total.skills_archived += page.skills_archived;
    total.prefs_applied += page.prefs_applied;
    total.chats_applied += page.chats_applied;
    total.chats_deleted += page.chats_deleted;
    total.attachments_applied += page.attachments_applied;
    total.attachments_deleted += page.attachments_deleted;
    for name in page.quarantined_skills {
        push_unique(&mut total.quarantined_skills, name);
    }
    for sha in page.missing_blobs {
        push_unique(&mut total.missing_blobs, sha);
    }
}

#[cfg(test)]
#[path = "mesh_sync_tests.rs"]
mod tests;
