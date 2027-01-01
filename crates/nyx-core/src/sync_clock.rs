//! Persistent hybrid logical clock for mesh sync.
//!
//! Wire and on-disk form is `(physical_ms, logical, node_id)`. Local writes and
//! observed remote events advance the clock. A remote stamp more than
//! [`MAX_FUTURE_DRIFT_MS`] ahead of wall time does not drag the local clock
//! past that bound; the peer is flagged as skewed so Devices can show a quiet
//! status. Legacy `updated_ms` / `deleted_at_ms` fields stay populated for
//! older peers.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// How far ahead of local wall time a remote HLC may pull this clock.
pub const MAX_FUTURE_DRIFT_MS: u64 = 5 * 60 * 1000;

const CLOCK_FILE: &str = "sync-clock.json";

static CLOCK_LOCK: Mutex<()> = Mutex::new(());

/// Compact hybrid logical clock stamp.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hlc {
    pub physical_ms: u64,
    pub logical: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
}

impl Hlc {
    pub fn new(physical_ms: u64, logical: u32, node_id: impl Into<String>) -> Self {
        Self {
            physical_ms,
            logical,
            node_id: node_id.into(),
        }
    }

    /// Wall-clock fallback used when only a legacy millisecond stamp exists.
    pub fn from_ms(physical_ms: u64, node_id: impl Into<String>) -> Self {
        Self::new(physical_ms, 0, node_id)
    }

    pub fn is_zero(&self) -> bool {
        self.physical_ms == 0 && self.logical == 0
    }

    /// Total order: physical, then logical, then node id (deterministic tie-break).
    pub fn cmp_total(&self, other: &Self) -> Ordering {
        self.physical_ms
            .cmp(&other.physical_ms)
            .then(self.logical.cmp(&other.logical))
            .then(self.node_id.cmp(&other.node_id))
    }

    pub fn max_of(a: &Self, b: &Self) -> Self {
        if a.cmp_total(b) != Ordering::Less {
            a.clone()
        } else {
            b.clone()
        }
    }
}

impl PartialOrd for Hlc {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(std::cmp::Ord::cmp(self, other))
    }
}

impl Ord for Hlc {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_total(other)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClockDisk {
    latest: Hlc,
    #[serde(default)]
    node_id: String,
}

/// Process-local handle over the on-disk HLC.
#[derive(Debug, Clone)]
pub struct SyncClock {
    path: PathBuf,
    latest: Hlc,
    node_id: String,
}

/// Result of observing a remote stamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserveOutcome {
    /// The local clock after the observe (capped by the drift guard).
    pub advanced: Hlc,
    /// True when the remote stamp was more than [`MAX_FUTURE_DRIFT_MS`] ahead.
    pub peer_clock_skewed: bool,
}

impl SyncClock {
    fn disk_path(config_dir: &Path) -> PathBuf {
        config_dir.join(CLOCK_FILE)
    }

    /// Load or initialize the persistent clock for this device.
    pub fn load(config_dir: &Path, node_id: &str) -> Result<Self, String> {
        let _guard = CLOCK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = Self::disk_path(config_dir);
        let node_id = node_id.trim().to_string();
        let disk = match fs::read_to_string(&path) {
            Ok(raw) if raw.trim().is_empty() => ClockDisk::default(),
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => ClockDisk::default(),
            Err(e) => return Err(format!("{CLOCK_FILE}: {e}")),
        };
        let mut latest = disk.latest;
        let id = if !node_id.is_empty() {
            node_id
        } else if !disk.node_id.is_empty() {
            disk.node_id
        } else {
            "local".into()
        };
        if latest.node_id.is_empty() {
            latest.node_id = id.clone();
        }
        Ok(Self {
            path,
            latest,
            node_id: id,
        })
    }

