//! Shared typed sync-status snapshot, transport labels, pending counts, and
//! global status derivation used by the chrome status chip and Devices page.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::amr::AmrStore;
use crate::fleet_reconnect::TransportPath;
use crate::mesh_sync::SyncCursor;

/// Compact global sync state shown in app chrome and Devices header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GlobalSyncState {
    NotPaired,
    Synced,
    Syncing,
    CatchingUp,
    Paused,
    /// Neutral state when paired peers are offline: changes remain saved locally.
    OfflineSaved,
    /// Amber/red only for real errors or unresolved conflicts.
    AttentionNeeded,
}

/// Per-peer sync status row inside [`SyncStatusSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSyncStatusView {
    pub peer_id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// `"LAN Direct"`, `"Tailscale"`, or `"Relay"`.
    pub active_transport: String,
    pub address: String,
    /// `"connected"`, `"reconnecting"`, or `"offline"`.
    pub status: String,
    pub paused: bool,
    pub last_seen_at: Option<u64>,
    pub last_successful_sync_at: Option<u64>,
    pub pending_outbound: usize,
    pub pending_inbound: usize,
    pub pending_blobs: usize,
    /// `"idle"`, `"pulling"`, `"pushing"`, `"blobs"`, `"catching_up"`, `"paused"`, `"offline"`, `"error"`, `"synced"`.
    pub current_phase: String,
    pub last_error: Option<String>,
    pub using_host_gpu: bool,
    pub mesh_link: bool,
    pub quarantined_skills: Vec<String>,
}

/// Coalesced typed sync-status snapshot emitted to the UI shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusSnapshot {
    pub global_state: GlobalSyncState,
    pub active_syncing_count: usize,
    pub pending_outbound_total: usize,
    pub pending_inbound_total: usize,
    pub pending_blobs_total: usize,
    pub unresolved_conflicts_count: usize,
    pub local_device_id: String,
    pub local_device_name: String,
    pub local_os: String,
    pub peers: Vec<PeerSyncStatusView>,
    pub updated_at_ms: u64,
}

/// Human-facing transport label (`LAN Direct | Tailscale | Relay`).
pub fn transport_display_label(path: TransportPath) -> &'static str {
    match path {
        TransportPath::LanMdns | TransportPath::LanDirect => "LAN Direct",
        TransportPath::Tailscale => "Tailscale",
        TransportPath::Cloudflare => "Relay",
    }
}

/// Current OS name shown for this device.
pub fn local_os_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    }
}

/// Real count of pending outbound changes (AMR cursor delta + unpushed item-log entries).
pub fn count_pending_outbound(
    config_dir: &Path,
    store: &AmrStore,
    peer_id: &str,
    pushed: SyncCursor,
) -> usize {
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    let amr_pending = if settings.categories.memory {
        usize::from(store.sync_cursor() > pushed.amr)
    } else {
        0
    };
    let item_pending = crate::mesh_sync::count_pending_items_for(config_dir, peer_id, pushed.items);
    amr_pending.saturating_add(item_pending)
}

/// Real count of pending attachment blob downloads queued on this device.
pub fn count_pending_blobs(config_dir: &Path) -> usize {
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    if !settings.categories.attachments {
        return 0;
    }
    crate::mesh_chat::pending_blob_hashes(config_dir).len()
}

