//! 0.123: reactions nudge the router. Each message has one vote (its
//! strongest active reaction, or a quoted reply at half weight); the vote
//! moves its arm's score for its task type by [`ETA`] per rating point, and
//! scores fade by half every [`HALF_LIFE_MS`]. The learner adds the score to
//! the arm's posterior mean before it picks ([`super::bandit::choose_with`]),
//! so a reaction reorders only arms already within a few hundredths of each
//! other and never makes an unproven arm eligible.
//!
//! A chat's k-th signal within [`BURST_WINDOW_MS`] counts `1/k`, and taking a
//! reaction back subtracts exactly what it added, so a storm of angry
//! reactions or toggling can't swing routing. Everything stays in the chat's
//! session file and `models/route_bandit.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use grokhub_core::chat_meta::{ReactionEntry, ReactionRow};
use serde::{Deserialize, Serialize};

use crate::session::{append_reaction, load_session, reaction_rows, SessionInfo};

/// Score per rating point of one full-weight vote.
pub const ETA: f64 = 0.01;
/// A score halves every 30 days, like the learn engine's beliefs.
pub const HALF_LIFE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Signals in one chat this close together damp each other.
pub const BURST_WINDOW_MS: u64 = 10 * 60 * 1000;

/// One arm's score for one task type, as of `at_ms`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ReactScore {
    pub s: f64,
    pub at_ms: u64,
}

impl ReactScore {
    /// The score faded to `now_ms`.
    pub fn at(&self, now_ms: u64) -> f64 {
        fade(self.s, self.at_ms, now_ms)
    }

    fn add(&mut self, delta: f64, now_ms: u64) {
        self.s = self.at(now_ms) + delta;
        self.at_ms = self.at_ms.max(now_ms);
    }
}

/// `v` as it stands `to_ms` after `from_ms`.
pub fn fade(v: f64, from_ms: u64, to_ms: u64) -> f64 {
    v * 0.5f64.powf(to_ms.saturating_sub(from_ms) as f64 / HALF_LIFE_MS as f64)
}

/// The score key: task type and `model@effort` arm.
pub fn key(kind: &str, arm: &str) -> String {
    format!("{kind}|{arm}")
}

/// What `row` adds to its arm's score at `now_ms`; nothing for a signal the
/// router never counted.
pub fn counted(row: &ReactionRow, now_ms: u64) -> f64 {
    if row.burst.is_none() {
        return 0.0;
    }
    fade(ETA * row.weighted(), row.ts_ms, now_ms)
}

/// `message_id`'s vote: its strongest active signal, the newest on a tie.
pub fn vote<'a>(rows: &'a [ReactionRow], message_id: &str) -> Option<&'a ReactionRow> {
    let strength = |r: &ReactionRow| f64::from(r.rating.unsigned_abs()) * r.source.weight();
    rows.iter()
        .filter(|r| r.message_id == message_id)
        .max_by(|a, b| {
            strength(a)
                .total_cmp(&strength(b))
                .then(a.ts_ms.cmp(&b.ts_ms))
        })
}

/// A signal on `message_id` at `at_ms` is its chat's k-th: one more than the
/// other messages with a signal in the [`BURST_WINDOW_MS`] before it.
pub fn burst_rank(rows: &[ReactionRow], message_id: &str, at_ms: u64) -> u32 {
    let others: BTreeSet<&str> = rows
        .iter()
        .filter(|r| {
            r.message_id != message_id && r.ts_ms <= at_ms && r.ts_ms + BURST_WINDOW_MS >= at_ms
        })
        .map(|r| r.message_id.as_str())
        .collect();
    u32::try_from(others.len()).unwrap_or(u32::MAX - 1) + 1
}

/// Take `old`'s vote out of `scores` and put `new`'s in. Whether a score
/// changed.
pub fn apply(
    scores: &mut BTreeMap<String, ReactScore>,
    old: Option<&ReactionRow>,
    new: Option<&ReactionRow>,
    now_ms: u64,
) -> bool {
    let mut changed = false;
    for (row, sign) in [(old, -1.0), (new, 1.0)] {
        let Some(row) = row else { continue };
        let (Some(kind), Some(arm)) = (&row.kind, &row.arm) else {
            continue;
        };
        let v = counted(row, now_ms);
        if v != 0.0 {
            scores
                .entry(key(kind, arm))
                .or_default()
                .add(sign * v, now_ms);
            changed = true;
        }
    }
    changed
}

