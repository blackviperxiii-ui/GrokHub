//! Chat attachments, history, tabs, and project-session IPC commands.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(desktop)]
use tauri::Manager;
use tauri::{AppHandle, State};

use crate::{
    attach, begin_chat_load, chat_tabs, chat_zoom, claude_chat, detach_chat, drop_worker, end_chat,
    end_chat_load, history, model_mods, off_main, set_last_chat, ShellState,
};

/// A pasted or dropped file from the webview or the web app, as base64.
#[tauri::command]
pub(crate) async fn stage_attachment(
    state: State<'_, ShellState>,
    conversation_id: String,
    name: String,
    data: String,
) -> Result<attach::Staged, String> {
    let trays = state.trays.clone();
    let config_dir = state.config_dir.clone();
    let mods = model_mods(&state);
    off_main(move || {
        let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
        trays.stage_base64(&config_dir, &conversation_id, &name, &data, &mods)
    })
    .await?
}

/// Files dropped on the window, by path. The window only: the web app sends
/// bytes.
#[tauri::command]
pub(crate) async fn stage_attachment_paths(
    state: State<'_, ShellState>,
    conversation_id: String,
    paths: Vec<String>,
) -> Result<Vec<attach::Outcome>, String> {
    let trays = state.trays.clone();
    let config_dir = state.config_dir.clone();
    let mods = model_mods(&state);
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    off_main(move || {
        stage_paths(
            &trays,
            &config_dir,
            &mods,
            &conversation_id,
            paths.into_iter(),
        )
    })
    .await
}

pub(crate) fn stage_paths(
    trays: &attach::Trays,
    config_dir: &Path,
    mods: &[String],
    conversation_id: &str,
    paths: impl Iterator<Item = PathBuf>,
) -> Vec<attach::Outcome> {
    let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
    paths
        .map(|path| {
            trays
                .stage_path(config_dir, conversation_id, &path, &mods)
                .into()
        })
        .collect()
}

/// The composer's + button: the system picker, then each file is staged.
#[tauri::command]
pub(crate) async fn pick_attachments(
    app: AppHandle,
    conversation_id: String,
) -> Result<Vec<attach::Outcome>, String> {
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let (trays, config_dir, mods) = {
            let state = app.state::<ShellState>();
            (
                state.trays.clone(),
                state.config_dir.clone(),
                model_mods(&state),
            )
        };
        let picked = app
            .dialog()
            .file()
            .set_title("Add to chat")
            .blocking_pick_files()
            .unwrap_or_default();
        let paths: Vec<PathBuf> = picked
            .into_iter()
            .filter_map(|p| p.into_path().ok())
            .collect();
        off_main(move || {
            stage_paths(
                &trays,
                &config_dir,
                &mods,
                &conversation_id,
                paths.into_iter(),
            )
        })
        .await
    }
    #[cfg(mobile)]
    {
        let _ = (app, conversation_id);
        Err(attach::NO_PICKER.into())
    }
}

/// The chip's ×.
#[tauri::command]
pub(crate) fn remove_attachment(
    state: State<'_, ShellState>,
    conversation_id: String,
    path: String,
) {
    state.trays.remove(&conversation_id, &path);
}

/// History: the shell's saved chats, newest first.
#[tauri::command]
pub(crate) async fn list_chats(
    state: State<'_, ShellState>,
) -> Result<Vec<history::ChatRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::list(&dir)).await
}

#[tauri::command]
pub(crate) async fn search_chats(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<history::ChatRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::search(&dir, &query)).await
}

/// Opens a saved chat: its newest `limit` lines, and it becomes the chat the
/// next launch reopens. The next message resumes it (`agent::serve`).
#[tauri::command]
pub(crate) async fn load_chat(
    state: State<'_, ShellState>,
    id: String,
    limit: Option<usize>,
) -> Result<history::Transcript, String> {
    let dir = state.config_dir.clone();
    let ticket = begin_chat_load(&state, &id);
    let shown =
        off_main(move || history::load(&dir, &id, limit.unwrap_or(history::LOAD_CAP))).await??;
    end_chat_load(&state, ticket, &shown.id);
    Ok(shown)
}

