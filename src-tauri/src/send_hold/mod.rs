//! The send hold's one shell command.

/// Undo on a held send's bar. Only this click reaches the hold: no model
/// tool, paired browser or automation can cancel or release one.
#[tauri::command]
pub fn undo_send_hold(id: String) -> Result<(), String> {
    grokhub_agent::harness::send_hold::undo(&id, grokhub_agent::harness::UndoAsk::from_click())
}
