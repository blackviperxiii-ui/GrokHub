//! Updating Nyx Agent itself runs without a Plan card.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use super::TodoItem;
use crate::InputItem;

const UPDATE_STEPS: &[&str] = &[
    "installed version found",
    "official update applied",
    "new version running",
    "find how the app was installed (package manager, store, appimage, tarball or installer) and its version",
    "check the app's own update channel or official download page for the newest version",
    "use the app's own updater, or its package manager, or download the official build; never take the app apart to update it",
    "keep the old install and launcher flags, and swap in the new version",
    "restart the app on the new version and confirm its version number",
];

fn turns() -> &'static Mutex<HashMap<String, bool>> {
    static TURNS: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    TURNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn visible(text: &str) -> &str {
    let text = crate::prefix_cache::visible_user_text(text).trim();
    nyx_core::card_report::split_card_carry(text).map_or(text, |(_, user)| user.trim())
}

fn internal_note(text: &str) -> bool {
    text.starts_with("<cabin-note>")
}

/// Whether the person asked Nyx Agent to update itself.
pub(crate) fn is_self_update(text: &str) -> bool {
    let lower = visible(text).to_lowercase().replace('\u{2019}', "'");
    let plain: String = lower
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '\'' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let ws: Vec<&str> = plain.split_whitespace().collect();
    if ws.is_empty() {
        return false;
    }
    if matches!(ws[0], "how" | "why" | "what" | "when" | "where" | "who") {
        return false;
    }
    let negated = |i: usize| {
        ws[i.saturating_sub(3)..i]
            .iter()
            .any(|w| matches!(*w, "don't" | "dont" | "not" | "never" | "without" | "stop"))
    };

    for i in 0..ws.len() {
        if ws[i] == "self"
            && ws
                .get(i + 1)
                .is_some_and(|w| matches!(*w, "update" | "upgrade"))
        {
            let before_ok = i == 0
                || matches!(
                    ws[i - 1],
                    "please" | "do" | "a" | "run" | "start" | "perform" | "the" | "you"
                );
            if before_ok && !negated(i) {
                return true;
            }
        }
        if !matches!(
            ws[i],
            "update" | "upgrade" | "reinstall" | "install" | "updating" | "upgrading"
        ) || negated(i)
        {
            continue;
        }
        let mut j = i + 1;
        let mut own_app = false;
        while j < ws.len()
            && matches!(
                ws[j],
                "the"
                    | "my"
                    | "your"
                    | "own"
                    | "latest"
                    | "newest"
                    | "current"
                    | "installed"
                    | "version"
                    | "of"
                    | "release"
            )
        {
            // "update your app" and "update your own app" refer to this app.
            if ws[j] == "your" && matches!(ws.get(j + 1), Some(&"app") | Some(&"application")) {
                own_app = true;
                j += 1;
                break;
            }
            if ws[j] == "your"
                && ws.get(j + 1) == Some(&"own")
                && matches!(ws.get(j + 2), Some(&"app") | Some(&"application"))
            {
                own_app = true;
                j += 2;
                break;
            }
            j += 1;
        }
        let rest = &ws[j..];
        let consumed = match rest {
            ["app" | "application", ..] if own_app => 1,
            ["yourself", ..] => 1,
            ["nyx", "agent", ..] => 2,
            ["nyx", ..] => 1,
            ["nyx's", "app", ..] | ["nyx's", "application", ..] => 2,
            ["grokhub", ..] | ["nyx-agent", ..] => 1,
            ["this", "app" | "application", ..] => 2,
            _ => 0,
        };
        if consumed == 0 {
            continue;
        }
        let mut k = j + consumed;
        // Allow "Nyx Agent desktop app".
        if ws.get(k) == Some(&"desktop")
            && matches!(ws.get(k + 1), Some(&"app") | Some(&"application"))
        {
            k += 2;
        } else if matches!(ws.get(k), Some(&"app") | Some(&"application")) {
            k += 1;
        }
        match ws.get(k) {
            None => return true,
            Some(
                &"to" | &"now" | &"please" | &"for" | &"on" | &"and" | &"then" | &"from" | &"again"
                | &"if" | &"using" | &"with" | &"via" | &"first",
            ) => return true,
            Some(w) if w.starts_with(|c: char| c.is_ascii_digit()) => return true,
            Some(w)
                if w.strip_prefix('v')
                    .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit())) =>
            {
                return true
            }
            _ => {}
        }
    }
    false
}

/// Another app's update request, used to tell saved update checklists apart.
fn is_other_update(text: &str) -> bool {
    let lower = visible(text).to_lowercase();
    let ws: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    ws.iter().any(|w| {
        matches!(
            *w,
            "update" | "upgrade" | "install" | "reinstall" | "updating" | "upgrading"
        )
    })
}

fn follow_up(text: &str) -> bool {
    crate::brain::is_follow_up(text) || crate::brain::is_go_on(text)
}

