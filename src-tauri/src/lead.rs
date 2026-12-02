//! A Code tab session's lead files, kept in the session's own folder
//! (`<config>/sessions/<id>/`, removed with the session): the mark of a
//! session the agent window started, and its plan as last shown.

use std::path::{Path, PathBuf};

use crate::agent::SessionMode;

const LEAD: &str = "lead";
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

fn write(config_dir: &Path, conversation_id: &str, name: &str, text: &str) -> std::io::Result<()> {
    let dir = folder(config_dir, conversation_id)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad session id"))?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(name), text)
}

fn has(config_dir: &Path, conversation_id: &str, name: &str) -> bool {
    folder(config_dir, conversation_id).is_some_and(|dir| dir.join(name).is_file())
}

/// True once the session has saved turns.
fn saved(config_dir: &Path, conversation_id: &str) -> bool {
    safe(conversation_id).is_some_and(|id| {
        config_dir
            .join("sessions")
            .join(format!("{id}.jsonl"))
            .is_file()
    })
}

/// Marks the session as one the agent window started.
pub fn mark_lead(config_dir: &Path, conversation_id: &str) -> std::io::Result<()> {
    write(config_dir, conversation_id, LEAD, "")
}

/// True for a session the agent window started. A saved chat that the agent
/// window only shows is not one.
pub fn is_lead(config_dir: &Path, conversation_id: &str) -> bool {
    has(config_dir, conversation_id, LEAD)
}

/// The agent window shows the session. One with no saved turns yet started
/// there, so it gets the mark; a saved chat keeps what it has.
pub fn shown(config_dir: &Path, conversation_id: &str) {
    if !saved(config_dir, conversation_id) {
        let _ = mark_lead(config_dir, conversation_id);
    }
}

/// The session was closed. One that never saved a turn leaves no folder.
pub fn closed(config_dir: &Path, conversation_id: &str) {
    if saved(config_dir, conversation_id) {
        return;
    }
    if let Some(dir) = folder(config_dir, conversation_id) {
        let _ = std::fs::remove_file(dir.join(LEAD));
        // Fails, as it should, while the folder holds anything else.
        let _ = std::fs::remove_dir(&dir);
    }
}

pub fn save_plan(config_dir: &Path, conversation_id: &str, text: &str) -> std::io::Result<()> {
    write(config_dir, conversation_id, PLAN, text)
}

/// The session's plan as last shown, or as the person edited it.
pub fn read_plan(config_dir: &Path, conversation_id: &str) -> Option<String> {
    std::fs::read_to_string(folder(config_dir, conversation_id)?.join(PLAN)).ok()
}

/// The mode of a session's message, first or later. A lead never plans on
/// its own: it runs what the page asked for, else Chat, and works its task
/// list at once. Any other session leaves the pick to the turn reader.
pub fn first_mode(asked: Option<SessionMode>, lead: bool) -> Option<SessionMode> {
    if lead {
        Some(asked.unwrap_or(SessionMode::Chat))
    } else {
        asked
    }
}

/// Which of a turn's plan events are the lead's own. A helper's plan reaches
/// the same stream, so the draft counts only while the session itself is in
/// plan mode, and the edited text only as the first event after its approval.
#[derive(Default)]
pub struct PlanWatch {
    drafted: bool,
}

