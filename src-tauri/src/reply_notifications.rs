use crate::ShellState;
use tauri::State;

/// Report the chat actually visible in the main local shell, not the last
/// one to emit an event. This is in-memory notification state only.
#[tauri::command]
pub(crate) fn set_viewed_chat(
    state: State<'_, ShellState>,
    window: tauri::WebviewWindow,
    conversation_id: Option<String>,
) {
    #[cfg(desktop)]
    if window.label() == "main" {
        state.notified.set_viewed_chat(conversation_id);
    }
    #[cfg(not(desktop))]
    let _ = (state, window, conversation_id);
}