/// Resolve a turn, carrying the earlier ask through "continue" and "yes".
pub(crate) fn turn_is_self_update(text: &str, history: &[InputItem]) -> bool {
    let text = visible(text);
    if is_self_update(text) {
        return true;
    }
    if !follow_up(text) {
        return false;
    }
    for item in history.iter().rev() {
        if let InputItem::Message { role, .. } = item {
            if role != "user" {
                continue;
            }
            let raw = crate::compact::message_text(item);
            let prior = visible(&raw);
            if prior.is_empty() || internal_note(prior) || follow_up(prior) {
                continue;
            }
            return is_self_update(prior);
        }
    }
    false
}

pub(crate) fn begin_turn(session: &str, text: &str, history: &[InputItem]) -> bool {
    let active = turn_is_self_update(text, history);
    if !session.is_empty() {
        let mut map = turns().lock().unwrap_or_else(|e| e.into_inner());
        if active {
            map.insert(session.to_string(), true);
        } else {
            map.remove(session);
        }
    }
    active
}

pub(crate) fn active(session: &str) -> bool {
    turns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .copied()
        .unwrap_or(false)
}

pub(crate) fn forget(session: &str) {
    turns()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session);
}

fn is_update_step(row: &TodoItem) -> bool {
    if row.worker.is_some() || row.order.is_some() {
        return false;
    }
    if row.source.as_deref() == Some("app-update") {
        return true;
    }
    let content = row.content.trim().trim_end_matches('.').to_lowercase();
    UPDATE_STEPS.contains(&content.as_str())
}

/// Whether saved rows are the checklist left by an earlier self-update.
pub(crate) fn saved_self_update(session: &str, rows: &[TodoItem]) -> bool {
    if rows.is_empty() || !rows.iter().all(is_update_step) {
        return false;
    }
    let Ok(info) = crate::session::load_session(session) else {
        return active(session);
    };
    history_is_self_update(&info.input())
}

pub(crate) const IGNORED_WRITE: &str =
    "Updating this app does not use a Plan. Continue the update and verify the new version without writing todos.";

