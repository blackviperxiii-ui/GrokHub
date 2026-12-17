//! The Chat composer's Project chip: attach a project to a chat, read it back
//! for the header, and take it off. The work lives in `projects::chat`.

use std::path::Path;

use tauri::{AppHandle, State};

use crate::projects::chat::{self, ChatProject};
use crate::{code_agent, drop_worker, off_main, ShellState};

const CODE_TAB_SESSION: &str =
    "This chat is a Code tab session, so it already works in its own project.";
const REPLY_RUNNING: &str = "Wait for the reply to finish, then change the project.";

/// The project attached to the chat, with its branch and changed files, or
/// marked missing when its folder isn't on disk any more.
#[tauri::command]
pub(crate) async fn chat_project_get(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<Option<ChatProject>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat::attached(&dir, &conversation_id).map(|a| a.as_ref().map(chat::shown)))
        .await?
}

/// Attaches a folder from the project list (or any folder) to the chat.
#[tauri::command]
pub(crate) async fn chat_project_attach(
    state: State<'_, ShellState>,
    conversation_id: String,
    path: String,
) -> Result<ChatProject, String> {
    let home = std::env::var("HOME").ok();
    let folder = nyx_core::expand_project_root(path.trim(), home.as_deref());
    attach_folder(&state, &conversation_id, Path::new(&folder))
}

/// Opens the folder picker and attaches the folder picked. `None` when the
/// picker was closed.
#[tauri::command]
pub(crate) async fn chat_project_pick(
    app: AppHandle,
    conversation_id: String,
) -> Result<Option<ChatProject>, String> {
    #[cfg(desktop)]
    {
        use tauri::Manager;
        use tauri_plugin_dialog::DialogExt;
        off_main(move || {
            let picked = app
                .dialog()
                .file()
                .set_title("Attach a project folder")
                .blocking_pick_folder()
                .and_then(|p| p.into_path().ok());
            match picked {
                Some(dir) => {
                    attach_folder(&app.state::<ShellState>(), &conversation_id, &dir).map(Some)
                }
                None => Ok(None),
            }
        })
        .await?
    }
    #[cfg(mobile)]
    {
        let _ = (app, conversation_id);
        Err(crate::attach::NO_PICKER.into())
    }
}

/// Takes the project off the chat; its next message runs as a plain Chat.
#[tauri::command]
pub(crate) async fn chat_project_detach(
    state: State<'_, ShellState>,
    conversation_id: String,
) -> Result<(), String> {
    detach_folder(&state, &conversation_id)
}

/// Refuses a change while the chat is a Code tab session, or while a reply
/// runs: swapping the worker would cancel that reply mid-turn.
fn may_change(state: &ShellState, conversation_id: &str) -> Result<(), String> {
    if state.code_sessions.holds(conversation_id) {
        return Err(CODE_TAB_SESSION.into());
    }
    let running = state
        .chats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(conversation_id)
        .is_some_and(|session| session.busy());
    if running {
        return Err(REPLY_RUNNING.into());
    }
    Ok(())
}

fn detach_folder(state: &ShellState, conversation_id: &str) -> Result<(), String> {
    may_change(state, conversation_id)?;
    chat::detach(&state.config_dir, conversation_id);
    // The next message starts a worker with the Chat rules again.
    drop_worker(state, conversation_id);
    code_agent::bind(&state.config_dir, conversation_id, false);
    nyx_agent::code_panel::bind_session(conversation_id, &state.config_dir, None);
    Ok(())
}

pub(crate) fn attach_folder(
    state: &ShellState,
    conversation_id: &str,
    folder: &Path,
) -> Result<ChatProject, String> {
    may_change(state, conversation_id)?;
    let folder = chat::attach(&state.config_dir, conversation_id, folder)?;
    // The next message starts a worker with the coding rules and the folder.
    drop_worker(state, conversation_id);
    code_agent::bind_project(&state.config_dir, conversation_id);
    Ok(chat::status(&folder))
}

#[cfg(test)]
#[path = "chat_project_tests.rs"]
mod tests;
