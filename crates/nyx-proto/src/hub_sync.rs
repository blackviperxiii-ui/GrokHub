//! Hub snapshot build / merge. No secrets. Last-write-wins per record.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::HUB_KIND;

/// Wire version for incremental encrypted AMR delta sync payloads.
pub const AMR_DELTA_VERSION: u8 = 1;
/// Chunk identifier bound in [`SyncChunkAad`] for AMR delta payloads.
pub const AMR_DELTA_CHUNK_ID: &str = "amr-delta";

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
}

impl AmrDelta {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
            && self.edges.is_empty()
            && self.skills.is_empty()
            && self.prefs.is_empty()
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
        };
        assert!(!delta.is_empty());
        let raw = serde_json::to_string(&delta).unwrap();
        let decoded: AmrDelta = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded, delta);
        assert!(AmrDelta::default().is_empty());
    }
}
