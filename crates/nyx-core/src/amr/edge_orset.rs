//! Observed-remove set for AMR edges. Each add carries a unique tag.
//! A tombstone removes only the tags it observed; a concurrent re-add
//! with a new tag survives. Deleting a node tombstones incident edges.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hub_sync::{AmrEdgeTombstone, AmrSyncEdge};

const FILE: &str = "edge-orset.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EdgeOrSet {
    #[serde(default)]
    live: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    dead: BTreeMap<String, BTreeSet<String>>,
}

fn path(root: &Path) -> PathBuf {
    root.join("edges").join(FILE)
}

fn edge_id(from: &str, rel: &str, to: &str) -> String {
    format!("{from}|{rel}|{to}")
}

fn load(root: &Path) -> EdgeOrSet {
    fs::read_to_string(path(root))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save(root: &Path, set: &EdgeOrSet) -> Result<(), String> {
    let dir = root.join("edges");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(set).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&path(root), &body)
}

fn migrate_jsonl(root: &Path, set: &mut EdgeOrSet) {
    let path = root.join("edges").join("edges.jsonl");
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (Some(from), Some(rel), Some(to)) = (
            v.get("from").and_then(|x| x.as_str()),
            v.get("rel").and_then(|x| x.as_str()),
            v.get("to").and_then(|x| x.as_str()),
        ) else {
            continue;
        };
        let key = edge_id(from, rel, to);
        if live_tags(set, &key).is_empty() {
            let tag = format!("legacy:{key}");
            set.live.entry(key).or_default().insert(tag);
        }
    }
}

fn live_tags(set: &EdgeOrSet, key: &str) -> BTreeSet<String> {
    let live = set.live.get(key).cloned().unwrap_or_default();
    let dead = set.dead.get(key).cloned().unwrap_or_default();
    live.difference(&dead).cloned().collect()
}

/// Record a local add. Returns the new tag.
pub fn add_local(root: &Path, from: &str, rel: &str, to: &str, tag: &str) -> Result<(), String> {
    let mut set = load(root);
    migrate_jsonl(root, &mut set);
    let key = edge_id(from, rel, to);
    set.live.entry(key).or_default().insert(tag.to_string());
    save(root, &set)
}

/// Ensure every jsonl edge has at least one live tag (legacy migration).
pub fn ensure_legacy(root: &Path, edges: &[(String, String, String)]) -> Result<(), String> {
    let mut set = load(root);
    let mut dirty = false;
    for (from, rel, to) in edges {
        let key = edge_id(from, rel, to);
        if live_tags(&set, &key).is_empty() {
            let tag = format!("legacy:{key}");
            set.live.entry(key).or_default().insert(tag);
            dirty = true;
        }
    }
    if dirty {
        save(root, &set)?;
    }
    Ok(())
}

