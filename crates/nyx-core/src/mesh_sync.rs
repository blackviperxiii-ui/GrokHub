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

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::amr::{AmrError, AmrStore};
use crate::hub_sync::{
    AmrDelta, AmrMergeSummary, AttachmentSyncRecord, BlobChunk, CausalOrder, ChatSyncMessage,
    ChatSyncRecord, CollectionSyncRecord, EditableItemRecord, MemoryDocSyncRecord,
    ResetRequired, SkillSyncRecord, SyncCaps, SyncConflictCopy, SyncHlc, SyncLogIds,
    SyncPrefEntry, VersionVector, CAP_MEMORY_DOCS,
};
use crate::mesh_chat::{self, ChatApplyOutcome, ParsedChat};
use crate::mesh_docs;
use crate::mesh_collections::{self, SyncCategory as CollectionCategory};
use crate::sync_recovery::{self, RecoveryPhase};

/// Legacy item-log file (migrated to SQLite on first open).
pub const ITEMS_FILE: &str = "mesh-sync-items.json";
/// Compact WAL SQLite item log.
pub const ITEMS_SQLITE_FILE: &str = "mesh-sync-items.sqlite";

/// Per-peer flag: sender is mid expired-cursor snapshot export (`more` still true).
const EXPIRED_EXPORT_FILE: &str = "mesh-sync-expired-export.json";
/// Accumulated skill/chat ids seen while receiving an expired snapshot.
const EXPIRED_IMPORT_FILE: &str = "mesh-sync-expired-import.json";
/// Per-peer delivery and category backfill progress.
const PEER_STATE_FILE: &str = "mesh-sync-peer-state.json";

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


/// Capabilities negotiated between paired mesh peers (orthogonal to [`SyncCaps`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerCapabilities {
    #[serde(default)]
    pub memory_docs: bool,
}

impl PeerCapabilities {
    /// Local capabilities advertised by this build.
    pub const fn local() -> Self {
        Self { memory_docs: true }
    }

    pub fn from_list(caps: &[String]) -> Self {
        Self {
            memory_docs: caps.iter().any(|c| c.trim() == CAP_MEMORY_DOCS),
        }
    }

    pub fn from_csv(csv: &str) -> Self {
        Self {
            memory_docs: csv.split(',').any(|c| c.trim() == CAP_MEMORY_DOCS),
        }
    }

    pub fn to_list(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.memory_docs {
            out.push(CAP_MEMORY_DOCS);
        }
        out
    }

    pub fn to_csv(self) -> String {
        self.to_list().join(",")
    }
}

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
    /// True once a baseline of SOUL.md/USER.md has been sent to a peer
    /// that advertised [`CAP_MEMORY_DOCS`].
    #[serde(default)]
    pub memory_docs_baseline_sent: bool,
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

/// Read this device's current AMR + item log cursors and generation UUIDs.
pub fn local_log_state(store: &AmrStore, config_dir: &Path) -> Result<LocalLogState, MeshError> {
    let (amr_cursor, amr_log_id) = store.sync_cursor_and_log_id().map_err(amr_err)?;
    let log = read_item_log(config_dir).map_err(MeshError::Failed)?;
    Ok(LocalLogState {
        amr_cursor,
        amr_log_id,
        items_cursor: log.cursor,
        items_log_id: log.log_id,
    })
}

/// Mint a fresh item-log generation UUID (forces peers into a snapshot reset).
pub fn rotate_item_log_id(config_dir: &Path) -> Result<String, String> {
    crate::mesh_item_log::rotate_item_log_id(config_dir)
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
    ChatState,
    EditableDoc,
    /// SOUL.md / USER.md (mesh_docs). Shares doc: prefix with EditableDoc.
    MemoryDoc,
    ConflictCopy,
    WorkCard,
    OpenLoop,
    ChatPin,
    NotificationState,
    PrintLab,
    LearningBelief,
    LearningHabit,
    Routine,
    Automation,
}

impl ItemKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Skill => "skill:",
            Self::Pref => "pref:",
            Self::Chat => "chat:",
            Self::ChatMsg => "chatmsg:",
            Self::Attachment => "attach:",
            Self::ChatState => "chatstate:",
            Self::EditableDoc => "doc:",
            Self::MemoryDoc => "doc:",
            Self::ConflictCopy => "conflict:",
            Self::WorkCard => "work:",
            Self::OpenLoop => "loop:",
            Self::ChatPin => "chatpin:",
            Self::NotificationState => "notice:",
            Self::PrintLab => "print:",
            Self::LearningBelief => "learnbelief:",
            Self::LearningHabit => "learnhabit:",
            Self::Routine => "routine:",
            Self::Automation => "automation:",
        }
    }

    fn key(self, name: &str) -> String {
        format!("{}{name}", self.prefix())
    }

    pub(crate) fn parse(key: &str) -> Option<(Self, &str)> {
        if let Some(rest) = key.strip_prefix("doc:") {
            if mesh_docs::is_allowed_memory_doc(rest) {
                return Some((Self::MemoryDoc, rest));
            }
        }

        // Longer / more specific prefixes first where needed.
        [
            Self::LearningBelief,
            Self::LearningHabit,
            Self::NotificationState,
            Self::ChatState,
            Self::ChatPin,
            Self::ChatMsg,
            Self::Attachment,
            Self::WorkCard,
            Self::OpenLoop,
            Self::PrintLab,
            Self::Routine,
            Self::Automation,
            Self::Skill,
            Self::Pref,
            Self::Chat,
            Self::EditableDoc,
            Self::MemoryDoc,
            Self::ConflictCopy,
        ]
        .into_iter()
        .find_map(|kind| key.strip_prefix(kind.prefix()).map(|name| (kind, name)))
    }

    fn is_collection(self) -> bool {
        matches!(
            self,
            Self::WorkCard
                | Self::OpenLoop
                | Self::ChatPin
                | Self::NotificationState
                | Self::PrintLab
                | Self::LearningBelief
                | Self::LearningHabit
                | Self::Routine
                | Self::Automation
        )
    }
}

fn chat_msg_key(session_id: &str, msg_id: &str) -> String {
    format!("{}{session_id}/{msg_id}", ItemKind::ChatMsg.prefix())
}

fn attach_key(session_id: &str, name: &str) -> String {
    format!("{}{session_id}/{name}", ItemKind::Attachment.prefix())
}

fn editable_doc_key(kind: &str, item_id: &str) -> String {
    format!("{}{kind}/{item_id}", ItemKind::EditableDoc.prefix())
}

