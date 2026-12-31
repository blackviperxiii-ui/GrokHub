//! Implicit chat feedback detectors and recorders (pure rules, no LLM).
//!
//! Style / content / agency corrections, re-asks (Jaccard ≥ [`REASK_JACCARD`]
//! within [`REASK_WINDOW_MS`]), accept cues, plus UI actions (stop-after-output,
//! regenerate with optional direction chips, copy). Every write goes through
//! [`crate::learn::hub`] and respects [`crate::learn::hub::recording_generation`].

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::amr::detect_correction;
use crate::learn::signal::{Kind, Signal, Subject};
use crate::learn::{hub, sources};

/// Near-duplicate re-ask: token Jaccard at or above this.
pub const REASK_JACCARD: f64 = 0.55;
/// Re-ask window after the previous user message.
pub const REASK_WINDOW_MS: u64 = 3 * 60 * 1000;
/// Active log length that triggers a rotate into `chat_signals.jsonl.1`.
pub const SIGNAL_CAP: usize = 2_000;

/// Which kind of correction the user's words express.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionKind {
    Style,
    Content,
    Agency,
}

/// Direction chip on regenerate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegenDirection {
    Shorter,
    MoreDirect,
    Deeper,
    DifferentAngle,
}

impl RegenDirection {
    pub const ALL: [RegenDirection; 4] = [
        RegenDirection::Shorter,
        RegenDirection::MoreDirect,
        RegenDirection::Deeper,
        RegenDirection::DifferentAngle,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RegenDirection::Shorter => "Shorter",
            RegenDirection::MoreDirect => "More direct",
            RegenDirection::Deeper => "Deeper",
            RegenDirection::DifferentAngle => "Different angle",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            RegenDirection::Shorter => "shorter",
            RegenDirection::MoreDirect => "more_direct",
            RegenDirection::Deeper => "deeper",
            RegenDirection::DifferentAngle => "different_angle",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "shorter" => Some(Self::Shorter),
            "more_direct" | "more-direct" | "more direct" => Some(Self::MoreDirect),
            "deeper" => Some(Self::Deeper),
            "different_angle" | "different-angle" | "different angle" => Some(Self::DifferentAngle),
            _ => None,
        }
    }

    /// Tone / reply-shape subject id this chip affirms.
    pub fn tone_tag(self) -> &'static str {
        match self {
            RegenDirection::Shorter => "short",
            RegenDirection::MoreDirect => "direct",
            RegenDirection::Deeper => "detailed",
            RegenDirection::DifferentAngle => "angle",
        }
    }
}

/// Implicit cue detected from the user's next message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatCue {
    Correction(CorrectionKind),
    ReAsk,
    Accept,
}

impl ChatCue {
    pub fn id(self) -> &'static str {
        match self {
            ChatCue::Correction(CorrectionKind::Style) => "style",
            ChatCue::Correction(CorrectionKind::Content) => "content",
            ChatCue::Correction(CorrectionKind::Agency) => "agency",
            ChatCue::ReAsk => "reask",
            ChatCue::Accept => "accept",
        }
    }
}

/// Explicit UI feedback on a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAction {
    StopAfterOutput,
    Copy,
    Regenerate,
}

impl UiAction {
    pub fn id(self) -> &'static str {
        match self {
            UiAction::StopAfterOutput => "stop",
            UiAction::Copy => "copy",
            UiAction::Regenerate => "regenerate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "stop" | "stop_after_output" => Some(Self::StopAfterOutput),
            "copy" => Some(Self::Copy),
            "regenerate" | "regen" => Some(Self::Regenerate),
            _ => None,
        }
    }
}

/// One JSONL row: ids and event name only, never reply text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSignal {
    pub ts: u64,
    pub conversation_id: String,
    pub turn_id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
}

/// Style phrasing: length, tone, or structure of the reply — not the facts.
const STYLE_PHRASES: &[&str] = &[
    "be shorter",
    "too long",
    "too wordy",
    "too verbose",
    "more concise",
    "less verbose",
    "more brief",
    "be briefer",
    "tl;dr",
    "tldr",
    "more direct",
    "be direct",
    "too formal",
    "less formal",
    "more casual",
    "warmer",
    "too cold",
    "less fluff",
    "cut the fluff",
    "fewer bullets",
    "no bullets",
    "use bullets",
    "more detail",
    "less detail",
    "go deeper",
    "too shallow",
];

