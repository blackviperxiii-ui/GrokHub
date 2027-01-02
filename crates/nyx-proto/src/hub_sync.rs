//! Hub snapshot build / merge. No secrets. Last-write-wins per record.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::HUB_KIND;

/// Capability flag advertised by peers that support E2EE `SOUL.md` / `USER.md` sync.
pub const CAP_MEMORY_DOCS: &str = "memory_docs";

/// Wire version for incremental encrypted AMR delta sync payloads.
pub const AMR_DELTA_VERSION: u8 = 1;
/// Chunk identifier bound in [`SyncChunkAad`] for AMR delta payloads.
pub const AMR_DELTA_CHUNK_ID: &str = "amr-delta";
/// Prefix of the chunk identifier bound in [`SyncChunkAad`] for attachment blob chunks.
pub const ATTACH_BLOB_CHUNK_PREFIX: &str = "attach-blob:";

/// Causal relationship between two [`VersionVector`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CausalOrder {
    Equal,
    After,
    Before,
    Concurrent,
}

/// Compact per-device logical counter map tracking causal edit ancestry.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VersionVector {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entries: BTreeMap<String, u64>,
}

impl VersionVector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.values().all(|v| *v == 0)
    }

    pub fn get(&self, node_id: &str) -> u64 {
        self.entries.get(node_id).copied().unwrap_or(0)
    }

    /// Increment `node_id`'s logical counter by 1.
    pub fn bump(&mut self, node_id: &str) -> u64 {
        let key = node_id.trim();
        if key.is_empty() {
            return 0;
        }
        let next = self.get(key).saturating_add(1);
        self.entries.insert(key.to_string(), next);
        next
    }

    /// Element-wise max merge with `other`.
    pub fn merge(&mut self, other: &Self) {
        for (node, count) in &other.entries {
            if *count == 0 {
                continue;
            }
            let slot = self.entries.entry(node.clone()).or_insert(0);
            *slot = (*slot).max(*count);
        }
    }

    /// True when every entry in `self` is `>=` the corresponding entry in `other`.
    pub fn dominates(&self, other: &Self) -> bool {
        other.entries.iter().all(|(k, v)| self.get(k) >= *v)
    }

    /// True when `self` dominates `other` and has at least one strictly larger entry.
    pub fn strictly_dominates(&self, other: &Self) -> bool {
        self.dominates(other) && self.entries.iter().any(|(k, v)| *v > other.get(k))
    }

    /// Compare `self` relative to `other`.
    pub fn compare(&self, other: &Self) -> CausalOrder {
        let a_dom = self.dominates(other);
        let b_dom = other.dominates(self);
        match (a_dom, b_dom) {
            (true, true) => CausalOrder::Equal,
            (true, false) => CausalOrder::After,
            (false, true) => CausalOrder::Before,
            (false, false) => CausalOrder::Concurrent,
        }
    }

    pub fn is_concurrent_with(&self, other: &Self) -> bool {
        self.compare(other) == CausalOrder::Concurrent
    }
}

/// Wire form of the mesh hybrid logical clock. Optional on records so older
/// peers keep using `updated_ms` / `deleted_at_ms`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct SyncHlc {
    pub physical_ms: u64,
    #[serde(default)]
    pub logical: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
}

impl SyncHlc {
    pub fn from_ms(physical_ms: u64) -> Self {
        Self {
            physical_ms,
            logical: 0,
            node_id: String::new(),
        }
    }

    pub fn is_zero(&self) -> bool {
        self.physical_ms == 0 && self.logical == 0
    }
}

/// Receiver capabilities advertised on a pull so the sender can withhold
/// opt-in data and skip kinds the peer cannot apply.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncCaps {
    #[serde(default)]
    pub chat_state: bool,
    #[serde(default)]
    pub personal_locations: bool,
    /// Optional per-device max attachment size in bytes advertised to peers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_max_bytes: Option<u64>,
}

/// One helper file listed in a skill bundle. `data_b64` carries the bytes
/// when the file is small enough to ride in the page.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillHelperFile {
    pub rel_path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub data_b64: String,
}

/// Chat archive / trash / restore state. Main ids and `syncDisabled` stay local.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatStateRecord {
    pub id: String,
    /// `active`, `archived`, or `trashed`.
    pub state: String,
    #[serde(default)]
    pub archived_at_ms: u64,
    #[serde(default)]
    pub deleted_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlc: Option<SyncHlc>,
}

