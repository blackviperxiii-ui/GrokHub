//! Tombstone garbage collection for the mesh item log.
//!
//! A tombstone is removed when every non-revoked peer has acked past it and
//! 30 days have passed, or after 90 days even if a peer is silent. Revoked
//! peers do not block collection. A peer whose cursor is older than the
//! collected watermark gets `cursor_expired` and must snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const ACK_FILE: &str = "mesh-tombstone-acks.json";
pub const GC_AFTER_ACK_MS: u64 = 30 * 24 * 60 * 60 * 1000;
pub const GC_FALLBACK_MS: u64 = 90 * 24 * 60 * 60 * 1000;
const PEERS_FILE: &str = "fleet-sync-cursors.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AckFile {
    #[serde(default)]
    peers: BTreeMap<String, PeerAck>,
    #[serde(default)]
    gc_items_watermark: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeerAck {
    #[serde(default)]
    items: u64,
    #[serde(default)]
    amr: u64,
    #[serde(default)]
    at_ms: u64,
}

fn ack_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join(ACK_FILE)
}

fn read_acks(config_dir: &Path) -> AckFile {
    fs::read_to_string(ack_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_acks(config_dir: &Path, acks: &AckFile) -> Result<(), String> {
    let body = serde_json::to_vec_pretty(acks).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&ack_path(config_dir), &body)
}

/// Record that `peer_id` has received our logs through these cursors.
pub fn record_ack(config_dir: &Path, peer_id: &str, items: u64, amr: u64, now_ms: u64) {
    if peer_id.trim().is_empty() {
        return;
    }
    let mut acks = read_acks(config_dir);
    let entry = acks.peers.entry(peer_id.to_string()).or_default();
    entry.items = entry.items.max(items);
    entry.amr = entry.amr.max(amr);
    entry.at_ms = now_ms;
    let _ = write_acks(config_dir, &acks);
}

fn known_peers(config_dir: &Path) -> BTreeSet<String> {
    let mut peers = BTreeSet::new();
    if let Ok(raw) = fs::read_to_string(config_dir.join(PEERS_FILE))
        && let Ok(map) = serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&raw)
    {
        peers.extend(map.into_keys());
    }
    let acks = read_acks(config_dir);
    peers.extend(acks.peers.keys().cloned());
    peers
}

/// True when `since_items` is older than tombstones already collected.
pub fn cursor_expired(config_dir: &Path, since_items: u64) -> bool {
    let acks = read_acks(config_dir);
    acks.gc_items_watermark > 0 && since_items < acks.gc_items_watermark
}

pub fn gc_watermark(config_dir: &Path) -> u64 {
    read_acks(config_dir).gc_items_watermark
}

/// Drop tombstones that every live peer has acked (plus 30 days) or that
/// are older than 90 days. Returns keys removed.
pub fn collect_tombstones(
    config_dir: &Path,
    items: &mut BTreeMap<String, (u64, Option<u64>)>,
    now_ms: u64,
) -> Vec<String> {
    let mut acks = read_acks(config_dir);
    let peers = known_peers(config_dir);
    let mut removed = Vec::new();
    let mut watermark = acks.gc_items_watermark;
    let keys: Vec<String> = items.keys().cloned().collect();
    for key in keys {
        let Some((rev, Some(gone_at))) = items.get(&key).copied() else {
            continue;
        };
        let age = now_ms.saturating_sub(gone_at);
        let all_acked = !peers.is_empty()
            && peers
                .iter()
                .all(|p| acks.peers.get(p).is_some_and(|a| a.items >= rev));
        let collect = (all_acked && age >= GC_AFTER_ACK_MS) || age >= GC_FALLBACK_MS;
        if collect {
            items.remove(&key);
            watermark = watermark.max(rev);
            removed.push(key);
        }
    }
    if !removed.is_empty() {
        acks.gc_items_watermark = watermark;
        let _ = write_acks(config_dir, &acks);
    }
    removed
}

/// Drop a revoked peer so it no longer blocks tombstone collection.
pub fn forget_peer(config_dir: &Path, peer_id: &str) {
    if peer_id.trim().is_empty() {
        return;
    }
    let mut acks = read_acks(config_dir);
    if acks.peers.remove(peer_id).is_some() {
        let _ = write_acks(config_dir, &acks);
    }
}

/// Test helper: pretend `peer_id` is a live paired peer even without a cursors file.
pub fn note_peer(config_dir: &Path, peer_id: &str) {
    let mut acks = read_acks(config_dir);
    acks.peers.entry(peer_id.to_string()).or_default();
    let _ = write_acks(config_dir, &acks);
}
