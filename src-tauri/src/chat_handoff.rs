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

/// What the finished task left, plus the queued line that starts next.
/// `text` is that queued line, so a handoff written before this record
/// still loads. `used` is set when the next turn takes the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub todos: Vec<String>,
    pub text: String,
    pub at: u64,
    #[serde(default)]
    pub used: bool,
}

const SUMMARY_CAP: usize = 4000;
const FILE_CAP: usize = 40;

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

/// Record the finished task and the queued line that just started.
/// Empty text writes nothing.
pub fn note_handoff(config_dir: &Path, conversation_id: &str, text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let (goal, summary) = finished_lines(config_dir, conversation_id);
    write_handoff(
        config_dir,
        conversation_id,
        &Handoff {
            id: conversation_id.to_string(),
            goal,
            status: "done".to_string(),
            summary,
            files: touched_files(config_dir, conversation_id),
            todos: todo_lines(config_dir, conversation_id),
            text: text.to_string(),
            at: nyx_core::now_ms(),
            used: false,
        },
    )
}

/// The last queued task that started on this chat, if one was recorded.
pub fn load_handoff(config_dir: &Path, conversation_id: &str) -> Option<Handoff> {
    let path = file(config_dir, conversation_id, HANDOFF_FILE)?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// The line this turn sends. When an unused handoff names this line, the
/// finished task is written in front and the handoff is marked used.
/// A different line leaves the handoff for the queued task.
pub fn with_context(config_dir: &Path, conversation_id: &str, text: &str, typed: &str) -> String {
    let Some(mut handoff) = load_handoff(config_dir, conversation_id) else {
        return text.to_string();
    };
    if handoff.used || handoff.status != "done" || !names_next(&handoff.text, text, typed) {
        return text.to_string();
    }
    let block = context_block(&handoff);
    handoff.used = true;
    let _ = write_handoff(config_dir, conversation_id, &handoff);
    format!("{block}\n\n{text}")
}

fn names_next(next: &str, text: &str, typed: &str) -> bool {
    let next = next.trim();
    if next.is_empty() {
        return false;
    }
    let text = text.trim();
    let typed = typed.trim();
    typed == next || text == next || text.ends_with(&format!("\n{next}"))
}

/// `without_handoff` in nyx-agent's session.rs reads this shape back to hide
/// it from the transcript.
fn context_block(handoff: &Handoff) -> String {
    let mut lines = vec![
        "Finished task".to_string(),
        format!("id: {}", handoff.id),
        format!("goal: {}", handoff.goal),
        format!("status: {}", handoff.status),
        format!("result: {}", handoff.summary),
    ];
    if !handoff.files.is_empty() {
        lines.push(format!("files: {}", handoff.files.join(", ")));
    }
    if !handoff.todos.is_empty() {
        lines.push(format!("todos: {}", handoff.todos.join("; ")));
    }
    lines.push(String::new());
    lines.push("Next task".to_string());
    lines.join("\n")
}

fn write_handoff(
    config_dir: &Path,
    conversation_id: &str,
    handoff: &Handoff,
) -> Result<(), String> {
    let path = file(config_dir, conversation_id, HANDOFF_FILE)
        .ok_or_else(|| "bad session id".to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let body = serde_json::to_string(handoff).map_err(|err| err.to_string())?;
    std::fs::write(path, body).map_err(|err| err.to_string())
}

fn finished_lines(config_dir: &Path, conversation_id: &str) -> (String, String) {
    let Ok(transcript) = crate::history::load(config_dir, conversation_id, 80) else {
        return (String::new(), String::new());
    };
    let mut goal = String::new();
    let mut summary = String::new();
    for line in &transcript.lines {
        match line.role {
            crate::history::Role::User => goal = clip(&line.text),
            crate::history::Role::Assistant => summary = clip(&line.text),
            crate::history::Role::Tools | crate::history::Role::Thought => {}
        }
    }
    (goal, summary)
}

fn clip(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= SUMMARY_CAP {
        return text.to_string();
    }
    text.chars().take(SUMMARY_CAP).collect()
}

fn touched_files(config_dir: &Path, conversation_id: &str) -> Vec<String> {
    let Some(root) = crate::code_sessions::session_dir(config_dir, conversation_id) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for folder in ["media", "attach"] {
        collect_files(&root.join(folder), folder, &mut files);
        if files.len() >= FILE_CAP {
            break;
        }
    }
    files.truncate(FILE_CAP);
    files.sort();
    files
}

fn collect_files(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= FILE_CAP {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let rel = format!("{prefix}/{name}");
        if path.is_dir() {
            collect_files(&path, &rel, out);
        } else if path.is_file() {
            out.push(rel);
        }
    }
}

fn todo_lines(config_dir: &Path, conversation_id: &str) -> Vec<String> {
    let _config = nyx_agent::perm::ConfigGuard::set(config_dir);
    nyx_agent::todos_for(conversation_id)
        .into_iter()
        .map(|item| {
            let content = item.content.trim();
            let status = item.status.trim();
            if status.is_empty() {
                content.to_string()
            } else {
                format!("{status}: {content}")
            }
        })
        .filter(|line| !line.is_empty())
        .collect()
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

    /// A queued task that starts keeps the finished task, and that record
    /// plus the rest of the queue are still there after the files are read
    /// again. The next turn's line carries the finished result.
    #[test]
    fn a_queued_start_keeps_the_finished_task_for_the_next_turn() {
        let dir = scratch();
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let id = "shell-handoff-a";
        crate::agent::save_bench_exchange(
            id,
            "/home/user",
            "ship the package",
            "the package is built",
        )
        .unwrap();
        let media = dir.join("sessions").join(id).join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("out.txt"), "built").unwrap();
        let attach = dir.join("sessions").join(id).join("attach");
        std::fs::create_dir_all(&attach).unwrap();
        std::fs::write(attach.join("notes.txt"), "notes").unwrap();
        let todos = dir.join("sessions").join(format!("{id}.todos.json"));
        std::fs::write(
            &todos,
            r#"[{"id":"1","content":"ship it","status":"completed"}]"#,
        )
        .unwrap();
        crate::held_followups::save(&dir, id, &["and tell me".into()]).unwrap();

        note_handoff(&dir, id, "  then deploy  ").unwrap();

        let raw =
            std::fs::read_to_string(dir.join("sessions").join(id).join("handoff.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(saved["id"], id);
        assert_eq!(saved["goal"], "ship the package");
        assert_eq!(saved["status"], "done");
        assert_eq!(saved["summary"], "the package is built");
        assert_eq!(saved["text"], "then deploy");
        let files = saved["files"].as_array().expect("files");
        let files: Vec<&str> = files.iter().filter_map(|v| v.as_str()).collect();
        assert!(files.contains(&"media/out.txt"), "{files:?}");
        assert!(files.contains(&"attach/notes.txt"), "{files:?}");
        let todos = saved["todos"].as_array().expect("todos");
        let todos: Vec<&str> = todos.iter().filter_map(|v| v.as_str()).collect();
        assert!(todos.iter().any(|row| row.contains("ship it")), "{todos:?}");

        // Reload: nothing kept in memory, only the files.
        let handoff = load_handoff(&dir, id).expect("handoff after reload");
        assert_eq!(handoff.id, id);
        assert_eq!(handoff.goal, "ship the package");
        assert_eq!(handoff.status, "done");
        assert_eq!(handoff.summary, "the package is built");
        assert_eq!(handoff.text, "then deploy");
        assert!(!handoff.used);
        assert_eq!(
            crate::held_followups::load(&dir, id),
            vec!["and tell me".to_string()]
        );

        let turn = with_context(&dir, id, "then deploy", "then deploy");
        assert!(turn.contains("the package is built"), "{turn}");
        assert!(turn.contains("ship the package"), "{turn}");
        assert!(turn.contains("then deploy"), "{turn}");
        assert!(turn.contains("media/out.txt"), "{turn}");
        assert!(turn.contains("ship it"), "{turn}");
        let again = with_context(&dir, id, "then deploy", "then deploy");
        assert_eq!(again, "then deploy");
        let other = with_context(&dir, id, "something else", "something else");
        assert_eq!(other, "something else");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_handoff_file_still_loads_and_does_not_change_the_next_line() {
        let dir = scratch();
        let id = "shell-handoff-old";
        let path = dir.join("sessions").join(id);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("handoff.json"),
            r#"{"text":"then deploy","at":9}"#,
        )
        .unwrap();
        let handoff = load_handoff(&dir, id).expect("old handoff");
        assert_eq!(handoff.text, "then deploy");
        assert_eq!(handoff.at, 9);
        assert_eq!(
            with_context(&dir, id, "then deploy", "then deploy"),
            "then deploy"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_different_line_does_not_take_the_handoff() {
        let dir = scratch();
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let id = "shell-handoff-b";
        crate::agent::save_bench_exchange(id, "/home/user", "first job", "first job done").unwrap();
        note_handoff(&dir, id, "then deploy").unwrap();
        assert_eq!(
            with_context(&dir, id, "wake the helper", "wake the helper"),
            "wake the helper"
        );
        let handoff = load_handoff(&dir, id).expect("still unused");
        assert!(!handoff.used);
        let turn = with_context(&dir, id, "then deploy", "then deploy");
        assert!(turn.contains("first job done"), "{turn}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reopened_queued_message_shows_only_what_was_typed() {
        let dir = scratch();
        let _config = nyx_agent::perm::ConfigGuard::set(&dir);
        let id = "shell-handoff-shown";
        crate::agent::save_bench_exchange(id, "/home/user", "ship the package", "built").unwrap();
        note_handoff(&dir, id, "then deploy").unwrap();
        let turn = with_context(&dir, id, "then deploy", "then deploy");
        assert!(turn.starts_with("Finished task\n"), "{turn}");
        crate::agent::save_bench_exchange(id, "/home/user", &turn, "deployed").unwrap();

        let shown = crate::history::load(&dir, id, 10).unwrap();
        assert_eq!(shown.lines[2].text, "then deploy");
        note_handoff(&dir, id, "tell the team").unwrap();
        assert_eq!(load_handoff(&dir, id).unwrap().goal, "then deploy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