/// A saved chat folded into topic groups for the zoomed-out view.
#[tauri::command]
pub(crate) async fn chat_zoom(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_zoom::Zoom, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_zoom::zoom(&dir, &id)).await?
}

/// The chat the Chat tab opens at launch: Main, made first if there is none.
#[tauri::command]
pub(crate) async fn get_start_chat(
    state: State<'_, ShellState>,
) -> Result<history::Transcript, String> {
    let dir = state.config_dir.clone();
    // Main is never a Code tab session.
    let ticket = begin_chat_load(&state, "");
    let shown = off_main(move || {
        let id = chat_tabs::ensure_main(&dir, nyx_core::now_ms())?;
        history::load(&dir, &id, history::LOAD_CAP)
    })
    .await??;
    end_chat_load(&state, ticket, &shown.id);
    Ok(shown)
}

/// Clear chat: a running reply stops and the chat's saved history goes.
/// Main always stays, so clearing it swaps in an empty Main and returns it;
/// any other chat returns nothing.
#[tauri::command]
pub(crate) async fn clear_chat(
    state: State<'_, ShellState>,
    id: String,
) -> Result<Option<history::Transcript>, String> {
    let dir = state.config_dir.clone();
    let doomed = id.clone();
    let fresh = off_main(move || {
        if chat_tabs::main_id(&dir).as_deref() == Some(doomed.trim()) {
            let main = chat_tabs::clear_main(&dir, nyx_core::now_ms())?;
            history::load(&dir, &main, history::LOAD_CAP).map(Some)
        } else {
            history::delete(&dir, &doomed).map(|()| None)
        }
    })
    .await??;
    end_chat(&state, &id);
    if let Some(shown) = &fresh {
        set_last_chat(&state, &shown.id);
    }
    Ok(fresh)
}

#[tauri::command]
pub(crate) async fn rename_chat(
    state: State<'_, ShellState>,
    id: String,
    title: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || history::rename(&dir, &id, &title)).await?
}

/// The page asks "Delete {title}?" first. A reply still running stops.
#[tauri::command]
pub(crate) async fn delete_chat(state: State<'_, ShellState>, id: String) -> Result<(), String> {
    let dir = state.config_dir.clone();
    let doomed = id.clone();
    off_main(move || history::delete(&dir, &doomed)).await??;
    end_chat(&state, &id);
    Ok(())
}

/// Tab strip: live chats (not archived / not soft-deleted).
#[tauri::command]
pub(crate) async fn list_chat_tabs(
    state: State<'_, ShellState>,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_tabs(&dir)).await
}

#[tauri::command]
pub(crate) async fn list_archived_chats(
    state: State<'_, ShellState>,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_archived(&dir)).await
}

#[tauri::command]
pub(crate) async fn list_deleted_chats(
    state: State<'_, ShellState>,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_deleted(&dir)).await
}

#[tauri::command]
pub(crate) async fn chat_tab_switch(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::switch_tab(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn chat_tab_pin(state: State<'_, ShellState>, id: String) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::pin_tab(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn chat_tab_rename(
    state: State<'_, ShellState>,
    id: String,
    title: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::rename_tab(&dir, &id, &title)).await?
}

#[tauri::command]
pub(crate) async fn chat_tab_archive(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::archive_tab(&dir, &id, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn chat_tab_unarchive(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::unarchive_tab(&dir, &id)).await?
}

#[tauri::command]
pub(crate) async fn chat_tab_soft_delete(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::soft_delete_tab(&dir, &id, nyx_core::now_ms())).await?
}

#[tauri::command]
pub(crate) async fn chat_tab_restore_deleted(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::restore_deleted_tab(&dir, &id)).await?
}

/// Code tab: live sessions for one project (not archived, not deleted).
#[tauri::command]
pub(crate) async fn list_project_sessions(
    state: State<'_, ShellState>,
    project: String,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_project_sessions(&dir, &project)).await
}

/// Code tab: archived sessions for one project.
#[tauri::command]
pub(crate) async fn list_archived_project_sessions(
    state: State<'_, ShellState>,
    project: String,
) -> Result<Vec<chat_tabs::ChatTab>, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::list_archived_project_sessions(&dir, &project)).await
}

/// Code tab: archive one project session in the chat-tab store. The file stays.
#[tauri::command]
pub(crate) async fn archive_project_session(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::archive_project_session(&dir, &id, nyx_core::now_ms())).await?
}

