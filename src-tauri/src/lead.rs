//! The plan an earlier version saved in a session's own folder
//! (`<config>/sessions/<id>/plan.md`, removed with the session).

use std::path::{Path, PathBuf};

const PLAN: &str = "plan.md";

/// The id as a file name, or `None` for one that could leave the folder.
fn safe(conversation_id: &str) -> Option<&str> {
    let id = conversation_id.trim();
    let bad = id.is_empty()
        || id.len() > 200
        || id.contains('/')
        || id.contains('\\')
        || id.contains("..")
        || id.contains('\0');
    (!bad).then_some(id)
}

fn folder(config_dir: &Path, conversation_id: &str) -> Option<PathBuf> {
    Some(config_dir.join("sessions").join(safe(conversation_id)?))
}

#[cfg(test)]
fn write(config_dir: &Path, conversation_id: &str, name: &str, text: &str) -> std::io::Result<()> {
    let dir = folder(config_dir, conversation_id)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad session id"))?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(name), text)
}

/// No turn writes a plan now; only tests write one, and a session saved
/// before keeps its file.
#[cfg(test)]
pub fn save_plan(config_dir: &Path, conversation_id: &str, text: &str) -> std::io::Result<()> {
    write(config_dir, conversation_id, PLAN, text)
}

/// The session's plan as last shown, or as the person edited it.
pub fn read_plan(config_dir: &Path, conversation_id: &str) -> Option<String> {
    std::fs::read_to_string(folder(config_dir, conversation_id)?.join(PLAN)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-lead-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn a_saved_plan_reads_back() {
        let cfg = temp_dir("plan");
        assert_eq!(read_plan(&cfg, "s1"), None);
        save_plan(&cfg, "s1", "1. Read\n\nTasks\n1. Write the note").expect("save");
        assert_eq!(
            read_plan(&cfg, "s1").as_deref(),
            Some("1. Read\n\nTasks\n1. Write the note")
        );
        assert_eq!(
            std::fs::read_to_string(cfg.join("sessions").join("s1").join("plan.md")).expect("file"),
            "1. Read\n\nTasks\n1. Write the note"
        );
        save_plan(&cfg, "s1", "1. Edited").expect("save again");
        assert_eq!(read_plan(&cfg, "s1").as_deref(), Some("1. Edited"));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn an_id_that_could_leave_the_folder_has_no_files() {
        let cfg = temp_dir("ids");
        for id in ["a/b", "a\\b", "..", "", "nul\0"] {
            assert_eq!(folder(&cfg, id), None, "{id:?}");
            assert!(save_plan(&cfg, id, "x").is_err(), "{id:?}");
            assert_eq!(read_plan(&cfg, id), None, "{id:?}");
        }
        assert_eq!(folder(&cfg, "s1"), Some(cfg.join("sessions").join("s1")));
        let _ = std::fs::remove_dir_all(&cfg);
    }
}
