//! Memory and personal-knowledge IPC commands.

use serde::Serialize;
use tauri::State;

use crate::{memory, off_main, off_main_in_turn, workspace, ShellState};

#[tauri::command]
pub(crate) async fn get_memory(state: State<'_, ShellState>) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main(move || memory::load(&work)).await?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemorySaved {
    notes: memory::Notes,
    redacted: bool,
}

#[tauri::command]
pub(crate) async fn save_memory(
    state: State<'_, ShellState>,
    global: bool,
    text: String,
    base: String,
) -> Result<MemorySaved, String> {
    let work = workspace(&state);
    off_main(move || {
        let (notes, redacted) = memory::save(&work, global, &text, &base)?;
        Ok(MemorySaved { notes, redacted })
    })
    .await?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryAdded {
    status: String,
    notes: memory::Notes,
}

#[tauri::command]
pub(crate) async fn add_memory(
    state: State<'_, ShellState>,
    text: String,
    global: bool,
) -> Result<MemoryAdded, String> {
    let work = workspace(&state);
    off_main(move || {
        let status = memory::add(&work, &text, global)?;
        Ok(MemoryAdded {
            status,
            notes: memory::load(&work)?,
        })
    })
    .await?
}

#[tauri::command]
pub(crate) async fn search_memory(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<memory::Hit>, String> {
    let work = workspace(&state);
    off_main(move || memory::search(&work, &query)).await?
}

#[tauri::command]
pub(crate) async fn edit_memory_row(
    state: State<'_, ShellState>,
    id: String,
    text: String,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::edit_row(&work, &id, &text)).await?
}

#[tauri::command]
pub(crate) async fn forget_memory_row(
    state: State<'_, ShellState>,
    id: String,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::forget_row(&work, &id)).await?
}

#[tauri::command]
pub(crate) async fn undo_forget_memory_row(
    state: State<'_, ShellState>,
    id: String,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::undo_forget_row(&work, &id)).await?
}

#[tauri::command]
pub(crate) async fn approve_memory_row(
    state: State<'_, ShellState>,
    id: String,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::approve_row(&work, &id)).await?
}

#[tauri::command]
pub(crate) async fn set_memory_writes(
    state: State<'_, ShellState>,
    on: bool,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::set_writes(&work, on)).await?
}

#[tauri::command]
pub(crate) async fn pause_memory_row(
    state: State<'_, ShellState>,
    id: String,
    paused: bool,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::pause_row(&work, &id, paused)).await?
}

#[tauri::command]
pub(crate) async fn pin_memory_row(
    state: State<'_, ShellState>,
    id: String,
    pinned: bool,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main(move || memory::pin_row(&work, &id, pinned)).await?
}

#[tauri::command]
pub(crate) async fn rollback_soul_memory() -> Result<memory::MemoryFiles, String> {
    off_main(memory::rollback_soul).await?
}

#[tauri::command]
pub(crate) async fn add_personal_fact(
    state: State<'_, ShellState>,
    text: String,
    group: String,
) -> Result<memory::Notes, String> {
    let work = workspace(&state);
    off_main_in_turn(move || memory::add_fact(&work, &text, &group)).await?
}

/// Saves the readable copy in Downloads on this computer. Desktop only.
#[tauri::command]
pub(crate) async fn export_personal() -> Result<String, String> {
    off_main(|| {
        let dir = nyx_core::diagnostics::downloads_dir()
            .ok_or_else(|| "Couldn't find your Downloads folder.".to_string())?;
        memory::export_to(&dir)
    })
    .await?
}

/// The memory map's graph: nodes and the edges between them. Desktop only,
/// like the wiki: it is not a web command.
#[tauri::command]
pub(crate) async fn memory_graph() -> Result<nyx_core::amr::MemoryGraph, String> {
    off_main(memory::graph).await?
}

/// Updates the Obsidian-friendly wiki of the plain memory. Desktop only.
#[tauri::command]
pub(crate) async fn export_memory_wiki() -> Result<String, String> {
    off_main(memory::export_wiki).await?
}

/// Deletes every learned line for good. Desktop only; the page asks first.
#[tauri::command]
pub(crate) async fn wipe_personal(state: State<'_, ShellState>) -> Result<memory::Wiped, String> {
    let work = workspace(&state);
    off_main(move || memory::wipe(&work)).await?
}

#[tauri::command]
pub(crate) async fn get_memory_files() -> Result<memory::MemoryFiles, String> {
    off_main(memory::load_files).await?
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MemoryFileSaved {
    files: memory::MemoryFiles,
    redacted: bool,
}

#[tauri::command]
pub(crate) async fn save_memory_file(
    name: String,
    text: String,
    base: String,
) -> Result<MemoryFileSaved, String> {
    off_main(move || {
        let (files, redacted) = memory::save_file(&name, &text, &base)?;
        Ok(MemoryFileSaved { files, redacted })
    })
    .await?
}

#[tauri::command]
pub(crate) async fn restore_memory_file(name: String) -> Result<memory::MemoryFiles, String> {
    off_main(move || memory::restore_file(&name)).await?
}

#[tauri::command]
pub(crate) async fn reflect_memory(
    state: State<'_, ShellState>,
    conversation_id: Option<String>,
) -> Result<memory::ReflectResult, String> {
    let dir = state.config_dir.clone();
    off_main(move || memory::reflect(&dir, conversation_id.as_deref())).await?
}

#[tauri::command]
pub(crate) async fn tidy_memory_ledger() -> Result<memory::MemoryFiles, String> {
    off_main(memory::tidy_ledger).await?
}

#[tauri::command]
pub(crate) async fn apply_memory_raw_tidy() -> Result<memory::MemoryFiles, String> {
    off_main_in_turn(memory::apply_raw_tidy).await?
}

#[tauri::command]
pub(crate) async fn dismiss_memory_raw_tidy() -> Result<memory::MemoryFiles, String> {
    off_main_in_turn(memory::dismiss_raw_tidy).await?
}

#[tauri::command]
pub(crate) async fn get_memory_retention() -> Result<memory::RetentionSetting, String> {
    off_main(memory::retention_setting).await
}

#[tauri::command]
pub(crate) async fn set_memory_retention(days: u32) -> Result<memory::RetentionSetting, String> {
    off_main_in_turn(move || memory::set_retention(days)).await?
}

#[tauri::command]
pub(crate) async fn get_chat_archive() -> Result<memory::ArchiveSetting, String> {
    off_main(memory::archive_setting).await
}

#[tauri::command]
pub(crate) async fn set_chat_archive(days: u32) -> Result<memory::ArchiveSetting, String> {
    off_main_in_turn(move || memory::set_archive(days)).await?
}
