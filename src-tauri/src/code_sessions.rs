//! What a saved Code tab session left under `<config>/sessions/<id>`: the
//! folder it worked in (`workspace`), where it left off (`checkpoint.json`)
//! and the durable `code` mark.
//!
//! The Code tab is gone. A saved Code session is now a chat with its folder
//! attached as the chat's project ([`crate::projects::chat`]), so it opens in
//! Chat with full coding power and History shows its project.
//! [`migrate_to_chats`] makes that so at every launch. It only adds the chat's
//! project file: the old files are kept as they are, read only, for one
//! release, and the chat's saved turns are never touched.

use std::path::{Path, PathBuf};

/// The saved folder, one path, next to the session's plan.
pub(crate) const WORKSPACE_FILE: &str = "workspace";
/// Where the session left off. `code_keep` reads and writes it.
pub(crate) const CHECKPOINT_FILE: &str = "checkpoint.json";
/// The durable mark that the Code tab bound this conversation.
pub(crate) const CODE_MARK: &str = "code";

/// Attaches each saved Code session's folder to its chat as the chat's
/// project, and returns how many it attached. A session already attached
/// (in Chat, or by an earlier launch) keeps its project, so a second run
/// changes nothing. A folder that is gone is attached all the same: the chat
/// shows it as missing and the person can pick another.
pub fn migrate_to_chats(config_dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(config_dir.join("sessions")) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .filter(|id| migrate_one(config_dir, id))
        .count()
}

fn migrate_one(config_dir: &Path, conversation_id: &str) -> bool {
    if !is_code_marked(config_dir, conversation_id) {
        return false;
    }
    // A project file that can't be read is left alone, never replaced.
    if !matches!(
        crate::projects::chat::attached(config_dir, conversation_id),
        Ok(None)
    ) {
        return false;
    }
    read_workspace(config_dir, conversation_id).is_some_and(|folder| {
        crate::projects::chat::keep(config_dir, conversation_id, &folder).is_ok()
    })
}

/// The id as a file name, or `None` for one that could leave the folder.
fn safe(conversation_id: &str) -> Option<&str> {
    let id = conversation_id.trim();
    let bad = id.is_empty()
        || id == "."
        || id == ".."
        || id.len() > 200
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('\0');
    (!bad).then_some(id)
}

/// `<config>/sessions/<id>`, or `None` for an id that could leave that folder.
pub(crate) fn session_dir(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    Some(config_dir.join("sessions").join(safe(conversation_id)?))
}

/// Deletes `<config>/sessions/<id>`: the workspace file, the checkpoint,
/// the plan and anything else kept for that session.
pub fn remove_session_dir(config_dir: &Path, conversation_id: &str) {
    if let Some(dir) = session_dir(config_dir, conversation_id) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn workspace_file(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    Some(session_dir(config_dir, conversation_id)?.join(WORKSPACE_FILE))
}

fn read_workspace(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(workspace_file(config_dir, conversation_id)?).ok()?;
    let path = text.trim();
    if path.is_empty() || path.contains('\n') || path.contains('\0') {
        return None;
    }
    Some(PathBuf::from(path))
}

/// True when the Code tab bound this conversation as a Code session.
pub fn is_code_marked(config_dir: &Path, conversation_id: &str) -> bool {
    session_dir(config_dir, conversation_id).is_some_and(|dir| dir.join(CODE_MARK).is_file())
}

#[cfg(test)]
#[path = "code_sessions_tests.rs"]
mod tests;
