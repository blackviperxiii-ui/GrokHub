//! Deterministic read of whether a user message asks for tool-backed work, and
//! whether an assistant reply is a zero-tool promise. No model, disk, or network.

use super::ask;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    /// Board/card/issue/tool workflow (agentic orchestration).
    Agentic,
    /// Repo/code/files implementation work.
    Coding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionIntent {
    pub kind: ActionKind,
    /// The latest message was a go-ahead that continues an earlier action ask.
    pub inherits_prior: bool,
}

/// Classify the latest user message. `prior_user_texts` is chronological, oldest
/// first (newest entry is the message before `user_text`).
pub fn classify(user_text: &str, prior_user_texts: &[&str]) -> Option<ActionIntent> {
    let own = normalize(ask::own_words(user_text));
    if own.is_empty() || is_internal_user_note(user_text) {
        return None;
    }
    if clears_pending_action(&own) {
        return None;
    }
    if let Some(kind) = classify_direct_action(&own) {
        if plan_only_no_execution(&own) {
            return None;
        }
        if is_quoted_instruction_only(user_text) {
            return None;
        }
        return Some(ActionIntent {
            kind,
            inherits_prior: false,
        });
    }
    if is_go_ahead(&own) {
        return recover_pending_action(prior_user_texts).map(|kind| ActionIntent {
            kind,
            inherits_prior: true,
        });
    }
    if is_bare_casual_ack(&own) {
        return None;
    }
    if is_greeting_only(&own) || is_how_to_question(&own) {
        return None;
    }
    None
}

/// True when the reply promises work without evidence of progress (finalize guard).
pub fn is_zero_tool_promise(reply: &str) -> bool {
    let stripped = strip_code_and_quotes(reply);
    if stripped.trim().is_empty() {
        return false;
    }
    if crate::drive::announced_not_done(&stripped, false).is_some() {
        return true;
    }
    let lower = normalize(&stripped);
    if short_promise_ack(&lower) {
        return true;
    }
    promise_future_tense(&lower)
}

/// True for one clarifying question or a plain missing-info line (valid zero-tool end).
/// Cabin note injected on the first zero-tool action miss (finalize guard).
pub const ZERO_TOOL_ACTION_NOTE: &str = "The user asked you to do this now. Nothing has run. Call the appropriate tool now as your next step. If the task is a Notion card, look up that card first. If no project folder is attached, check existing projects and use the project-folder tool. If you truly cannot proceed, ask one specific question or state exactly what is missing. Do not reply with another promise.";

/// User-visible strings from history before index `before`, oldest first.
pub fn prior_user_texts(history: &[crate::InputItem], before: usize) -> Vec<String> {
    use crate::{ContentPart, InputItem};
    history
        .iter()
        .take(before)
        .filter_map(|item| {
            let InputItem::Message { role, content } = item else {
                return None;
            };
            if role != "user" {
                return None;
            }
            let ContentPart::InputText(t) = content.first()? else {
                return None;
            };
            let text = crate::prefix_cache::visible_user_text(t);
            if is_internal_user_note(text) {
                return None;
            }
            Some(text.to_string())
        })
        .collect()
}

/// Borrowing view of `prior_user_texts` for [`classify`].
pub fn prior_refs(texts: &[String]) -> Vec<&str> {
    texts.iter().map(String::as_str).collect()
}

/// Prior user texts from a request, excluding the newest user message.
pub fn prior_user_from_input(input: &[crate::InputItem]) -> Vec<String> {
    let last = input
        .iter()
        .rposition(|item| {
            matches!(
                item,
                crate::InputItem::Message { role, .. } if role == "user"
            )
        })
        .unwrap_or(0);
    prior_user_texts(input, last)
}

/// Classify the latest ask using prior user messages in `history`.
pub fn action_for_turn(
    user_text: &str,
    history: &[crate::InputItem],
    ask_at: usize,
) -> Option<ActionIntent> {
    let priors = prior_user_texts(history, ask_at);
    let refs = prior_refs(&priors);
    classify(user_text, &refs)
}

pub fn is_valid_zero_tool_ending(reply: &str) -> bool {
    if is_zero_tool_promise(reply) {
        return false;
    }
    let stripped = strip_code_and_quotes(reply);
    let text = stripped.trim();
    if text.is_empty() {
        return false;
    }
    if text.contains('?') {
        let lower = normalize(text);
        return text.chars().filter(|c| *c == '?').count() <= 2
            && !promise_future_tense(&lower)
            && (asks_clarifying(&lower) || lower.ends_with('?'));
    }
    let lower = normalize(text);
    missing_info_statement(&lower)
}

