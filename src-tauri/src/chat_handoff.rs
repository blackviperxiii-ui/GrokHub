//! Per-chat Steer or Queue choice, and the last queued task that started.
//! Saved under `sessions/<id>/` so a reload keeps the choice and the handoff.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::code_sessions::session_dir;

const MODE_FILE: &str = "busy-mode.json";
const HANDOFF_FILE: &str = "handoff.json";

/// Steer joins the running reply. Queue waits and starts as the next turn.
pub const STEER: &str = "steer";
pub const QUEUE: &str = "queue";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModeFile {
    mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub text: String,
    pub at: u64,
}

fn file(config_dir: &Path, conversation_id: &str, name: &str) -> Option<PathBuf> {
    Some(session_dir(config_dir, conversation_id)?.join(name))
}

fn clean_mode(mode: &str) -> &'static str {
    if mode == QUEUE {
        QUEUE
    } else {
        STEER
    }
}

/// This chat's choice while a reply runs. Missing or unknown is steer.
pub fn load_mode(config_dir: &Path, conversation_id: &str) -> String {
    let Some(path) = file(config_dir, conversation_id, MODE_FILE) else {
        return STEER.to_string();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return STEER.to_string();
    };
    let mode = serde_json::from_str::<ModeFile>(&text)
        .map(|saved| saved.mode)
        .unwrap_or_default();
    clean_mode(&mode).to_string()
}

/// Save steer or queue for this chat. Anything else is saved as steer.
pub fn save_mode(config_dir: &Path, conversation_id: &str, mode: &str) -> Result<(), String> {
    let path =
        file(config_dir, conversation_id, MODE_FILE).ok_or_else(|| "bad session id".to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let body = serde_json::to_string(&ModeFile {
        mode: clean_mode(mode).to_string(),
    })
    .map_err(|err| err.to_string())?;
    std::fs::write(path, body).map_err(|err| err.to_string())
}

/// Record the queued task that just started. Empty text writes nothing.
pub fn note_handoff(config_dir: &Path, conversation_id: &str, text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let path = file(config_dir, conversation_id, HANDOFF_FILE)
        .ok_or_else(|| "bad session id".to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let body = serde_json::to_string(&Handoff {
        text: text.to_string(),
        at: nyx_core::now_ms(),
    })
    .map_err(|err| err.to_string())?;
    std::fs::write(path, body).map_err(|err| err.to_string())
}

/// The last queued task that started on this chat, if one was recorded.
pub fn load_handoff(config_dir: &Path, conversation_id: &str) -> Option<Handoff> {
    let path = file(config_dir, conversation_id, HANDOFF_FILE)?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chat-handoff-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn queue_mode_and_the_handoff_survive_a_reload() {
        let dir = scratch();
        assert_eq!(load_mode(&dir, "chat-a"), "steer");
        save_mode(&dir, "chat-a", "queue").unwrap();
        assert_eq!(load_mode(&dir, "chat-a"), "queue");
        assert_eq!(load_mode(&dir, "chat-b"), "steer");
        save_mode(&dir, "chat-a", "nope").unwrap();
        assert_eq!(load_mode(&dir, "chat-a"), "steer");
        save_mode(&dir, "chat-a", "queue").unwrap();
        note_handoff(&dir, "chat-a", "  then deploy  ").unwrap();
        let handoff = load_handoff(&dir, "chat-a").expect("handoff");
        assert_eq!(handoff.text, "then deploy");
        assert!(handoff.at > 0);
        assert!(load_handoff(&dir, "chat-b").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
