//! The decision inbox: every ask that waits on the person, in one list —
//! the shell's side of the cabin's Pactwatch inbox (Spike-1b). Permission
//! and elicit asks are noted as they cross the chat event path, helper asks
//! come from [`crate::helper_asks`], and held sends are read from disk when
//! the list is built. Answering goes through the same paths as answering
//! the card itself (see `answer_inbox` in the shell's commands): a
//! permission goes to the session and an elicit's Approve opens its chat
//! (its Deny cancels).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

use serde::Serialize;

use crate::agent::UiEvent;

/// One decision waiting, in the order the cabin's inbox lists them:
/// permission asks, then elicit asks, then held sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    /// The ask's id: a tool call id or an elicit id.
    pub id: String,
    /// "permission" or "elicit".
    pub kind: String,
    /// The chat the ask belongs to.
    pub chat_id: String,
    /// The decision in plain words, redacted and cut to one row.
    pub what: String,
    /// The full redacted request text, preserving line breaks.
    pub full_what: String,
    /// A hard stop. Hard rows never offer Always, and Enter never approves
    /// them: a pointer click on the row's own buttons only.
    pub hard: bool,
}

/// Row words are cut here, as the cabin cuts its inbox rows.
const WHAT_MAX: usize = 120;

fn clip(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= WHAT_MAX {
        return one;
    }
    let cut: String = one.chars().take(WHAT_MAX - 1).collect();
    format!("{}…", cut.trim_end())
}

fn redact_for_chat(chat_id: &str, text: &str) -> String {
    let redacted = nyx_core::redact_secrets(text);
    let held = nyx_agent::held_secrets(chat_id);
    if held.is_empty() {
        return redacted;
    }
    nyx_core::redact_held_secrets(&redacted, &held)
}

fn is_inbox_ask(ui: &UiEvent) -> bool {
    matches!(ui, UiEvent::Permission { .. } | UiEvent::Elicit { .. })
}

/// The redacted short and full plain-words text for one ask.
fn ask_texts(chat_id: &str, ui: &UiEvent) -> Option<(String, String, bool)> {
    match ui {
        UiEvent::Permission {
            title,
            action,
            hard,
            ..
        } => {
            let raw = if action.trim().is_empty() {
                title.clone()
            } else {
                format!("{title}: {action}")
            };
            let full_what = redact_for_chat(chat_id, &raw);
            let what = clip(&full_what);
            Some((what, full_what, *hard))
        }
        UiEvent::Elicit {
            server, message, ..
        } => {
            if server == "Question" {
                let full_what = redact_for_chat(chat_id, message);
                let short_line = full_what
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or(&full_what);
                let what = clip(short_line);
                Some((what, full_what, false))
            } else {
                let redacted_short = redact_for_chat(chat_id, &format!("{server} wants input"));
                let what = clip(&redacted_short);
                let full_what = if message.trim().is_empty() {
                    redacted_short
                } else {
                    redact_for_chat(chat_id, message)
                };
                Some((what, full_what, false))
            }
        }
        _ => None,
    }
}

/// Asks noted from the chat event path, by chat. An ask leaves when it is
/// answered (here, on its card, or on its notification) or its chat ends.
#[derive(Default)]
pub struct Noted {
    asks: Mutex<HashMap<String, Vec<UiEvent>>>,
}

impl Noted {
    /// Keeps a chat's permission and elicit asks; an `Answered` event (a
    /// notification answered the ask) retires it. Other events pass by.
    pub fn note(&self, chat: &str, event: &UiEvent) {
        if let UiEvent::Answered { id, .. } = event {
            self.answered(chat, id);
            return;
        }
        if !is_inbox_ask(event) {
            return;
        }
        let id = match event {
            UiEvent::Permission { id, .. } | UiEvent::Elicit { id, .. } => id.clone(),
            _ => return,
        };
        let mut asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        let list = asks.entry(chat.to_string()).or_default();
        match list.iter_mut().find(|ui| matches!(ui, UiEvent::Permission { id: seen, .. } | UiEvent::Elicit { id: seen, .. } if *seen == id)) {
            Some(kept) => *kept = event.clone(),
            None => list.push(event.clone()),
        }
    }

    /// The ask `id` in `chat` was answered, wherever the answer happened.
    pub fn answered(&self, chat: &str, id: &str) {
        let mut asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = asks.get_mut(chat) {
            list.retain(
                |ui| !matches!(ui, UiEvent::Permission { id: seen, .. } | UiEvent::Elicit { id: seen, .. } if seen == id),
            );
            if list.is_empty() {
                asks.remove(chat);
            }
        }
    }

    /// The chat ended; its asks end with it.
    pub fn chat_ended(&self, chat: &str) {
        self.asks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(chat);
    }

    /// Every noted ask, chats in id order so rows don't shuffle.
    pub fn all(&self) -> Vec<(String, UiEvent)> {
        let asks = self.asks.lock().unwrap_or_else(|e| e.into_inner());
        let mut chats: Vec<&String> = asks.keys().collect();
        chats.sort();
        chats
            .into_iter()
            .flat_map(|chat| asks[chat].iter().map(move |ui| (chat.clone(), ui.clone())))
            .collect()
    }
}

