//! `nyx-hub sync`: CLI equivalent of `/sync` over the E2EE mesh.
//!
//! Purges any legacy plaintext `hub-state.json` snapshot first, then syncs with
//! every paired device over pinned TLS + E2EE (`HttpPeerLink` +
//! `mesh_sync::sync_with_peer`). Offline peers are not errors (exit code 0).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use nyx_core::fleet_reconnect::{
    candidate_base_url, load_peers, resolve_candidates, TransportPath,
};
use nyx_core::fleet_remote::cloudflare_access_headers;
use nyx_core::mesh_sync::{MeshError, PeerCapabilities, PeerCursors, Replica, SyncCursor};
use nyx_core::{http, load_hub_state, now_ms};
use serde::{Deserialize, Serialize};

const SYNC_CURSORS_FILE: &str = "fleet-sync-cursors.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CliPeerSyncMeta {
    #[serde(default)]
    local_device_id: String,
    #[serde(default)]
    remote_cursor: u64,
    #[serde(default)]
    local_pushed_cursor: u64,
    #[serde(default)]
    remote_items_cursor: u64,
    #[serde(default)]
    local_pushed_items_cursor: u64,
    #[serde(default)]
    sync_epoch: u64,
    #[serde(default)]
    last_sync_at: Option<u64>,
    #[serde(default)]
    last_sync_error: Option<String>,
    #[serde(default)]
    quarantined_skills: Vec<String>,
    #[serde(default)]
    sync_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mesh_advert: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mesh_advert_at: Option<u64>,
    #[serde(default)]
    last_replayed_resume_generation: u64,
    #[serde(default)]
    replay_target_generation: u64,
    #[serde(default)]
    replay_in_progress: bool,
    #[serde(default)]
    replay_saved_items_cursor: u64,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    peer_capabilities: Vec<String>,
    #[serde(default)]
    memory_docs_baseline_sent: bool,
}

