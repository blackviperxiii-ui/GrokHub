//! Load and save a chat's held follow-ups.

use tauri::State;

use crate::{off_main, ShellState};

#[tauri::command]
pub(crate) async fn load_held_followups(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Vec<String>, String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::held_followups::load(&dir, &conversation_id)).await
}

#[tauri::command]
pub(crate) async fn save_held_followups(
    state: State<'_, ShellState>,
    conversation_id: String,
    lines: Vec<String>,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || crate::held_followups::save(&dir, &conversation_id, &lines)).await?
}
