//! Device-local sync category policy (outside SAFE_APP_PREF_KEYS).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CATEGORIES_FILE: &str = "mesh-sync-categories.json";
pub const PEER_CAPS_FILE: &str = "mesh-sync-peer-caps.json";

/// Sync categories introduced by Sync 05.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncCategory {
    Workboard,
    ChatOrg,
    Notices,
    PrintLab,
    Learning,
    Routines,
}

impl SyncCategory {
    pub const ALL: [SyncCategory; 6] = [
        Self::Workboard,
        Self::ChatOrg,
        Self::Notices,
        Self::PrintLab,
        Self::Learning,
        Self::Routines,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Workboard => "workboard",
            Self::ChatOrg => "chatOrg",
            Self::Notices => "notices",
            Self::PrintLab => "printLab",
            Self::Learning => "learning",
            Self::Routines => "routines",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "workboard" | "work" | "loops" => Some(Self::Workboard),
            "chatOrg" | "chat_org" | "chatorg" | "pins" | "chatstate" | "chatpin" => Some(Self::ChatOrg),
            "notices" | "notice" => Some(Self::Notices),
            "printLab" | "print_lab" | "printlab" | "print" => Some(Self::PrintLab),
            "learning" | "learn" => Some(Self::Learning),
            "routines" | "automations" | "routine" => Some(Self::Routines),
            _ => None,
        }
    }

    /// Learning and routines/automations are opt-in; everything else defaults on.
    pub fn default_enabled(self) -> bool {
        !matches!(self, Self::Learning | Self::Routines)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategoriesFile {
    #[serde(default)]
    categories: BTreeMap<String, bool>,
    #[serde(default)]
    resume_generations: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PeerCapsFile {
    /// peer device id → kind tokens they accept (`work`, `loop`, …).
    #[serde(default)]
    peers: BTreeMap<String, Vec<String>>,
}

fn categories_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CATEGORIES_FILE)
}

fn peer_caps_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PEER_CAPS_FILE)
}

fn read_categories(config_dir: &Path) -> CategoriesFile {
    match fs::read_to_string(categories_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => {
            serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
        }
        _ => CategoriesFile::default(),
    }
}

fn write_categories(config_dir: &Path, file: &CategoriesFile) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&categories_path(config_dir), &body)
}

/// Whether a category is enabled on this device.
///
/// Explicit mesh-categories file entries win (written by Sync 05 set_category
/// and by Devices → What syncs via the Sync 06 bridge). Otherwise fall back to
/// unified `sync_settings` defaults so learning/routines stay opt-in.
pub fn category_enabled(config_dir: &Path, category: SyncCategory) -> bool {
    let file = read_categories(config_dir);
    if let Some(on) = file.categories.get(category.as_str()).copied() {
        return on;
    }
    let settings = crate::sync_settings::load_sync_settings(config_dir);
    match category {
        SyncCategory::Workboard => settings.categories.workboard,
        SyncCategory::Notices => settings.categories.notifications,
        SyncCategory::PrintLab => settings.categories.print_lab,
        SyncCategory::Learning => settings.categories.learning,
        SyncCategory::Routines => settings.categories.routines,
        // Chat pins/folders follow the chats toggle when unset in the mesh file.
        SyncCategory::ChatOrg => settings.categories.chats,
    }
}

/// Resume generation for a category (bumped on re-enable for backfill).
pub fn category_resume_generation(config_dir: &Path, category: SyncCategory) -> u64 {
    read_categories(config_dir)
        .resume_generations
        .get(category.as_str())
        .copied()
        .unwrap_or(0)
}

/// Enable or disable a category. Disabling stops both directions and deletes nothing.
/// Re-enabling bumps the resume generation so an idempotent baseline sync can run.
pub fn set_category(
    config_dir: &Path,
    category: SyncCategory,
    enabled: bool,
) -> Result<(), String> {
    let mut file = read_categories(config_dir);
    let key = category.as_str().to_string();
    let was = file
        .categories
        .get(&key)
        .copied()
        .unwrap_or_else(|| category.default_enabled());
    file.categories.insert(key.clone(), enabled);
    if enabled && !was {
        let resume_gen = file.resume_generations.get(&key).copied().unwrap_or(0);
        file.resume_generations
            .insert(key, resume_gen.saturating_add(1));
    }
    write_categories(config_dir, &file)
}

/// Snapshot of every category's enabled flag (for Devices/Settings UI).
pub fn list_categories(config_dir: &Path) -> Vec<(SyncCategory, bool)> {
    SyncCategory::ALL
        .into_iter()
        .map(|c| (c, category_enabled(config_dir, c)))
        .collect()
}

/// Kind tokens this build can advertise to peers.
pub fn advertise_local_kinds() -> Vec<&'static str> {
    vec![
        "work",
        "loop",
        "chatpin", // was chatstate; Sync 02 owns chatstate: archive/trash
        "notice",
        "print",
        "learnbelief",
        "learnhabit",
        "routine",
        "automation",
    ]
}

fn read_peer_caps(config_dir: &Path) -> PeerCapsFile {
    match fs::read_to_string(peer_caps_path(config_dir)) {
        Ok(raw) if !raw.trim().is_empty() => {
            serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
        }
        _ => PeerCapsFile::default(),
    }
}

fn write_peer_caps(config_dir: &Path, file: &PeerCapsFile) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    crate::work_file::write_private_atomic(&peer_caps_path(config_dir), &body)
}

/// Record the kinds a peer advertised (or that we learned they accept).
pub fn record_peer_kinds(config_dir: &Path, peer_id: &str, kinds: &[String]) -> Result<(), String> {
    if peer_id.trim().is_empty() {
        return Ok(());
    }
    let mut file = read_peer_caps(config_dir);
    let mut set: Vec<String> = kinds
        .iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    set.sort();
    set.dedup();
    file.peers.insert(peer_id.to_string(), set);
    write_peer_caps(config_dir, &file)
}

/// Whether `peer_id` accepts a collection kind token. Missing peer = legacy (reject new kinds).
pub fn peer_accepts_kind(config_dir: &Path, peer_id: &str, kind: &str) -> bool {
    let file = read_peer_caps(config_dir);
    match file.peers.get(peer_id) {
        None => false,
        Some(kinds) => kinds.iter().any(|k| k.eq_ignore_ascii_case(kind)),
    }
}

/// True when we have an explicit capability record for this peer.
pub fn peer_has_caps(config_dir: &Path, peer_id: &str) -> bool {
    read_peer_caps(config_dir).peers.contains_key(peer_id)
}