/// Agency phrasing: the agent acted when it shouldn't have, or skipped consent.
const AGENCY_PHRASES: &[&str] = &[
    "don't do that",
    "do not do that",
    "don't change",
    "do not change",
    "don't touch",
    "do not touch",
    "ask first",
    "ask me first",
    "without asking",
    "i didn't ask you to",
    "i did not ask you to",
    "you shouldn't have",
    "you should not have",
    "stop doing that",
    "leave it alone",
    "don't act on",
    "do not act on",
    "don't run that",
    "do not run that",
];

/// Accept cues: short praise of the last reply (no negation).
const ACCEPT_PHRASES: &[&str] = &[
    "thanks",
    "thank you",
    "perfect",
    "nailed it",
    "exactly",
    "great",
    "love it",
    "got it",
    "that works",
    "works for me",
    "looks good",
    "lgtm",
    "awesome",
    "nice",
];

const NEGATIONS: &[&str] = &[
    "not", "no", "never", "don't", "isn't", "wasn't", "doesn't", "didn't", "nothing",
];

/// False-positive openers that look like corrections but aren't feedback.
const FALSE_CORRECTION: &[&str] = &[
    "no problem",
    "no worries",
    "no rush",
    "no need to apologize",
    "wrong file is fine",
];

/// Classify a user message against the previous reply / ask.
///
/// Priority: style → agency → content correction → re-ask → accept.
/// At most one cue; callers record it once under `turn_id`.
pub fn classify_user_message(
    text: &str,
    prev_user: Option<&str>,
    prev_user_ms: Option<u64>,
    now_ms: u64,
) -> Option<ChatCue> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(kind) = detect_correction_kind(trimmed) {
        return Some(ChatCue::Correction(kind));
    }
    if let (Some(prev), Some(prev_ms)) = (prev_user, prev_user_ms) {
        if is_reask(prev, prev_ms, trimmed, now_ms) {
            return Some(ChatCue::ReAsk);
        }
    }
    if is_accept(trimmed) {
        return Some(ChatCue::Accept);
    }
    None
}

/// Style, agency, or content correction — builds on [`detect_correction`]
/// for content, with style/agency phrase lists first.
pub fn detect_correction_kind(text: &str) -> Option<CorrectionKind> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if FALSE_CORRECTION
        .iter()
        .any(|p| lower.starts_with(p) || lower == *p)
    {
        return None;
    }
    if has_phrase(&lower, STYLE_PHRASES) {
        return Some(CorrectionKind::Style);
    }
    if has_phrase(&lower, AGENCY_PHRASES) {
        return Some(CorrectionKind::Agency);
    }
    if detect_correction(trimmed).is_some() {
        return Some(CorrectionKind::Content);
    }
    if crate::outcome::is_correction(trimmed) {
        return Some(CorrectionKind::Content);
    }
    None
}

/// Short accept / praise of the prior reply.
pub fn is_accept(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.chars().count() > 80 {
        return false;
    }
    let words = words_of(&lower);
    if NEGATIONS.iter().any(|n| words.iter().any(|w| w == n)) {
        return false;
    }
    ACCEPT_PHRASES.iter().any(|p| has_phrase(&lower, &[p]))
}

/// Re-ask: near-duplicate of the previous user message inside the window.
pub fn is_reask(prev: &str, prev_ms: u64, next: &str, now_ms: u64) -> bool {
    if now_ms.saturating_sub(prev_ms) > REASK_WINDOW_MS {
        return false;
    }
    let a = tokens(prev);
    let b = tokens(next);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // Exact same ask is a re-ask; near-duplicate at the Jaccard floor too.
    jaccard(&a, &b) >= REASK_JACCARD
}

fn has_phrase(lower: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|p| {
        if p.contains(' ') || p.contains(';') {
            lower.contains(p)
        } else {
            words_of(lower).iter().any(|w| w == p)
        }
    })
}

fn words_of(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == ';'))
        .filter(|w| !w.is_empty())
        .collect()
}

fn tokens(text: &str) -> BTreeSet<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 1)
        .map(str::to_string)
        .collect()
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let inter = a.intersection(b).count() as f64;
    let union = a.union(b).count() as f64;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Record one classified cue for `turn_id`. Returns whether it was newly