/// Tombstone for an allowlisted preference that was removed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GonePref {
    pub key: String,
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlc: Option<SyncHlc>,
}

/// Observed-remove tombstone for one AMR edge add-tag.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrEdgeTombstone {
    pub from: String,
    pub to: String,
    pub rel: String,
    pub tag: String,
    #[serde(default)]
    pub removed_at_ms: u64,
}

/// Tombstone metadata for an explicitly forgotten AMR node.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrSyncTombstone {
    pub forgotten_at_ms: u64,
    pub raw: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlc: Option<SyncHlc>,
}

/// One serialized AMR node record inside an E2EE sync delta.
/// Sealed records are decrypted in memory before E2EE transport and re-sealed
/// under the receiving device's local `at_rest` key on merge.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrSyncNode {
    pub id: String,
    pub markdown: String,
    pub sealed: bool,
    pub updated_ms: u64,
    pub paused: bool,
    pub paused_at_ms: u64,
    #[serde(default)]
    pub tombstone: Option<AmrSyncTombstone>,
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlc: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vv: Option<VersionVector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_for: Option<String>,
}

/// One AMR graph edge inside an E2EE sync delta.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrSyncEdge {
    pub from: String,
    pub to: String,
    pub rel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default)]
    pub removed: bool,
}

/// One user skill (`skills/<name>/SKILL.md`) carried inside an E2EE sync delta.
/// The receiving device MUST validate via `nyx_core::skill::verify_and_record_skill`
/// before activation and quarantine any failing skill.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillSyncRecord {
    pub name: String,
    pub skill_md: String,
    pub updated_ms: u64,
    pub enabled: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled_hlc: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_hlc: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vv: Option<VersionVector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_for: Option<String>,
    /// `None` means a legacy peer omitted the manifest; do not delete helpers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helpers: Option<Vec<SkillHelperFile>>,
}

/// One allowlisted `app.json` preference entry carried inside an E2EE sync delta.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncPrefEntry {
    pub key: String,
    pub value: Value,
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlc: Option<SyncHlc>,
}

/// Synced metadata header for a native chat session. Machine-local `cwd` is
/// intentionally absent so paths never cross the wire.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatSyncHeader {
    pub id: String,
    pub title: String,
    pub created: u64,
    /// Legacy field. Export writes empty; import ignores the value.
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub renamed: bool,
    #[serde(default)]
    pub title_updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub forked_from: String,
}

/// One append-only chat JSONL record identified deterministically by `id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatSyncMessage {
    pub id: String,
    pub ts_ms: u64,
    pub turn_id: String,
    pub seq: u32,
    pub payload: Value,
}

/// Incremental chat session record or deletion tombstone inside an E2EE sync delta.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatSyncRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<ChatSyncHeader>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<ChatSyncMessage>,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub deleted_at_ms: u64,
}

/// Content-addressed attachment metadata or deletion tombstone inside an E2EE sync delta.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentSyncRecord {
    pub session_id: String,
    pub name: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub deleted_at_ms: u64,
}

/// One chunk of a content-addressed attachment blob transferred over `/v1/sync/blob`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlobChunk {
    pub sha256: String,
    pub total_size: u64,
    pub offset: u64,
    pub data_b64: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

/// Generation UUIDs for a peer's two sync logs (`amr/sync-meta` and the item
/// log). Optional for backwards compatibility with legacy peers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncLogIds {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<String>,
}

/// Explicit reset directive returned when a peer's `logId` changed or a
/// requester's cursor is ahead of the sender's current log.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResetRequired {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amr_log_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items_log_id: Option<String>,
    #[serde(default)]
    pub reset_amr: bool,
    #[serde(default)]
    pub reset_items: bool,
}

/// One causal-tracked editable document (`SOUL.md`, `USER.md`, Workboard card, or routine definition).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EditableItemRecord {
    /// `"memory_doc"`, `"workboard_card"`, or `"routine"`.
    pub kind: String,
    pub item_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub content_hash: String,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hlc: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vv: Option<VersionVector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_for: Option<String>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub deleted_at_ms: u64,
}