fn history_is_self_update(history: &[InputItem]) -> bool {
    let mut latest: Option<bool> = None;
    let mut written: Option<bool> = None;
    let ignored: HashSet<&str> = history
        .iter()
        .filter_map(|item| match item {
            InputItem::FunctionCallOutput { call_id, output } if output.contains(IGNORED_WRITE) => {
                Some(call_id.as_str())
            }
            _ => None,
        })
        .collect();
    for item in history {
        match item {
            InputItem::Message { role, .. } if role == "user" => {
                let raw = crate::compact::message_text(item);
                let text = visible(&raw);
                if text.is_empty() || internal_note(text) {
                    continue;
                }
                if is_self_update(text) {
                    latest = Some(true);
                } else if is_other_update(text) {
                    latest = Some(false);
                }
            }
            InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } if name == "todo_write" && !ignored.contains(call_id.as_str()) => {
                let mut rows = Vec::new();
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(arguments) {
                    if super::apply_todos(&mut rows, &value).is_ok()
                        && !rows.is_empty()
                        && rows.iter().all(is_update_step)
                    {
                        written = latest;
                    }
                }
            }
            _ => {}
        }
    }
    // Classify the checklist by the request that wrote it.
    written.or(latest).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ContentPart;
    use serde_json::json;

    fn user(text: &str) -> InputItem {
        InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(
                crate::prefix_cache::user_message_text("context", text),
            )],
        }
    }

    fn update_args(status: &str) -> String {
        json!({"todos": [
            {"id": "1", "content": "installed version found", "status": status},
            {"id": "2", "content": "official update applied", "status": status},
            {"id": "3", "content": "new version running", "status": status}
        ]})
        .to_string()
    }

    struct Fixture {
        dir: std::path::PathBuf,
        session: String,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let session = format!("selfupdate{tag}{}", std::process::id());
            let dir = std::env::temp_dir().join(&session);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir, session }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            super::super::forget_session(&self.session);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn recognizes_requests_to_update_this_app() {
        for text in [
            "update Nyx Agent",
            "Please update the Nyx Agent app to the latest version",
            "Nyx, update yourself",
            "install the latest version of Nyx Agent",
            "upgrade this app",
            "self-update",
            "update your app",
            "update GrokHub now",
            "update Nyx to 3.17.0",
        ] {
            assert!(is_self_update(text), "{text}");
        }
        for text in [
            "update the Discord app",
            "Nyx, update Discord",
            "update Nyx settings",
            "update Nyx Agent's memory",
            "update your app settings",
            "update your own app settings",
            "don't update Nyx Agent",
            "how do I update Nyx Agent?",
            "fix the parser",
            "install Blender using Nyx",
        ] {
            assert!(!is_self_update(text), "{text}");
        }
        let history = vec![user("update Nyx Agent")];
        assert!(turn_is_self_update("continue", &history));
        assert!(!turn_is_self_update("update the Discord app", &history));
    }

    #[test]
    fn self_update_writes_no_plan_and_preserves_other_plans() {
        let f = Fixture::new("write");
        let _guard = crate::perm::ConfigGuard::set(&f.dir);
        let s = f.session.as_str();
        let mut events = Vec::new();

        assert!(begin_turn(s, "update Nyx Agent", &[]));
        let out = super::super::todo_write(s, &update_args("pending"), &mut |e| events.push(e));
        assert!(!out.failed);
        let custom = json!({"todos": [
            {"id": "a", "content": "Download and restart", "status": "in_progress"}
        ]})
        .to_string();
        super::super::todo_write(s, &custom, &mut |e| events.push(e));
        assert!(super::super::todos_for(s).is_empty());
        assert!(events.is_empty());
        assert_eq!(super::super::read_sidecar_todos(s), Some(Vec::new()));
        super::super::invalidate_todos(s);
        assert!(super::super::todos_for(s).is_empty());

        let real = json!({"todos": [
            {"id": "1", "content": "Fix the parser", "status": "in_progress"}
        ]})
        .to_string();
        assert!(!begin_turn(s, "fix the parser", &[]));
        super::super::todo_write(s, &real, &mut |_| {});
        assert!(begin_turn(s, "update yourself", &[]));
        super::super::todo_write(s, &update_args("pending"), &mut |_| {});
        let kept = super::super::todos_for(s);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].content, "Fix the parser");

        assert!(!begin_turn(s, "update the Discord app", &[]));
        super::super::todo_write(s, &update_args("pending"), &mut |_| {});
        let other: Vec<String> = super::super::todos_for(s)
            .into_iter()
            .map(|t| t.content)
            .collect();
        assert_eq!(
            other,
            [
                "installed version found",
                "official update applied",
                "new version running"
            ]
        );
    }

    #[test]
    fn launch_drops_saved_self_update_plans_and_keeps_other_updates() {
        for (tag, ask, expected) in [
            ("self", "update Nyx Agent", 0),
            ("other", "update the Discord app", 3),
        ] {
            for sidecar in [true, false] {
                let f = Fixture::new(&format!("{tag}{sidecar}"));
                let _guard = crate::perm::ConfigGuard::set(&f.dir);
                let s = f.session.as_str();
                let call = InputItem::FunctionCall {
                    call_id: "c1".into(),
                    name: "todo_write".into(),
                    arguments: update_args("completed"),
                };
                crate::session::append_turn_progress(
                    s,
                    "/tmp",
                    "grok-4.7",
                    &[user(ask), call, user("hello")],
                    &[],
                    false,
                )
                .unwrap();
                if sidecar {
                    let mut rows = Vec::new();
                    super::super::apply_todos(
                        &mut rows,
                        &serde_json::from_str(&update_args("completed")).unwrap(),
                    )
                    .unwrap();
                    let _ = super::super::store_todos(s, &rows);
                }
                super::super::invalidate_todos(s);
                assert_eq!(
                    super::super::todos_for(s).len(),
                    expected,
                    "{ask}, sidecar={sidecar}"
                );
                super::super::invalidate_todos(s);
                assert_eq!(super::super::todos_for(s).len(), expected);
            }
        }
    }

    #[test]
    fn self_update_keeps_another_apps_saved_plan_after_reload() {
        for ignored in [false, true] {
            let f = Fixture::new(&format!("preserve{ignored}"));
            let _guard = crate::perm::ConfigGuard::set(&f.dir);
            let s = f.session.as_str();
            let mut items = vec![
                user("update the Discord app"),
                InputItem::FunctionCall {
                    call_id: "c1".into(),
                    name: "todo_write".into(),
                    arguments: update_args("in_progress"),
                },
                user("update Nyx Agent"),
            ];
            if ignored {
                items.push(InputItem::FunctionCall {
                    call_id: "c2".into(),
                    name: "todo_write".into(),
                    arguments: update_args("pending"),
                });
                items.push(InputItem::FunctionCallOutput {
                    call_id: "c2".into(),
                    output: IGNORED_WRITE.into(),
                });
            }
            crate::session::append_turn_progress(s, "/tmp", "grok-4.7", &items, &[], false)
                .unwrap();
            let mut rows = Vec::new();
            super::super::apply_todos(
                &mut rows,
                &serde_json::from_str(&update_args("in_progress")).unwrap(),
            )
            .unwrap();
            let _ = super::super::store_todos(s, &rows);
            super::super::invalidate_todos(s);
            assert_eq!(super::super::todos_for(s), rows);

            assert!(begin_turn(s, "update Nyx Agent", &[]));
            super::super::note_tool_on_active_step(
                s,
                "run_terminal_command",
                r#"{"command":"echo updated"}"#,
                false,
                "updated",
            );
            assert_eq!(super::super::todos_for(s), rows);

            super::super::invalidate_todos(s);
            assert_eq!(super::super::todos_for(s), rows);
        }
    }
}