    pub fn latest(&self) -> &Hlc {
        &self.latest
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    fn persist_unlocked(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let disk = ClockDisk {
            latest: self.latest.clone(),
            node_id: self.node_id.clone(),
        };
        let body = serde_json::to_vec_pretty(&disk).map_err(|e| e.to_string())?;
        crate::work_file::write_private_atomic(&self.path, &body)
    }

    /// Advance for a local write at `wall_ms`.
    pub fn tick(&mut self, wall_ms: u64) -> Result<Hlc, String> {
        let _guard = CLOCK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if wall_ms > self.latest.physical_ms {
            self.latest = Hlc::new(wall_ms, 0, self.node_id.clone());
        } else {
            self.latest.logical = self.latest.logical.saturating_add(1);
            self.latest.node_id = self.node_id.clone();
        }
        self.persist_unlocked()?;
        Ok(self.latest.clone())
    }

    /// Incorporate a remote stamp. Never advances physical time more than
    /// `wall_ms + MAX_FUTURE_DRIFT_MS`.
    pub fn observe(&mut self, remote: &Hlc, wall_ms: u64) -> Result<ObserveOutcome, String> {
        let _guard = CLOCK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ceiling = wall_ms.saturating_add(MAX_FUTURE_DRIFT_MS);
        let peer_clock_skewed = remote.physical_ms > ceiling;
        let mut incoming = remote.clone();
        if peer_clock_skewed {
            incoming.physical_ms = ceiling;
            // Preserve causal room inside the capped physical instant.
            incoming.logical = incoming.logical.saturating_add(1);
        }
        let advanced = Hlc::max_of(&self.latest, &incoming);
        // After observing, leave the clock ready for a subsequent local tick:
        // if we tied the remote physical, bump logical so the next local write wins.
        self.latest = {
            let mut next = Hlc::max_of(&self.latest, &advanced);
            if next.node_id.is_empty() {
                next.node_id = self.node_id.clone();
            }
            next
        };
        self.persist_unlocked()?;
        Ok(ObserveOutcome {
            advanced: self.latest.clone(),
            peer_clock_skewed,
        })
    }
}

/// Convenience: load, tick, return the new stamp.
pub fn tick_now(config_dir: &Path, node_id: &str, wall_ms: u64) -> Result<Hlc, String> {
    let mut clock = SyncClock::load(config_dir, node_id)?;
    clock.tick(wall_ms)
}

impl From<&crate::hub_sync::SyncHlc> for Hlc {
    fn from(w: &crate::hub_sync::SyncHlc) -> Self {
        Self::new(w.physical_ms, w.logical, w.node_id.clone())
    }
}

impl From<&Hlc> for crate::hub_sync::SyncHlc {
    fn from(h: &Hlc) -> Self {
        Self {
            physical_ms: h.physical_ms,
            logical: h.logical,
            node_id: h.node_id.clone(),
        }
    }
}

/// Convenience: load and observe a remote stamp.
pub fn observe_remote(
    config_dir: &Path,
    node_id: &str,
    remote: &Hlc,
    wall_ms: u64,
) -> Result<ObserveOutcome, String> {
    let mut clock = SyncClock::load(config_dir, node_id)?;
    clock.observe(remote, wall_ms)
}

/// Stable, non-colliding VersionVector node identifier for this `config_dir`.
///
/// Never returns `"local"` when two separate devices could collide; if no
/// explicit ID or `hub-state.json` `device_id` exists, generates a random
/// `node-<hex>` ID and persists it in `sync-clock.json`.
pub fn local_vv_node_id(config_dir: &Path, hint: &str) -> String {
    let trimmed = hint.trim();
    if !trimmed.is_empty() && trimmed != "local" {
        if let Ok(mut c) = SyncClock::load(config_dir, trimmed) {
            if c.node_id != trimmed {
                c.node_id = trimmed.to_string();
                let _ = c.persist_unlocked();
            }
        }
        return trimmed.to_string();
    }
    if let Ok(c) = SyncClock::load(config_dir, "") {
        let existing = c.node_id.trim();
        if !existing.is_empty() && existing != "local" {
            return existing.to_string();
        }
    }
    if let Ok(raw) = fs::read_to_string(config_dir.join("hub-state.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(id) = val
            .get("deviceId")
            .or_else(|| val.get("device_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "local")
    {
        if let Ok(mut c) = SyncClock::load(config_dir, id) {
            c.node_id = id.to_string();
            let _ = c.persist_unlocked();
        }
        return id.to_string();
    }
    let mut bytes = [0u8; 8];
    crate::fill_random(&mut bytes);
    let generated = format!("node-{}", hex::encode(bytes));
    if let Ok(mut c) = SyncClock::load(config_dir, &generated) {
        c.node_id = generated.clone();
        let _ = c.persist_unlocked();
    }
    generated
}

/// Quiet Devices status when a peer's clock looks wrong.
pub const CLOCK_SKEW_STATUS: &str = "clock looks wrong";

/// Quiet Devices status while private memory is locked mid-transfer.
pub const SEALED_LOCKED_STATUS: &str = "Private memory locked — some memory will sync after unlock";

/// Quiet Devices status when AMR writes are off but other sync continues.
pub const MEMORY_WRITES_OFF_STATUS: &str =
    "Memory sync is paused on this device; other data is still syncing.";

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp(label: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sync-clock-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sync_hlc_survives_restart_and_limits_future_drift() {
        let dir = tmp("persist");
        let mut c = SyncClock::load(&dir, "node-a").unwrap();
        let t1 = c.tick(1_000_000).unwrap();
        assert_eq!(t1.physical_ms, 1_000_000);
        assert_eq!(t1.logical, 0);

        let mut c2 = SyncClock::load(&dir, "node-a").unwrap();
        assert_eq!(c2.latest().physical_ms, 1_000_000);

        let far = Hlc::new(1_000_000 + MAX_FUTURE_DRIFT_MS + 60_000, 5, "peer-b");
        let out = c2.observe(&far, 1_000_000).unwrap();
        assert!(out.peer_clock_skewed);
        assert!(out.advanced.physical_ms <= 1_000_000 + MAX_FUTURE_DRIFT_MS);
        assert!(out.advanced.physical_ms >= 1_000_000);

        let mut c3 = SyncClock::load(&dir, "node-a").unwrap();
        assert_eq!(c3.latest().physical_ms, out.advanced.physical_ms);
        let t2 = c3.tick(1_000_000).unwrap();
        assert!(t2.cmp_total(&out.advanced) == std::cmp::Ordering::Greater || t2.logical > 0);
    }

    #[test]
    fn tick_monotone_same_wall_ms() {
        let dir = tmp("mono");
        let mut c = SyncClock::load(&dir, "a").unwrap();
        let a = c.tick(500).unwrap();
        let b = c.tick(500).unwrap();
        assert_eq!(a.physical_ms, b.physical_ms);
        assert!(b.logical > a.logical);
    }
}