/// Arm id → score for the task type of the learner's context `ctx`
/// (`lane|kind|band`).
pub fn bias(
    scores: &BTreeMap<String, ReactScore>,
    ctx: &str,
    now_ms: u64,
) -> BTreeMap<String, f64> {
    let Some(kind) = ctx.split('|').nth(1).filter(|k| !k.is_empty()) else {
        return BTreeMap::new();
    };
    scores
        .iter()
        .filter_map(|(k, score)| {
            let (k_kind, arm) = k.split_once('|')?;
            (k_kind == kind).then(|| (arm.to_string(), score.at(now_ms)))
        })
        .collect()
}

/// Save `entry` in chat `info` (`removed`: take that signal back), then move
/// the router's score by the change in the message's vote. While learning is
/// paused the signal is saved uncounted and the router is left alone.
pub fn record(
    config_dir: &Path,
    info: &SessionInfo,
    entry: ReactionEntry,
    removed: bool,
) -> Result<SessionInfo, String> {
    record_as(
        config_dir,
        info,
        entry,
        removed,
        grokhub_core::learn::hub::paused(),
    )
}

fn record_as(
    config_dir: &Path,
    info: &SessionInfo,
    mut entry: ReactionEntry,
    removed: bool,
    paused: bool,
) -> Result<SessionInfo, String> {
    let before = reaction_rows(info);
    entry.burst =
        (!removed && !paused).then(|| burst_rank(&before, &entry.message_id, entry.ts_ms));
    append_reaction(&info.id, &entry, removed)?;
    let after = load_session(&info.id)?;
    if !paused {
        let rows = reaction_rows(&after);
        super::bandit::note_reaction(
            config_dir,
            vote(&before, &entry.message_id),
            vote(&rows, &entry.message_id),
            entry.ts_ms,
        );
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use grokhub_core::chat_meta::{sentiment_of, REPLY_SIGNAL};

    use super::*;
    use crate::route::bandit::{load_state, State};
    use crate::session::append_turn_route;

    const ARM: &str = "grok-code-fast@medium";
    const T0: u64 = 1_700_000_000_000;
    const DAY: u64 = 24 * 60 * 60 * 1000;

    /// A scratch config with chats whose messages the learner served on
    /// [`ARM`] for `code_small`.
    fn setup(label: &str) -> (std::path::PathBuf, crate::perm::ConfigGuard) {
        let dir = crate::harness::test_dir(label);
        let guard = crate::perm::ConfigGuard::set(&dir);
        (dir, guard)
    }

    fn served(chat: &str, messages: &[&str]) {
        for m in messages {
            let route = "xai/chat:default";
            append_turn_route(
                chat,
                m,
                "grok-code-fast",
                route,
                Some("code_small"),
                Some(ARM),
            )
            .unwrap();
        }
    }

    /// Add (or with `removed`, take back) `emoji` on `message` the way the
    /// toggle saves it.
    fn react(dir: &Path, chat: &str, message: &str, emoji: &str, at: u64, removed: bool) {
        let entry = ReactionEntry {
            message_id: message.into(),
            emoji: emoji.into(),
            ts_ms: at,
            model: None,
            route: None,
            rating: Some(sentiment_of(emoji).1),
            kind: None,
            arm: None,
            burst: None,
        };
        record(dir, &load_session(chat).unwrap(), entry, removed).unwrap();
    }

    fn score(dir: &Path, at: u64) -> f64 {
        load_state(dir)
            .reactions
            .get(&key("code_small", ARM))
            .map_or(0.0, |s| s.at(at))
    }

    fn close(got: f64, want: f64, tol: f64) {
        assert!((got - want).abs() <= tol, "got {got}, want {want}");
    }

    #[test]
    fn three_thumbs_down_on_code_small_lower_score_by_0_06() {
        let (dir, _cfg) = setup("react-e1");
        for chat in ["shell-e1-a", "shell-e1-b", "shell-e1-c"] {
            served(chat, &["m-1"]);
            react(&dir, chat, "m-1", "👎", T0, false);
        }
        close(score(&dir, T0), -0.06, 1e-9);
        // Another task type's or arm's score is untouched.
        let b = bias(&load_state(&dir).reactions, "chat|code_small|d0", T0);
        assert_eq!(b.keys().collect::<Vec<_>>(), [ARM]);
        assert!(bias(&load_state(&dir).reactions, "chat|debug|d0", T0).is_empty());
        // One 😡 moves a fresh arm by at most 0.03.
        served("shell-e1-d", &["m-1"]);
        react(&dir, "shell-e1-d", "m-1", "😡", T0, false);
        close(score(&dir, T0), -0.09, 1e-9);
    }

    #[test]
    fn score_halves_every_30_days() {
        let mut scores = BTreeMap::new();
        scores.insert(
            key("code_small", ARM),
            ReactScore {
                s: -0.06,
                at_ms: T0,
            },
        );
        let b = |at| bias(&scores, "chat|code_small|d1", at)[ARM];
        close(b(T0 + 30 * DAY), -0.03, 1e-12);
        close(b(T0 + 60 * DAY), -0.015, 1e-12);
        close(b(T0 + 90 * DAY), -0.0075, 1e-12);
    }

    #[test]
    fn burst_in_one_session_is_damped() {
        let (dir, _cfg) = setup("react-e3");
        served("shell-e3", &["m-1", "m-2", "m-3", "m-4"]);
        for m in ["m-1", "m-2", "m-3"] {
            react(&dir, "shell-e3", m, "👎", T0, false);
        }
        close(score(&dir, T0), -0.036667, 1e-6);
        // Eleven minutes on, the window has passed: full weight again.
        let later = T0 + 11 * 60 * 1000;
        let before = score(&dir, later);
        react(&dir, "shell-e3", "m-4", "👎", later, false);
        close(score(&dir, later) - before, -0.02, 1e-12);

        let (dir, _cfg) = setup("react-e4");
        let msgs: Vec<String> = (1..=10).map(|i| format!("m-{i}")).collect();
        let msgs: Vec<&str> = msgs.iter().map(String::as_str).collect();
        served("shell-e4", &msgs);
        for m in &msgs {
            react(&dir, "shell-e4", m, "😡", T0, false);
        }
        close(score(&dir, T0), -0.087869, 1e-6);
    }

    #[test]
    fn one_message_one_vote() {
        let (dir, _cfg) = setup("react-e5");
        served("shell-e5", &["m-1"]);
        react(&dir, "shell-e5", "m-1", "👍", T0, false);
        close(score(&dir, T0), 0.01, 1e-12);
        react(&dir, "shell-e5", "m-1", "🔥", T0 + 1, false);
        close(score(&dir, T0 + 1), 0.03, 1e-9);
        // A weaker second reaction doesn't change the vote.
        react(&dir, "shell-e5", "m-1", "😂", T0 + 2, false);
        close(score(&dir, T0 + 2), 0.03, 1e-9);
        react(&dir, "shell-e5", "m-1", "🔥", T0 + 3, true);
        close(score(&dir, T0 + 3), 0.01, 1e-9);
    }

    #[test]
    fn add_then_remove_nets_zero_even_after_fade() {
        let (dir, _cfg) = setup("react-e6");
        served("shell-e6", &["m-1"]);
        react(&dir, "shell-e6", "m-1", "👎", T0, false);
        close(score(&dir, T0), -0.02, 1e-12);
        react(&dir, "shell-e6", "m-1", "👎", T0 + 30 * DAY, true);
        assert_eq!(score(&dir, T0 + 30 * DAY), 0.0);
    }

    #[test]
    fn quoted_reply_counts_half_and_unknown_emoji_moves_nothing() {
        let (dir, _cfg) = setup("react-e7");
        served("shell-e7-a", &["m-1"]);
        // A quoted "perfect" (+1) and "no, that's wrong" (-2), as send_chat saves them.
        let praise = ReactionEntry {
            message_id: "m-1".into(),
            emoji: REPLY_SIGNAL.into(),
            ts_ms: T0,
            model: None,
            route: None,
            rating: Some(1),
            kind: None,
            arm: None,
            burst: None,
        };
        record(
            &dir,
            &load_session("shell-e7-a").unwrap(),
            praise.clone(),
            false,
        )
        .unwrap();
        close(score(&dir, T0), 0.005, 1e-12);
        served("shell-e7-b", &["m-1"]);
        let wrong = ReactionEntry {
            rating: Some(-2),
            ..praise
        };
        record(&dir, &load_session("shell-e7-b").unwrap(), wrong, false).unwrap();
        close(score(&dir, T0), -0.005, 1e-12);
        react(&dir, "shell-e7-b", "m-1", "🦄", T0, false);
        close(score(&dir, T0), -0.005, 1e-12);
    }

    #[test]
    fn paused_learning_saves_the_reaction_but_never_moves_the_router() {
        let (dir, _cfg) = setup("react-paused");
        served("shell-paused", &["m-1"]);
        let entry = ReactionEntry {
            message_id: "m-1".into(),
            emoji: "😡".into(),
            ts_ms: T0,
            model: None,
            route: None,
            rating: Some(-3),
            kind: None,
            arm: None,
            burst: None,
        };
        let info = load_session("shell-paused").unwrap();
        let saved = record_as(&dir, &info, entry, false, true).unwrap();
        assert_eq!(reaction_rows(&saved)[0].burst, None);
        assert_eq!(score(&dir, T0), 0.0);
        // Taken back after the pause: it never counted, so nothing comes off.
        react(&dir, "shell-paused", "m-1", "😡", T0 + 1, true);
        assert_eq!(score(&dir, T0 + 1), 0.0);
    }

    #[test]
    fn route_bandit_json_from_before_reactions_still_loads() {
        let old: State =
            serde_json::from_str(r#"{"schema":1,"contexts":{"chat|chat|d0":{"settled":3}}}"#)
                .unwrap();
        assert!(old.reactions.is_empty());
        assert_eq!(old.contexts["chat|chat|d0"].settled, 3);
        // An empty score map isn't written, so the file reads as before.
        assert!(!serde_json::to_string(&old).unwrap().contains("reactions"));
    }

    /// The part of `src` before its tests.
    fn production(src: &str) -> &str {
        src.split("#[cfg(test)]").next().unwrap_or(src)
    }

    /// `name`'s body in `src`: from its signature to the next closing brace
    /// at the start of a line.
    fn body<'a>(src: &'a str, name: &str) -> &'a str {
        let start = src.find(name).unwrap_or_else(|| panic!("{name} not found"));
        let rest = &src[start..];
        &rest[..rest.find("\n}\n").map_or(rest.len(), |e| e + 3)]
    }

    #[test]
    fn reactions_make_no_network_call() {
        const NET: &[&str] = &[
            "reqwest",
            "ureq",
            "std::net",
            "tokio::net",
            "grok_chat",
            "Command::new",
            "https://",
        ];
        let bandit = include_str!("bandit.rs");
        let history = include_str!("../../../../src-tauri/src/history.rs");
        let paths = [
            (
                "route/reactions.rs",
                production(include_str!("reactions.rs")),
            ),
            (
                "chat_meta.rs",
                production(include_str!("../../../grokhub-core/src/chat_meta.rs")),
            ),
            (
                "bandit::note_reaction",
                body(bandit, "pub fn note_reaction("),
            ),
            (
                "history::toggle_reaction",
                body(history, "pub fn toggle_reaction("),
            ),
            (
                "history::note_quoted_reply",
                body(history, "pub fn note_quoted_reply("),
            ),
            ("history::signal_entry", body(history, "fn signal_entry(")),
        ];
        for (path, src) in paths {
            for net in NET {
                assert!(!src.contains(net), "{path} names {net}");
            }
        }
        // The toggle saves through the local recorder and nothing else writes.
        let toggle = body(history, "pub fn toggle_reaction(");
        assert!(toggle.contains("grokhub_agent::route::reactions::record("));
        assert!(!toggle.contains("append_reaction("));
    }
}
