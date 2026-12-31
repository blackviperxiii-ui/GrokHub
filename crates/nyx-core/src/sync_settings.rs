//! Device-local sync settings: per-peer pause, category toggles, attachment
//! size limit, auto-download preference, and the read-only never-synced list.
//!
//! Turning a category off stops send and apply immediately with zero tombstones
//! and leaves existing copies on other devices untouched. Pausing a peer blocks
//! both directions (scheduler, manual sync, inbound deltas/pushes, and blobs)
//! without unpairing or rotating keys.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// File storing device-local sync preferences under `{config_dir}`.
pub const SYNC_SETTINGS_FILE: &str = "sync-settings.json";

/// Allowed discrete attachment max-size slider steps in MiB.
pub const ATTACHMENT_MAX_MB_STEPS: &[u32] = &[1, 2, 4, 8, 16, 32, 64, 128];

/// Default per-device max attachment size in MiB.
pub const DEFAULT_ATTACHMENT_MAX_MB: u32 = 8;

/// Hard upper bound for attachment blob transfers across the mesh (128 MiB).
pub const MAX_ATTACHMENT_BYTES_CEILING: u64 = 128 * 1024 * 1024;

static SETTINGS_LOCK: Mutex<()> = Mutex::new(());

/// One row in the read-only "Never synced" list shown on Devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NeverSyncedItem {
    pub id: &'static str,
    pub label: &'static str,
    pub reason: &'static str,
}

/// Items that are strictly device-local and can never be enabled for sync.
pub const NEVER_SYNCED_ITEMS: &[NeverSyncedItem] = &[
    NeverSyncedItem {
        id: "credentials",
        label: "Credentials, API keys & OAuth tokens",
        reason: "Stored in this device's OS keychain only.",
    },
    NeverSyncedItem {
        id: "pairing_keys",
        label: "Pairing keys & mesh tokens",
        reason: "Unique to each device pair and never leave the keychain.",
    },
    NeverSyncedItem {
        id: "hardware_paths",
        label: "Hardware & local model paths",
        reason: "Specific to this computer's disks, GPUs, and folders.",
    },
    NeverSyncedItem {
        id: "printer_connections",
        label: "Printer connections",
        reason: "Local network endpoints and tokens stay on this device.",
    },
    NeverSyncedItem {
        id: "main_chats",
        label: "Main chats",
        reason: "Main conversations stay strictly local to each device.",
    },
    NeverSyncedItem {
        id: "scratch_chats",
        label: "Scratch & opted-out chats",
        reason: "Scratch threads and chats marked Do not sync stay local.",
    },
];

/// Every user-controllable sync category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncCategory {
    Chats,
    Attachments,
    Memory,
    Skills,
    Preferences,
    Workboard,
    Notifications,
    PrintLab,
    Learning,
    Routines,
    SavedLocations,
}

impl SyncCategory {
    pub const ALL: &[Self] = &[
        Self::Chats,
        Self::Attachments,
        Self::Memory,
        Self::Skills,
        Self::Preferences,
        Self::Workboard,
        Self::Notifications,
        Self::PrintLab,
        Self::Learning,
        Self::Routines,
        Self::SavedLocations,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Chats => "chats",
            Self::Attachments => "attachments",
            Self::Memory => "memory",
            Self::Skills => "skills",
            Self::Preferences => "preferences",
            Self::Workboard => "workboard",
            Self::Notifications => "notifications",
            Self::PrintLab => "printLab",
            Self::Learning => "learning",
            Self::Routines => "routines",
            Self::SavedLocations => "savedLocations",
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_attachment_mb() -> u32 {
    DEFAULT_ATTACHMENT_MAX_MB
}

/// Per-category enable flags. Saved Locations, Learning, and Routines default off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCategories {
    #[serde(default = "default_true")]
    pub chats: bool,
    #[serde(default = "default_true")]
    pub attachments: bool,
    #[serde(default = "default_true")]
    pub memory: bool,
    #[serde(default = "default_true")]
    pub skills: bool,
    #[serde(default = "default_true")]
    pub preferences: bool,
    #[serde(default = "default_true")]
    pub workboard: bool,
    #[serde(default = "default_true")]
    pub notifications: bool,
    #[serde(default = "default_true")]
    pub print_lab: bool,
    #[serde(default)]
    pub learning: bool,
    #[serde(default)]
    pub routines: bool,
    #[serde(default)]
    pub saved_locations: bool,
}

impl Default for SyncCategories {
    fn default() -> Self {
        Self {
            chats: true,
            attachments: true,
            memory: true,
            skills: true,
            preferences: true,
            workboard: true,
            notifications: true,
            print_lab: true,
            learning: false,
            routines: false,
            saved_locations: false,
        }
    }
}

impl SyncCategories {
    pub fn is_enabled(&self, cat: SyncCategory) -> bool {
        match cat {
            SyncCategory::Chats => self.chats,
            SyncCategory::Attachments => self.attachments,
            SyncCategory::Memory => self.memory,
            SyncCategory::Skills => self.skills,
            SyncCategory::Preferences => self.preferences,
            SyncCategory::Workboard => self.workboard,
            SyncCategory::Notifications => self.notifications,
            SyncCategory::PrintLab => self.print_lab,
            SyncCategory::Learning => self.learning,
            SyncCategory::Routines => self.routines,
            SyncCategory::SavedLocations => self.saved_locations,
        }
    }