/// One allowlisted collection item or tombstone inside an E2EE sync delta.
///
/// Payloads are explicit allowlists per kind — never a raw local store dump.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionSyncRecord {
    /// Kind token without trailing colon (`work`, `loop`, `chatpin`, …).
    pub kind: String,
    /// Stable item id without the kind prefix.
    pub id: String,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub hlc: SyncHlc,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<SyncHlc>,
    #[serde(default)]
    pub origin_device: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub deleted_at_ms: u64,
    /// Allowlisted payload; absent on tombstones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

/// A synced E2EE conflict copy created when concurrent differing edits collide.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncConflictCopy {
    pub conflict_id: String,
    /// `"skill"`, `"amr_node"`, `"memory_doc"`, `"workboard_card"`, or `"routine"`.
    pub kind: String,
    pub item_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub other_body: String,
    #[serde(default)]
    pub other_hash: String,
    #[serde(default)]
    pub other_device: String,
    #[serde(default)]
    pub other_updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_hlc: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_vv: Option<VersionVector>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blob_refs: Vec<String>,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_hlc: Option<SyncHlc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_vv: Option<VersionVector>,
}

/// Synced memory document record (`SOUL.md` or `USER.md`) or explicit deletion tombstone.
/// `MEMORY.md` is intentionally excluded because structured facts sync via AMR CRDT
/// and project `MEMORY.md` files are workspace-local.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MemoryDocSyncRecord {
    pub name: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub content_hash: String,
    pub hlc: SyncHlc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_rev: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub deleted_at_ms: u64,
}

/// Incremental encrypted sync delta emitted by `/v1/sync/delta?since=<cursor>`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrDelta {
    pub version: u8,
    pub source_device_id: String,
    pub since_cursor: u64,
    pub next_cursor: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amr_log_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items_log_id: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub snapshot: bool,
    #[serde(default)]
    pub nodes: Vec<AmrSyncNode>,
    #[serde(default)]
    pub edges: Vec<AmrSyncEdge>,
    #[serde(default)]
    pub skills: Vec<SkillSyncRecord>,
    #[serde(default)]
    pub prefs: Vec<SyncPrefEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chats: Vec<ChatSyncRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentSyncRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat_states: Vec<ChatStateRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone_prefs: Vec<GonePref>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edge_tombstones: Vec<AmrEdgeTombstone>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub editable_items: Vec<EditableItemRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflict_copies: Vec<SyncConflictCopy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caps: Option<SyncCaps>,
    /// Workboard, open loops, pins, notices, Print Lab, learning, routines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<CollectionSyncRecord>,
    #[serde(default)]
    pub cursor_expired: bool,
    /// True on the first page of a `cursor_expired` snapshot.
    #[serde(default, skip_serializing_if = "is_false")]
    pub snapshot_start: bool,
    /// True when every page of this `cursor_expired` snapshot so far listed
    /// all of the sender's live skills. Receivers reconcile skills only then.
    #[serde(default, skip_serializing_if = "is_false")]
    pub snapshot_covers_skills: bool,
    /// Sum of the sender's category resume generations. Growth tells the
    /// peer to replay both logs so newly enabled categories fill in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub resume_generation: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_docs: Vec<MemoryDocSyncRecord>,
}

impl AmrDelta {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
            && self.edges.is_empty()
            && self.skills.is_empty()
            && self.prefs.is_empty()
            && self.chats.is_empty()
            && self.attachments.is_empty()
            && self.chat_states.is_empty()
            && self.gone_prefs.is_empty()
            && self.edge_tombstones.is_empty()
            && self.editable_items.is_empty()
            && self.conflict_copies.is_empty()
            && self.collections.is_empty()
            && self.memory_docs.is_empty()
    }
}