fn load_cursors(config_dir: &Path) -> BTreeMap<String, CliPeerSyncMeta> {
    let raw = match std::fs::read_to_string(config_dir.join(SYNC_CURSORS_FILE)) {
        Ok(raw) => raw,
        Err(_) => return BTreeMap::new(),
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_cursors(config_dir: &Path, map: &BTreeMap<String, CliPeerSyncMeta>) {
    if let Ok(body) = serde_json::to_string_pretty(map) {
        let _ = std::fs::create_dir_all(config_dir);
        let _ = nyx_core::work_file::write_private_atomic(
            &config_dir.join(SYNC_CURSORS_FILE),
            body.as_bytes(),
        );
    }
}

fn join_opts() -> http::Opts {
    http::Opts {
        connect: Duration::from_secs(3),
        read: Some(Duration::from_secs(5)),
        overall: Some(Duration::from_secs(10)),
        redirects: 0,
        ..Default::default()
    }
}

/// Format a concise plain-text summary for CLI output.
pub fn format_summary(synced: usize, offline: usize, paused: usize, failed: usize) -> String {
    if synced == 0 && offline == 0 && paused == 0 && failed == 0 {
        return "No paired devices yet. Pair a computer on Devices first.".into();
    }
    let mut parts = Vec::new();
    if synced > 0 {
        parts.push(format!("{synced} synced"));
    }
    if offline > 0 {
        parts.push(format!("{offline} offline"));
    }
    if paused > 0 {
        parts.push(format!("{paused} paused"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if failed > 0 {
        format!("Encrypted sync finished with issues: {}.", parts.join(", "))
    } else if synced == 0 && offline > 0 {
        let noun = if offline == 1 { "device" } else { "devices" };
        format!("Encrypted sync: {offline} {noun} offline (changes will sync when reachable).")
    } else if synced == 0 && paused > 0 {
        let noun = if paused == 1 { "device" } else { "devices" };
        format!("Encrypted sync paused for {paused} paired {noun}.")
    } else {
        format!("Encrypted sync complete: {}.", parts.join(", "))
    }
}

/// Execute `nyx-hub sync` against `config_dir` and return a process exit code.
pub fn run(config_dir: &Path) -> i32 {
    let state_path = config_dir.join("hub-state.json");
    let purge = nyx_core::state::purge_legacy_hub_snapshots(&state_path);
    for err in &purge.failed {
        eprintln!("hub sync: {err}");
    }
    let peers = load_peers(config_dir);
    if peers.is_empty() {
        println!("{}", format_summary(0, 0, 0, 0));
        return 0;
    }
    let local_hub_id = load_hub_state(&state_path)
        .map(|s| s.device_id)
        .unwrap_or_default();
    let backend = nyx_agent::fleet_keys::os_backend();
    let mut store = nyx_core::amr::AmrStore::at(config_dir.join("amr"))
        .with_sealer(Arc::new(nyx_agent::harness::LearnedVault::new(config_dir)));
    if let Err(e) = store.init() {
        eprintln!("hub sync: couldn't open memory store: {e}");
        return 1;
    }
    store.set_memory_writes(nyx_core::mesh_docs::memory_writes_enabled_in(config_dir));
    let mut cursor_map = load_cursors(config_dir);
    let now = now_ms();
    let mut synced = 0usize;
    let mut offline = 0usize;
    let mut paused = 0usize;
    let mut failed = 0usize;
    let offline_only = nyx_core::offline::enabled();

    for rec in peers {
        let mut meta = cursor_map.get(&rec.hub_id).cloned().unwrap_or_default();
        if meta.paused {
            paused += 1;
            continue;
        }
        let Ok(Some(root_key)) = nyx_agent::fleet_keys::load_sync_root_key(&backend, &rec.hub_id)
        else {
            offline += 1;
            continue;
        };
        let device_id = Some(meta.local_device_id.trim())
            .filter(|id| !id.is_empty())
            .unwrap_or(local_hub_id.trim())
            .to_string();
        if device_id.is_empty() {
            failed += 1;
            continue;
        }
        let token = if rec.mesh_link {
            root_key.derive_link_token(&rec.hub_id, &device_id).ok()
        } else {
            nyx_agent::fleet_keys::load_peer_token(&backend, &rec.hub_id)
                .ok()
                .flatten()
        };
        let Some(token) = token else {
            offline += 1;
            continue;
        };
        let candidates = resolve_candidates(&rec, &[], &[]);
        let mut peer_done = false;
        let mut peer_failed = false;
        let mut peer_locked = false;
        for cand in candidates {
            if !matches!(
                cand.transport,
                TransportPath::LanMdns | TransportPath::LanDirect
            ) && offline_only
            {
                continue;
            }
            let is_cf = cand.transport == TransportPath::Cloudflare;
            let base = candidate_base_url(&cand.address);
            if !base.starts_with("https://") {
                continue;
            }
            let ag = if is_cf {
                http::agent(http::Opts {
                    public_only: true,
                    ..join_opts()
                })
            } else {
                let Ok(Some(fp)) =
                    nyx_agent::fleet_keys::load_peer_cert_fingerprint(&backend, &rec.hub_id)
                else {
                    continue;
                };
                let Ok(ag) = http::agent_pinned_tls(join_opts(), &fp) else {
                    continue;
                };
                ag
            };
            let cf_headers = if is_cf {
                nyx_agent::fleet_keys::load_cf_access_token(&backend, &rec.hub_id)
                    .ok()
                    .flatten()
                    .and_then(|(cid, sec)| cloudflare_access_headers(&cid, &sec))
                    .map(|list| {
                        list.into_iter()
                            .map(|(k, v)| (k.to_string(), v))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut link = crate::mesh_link::HttpPeerLink {
                agent: &ag,
                base_url: &base,
                token: &token,
                hub_id: &rec.hub_id,
                hub_name: &rec.hub_name,
                device_id: &device_id,
                root_key: &root_key,
                store: &store,
                headers: &cf_headers,
                min_epoch: meta.sync_epoch,
                epoch: meta.sync_epoch.max(1),
                max_auto_blob: None,
                fault: None,
                peer_caps: std::sync::Mutex::new(nyx_core::hub_sync::SyncCaps {
                    chat_state: true,
                    personal_locations: false,
                    attachment_max_bytes: None,
                }),
                peer_capabilities: PeerCapabilities::from_list(&meta.peer_capabilities),
            };
            let mut cursors = PeerCursors {
                pulled: SyncCursor {
                    amr: meta.remote_cursor,
                    items: meta.remote_items_cursor,
                },
                pushed: SyncCursor {
                    amr: meta.local_pushed_cursor,
                    items: meta.local_pushed_items_cursor,
                },
                memory_docs_baseline_sent: meta.memory_docs_baseline_sent,
                ..PeerCursors::default()
            };
            let replica = Replica {
                config_dir,
                store: &store,
                device_id: &device_id,
            };
            match nyx_core::mesh_sync::sync_with_peer(
                &replica,
                &mut link,
                &mut cursors,
                now,
                nyx_core::mesh_sync::PAGE_BYTES,
                &mut |c, _report| {
                    meta.remote_cursor = c.pulled.amr;
                    meta.remote_items_cursor = c.pulled.items;
                    meta.local_pushed_cursor = c.pushed.amr;
                    meta.local_pushed_items_cursor = c.pushed.items;
                    meta.memory_docs_baseline_sent = c.memory_docs_baseline_sent;
                    if meta.local_device_id.is_empty() {
                        meta.local_device_id = device_id.clone();
                    }
                },
            ) {
                Ok(_) => {
                    meta.sync_epoch = meta.sync_epoch.max(link.epoch);
                    meta.peer_capabilities = link
                        .peer_capabilities
                        .to_list()
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    meta.memory_docs_baseline_sent = cursors.memory_docs_baseline_sent;
                    meta.last_sync_at = Some(now);
                    meta.last_sync_error = None;
                    meta.sync_state = "synced".to_string();
                    cursor_map.insert(rec.hub_id.clone(), meta.clone());
                    save_cursors(config_dir, &cursor_map);
                    peer_done = true;
                    break;
                }
                Err(MeshError::Locked(why)) => {
                    meta.sync_state = "paused".to_string();
                    meta.last_sync_error = Some(why);
                    cursor_map.insert(rec.hub_id.clone(), meta.clone());
                    save_cursors(config_dir, &cursor_map);
                    peer_locked = true;
                    break;
                }
                Err(MeshError::Unavailable(_)) => {
                    continue;
                }
                Err(_) => {
                    peer_failed = true;
                }
            }
        }
        if peer_done {
            synced += 1;
        } else if peer_locked {
            paused += 1;
        } else if peer_failed {
            failed += 1;
        } else {
            offline += 1;
        }
    }

    println!("{}", format_summary(synced, offline, paused, failed));
    if failed > 0 {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_summary_matches_expected_outcomes() {
        assert_eq!(
            format_summary(0, 0, 0, 0),
            "No paired devices yet. Pair a computer on Devices first."
        );
        assert_eq!(
            format_summary(2, 0, 0, 0),
            "Encrypted sync complete: 2 synced."
        );
        assert_eq!(
            format_summary(1, 1, 0, 0),
            "Encrypted sync complete: 1 synced, 1 offline."
        );
        assert_eq!(
            format_summary(0, 1, 0, 0),
            "Encrypted sync: 1 device offline (changes will sync when reachable)."
        );
        assert_eq!(
            format_summary(1, 0, 0, 1),
            "Encrypted sync finished with issues: 1 synced, 1 failed."
        );
    }
}
