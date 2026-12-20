//! Load and save a chat's held follow-ups.

use tauri::State;

use crate::ShellState;

#[tauri::command]
pub(crate) fn load_held_followups(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Vec<String> {
    crate::held_followups::load(&state.config_dir, &conversation_id)
}

#[tauri::command]
pub(crate) fn save_held_followups(
    state: State<'_, ShellState>,
    conversation_id: String,
    lines: Vec<String>,
) -> Result<(), String> {
    crate::held_followups::save(&state.config_dir, &conversation_id, &lines)
}