    /// Set a category flag. Returns `true` when it transitioned from `false` to `true`.
    pub fn set(&mut self, cat: SyncCategory, on: bool) -> bool {
        let slot = match cat {
            SyncCategory::Chats => &mut self.chats,
            SyncCategory::Attachments => &mut self.attachments,
            SyncCategory::Memory => &mut self.memory,
            SyncCategory::Skills => &mut self.skills,
            SyncCategory::Preferences => &mut self.preferences,
            SyncCategory::Workboard => &mut self.workboard,
            SyncCategory::Notifications => &mut self.notifications,
            SyncCategory::PrintLab => &mut self.print_lab,
            SyncCategory::Learning => &mut self.learning,
            SyncCategory::Routines => &mut self.routines,
            SyncCategory::SavedLocations => &mut self.saved_locations,
        };
        let re_enabled = !*slot && on;
        *slot = on;
        re_enabled
    }
}

/// Device-local sync configuration persisted at `{config_dir}/sync-settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSettings {
    #[serde(default)]
    pub paused_peers: BTreeSet<String>,
    #[serde(default)]
    pub categories: SyncCategories,
    #[serde(default = "default_attachment_mb")]
    pub attachment_max_mb: u32,
    #[serde(default = "default_true")]
    pub auto_download_attachments: bool,
    /// Bumped whenever a category flips from disabled back to enabled so missed
    /// local items re-export cleanly without having emitted tombstones.
    #[serde(default)]
    pub category_resume_generations: BTreeMap<String, u64>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            paused_peers: BTreeSet::new(),
            categories: SyncCategories::default(),
            attachment_max_mb: DEFAULT_ATTACHMENT_MAX_MB,
            auto_download_attachments: true,
            category_resume_generations: BTreeMap::new(),
        }
    }
}

/// Snap any requested MiB value to the closest allowed discrete step.
pub fn snap_attachment_mb(mb: u32) -> u32 {
    let mut best = DEFAULT_ATTACHMENT_MAX_MB;
    let mut best_dist = u32::MAX;
    for &step in ATTACHMENT_MAX_MB_STEPS {
        let dist = mb.abs_diff(step);
        if dist < best_dist {
            best = step;
            best_dist = dist;
        }
    }
    best
}

fn settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SYNC_SETTINGS_FILE)
}

fn load_unlocked(config_dir: &Path) -> SyncSettings {
    let mut settings: SyncSettings = match fs::read_to_string(settings_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => serde_json::from_str(&raw).unwrap_or_default(),
        _ => SyncSettings::default(),
    };
    settings.attachment_max_mb = snap_attachment_mb(settings.attachment_max_mb);
    // Keep saved_locations aligned with legacy app.json `syncPersonalLocations`.
    let app_loc = crate::app_json::bool_or(
        config_dir,
        crate::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
        settings.categories.saved_locations,
    );
    settings.categories.saved_locations = app_loc;
    settings
}

fn save_unlocked(config_dir: &Path, settings: &SyncSettings) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&settings_path(config_dir), &body)
}

/// Read the device-local sync settings, falling back to safe defaults if missing.
pub fn load_sync_settings(config_dir: &Path) -> SyncSettings {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_unlocked(config_dir)
}

/// Save the full device-local sync settings atomically.
pub fn save_sync_settings(config_dir: &Path, mut settings: SyncSettings) -> Result<(), String> {
    settings.attachment_max_mb = snap_attachment_mb(settings.attachment_max_mb);
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    save_unlocked(config_dir, &settings)?;
    drop(_guard);
    let _ = crate::app_json::patch(
        config_dir,
        &[(
            crate::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
            Value::Bool(settings.categories.saved_locations),
        )],
    );
    Ok(())
}

/// Whether sync with `peer_id` is locally paused in both directions.
pub fn is_peer_paused(config_dir: &Path, peer_id: &str) -> bool {
    let id = peer_id.trim();
    if id.is_empty() {
        return false;
    }
    load_sync_settings(config_dir).paused_peers.contains(id)
}