/// Live edges reconstructed from the OR-set.
pub fn live_edges(root: &Path) -> Vec<(String, String, String, String)> {
    let set = load(root);
    let mut out = Vec::new();
    for key in set.live.keys() {
        let tags = live_tags(&set, key);
        let Some(tag) = tags.iter().next() else {
            continue;
        };
        let mut parts = key.splitn(3, '|');
        let (Some(from), Some(rel), Some(to)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        out.push((
            from.to_string(),
            rel.to_string(),
            to.to_string(),
            tag.clone(),
        ));
    }
    out
}

pub fn export_edges(root: &Path) -> (Vec<AmrSyncEdge>, Vec<AmrEdgeTombstone>) {
    let _ = live_edges(root);
    let set = load(root);
    let mut edges = Vec::new();
    let mut tombs = Vec::new();
    for (key, tags) in &set.live {
        let live = live_tags(&set, key);
        let mut parts = key.splitn(3, '|');
        let (Some(from), Some(rel), Some(to)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        for tag in tags {
            if live.contains(tag) {
                edges.push(AmrSyncEdge {
                    from: from.to_string(),
                    to: to.to_string(),
                    rel: rel.to_string(),
                    tag: Some(tag.clone()),
                    removed: false,
                });
            }
        }
    }
    for (key, tags) in &set.dead {
        let mut parts = key.splitn(3, '|');
        let (Some(from), Some(rel), Some(to)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        for tag in tags {
            tombs.push(AmrEdgeTombstone {
                from: from.to_string(),
                to: to.to_string(),
                rel: rel.to_string(),
                tag: tag.clone(),
                removed_at_ms: 0,
            });
        }
    }
    (edges, tombs)
}

pub fn merge_remote(
    root: &Path,
    edges: &[AmrSyncEdge],
    tombs: &[AmrEdgeTombstone],
) -> Result<usize, String> {
    let mut set = load(root);
    migrate_jsonl(root, &mut set);
    let mut added = 0usize;
    for edge in edges {
        let tag = edge
            .tag
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| format!("legacy:{}", edge_id(&edge.from, &edge.rel, &edge.to)));
        let key = edge_id(&edge.from, &edge.rel, &edge.to);
        if edge.removed {
            set.dead.entry(key).or_default().insert(tag);
            continue;
        }
        if set.live.entry(key.clone()).or_default().insert(tag.clone()) {
            added += 1;
        }
        let _ = key;
        let _ = tag;
    }
    for tomb in tombs {
        let key = edge_id(&tomb.from, &tomb.rel, &tomb.to);
        set.dead
            .entry(key.clone())
            .or_default()
            .insert(tomb.tag.clone());
        if let Some(live) = set.live.get_mut(&key) {
            live.remove(&tomb.tag);
        }
    }
    save(root, &set)?;
    rewrite_jsonl(root, &set)?;
    Ok(added)
}

/// Tombstone every live tag of edges that touch `node_id`.
pub fn tombstone_incident(root: &Path, node_id: &str) -> Result<Vec<AmrEdgeTombstone>, String> {
    let set = load(root);
    let mut tombs = Vec::new();
    let keys: Vec<String> = set.live.keys().cloned().collect();
    for key in keys {
        let mut parts = key.splitn(3, '|');
        let (Some(from), Some(rel), Some(to)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if from != node_id && to != node_id {
            continue;
        }
        let tags = remove_observed(root, from, rel, to)?;
        for tag in tags {
            tombs.push(AmrEdgeTombstone {
                from: from.to_string(),
                to: to.to_string(),
                rel: rel.to_string(),
                tag,
                removed_at_ms: 0,
            });
        }
    }
    let set = load(root);
    save(root, &set)?;
    rewrite_jsonl(root, &set)?;
    Ok(tombs)
}

/// Observed-remove of currently live tags for one edge.
pub fn remove_observed(
    root: &Path,
    from: &str,
    rel: &str,
    to: &str,
) -> Result<Vec<String>, String> {
    let mut set = load(root);
    migrate_jsonl(root, &mut set);
    let key = edge_id(from, rel, to);
    let tags: Vec<String> = live_tags(&set, &key).into_iter().collect();
    for tag in &tags {
        set.dead.entry(key.clone()).or_default().insert(tag.clone());
    }
    save(root, &set)?;
    rewrite_jsonl(root, &set)?;
    Ok(tags)
}

fn rewrite_jsonl(root: &Path, set: &EdgeOrSet) -> Result<(), String> {
    let dir = root.join("edges");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut lines = Vec::new();
    for key in set.live.keys() {
        if live_tags(set, key).is_empty() {
            continue;
        }
        let mut parts = key.splitn(3, '|');
        let (Some(from), Some(rel), Some(to)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        lines.push(serde_json::json!({ "from": from, "to": to, "rel": rel }).to_string());
    }
    lines.sort();
    lines.dedup();
    let body = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    crate::work_file::write_private_atomic(&dir.join("edges.jsonl"), body.as_bytes())
}