fn normalize(text: &str) -> String {
    text.to_lowercase()
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace(" - ", " — ")
}

pub(super) fn is_internal_user_note(text: &str) -> bool {
    const TAGS: [&str; 6] = [
        "<cabin-note>",
        "<background-notice>",
        "<harness_ledger>",
        "<standing_rules>",
        "<conversation_summary>",
        "This session is being continued",
    ];
    let t = text.trim_start();
    TAGS.iter().any(|tag| t.starts_with(tag))
}

fn clears_pending_action(lower: &str) -> bool {
    const STOP: &[&str] = &[
        "stop",
        "stop it",
        "cancel",
        "cancel that",
        "never mind",
        "nevermind",
        "forget it",
        "leave it",
        "don't bother",
        "dont bother",
        "that's enough",
        "thats enough",
        "we're done",
        "were done",
        "all done",
        "that's all",
        "thats all",
        "no thanks",
        "nah skip",
    ];
    let bare = bare_phrase(lower);
    STOP.iter().any(|s| bare == *s || lower.starts_with(&format!("{s},")))
}

fn is_go_ahead(lower: &str) -> bool {
    const PHRASES: &[&str] = &[
        "ok get it done",
        "okay get it done",
        "get it done",
        "go ahead",
        "go on",
        "do it",
        "proceed",
        "please proceed",
        "start",
        "start now",
        "continue",
        "keep going",
        "yes do it",
        "yes, do it",
        "yep do it",
        "try again",
        "have at it",
        "sounds good go",
        "lgtm",
        "ship it",
    ];
    let bare = bare_phrase(lower);
    PHRASES.iter().any(|p| bare == *p || bare.starts_with(&format!("{p},")))
        || (bare.starts_with("ok ") && bare.contains("get it done"))
        || bare == "yes go"
        || bare.starts_with("go ahead")
}

fn is_bare_casual_ack(lower: &str) -> bool {
    const ACKS: &[&str] = &[
        "ok", "okay", "k", "thanks", "thank you", "thx", "cool", "nice", "great", "awesome",
        "perfect", "got it", "understood", "yep", "yeah", "sure", "fine", "alright", "roger",
    ];
    let bare = bare_phrase(lower);
    ACKS.contains(&bare.as_str())
}

fn is_greeting_only(lower: &str) -> bool {
    const HI: &[&str] = &[
        "hi", "hello", "hey", "good morning", "good afternoon", "good evening", "yo", "sup",
        "howdy",
    ];
    let bare = bare_phrase(lower);
    HI.contains(&bare.as_str())
        || bare.starts_with("hey ")
            && bare.split_whitespace().count() <= 4
            && !contains_action_verb(lower)
}

fn is_how_to_question(lower: &str) -> bool {
    lower.contains('?')
        && (lower.starts_with("how do i ")
            || lower.starts_with("how can i ")
            || lower.starts_with("how would i ")
            || lower.starts_with("what is the way to ")
            || lower.starts_with("teach me how "))
}

fn plan_only_no_execution(lower: &str) -> bool {
    (lower.contains("just plan")
        || lower.contains("only plan")
        || lower.contains("plan only")
        || lower.contains("don't change anything")
        || lower.contains("dont change anything")
        || lower.contains("do not change anything")
        || lower.contains("without changing")
        || lower.contains("no code changes"))
        && !lower.contains("then implement")
        && !lower.contains("then build")
}

fn is_quoted_instruction_only(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with('>') && !t.contains('\n'))
        || (t.starts_with('"') && t.ends_with('"') && t.matches('"').count() == 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.matches('\'').count() == 2)
}

fn recover_pending_action(prior_user_texts: &[&str]) -> Option<ActionKind> {
    for raw in prior_user_texts.iter().rev() {
        if is_internal_user_note(raw) {
            continue;
        }
        let lower = normalize(ask::own_words(raw));
        if lower.is_empty() {
            continue;
        }
        if clears_pending_action(&lower) {
            return None;
        }
        if is_bare_casual_ack(&lower) || is_go_ahead(&lower) {
            continue;
        }
        if plan_only_no_execution(&lower) || is_how_to_question(&lower) || is_greeting_only(&lower) {
            continue;
        }
        return classify_direct_action(&lower);
    }
    None
}

fn classify_direct_action(lower: &str) -> Option<ActionKind> {
    if !looks_like_action_ask(lower) {
        return None;
    }
    if agentic_markers(lower) {
        return Some(ActionKind::Agentic);
    }
    if coding_markers(lower) || contains_action_verb(lower) {
        return Some(ActionKind::Coding);
    }
    None
}

