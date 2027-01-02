//! The Chat composer's Project chip: attach a project to a chat, read it back
//! for the header, and take it off. The work lives in `projects::chat`.

use std::path::Path;

use tauri::{AppHandle, State};

use crate::projects::chat::{self, ChatProject};
use crate::projects::Op as P;
use crate::slash::Op;
use crate::{code_agent, drop_worker, off_main, slash_ops, ShellState};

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

/// Refuses a change while a reply runs: swapping the worker would cancel
/// that reply mid-turn.
fn may_change(state: &ShellState, conversation_id: &str) -> Result<(), String> {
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
    nyx_agent::clear_live_project_folder(conversation_id);
    code_agent::bind(&state.config_dir, conversation_id, false);
    nyx_agent::code_panel::bind_session(conversation_id, &state.config_dir, None);
    Ok(())
}

const MAX_PROJECT_FILES: usize = 80;
const WALK_FILE_CAP: usize = 2000;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "dist",
    "build",
    "__pycache__",
];

/// Lists relative paths in the chat's attached project folder, filtered by `query`.
#[tauri::command]
pub(crate) async fn chat_project_files(
    state: State<'_, ShellState>,
    conversation_id: String,
    query: Option<String>,
) -> Result<Vec<String>, String> {
    let dir = chat::folder(&state.config_dir, &conversation_id)
        .ok_or_else(|| "Attach a project to this chat first.".to_string())?;
    let needle = query.unwrap_or_default();
    off_main(move || list_project_files(&dir, &needle)).await
}

pub(crate) fn list_project_files(root: &Path, query: &str) -> Vec<String> {
    let mut files = git_project_files(root).unwrap_or_else(|| walk_project_files(root));
    let q = query.trim().to_ascii_lowercase();
    if !q.is_empty() {
        files.retain(|p| p.to_ascii_lowercase().contains(&q));
        files.sort_by(|a, b| {
            let a_base = a.rsplit('/').next().unwrap_or(a).to_ascii_lowercase();
            let b_base = b.rsplit('/').next().unwrap_or(b).to_ascii_lowercase();
            let a_rank = if a_base.starts_with(&q) {
                0u8
            } else if a_base.contains(&q) {
                1u8
            } else {
                2u8
            };
            let b_rank = if b_base.starts_with(&q) {
                0u8
            } else if b_base.contains(&q) {
                1u8
            } else {
                2u8
            };
            a_rank.cmp(&b_rank).then_with(|| a.cmp(b))
        });
    } else {
        files.sort();
    }
    files.dedup();
    files.truncate(MAX_PROJECT_FILES);
    files
}

fn git_project_files(root: &Path) -> Option<Vec<String>> {
    if !root.join(".git").exists() {
        return None;
    }
    let mut cmd = nyx_core::git_cmd::git();
    cmd.current_dir(root)
        .args(["ls-files", "--cached", "--others", "--exclude-standard"]);
    let stdout = nyx_core::proc_util::output_within(
        &mut cmd,
        std::time::Duration::from_secs(3),
        512 * 1024,
    )?;
    let files: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.replace('\\', "/"))
        .take(WALK_FILE_CAP)
        .collect();
    Some(files)
}

fn walk_project_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name_str.as_ref()) {
                    subdirs.push(path);
                }
            } else if ft.is_file() {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                    if out.len() >= WALK_FILE_CAP {
                        return out;
                    }
                }
            }
        }
        subdirs.sort();
        subdirs.reverse();
        stack.extend(subdirs);
    }
    out
}

/// Runs a slash command. `/project` and `/room` typed in a chat attach or
/// detach that chat's project and leave the app's folder alone.
pub(crate) fn run_slash_op(
    state: &ShellState,
    op: Op,
    cx: &slash_ops::Ctx,
) -> Result<slash_ops::Applied, String> {
    let Some(id) = slash_ops::project_chat(cx) else {
        return slash_ops::run(op, cx);
    };
    let changes = matches!(
        op,
        Op::Project(P::Bind(_) | P::Room(_) | P::Clear | P::Delete { yes: true })
    );
    if changes {
        // Before the project list or the disk changes.
        may_change(state, id)?;
        if crate::code_sessions::session_dir(&state.config_dir, id).is_none() {
            return Err("This chat can't keep a project.".into());
        }
    }
    let mut done = slash_ops::run(op, cx)?;
    match done.workspace.take() {
        Some(path) if path.is_empty() => {
            if chat::attached(&state.config_dir, id)?.is_some() {
                detach_folder(state, id)?;
            }
        }
        Some(path) => {
            let home = std::env::var("HOME").ok();
            let folder = nyx_core::expand_project_root(path.trim(), home.as_deref());
            attach_folder(state, id, Path::new(&folder))?;
        }
        None => {}
    }
    Ok(done)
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
    nyx_agent::clear_live_project_folder(conversation_id);
    code_agent::bind_project(&state.config_dir, conversation_id);
    Ok(chat::status(&folder))
}

#[cfg(test)]
#[path = "chat_project_tests.rs"]
mod tests;
