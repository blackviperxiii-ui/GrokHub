//! A project attached to a Chat. The Chat composer's Project chip picks one
//! of the project list's folders (or any folder); the chat then works in it
//! with full coding power: the coding rules and skills, the repo tools, the
//! explore, review and worktree helpers, and git writes through the push
//! guard (`crate::code_agent::bind_project`).
//!
//! The folder is kept in `<config>/sessions/<id>/project`, so the binding
//! survives a restart. A saved session from the old Code tab gets its folder
//! attached here at launch (`crate::code_sessions::migrate_to_chats`).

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
    /// The folder is still attached but isn't on disk (drive unplugged,
    /// renamed, moved). The chat runs without it until the person picks
    /// another or detaches it.
    pub missing: bool,
}

/// What the chat's project file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attached {
    /// The folder is on disk.
    Here(PathBuf),
    /// The folder was attached and isn't on disk any more. The path is kept.
    Missing(PathBuf),
}

pub(crate) const READ_FAILED: &str = "This chat's project couldn't be read.";

fn file(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    Some(session_dir(config_dir, conversation_id)?.join(PROJECT_FILE))
}

/// The folder attached to the chat, on disk or not. `Ok(None)` when the chat
/// has none; `Err` when the project file is there but can't be read.
pub fn attached(config_dir: &Path, conversation_id: &str) -> Result<Option<Attached>, String> {
    let Some(file) = file(config_dir, conversation_id) else {
        return Ok(None);
    };
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{READ_FAILED} {e}")),
    };
    let path = text.trim();
    if path.is_empty() {
        return Ok(None);
    }
    if path.contains('\n') || path.contains('\0') {
        return Err(READ_FAILED.into());
    }
    let path = PathBuf::from(path);
    Ok(Some(if path.is_dir() {
        Attached::Here(path)
    } else {
        Attached::Missing(path)
    }))
}

/// The folder attached to the chat, when it is still on disk.
pub fn folder(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    match attached(config_dir, conversation_id) {
        Ok(Some(Attached::Here(path))) => Some(path),
        _ => None,
    }
}

/// Attaches `folder` to the chat. Replaces a folder attached before.
pub fn attach(config_dir: &Path, conversation_id: &str, folder: &Path) -> Result<PathBuf, String> {
    if !folder.is_dir() {
        return Err("That folder isn't on this computer any more. Pick another.".into());
    }
    let folder = folder
        .canonicalize()
        .unwrap_or_else(|_| folder.to_path_buf());
    keep(config_dir, conversation_id, &folder)?;
    Ok(folder)
}

/// Writes `folder` as the chat's project as it is, on disk or not.
pub(crate) fn keep(config_dir: &Path, conversation_id: &str, folder: &Path) -> Result<(), String> {
    let text = folder.to_string_lossy();
    if text.is_empty() || text.contains('\n') || text.contains('\0') {
        return Err("That folder's name can't be kept. Pick another.".into());
    }
    let path = file(config_dir, conversation_id).ok_or("This chat can't keep a project.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    nyx_core::work_file::write_private_atomic(&path, text.as_bytes())
}

/// Takes the project off the chat. A chat with none is left as it is.
pub fn detach(config_dir: &Path, conversation_id: &str) {
    if let Some(path) = file(config_dir, conversation_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// The name of the folder attached to the chat, here or missing, for
/// History's project badge.
pub fn name(config_dir: &Path, conversation_id: &str) -> Option<String> {
    match attached(config_dir, conversation_id) {
        Ok(Some(Attached::Here(folder) | Attached::Missing(folder))) => Some(name_of(&folder)),
        _ => None,
    }
}

fn name_of(folder: &Path) -> String {
    folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| folder.to_string_lossy().into_owned())
}

/// The header line's facts for `folder`: its name, branch and changed files.
pub fn status(folder: &Path) -> ChatProject {
    let repo = nyx_code::repo::repo(folder);
    let dirty = u32::try_from(repo.files.len()).unwrap_or(u32::MAX);
    ChatProject {
        path: folder.to_string_lossy().into_owned(),
        name: name_of(folder),
        branch: repo.branch,
        dirty,
        is_repo: repo.is_repo,
        missing: false,
    }
}

/// What the header and chip show for what the chat's project file holds.
pub fn shown(attached: &Attached) -> ChatProject {
    match attached {
        Attached::Here(folder) => status(folder),
        Attached::Missing(folder) => ChatProject {
            path: folder.to_string_lossy().into_owned(),
            name: name_of(folder),
            branch: None,
            dirty: 0,
            is_repo: false,
            missing: true,
        },
    }
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