fn editable_doc_category(kind: &str) -> crate::sync_settings::SyncCategory {
    match kind {
        "workboard_card" => crate::sync_settings::SyncCategory::Workboard,
        "routine" => crate::sync_settings::SyncCategory::Routines,
        _ => crate::sync_settings::SyncCategory::Memory,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemMeta {
    rev: u64,
    digest: String,
    /// When an item was deleted/archived (its tombstone), else `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gone_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin_node: Option<String>,
    #[serde(default)]
    origin_rev: u64,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    held_by: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gone_hlc: Option<crate::sync_clock::Hlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edit_hlc: Option<crate::sync_clock::Hlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vv: Option<VersionVector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution_for: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemLog {
    /// Persistent random UUID identifying this log generation (Sync 01).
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
    /// Per-category resume generation already bumped into this log (one-time).
    #[serde(default)]
    applied_category_resume_generations: BTreeMap<String, u64>,
}

/// The current body of every live item, keyed like the item log.
struct LiveItems {
    skills: BTreeMap<String, SkillSyncRecord>,
    prefs: BTreeMap<String, SyncPrefEntry>,
    chats: BTreeMap<String, ParsedChat>,
    chat_msgs: BTreeMap<String, (String, ChatSyncMessage)>,
    attachments: BTreeMap<String, AttachmentSyncRecord>,
    chat_states: BTreeMap<String, crate::hub_sync::ChatStateRecord>,
    gone_prefs: BTreeMap<String, crate::hub_sync::GonePref>,
    editable_docs: BTreeMap<String, EditableItemRecord>,
    conflict_copies: BTreeMap<String, SyncConflictCopy>,
    collections: BTreeMap<String, CollectionSyncRecord>,
    memory_docs: BTreeMap<String, MemoryDocSyncRecord>,
}

static ITEM_LOG_LOCK: Mutex<()> = Mutex::new(());

fn skills_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("skills")
}

fn read_item_log(config_dir: &Path) -> Result<ItemLog, String> {
    crate::mesh_item_log::read_item_log(config_dir).map(|log| ItemLog {
        log_id: log.log_id,
        cursor: log.cursor,
        items: log
            .items
            .into_iter()
            .map(|(k, m)| {
                (
                    k,
                    ItemMeta {
                        rev: m.rev,
                        digest: m.digest,
                        gone_at_ms: m.gone_at_ms,
                        origin_node: m.origin_node,
                        origin_rev: m.origin_rev,
                        held_by: m.held_by,
                        gone_hlc: m.gone_hlc,
                        edit_hlc: m.edit_hlc,
                        vv: m.vv,
                        resolution_for: m.resolution_for,
                    },
                )
            })
            .collect(),
        applied_sync_resume_generation: log.applied_sync_resume_generation,
        applied_chat_resume_generations: log.applied_chat_resume_generations,
        applied_category_resume_generations: log.applied_category_resume_generations,
    })
}

fn write_item_log(config_dir: &Path, log: &ItemLog) -> Result<(), String> {
    let converted = crate::mesh_item_log::ItemLog {
        log_id: log.log_id.clone(),
        cursor: log.cursor,
        items: log
            .items
            .iter()
            .map(|(k, m)| {
                (
                    k.clone(),
                    crate::mesh_item_log::ItemMeta {
                        rev: m.rev,
                        digest: m.digest.clone(),
                        gone_at_ms: m.gone_at_ms,
                        origin_node: m.origin_node.clone(),
                        origin_rev: m.origin_rev,
                        held_by: m.held_by.clone(),
                        gone_hlc: m.gone_hlc.clone(),
                        edit_hlc: m.edit_hlc.clone(),
                        vv: m.vv.clone(),
                        resolution_for: m.resolution_for.clone(),
                    },
                )
            })
            .collect(),
        applied_sync_resume_generation: log.applied_sync_resume_generation,
        applied_chat_resume_generations: log.applied_chat_resume_generations.clone(),
        applied_category_resume_generations: log.applied_category_resume_generations.clone(),
    };
    crate::mesh_item_log::write_item_log(config_dir, &converted)
}

fn digest(parts: &[&[u8]]) -> String {
    mesh_chat::digest_parts(parts)
}

fn bump_item_for(
    log: &mut ItemLog,
    key: &str,
    digest: String,
    gone_at_ms: Option<u64>,
    node_id: &str,
) -> bool {
    let prev = log.items.get(key).cloned();
    let unchanged = prev
        .as_ref()
        .is_some_and(|m| m.digest == digest && m.gone_at_ms.is_some() == gone_at_ms.is_some());
    if unchanged {
        return false;
    }
    log.cursor = log.cursor.saturating_add(1);
    let rev = log.cursor;
    let mut vv = prev.as_ref().and_then(|m| m.vv.clone()).unwrap_or_default();
    let nid = if node_id.trim().is_empty() {
        "local"
    } else {
        node_id.trim()
    };
    vv.bump(nid);
    log.items.insert(
        key.to_string(),
        ItemMeta {
            rev,
            digest,
            gone_at_ms,
            origin_node: None,
            origin_rev: rev,
            held_by: BTreeSet::new(),
            gone_hlc: gone_at_ms.map(|ms| crate::sync_clock::Hlc::from_ms(ms, nid)),
            edit_hlc: gone_at_ms
                .is_none()
                .then(|| crate::sync_clock::Hlc::from_ms(crate::now_ms(), nid)),
            vv: Some(vv),
            resolution_for: prev.as_ref().and_then(|m| m.resolution_for.clone()),
        },
    );
    true
}

fn bump_item(log: &mut ItemLog, key: &str, digest: String, gone_at_ms: Option<u64>) -> bool {
    bump_item_for(log, key, digest, gone_at_ms, "local")
}

/// Bump the item log after resolving a conflict so the resolution and active
/// item propagate to peers and clear conflict badges everywhere.
pub fn bump_conflict_resolution(
    config_dir: &Path,
    conflict_id: &str,
    kind: &str,
    item_id: &str,
    hlc: SyncHlc,
    vv: VersionVector,
    now_ms: u64,
) {
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut log) = read_item_log(config_dir) else {
        return;
    };
    log.cursor = log.cursor.saturating_add(1);
    let crev = log.cursor;
    log.items.insert(
        ItemKind::ConflictCopy.key(conflict_id),
        ItemMeta {
            rev: crev,
            digest: format!("resolved:{conflict_id}:{}", hlc.physical_ms),
            edit_hlc: Some(crate::sync_clock::Hlc::from(&hlc)),
            vv: Some(vv.clone()),
            resolution_for: Some(conflict_id.to_string()),
            ..ItemMeta::default()
        },
    );
    let item_key = match kind {
        "skill" => Some(ItemKind::Skill.key(item_id)),
        "memory_doc" | "workboard_card" | "routine" => Some(editable_doc_key(kind, item_id)),
        _ => None,
    };
    if let Some(ikey) = item_key {
        log.cursor = log.cursor.saturating_add(1);
        let irev = log.cursor;
        let prev = log.items.get(&ikey).cloned().unwrap_or_default();
        log.items.insert(
            ikey,
            ItemMeta {
                rev: irev,
                digest: format!("{}:resolved:{now_ms}", prev.digest),
                edit_hlc: Some(crate::sync_clock::Hlc::from(&hlc)),
                vv: Some(vv),
                resolution_for: Some(conflict_id.to_string()),
                ..ItemMeta::default()
            },
        );
    }
    let _ = write_item_log(config_dir, &log);
}

/// Count unpushed item-log entries eligible for `peer_id` after `since_items`.
pub fn count_pending_items_for(config_dir: &Path, peer_id: &str, since_items: u64) -> usize {
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let now_ms = crate::now_ms();
    let device_id = mesh_collections::local_hub_device_id(config_dir).unwrap_or_default();
    let Ok((log, _)) = refresh_items(config_dir, &device_id, now_ms) else {
        return 0;
    };
    let peer = if peer_id.trim().is_empty() {
        None
    } else {
        Some(peer_id.trim())
    };
    log.items
        .iter()
        .filter(|(key, meta)| {
            if meta.rev <= since_items || skip_echo(meta, peer) {
                return false;
            }
            if let Some(sid) = excluded_session_for_key(key) {
                if !crate::chat_sync_policy::chat_sync_allowed(&policy, sid) {
                    return false;
                }
            }
            match ItemKind::parse(key) {
                Some((ItemKind::Skill, _)) => settings.categories.skills,
                Some((ItemKind::Pref, name)) => {
                    if name == "personalLocations" {
                        settings.categories.saved_locations
                    } else {
                        settings.categories.preferences
                    }
                }
                Some((ItemKind::Chat | ItemKind::ChatMsg | ItemKind::ChatState, _)) => {
                    settings.categories.chats
                }
                Some((ItemKind::Attachment, _)) => {
                    settings.categories.chats && settings.categories.attachments
                }
                Some((ItemKind::EditableDoc, rest)) => {
                    let kind = rest.split_once('/').map(|(k, _)| k).unwrap_or("memory_doc");
                    settings.categories.is_enabled(editable_doc_category(kind))
                }
                Some((ItemKind::MemoryDoc, _)) => settings.categories.memory,
                Some((ItemKind::ConflictCopy, _)) => true,
                Some((
                    kind @ (ItemKind::WorkCard
                    | ItemKind::OpenLoop
                    | ItemKind::ChatPin
                    | ItemKind::NotificationState
                    | ItemKind::PrintLab
                    | ItemKind::LearningBelief
                    | ItemKind::LearningHabit
                    | ItemKind::Routine
                    | ItemKind::Automation),
                    _,
                )) => {
                    let token = kind.prefix().trim_end_matches(':');
                    mesh_collections::category_for_kind_token(token)
                        .map(|c| mesh_collections::category_enabled(config_dir, c))
                        .unwrap_or(false)
                }
                None => false,
            }
        })
        .count()
}

fn mark_from_peer(log: &mut ItemLog, key: &str, peer: &str) {
    if peer.is_empty() {
        return;
    }
    if let Some(meta) = log.items.get_mut(key) {
        meta.origin_node = Some(peer.to_string());
        meta.held_by.insert(peer.to_string());
    }
}

fn page_item_keys(delta: &AmrDelta) -> Vec<String> {
    let mut keys = Vec::new();
    keys.extend(delta.skills.iter().map(|r| ItemKind::Skill.key(&r.name)));
    keys.extend(delta.prefs.iter().map(|r| ItemKind::Pref.key(&r.key)));
    keys.extend(delta.chats.iter().map(|r| ItemKind::Chat.key(&r.id)));
    keys.extend(
        delta
            .chat_states
            .iter()
            .map(|r| ItemKind::ChatState.key(&r.id)),
    );
    keys.extend(
        delta
            .attachments
            .iter()
            .map(|r| attach_key(&r.session_id, &r.name)),
    );
    keys.extend(
        delta
            .editable_items
            .iter()
            .map(|r| editable_doc_key(&r.kind, &r.item_id)),
    );
    keys.extend(
        delta
            .conflict_copies
            .iter()
            .map(|r| ItemKind::ConflictCopy.key(&r.conflict_id)),
    );
    keys.extend(
        delta
            .collections
            .iter()
            .map(|r| format!("{}:{}", r.kind, r.id)),
    );
    keys
}

/// Mark delivered items as held by `peer`. An item changed after the page
/// was built (rev past `through`) stays unmarked so the change still goes out.
fn mark_delivered(config_dir: &Path, keys: &[String], through: u64, peer: &str) {
    if peer.is_empty() || keys.is_empty() {
        return;
    }
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut log) = read_item_log(config_dir) else {
        return;
    };
    let mut dirty = false;
    for key in keys {
        if let Some(meta) = log.items.get_mut(key)
            && meta.rev <= through
        {
            dirty |= meta.held_by.insert(peer.to_string());
        }
    }
    if dirty {
        let _ = write_item_log(config_dir, &log);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PeerState {
    /// While a full resend from cursor 0 is under way, earlier delivery marks
    /// up to this rev are ignored.
    resend_through: u64,
    /// The last page served to this peer, not yet known to have arrived.
    served: Option<ServedPage>,
    /// This device's resume generation already replayed with the peer.
    local_resume: u64,
    /// The peer's resume generation already replayed.
    peer_resume: u64,
    /// Where the last finished pull from this peer stopped.
    pulled_items: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ServedPage {
    from: u64,
    through: u64,
    keys: Vec<String>,
}

static PEER_STATE_LOCK: Mutex<()> = Mutex::new(());

fn read_peer_states(config_dir: &Path) -> BTreeMap<String, PeerState> {
    fs::read_to_string(config_dir.join(PEER_STATE_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn peer_state(config_dir: &Path, peer: &str) -> PeerState {
    read_peer_states(config_dir)
        .remove(peer)
        .unwrap_or_default()
}

fn update_peer_state(config_dir: &Path, peer: &str, change: impl FnOnce(&mut PeerState)) {
    let _guard = PEER_STATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut states = read_peer_states(config_dir);
    let before = states.get(peer).cloned().unwrap_or_default();
    let mut after = before.clone();
    change(&mut after);
    if after == before {
        return;
    }
    if after == PeerState::default() {
        states.remove(peer);
    } else {
        states.insert(peer.to_string(), after);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&states) {
        let _ = crate::work_file::write_private_atomic(&config_dir.join(PEER_STATE_FILE), &bytes);
    }
}

/// Record that `page` was served to `peer` in answer to a pull from `since`.
/// The page served before it counts as delivered only when `since` has
/// reached its end; asking again from the same cursor serves it again.
pub fn note_served_page(config_dir: &Path, peer: &str, since: SyncCursor, page: &SyncPage) {
    if peer.is_empty() {
        return;
    }
    let keys = page_item_keys(&page.delta);
    let mut confirmed = None;
    update_peer_state(config_dir, peer, |state| {
        if let Some(prev) = state.served.take()
            && since.items > prev.from
            && since.items >= prev.through
        {
            confirmed = Some(prev);
        }
        if !keys.is_empty() {
            state.served = Some(ServedPage {
                from: since.items,
                through: page.next.items,
                keys,
            });
        }
    });
    if let Some(prev) = confirmed {
        mark_delivered(config_dir, &prev.keys, prev.through, peer);
    }
}

/// The rev through which earlier delivery marks for `peer` are ignored.
fn resend_through(config_dir: &Path, log: &ItemLog, peer: &str, since_items: u64) -> u64 {
    let through = if since_items == 0 {
        let stale = log.items.values().any(|m| resent(m, peer, log.cursor));
        if stale {
            log.cursor
        } else {
            0
        }
    } else {
        let stored = peer_state(config_dir, peer).resend_through;
        if since_items < stored {
            stored
        } else {
            0
        }
    };
    update_peer_state(config_dir, peer, |state| state.resend_through = through);
    through
}

/// Whether a full resend ignores this delivery mark. Items that came from
/// `peer` itself stay suppressed.
fn resent(meta: &ItemMeta, peer: &str, through: u64) -> bool {
    meta.rev <= through && meta.held_by.contains(peer) && meta.origin_node.as_deref() != Some(peer)
}

fn skip_echo(meta: &ItemMeta, for_peer: Option<&str>) -> bool {
    for_peer.is_some_and(|p| meta.held_by.contains(p))
}

/// Session id for a chat / chat-msg / attachment item-log key, if any.
fn excluded_session_for_key(key: &str) -> Option<&str> {
    match ItemKind::parse(key) {
        Some((ItemKind::Chat, id)) => Some(id),
        Some((ItemKind::ChatPin, id)) => Some(id),
        Some((ItemKind::ChatMsg, rest)) => rest.split_once('/').map(|(sid, _)| sid),
        Some((ItemKind::Attachment, rel)) => rel.split_once('/').map(|(sid, _)| sid),
        _ => None,
    }
}

fn scan_editable_docs(config_dir: &Path, now_ms: u64) -> BTreeMap<String, EditableItemRecord> {
    let mut out = BTreeMap::new();
    // memory/SOUL.md and memory/USER.md
    for name in ["SOUL.md", "USER.md"] {
        let p = config_dir.join("memory").join(name);
        if let Ok(body) = fs::read_to_string(&p) {
            let hash = crate::sync_conflicts::body_hash(&body);
            let mtime = file_mtime_ms(&p);
            out.insert(
                editable_doc_key("memory_doc", name),
                EditableItemRecord {
                    kind: "memory_doc".into(),
                    item_id: name.into(),
                    title: name.into(),
                    body,
                    content_hash: hash,
                    updated_ms: if mtime > 0 { mtime } else { now_ms },
                    hlc: None,
                    vv: None,
                    resolution_for: None,
                    deleted: false,
                    deleted_at_ms: 0,
                },
            );
        }
    }
    // workboard.json cards
    let wb_path = config_dir.join("workboard.json");
    if let Ok(raw) = fs::read_to_string(&wb_path)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(items) = val.get("items").and_then(|v| v.as_array())
    {
        for card in items {
            let Some(id) = card
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let title = card
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_string();
            let updated_ms = card
                .get("updatedAt")
                .or_else(|| card.get("createdAt"))
                .and_then(|v| v.as_u64())
                .unwrap_or_else(|| file_mtime_ms(&wb_path).max(1));
            let body = serde_json::to_string_pretty(card).unwrap_or_default();
            let hash = crate::sync_conflicts::body_hash(&body);
            out.insert(
                editable_doc_key("workboard_card", id),
                EditableItemRecord {
                    kind: "workboard_card".into(),
                    item_id: id.into(),
                    title,
                    body,
                    content_hash: hash,
                    updated_ms,
                    hlc: None,
                    vv: None,
                    resolution_for: None,
                    deleted: false,
                    deleted_at_ms: 0,
                },
            );
        }
    }
    // routines/<name>/routine.json
    let rdir = crate::routine::routines_dir(config_dir);
    if let Ok(entries) = fs::read_dir(&rdir) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name.starts_with('.') || !entry.path().is_dir() {
                continue;
            }
            let rpath = entry.path().join(crate::routine::FILE);
            if let Ok(body) = fs::read_to_string(&rpath) {
                let hash = crate::sync_conflicts::body_hash(&body);
                let mtime = file_mtime_ms(&rpath);
                out.insert(
                    editable_doc_key("routine", &name),
                    EditableItemRecord {
                        kind: "routine".into(),
                        item_id: name.clone(),
                        title: name,
                        body,
                        content_hash: hash,
                        updated_ms: if mtime > 0 { mtime } else { now_ms },
                        hlc: None,
                        vv: None,
                        resolution_for: None,
                        deleted: false,
                        deleted_at_ms: 0,
                    },
                );
            }
        }
    }
    out
}

fn write_editable_doc(config_dir: &Path, rec: &EditableItemRecord) -> Result<(), String> {
    match rec.kind.as_str() {
        "memory_doc" => {
            if !matches!(rec.item_id.as_str(), "SOUL.md" | "USER.md") {
                return Ok(());
            }
            let dir = config_dir.join("memory");
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            crate::work_file::write_private_atomic(&dir.join(&rec.item_id), rec.body.as_bytes())
        }
        "workboard_card" => {
            if rec.item_id.trim().is_empty() || rec.item_id.contains(['/', '\\', '\0']) {
                return Ok(());
            }
            let path = config_dir.join("workboard.json");
            let mut doc: serde_json::Value = fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| serde_json::json!({ "items": [] }));
            let card: serde_json::Value =
                serde_json::from_str(&rec.body).map_err(|e| format!("workboard card: {e}"))?;
            let list = doc
                .as_object_mut()
                .ok_or_else(|| "workboard.json must be an object".to_string())?
                .entry("items")
                .or_insert_with(|| serde_json::json!([]))
                .as_array_mut()
                .ok_or_else(|| "workboard.json items must be an array".to_string())?;
            if let Some(slot) = list
                .iter_mut()
                .find(|c| c.get("id").and_then(|v| v.as_str()) == Some(rec.item_id.as_str()))
            {
                *slot = card;
            } else {
                list.push(card);
            }
            let text = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
            crate::work_file::write_private_atomic(&path, &text)
        }
        "routine" => {
            if rec.item_id.trim().is_empty()
                || rec.item_id.starts_with('.')
                || rec.item_id.contains(['/', '\\', '\0'])
                || rec.item_id.contains("..")
            {
                return Ok(());
            }
            let dir = crate::routine::routines_dir(config_dir).join(&rec.item_id);
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            crate::work_file::write_private_atomic(
                &dir.join(crate::routine::FILE),
                rec.body.as_bytes(),
            )
        }
        _ => Ok(()),
    }
}

fn memory_doc_digest(rec: &MemoryDocSyncRecord) -> String {
    let del: &[u8] = if rec.deleted { b"gone" } else { b"live" };
    let def: &[u8] = if rec.is_default { b"def" } else { b"custom" };
    digest(&[
        b"doc",
        rec.name.as_bytes(),
        rec.content_hash.as_bytes(),
        del,
        def,
        &rec.deleted_at_ms.to_le_bytes(),
    ])
}

/// Explicitly delete `SOUL.md` or `USER.md`, persist a tombstone HLC, and bump
/// the item log so the deletion propagates across paired devices.
pub fn tombstone_memory_doc_and_log(
    config_dir: &Path,
    name: &str,
    device_id: &str,
    now_ms: u64,
) -> Result<(), String> {
    let rec = mesh_docs::tombstone_memory_doc(config_dir, name, device_id, now_ms)?;
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut log = read_item_log(config_dir)?;
    let key = ItemKind::MemoryDoc.key(&rec.name);
    if bump_item(&mut log, &key, memory_doc_digest(&rec), Some(now_ms)) {
        write_item_log(config_dir, &log)?;
    }
    Ok(())
}

/// [`ITEM_LOG_LOCK`]. Never hold the policy gate across network I/O.
fn refresh_items(
    config_dir: &Path,
    device_id: &str,
    now_ms: u64,
) -> Result<(ItemLog, LiveItems), String> {
    let policy = crate::chat_sync_policy::load_policy(config_dir);
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    let node_id = crate::sync_clock::local_vv_node_id(config_dir, "");
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut log = read_item_log(config_dir)?;
    let skills_dir = skills_dir(config_dir);
    let mut live = LiveItems {
        skills: BTreeMap::new(),
        prefs: BTreeMap::new(),
        chats: BTreeMap::new(),
        chat_msgs: BTreeMap::new(),
        attachments: BTreeMap::new(),
        chat_states: BTreeMap::new(),
        gone_prefs: BTreeMap::new(),
        editable_docs: BTreeMap::new(),
        conflict_copies: BTreeMap::new(),
        collections: BTreeMap::new(),
        memory_docs: BTreeMap::new(),
    };
    if settings.categories.skills {
        for rec in crate::skill::export_sync_skills(&skills_dir) {
            live.skills.insert(ItemKind::Skill.key(&rec.name), rec);
        }
    }
    if settings.categories.preferences || settings.categories.saved_locations {
        // Scan without stamping: sync_with_peer refreshes before pull/apply, and a
        // fresh local HLC would beat an equal-time inbound edit. Wire export stamps
        // via `export_safe_app_prefs` inside `export_page_for` when building a page.
        for entry in crate::app_json::scan_safe_app_prefs(config_dir, now_ms)? {
            live.prefs.insert(ItemKind::Pref.key(&entry.key), entry);
        }
        for gone in crate::app_json::export_gone_prefs(config_dir) {
            live.gone_prefs.insert(format!("gone:{}", gone.key), gone);
        }
    }
    if settings.categories.chats {
        for rec in crate::chat_state::export_chat_states(config_dir, now_ms, &node_id) {
            live.chat_states
                .insert(ItemKind::ChatState.key(&rec.id), rec);
        }
    }
    // Excluded or disabled-category chats stay in `present_*` so stopping sync
    // never tombstones peers. Corrupt policy pauses chat/attachment export while
    // memory/skills/prefs continue.
    let (mut present_chats, parsed_chats) = mesh_chat::scan_live_chats(config_dir);
    for id in policy.retained_excluded_ids() {
        present_chats.insert(id);
    }
    if !settings.categories.chats {
        for key in log.items.keys() {
            if let Some((ItemKind::Chat, id)) = ItemKind::parse(key) {
                present_chats.insert(id.to_string());
            }
        }
    }
    if settings.categories.chats && !policy.chats_paused() {
        for (id, mut chat) in parsed_chats {
            if crate::chat_sync_policy::chat_sync_allowed(&policy, &id) {
                // Digests and outbound pages must match the wire form so
                // secrets/paths never leave and peers do not re-pull forever.
                let aliases =
                    mesh_chat::repair_provable_partial_duplicates(&mut chat, config_dir);
                if !aliases.is_empty() {
                    let _ = mesh_chat::record_sync_aliases(config_dir, &id, &aliases);
                }
                let path = mesh_chat::session_path(config_dir, &id);
                let wire_header = mesh_chat::export_wire_header(&chat, config_dir);
                let (wire_messages, _deferred) =
                    mesh_chat::exportable_wire_messages(&chat, &path, config_dir);
                let max_wire_ts = wire_messages.iter().map(|m| m.ts_ms).max().unwrap_or(0);
                chat.header = wire_header;
                chat.messages = wire_messages;
                chat.updated_ms = chat
                    .header
                    .created
                    .max(chat.header.title_updated_ms)
                    .max(max_wire_ts);
                live.chats.insert(ItemKind::Chat.key(&id), chat);
            } else {
                let _ = mesh_chat::remove_pending_for_session(config_dir, &id);
            }
        }
    } else if policy.chats_paused() {
        for id in present_chats.iter() {
            let _ = mesh_chat::remove_pending_for_session(config_dir, id);
        }
    }
    let (mut present_attaches, safe_attaches) = mesh_chat::scan_live_attachments(config_dir);
    for rel in safe_attaches.keys() {
        present_attaches.insert(rel.clone());
    }
    // Keep excluded or disabled-category attachment keys present so they are never tombstoned.
    for key in log.items.keys() {
        if let Some((ItemKind::Attachment, rel)) = ItemKind::parse(key) {
            if !settings.categories.attachments || !settings.categories.chats {
                present_attaches.insert(rel.to_string());
            } else if let Some((sid, _)) = rel.split_once('/') {
                if !crate::chat_sync_policy::chat_sync_allowed(&policy, sid) {
                    present_attaches.insert(rel.to_string());
                }
            }
        }
    }
    if settings.categories.chats && settings.categories.attachments && !policy.chats_paused() {
        for (rel, rec) in safe_attaches {
            if crate::chat_sync_policy::chat_sync_allowed(&policy, &rec.session_id) {
                live.attachments
                    .insert(format!("{}{rel}", ItemKind::Attachment.prefix()), rec);
            }
        }
    }
    for (k, rec) in scan_editable_docs(config_dir, now_ms) {
        if settings
            .categories
            .is_enabled(editable_doc_category(&rec.kind))
        {
            live.editable_docs.insert(k, rec);
        }
    }
    if settings.categories.memory {
        for (name, rec) in mesh_docs::scan_live_memory_docs(config_dir, device_id, now_ms)? {
            live.memory_docs.insert(ItemKind::MemoryDoc.key(&name), rec);
        }
    }
    for copy in crate::sync_conflicts::list_all_conflicts(config_dir) {
        live.conflict_copies
            .insert(ItemKind::ConflictCopy.key(&copy.conflict_id), copy);
    }

    let mut dirty = false;
    for (key, rec) in &live.skills {
        let enabled: &[u8] = if rec.enabled { b"on" } else { b"off" };
        let helpers = rec
            .helpers
            .as_ref()
            .map(|hs| {
                hs.iter()
                    .map(|h| format!("{}:{}:{}", h.rel_path, h.size, h.sha256))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        dirty |= bump_item_for(
            &mut log,
            key,
            digest(&[rec.skill_md.as_bytes(), enabled, helpers.as_bytes()]),
            None,
            &node_id,
        );
    }
    for (key, entry) in &live.prefs {
        let value = serde_json::to_vec(&entry.value).unwrap_or_default();
        dirty |= bump_item_for(&mut log, key, digest(&[&value]), None, &node_id);
    }
    for (key, chat) in &live.chats {
        dirty |= bump_item_for(
            &mut log,
            key,
            mesh_chat::header_digest(&chat.header),
            None,
            &node_id,
        );
        for msg in &chat.messages {
            let mkey = chat_msg_key(&chat.header.id, &msg.id);
            dirty |= bump_item_for(
                &mut log,
                &mkey,
                mesh_chat::message_digest(msg),
                None,
                &node_id,
            );
            live.chat_msgs
                .insert(mkey, (chat.header.id.clone(), msg.clone()));
        }
    }
    for (key, rec) in &live.attachments {
        dirty |= bump_item_for(
            &mut log,
            key,
            mesh_chat::attachment_digest(&rec.sha256, rec.size),
            None,
            &node_id,
        );
    }
    for (key, rec) in &live.chat_states {
        let body = format!("{}:{}:{}", rec.state, rec.archived_at_ms, rec.deleted_at_ms);
        dirty |= bump_item_for(&mut log, key, digest(&[body.as_bytes()]), None, &node_id);
    }
    for (key, gone) in &live.gone_prefs {
        dirty |= bump_item_for(
            &mut log,
            &ItemKind::Pref.key(&gone.key),
            digest(&[b"gone", gone.key.as_bytes()]),
            Some(gone.updated_ms),
            &node_id,
        );
        let _ = key;
    }
    for (key, rec) in &live.editable_docs {
        dirty |= bump_item_for(&mut log, key, rec.content_hash.clone(), None, &node_id);
    }
    for (key, rec) in &live.memory_docs {
        let gone = rec.deleted.then_some(rec.deleted_at_ms);
        dirty |= bump_item_for(&mut log, key, memory_doc_digest(rec), gone, &node_id);
    }
    live.collections = mesh_collections::scan_live_collections(config_dir, device_id, now_ms);
    for (key, rec) in &live.collections {
        dirty |= bump_item_for(
            &mut log,
            key,
            mesh_collections::collection_digest(rec),
            None,
            &node_id,
        );
    }
    for (key, copy) in &live.conflict_copies {
        let flag = if copy.resolved { "resolved" } else { "open" };
        let res_ts = copy.resolved_hlc.as_ref().map_or(0, |h| h.physical_ms);
        dirty |= bump_item_for(
            &mut log,
            key,
            digest(&[
                copy.conflict_id.as_bytes(),
                flag.as_bytes(),
                copy.other_hash.as_bytes(),
                &res_ts.to_le_bytes(),
            ]),
            None,
            &node_id,
        );
    }
    // One-time re-export after a chat or category is re-enabled.
    dirty |= apply_resume_bumps(
        &mut log,
        &live,
        &policy,
        &category_resume_generations(config_dir, &settings),
    );
    // Disabled categories never emit tombstones.
    if settings.categories.skills {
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
            dirty |= bump_item_for(&mut log, &key, String::new(), Some(now_ms), &node_id);
        }
    }
    if settings.categories.chats {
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
            dirty |= bump_item_for(
                &mut log,
                &ItemKind::Chat.key(&id),
                String::new(),
                Some(now_ms),
                &node_id,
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
                dirty |= bump_item_for(&mut log, &akey, String::new(), Some(now_ms), &node_id);
            }
        }
    }
    if settings.categories.chats && settings.categories.attachments {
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
            dirty |= bump_item_for(&mut log, &key, String::new(), Some(now_ms), &node_id);
            let _ = mesh_chat::remove_pending_attachment(config_dir, &sid, &name);
        }
    }

    let log_keys: std::collections::BTreeSet<String> = log.items.keys().cloned().collect();
    let retained = mesh_collections::retained_present_keys(config_dir, &log_keys);
    let gone_collections: Vec<String> = log
        .items
        .iter()
        .filter(|(_, meta)| meta.gone_at_ms.is_none())
        .filter_map(|(key, _)| match ItemKind::parse(key) {
            Some((kind, _)) if kind.is_collection() => {
                if live.collections.contains_key(key) || retained.contains(key) {
                    None
                } else {
                    Some(key.clone())
                }
            }
            _ => None,
        })
        .collect();
    for key in gone_collections {
        dirty |= bump_item(&mut log, &key, String::new(), Some(now_ms));
    }
    if dirty {
        write_item_log(config_dir, &log)?;
    }
    Ok((log, live))
}

fn collection_settings_key(cat: CollectionCategory) -> &'static str {
    match cat {
        CollectionCategory::Workboard => "workboard",
        CollectionCategory::ChatOrg => "chats",
        CollectionCategory::Notices => "notifications",
        CollectionCategory::PrintLab => "printLab",
        CollectionCategory::Learning => "learning",
        CollectionCategory::Routines => "routines",
    }
}

/// Resume generation per `sync_settings` key, counting both category stores.
fn category_resume_generations(
    config_dir: &Path,
    settings: &crate::sync_settings::SyncSettings,
) -> BTreeMap<String, u64> {
    let mut gens = settings.category_resume_generations.clone();
    for cat in CollectionCategory::ALL {
        let mesh_gen = mesh_collections::category_resume_generation(config_dir, cat);
        if mesh_gen > 0 {
            let slot = gens
                .entry(collection_settings_key(cat).to_string())
                .or_insert(0);
            *slot = slot.saturating_add(mesh_gen);
        }
    }
    gens
}

fn total_resume_generation(config_dir: &Path) -> u64 {
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    category_resume_generations(config_dir, &settings)
        .values()
        .fold(0u64, |sum, g| sum.saturating_add(*g))
}

/// Force a one-time revision bump for chats or categories that were just re-enabled.
fn apply_resume_bumps(
    log: &mut ItemLog,
    live: &LiveItems,
    policy: &crate::chat_sync_policy::ChatSyncPolicy,
    category_gens: &BTreeMap<String, u64>,
) -> bool {
    let mut dirty = false;
    let mut chats_to_bump: Vec<String> = Vec::new();
    for (key, chat) in &live.chats {
        let id = &chat.header.id;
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
                    ..ItemMeta::default()
                },
            );
            for msg in &chat.messages {
                let mkey = chat_msg_key(&chat.header.id, &msg.id);
                log.cursor = log.cursor.saturating_add(1);
                let rev = log.cursor;
                log.items.insert(
                    mkey,
                    ItemMeta {
                        rev,
                        digest: mesh_chat::message_digest(msg),
                        gone_at_ms: None,
                        ..ItemMeta::default()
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
                            ..ItemMeta::default()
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
    for (cat_key, &cat_gen) in category_gens {
        let applied = log
            .applied_category_resume_generations
            .get(cat_key)
            .copied()
            .unwrap_or(0);
        if cat_gen <= applied {
            continue;
        }
        let matching_keys: Vec<String> = log
            .items
            .iter()
            .filter(|(k, m)| {
                m.gone_at_ms.is_none()
                    && match ItemKind::parse(k) {
                        Some((ItemKind::Skill, _)) => cat_key == "skills",
                        Some((ItemKind::Pref, name)) => {
                            if name == "personalLocations" {
                                cat_key == "savedLocations"
                            } else {
                                cat_key == "preferences"
                            }
                        }
                        Some((ItemKind::Chat | ItemKind::ChatMsg | ItemKind::ChatState, _)) => {
                            cat_key == "chats"
                        }
                        Some((ItemKind::Attachment, _)) => {
                            cat_key == "attachments" || cat_key == "chats"
                        }
                        Some((ItemKind::MemoryDoc, _)) => cat_key == "memory",
                        Some((kind, _)) if kind.is_collection() => {
                            mesh_collections::category_for_kind_token(
                                kind.prefix().trim_end_matches(':'),
                            )
                            .is_some_and(|c| collection_settings_key(c) == cat_key)
                        }
                        Some((ItemKind::EditableDoc, rest)) => {
                            let kind = rest.split_once('/').map(|(d, _)| d).unwrap_or("memory_doc");
                            editable_doc_category(kind).key() == cat_key
                        }
                        _ => false,
                    }
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in matching_keys {
            if let Some(meta) = log.items.get_mut(&key) {
                log.cursor = log.cursor.saturating_add(1);
                meta.rev = log.cursor;
                meta.held_by.clear();
            }
        }
        log.applied_category_resume_generations
            .insert(cat_key.clone(), cat_gen);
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
    export_page_for(
        store,
        config_dir,
        since,
        device_id,
        now_ms,
        max_bytes,
        None,
        &SyncCaps {
            chat_state: true,
            personal_locations: false,
            attachment_max_bytes: Some(crate::sync_settings::effective_attachment_max_bytes(
                config_dir,
            )),
        },
    )
}

/// Export a page for one peer, skipping echoes and honoring receiver caps.
pub fn export_page_for(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    for_peer: Option<&str>,
    caps: &SyncCaps,
) -> Result<SyncPage, MeshError> {
    export_page_for_peer(
        store,
        config_dir,
        since,
        device_id,
        now_ms,
        max_bytes,
        for_peer,
        caps,
        PeerCapabilities::default(),
        false,
    )
}

/// Like [`export_page_for`], with mesh peer capability tokens (e.g. memory docs)
/// and an optional one-shot baseline of SOUL.md/USER.md for a newly capable peer.
pub fn export_page_for_peer(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    for_peer: Option<&str>,
    caps: &SyncCaps,
    peer_caps: PeerCapabilities,
    include_memory_docs_baseline: bool,
) -> Result<SyncPage, MeshError> {
    export_page_in_gated(
        store,
        config_dir,
        since,
        None,
        device_id,
        now_ms,
        max_bytes,
        false,
        for_peer,
        caps,
        peer_caps,
        include_memory_docs_baseline,
        true,
    )
}

/// Like [`export_page_for`], but validates the requester's expected `logId`s and
/// cursors against this device's current logs. On mismatch or cursor ahead of
/// this device, returns [`MeshError::ResetRequired`].
///
/// `for_peer` and `caps` must be the same values [`export_page_for`] would get:
/// echo suppression, expired-snapshot peer state, and
/// personal-locations gating all key off them.
pub fn export_page_with_expected(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    expected: Option<&SyncLogIds>,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    for_peer: Option<&str>,
    caps: &SyncCaps,
) -> Result<SyncPage, MeshError> {
    export_page_with_expected_peer(
        store,
        config_dir,
        since,
        expected,
        device_id,
        now_ms,
        max_bytes,
        for_peer,
        caps,
        PeerCapabilities::default(),
        false,
    )
}

/// Like [`export_page_with_expected`], with mesh peer capability tokens.
pub fn export_page_with_expected_peer(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    expected: Option<&SyncLogIds>,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    for_peer: Option<&str>,
    caps: &SyncCaps,
    peer_caps: PeerCapabilities,
    include_memory_docs_baseline: bool,
) -> Result<SyncPage, MeshError> {
    export_page_in_gated(
        store,
        config_dir,
        since,
        expected,
        device_id,
        now_ms,
        max_bytes,
        false,
        for_peer,
        caps,
        peer_caps,
        include_memory_docs_baseline,
        true,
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
        device_id,
        now_ms,
        LEGACY_PAGE_BYTES,
        true,
        None,
        &SyncCaps::default(),
    )
}

fn peer_state_key(peer: Option<&str>) -> String {
    peer.filter(|s| !s.is_empty()).unwrap_or("").to_string()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpiredExport {
    /// Cursor the next snapshot page continues from.
    next: SyncCursor,
    covers_skills: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpiredExportState {
    /// Peer id → snapshot export still in progress.
    #[serde(default)]
    progress: BTreeMap<String, ExpiredExport>,
}

fn read_expired_export(config_dir: &Path) -> ExpiredExportState {
    fs::read_to_string(config_dir.join(EXPIRED_EXPORT_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_expired_export(config_dir: &Path, state: &ExpiredExportState) {
    let path = config_dir.join(EXPIRED_EXPORT_FILE);
    if state.progress.is_empty() {
        let _ = fs::remove_file(&path);
        return;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(state) {
        let _ = fs::write(&path, bytes);
    }
}

/// The in-progress snapshot for `peer` when `since_items` is the cursor its
/// last page handed out. Any other cursor starts over.
fn snapshot_export_at(
    config_dir: &Path,
    peer: Option<&str>,
    since_items: u64,
) -> Option<ExpiredExport> {
    read_expired_export(config_dir)
        .progress
        .get(&peer_state_key(peer))
        .copied()
        .filter(|e| e.next.items == since_items)
}

fn set_snapshot_export(config_dir: &Path, peer: Option<&str>, export: Option<ExpiredExport>) {
    let key = peer_state_key(peer);
    let mut state = read_expired_export(config_dir);
    match export {
        Some(e) => {
            state.progress.insert(key, e);
        }
        None => {
            state.progress.remove(&key);
        }
    }
    write_expired_export(config_dir, &state);
}

/// Whether a snapshot lists every live skill on this device.
fn snapshot_covers_skills(
    config_dir: &Path,
    settings: &crate::sync_settings::SyncSettings,
    device_id: &str,
    now_ms: u64,
) -> Result<bool, MeshError> {
    if !settings.categories.skills {
        return Ok(false);
    }
    let (log, live) = refresh_items(config_dir, device_id, now_ms).map_err(MeshError::Failed)?;
    Ok(log.items.iter().all(|(key, meta)| {
        meta.gone_at_ms.is_some()
            || !matches!(ItemKind::parse(key), Some((ItemKind::Skill, _)))
            || live.skills.contains_key(key)
    }))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpiredImportPeer {
    #[serde(default)]
    skills: BTreeSet<String>,
    #[serde(default)]
    chats: BTreeSet<String>,
    #[serde(default)]
    covers_skills: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExpiredImportState {
    #[serde(default)]
    peers: BTreeMap<String, ExpiredImportPeer>,
}

fn read_expired_import(config_dir: &Path) -> ExpiredImportState {
    fs::read_to_string(config_dir.join(EXPIRED_IMPORT_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_expired_import(config_dir: &Path, state: &ExpiredImportState) {
    let path = config_dir.join(EXPIRED_IMPORT_FILE);
    if state.peers.is_empty() {
        let _ = fs::remove_file(&path);
        return;
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(state) {
        let _ = fs::write(&path, bytes);
    }
}

fn clear_expired_import(config_dir: &Path, peer_id: &str) {
    let key = peer_state_key(Some(peer_id));
    let mut state = read_expired_import(config_dir);
    state.peers.remove(&key);
    write_expired_import(config_dir, &state);
}

/// Merge one `cursor_expired` page into the durable seen-set for `peer_id`.
/// When `more` is false, reconcile against the full accumulated set and clear
/// progress. A non-expired page abandons in-progress state without deleting.
///
/// Used by [`sync_with_peer`], single-page [`apply_page`], and the hub push path.
pub fn finish_expired_snapshot_page(
    config_dir: &Path,
    peer_id: &str,
    delta: &AmrDelta,
    more: bool,
    now_ms: u64,
    report: &mut ApplyReport,
) -> Result<(), MeshError> {
    let key = peer_state_key(Some(peer_id));
    if !delta.cursor_expired {
        clear_expired_import(config_dir, peer_id);
        return Ok(());
    }
    let mut state = read_expired_import(config_dir);
    let entry = state.peers.entry(key.clone()).or_default();
    if delta.snapshot_start {
        *entry = ExpiredImportPeer {
            covers_skills: true,
            ..ExpiredImportPeer::default()
        };
    }
    entry.covers_skills &= delta.snapshot_covers_skills
        && !report.paused
        && crate::sync_settings::load_sync_settings(config_dir)
            .categories
            .skills;
    for rec in &delta.skills {
        entry.skills.insert(rec.name.clone());
    }
    for rec in &delta.chats {
        entry.chats.insert(rec.id.clone());
    }
    if more {
        write_expired_import(config_dir, &state);
        return Ok(());
    }
    let skills = entry.skills.clone();
    let chats = entry.chats.clone();
    let covers_skills = entry.covers_skills;
    state.peers.remove(&key);
    write_expired_import(config_dir, &state);
    if !covers_skills {
        return Ok(());
    }
    reconcile_expired_snapshot(config_dir, &skills, &chats, peer_id, now_ms, report)
}

fn export_page_in(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    newest_first: bool,
    for_peer: Option<&str>,
    caps: &SyncCaps,
) -> Result<SyncPage, MeshError> {
    export_page_in_gated(
        store,
        config_dir,
        since,
        None,
        device_id,
        now_ms,
        max_bytes,
        newest_first,
        for_peer,
        caps,
        PeerCapabilities::default(),
        false,
        true,
    )
}

/// Snapshot page body: same as [`export_page_in`] but never re-enters the
/// `cursor_expired` restart gate (used for paginated expired snapshots).
fn export_page_snapshot(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    newest_first: bool,
    caps: &SyncCaps,
) -> Result<SyncPage, MeshError> {
    export_page_in_gated(
        store,
        config_dir,
        since,
        None,
        device_id,
        now_ms,
        max_bytes,
        newest_first,
        None,
        caps,
        PeerCapabilities::default(),
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn export_page_in_gated(
    store: &AmrStore,
    config_dir: &Path,
    since: SyncCursor,
    expected: Option<&SyncLogIds>,
    device_id: &str,
    now_ms: u64,
    max_bytes: usize,
    newest_first: bool,
    for_peer: Option<&str>,
    caps: &SyncCaps,
    peer_caps: PeerCapabilities,
    include_memory_docs_baseline: bool,
    check_expired: bool,
) -> Result<SyncPage, MeshError> {
    let max_bytes = max_bytes.clamp(MIN_PAGE_BYTES, MAX_PAGE_BYTES);
    // Run startup SQLite integrity checks once per process before first export.
    let _ = crate::sqlite_wal::run_startup_sync_db_checks(config_dir, Some(store), now_ms);
    let local = local_log_state(store, config_dir)?;
    if let Some(exp) = expected {
        let amr_mismatch = exp
            .amr
            .as_deref()
            .is_some_and(|id| !id.is_empty() && id != local.amr_log_id)
            || (exp.amr.as_deref().is_none_or(str::is_empty) && since.amr > 0)
            || since.amr > local.amr_cursor;
        let items_mismatch = exp
            .items
            .as_deref()
            .is_some_and(|id| !id.is_empty() && id != local.items_log_id)
            || (exp.items.as_deref().is_none_or(str::is_empty) && since.items > 0)
            || since.items > local.items_cursor;
        if amr_mismatch || items_mismatch {
            let reason = match (amr_mismatch, items_mismatch) {
                (true, true) => "both AMR and item sync logs reset or diverged",
                (true, false) => "AMR sync log reset or cursor ahead of sender",
                (false, true) => "item sync log reset or cursor ahead of sender",
                (false, false) => unreachable!(),
            };
            return Err(MeshError::ResetRequired(ResetRequired {
                reason: reason.to_string(),
                amr_log_id: Some(local.amr_log_id),
                items_log_id: Some(local.items_log_id),
                reset_amr: amr_mismatch,
                reset_items: items_mismatch,
            }));
        }
    }
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    let _local_node_id = crate::sync_clock::local_vv_node_id(config_dir, device_id);
    if for_peer.is_some_and(|p| settings.paused_peers.contains(p))
        || sync_recovery::is_outbound_paused(config_dir)
    {
        return Ok(SyncPage {
            delta: AmrDelta {
                version: crate::hub_sync::AMR_DELTA_VERSION,
                source_device_id: device_id.trim().to_string(),
                since_cursor: since.amr,
                next_cursor: since.amr,
                amr_log_id: Some(local.amr_log_id.clone()),
                items_log_id: Some(local.items_log_id.clone()),
                caps: Some(crate::app_json::local_sync_caps(config_dir)),
                snapshot: false,
                ..AmrDelta::default()
            },
            next: since,
            more: false,
        });
    }
    let resumed = if check_expired && !newest_first {
        snapshot_export_at(config_dir, for_peer, since.items)
    } else {
        None
    };
    if check_expired
        && (resumed.is_some() || crate::sync_gc::cursor_expired(config_dir, since.items))
    {
        // Stale cursor or an in-progress expired export for this peer: stay in
        // full-snapshot mode (no skip_echo, cursor_expired on every page) until
        // `!more`, even after `since.items` crosses the GC watermark.
        let start = resumed.map_or_else(SyncCursor::default, |e| e.next);
        let covers_skills = !newest_first
            && resumed.is_none_or(|e| e.covers_skills)
            && snapshot_covers_skills(config_dir, &settings, device_id, now_ms)?;
        let mut page = export_page_snapshot(
            store,
            config_dir,
            start,
            device_id,
            now_ms,
            max_bytes,
            newest_first,
            caps,
        )?;
        page.delta.cursor_expired = true;
        page.delta.snapshot_start = resumed.is_none();
        page.delta.snapshot_covers_skills = covers_skills;
        page.delta.resume_generation = total_resume_generation(config_dir);
        if !newest_first {
            let next = page.next;
            set_snapshot_export(
                config_dir,
                for_peer,
                page.more.then_some(ExpiredExport {
                    next,
                    covers_skills,
                }),
            );
        }
        return Ok(page);
    }
    let (mut delta, amr_more) = if !settings.categories.memory {
        (
            AmrDelta {
                version: crate::hub_sync::AMR_DELTA_VERSION,
                source_device_id: device_id.to_string(),
                since_cursor: since.amr,
                next_cursor: since.amr,
                ..AmrDelta::default()
            },
            false,
        )
    } else {
        match store.export_delta_page_for(since.amr, device_id, now_ms, max_bytes, for_peer) {
            Ok(pair) => pair,
            Err(AmrError::WritesOff) => (
                AmrDelta {
                    version: crate::hub_sync::AMR_DELTA_VERSION,
                    source_device_id: device_id.to_string(),
                    since_cursor: since.amr,
                    next_cursor: since.amr,
                    ..AmrDelta::default()
                },
                false,
            ),
            Err(e) => return Err(amr_err(e)),
        }
    };
    delta.amr_log_id = Some(local.amr_log_id.clone());
    delta.items_log_id = Some(local.items_log_id.clone());
    if since.amr == 0 && since.items == 0 {
        delta.snapshot = true;
    }
    delta.caps = Some(crate::app_json::local_sync_caps(config_dir));
    if check_expired {
        delta.resume_generation = total_resume_generation(config_dir);
    }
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
    let (log, mut live) =
        refresh_items(config_dir, device_id, now_ms).map_err(MeshError::Failed)?;
    // Persist pref HLCs only when building an outbound page (refresh scans
    // without stamping so inbound apply is not beaten by a fresh local stamp).
    for entry in crate::app_json::export_safe_app_prefs(config_dir, now_ms)
        .map_err(MeshError::Failed)?
    {
        live.prefs
            .insert(ItemKind::Pref.key(&entry.key), entry);
    }
    let local_attach_max = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    let max_attach_export = caps
        .attachment_max_bytes
        .map_or(local_attach_max, |peer_max| local_attach_max.min(peer_max));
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
    let resend = match for_peer {
        Some(peer) if !peer.is_empty() => resend_through(config_dir, &log, peer, since.items),
        _ => 0,
    };
    let skip = |meta: &ItemMeta| {
        skip_echo(meta, for_peer) && !for_peer.is_some_and(|p| resent(meta, p, resend))
    };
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
        if skip(meta) {
            last_rev = meta.rev;
            continue;
        }
        let taken = !delta.skills.is_empty()
            || !delta.prefs.is_empty()
            || !delta.chats.is_empty()
            || !delta.attachments.is_empty()
            || !delta.editable_items.is_empty()
            || !delta.conflict_copies.is_empty()
            || !delta.chat_states.is_empty()
            || !delta.collections.is_empty()
            || !delta.memory_docs.is_empty();
        let fits = |len: usize| !taken || used.saturating_add(len) <= max_bytes;
        match ItemKind::parse(key) {
            Some((ItemKind::MemoryDoc, _)) => {
                if newest_first || !peer_caps.memory_docs || !settings.categories.memory {
                    last_rev = meta.rev;
                    continue;
                }
                if let Some(rec) = live.memory_docs.get(key) {
                    let len = serde_json::to_vec(rec).map_or(0, |v| v.len());
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    delta.memory_docs.push(rec.clone());
                }
            }
            Some((ItemKind::Skill, name)) => {
                if !settings.categories.skills {
                    last_rev = meta.rev;
                    continue;
                }
                let mut rec = match (&meta.gone_at_ms, live.skills.get(key)) {
                    (None, Some(rec)) => rec.clone(),
                    (Some(at), _) => SkillSyncRecord {
                        name: name.to_string(),
                        skill_md: String::new(),
                        updated_ms: *at,
                        enabled: false,
                        archived: true,
                        ..SkillSyncRecord::default()
                    },
                    (None, None) => {
                        last_rev = meta.rev;
                        continue;
                    }
                };
                rec.vv = meta.vv.clone();
                rec.resolution_for = meta.resolution_for.clone();
                let len = serde_json::to_vec(&rec).map_or(0, |v| v.len());
                if !fits(len) {
                    more = true;
                    break;
                }
                used = used.saturating_add(len);
                delta.skills.push(rec);
            }
            Some((ItemKind::Pref, pref_key)) => {
                let is_loc = pref_key == "personalLocations";
                if is_loc {
                    if !(caps.personal_locations
                        && settings.categories.saved_locations
                        && crate::app_json::bool_or(
                            config_dir,
                            crate::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
                            false,
                        ))
                    {
                        last_rev = meta.rev;
                        continue;
                    }
                } else if !settings.categories.preferences {
                    last_rev = meta.rev;
                    continue;
                }
                if meta.gone_at_ms.is_some() {
                    if let Some(gone) = live.gone_prefs.get(&format!("gone:{pref_key}")) {
                        delta.gone_prefs.push(gone.clone());
                    }
                } else if let Some(entry) = live.prefs.get(key) {
                    let len = serde_json::to_vec(entry).map_or(0, |v| v.len());
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    delta.prefs.push(entry.clone());
                }
            }
            Some((ItemKind::ChatState, _)) => {
                if !caps.chat_state || !settings.categories.chats {
                    last_rev = meta.rev;
                    continue;
                }
                if let Some(rec) = live.chat_states.get(key) {
                    delta.chat_states.push(rec.clone());
                }
            }
            Some((ItemKind::Chat, id)) => {
                if newest_first || !settings.categories.chats {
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
                            header: Some({
                                let mut h = chat.header.clone();
                                h.model.clear();
                                h
                            }),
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
                        delta.chats[idx].header = Some({
                            let mut h = chat.header.clone();
                            h.model.clear();
                            h
                        });
                        delta.chats[idx].updated_ms =
                            delta.chats[idx].updated_ms.max(chat.updated_ms);
                    } else {
                        delta.chats.push(ChatSyncRecord {
                            id: id.to_string(),
                            header: Some({
                                let mut h = chat.header.clone();
                                h.model.clear();
                                h
                            }),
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
                            header: chat_meta.map(|c| {
                                let mut h = c.header.clone();
                                h.model.clear();
                                h
                            }),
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
                            delta.chats[idx].header = Some({
                                let mut h = c.header.clone();
                                h.model.clear();
                                h
                            });
                        }
                        delta.chats[idx].updated_ms = delta.chats[idx]
                            .updated_ms
                            .max(chat_meta.map_or(msg.ts_ms, |c| c.updated_ms));
                        delta.chats[idx].messages.push(msg.clone());
                    } else {
                        delta.chats.push(ChatSyncRecord {
                            id: sid.clone(),
                            header: chat_meta.map(|c| {
                                let mut h = c.header.clone();
                                h.model.clear();
                                h
                            }),
                            messages: vec![msg.clone()],
                            updated_ms: chat_meta.map_or(msg.ts_ms, |c| c.updated_ms),
                            deleted: false,
                            deleted_at_ms: 0,
                        });
                    }
                }
            }
            Some((ItemKind::Attachment, rel)) => {
                if newest_first || !settings.categories.chats || !settings.categories.attachments {
                    last_rev = meta.rev;
                    continue;
                }
                let rec = match (&meta.gone_at_ms, live.attachments.get(key)) {
                    (None, Some(rec)) => {
                        if rec.size > max_attach_export {
                            last_rev = meta.rev;
                            continue;
                        }
                        rec.clone()
                    }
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
            Some((
                ItemKind::WorkCard
                | ItemKind::OpenLoop
                | ItemKind::ChatPin
                | ItemKind::NotificationState
                | ItemKind::PrintLab
                | ItemKind::LearningBelief
                | ItemKind::LearningHabit
                | ItemKind::Routine
                | ItemKind::Automation,
                _,
            )) => {
                // Legacy peers (newest_first) never receive collection kinds.
                if newest_first {
                    last_rev = meta.rev;
                    continue;
                }
                let rec = match (&meta.gone_at_ms, live.collections.get(key)) {
                    (None, Some(rec)) => rec.clone(),
                    (Some(at), _) => {
                        let (kind_token, id) = key
                            .split_once(':')
                            .map(|(k, i)| (k.to_string(), i.to_string()))
                            .unwrap_or_else(|| ("unknown".into(), key.clone()));
                        CollectionSyncRecord {
                            kind: kind_token,
                            id,
                            schema_version: mesh_collections::SCHEMA_VERSION,
                            hlc: crate::hub_sync::SyncHlc {
                                physical_ms: *at,
                                logical: 0,
                                node_id: device_id.to_string(),
                            },
                            parents: Vec::new(),
                            origin_device: device_id.to_string(),
                            deleted: true,
                            deleted_at_ms: *at,
                            payload: None,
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
                delta.collections.push(rec);
            }
            Some((ItemKind::EditableDoc, rest)) => {
                if newest_first {
                    last_rev = meta.rev;
                    continue;
                }
                let doc_kind = rest.split_once('/').map(|(k, _)| k).unwrap_or("memory_doc");
                if !settings
                    .categories
                    .is_enabled(editable_doc_category(doc_kind))
                {
                    last_rev = meta.rev;
                    continue;
                }
                if let Some(mut rec) = live.editable_docs.get(key).cloned() {
                    rec.hlc = meta.edit_hlc.as_ref().map(SyncHlc::from);
                    rec.vv = meta.vv.clone();
                    rec.resolution_for = meta.resolution_for.clone();
                    let len = serde_json::to_vec(&rec).map_or(0, |v| v.len());
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    delta.editable_items.push(rec);
                }
            }
            Some((ItemKind::ConflictCopy, _)) => {
                if newest_first {
                    last_rev = meta.rev;
                    continue;
                }
                if let Some(copy) = live.conflict_copies.get(key) {
                    let len = serde_json::to_vec(copy).map_or(0, |v| v.len());
                    if !fits(len) {
                        more = true;
                        break;
                    }
                    used = used.saturating_add(len);
                    delta.conflict_copies.push(copy.clone());
                }
            }
            None => {}
        }
        last_rev = meta.rev;
    }
    // One-shot baseline: when a peer newly advertises memory_docs, include
    // SOUL.md/USER.md even if their item-log revs already sit behind `since`.
    if include_memory_docs_baseline && peer_caps.memory_docs && !newest_first && !more {
        for (key, rec) in &live.memory_docs {
            if delta.memory_docs.iter().any(|d| d.name == rec.name) {
                continue;
            }
            let already_after_cursor = log.items.get(key).is_some_and(|m| m.rev > since.items);
            if already_after_cursor {
                continue;
            }
            let taken = !delta.skills.is_empty()
                || !delta.prefs.is_empty()
                || !delta.chats.is_empty()
                || !delta.attachments.is_empty()
                || !delta.editable_items.is_empty()
                || !delta.conflict_copies.is_empty()
                || !delta.chat_states.is_empty()
                || !delta.collections.is_empty()
                || !delta.memory_docs.is_empty();
            let len = serde_json::to_vec(rec).map_or(0, |v| v.len());
            if taken && used.saturating_add(len) > max_bytes {
                more = true;
                break;
            }
            used = used.saturating_add(len);
            delta.memory_docs.push(rec.clone());
        }
    }
    // Late receiver opt-in: re-emit personalLocations even when its rev is
    // already behind `since.items` (it was withheld while the peer opted out).
    if caps.personal_locations
        && crate::app_json::bool_or(
            config_dir,
            crate::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
            false,
        )
        && let Some((key, meta)) = log.items.iter().find(|(k, _)| {
            ItemKind::parse(k)
                .is_some_and(|(kind, name)| kind == ItemKind::Pref && name == "personalLocations")
        })
        && meta.gone_at_ms.is_none()
        && !skip(meta)
        && !delta.prefs.iter().any(|p| p.key == "personalLocations")
        && let Some(entry) = live.prefs.get(key)
    {
        let len = serde_json::to_vec(entry).map_or(0, |v| v.len());
        let taken = !delta.skills.is_empty()
            || !delta.prefs.is_empty()
            || !delta.chats.is_empty()
            || !delta.attachments.is_empty()
            || !delta.chat_states.is_empty()
            || !delta.collections.is_empty()
            || !delta.memory_docs.is_empty();
        if !taken || used.saturating_add(len) <= max_bytes {
            delta.prefs.push(entry.clone());
        } else {
            more = true;
        }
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
    pub memory_docs_applied: usize,
    pub memory_docs_deleted: usize,
    pub memory_docs_conflicts: usize,
    pub chats_applied: usize,
    pub chats_deleted: usize,
    pub attachments_applied: usize,
    pub attachments_deleted: usize,
    pub collections_applied: usize,
    pub missing_blobs: Vec<String>,
    pub paused: bool,
    pub conflicts_created: usize,
    pub conflicts_resolved: usize,
    pub skipped_by_category: usize,
    pub skipped_by_size: usize,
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
            gone_hlc: Some(crate::sync_clock::Hlc::from_ms(deleted_at_ms, "local")),
            ..ItemMeta::default()
        },
    );
    true
}

fn target_has_hash(config_dir: &Path, session_id: &str, name: &str, sha256: &str) -> bool {
    let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    let target = mesh_chat::attach_file_path(config_dir, session_id, name);
    fs::symlink_metadata(&target)
        .ok()
        .filter(|m| !m.file_type().is_symlink() && m.is_file())
        .filter(|m| m.len() <= max_bytes)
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
///
/// A single-page `cursor_expired` delta is treated as a complete snapshot and
/// reconciled here. Multi-page expired snapshots must go through
/// [`sync_with_peer`] / [`finish_expired_snapshot_page`], which reconcile only
/// after every page arrives (`more == false`).
pub fn apply_page(
    store: &AmrStore,
    config_dir: &Path,
    delta: &AmrDelta,
    now_ms: u64,
) -> Result<ApplyReport, MeshError> {
    let mut report = apply_page_from(store, config_dir, delta, now_ms, "")?;
    if delta.cursor_expired {
        finish_expired_snapshot_page(config_dir, "", delta, false, now_ms, &mut report)?;
    }
    Ok(report)
}

/// Resolve a VV-tracked edit collision for skills or editable docs.
/// Returns `(apply_remote, merged_vv, merged_resolution_for)`.
#[allow(clippy::too_many_arguments)]
fn resolve_vv_collision(
    config_dir: &Path,
    kind: &str,
    item_id: &str,
    title: &str,
    local_body: &str,
    local_meta: Option<&ItemMeta>,
    remote_body: &str,
    remote_updated_ms: u64,
    remote_hlc: Option<&SyncHlc>,
    remote_vv: Option<&VersionVector>,
    remote_res: Option<&str>,
    source_device: &str,
    now_ms: u64,
    report: &mut ApplyReport,
) -> (bool, Option<VersionVector>, Option<String>) {
    let local_vv = local_meta.and_then(|m| m.vv.clone());
    let mut out_vv = local_vv.clone();
    if let Some(rvv) = remote_vv {
        let slot = out_vv.get_or_insert_with(VersionVector::default);
        slot.merge(rvv);
    }
    let local_res = local_meta.and_then(|m| m.resolution_for.as_deref());
    let out_res = remote_res
        .map(str::to_string)
        .or_else(|| local_res.map(str::to_string));

    if let Some(cid) = remote_res
        && crate::sync_conflicts::mark_conflict_resolved_remote(
            config_dir,
            cid,
            remote_hlc.cloned(),
            out_vv.clone(),
        )
        .unwrap_or(false)
    {
        report.conflicts_resolved += 1;
    }

    if let (Some(lvv), Some(rvv)) = (&local_vv, remote_vv) {
        match lvv.compare(rvv) {
            CausalOrder::Before => return (true, out_vv, out_res),
            CausalOrder::After | CausalOrder::Equal => return (false, out_vv, out_res),
            CausalOrder::Concurrent => {
                let local_hash = crate::sync_conflicts::body_hash(local_body);
                let remote_hash = crate::sync_conflicts::body_hash(remote_body);
                if local_hash == remote_hash {
                    return (false, out_vv, out_res);
                }
                let l_hlc = local_meta
                    .and_then(|m| m.edit_hlc.clone())
                    .unwrap_or_else(|| crate::sync_clock::Hlc::from_ms(0, "local"));
                let r_hlc = remote_hlc
                    .map(crate::sync_clock::Hlc::from)
                    .unwrap_or_else(|| {
                        crate::sync_clock::Hlc::from_ms(remote_updated_ms, source_device)
                    });
                let remote_wins = match r_hlc.cmp_total(&l_hlc) {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Less => false,
                    std::cmp::Ordering::Equal => remote_hash > local_hash,
                };
                // Concurrent resolutions of the same conflict converge deterministically
                // without creating a duplicate conflict badge.
                if remote_res.is_some() || local_res.is_some() {
                    if let Some(cid) = remote_res.or(local_res) {
                        let win_hlc = if remote_wins {
                            SyncHlc::from(&r_hlc)
                        } else {
                            SyncHlc::from(&l_hlc)
                        };
                        let _ = crate::sync_conflicts::mark_conflict_resolved_remote(
                            config_dir,
                            cid,
                            Some(win_hlc),
                            out_vv.clone(),
                        );
                    }
                    return (remote_wins, out_vv, out_res);
                }
                let (loser_body, loser_hash, loser_device, loser_ms, loser_hlc, loser_vv) =
                    if remote_wins {
                        (
                            local_body.to_string(),
                            local_hash.clone(),
                            crate::sync_clock::local_vv_node_id(config_dir, ""),
                            l_hlc.physical_ms,
                            SyncHlc::from(&l_hlc),
                            lvv.clone(),
                        )
                    } else {
                        (
                            remote_body.to_string(),
                            remote_hash.clone(),
                            source_device.to_string(),
                            remote_updated_ms,
                            SyncHlc::from(&r_hlc),
                            rvv.clone(),
                        )
                    };
                let cid = crate::sync_conflicts::stable_conflict_id(
                    kind,
                    item_id,
                    &local_hash,
                    &remote_hash,
                );
                let _ = crate::sync_conflicts::record_version_history(
                    config_dir,
                    kind,
                    item_id,
                    &loser_body,
                    &loser_hash,
                    &loser_device,
                    now_ms,
                );
                if crate::sync_conflicts::record_conflict_copy(
                    config_dir,
                    SyncConflictCopy {
                        conflict_id: cid,
                        kind: kind.to_string(),
                        item_id: item_id.to_string(),
                        title: title.to_string(),
                        other_body: loser_body,
                        other_hash: loser_hash,
                        other_device: loser_device,
                        other_updated_ms: loser_ms,
                        other_hlc: Some(loser_hlc),
                        other_vv: Some(loser_vv),
                        blob_refs: Vec::new(),
                        resolved: false,
                        resolved_hlc: None,
                        resolved_vv: None,
                    },
                )
                .unwrap_or(false)
                {
                    report.conflicts_created += 1;
                }
                return (remote_wins, out_vv, out_res);
            }
        }
    }
    (true, out_vv, out_res)
}

fn record_memory_doc_outcome(
    config_dir: &Path,
    rec: &MemoryDocSyncRecord,
    outcome: mesh_docs::DocApplyOutcome,
    report: &mut ApplyReport,
) -> Result<(), MeshError> {
    match outcome {
        mesh_docs::DocApplyOutcome::Applied => {
            report.memory_docs_applied += 1;
        }
        mesh_docs::DocApplyOutcome::Deleted => {
            report.memory_docs_deleted += 1;
        }
        mesh_docs::DocApplyOutcome::Conflict { .. } => {
            report.memory_docs_conflicts += 1;
        }
        mesh_docs::DocApplyOutcome::Unchanged | mesh_docs::DocApplyOutcome::Deferred => {}
    }
    let gone = if rec.deleted {
        Some(rec.deleted_at_ms.max(1))
    } else {
        None
    };
    let key = ItemKind::MemoryDoc.key(&rec.name);
    if let Ok(mut log) = read_item_log(config_dir) {
        if bump_item(&mut log, &key, memory_doc_digest(rec), gone) {
            let _ = write_item_log(config_dir, &log);
        }
    }
    Ok(())
}

pub fn apply_page_from(
    store: &AmrStore,
    config_dir: &Path,
    delta: &AmrDelta,
    now_ms: u64,
    peer_id: &str,
) -> Result<ApplyReport, MeshError> {
    let mut report = ApplyReport::default();
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    if (!peer_id.trim().is_empty() && settings.paused_peers.contains(peer_id.trim()))
        || (!delta.source_device_id.trim().is_empty()
            && settings
                .paused_peers
                .contains(delta.source_device_id.trim()))
    {
        report.paused = true;
        return Ok(report);
    }
    let local_attach_max = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    // Track merged VVs + digests so the trailing refresh never spuriously bumps local VV.
    type MergedItemMeta = (
        Option<VersionVector>,
        Option<String>,
        Option<crate::sync_clock::Hlc>,
    );
    let mut merged_item_meta: BTreeMap<String, MergedItemMeta> = BTreeMap::new();

    if !delta.nodes.is_empty() || !delta.edges.is_empty() || !delta.edge_tombstones.is_empty() {
        if !settings.categories.memory {
            report.skipped_by_category +=
                delta.nodes.len() + delta.edges.len() + delta.edge_tombstones.len();
        } else {
            let memory = AmrDelta {
                version: delta.version,
                source_device_id: delta.source_device_id.clone(),
                since_cursor: delta.since_cursor,
                next_cursor: delta.next_cursor,
                nodes: delta.nodes.clone(),
                edges: delta.edges.clone(),
                edge_tombstones: delta.edge_tombstones.clone(),
                skills: Vec::new(),
                prefs: Vec::new(),
                chats: Vec::new(),
                attachments: Vec::new(),
                ..AmrDelta::default()
            };
            match store.merge_delta(&memory, now_ms) {
                Ok(summary) => report.memory = summary,
                Err(AmrError::WritesOff) => {
                    report.memory.skipped_locked = report.memory.skipped_locked.saturating_add(1);
                }
                Err(e) => return Err(amr_err(e)),
            }
        }
    }
    let skills_dir = skills_dir(config_dir);
    if !delta.skills.is_empty() {
        if !settings.categories.skills {
            report.skipped_by_category += delta.skills.len();
        } else {
            let (gone, live_all): (Vec<&SkillSyncRecord>, Vec<&SkillSyncRecord>) =
                delta.skills.iter().partition(|rec| rec.archived);
            let mut to_apply: Vec<SkillSyncRecord> = Vec::new();
            let current_log = read_item_log(config_dir).unwrap_or_default();
            for rec in live_all {
                let skey = ItemKind::Skill.key(&rec.name);
                let local_md_path = skills_dir
                    .join(crate::skill::skill_dir_name(&rec.name))
                    .join("SKILL.md");
                let local_body = fs::read_to_string(&local_md_path).unwrap_or_default();
                let (apply, mv, mr) = if !local_body.is_empty() {
                    resolve_vv_collision(
                        config_dir,
                        "skill",
                        &rec.name,
                        &rec.name,
                        &local_body,
                        current_log.items.get(&skey),
                        &rec.skill_md,
                        rec.updated_ms,
                        rec.body_hlc.as_ref(),
                        rec.vv.as_ref(),
                        rec.resolution_for.as_deref(),
                        &delta.source_device_id,
                        now_ms,
                        &mut report,
                    )
                } else {
                    (true, rec.vv.clone(), rec.resolution_for.clone())
                };
                merged_item_meta.insert(
                    skey,
                    (
                        mv,
                        mr,
                        rec.body_hlc.as_ref().map(crate::sync_clock::Hlc::from),
                    ),
                );
                if apply {
                    to_apply.push(rec.clone());
                }
            }
            if !to_apply.is_empty() {
                let merged = crate::skill::merge_sync_skills(&skills_dir, &to_apply)
                    .map_err(MeshError::Failed)?;
                report.skills_applied = merged.applied;
                report.quarantined_skills = merged.quarantined_names;
            }
            for rec in gone {
                if archive_synced_skill(&skills_dir, &rec.name, rec.updated_ms)
                    .map_err(MeshError::Failed)?
                {
                    report.skills_archived += 1;
                }
                let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let mut log = read_item_log(config_dir).map_err(MeshError::Failed)?;
                if bump_tombstone(&mut log, &ItemKind::Skill.key(&rec.name), rec.updated_ms) {
                    write_item_log(config_dir, &log).map_err(MeshError::Failed)?;
                }
            }
        }
    }
    if !delta.prefs.is_empty() {
        let allowed_prefs: Vec<SyncPrefEntry> = delta
            .prefs
            .iter()
            .filter(|entry| {
                let ok = if entry.key == "personalLocations" {
                    settings.categories.saved_locations
                } else {
                    settings.categories.preferences
                };
                if !ok {
                    report.skipped_by_category += 1;
                }
                ok
            })
            .cloned()
            .collect();
        if !allowed_prefs.is_empty() {
            report.prefs_applied =
                crate::app_json::merge_safe_app_prefs(config_dir, &allowed_prefs, now_ms)
                    .map_err(MeshError::Failed)?;
        }
    }
    if !delta.gone_prefs.is_empty() {
        let allowed_gone: Vec<crate::hub_sync::GonePref> = delta
            .gone_prefs
            .iter()
            .filter(|entry| {
                let ok = if entry.key == "personalLocations" {
                    settings.categories.saved_locations
                } else {
                    settings.categories.preferences
                };
                if !ok {
                    report.skipped_by_category += 1;
                }
                ok
            })
            .cloned()
            .collect();
        if !allowed_gone.is_empty() {
            report.prefs_applied +=
                crate::app_json::merge_gone_prefs(config_dir, &allowed_gone, now_ms)
                    .map_err(MeshError::Failed)?;
        }
    }
    {
        let local_device_id = crate::sync_clock::local_vv_node_id(config_dir, "");
        let deferred_outcomes =
            mesh_docs::apply_deferred_memory_docs(store, config_dir, &local_device_id, now_ms)?;
        for (rec, outcome) in deferred_outcomes {
            record_memory_doc_outcome(config_dir, &rec, outcome, &mut report)?;
        }
        for rec in &delta.memory_docs {
            let outcome =
                mesh_docs::apply_memory_doc(store, config_dir, rec, &local_device_id, now_ms)?;
            record_memory_doc_outcome(config_dir, rec, outcome, &mut report)?;
        }
    }
    if !delta.chat_states.is_empty() {
        if !settings.categories.chats {
            report.skipped_by_category += delta.chat_states.len();
        } else {
            let _ = crate::chat_state::apply_chat_states(
                config_dir,
                &delta.chat_states,
                now_ms,
                "local",
            );
        }
    }
    if !delta.editable_items.is_empty() {
        let current_log = read_item_log(config_dir).unwrap_or_default();
        let current_docs = scan_editable_docs(config_dir, now_ms);
        for rec in &delta.editable_items {
            if !settings
                .categories
                .is_enabled(editable_doc_category(&rec.kind))
            {
                report.skipped_by_category += 1;
                continue;
            }
            let dkey = editable_doc_key(&rec.kind, &rec.item_id);
            let local_body = current_docs
                .get(&dkey)
                .map(|d| d.body.as_str())
                .unwrap_or("");
            let (apply, mv, mr) = if !local_body.is_empty() {
                resolve_vv_collision(
                    config_dir,
                    &rec.kind,
                    &rec.item_id,
                    &rec.title,
                    local_body,
                    current_log.items.get(&dkey),
                    &rec.body,
                    rec.updated_ms,
                    rec.hlc.as_ref(),
                    rec.vv.as_ref(),
                    rec.resolution_for.as_deref(),
                    &delta.source_device_id,
                    now_ms,
                    &mut report,
                )
            } else {
                (true, rec.vv.clone(), rec.resolution_for.clone())
            };
            merged_item_meta.insert(
                dkey,
                (mv, mr, rec.hlc.as_ref().map(crate::sync_clock::Hlc::from)),
            );
            if apply {
                let _ = write_editable_doc(config_dir, rec);
            }
        }
    }
    for copy in &delta.conflict_copies {
        if let Ok((created, resolved)) =
            crate::sync_conflicts::merge_remote_conflict_copy(config_dir, copy.clone())
        {
            if created {
                report.conflicts_created += 1;
            }
            if resolved {
                report.conflicts_resolved += 1;
            }
        }
    }
    if (!delta.chats.is_empty() && settings.categories.chats)
        || (!delta.attachments.is_empty()
            && settings.categories.chats
            && settings.categories.attachments)
    {
        // Policy gate first, then item-log lock. Skipping excluded records
        // advances the peer cursor quietly so other chats keep syncing.
        let policy = crate::chat_sync_policy::load_policy(config_dir);
        let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut log = read_item_log(config_dir).map_err(MeshError::Failed)?;
        let mut log_dirty = false;
        let chats_iter = if settings.categories.chats {
            delta.chats.as_slice()
        } else {
            &[]
        };
        for rec in chats_iter {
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
                let local = mesh_chat::parse_local_session(
                    &mesh_chat::session_path(config_dir, &rec.id),
                    &rec.id,
                    config_dir,
                );
                let local_hlc = log
                    .items
                    .get(&ckey)
                    .and_then(|m| m.edit_hlc.clone())
                    .unwrap_or_else(|| {
                        crate::sync_clock::Hlc::from_ms(
                            local.as_ref().map_or(0, |c| c.updated_ms),
                            "",
                        )
                    });
                let delete_hlc = crate::sync_clock::Hlc::from_ms(rec.deleted_at_ms, peer_id);
                if local.is_some()
                    && local_hlc.cmp_total(&delete_hlc) == std::cmp::Ordering::Greater
                {
                    // Concurrent edit after the delete stamp: keep a recoverable copy.
                    if let Some(chat) = &local {
                        let copy_id = format!("{}-conflict-{}", rec.id, rec.deleted_at_ms);
                        if mesh_chat::safe_session_id(&copy_id) {
                            let mut copy = chat.clone();
                            copy.header.id = copy_id.clone();
                            copy.header.title = format!("{} (conflict)", chat.header.title);
                            let _ = mesh_chat::write_merged_session(config_dir, &copy);
                        }
                    }
                }
                let removed = mesh_chat::remove_session_files(config_dir, &rec.id)
                    .map_err(MeshError::Failed)?;
                let _ = mesh_chat::remove_pending_for_session(config_dir, &rec.id);
                log_dirty |= bump_tombstone(&mut log, &ckey, rec.deleted_at_ms);
                let msg_prefix = format!("{}{}/", ItemKind::ChatMsg.prefix(), rec.id);
                let old_len = log.items.len();
                log.items.retain(|k, _| !k.starts_with(&msg_prefix));
                log_dirty |= log.items.len() != old_len;
                let attach_prefix = format!("{}{}/", ItemKind::Attachment.prefix(), rec.id);
                let live_attaches: Vec<String> = log
                    .items
                    .iter()
                    .filter(|(k, m)| k.starts_with(&attach_prefix) && m.gone_at_ms.is_none())
                    .map(|(k, _)| k.clone())
                    .collect();
                for akey in live_attaches {
                    log_dirty |= bump_tombstone(&mut log, &akey, rec.deleted_at_ms);
                }
                if removed || existing_tomb.is_none() {
                    report.chats_deleted += 1;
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
            if log.items.get(&ckey).and_then(|m| m.gone_at_ms).is_some() {
                // Tombstone dominates a concurrent or later edit; keep a copy.
                if let Some(header) = &rec.header {
                    let copy_id = format!("{}-conflict-{}", rec.id, incoming_ts);
                    if mesh_chat::safe_session_id(&copy_id) {
                        let parsed = mesh_chat::merge_chat(None, rec).0;
                        let mut copy = parsed;
                        copy.header.id = copy_id;
                        copy.header.title = format!("{} (conflict)", header.title);
                        let _ = mesh_chat::write_merged_session(config_dir, &copy);
                    }
                }
                continue;
            }
            match mesh_chat::apply_remote_chat_locked(config_dir, rec, false)
                .map_err(MeshError::Failed)?
            {
                ChatApplyOutcome::Deferred => {
                    // Durably queued; cursor may safely advance and drain runs on turn close / startup.
                }
                ChatApplyOutcome::NoOp(_) => {}
                ChatApplyOutcome::Deleted(_) => {
                    // Deletion handled in the deleted branch above.
                }
                ChatApplyOutcome::Applied(merged, _aliases) => {
                    if !crate::chat_sync_policy::chat_sync_allowed(&policy, &merged.header.id) {
                        continue;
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
                        log_dirty |= bump_item(
                            &mut log,
                            &mkey,
                            mesh_chat::message_digest(&wire_msg),
                            None,
                        );
                    }
                    report.chats_applied += 1;
                }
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
            if !mesh_chat::valid_sha256_hex(&rec.sha256) {
                continue;
            }
            if rec.size > local_attach_max {
                report.skipped_by_size += 1;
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
        // Only defer FTS for the device that owns this sync pass. Direct-test
        // and hub apply_page calls for a *peer* config_dir must rebuild now.
        if crate::mesh_sync_pass::in_pass_for(config_dir) {
            crate::mesh_sync_pass::mark_fts_full_rebuild();
            for chat in &delta.chats {
                crate::mesh_sync_pass::mark_fts_dirty_session(&chat.id);
            }
        } else {
            mesh_chat::rebuild_session_search_index(config_dir).map_err(MeshError::Failed)?;
            crate::mesh_sync_pass::note_fts_update();
        }
    }
    if !peer_id.is_empty() {
        let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut log) = read_item_log(config_dir) {
            let mut dirty = false;
            for rec in &delta.skills {
                mark_from_peer(&mut log, &ItemKind::Skill.key(&rec.name), peer_id);
                dirty = true;
            }
            for rec in &delta.prefs {
                mark_from_peer(&mut log, &ItemKind::Pref.key(&rec.key), peer_id);
                dirty = true;
            }
            for rec in &delta.chats {
                mark_from_peer(&mut log, &ItemKind::Chat.key(&rec.id), peer_id);
                dirty = true;
            }
            for rec in &delta.chat_states {
                mark_from_peer(&mut log, &ItemKind::ChatState.key(&rec.id), peer_id);
                dirty = true;
            }
            for rec in &delta.attachments {
                mark_from_peer(&mut log, &attach_key(&rec.session_id, &rec.name), peer_id);
                dirty = true;
            }
            for rec in &delta.editable_items {
                mark_from_peer(
                    &mut log,
                    &editable_doc_key(&rec.kind, &rec.item_id),
                    peer_id,
                );
                dirty = true;
            }
            for copy in &delta.conflict_copies {
                mark_from_peer(
                    &mut log,
                    &ItemKind::ConflictCopy.key(&copy.conflict_id),
                    peer_id,
                );
                dirty = true;
            }
            for rec in &delta.collections {
                mark_from_peer(&mut log, &format!("{}:{}", rec.kind, rec.id), peer_id);
                dirty = true;
            }
            if dirty {
                let _ = write_item_log(config_dir, &log);
            }
        }
    }

    if !delta.collections.is_empty() {
        let applied = mesh_collections::apply_collections(
            config_dir,
            &delta.source_device_id,
            &delta.collections,
            now_ms,
        )
        .map_err(MeshError::Failed)?;
        report.collections_applied = applied;
        if applied > 0 {
            let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut log = read_item_log(config_dir).map_err(MeshError::Failed)?;
            let mut dirty = false;
            for rec in &delta.collections {
                let key = format!("{}:{}", rec.kind, rec.id);
                if rec.deleted {
                    dirty |= bump_tombstone(&mut log, &key, rec.deleted_at_ms.max(1));
                } else {
                    dirty |= bump_item(
                        &mut log,
                        &key,
                        mesh_collections::collection_digest(rec),
                        None,
                    );
                }
            }
            if dirty {
                write_item_log(config_dir, &log).map_err(MeshError::Failed)?;
            }
        }
    }

    // Never pass the literal "local" — that would lock unassigned routines.
    let refresh_id = mesh_collections::local_hub_device_id(config_dir).unwrap_or_default();
    let _ = refresh_items(config_dir, &refresh_id, now_ms);
    if !peer_id.is_empty() || !merged_item_meta.is_empty() {
        let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut log) = read_item_log(config_dir) {
            for (key, (vv, res, hlc)) in &merged_item_meta {
                if let Some(meta) = log.items.get_mut(key) {
                    if let Some(v) = vv {
                        meta.vv = Some(v.clone());
                    }
                    if res.is_some() {
                        meta.resolution_for = res.clone();
                    }
                    if let Some(h) = hlc {
                        meta.edit_hlc = Some(h.clone());
                    }
                }
            }
            if !peer_id.is_empty() {
                for rec in &delta.skills {
                    mark_from_peer(&mut log, &ItemKind::Skill.key(&rec.name), peer_id);
                }
                for rec in &delta.prefs {
                    mark_from_peer(&mut log, &ItemKind::Pref.key(&rec.key), peer_id);
                }
                for rec in &delta.chats {
                    mark_from_peer(&mut log, &ItemKind::Chat.key(&rec.id), peer_id);
                }
                for rec in &delta.chat_states {
                    mark_from_peer(&mut log, &ItemKind::ChatState.key(&rec.id), peer_id);
                }
                for rec in &delta.attachments {
                    mark_from_peer(&mut log, &attach_key(&rec.session_id, &rec.name), peer_id);
                }
                for rec in &delta.editable_items {
                    mark_from_peer(
                        &mut log,
                        &editable_doc_key(&rec.kind, &rec.item_id),
                        peer_id,
                    );
                }
                for copy in &delta.conflict_copies {
                    mark_from_peer(
                        &mut log,
                        &ItemKind::ConflictCopy.key(&copy.conflict_id),
                        peer_id,
                    );
                }
            }
            for rec in &delta.collections {
                mark_from_peer(&mut log, &format!("{}:{}", rec.kind, rec.id), peer_id);
            }
            let _ = write_item_log(config_dir, &log);
        }
    }
    let mut gc_map: BTreeMap<String, (u64, Option<u64>)> = BTreeMap::new();
    if let Ok(log) = read_item_log(config_dir) {
        for (k, m) in &log.items {
            gc_map.insert(k.clone(), (m.rev, m.gone_at_ms));
        }
        let removed = crate::sync_gc::collect_tombstones(config_dir, &mut gc_map, now_ms);
        if !removed.is_empty() {
            let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(mut log) = read_item_log(config_dir) {
                for k in removed {
                    log.items.remove(&k);
                }
                let _ = write_item_log(config_dir, &log);
            }
        }
    }
    Ok(report)
}

/// Apply one incoming attachment blob chunk and record newly materialized
/// targets in the item log so they relay on and track future local deletes.
/// Returns `(complete, written_targets_count)`.
pub fn apply_blob_chunk(config_dir: &Path, chunk: &BlobChunk) -> Result<(bool, usize), MeshError> {
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    if !settings.categories.attachments {
        return Err(MeshError::Locked(
            "Attachment sync is turned off on this device.".into(),
        ));
    }
    let max_bytes = crate::sync_settings::effective_attachment_max_bytes(config_dir);
    if chunk.total_size > max_bytes {
        return Err(MeshError::Failed(
            "Attachment exceeds this device's max attachment size.".into(),
        ));
    }
    let outcome = mesh_chat::receive_blob_chunk(config_dir, chunk).map_err(MeshError::Failed)?;
    if !outcome.complete {
        return Ok((false, 0));
    }
    if !outcome.written_targets.is_empty() {
        let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut log = read_item_log(config_dir).map_err(MeshError::Failed)?;
        let mut dirty = false;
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

/// After a **complete** `cursor_expired` snapshot (every page collected), drop
/// locally held skills the peer no longer lists (tombstones already GC'd on
/// their side). Concurrent local-authored edits stay as recoverable copies.
///
/// Chats are never deleted from omission alone: a sender marking `syncDisabled`
/// or excluding Main must only stop syncing, and explicit chat tombstones still
/// flow through the normal apply path. Call only once the full multi-page
/// snapshot is in `snap_skills` / `snap_chats`.
fn reconcile_expired_snapshot(
    config_dir: &Path,
    snap_skills: &BTreeSet<String>,
    snap_chats: &BTreeSet<String>,
    peer_id: &str,
    now_ms: u64,
    report: &mut ApplyReport,
) -> Result<(), MeshError> {
    let _ = snap_chats; // reserved: omission must not delete chats (syncDisabled).
    let skills_dir = skills_dir(config_dir);
    let _guard = ITEM_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut log = read_item_log(config_dir).map_err(MeshError::Failed)?;
    let mut dirty = false;
    let keys: Vec<(String, ItemMeta)> = log
        .items
        .iter()
        .map(|(k, m)| (k.clone(), m.clone()))
        .collect();
    for (key, meta) in keys {
        if meta.gone_at_ms.is_some() {
            continue;
        }
        let was_remote =
            !meta.held_by.is_empty() || meta.origin_node.as_ref().is_some_and(|o| !o.is_empty());
        if !peer_id.is_empty() {
            let from_this =
                meta.origin_node.as_deref() == Some(peer_id) || meta.held_by.contains(peer_id);
            if !from_this {
                continue;
            }
        } else if !was_remote {
            continue;
        }
        match ItemKind::parse(&key) {
            Some((ItemKind::Skill, name)) if !snap_skills.contains(name) => {
                if archive_synced_skill(&skills_dir, name, now_ms).map_err(MeshError::Failed)? {
                    report.skills_archived += 1;
                }
                dirty |= bump_tombstone(&mut log, &key, now_ms);
            }
            // Chats / chatstate / attachments: never hard-delete from snapshot
            // omission (policy exclusion must not wipe peers).
            _ => {}
        }
    }
    if dirty {
        write_item_log(config_dir, &log).map_err(MeshError::Failed)?;
    }
    Ok(())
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

/// One blob the receiver still needs, with an optional resume offset/bitmap.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingBlob {
    pub sha256: String,
    #[serde(default)]
    pub offset: u64,
    /// Base64 chunk bitmap from an upgraded peer; absent for legacy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitmap: Option<String>,
}

impl MissingBlob {
    pub fn sha(sha256: impl Into<String>) -> Self {
        Self {
            sha256: sha256.into(),
            offset: 0,
            bitmap: None,
        }
    }
}

/// Receipt returned by a peer after accepting a pushed page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PushReceipt {
    /// Content-addressed attachment hashes referenced in the page that the
    /// peer does not yet have locally and expects via [`PeerLink::push_blob_chunk`].
    pub missing_blobs: Vec<MissingBlob>,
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
    /// Peer id this link talks to, used for echo suppression.
    fn peer_id(&self) -> &str {
        ""
    }
    /// Caps this side advertises when pulling.
    fn receiver_caps(&self) -> SyncCaps {
        SyncCaps {
            chat_state: true,
            personal_locations: false,
            attachment_max_bytes: None,
        }
    }
    /// Capability tokens the peer has advertised (e.g. memory_docs).
    fn peer_capabilities(&self) -> PeerCapabilities {
        PeerCapabilities::default()
    }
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
    /// True when sync was skipped because this peer is locally paused.
    pub paused: bool,
}

/// Pull the peer's pages after `cursors.pulled` and merge them, fetch any
/// pending content-addressed attachment blobs, then push this device's pages
/// after `cursors.pushed` (uploading any missing blobs before advancing the
/// cursor). `save` runs after every page, so a crash or a dropped link resumes
/// from the last merged page. Either side may start this: the peer's half is
/// [`export_page`], [`apply_page`], and [`apply_blob_chunk`].
pub fn sync_with_peer(
    me: &Replica<'_>,
    link: &mut dyn PeerLink,
    cursors: &mut PeerCursors,
    now_ms: u64,
    page_bytes: usize,
    save: &mut dyn FnMut(&PeerCursors, &ApplyReport),
) -> Result<SyncRun, MeshError> {
    sync_with_peer_opts(me, link, cursors, now_ms, page_bytes, save, false)
}

/// Like [`sync_with_peer`], optionally pulling deferred large attachments
/// (manual Sync now / on-demand open). Background passes keep `include_lazy` false.
pub fn sync_with_peer_opts(
    me: &Replica<'_>,
    link: &mut dyn PeerLink,
    cursors: &mut PeerCursors,
    now_ms: u64,
    page_bytes: usize,
    save: &mut dyn FnMut(&PeerCursors, &ApplyReport),
    include_lazy: bool,
) -> Result<SyncRun, MeshError> {
    let peer = link.peer_id().to_string();
    let seen = peer_state(me.config_dir, &peer);
    let local_resume = total_resume_generation(me.config_dir);
    let mut peer_resume = seen.peer_resume;
    let fresh = cursors.pulled == SyncCursor::default() && cursors.pushed == SyncCursor::default();
    // A caller that rewound only the pull cursor (a re-enabled chat) gets the
    // same order as a category backfill: settle pending changes, then replay.
    let rewound = cursors.pulled.items == 0 && cursors.pushed.items > 0 && seen.pulled_items > 0;
    if rewound {
        cursors.pulled.items = seen.pulled_items;
    }
    let mut run = sync_pass(
        me,
        link,
        cursors,
        now_ms,
        page_bytes,
        &mut |c, report| {
            if rewound {
                let mut kept = c.clone();
                kept.pulled.items = 0;
                save(&kept, report);
            } else {
                save(c, report);
            }
        },
        include_lazy,
        &mut peer_resume,
    )?;
    let grew = local_resume > seen.local_resume || peer_resume > seen.peer_resume;
    let backfill = grew && !fresh;
    let unsettled = run.more_pending || sync_recovery::is_outbound_paused(me.config_dir);
    if run.paused || (grew && unsettled && !fresh) || (rewound && run.more_pending) {
        if rewound {
            cursors.pulled.items = 0;
        }
        return Ok(run);
    }
    // Pending changes went out in the pass above, so replaying the logs
    // cannot bring back something deleted just before.
    if backfill {
        cursors.pulled = SyncCursor::default();
        cursors.pushed = SyncCursor::default();
    } else if rewound {
        cursors.pulled.items = 0;
    }
    if backfill || rewound {
        save(cursors, &ApplyReport::default());
    }
    update_peer_state(me.config_dir, &peer, |state| {
        state.local_resume = local_resume;
        state.peer_resume = peer_resume;
        state.pulled_items = cursors.pulled.items;
    });
    if backfill || rewound {
        let mut ignored = 0;
        let again = sync_pass(
            me,
            link,
            cursors,
            now_ms,
            page_bytes,
            save,
            include_lazy,
            &mut ignored,
        )?;
        run.pages_pulled += again.pages_pulled;
        run.pages_pushed += again.pages_pushed;
        run.more_pending |= again.more_pending;
        run.snapshot_reset |= again.snapshot_reset;
        run.paused |= again.paused;
        merge_report(&mut run.applied, again.applied);
        let pulled = cursors.pulled.items;
        update_peer_state(me.config_dir, &peer, |state| state.pulled_items = pulled);
    }
    Ok(run)
}

#[allow(clippy::too_many_arguments)]
fn sync_pass(
    me: &Replica<'_>,
    link: &mut dyn PeerLink,
    cursors: &mut PeerCursors,
    now_ms: u64,
    page_bytes: usize,
    save: &mut dyn FnMut(&PeerCursors, &ApplyReport),
    include_lazy: bool,
    peer_resume: &mut u64,
) -> Result<SyncRun, MeshError> {
    let catchup = cursors.pulled.amr == 0
        && cursors.pulled.items == 0
        && cursors.pushed.amr == 0
        && cursors.pushed.items == 0;
    let pass = crate::mesh_sync_pass::SyncPassGuard::begin(me.config_dir, catchup);
    // One scan at the start of the pass; later export_page calls reuse the
    // on-disk item log without a full attachment re-hash when the scan cache hits.
    let _ = refresh_items(me.config_dir, me.device_id, now_ms).map_err(MeshError::Failed)?;
    pass.mark_refresh_done();
    let mut run = SyncRun::default();
    let settings = crate::sync_settings::load_sync_settings(me.config_dir);
    if !link.peer_id().trim().is_empty() && settings.paused_peers.contains(link.peer_id().trim()) {
        run.paused = true;
        run.applied.paused = true;
        return Ok(run);
    }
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
        *peer_resume = page.delta.resume_generation;
        let mut report = {
            // Peer data must not wake a local-write sync loop.
            let _remote = crate::sync_signal::remote_apply();
            apply_page_from(me.store, me.config_dir, &page.delta, now_ms, link.peer_id())?
        };
        // Durable seen-set: survive disconnect / MAX_PAGES_PER_RUN. Reconcile
        // only when this expired snapshot ends (`!more` on a flagged page).
        finish_expired_snapshot_page(
            me.config_dir,
            link.peer_id(),
            &page.delta,
            page.more,
            now_ms,
            &mut report,
        )?;
        run.pages_pulled += 1;
        if report.memory.skipped_locked > 0 {
            // WritesOff or locked private memory: keep the AMR cursor.
            cursors.pulled.items = page.next.items;
        } else {
            cursors.pulled = page.next;
        }
        if !page.more {
            cursors.snapshot_in_progress = false;
        }
        save(cursors, &report);
        merge_report(&mut run.applied, report);
        if !page.more {
            break;
        }
    }
    if !run.more_pending {
        let rec_status = sync_recovery::load_recovery_status(me.config_dir);
        if matches!(
            rec_status.phase,
            RecoveryPhase::Recovering | RecoveryPhase::Resyncing
        ) {
            sync_recovery::mark_recovery_settled(me.config_dir);
        }
    }
    let mut blob_drop: Option<MeshError> = None;
    let download_blobs = settings.categories.attachments && settings.auto_download_attachments;
    if download_blobs {
        for sha256 in mesh_chat::pending_blob_hashes_filtered(me.config_dir, include_lazy) {
            if mesh_chat::blob_retry_waiting(me.config_dir, &sha256, now_ms) {
                continue;
            }
            let mut offset = mesh_chat::partial_blob_len(me.config_dir, &sha256);
            loop {
                match link.pull_blob_chunk(&sha256, offset, chunk_bytes) {
                    Ok(chunk) => {
                        let raw_len = match base64::engine::general_purpose::STANDARD
                            .decode(chunk.data_b64.trim())
                        {
                            Ok(bytes) => bytes.len() as u64,
                            Err(_) => {
                                mesh_chat::note_blob_retry(me.config_dir, &sha256, "corrupt", now_ms);
                                break;
                            }
                        };
                        match apply_blob_chunk(me.config_dir, &chunk) {
                            Ok((complete, written)) => {
                                if complete {
                                    run.applied.attachments_applied += written;
                                    break;
                                }
                                if raw_len == 0 {
                                    mesh_chat::note_blob_retry(me.config_dir, &sha256, "empty", now_ms);
                                    break;
                                }
                                offset = chunk.offset.saturating_add(raw_len);
                            }
                            Err(_) => {
                                mesh_chat::note_blob_retry(me.config_dir, &sha256, "corrupt", now_ms);
                                break;
                            }
                        }
                    }
                    Err(MeshError::Unavailable(why))
                        if why.to_ascii_lowercase().contains("auth")
                            || why.to_ascii_lowercase().contains("pair") =>
                    {
                        break;
                    }
                    Err(MeshError::Unavailable(_)) => break,
                    Err(e) => {
                        mesh_chat::note_blob_retry(me.config_dir, &sha256, "peer", now_ms);
                        blob_drop = Some(e);
                        break;
                    }
                }
            }
        }
    }
    let peer_caps = link.peer_capabilities();
    let send_baseline = peer_caps.memory_docs && !cursors.memory_docs_baseline_sent;
    let mut pushed = 0usize;
    loop {
        if pushed == MAX_PAGES_PER_RUN {
            run.more_pending = true;
            break;
        }
        let mut page = export_page_for_peer(
            me.store,
            me.config_dir,
            cursors.pushed,
            me.device_id,
            now_ms,
            page_bytes,
            Some(link.peer_id()).filter(|s| !s.is_empty()),
            &link.receiver_caps(),
            peer_caps,
            send_baseline,
        )?;
        // Recheck immediately before push: if any included chat became
        // excluded since export started, strip those records.
        strip_excluded_from_page(me.config_dir, &mut page);
        mesh_collections::strip_unsupported_collections(
            &mut page.delta,
            me.config_dir,
            link.peer_id(),
        );
        if page.delta.is_empty() {
            cursors.pushed = page.next;
            if peer_caps.memory_docs {
                cursors.memory_docs_baseline_sent = true;
            }
            save(cursors, &ApplyReport::default());
            break;
        }
        let receipt = link.push(&page)?;
        if settings.categories.attachments {
            for missing in receipt.missing_blobs {
                let mut offset = missing.offset;
                let mut unavailable = false;
                // Upgraded peers may ask for non-contiguous chunks via bitmap; walk
                // missing bits when present, else sequential from offset.
                let mut next_offsets: Vec<u64> = Vec::new();
                if let Some(b64) = missing.bitmap.as_deref() {
                    if let Some(bitmap) = crate::mesh_blob_index::ChunkBitmap::from_base64(b64) {
                        // Need total size from a local probe.
                        if let Ok(Some(probe)) = mesh_chat::read_local_blob_chunk(
                            me.config_dir,
                            &missing.sha256,
                            0,
                            mesh_chat::MIN_BLOB_CHUNK_BYTES,
                        ) {
                            let n = crate::mesh_blob_index::chunk_count(probe.total_size);
                            for i in 0..n {
                                if !bitmap.get(i) {
                                    next_offsets
                                        .push((i as u64) * mesh_chat::BLOB_CHUNK_BYTES as u64);
                                }
                            }
                        }
                    }
                }
                if next_offsets.is_empty() {
                    next_offsets.push(offset);
                }
                for start in next_offsets {
                    offset = start;
                    while let Some(chunk) = mesh_chat::read_local_blob_chunk(
                        me.config_dir,
                        &missing.sha256,
                        offset,
                        chunk_bytes,
                    )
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
                                // Sequential within this requested offset run.
                                if missing.bitmap.is_some() || offset >= total || raw_len == 0 {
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
                if unavailable {
                    break;
                }
            }
        }
        mark_delivered(
            me.config_dir,
            &page_item_keys(&page.delta),
            page.next.items,
            link.peer_id(),
        );
        pushed += 1;
        cursors.pushed = page.next;
        if peer_caps.memory_docs && !page.more {
            cursors.memory_docs_baseline_sent = true;
        }
        crate::sync_gc::record_ack(
            me.config_dir,
            link.peer_id(),
            page.next.items,
            page.next.amr,
            now_ms,
        );
        save(cursors, &ApplyReport::default());
        if !page.more {
            break;
        }
    }
    run.pages_pushed = pushed;
    if let Some(err) = blob_drop {
        return Err(err);
    }
    crate::sync_signal::remote_applied(crate::sync_signal::Applied::of(&run.applied), catchup);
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
    total.memory_docs_applied += page.memory_docs_applied;
    total.memory_docs_deleted += page.memory_docs_deleted;
    total.memory_docs_conflicts += page.memory_docs_conflicts;
    total.paused |= page.paused;
    total.conflicts_created += page.conflicts_created;
    total.conflicts_resolved += page.conflicts_resolved;
    total.skipped_by_category += page.skipped_by_category;
    total.skipped_by_size += page.skipped_by_size;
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
