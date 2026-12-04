//! The send hold's one shell command.

/// Undo on a held send's bar. Only this click reaches the hold: no model
/// tool, paired browser or automation can cancel or release one.
#[tauri::command]
pub fn undo_send_hold(id: String) -> Result<(), String> {
    nyx_agent::harness::send_hold::undo(&id, nyx_agent::harness::UndoAsk::from_click())
}