/// Derive the compact global status chip state from live peer views & conflicts.
pub fn derive_global_state(
    peers: &[PeerSyncStatusView],
    unresolved_conflicts: usize,
) -> GlobalSyncState {
    if peers.is_empty() {
        return GlobalSyncState::NotPaired;
    }
    let has_real_error = peers.iter().any(|p| {
        !p.paused
            && p.last_error
                .as_deref()
                .is_some_and(|e| !e.trim().is_empty())
    });
    if has_real_error || unresolved_conflicts > 0 {
        return GlobalSyncState::AttentionNeeded;
    }
    let any_active_phase = peers.iter().any(|p| {
        !p.paused
            && matches!(
                p.current_phase.as_str(),
                "pulling" | "pushing" | "blobs" | "syncing"
            )
    });
    if any_active_phase {
        return GlobalSyncState::Syncing;
    }
    let any_catching_up = peers.iter().any(|p| {
        !p.paused
            && (p.current_phase == "catching_up"
                || (p.status == "connected"
                    && (p.pending_outbound > 0 || p.pending_inbound > 0 || p.pending_blobs > 0)))
    });
    if any_catching_up {
        return GlobalSyncState::CatchingUp;
    }
    if peers.iter().all(|p| p.paused) {
        return GlobalSyncState::Paused;
    }
    let any_connected = peers.iter().any(|p| !p.paused && p.status == "connected");
    if !any_connected {
        return GlobalSyncState::OfflineSaved;
    }
    GlobalSyncState::Synced
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub_sync::AttachmentSyncRecord;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp(label: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sync-status-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn base_peer(id: &str, status: &str, phase: &str) -> PeerSyncStatusView {
        PeerSyncStatusView {
            peer_id: id.into(),
            display_name: id.into(),
            os: Some("Linux".into()),
            active_transport: transport_display_label(TransportPath::LanDirect).into(),
            address: "https://192.168.1.2:18766".into(),
            status: status.into(),
            paused: false,
            last_seen_at: Some(1_000),
            last_successful_sync_at: Some(1_000),
            pending_outbound: 0,
            pending_inbound: 0,
            pending_blobs: 0,
            current_phase: phase.into(),
            last_error: None,
            using_host_gpu: false,
            mesh_link: false,
            quarantined_skills: Vec::new(),
        }
    }

    #[test]
    fn sync_status_reports_real_transport_and_pending_counts() {
        assert_eq!(
            transport_display_label(TransportPath::LanMdns),
            "LAN Direct"
        );
        assert_eq!(
            transport_display_label(TransportPath::LanDirect),
            "LAN Direct"
        );
        assert_eq!(
            transport_display_label(TransportPath::Tailscale),
            "Tailscale"
        );
        assert_eq!(transport_display_label(TransportPath::Cloudflare), "Relay");

        // All 7 GlobalSyncState outcomes.
        assert_eq!(derive_global_state(&[], 0), GlobalSyncState::NotPaired);
        assert_eq!(
            derive_global_state(&[base_peer("a", "connected", "synced")], 0),
            GlobalSyncState::Synced
        );
        assert_eq!(
            derive_global_state(&[base_peer("a", "connected", "pushing")], 0),
            GlobalSyncState::Syncing
        );
        let mut catchup = base_peer("a", "connected", "idle");
        catchup.pending_outbound = 3;
        assert_eq!(
            derive_global_state(&[catchup], 0),
            GlobalSyncState::CatchingUp
        );
        let mut paused = base_peer("a", "offline", "paused");
        paused.paused = true;
        assert_eq!(derive_global_state(&[paused], 0), GlobalSyncState::Paused);
        assert_eq!(
            derive_global_state(&[base_peer("a", "offline", "offline")], 0),
            GlobalSyncState::OfflineSaved
        );
        let mut errored = base_peer("a", "offline", "error");
        errored.last_error = Some("connection refused".into());
        assert_eq!(
            derive_global_state(&[errored], 0),
            GlobalSyncState::AttentionNeeded
        );
        assert_eq!(
            derive_global_state(&[base_peer("a", "connected", "synced")], 1),
            GlobalSyncState::AttentionNeeded
        );

        // Real pending counts before and after advancing cursor / clearing pending blob.
        let dir = tmp("pending");
        let store = AmrStore::at(dir.join("amr"));
        assert_eq!(
            count_pending_outbound(&dir, &store, "peer-b", SyncCursor::default()),
            0
        );
        crate::app_json::patch(&dir, &[("theme", serde_json::json!("dark"))]).unwrap();
        let before_items = count_pending_outbound(&dir, &store, "peer-b", SyncCursor::default());
        assert!(
            before_items >= 1,
            "changed pref must count as pending outbound"
        );
        let after_items = count_pending_outbound(
            &dir,
            &store,
            "peer-b",
            SyncCursor {
                amr: store.sync_cursor(),
                items: 1_000,
            },
        );
        assert_eq!(after_items, 0);

        let sha = "a".repeat(64);
        crate::mesh_chat::add_pending_attachment(
            &dir,
            &AttachmentSyncRecord {
                session_id: "shell-chat-1".into(),
                name: "pic.png".into(),
                sha256: sha.clone(),
                size: 100,
                updated_ms: 10,
                deleted: false,
                deleted_at_ms: 0,
            },
        )
        .unwrap();
        assert_eq!(count_pending_blobs(&dir), 1);
        crate::sync_settings::set_category_enabled(
            &dir,
            crate::sync_settings::SyncCategory::Attachments,
            false,
        )
        .unwrap();
        assert_eq!(count_pending_blobs(&dir), 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
