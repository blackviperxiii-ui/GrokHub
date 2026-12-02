//! Round 3 item 37: the router holds gameplay advice back while a game whose
//! publisher bars live coaching is in a match
//! ([`grokhub_core::live_coaching`]). The ask is answered with one plain line
//! and never sent. Background calls (a judge, a summary, a compaction) are
//! not the user asking, so they pass.

use std::path::Path;

use grokhub_core::amr::{AmrStore, Node};
use grokhub_core::game_profile::{live_match_now, LiveMatch};

use crate::client::{ContentPart, InputItem, TurnOutput};

/// Maximum contextual coaching notes surfaced per turn.
pub const DEFAULT_COACHING_NOTES: usize = 4;

/// The one-line answer to a `class` call whose newest ask is gameplay advice
/// during a barred match, or `None` when the call may go.
pub fn held_reply(class: &str, input: &[InputItem]) -> Option<TurnOutput> {
    held_during(class, input, live_match_now)
}

fn held_during(
    class: &str,
    input: &[InputItem],
    live: impl FnOnce() -> Option<LiveMatch>,
) -> Option<TurnOutput> {
    if class.starts_with("background:") {
        return None;
    }
    let (text, _) = super::live::last_user_text(input);
    grokhub_core::live_coaching::hold_during(&text, live).map(|line| TurnOutput {
        text: line,
        ..TurnOutput::default()
    })
}

/// Build a contextual coaching brief (active `continue_learning` loops +
/// verified `learned` execution habits) from `nodes` for `class` and `input`.
/// Skips `background:*` calls and excludes all `is_raw_chat_noise_node` cards.
pub fn coaching_brief_from_nodes(
    class: &str,
    input: &[InputItem],
    nodes: &[Node],
    now_ms: u64,
) -> Option<String> {
    if class.starts_with("background:") {
        return None;
    }
    let (text, _) = super::live::last_user_text(input);
    let brief = grokhub_core::live_coaching::relevant_coaching_brief(
        nodes,
        &text,
        now_ms,
        DEFAULT_COACHING_NOTES,
    );
    (!brief.is_empty()).then(|| brief.render())
}

/// Load contextual cards from `{config_dir}/amr` and build the turn's coaching
/// brief, honoring any `Wrong` markings in `learn::hub` when started.
pub fn coaching_brief(
    config_dir: &Path,
    class: &str,
    input: &[InputItem],
    now_ms: u64,
) -> Option<String> {
    if class.starts_with("background:") {
        return None;
    }
    let store = AmrStore::at(config_dir.join("amr"));
    let (mut nodes, _) = store.recallable();
    if let Some(allowed) = grokhub_core::learn::hub::read(|e| {
        nodes
            .iter()
            .filter(|n| {
                let habits = grokhub_core::learn::habit::extract_context_habits(
                    std::slice::from_ref(n),
                    now_ms,
                );
                !habits.is_empty() && habits.iter().all(|h| e.beliefs().allows_context_habit(h))
            })
            .cloned()
            .collect::<Vec<_>>()
    }) {
        nodes = allowed;
    }
    coaching_brief_from_nodes(class, input, &nodes, now_ms)
}

/// Inject active contextual coaching guidance before the final user turn when
/// the call is not held by mid-match policy and non-empty coaching applies.
pub fn apply_coaching_context(
    config_dir: &Path,
    class: &str,
    input: &mut Vec<InputItem>,
    now_ms: u64,
) -> bool {
    if held_reply(class, input).is_some() {
        return false;
    }
    let Some(text) = coaching_brief(config_dir, class, input, now_ms) else {
        return false;
    };
    let item = InputItem::Message {
        role: "system".into(),
        content: vec![ContentPart::InputText(text)],
    };
    let pos = input
        .iter()
        .rposition(|m| matches!(m, InputItem::Message { role, .. } if role == "user"))
        .unwrap_or(input.len());
    input.insert(pos, item);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ContentPart;

    fn ask(text: &str) -> Vec<InputItem> {
        vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(text.into())],
        }]
    }

    fn league() -> Option<LiveMatch> {
        grokhub_core::game_profile::live_match(&["League of Legends.exe"])
    }

    #[test]
    fn advice_mid_match_gets_one_line_and_the_rest_goes_through() {
        let build = ask("what should I build on Jinx?");
        let held = held_during("chat:default", &build, league).unwrap();
        assert!(
            held.text.contains("League of Legends match"),
            "{}",
            held.text
        );
        assert!(held.calls.is_empty());
        let settings = ask("lower my graphics settings");
        assert!(held_during("chat:default", &settings, league).is_none());
        assert!(held_during("background:judge", &build, league).is_none());
        // Out of a match the same ask goes.
        assert!(held_during("chat:default", &build, || None).is_none());
    }

    #[test]
    fn route_coaching_injects_active_continue_learning_and_blocks_raw_chat_noise() {
        use grokhub_core::amr::{remember_context, AmrStore, ContextCard, NodeType};

        let now = 1_800_000_000_000u64;
        let dir = std::env::temp_dir().join(format!(
            "grokhub-route-coaching-{}-{}",
            std::process::id(),
            grokhub_core::new_token()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = AmrStore::at(dir.join("amr"));
        remember_context(
            &store,
            &ContextCard {
                summary: "Runs cargo clippy with -D warnings before PR handoff".into(),
                why_saved: "Avoids CI failures on Windows builds".into(),
                learned: "Always verify rustfmt and clippy -D warnings in isolated env".into(),
                continue_learning: "Check whether src-tauri sidecar staging ran before clippy"
                    .into(),
                category: "work".into(),
                source: "reflect:context".into(),
                confidence: 0.88,
                node_type: Some(NodeType::Routine),
                ..Default::default()
            },
            now,
        )
        .expect("remember context");

        // Noisy raw chat nodes in store (bypassing admission via raw node write/memory)
        let noisy = vec![
            Node {
                id: "raw-qa".into(),
                node_type: NodeType::Fact,
                source: "chat:qa#1".into(),
                confidence: 0.95,
                body: "QA check: reply with just the word ok.".into(),
                ..Default::default()
            },
            Node {
                id: "raw-lol".into(),
                node_type: NodeType::Preference,
                source: "chat:banter#2".into(),
                confidence: 0.95,
                body: "lol".into(),
                ..Default::default()
            },
        ];
        let mut combined = store.recallable().0;
        combined.extend(noisy);

        let mut msgs = ask("prepare the Rust PR checks");
        let rendered =
            coaching_brief_from_nodes("chat:default", &msgs, &combined, now).expect("coaching");
        assert!(rendered.contains("src-tauri sidecar staging"));
        assert!(rendered.contains("rustfmt and clippy"));
        assert!(!rendered.contains("QA check"));
        assert!(!rendered.contains("lol"));

        // Background calls never receive live coaching injection.
        assert!(coaching_brief(&dir, "background:judge", &msgs, now).is_none());

        // Interactive chat receives coaching injected before the final user turn.
        assert!(apply_coaching_context(&dir, "chat:default", &mut msgs, now));
        assert_eq!(msgs.len(), 2);
        assert!(matches!(
            &msgs[0],
            InputItem::Message { role, .. } if role == "system"
        ));
        assert!(matches!(
            &msgs[1],
            InputItem::Message { role, .. } if role == "user"
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
