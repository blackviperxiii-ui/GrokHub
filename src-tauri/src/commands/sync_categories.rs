//! Devices → What syncs: mesh collection category policy IPC.

use serde::Serialize;
use tauri::State;

use crate::{off_main, ShellState};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncCategoryRow {
    pub id: String,
    pub enabled: bool,
    pub opt_in: bool,
    pub label: String,
    pub note: String,
}

fn row(category: nyx_core::mesh_collections::SyncCategory, enabled: bool) -> SyncCategoryRow {
    let (label, note, opt_in) = match category {
        nyx_core::mesh_collections::SyncCategory::Workboard => (
            "Workboard & Open Loops",
            "Task cards and open loops sync across paired computers. Local paths and active runs stay on this computer.",
            false,
        ),
        nyx_core::mesh_collections::SyncCategory::ChatOrg => (
            "Chat pins & folders",
            "Pinned chats and folders sync. Main, scratch, and chats marked don't sync stay local.",
            false,
        ),
        nyx_core::mesh_collections::SyncCategory::Notices => (
            "Notification read state",
            "Read and dismissed state syncs. Permission and consent prompts stay on this computer.",
            false,
        ),
        nyx_core::mesh_collections::SyncCategory::PrintLab => (
            "Print Lab filament & calibration",
            "Spool metadata, usage, ratings, and calibration sync per printer. Network addresses and live jobs stay local.",
            false,
        ),
        nyx_core::mesh_collections::SyncCategory::Learning => (
            "Adaptive Learning",
            "Shares portable preferences and habits across paired computers. Sensitive, health, and location details stay on this computer.",
            true,
        ),
        nyx_core::mesh_collections::SyncCategory::Routines => (
            "Routines & automations",
            "Shares portable definitions. Each routine runs only on its owner device.",
            true,
        ),
    };
    SyncCategoryRow {
        id: category.as_str().to_string(),
        enabled,
        opt_in,
        label: label.into(),
        note: note.into(),
    }
}

fn list_rows(config_dir: &std::path::Path) -> Vec<SyncCategoryRow> {
    nyx_core::mesh_collections::list_categories(config_dir)
        .into_iter()
        .map(|(c, on)| row(c, on))
        .collect()
}

#[tauri::command]
pub(crate) async fn get_sync_categories(
    state: State<'_, ShellState>,
) -> Result<Vec<SyncCategoryRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || list_rows(&dir)).await
}

/// Mesh-collection category toggle (Sync 05 file). UI "What syncs" uses
/// `fleet::set_sync_category` which bridges into this store as well.
#[tauri::command]
pub(crate) async fn set_mesh_collection_category(
    state: State<'_, ShellState>,
    id: String,
    enabled: bool,
) -> Result<Vec<SyncCategoryRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let category = nyx_core::mesh_collections::SyncCategory::parse(&id)
            .ok_or_else(|| format!("Unknown sync category: {id}"))?;
        nyx_core::mesh_collections::set_category(&dir, category, enabled)?;
        Ok(list_rows(&dir))
    })
    .await?
}

/// Claim ownership of a routine so it runs on this computer.
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn claim_routine_ownership(
    state: State<'_, ShellState>,
    name: String,
) -> Result<u64, String> {
    let dir = state.config_dir.clone();
    off_main(move || {
        let me = nyx_core::mesh_collections::local_hub_device_id(&dir).ok_or_else(|| {
            "Start share once so this computer has a device id before claiming a routine."
                .to_string()
        })?;
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(1);
        match nyx_core::mesh_collections::claim_routine_owner(&dir, &name, &me, now_ms)? {
            nyx_core::mesh_collections::RoutineClaimOutcome::Taken { epoch }
            | nyx_core::mesh_collections::RoutineClaimOutcome::Pending { epoch } => Ok(epoch),
        }
    })
    .await?
}