fn noted() -> &'static Noted {
    static NOTED: std::sync::OnceLock<Noted> = std::sync::OnceLock::new();
    NOTED.get_or_init(Noted::default)
}

/// Notes one event crossing a chat's event path (the shell's send route).
pub fn note(chat: &str, event: &UiEvent) {
    noted().note(chat, event);
}

/// The ask was answered: it leaves the inbox and the helper store alike.
pub fn answered(chat: &str, id: &str) {
    noted().answered(chat, id);
    crate::helper_asks::answered(chat, id);
}

/// The chat ended; its noted asks end with it.
pub fn chat_ended(chat: &str) {
    noted().chat_ended(chat);
}

/// Every decision waiting now, in the cabin inbox's order.
pub fn decisions(config_dir: &Path) -> Vec<Decision> {
    build(config_dir, noted().all(), crate::helper_asks::all_waiting())
}

fn build(
    _config_dir: &Path,
    live: Vec<(String, UiEvent)>,
    helper: Vec<(String, UiEvent)>,
) -> Vec<Decision> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut permissions: Vec<Decision> = Vec::new();
    let mut elicits: Vec<Decision> = Vec::new();
    for (chat, ui) in live.into_iter().chain(helper) {
        let (UiEvent::Permission { id, .. } | UiEvent::Elicit { id, .. }) = &ui else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some((what, full_what, hard)) = ask_texts(&chat, &ui) else {
            continue;
        };
        let row = Decision {
            id: id.clone(),
            kind: if matches!(ui, UiEvent::Permission { .. }) {
                "permission"
            } else {
                "elicit"
            }
            .to_string(),
            chat_id: chat,
            what,
            full_what,
            hard,
        };
        if row.kind == "permission" {
            permissions.push(row);
        } else {
            elicits.push(row);
        }
    }
    let mut rows = permissions;
    rows.extend(elicits);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-inbox-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn permission(id: &str) -> UiEvent {
        UiEvent::Permission {
            id: id.into(),
            title: "run_command".into(),
            action: "cargo test".into(),
            reason: "check the fix".into(),
            hard: false,
        }
    }

    #[test]
    fn a_fixture_decision_lists_and_answering_it_clears_it() {
        let config = temp_dir("fixture");
        let noted = Noted::default();
        noted.note("chat-1", &permission("c1"));
        noted.note("chat-1", &UiEvent::Text { text: "hi".into() });
        let rows = build(&config, noted.all(), Vec::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "permission");
        assert_eq!(rows[0].chat_id, "chat-1");
        assert_eq!(rows[0].what, "run_command: cargo test");
        assert!(!rows[0].hard);
        noted.answered("chat-1", "c1");
        assert!(build(&config, noted.all(), Vec::new()).is_empty());
    }

    #[test]
    fn a_hard_permission_is_a_hard_row_and_a_helpers_delete_is_too() {
        let config = temp_dir("hard-permission");
        let noted = Noted::default();
        noted.note(
            "chat-1",
            &UiEvent::Permission {
                id: "c1".into(),
                title: "run_terminal_command".into(),
                action: "rm -rf ~/old".into(),
                reason: String::new(),
                hard: true,
            },
        );
        let rows = build(&config, noted.all(), Vec::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "permission");
        assert!(rows[0].hard);
        // A helper agent's ask doesn't say: its command line is read instead.
        let helper = |action: &str| nyx_core::wire::PermissionAsk {
            rpc_id: serde_json::Value::Null,
            session_id: "s".into(),
            title: "run_command".into(),
            tool_call_id: "h1".into(),
            action: action.into(),
            reason: String::new(),
            reject_option: None,
            hard: false,
        };
        assert!(crate::agent::ask_is_hard(&helper("rm -rf ~/old")));
        assert!(!crate::agent::ask_is_hard(&helper("cargo test")));
        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn an_answered_event_retires_the_ask_and_renoting_replaces_it() {
        let noted = Noted::default();
        noted.note("chat-1", &permission("c1"));
        noted.note("chat-1", &permission("c1"));
        assert_eq!(noted.all().len(), 1);
        noted.note(
            "chat-1",
            &UiEvent::Answered {
                id: "c1".into(),
                answer: "deny".into(),
            },
        );
        assert!(noted.all().is_empty());
    }

    #[test]
    fn an_old_builds_park_file_makes_no_row() {
        let config = temp_dir("parks");
        let park = config.join("harness").join("park");
        std::fs::create_dir_all(&park).expect("park dir");
        std::fs::write(
            park.join("park-1.json"),
            r#"{"id":"park-1","path":"/tmp","tool":"computer","action":"Delete the file report.txt","class":"hard","ts_ms":1}"#,
        )
        .expect("park file");
        let noted = Noted::default();
        noted.note("chat-1", &permission("c1"));
        let rows = build(&config, noted.all(), Vec::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "permission");
        assert_eq!(rows[0].id, "c1");
    }

    #[test]
    fn long_permission_and_multiline_elicits_preserve_full_what_and_short_what() {
        let config = temp_dir("full-what");
        let noted = Noted::default();
        let long_action = "a".repeat(300);
        let expected_full = format!("run_command: {long_action}");
        noted.note(
            "chat-long",
            &UiEvent::Permission {
                id: "p-long".into(),
                title: "run_command".into(),
                action: long_action,
                reason: String::new(),
                hard: false,
            },
        );
        noted.note(
            "chat-long",
            &UiEvent::Elicit {
                id: "e-question".into(),
                server: "Question".into(),
                message: "\nFirst line of question\nSecond line with details\nThird line".into(),
                mode: "form".into(),
                url: String::new(),
                field_name: None,
                field_title: String::new(),
                secret: false,
                options: Vec::new(),
                chips: Vec::new(),
            },
        );
        noted.note(
            "chat-long",
            &UiEvent::Elicit {
                id: "e-server".into(),
                server: "github".into(),
                message: "Approve repo access\nfor branch beta".into(),
                mode: "form".into(),
                url: String::new(),
                field_name: None,
                field_title: String::new(),
                secret: false,
                options: Vec::new(),
                chips: Vec::new(),
            },
        );

        let rows = build(&config, noted.all(), Vec::new());
        assert_eq!(rows.len(), 3);

        let perm = rows.iter().find(|r| r.id == "p-long").expect("perm row");
        assert_eq!(perm.what.chars().count(), WHAT_MAX);
        assert!(perm.what.ends_with('…'));
        assert_eq!(perm.what, clip(&expected_full));
        assert_eq!(perm.full_what, expected_full);
        let json = serde_json::to_value(perm).expect("serialize decision");
        assert_eq!(json["fullWhat"], expected_full);
        assert_eq!(json["what"], perm.what);

        let question = rows
            .iter()
            .find(|r| r.id == "e-question")
            .expect("question row");
        assert_eq!(question.what, "First line of question");
        assert_eq!(
            question.full_what,
            "\nFirst line of question\nSecond line with details\nThird line"
        );

        let server = rows
            .iter()
            .find(|r| r.id == "e-server")
            .expect("server row");
        assert_eq!(server.what, "github wants input");
        assert_eq!(server.full_what, "Approve repo access\nfor branch beta");

        let _ = std::fs::remove_dir_all(&config);
    }

    #[test]
    fn secrets_and_held_values_are_redacted_before_clipping_in_what_and_full_what() {
        let config = temp_dir("redact");
        let chat = "inbox-redact-test-chat-unique";
        let pattern_secret = "sk-live1234567890abcdef";
        let held_secret = "held-token-987654";
        nyx_agent::hold_secret(chat, held_secret);

        let noted = Noted::default();
        noted.note(
            chat,
            &UiEvent::Permission {
                id: "p-secret".into(),
                title: "run_command".into(),
                action: format!("curl -H {pattern_secret} --token {held_secret}"),
                reason: String::new(),
                hard: false,
            },
        );
        // Secret straddling the 120-character clip boundary must be redacted before clipping.
        let prefix = "x".repeat(95);
        noted.note(
            chat,
            &UiEvent::Permission {
                id: "p-boundary".into(),
                title: "run_command".into(),
                action: format!("{prefix} {pattern_secret} {held_secret} tail"),
                reason: String::new(),
                hard: false,
            },
        );
        noted.note(
            chat,
            &UiEvent::Elicit {
                id: "e-secret".into(),
                server: "Question".into(),
                message: format!("Use key {pattern_secret}?\nFallback token: {held_secret}"),
                mode: "form".into(),
                url: String::new(),
                field_name: None,
                field_title: String::new(),
                secret: false,
                options: Vec::new(),
                chips: Vec::new(),
            },
        );

        let rows = build(&config, noted.all(), Vec::new());
        nyx_agent::forget_session(chat);

        let perm = rows.iter().find(|r| r.id == "p-secret").expect("perm");
        assert!(!perm.what.contains(pattern_secret));
        assert!(!perm.what.contains(held_secret));
        assert!(!perm.full_what.contains(pattern_secret));
        assert!(!perm.full_what.contains(held_secret));
        assert!(perm.what.contains("[redacted]"));
        assert!(perm.full_what.contains("[redacted]"));

        let boundary = rows
            .iter()
            .find(|r| r.id == "p-boundary")
            .expect("boundary perm");
        assert!(!boundary.what.contains("sk-live"));
        assert!(!boundary.full_what.contains(pattern_secret));
        assert!(!boundary.full_what.contains(held_secret));
        assert!(boundary.what.contains("[redacted]"));
        assert!(boundary.full_what.contains("[redacted]"));

        let elicit = rows.iter().find(|r| r.id == "e-secret").expect("elicit");
        assert!(!elicit.what.contains(pattern_secret));
        assert!(!elicit.full_what.contains(pattern_secret));
        assert!(!elicit.full_what.contains(held_secret));
        assert!(elicit.what.contains("[redacted]"));
        assert_eq!(elicit.full_what.matches("[redacted]").count(), 2);

        let _ = std::fs::remove_dir_all(&config);
    }
}