impl PlanWatch {
    /// Reads one event of the turn: `plan` is its text when it is a plan
    /// event, and `planning` is whether the session is in plan mode now.
    /// Returns the text to save.
    pub fn keep<'a>(&mut self, plan: Option<&'a str>, planning: bool) -> Option<&'a str> {
        if planning {
            self.drafted |= plan.is_some();
            return plan;
        }
        // Plan mode just went off: the edited text, if any, comes first.
        let edited = plan.filter(|_| self.drafted);
        self.drafted = false;
        edited
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-lead-{name}-{}-{}",
            std::process::id(),
            grokhub_core::now_ms()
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
            assert!(mark_lead(&cfg, id).is_err(), "{id:?}");
            assert!(!is_lead(&cfg, id), "{id:?}");
        }
        assert_eq!(folder(&cfg, "s1"), Some(cfg.join("sessions").join("s1")));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_session_folder_keeps_no_approval_mark() {
        let cfg = temp_dir("approved");
        shown(&cfg, "s1");
        save_plan(&cfg, "s1", "1. Draft").expect("save");
        let mut names: Vec<String> = std::fs::read_dir(cfg.join("sessions").join("s1"))
            .expect("folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["lead", "plan.md"]);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn only_a_session_with_no_saved_turns_becomes_a_lead_when_shown() {
        let cfg = temp_dir("origin");
        std::fs::create_dir_all(cfg.join("sessions")).expect("sessions");
        std::fs::write(cfg.join("sessions").join("old-chat.jsonl"), "{}\n").expect("saved chat");
        shown(&cfg, "old-chat");
        assert!(!is_lead(&cfg, "old-chat"));
        assert!(!cfg.join("sessions").join("old-chat").exists());

        assert!(!is_lead(&cfg, "fresh"));
        shown(&cfg, "fresh");
        assert!(is_lead(&cfg, "fresh"));
        // Its turns are saved later; shown again, it is still a lead.
        std::fs::write(cfg.join("sessions").join("fresh.jsonl"), "{}\n").expect("saved turns");
        shown(&cfg, "fresh");
        assert!(is_lead(&cfg, "fresh"));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_closed_session_with_no_turns_leaves_no_folder() {
        let cfg = temp_dir("closed");
        shown(&cfg, "empty");
        assert!(cfg.join("sessions").join("empty").join("lead").is_file());
        closed(&cfg, "empty");
        assert!(!cfg.join("sessions").join("empty").exists());

        shown(&cfg, "used");
        std::fs::write(cfg.join("sessions").join("used.jsonl"), "{}\n").expect("saved turns");
        closed(&cfg, "used");
        assert!(is_lead(&cfg, "used"));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    /// AC-1: a Code tab (lead) session's first message runs as Chat, not
    /// read-only, and `cargo test` runs on it with the default settings.
    #[test]
    fn a_leads_first_message_runs_as_chat() {
        use SessionMode::{Btw, Chat, Plan};
        assert_eq!(first_mode(None, true), Some(Chat));
        assert_eq!(first_mode(Some(Chat), true), Some(Chat));
        assert_eq!(first_mode(Some(Btw), true), Some(Btw));
        assert_eq!(first_mode(Some(Plan), true), Some(Plan));
        assert_eq!(first_mode(Some(Chat), false), Some(Chat));
        assert_eq!(first_mode(None, false), None);

        // The gate it runs under: the agent crate's
        // `a_code_tab_first_turn_runs_cargo_test` runs `cargo test` on it.
        let settings = crate::settings::ShellSettings::default();
        let mode = first_mode(None, true).expect("a lead's mode");
        assert_eq!(
            crate::agent::shell_gate(settings.approvals.mode(), false, mode),
            grokhub_agent::Gate {
                mode: grokhub_agent::PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            }
        );
    }

    #[test]
    fn only_the_leads_own_plan_events_are_kept() {
        let mut watch = PlanWatch::default();
        // The draft, shown while the session plans.
        assert_eq!(watch.keep(None, true), None);
        assert_eq!(watch.keep(Some("1. Draft"), true), Some("1. Draft"));
        assert_eq!(watch.keep(None, true), None);
        // Approved with edits: the edited text is the next event.
        assert_eq!(watch.keep(Some("1. Edited"), false), Some("1. Edited"));
        // A helper's plan later in the turn is not the lead's.
        assert_eq!(watch.keep(Some("helper plan"), false), None);

        // Approved as shown: the next event is something else, and a
        // helper's plan after it is dropped.
        let mut watch = PlanWatch::default();
        assert_eq!(watch.keep(Some("1. Draft"), true), Some("1. Draft"));
        assert_eq!(watch.keep(None, false), None);
        assert_eq!(watch.keep(Some("helper plan"), false), None);

        // A turn that never planned keeps nothing.
        let mut watch = PlanWatch::default();
        assert_eq!(watch.keep(Some("helper plan"), false), None);
    }

    #[test]
    fn no_permission_card_or_plan_approval_is_left_in_the_app() {
        // The shell and its UI have no card that waits for a person's yes.
        let modes = include_str!("../../ui/src/Modes.tsx");
        let chat = include_str!("../../ui/src/Chat.tsx");
        let api = include_str!("../../ui/src/api.ts");
        let approvals = include_str!("../../ui/src/approvals.ts");
        let shell = include_str!("lib.rs");
        let remote = include_str!("remote.rs");
        for (file, text, gone) in [
            ("Modes.tsx", modes, "Approve plan"),
            ("Modes.tsx", modes, "Keep planning"),
            ("Chat.tsx", chat, "PermissionCard"),
            ("Chat.tsx", chat, "Stop asking me"),
            ("Chat.tsx", chat, "answerPermission"),
            ("api.ts", api, "answer_permission"),
            ("api.ts", api, r#"export type Approvals = "ask""#),
            ("approvals.ts", approvals, "Ask me first"),
            ("lib.rs", shell, "fn answer_permission"),
            ("remote.rs", remote, "\"answer_permission\""),
        ] {
            assert!(!text.contains(gone), "{file} still has {gone:?}");
        }
        assert!(api.contains(r#"export type Approvals = "auto" | "always";"#));
    }
}
