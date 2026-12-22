//! Per-chat follow-ups held for after the current reply. Saved under
//! `sessions/<id>/held-followups.json` so a reload or crash does not drop them.

use std::path::{Path, PathBuf};

use crate::code_sessions::session_dir;

const FILE: &str = "held-followups.json";

fn path(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    Some(session_dir(config_dir, conversation_id)?.join(FILE))
}

/// Lines waiting for this chat, oldest first. Missing or unreadable is empty.
pub fn load(config_dir: &Path, conversation_id: &str) -> Vec<String> {
    let Some(file) = path(config_dir, conversation_id) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&text)
        .unwrap_or_default()
        .into_iter()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Replace this chat's held lines. An empty list removes the file.
pub fn save(config_dir: &Path, conversation_id: &str, lines: &[String]) -> Result<(), String> {
    let file = path(config_dir, conversation_id).ok_or_else(|| "bad session id".to_string())?;
    let kept: Vec<String> = lines
        .iter()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();
    if kept.is_empty() {
        let _ = std::fs::remove_file(&file);
        return Ok(());
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let body = serde_json::to_string(&kept).map_err(|err| err.to_string())?;
    std::fs::write(file, body).map_err(|err| err.to_string())
}

/// Add lines after whatever is already held.
pub fn append(config_dir: &Path, conversation_id: &str, lines: &[String]) -> Result<(), String> {
    let mut held = load(config_dir, conversation_id);
    held.extend(lines.iter().cloned());
    save(config_dir, conversation_id, &held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_followups_round_trip_and_survive_a_reload() {
        let dir = std::env::temp_dir().join(format!(
            "held-followups-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        save(&dir, "chat-a", &["then deploy".into(), "  ".into()]).unwrap();
        append(&dir, "chat-a", &["and tell me".into()]).unwrap();
        assert_eq!(
            load(&dir, "chat-a"),
            vec!["then deploy".to_string(), "and tell me".to_string()]
        );
        assert!(load(&dir, "chat-b").is_empty());
        save(&dir, "chat-a", &[]).unwrap();
        assert!(load(&dir, "chat-a").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