/// Code tab: put an archived project session back on the live list.
#[tauri::command]
pub(crate) async fn restore_project_session(
    state: State<'_, ShellState>,
    id: String,
) -> Result<chat_tabs::ChatTab, String> {
    let dir = state.config_dir.clone();
    off_main(move || chat_tabs::restore_project_session(&dir, &id)).await?
}

/// Code tab: soft-delete the session in chat-tabs (keeping its session dir for Undo)
/// and detach live runtime handles. Main is refused before anything stops.
#[tauri::command]
pub(crate) async fn delete_project_session(
    state: State<'_, ShellState>,
    id: String,
) -> Result<(), String> {
    let dir = state.config_dir.clone();
    let delete_id = id.clone();
    off_main(move || chat_tabs::delete_project_session(&dir, &delete_id)).await??;
    detach_chat(&state, &id, false);
    Ok(())
}

/// Where History's Delete all is armed; the second click inside its window
/// deletes (`history::delete_all`).
static DELETE_ALL_ARM: Mutex<history::DeleteArm> = Mutex::new(history::DeleteArm::new());

/// Delete all: the first click arms it, a second within 5 s (and not within
/// half a second, a double-click's second half) deletes the chats of this
/// app the first click counted, and answers with their ids. Replies still
/// running stop. When a chat can't be deleted, the ones before it are gone
/// and still named, with the reason in `error`, so their replies stop too.
#[tauri::command]
pub(crate) async fn delete_all_chats(
    state: State<'_, ShellState>,
) -> Result<history::DeleteAll, String> {
    let dir = state.config_dir.clone();
    let done =
        off_main(move || history::delete_all(&dir, &DELETE_ALL_ARM, std::time::Instant::now()))
            .await??;
    for id in &done.ids {
        end_chat(&state, id);
    }
    Ok(done)
}

/// Cancel on the armed Delete all, or its window lapsing on the page.
#[tauri::command]
pub(crate) fn cancel_delete_all() {
    DELETE_ALL_ARM
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancel();
}

/// The sidebar's projects and folders, for History's Projects tree.
#[tauri::command]
pub(crate) async fn list_project_nodes(
    state: State<'_, ShellState>,
) -> Result<Vec<nyx_core::ProjectNode>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::project_nodes(&dir)).await?
}

/// Pins the chat, or unpins it when it is pinned; true when pinned now.
#[tauri::command]
pub(crate) async fn pin_chat(state: State<'_, ShellState>, id: String) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::toggle_pin(&dir, &id)).await?
}

/// Grok CLI sessions and the cabin's chats, read only.
#[tauri::command]
pub(crate) async fn list_read_only_chats(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<history::ReadOnlyRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::read_only(&dir, None, &query)).await
}

/// One of those chats' newest lines, shown in place; never resumed.
#[tauri::command]
pub(crate) async fn view_read_only_chat(
    state: State<'_, ShellState>,
    id: String,
) -> Result<history::Transcript, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::view_read_only(&dir, None, &id, history::LOAD_CAP)).await?
}

/// Tool steps a History search matched, over this app's chats.
#[tauri::command]
pub(crate) async fn search_steps(
    state: State<'_, ShellState>,
    query: String,
) -> Result<Vec<history::StepRow>, String> {
    let dir = state.config_dir.clone();
    off_main(move || history::step_search(&dir, &query)).await
}

/// A bubble's Delete message…, after the page asked. The ask `text` goes
/// alone; with `reply` its reply goes whole. A reply still running refuses.
/// The idle worker ends, so the next message resumes from the trimmed file.
#[tauri::command]
pub(crate) async fn forget_message(
    state: State<'_, ShellState>,
    id: String,
    reply: bool,
    text: Option<String>,
    later: usize,
) -> Result<bool, String> {
    let dir = state.config_dir.clone();
    let key = id.clone();
    let removed =
        off_main(move || history::forget(&dir, &key, reply, text.as_deref(), later)).await??;
    // A chat on the Claude plan: Claude Code's own session still has it.
    if removed {
        claude_chat::forget_session(&state.config_dir, &id)?;
    }
    drop_worker(&state, &id);
    Ok(removed)
}