/// written (false when learning is paused, already recorded, or invalid).
pub fn record_cue(
    config_dir: &Path,
    conversation_id: &str,
    turn_id: &str,
    cue: ChatCue,
    at_ms: u64,
) -> bool {
    let Some(generation) = hub::recording_generation() else {
        return false;
    };
    let kind = cue.id();
    if already_recorded(config_dir, conversation_id, turn_id, kind, None) {
        return false;
    }
    let signals = cue_signals(cue, at_ms);
    if signals.is_empty() {
        return false;
    }
    let wrote = hub::record_if_current(generation, || {
        hub::note_all(signals);
        if crate::learn::events::started() {
            let (ev_kind, outcome, weight) = match cue {
                ChatCue::ReAsk => (
                    crate::learn::events::EventKind::Reask,
                    Some(false),
                    crate::learn::sequence::WEIGHT_IMPLICIT_REASK,
                ),
                ChatCue::Accept => (
                    crate::learn::events::EventKind::ExplicitFeedback,
                    Some(true),
                    crate::learn::sequence::WEIGHT_EXPLICIT,
                ),
                ChatCue::Correction(_) => (
                    crate::learn::events::EventKind::ExplicitFeedback,
                    Some(false),
                    crate::learn::sequence::WEIGHT_EXPLICIT,
                ),
            };
            let subj =
                crate::learn::events::hash_subject("turn", &format!("{conversation_id}:{turn_id}"));
            let ctx = crate::learn::events::EventContext::from_live(
                crate::learn::events::Surface::Chat,
                crate::learn::events::LaneTag::Unknown,
                at_ms,
            );
            crate::learn::events::record_event(crate::learn::events::EventRecord {
                at_ms,
                kind: ev_kind,
                subject: subj.clone(),
                context: ctx,
                origin: crate::learn::events::EventOrigin::UserTyped,
                correlation_id: Some(subj.clone()),
                value: 1.0,
                outcome,
                outcome_kind: Some(if matches!(cue, ChatCue::ReAsk) {
                    crate::learn::events::OutcomeKind::Implicit
                } else {
                    crate::learn::events::OutcomeKind::Explicit
                }),
                weight,
                dedupe_key: Some(format!("chat-cue:{subj}:{kind}")),
            });
        }
        append_signal(
            config_dir,
            &ChatSignal {
                ts: at_ms,
                conversation_id: conversation_id.to_string(),
                turn_id: turn_id.to_string(),
                kind: kind.to_string(),
                direction: None,
            },
        );
    });
    wrote.is_some()
}

/// Record a UI action on a reply. Regenerate with a direction chip writes a
/// negative vote on the replaced reply's tags plus a directional positive.
pub fn record_ui_action(
    config_dir: &Path,
    conversation_id: &str,
    turn_id: &str,
    action: UiAction,
    reply_tags: &[&str],
    direction: Option<RegenDirection>,
    at_ms: u64,
) -> bool {
    let Some(generation) = hub::recording_generation() else {
        return false;
    };
    let kind = action.id();
    let dir_id = direction.map(|d| d.id().to_string());
    if already_recorded(
        config_dir,
        conversation_id,
        turn_id,
        kind,
        dir_id.as_deref(),
    ) {
        return false;
    }
    let signals = ui_signals(action, reply_tags, direction, at_ms);
    if signals.is_empty() && action != UiAction::Regenerate {
        return false;
    }
    let wrote = hub::record_if_current(generation, || {
        if !signals.is_empty() {
            hub::note_all(signals);
        }
        if crate::learn::events::started() {
            let (ev_kind, outcome, okind, weight) = match action {
                UiAction::StopAfterOutput => (
                    crate::learn::events::EventKind::RunCancel,
                    Some(false),
                    crate::learn::events::OutcomeKind::Implicit,
                    crate::learn::sequence::WEIGHT_IMPLICIT_CANCEL,
                ),
                UiAction::Copy => (
                    crate::learn::events::EventKind::ExplicitFeedback,
                    Some(true),
                    crate::learn::events::OutcomeKind::Explicit,
                    crate::learn::sequence::WEIGHT_EXPLICIT,
                ),
                UiAction::Regenerate => (
                    crate::learn::events::EventKind::ExplicitFeedback,
                    Some(false),
                    crate::learn::events::OutcomeKind::Explicit,
                    crate::learn::sequence::WEIGHT_EXPLICIT,
                ),
            };
            let subj =
                crate::learn::events::hash_subject("turn", &format!("{conversation_id}:{turn_id}"));
            let ctx = crate::learn::events::EventContext::from_live(
                crate::learn::events::Surface::Chat,
                crate::learn::events::LaneTag::Unknown,
                at_ms,
            );
            crate::learn::events::record_event(crate::learn::events::EventRecord {
                at_ms,
                kind: ev_kind,
                subject: subj.clone(),
                context: ctx,
                origin: crate::learn::events::EventOrigin::UserTyped,
                correlation_id: Some(subj.clone()),
                value: 1.0,
                outcome,
                outcome_kind: Some(okind),
                weight,
                dedupe_key: Some(format!(
                    "chat-ui:{subj}:{kind}:{}",
                    dir_id.as_deref().unwrap_or("")
                )),
            });
        }
        append_signal(
            config_dir,
            &ChatSignal {
                ts: at_ms,
                conversation_id: conversation_id.to_string(),
                turn_id: turn_id.to_string(),
                kind: kind.to_string(),
                direction: dir_id,
            },
        );
    });
    wrote.is_some()
}