/// Pause or resume sync with a single peer without unpairing or rotating keys.
pub fn set_peer_paused(config_dir: &Path, peer_id: &str, paused: bool) -> Result<bool, String> {
    let id = peer_id.trim();
    if id.is_empty() {
        return Err("Peer ID is missing.".into());
    }
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = load_unlocked(config_dir);
    if paused {
        settings.paused_peers.insert(id.to_string());
    } else {
        settings.paused_peers.remove(id);
    }
    save_unlocked(config_dir, &settings)?;
    Ok(paused)
}

/// Enable or disable one sync category. Re-enabling bumps its resume generation
/// so missed local items re-export without having emitted tombstones while off.
pub fn set_category_enabled(
    config_dir: &Path,
    cat: SyncCategory,
    on: bool,
) -> Result<SyncSettings, String> {
    let updated = {
        let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = load_unlocked(config_dir);
        let re_enabled = settings.categories.set(cat, on);
        if re_enabled {
            let slot = settings
                .category_resume_generations
                .entry(cat.key().to_string())
                .or_insert(0);
            *slot = slot.saturating_add(1);
        }
        save_unlocked(config_dir, &settings)?;
        settings
    };
    if cat == SyncCategory::SavedLocations {
        crate::app_json::patch(
            config_dir,
            &[(
                crate::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
                Value::Bool(on),
            )],
        )?;
    }
    Ok(updated)
}

/// Set the per-device attachment max size (snapped to the nearest allowed step).
pub fn set_attachment_max_mb(config_dir: &Path, mb: u32) -> Result<SyncSettings, String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = load_unlocked(config_dir);
    settings.attachment_max_mb = snap_attachment_mb(mb);
    save_unlocked(config_dir, &settings)?;
    Ok(settings)
}

/// Set whether attachments download automatically when metadata arrives.
pub fn set_auto_download_attachments(config_dir: &Path, on: bool) -> Result<SyncSettings, String> {
    let _guard = SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut settings = load_unlocked(config_dir);
    settings.auto_download_attachments = on;
    save_unlocked(config_dir, &settings)?;
    Ok(settings)
}

/// Effective attachment max size in bytes for this device.
pub fn effective_attachment_max_bytes(config_dir: &Path) -> u64 {
    let mb = load_sync_settings(config_dir).attachment_max_mb;
    (u64::from(snap_attachment_mb(mb)) * 1024 * 1024).min(MAX_ATTACHMENT_BYTES_CEILING)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp(label: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sync-settings-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_and_discrete_attachment_steps() {
        let dir = tmp("defaults");
        let s = load_sync_settings(&dir);
        assert!(s.categories.chats);
        assert!(s.categories.attachments);
        assert!(s.categories.memory);
        assert!(s.categories.skills);
        assert!(s.categories.preferences);
        assert!(s.categories.workboard);
        assert!(s.categories.notifications);
        assert!(s.categories.print_lab);
        assert!(!s.categories.saved_locations);
        assert!(!s.categories.learning);
        assert!(!s.categories.routines);
        assert_eq!(s.attachment_max_mb, 8);
        assert!(s.auto_download_attachments);
        assert_eq!(effective_attachment_max_bytes(&dir), 8 * 1024 * 1024);

        assert_eq!(snap_attachment_mb(0), 1);
        assert_eq!(snap_attachment_mb(3), 2);
        assert_eq!(snap_attachment_mb(5), 4);
        assert_eq!(snap_attachment_mb(10), 8);
        assert_eq!(snap_attachment_mb(200), 128);

        let updated = set_attachment_max_mb(&dir, 32).unwrap();
        assert_eq!(updated.attachment_max_mb, 32);
        assert_eq!(effective_attachment_max_bytes(&dir), 32 * 1024 * 1024);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_and_category_resume_generation_persist() {
        let dir = tmp("persist");
        assert!(!is_peer_paused(&dir, "peer-a"));
        set_peer_paused(&dir, "peer-a", true).unwrap();
        assert!(is_peer_paused(&dir, "peer-a"));
        assert!(!is_peer_paused(&dir, "peer-b"));
        set_peer_paused(&dir, "peer-a", false).unwrap();
        assert!(!is_peer_paused(&dir, "peer-a"));

        set_category_enabled(&dir, SyncCategory::Skills, false).unwrap();
        assert!(!load_sync_settings(&dir).categories.skills);
        let re = set_category_enabled(&dir, SyncCategory::Skills, true).unwrap();
        assert!(re.categories.skills);
        assert_eq!(re.category_resume_generations.get("skills"), Some(&1));

        set_category_enabled(&dir, SyncCategory::SavedLocations, true).unwrap();
        assert!(crate::app_json::bool_or(
            &dir,
            crate::app_json::SYNC_PERSONAL_LOCATIONS_KEY,
            false
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