/// Summary of mutations applied by a CRDT delta merge.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrMergeSummary {
    pub added: usize,
    pub updated: usize,
    pub tombstoned: usize,
    pub paused_updated: usize,
    pub edges_added: usize,
    #[serde(default)]
    pub backup_dir: Option<String>,
    pub skipped_locked: usize,
    #[serde(default)]
    pub skills_synced: usize,
    #[serde(default)]
    pub skills_quarantined: usize,
    #[serde(default)]
    pub prefs_synced: usize,
    #[serde(default)]
    pub chats_synced: usize,
    #[serde(default)]
    pub chats_deleted: usize,
    #[serde(default)]
    pub attachments_synced: usize,
    #[serde(default)]
    pub attachments_deleted: usize,
    #[serde(default)]
    pub memory_docs_synced: usize,
    #[serde(default)]
    pub memory_docs_deleted: usize,
    #[serde(default)]
    pub memory_docs_conflicts: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubMemoryFile {
    pub name: String,
    pub content: String,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSnapshot {
    pub kind: String,
    pub from_device_id: String,
    pub from_device_name: String,
    pub exported_at: u64,
    pub threads: Vec<Value>,
    pub workboard: Value,
    pub skills: Vec<Value>,
    pub automations: Vec<Value>,
    pub memory_files: Vec<HubMemoryFile>,
}

pub fn is_hub_snapshot(v: &Value) -> bool {
    v.get("kind").and_then(|k| k.as_str()) == Some(HUB_KIND)
}

pub fn build_hub_snapshot(
    device_id: &str,
    device_name: &str,
    exported_at: u64,
    threads: Vec<Value>,
    workboard: Value,
    skills: Vec<Value>,
    automations: Vec<Value>,
    memory_files: Vec<HubMemoryFile>,
) -> HubSnapshot {
    let threads = threads
        .into_iter()
        .take(40)
        .map(|mut t| {
            if let Some(msgs) = t.get_mut("messages").and_then(|m| m.as_array_mut()) {
                let n = msgs.len();
                if n > 80 {
                    *msgs = msgs.split_off(n - 80);
                }
            }
            t
        })
        .collect();
    HubSnapshot {
        kind: HUB_KIND.into(),
        from_device_id: device_id.into(),
        from_device_name: device_name.into(),
        exported_at,
        threads,
        workboard,
        skills: skills.into_iter().take(80).collect(),
        automations: automations.into_iter().take(80).collect(),
        memory_files: memory_files
            .into_iter()
            .map(|f| HubMemoryFile {
                name: f.name.chars().take(80).collect(),
                content: f.content.chars().take(200_000).collect(),
                updated_at: f.updated_at,
            })
            .collect(),
    }
}

pub fn merge_hub_snapshots(local: &HubSnapshot, remote: &HubSnapshot) -> HubSnapshot {
    let mut files = std::collections::BTreeMap::new();
    for f in local.memory_files.iter().chain(remote.memory_files.iter()) {
        if f.name.is_empty() {
            continue;
        }
        let prev = files.get(&f.name);
        if prev
            .map(|p: &HubMemoryFile| f.updated_at >= p.updated_at)
            .unwrap_or(true)
        {
            files.insert(f.name.clone(), f.clone());
        }
    }
    HubSnapshot {
        kind: HUB_KIND.into(),
        from_device_id: local.from_device_id.clone(),
        from_device_name: local.from_device_name.clone(),
        exported_at: local.exported_at.max(remote.exported_at),
        threads: merge_by_id(&local.threads, &remote.threads),
        workboard: merge_workboard(&local.workboard, &remote.workboard),
        skills: merge_by_id(&local.skills, &remote.skills),
        automations: merge_by_id(&local.automations, &remote.automations),
        memory_files: files.into_values().collect(),
    }
}

fn merge_workboard(local: &Value, remote: &Value) -> Value {
    let local_items = local
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let remote_items = remote
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    json!({ "items": merge_by_id(&local_items, &remote_items) })
}

fn merge_by_id(local: &[Value], remote: &[Value]) -> Vec<Value> {
    let mut map = std::collections::BTreeMap::new();
    for row in local.iter().chain(remote.iter()) {
        let Some(id) = row.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let t = row
            .get("updatedAt")
            .or_else(|| row.get("createdAt"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        match map.get(id) {
            Some((_, prev_t)) if *prev_t > t => {}
            _ => {
                map.insert(id.to_string(), (row.clone(), t));
            }
        }
    }
    map.into_values().map(|(v, _)| v).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_and_merge_last_write() {
        let local = build_hub_snapshot(
            "d1",
            "cabin",
            10,
            vec![json!({"id":"t1","updatedAt":1,"messages":[{"role":"user"}]})],
            json!({"items":[{"id":"w1","updatedAt":1}]}),
            vec![],
            vec![],
            vec![HubMemoryFile {
                name: "MEMORY.md".into(),
                content: "old".into(),
                updated_at: 1,
            }],
        );
        let remote = build_hub_snapshot(
            "d2",
            "pi",
            20,
            vec![json!({"id":"t1","updatedAt":9,"messages":[{"role":"assistant"}]})],
            json!({"items":[{"id":"w1","updatedAt":9}]}),
            vec![],
            vec![],
            vec![HubMemoryFile {
                name: "MEMORY.md".into(),
                content: "new".into(),
                updated_at: 9,
            }],
        );
        let m = merge_hub_snapshots(&local, &remote);
        assert_eq!(m.kind, HUB_KIND);
        assert_eq!(m.threads[0]["updatedAt"], 9);
        assert_eq!(m.memory_files[0].content, "new");
        assert!(is_hub_snapshot(&json!({"kind": HUB_KIND})));
    }

    #[test]
    fn amr_delta_roundtrips_with_tombstone_and_edges() {
        let delta = AmrDelta {
            version: AMR_DELTA_VERSION,
            source_device_id: "hub-1".into(),
            since_cursor: 2,
            next_cursor: 5,
            amr_log_id: Some("11111111-1111-4111-8111-111111111111".into()),
            items_log_id: Some("22222222-2222-4222-8222-222222222222".into()),
            snapshot: true,
            nodes: vec![AmrSyncNode {
                id: "fact-tea".into(),
                markdown: String::new(),
                sealed: false,
                updated_ms: 1000,
                paused: false,
                paused_at_ms: 0,
                tombstone: Some(AmrSyncTombstone {
                    forgotten_at_ms: 2000,
                    raw: "forgotten: 2026-10-07T00:00:00Z\n".into(),
                    hlc: None,
                }),
                rev: 5,
                hlc: None,
                ..AmrSyncNode::default()
            }],
            edges: vec![AmrSyncEdge {
                from: "fact-new".into(),
                to: "fact-tea".into(),
                rel: "supersedes".into(),
                tag: None,
                removed: false,
            }],
            skills: vec![],
            prefs: vec![],
            chats: vec![],
            attachments: vec![],
            ..AmrDelta::default()
        };
        assert!(!delta.is_empty());
        let raw = serde_json::to_string(&delta).unwrap();
        let decoded: AmrDelta = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded, delta);
        assert!(AmrDelta::default().is_empty());
    }

    #[test]
    fn chats_attachments_and_blob_chunk_roundtrip_and_keep_legacy_compat() {
        let delta = AmrDelta {
            version: AMR_DELTA_VERSION,
            source_device_id: "hub-a".into(),
            since_cursor: 0,
            next_cursor: 3,
            amr_log_id: None,
            items_log_id: None,
            snapshot: false,
            chats: vec![ChatSyncRecord {
                id: "shell-chat-1".into(),
                header: Some(ChatSyncHeader {
                    id: "shell-chat-1".into(),
                    title: "Trip notes".into(),
                    created: 1_700_000_000_000,
                    model: "grok-4.7".into(),
                    renamed: true,
                    title_updated_ms: 1_700_000_001_000,
                    forked_from: String::new(),
                }),
                messages: vec![ChatSyncMessage {
                    id: "abc123".into(),
                    ts_ms: 1_700_000_002_000,
                    turn_id: "t1".into(),
                    seq: 0,
                    payload: json!({"type": "message", "role": "user", "content": []}),
                }],
                updated_ms: 1_700_000_002_000,
                deleted: false,
                deleted_at_ms: 0,
            }],
            attachments: vec![AttachmentSyncRecord {
                session_id: "shell-chat-1".into(),
                name: "map.png".into(),
                sha256: "a".repeat(64),
                size: 42,
                updated_ms: 1_700_000_002_000,
                deleted: false,
                deleted_at_ms: 0,
            }],
            ..AmrDelta::default()
        };
        assert!(!delta.is_empty());
        let raw = serde_json::to_string(&delta).unwrap();
        let decoded: AmrDelta = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded, delta);
        assert!(!raw.contains("\"cwd\""));

        let legacy = json!({
            "version": 1,
            "sourceDeviceId": "hub-old",
            "sinceCursor": 0,
            "nextCursor": 1
        });
        let legacy_decoded: AmrDelta = serde_json::from_value(legacy).unwrap();
        assert!(legacy_decoded.is_empty());

        let chunk = BlobChunk {
            sha256: "b".repeat(64),
            total_size: 10,
            offset: 0,
            data_b64: "AQID".into(),
        };
        let chunk_raw = serde_json::to_string(&chunk).unwrap();
        let chunk_decoded: BlobChunk = serde_json::from_str(&chunk_raw).unwrap();
        assert_eq!(chunk_decoded, chunk);
    }
}