/// Record a Nyx-generated prompt with `EventOrigin::NyxGenerated` so it is
/// never learned as user-typed behavior.
pub fn record_nyx_prompt(conversation_id: &str, turn_id: &str, at_ms: u64) {
    if !crate::learn::events::started() {
        return;
    }
    let subj = crate::learn::events::hash_subject("turn", &format!("{conversation_id}:{turn_id}"));
    let ctx = crate::learn::events::EventContext::from_live(
        crate::learn::events::Surface::Chat,
        crate::learn::events::LaneTag::Unknown,
        at_ms,
    );
    crate::learn::events::record_event(crate::learn::events::EventRecord {
        at_ms,
        kind: crate::learn::events::EventKind::Ask,
        subject: subj.clone(),
        context: ctx,
        origin: crate::learn::events::EventOrigin::NyxGenerated,
        correlation_id: Some(subj.clone()),
        value: 0.0,
        outcome: None,
        outcome_kind: Some(crate::learn::events::OutcomeKind::Censored),
        weight: 0.0,
        dedupe_key: Some(format!("nyx-prompt:{subj}")),
    });
}

/// Delete `chat_signals.jsonl` and `chat_signals.jsonl.1` under `config_dir`.
pub fn forget_all(config_dir: &Path) -> Result<(), String> {
    for name in ["chat_signals.jsonl", "chat_signals.jsonl.1"] {
        match fs::remove_file(config_dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn cue_signals(cue: ChatCue, at_ms: u64) -> Vec<Signal> {
    let mut out = Vec::new();
    match cue {
        ChatCue::Correction(kind) => {
            push(&mut out, at_ms, Kind::Corrected, "chat", kind_id(kind));
        }
        ChatCue::ReAsk => push(&mut out, at_ms, Kind::Corrected, "chat", "reask"),
        ChatCue::Accept => push(&mut out, at_ms, Kind::Accepted, "chat", "accept"),
    }
    out
}

fn kind_id(kind: CorrectionKind) -> &'static str {
    match kind {
        CorrectionKind::Style => "style",
        CorrectionKind::Content => "content",
        CorrectionKind::Agency => "agency",
    }
}

fn ui_signals(
    action: UiAction,
    reply_tags: &[&str],
    direction: Option<RegenDirection>,
    at_ms: u64,
) -> Vec<Signal> {
    let mut out = Vec::new();
    match action {
        UiAction::StopAfterOutput => {
            push(&mut out, at_ms, Kind::Disliked, "chat", "stop");
            if !reply_tags.is_empty() {
                out.extend(sources::reaction(
                    reply_tags,
                    crate::chat_meta::Sentiment::Negative,
                    1.0,
                    at_ms,
                ));
            }
        }
        UiAction::Copy => {
            push(&mut out, at_ms, Kind::Liked, "chat", "copy");
            if !reply_tags.is_empty() {
                out.extend(sources::reaction(
                    reply_tags,
                    crate::chat_meta::Sentiment::Positive,
                    1.0,
                    at_ms,
                ));
            }
        }
        UiAction::Regenerate => {
            push(&mut out, at_ms, Kind::Disliked, "chat", "regenerate");
            // Negative on the replaced reply's shape tags.
            if !reply_tags.is_empty() {
                out.extend(sources::reaction(
                    reply_tags,
                    crate::chat_meta::Sentiment::Negative,
                    1.0,
                    at_ms,
                ));
            }
            // Directional positive on the chip itself.
            if let Some(dir) = direction {
                push(&mut out, at_ms, Kind::Liked, "regen", dir.id());
                push(&mut out, at_ms, Kind::Liked, "tone", dir.tone_tag());
            }
        }
    }
    out
}

fn push(out: &mut Vec<Signal>, at_ms: u64, kind: Kind, area: &str, id: &str) {
    if let Some(subject) = Subject::new(area, id) {
        out.push(Signal::new(at_ms, kind, subject));
    }
}

/// Whether this (conversation, turn, kind[, direction]) was already logged.
pub fn already_recorded(
    config_dir: &Path,
    conversation_id: &str,
    turn_id: &str,
    kind: &str,
    direction: Option<&str>,
) -> bool {
    read_signals(config_dir).iter().any(|s| {
        s.conversation_id == conversation_id
            && s.turn_id == turn_id
            && s.kind == kind
            && s.direction.as_deref() == direction
    })
}

/// Append one line to `<dir>/chat_signals.jsonl`. Rotates at [`SIGNAL_CAP`].
pub fn append_signal(dir: &Path, signal: &ChatSignal) {
    if let Err(_err) = append_signal_inner(dir, signal) {
        // A full disk must not stall the chat path.
    }
}

fn append_signal_inner(dir: &Path, signal: &ChatSignal) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join("chat_signals.jsonl");
    let lines = count_lines(&path)?;
    if lines >= SIGNAL_CAP {
        let rotated = dir.join("chat_signals.jsonl.1");
        let _ = fs::remove_file(&rotated);
        fs::rename(&path, &rotated)?;
    }
    let line = serde_json::to_string(signal)
        .map_err(|err| std::io::Error::new(ErrorKind::InvalidData, err))?;
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Every signal in the rotated and active logs, oldest first.
pub fn read_signals(dir: &Path) -> Vec<ChatSignal> {
    ["chat_signals.jsonl.1", "chat_signals.jsonl"]
        .iter()
        .filter_map(|name| fs::read_to_string(dir.join(name)).ok())
        .flat_map(|text| {
            text.lines()
                .filter_map(|l| serde_json::from_str::<ChatSignal>(l).ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn count_lines(path: &Path) -> std::io::Result<usize> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.lines().filter(|line| !line.trim().is_empty()).count()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(0),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::learn::hub;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("grokhub-chat-signals-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn style_agency_content_detectors_and_false_positives() {
        assert_eq!(
            detect_correction_kind("be shorter please"),
            Some(CorrectionKind::Style)
        );
        assert_eq!(
            detect_correction_kind("too verbose — cut it down"),
            Some(CorrectionKind::Style)
        );
        assert_eq!(
            detect_correction_kind("ask first next time"),
            Some(CorrectionKind::Agency)
        );
        assert_eq!(
            detect_correction_kind("I didn't ask you to edit that"),
            Some(CorrectionKind::Agency)
        );
        assert_eq!(
            detect_correction_kind("No, I meant Thursday."),
            Some(CorrectionKind::Content)
        );
        assert_eq!(
            detect_correction_kind("actually, I take oat milk, not soy"),
            Some(CorrectionKind::Content)
        );
        assert_eq!(
            detect_correction_kind("that's wrong"),
            Some(CorrectionKind::Content)
        );
        // False positives.
        assert_eq!(detect_correction_kind("no problem"), None);
        assert_eq!(detect_correction_kind("no worries"), None);
        assert_eq!(detect_correction_kind("Book the 9:30 standup"), None);
        assert_eq!(detect_correction_kind("what is Jaccard?"), None);
    }

    #[test]
    fn accept_cues_and_false_positives() {
        assert!(is_accept("thanks"));
        assert!(is_accept("Perfect, thanks!"));
        assert!(is_accept("that works"));
        assert!(is_accept("lgtm"));
        assert!(!is_accept("thanks for nothing"));
        assert!(!is_accept("not perfect"));
        assert!(!is_accept(
            "please rewrite the whole plan in detail with examples"
        ));
    }

    #[test]
    fn reask_jaccard_within_window() {
        let prev = "how do I install the desktop app on linux";
        let near = "how do I install the desktop application on linux";
        let far = "what is the weather in austin today";
        let t0 = 1_000_000u64;
        assert!(is_reask(prev, t0, near, t0 + 60_000));
        assert!(!is_reask(prev, t0, far, t0 + 60_000));
        assert!(!is_reask(prev, t0, near, t0 + REASK_WINDOW_MS + 1));
        // Exact duplicate.
        assert!(is_reask(prev, t0, prev, t0 + 1_000));
    }

    #[test]
    fn classify_priority_style_over_accept() {
        assert_eq!(
            classify_user_message("be shorter, thanks", None, None, 1),
            Some(ChatCue::Correction(CorrectionKind::Style))
        );
        assert_eq!(
            classify_user_message("thanks", None, None, 1),
            Some(ChatCue::Accept)
        );
        let prev = "explain the install steps for linux";
        assert_eq!(
            classify_user_message(
                "explain the install steps for linux please",
                Some(prev),
                Some(100),
                100 + 30_000
            ),
            Some(ChatCue::ReAsk)
        );
    }

    #[test]
    fn each_signal_recorded_once_with_turn_id() {
        let dir = tmp("once");
        hub::start(&dir);
        let turn = "m-3";
        let conv = "shell-1";
        assert!(record_cue(
            &dir,
            conv,
            turn,
            ChatCue::Correction(CorrectionKind::Style),
            10
        ));
        assert!(!record_cue(
            &dir,
            conv,
            turn,
            ChatCue::Correction(CorrectionKind::Style),
            11
        ));
        // A different cue on the same turn is allowed once.
        assert!(record_cue(&dir, conv, turn, ChatCue::Accept, 12));
        assert!(!record_cue(&dir, conv, turn, ChatCue::Accept, 13));
        let rows = read_signals(&dir);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].turn_id, turn);
        assert_eq!(rows[0].kind, "style");
        assert_eq!(rows[1].kind, "accept");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regenerate_chip_emits_negative_tags_and_directional_positive() {
        let dir = tmp("regen");
        hub::start(&dir);
        let tags = ["long", "list"];
        assert!(record_ui_action(
            &dir,
            "shell-2",
            "m-7",
            UiAction::Regenerate,
            &tags,
            Some(RegenDirection::Shorter),
            20
        ));
        // Same turn + direction again is a no-op.
        assert!(!record_ui_action(
            &dir,
            "shell-2",
            "m-7",
            UiAction::Regenerate,
            &tags,
            Some(RegenDirection::Shorter),
            21
        ));
        let rows = read_signals(&dir);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "regenerate");
        assert_eq!(rows[0].direction.as_deref(), Some("shorter"));
        // Directional learn subjects are valid.
        let sigs = ui_signals(
            UiAction::Regenerate,
            &tags,
            Some(RegenDirection::MoreDirect),
            1,
        );
        let subjects: Vec<&str> = sigs.iter().map(|s| s.subject.as_str()).collect();
        assert!(subjects.contains(&"chat:regenerate"));
        assert!(subjects.contains(&"tone:long"));
        assert!(subjects.contains(&"tone:list"));
        assert!(subjects.contains(&"regen:more_direct"));
        assert!(subjects.contains(&"tone:direct"));
        let disliked = sigs.iter().filter(|s| s.kind == Kind::Disliked).count();
        let liked = sigs.iter().filter(|s| s.kind == Kind::Liked).count();
        assert!(disliked >= 2, "negative on replaced reply tags");
        assert!(liked >= 2, "directional positive on chip");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_and_copy_record_once() {
        let dir = tmp("ui");
        hub::start(&dir);
        assert!(record_ui_action(
            &dir,
            "shell-3",
            "m-1",
            UiAction::StopAfterOutput,
            &["short"],
            None,
            1
        ));
        assert!(!record_ui_action(
            &dir,
            "shell-3",
            "m-1",
            UiAction::StopAfterOutput,
            &["short"],
            None,
            2
        ));
        assert!(record_ui_action(
            &dir,
            "shell-3",
            "m-1",
            UiAction::Copy,
            &["short"],
            None,
            3
        ));
        let kinds: Vec<_> = read_signals(&dir).into_iter().map(|s| s.kind).collect();
        assert_eq!(kinds, vec!["stop".to_string(), "copy".to_string()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn paused_learning_records_nothing() {
        let dir = tmp("pause");
        hub::start(&dir);
        hub::set_paused(true).unwrap();
        assert!(!record_cue(&dir, "shell-4", "m-0", ChatCue::Accept, 1));
        assert!(read_signals(&dir).is_empty());
        hub::set_paused(false).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn regen_direction_labels_match_chips() {
        assert_eq!(RegenDirection::Shorter.label(), "Shorter");
        assert_eq!(RegenDirection::MoreDirect.label(), "More direct");
        assert_eq!(RegenDirection::Deeper.label(), "Deeper");
        assert_eq!(RegenDirection::DifferentAngle.label(), "Different angle");
        assert_eq!(
            RegenDirection::parse("more direct"),
            Some(RegenDirection::MoreDirect)
        );
    }
}
