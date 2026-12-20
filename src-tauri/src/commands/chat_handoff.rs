//! Load and save a chat's Steer or Queue choice, and note a queued handoff.

use tauri::State;

use crate::chat_handoff::Handoff;
use crate::ShellState;

#[tauri::command]
pub(crate) fn load_busy_mode(state: State<'_, ShellState>, conversation_id: String) -> String {
    crate::chat_handoff::load_mode(&state.config_dir, &conversation_id)
}

#[tauri::command]
pub(crate) fn save_busy_mode(
    state: State<'_, ShellState>,
    conversation_id: String,
    mode: String,
) -> Result<(), String> {
    crate::chat_handoff::save_mode(&state.config_dir, &conversation_id, &mode)
}

#[tauri::command]
pub(crate) fn note_task_handoff(
    state: State<'_, ShellState>,
    conversation_id: String,
    text: String,
) -> Result<(), String> {
    crate::chat_handoff::note_handoff(&state.config_dir, &conversation_id, &text)
}

#[tauri::command]
pub(crate) fn load_task_handoff(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Option<Handoff> {
    crate::chat_handoff::load_handoff(&state.config_dir, &conversation_id)
}
