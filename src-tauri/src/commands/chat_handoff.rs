//! Load and save a chat's Steer or Queue choice, and note a queued handoff.

use tauri::State;

use crate::chat_handoff::Handoff;
use crate::{off_main, ShellState};

#[tauri::command]
pub(crate) async fn load_busy_mode(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<String, String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::chat_handoff::load_mode(&dir, &conversation_id)).await
}

#[tauri::command]
pub(crate) async fn save_busy_mode(
    state: State<'_, ShellState>,
    conversation_id: String,
    mode: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::chat_handoff::save_mode(&dir, &conversation_id, &mode)).await?
}

#[tauri::command]
pub(crate) async fn note_task_handoff(
    state: State<'_, ShellState>,
    conversation_id: String,
    text: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::chat_handoff::note_handoff(&dir, &conversation_id, &text)).await?
}

#[tauri::command]
pub(crate) async fn load_task_handoff(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Option<Handoff>, String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::chat_handoff::load_handoff(&dir, &conversation_id)).await
}
