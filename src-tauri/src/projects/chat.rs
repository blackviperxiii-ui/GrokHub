//! A project attached to a Chat. The Chat composer's Project chip picks one
//! of the project list's folders (or any folder); the chat then works in it
//! with full coding power: the coding rules and skills, the repo tools, the
//! explore, review and worktree helpers, and git writes through the push
//! guard (`crate::code_agent::bind_project`).
//!
//! The folder is kept in `<config>/sessions/<id>/project`, so the binding
//! survives a restart. It never carries the Code tab's `code` mark, so the
//! chat stays out of the Code tab's session list and the Code tab works as
//! before.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::code_sessions::session_dir;

/// The attached folder, one path, in the chat's session directory.
pub(crate) const PROJECT_FILE: &str = "project";

/// What the chat header shows for an attached project.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatProject {
    pub path: String,
    pub name: String,
    /// The checked-out branch, when the folder is a git repo on a branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Files changed and not yet committed.
    pub dirty: u32,
    pub is_repo: bool,
}

fn file(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    Some(session_dir(config_dir, conversation_id)?.join(PROJECT_FILE))
}

/// The folder attached to the chat, when it is still on disk.
pub fn folder(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(file(config_dir, conversation_id)?).ok()?;
    let path = text.trim();
    if path.is_empty() || path.contains('\n') || path.contains('\0') {
        return None;
    }
    let path = PathBuf::from(path);
    path.is_dir().then_some(path)
}

/// Attaches `folder` to the chat. Replaces a folder attached before.
pub fn attach(config_dir: &Path, conversation_id: &str, folder: &Path) -> Result<PathBuf, String> {
    if !folder.is_dir() {
        return Err("That folder isn't on this computer any more. Pick another.".into());
    }
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    let text = folder.to_string_lossy().into_owned();
    if text.contains('\n') || text.contains('\0') {
        return Err("That folder's name can't be kept. Pick another.".into());
    }
    let path = file(config_dir, conversation_id).ok_or("This chat can't keep a project.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    nyx_core::work_file::write_private_atomic(&path, text.as_bytes())?;
    Ok(folder)
}

/// Takes the project off the chat. A chat with none is left as it is.
pub fn detach(config_dir: &Path, conversation_id: &str) {
    if let Some(path) = file(config_dir, conversation_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// The header line's facts for `folder`: its name, branch and changed files.
pub fn status(folder: &Path) -> ChatProject {
    let repo = nyx_code::repo::repo(folder);
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned());
    let dirty = u32::try_from(repo.files.len()).unwrap_or(u32::MAX);
    ChatProject {
        path: folder.to_string_lossy().into_owned(),
        name,
        branch: repo.branch,
        dirty,
        is_repo: repo.is_repo,
    }
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
