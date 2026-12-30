//! Encrypted mesh sync wire types. No secrets.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Capability flag advertised by peers that support E2EE `SOUL.md` / `USER.md` sync.
pub const CAP_MEMORY_DOCS: &str = "memory_docs";

/// Wire version for incremental encrypted AMR delta sync payloads.
pub const AMR_DELTA_VERSION: u8 = 1;
/// Chunk identifier bound in [`SyncChunkAad`] for AMR delta payloads.
pub const AMR_DELTA_CHUNK_ID: &str = "amr-delta";
/// Prefix of the chunk identifier bound in [`SyncChunkAad`] for attachment blob chunks.
pub const ATTACH_BLOB_CHUNK_PREFIX: &str = "attach-blob:";

/// Tombstone metadata for an explicitly forgotten AMR node.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrSyncTombstone {
    pub forgotten_at_ms: u64,
    pub raw: String,
}

/// One serialized AMR node record inside an E2EE sync delta.
/// Sealed records are decrypted in memory before E2EE transport and re-sealed
/// under the receiving device's local `at_rest` key on merge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
}

/// One AMR graph edge inside an E2EE sync delta.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AmrSyncEdge {
    pub from: String,
    pub to: String,
    pub rel: String,
}

/// One user skill (`skills/<name>/SKILL.md`) carried inside an E2EE sync delta.
/// The receiving device MUST validate via `nyx_core::skill::verify_and_record_skill`
/// before activation and quarantine any failing skill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillSyncRecord {
    pub name: String,
    pub skill_md: String,
    pub updated_ms: u64,
    pub enabled: bool,
    #[serde(default)]
    pub archived: bool,
}

/// One allowlisted `app.json` preference entry carried inside an E2EE sync delta.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncPrefEntry {
    pub key: String,
    pub value: Value,
    pub updated_ms: u64,
}

/// Synced metadata header for a native chat session. Machine-local `cwd` is
/// intentionally absent so paths never cross the wire.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatSyncHeader {
    pub id: String,
    pub title: String,
    pub created: u64,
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

/// Hybrid Logical Clock timestamp for deterministic conflict ordering across devices.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub struct SyncHlc {
    pub wall_ms: u64,
    pub logical: u32,
    pub device_id: String,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn amr_delta_roundtrips_with_tombstone_and_edges() {
        let delta = AmrDelta {
            version: AMR_DELTA_VERSION,
            source_device_id: "hub-1".into(),
            since_cursor: 2,
            next_cursor: 5,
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
                }),
                rev: 5,
            }],
            edges: vec![AmrSyncEdge {
                from: "fact-new".into(),
                to: "fact-tea".into(),
                rel: "supersedes".into(),
            }],
            skills: vec![],
            prefs: vec![],
            chats: vec![],
            attachments: vec![],
            memory_docs: vec![],
        };
        assert!(!delta.is_empty());
        let raw = serde_json::to_string(&delta).unwrap();
        assert!(!raw.contains("memoryDocs"));
        let decoded: AmrDelta = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded, delta);
        assert!(AmrDelta::default().is_empty());
    }

    #[test]
    fn memory_doc_record_roundtrips_and_keeps_legacy_compat() {
        let delta = AmrDelta {
            version: AMR_DELTA_VERSION,
            source_device_id: "hub-a".into(),
            since_cursor: 0,
            next_cursor: 1,
            memory_docs: vec![MemoryDocSyncRecord {
                name: "SOUL.md".into(),
                content: "# Soul\n\nBe concise.\n".into(),
                content_hash: "a".repeat(64),
                hlc: SyncHlc {
                    wall_ms: 1_700_000_000_000,
                    logical: 2,
                    device_id: "hub-a".into(),
                },
                parent_rev: Some("b".repeat(64)),
                is_default: false,
                deleted: false,
                deleted_at_ms: 0,
            }],
            ..AmrDelta::default()
        };
        assert!(!delta.is_empty());
        let raw = serde_json::to_string(&delta).unwrap();
        let decoded: AmrDelta = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded, delta);

        let legacy = json!({
            "version": 1,
            "sourceDeviceId": "hub-old",
            "sinceCursor": 0,
            "nextCursor": 1
        });
        let legacy_decoded: AmrDelta = serde_json::from_value(legacy).unwrap();
        assert!(legacy_decoded.is_empty());
        assert!(legacy_decoded.memory_docs.is_empty());
    }

    #[test]
    fn chats_attachments_and_blob_chunk_roundtrip_and_keep_legacy_compat() {
        let delta = AmrDelta {
            version: AMR_DELTA_VERSION,
            source_device_id: "hub-a".into(),
            since_cursor: 0,
            next_cursor: 3,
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