fn looks_like_action_ask(lower: &str) -> bool {
    const REQUEST: &[&str] = &[
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "i need you to ",
        "i want you to ",
        "i'd like you to ",
        "id like you to ",
        "help me ",
        "pick up ",
        "take the ",
        "work on ",
        "handle ",
        "finish ",
        "complete ",
    ];
    REQUEST.iter().any(|p| lower.contains(p))
        || is_imperative_action(lower)
        || is_go_ahead(lower)
        || (lower.starts_with("fix ") || lower.starts_with("build ") || lower.starts_with("run "))
}

fn is_imperative_action(lower: &str) -> bool {
    let words: Vec<&str> = words(lower);
    let Some(first) = words.first() else {
        return false;
    };
    matches!(
        *first,
        "fix" | "build" | "create" | "implement" | "run" | "check" | "find" | "install" | "edit"
            | "investigate" | "add" | "remove" | "delete" | "update" | "refactor" | "test" | "ship"
    )
}

fn agentic_markers(lower: &str) -> bool {
    const MARKERS: &[&str] = &[
        "card",
        "board",
        "issue",
        "ticket",
        "task",
        "notion",
        "github",
        "clickup",
        "linear",
        "ready card",
        "command centre",
        "command center",
        "agent mail",
        "mcp tool",
        "connector",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

fn coding_markers(lower: &str) -> bool {
    const MARKERS: &[&str] = &[
        "code",
        "rust",
        "cargo",
        "repo",
        "repository",
        "file",
        "function",
        "module",
        "crate",
        "typescript",
        "compile",
        "clippy",
        "refactor",
        ".rs",
        ".ts",
        ".tsx",
        "src/",
        "pull request",
        "unit test",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

fn contains_action_verb(lower: &str) -> bool {
    const VERBS: &[&str] = &[
        "build", "create", "fix", "implement", "run", "check", "find", "install", "edit",
        "investigate", "complete", "finish", "handle", "work",
    ];
    let w = words(lower);
    VERBS.iter().any(|v| w.contains(v))
}

fn bare_phrase(lower: &str) -> String {
    lower
        .trim()
        .trim_end_matches(|c: char| c == '!' || c == '.' || c == '?' || c.is_whitespace())
        .replace(',', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn words(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .collect()
}

fn strip_code_and_quotes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(idx) = rest.find("```") {
            out.push_str(&rest[..idx]);
            rest = &rest[idx + 3..];
            if let Some(end) = rest.find("```") {
                rest = &rest[end + 3..];
            } else {
                rest = "";
            }
            continue;
        }
        if let Some(idx) = rest.find('`') {
            out.push_str(&rest[..idx]);
            rest = &rest[idx + 1..];
            if let Some(end) = rest.find('`') {
                rest = &rest[end + 1..];
            } else {
                break;
            }
            continue;
        }
        out.push_str(rest);
        break;
    }
    out.lines()
        .map(|line| {
            let t = line.trim();
            if (t.starts_with('>') || t.starts_with('\u{201c}') || t.starts_with('"'))
                && t.len() > 2
            {
                ""
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn short_promise_ack(lower: &str) -> bool {
    let bare = bare_phrase(lower);
    matches!(
        bare.as_str(),
        "got it" | "on it" | "sure thing" | "sure" | "absolutely" | "will do" | "right away"
    ) || bare == "got it!"
        || bare.starts_with("sure thing")
        || bare.starts_with("on it")
}

fn promise_future_tense(lower: &str) -> bool {
    // Progressive "I'm working on…" is a promise by itself (no extra verb).
    const WORKING: &[&str] = &[
        "i'm working on ",
        "im working on ",
        "i am working on ",
        "we're working on ",
        "were working on ",
    ];
    if WORKING.iter().any(|l| lower.contains(l)) {
        return true;
    }
    // Bare progressive openings with timing ("Starting the lookup now.") —
    // kept out of drive::announced PRESENT verbs so "Working on the tests."
    // after a close-check does not spuriously climb.
    const PROGRESSIVE: &[&str] = &[
        "starting ",
        "finishing ",
        "building ",
        "creating ",
        "implementing ",
        "completing ",
        "handling ",
        "checking ",
        "running ",
        "looking ",
    ];
    let timed = lower.contains(" now") || lower.contains(" again");
    if timed && PROGRESSIVE.iter().any(|p| lower.starts_with(p) || lower.contains(&format!(". {p}")))
    {
        return true;
    }
    const LEADS: &[&str] = &[
        "i'll ",
        "i will ",
        "i'm going to ",
        "im going to ",
        "i am going to ",
        "let me ",
        "give me a moment",
        "one moment",
        "starting now",
    ];
    LEADS.iter().any(|l| lower.contains(l)) && contains_action_verb(lower)
}

fn asks_clarifying(lower: &str) -> bool {
    lower.starts_with("which ")
        || lower.starts_with("what ")
        || lower.starts_with("where ")
        || lower.starts_with("when ")
        || lower.starts_with("who ")
        || lower.starts_with("could you clarify")
        || lower.starts_with("can you clarify")
        || lower.contains("which file")
        || lower.contains("which issue")
}

fn missing_info_statement(lower: &str) -> bool {
    (lower.contains("need ")
        || lower.contains("missing ")
        || lower.contains("don't have ")
        || lower.contains("dont have ")
        || lower.contains("can't proceed")
        || lower.contains("cant proceed"))
        && !contains_action_verb(lower)
        && !lower.contains("i'll")
        && !lower.contains("i will")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::type_complexity)]
    fn action_intent_table_observed_user_and_go_aheads() {
        let cases: &[(&[&str], &str, Option<(ActionKind, bool)>)] = &[
            (
                &[],
                "Please pick up the Ready card on the board and implement the fix.",
                Some((ActionKind::Agentic, false)),
            ),
            (
                &[],
                "Can you wire the shared action classifier in crates/nyx-agent?",
                Some((ActionKind::Coding, false)),
            ),
            (
                &["Please finish issue #42 on GitHub."],
                "get it done",
                Some((ActionKind::Agentic, true)),
            ),
            (
                &["Implement the route module change in Rust."],
                "ok get it done",
                Some((ActionKind::Coding, true)),
            ),
            (&[], "go ahead", None),
            (
                &["Run cargo test on nyx-agent and fix failures."],
                "go ahead",
                Some((ActionKind::Coding, true)),
            ),
        ];
        for (prior, msg, want) in cases {
            let got = classify(msg, prior);
            let mapped = got.map(|a| (a.kind, a.inherits_prior));
            assert_eq!(mapped, *want, "prior={prior:?} msg={msg:?}");
        }
    }

    #[test]
    fn bare_ok_thanks_without_pending_is_none() {
        for msg in ["ok", "thanks!", "cool", "Thank you"] {
            assert_eq!(classify(msg, &[]), None, "{msg}");
        }
    }

    #[test]
    fn greetings_how_to_plan_only_quoted_are_none() {
        for msg in [
            "hey there",
            "Good morning!",
            "how do I create a Rust project?",
            "just plan it, don't change anything",
            "> please fix the login bug",
            "\"implement the whole feature now\"",
        ] {
            assert_eq!(classify(msg, &[]), None, "{msg}");
        }
    }

    #[test]
    fn promise_replies_and_observed_assistant_lines() {
        let promises = [
            "Sure thing! I'll work on that card next.",
            "I'll finish up this task for you now.",
            "I\u{2019}ll implement the classifier in route.",
            "Got it!",
            "On it",
            "I'm working on it — just a moment.",
            "I'm going to start now.",
        ];
        for reply in promises {
            assert!(is_zero_tool_promise(reply), "expected promise: {reply:?}");
            assert!(
                !is_valid_zero_tool_ending(reply),
                "promise must not be valid ending: {reply:?}"
            );
        }
    }

    #[test]
    fn clarifying_and_missing_info_are_valid_zero_tool_endings() {
        assert!(is_valid_zero_tool_ending(
            "Which file should I edit for the classifier?"
        ));
        assert!(is_valid_zero_tool_ending(
            "I need the issue number before I can open the card."
        ));
        assert!(!is_valid_zero_tool_ending(
            "Got it! I'll start on the card now."
        ));
    }

    #[test]
    fn history_recovery_after_restart_style_prior_list() {
        let priors = [
            "<cabin-note>internal</cabin-note>",
            "thanks",
            "Please handle the agent-loop card on the command centre board.",
        ];
        let prior_refs: Vec<&str> = priors.iter().map(|s| *s as &str).collect();
        let got = classify("do it", &prior_refs);
        assert_eq!(
            got,
            Some(ActionIntent {
                kind: ActionKind::Agentic,
                inherits_prior: true,
            })
        );
    }

    #[test]
    fn cabin_note_and_standing_rules_skipped_when_looking_back() {
        let priors = [
            "<standing_rules>\nKeep answers short.\n</standing_rules>",
            "ok",
            "Build the shared classifier in action_intent.rs",
        ];
        let prior_refs: Vec<&str> = priors.iter().map(|s| *s as &str).collect();
        let got = classify("continue", &prior_refs);
        assert_eq!(
            got,
            Some(ActionIntent {
                kind: ActionKind::Coding,
                inherits_prior: true,
            })
        );
    }
}


