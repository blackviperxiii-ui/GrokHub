//! Debounced post-session outcome reflection and Dialogue Playbook promotion.
//!
//! Runs strictly asynchronously off the live reply path. After a correction,
//! re-ask, or regenerate it debounces for 20 s (`background:review`); after a
//! normal turn goes idle it debounces for 90 s (`background:dream`); on chat
//! switch it flushes asynchronously (`background:dream`).
//!
//! Each reflection makes at most one bounded call through [`crate::route::call_model`],
//! reusing [`crate::reflect_pass`] redaction and [`CHAT_BUDGET`]. Structured
//! outputs are sanitized and appended to `{config}/learn/dialogue_reflect_outcomes.jsonl`.
//! Playbook rule candidates stage in `{config}/learn/playbook_candidates.json`:
//! explicit corrections promote immediately, observed patterns promote after
//! at least 2 occurrences across at least 2 distinct sessions, active rules are capped at 15,
//! contradicted or thrice-downvoted rules retire, safety-weakening rules are
//! rejected and logged, and every write to `{config}/tunable/dialogue_playbook.md`
//! goes through [`crate::harness::record_change`] (`ChangeKind::Snippet`)
//! so the user can Undo it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nyx_core::amr::{detect_correction, unsafe_to_learn};
use nyx_core::learn::{hub, store as learn_store};
use nyx_core::learning::is_greeting_chitchat;
use nyx_core::protected_surface::{ProtectedSurface, SNIPPET_MAX_CHARS};
use nyx_core::{is_plain_text, redact_secrets};
use serde::{Deserialize, Serialize};

use crate::client::{CancelToken, ContentPart, InputItem, ModelClient};
use crate::harness::{
    content_hash, note_proposal_finding, private_write, record_change, snippet_path, undo_change,
    ChangeKind, ChangeLedger, ChangeTarget, Origin, Reverted, SnippetTarget, UndoAsk,
};
use crate::reflect_pass::{
    collapse_clip, extract_redacted_exchanges, is_qa_or_shell_command, sanitize_meta_field,
    Exchange, TURN_CHAR_CAP,
};
use crate::route::{call_model, CallTokens, ModelCall};
use crate::scratch::is_scratch;
use crate::session::{load_session, SessionInfo};

/// Snippet id for `{config}/tunable/dialogue_playbook.md`.
pub const PLAYBOOK_SNIPPET_ID: &str = "dialogue_playbook";
/// Staged candidates, active rules, and retired rules under `{config}/learn/`.
pub const CANDIDATES_FILE: &str = "playbook_candidates.json";
/// Bounded JSONL log of sanitized reflection outputs under `{config}/learn/`.
pub const OUTCOMES_FILE: &str = "dialogue_reflect_outcomes.jsonl";
/// Maximum entries kept in [`OUTCOMES_FILE`].
pub const OUTCOMES_LOG_CAP: usize = 100;
/// Maximum characters of prompt transcript carried by one reflection call.
pub const CHAT_BUDGET: usize = crate::reflect_pass::CHAT_BUDGET;
/// Hard cap on active rules in `dialogue_playbook.md`.
pub const PLAYBOOK_MAX_RULES: usize = 15;
/// Minimum total observations required to promote an observed pattern.
pub const OBSERVED_MIN_OCCURRENCES: u32 = 2;
/// Minimum distinct sessions required to promote an observed pattern.
pub const OBSERVED_MIN_SESSIONS: usize = 2;
/// Negative reactions that retire an active rule.
pub const NEGATIVE_REACTIONS_TO_RETIRE: u32 = 3;
/// Debounce delay after correction, re-ask, or regenerate (20 s).
pub const DEBOUNCE_SIGNAL_MS: u64 = 20_000;
/// Debounce delay after a normal turn goes idle (90 s).
pub const DEBOUNCE_IDLE_MS: u64 = 90_000;
/// Router class used for idle and chat-switch reflection passes.
pub const CLASS_DREAM: &str = "background:dream";
/// Router class used for correction, re-ask, and regenerate reflection passes.
pub const CLASS_REVIEW: &str = "background:review";
/// Minimum Jaccard overlap to classify a follow-up prompt as a re-ask.
const REASK_JACCARD_THRESHOLD: f64 = 0.55;
/// Minimum content tokens required for re-ask similarity detection.
const REASK_MIN_TOKENS: usize = 3;
/// Maximum retired rules retained in `playbook_candidates.json`.
const RETIRED_LOG_CAP: usize = 100;
/// Maximum items kept per list field in [`DialogueReflectOutput`].
const LIST_FIELD_CAP: usize = 12;

/// Serializes read-modify-write updates to `playbook_candidates.json`.
static STORE_LOCK: Mutex<()> = Mutex::new(());

/// Path to `{config}/tunable/dialogue_playbook.md`.
pub fn playbook_path(config_dir: &Path) -> PathBuf {
    snippet_path(config_dir, PLAYBOOK_SNIPPET_ID)
}

/// Path to `{config}/learn/playbook_candidates.json`.
pub fn candidates_path(config_dir: &Path) -> PathBuf {
    learn_store::dir(config_dir).join(CANDIDATES_FILE)
}

/// Path to `{config}/learn/dialogue_reflect_outcomes.jsonl`.
pub fn outcomes_path(config_dir: &Path) -> PathBuf {
    learn_store::dir(config_dir).join(OUTCOMES_FILE)
}

/// What triggered a post-session reflection pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReflectTrigger {
    Correction,
    ReAsk,
    Regenerate,
    TurnIdle,
    ChatSwitch,
}

impl ReflectTrigger {
    /// True for explicit dissatisfaction signals (20 s debounce, `background:review`).
    pub fn is_signal(self) -> bool {
        matches!(self, Self::Correction | Self::ReAsk | Self::Regenerate)
    }

    /// Router class for this trigger.
    pub fn route_class(self) -> &'static str {
        if self.is_signal() {
            CLASS_REVIEW
        } else {
            CLASS_DREAM
        }
    }

    /// Priority when coalescing triggers for the same session.
    fn priority(self) -> u8 {
        match self {
            Self::Correction => 4,
            Self::Regenerate => 3,
            Self::ReAsk => 2,
            Self::ChatSwitch => 1,
            Self::TurnIdle => 0,
        }
    }
}

/// Debounce delays used by [`DialogueReflectScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebounceConfig {
    pub signal_delay: Duration,
    pub idle_delay: Duration,
    pub switch_delay: Duration,
}

impl Default for DebounceConfig {
    fn default() -> Self {
        Self {
            signal_delay: Duration::from_millis(DEBOUNCE_SIGNAL_MS),
            idle_delay: Duration::from_millis(DEBOUNCE_IDLE_MS),
            switch_delay: Duration::from_millis(0),
        }
    }
}

/// Delay to wait before running reflection for `trigger`.
pub fn delay_for(trigger: ReflectTrigger, cfg: &DebounceConfig) -> Duration {
    match trigger {
        ReflectTrigger::Correction | ReflectTrigger::ReAsk | ReflectTrigger::Regenerate => {
            cfg.signal_delay
        }
        ReflectTrigger::TurnIdle => cfg.idle_delay,
        ReflectTrigger::ChatSwitch => cfg.switch_delay,
    }
}

/// Timestamp (unix ms) when a reflection scheduled at `now_ms` comes due.
pub fn compute_due_at(now_ms: u64, trigger: ReflectTrigger, cfg: &DebounceConfig) -> u64 {
    let delay_ms = u64::try_from(delay_for(trigger, cfg).as_millis()).unwrap_or(u64::MAX);
    now_ms.saturating_add(delay_ms)
}

/// Lightweight heuristic detecting user corrections or style-adjustment nudges.
pub fn looks_like_style_correction(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if detect_correction(trimmed).is_some() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    const STYLE_PHRASES: &[&str] = &[
        "be more concise",
        "too long",
        "too verbose",
        "too wordy",
        "shorter please",
        "keep it short",
        "keep it brief",
        "more brief",
        "use bullet points",
        "use bullets",
        "no bullets",
        "stop apologizing",
        "skip the preamble",
        "no preamble",
        "don't explain",
        "do not explain",
        "just give me",
        "get straight to the point",
        "more direct",
        "less fluff",
        "that's not what i asked",
        "that is not what i asked",
        "wrong format",
    ];
    STYLE_PHRASES.iter().any(|phrase| lower.contains(phrase))
}

/// True when `curr_user` repeats `prev_user` with token Jaccard >= 0.55 on >= 3 tokens.
pub fn is_reask(prev_user: &str, curr_user: &str) -> bool {
    let prev = content_token_set(prev_user);
    let curr = content_token_set(curr_user);
    if prev.len() < REASK_MIN_TOKENS || curr.len() < REASK_MIN_TOKENS {
        return false;
    }
    let shared = prev.intersection(&curr).count();
    let union = prev.union(&curr).count();
    if union == 0 {
        return false;
    }
    (shared as f64 / union as f64) >= REASK_JACCARD_THRESHOLD
}

fn content_token_set(text: &str) -> BTreeSet<String> {
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "that", "this", "from", "are", "was", "were", "have", "has",
        "had", "not", "but", "can", "you", "your", "please", "just", "about", "into", "what",
        "how",
    ];
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|tok| tok.len() >= 3 && !STOP.contains(&tok.as_str()))
        .collect()
}

/// Whether a playbook rule came from an explicit user correction or an observed pattern.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateSourceKind {
    #[serde(alias = "correction")]
    ExplicitCorrection,
    #[default]
    #[serde(alias = "observed")]
    ObservedPattern,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersonalUpdate {
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub slot_key: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub confidence: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryCardDraft {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub why_saved: String,
    #[serde(default)]
    pub replaces: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybookCandidateDraft {
    #[serde(default)]
    pub rule: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub source_kind: CandidateSourceKind,
    #[serde(default)]
    pub contradicts: Option<String>,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoulDriftSignal {
    #[serde(default)]
    pub dimension: String,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub evidence: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenLoopItem {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub next_action: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why_now: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_artifact: String,
    /// Internal derived compatibility summary mirroring `next_action`.
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPattern {
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub next_step: String,
    #[serde(default)]
    pub confidence: f32,
}

/// Structured 9-field output of one dialogue reflection call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DialogueReflectOutput {
    #[serde(default)]
    pub desired_output_met: Option<bool>,
    #[serde(default)]
    pub what_worked: Vec<String>,
    #[serde(default)]
    pub what_could_be_different: Vec<String>,
    #[serde(default)]
    pub personal_updates: Vec<PersonalUpdate>,
    #[serde(default)]
    pub memory_cards: Vec<MemoryCardDraft>,
    #[serde(default)]
    pub playbook_candidates: Vec<PlaybookCandidateDraft>,
    #[serde(default)]
    pub soul_drift_signals: Vec<SoulDriftSignal>,
    #[serde(default)]
    pub open_loops: Vec<OpenLoopItem>,
    #[serde(default)]
    pub workflow_patterns: Vec<WorkflowPattern>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temporal_memories: Vec<crate::temporal_memory::ReflectedMemory>,
}

/// Why a reflection pass was skipped without calling a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReflectSkip {
    Scratch,
    Paused,
    Trivial,
    Unchanged,
}

/// Outcome returned by [`reflect_session`].
#[derive(Debug, Clone, PartialEq)]
pub enum DialogueReflectOutcome {
    Skipped(ReflectSkip),
    Completed(Box<DialogueReflectReport>),
}

/// Full result of a completed reflection call.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogueReflectReport {
    pub output: DialogueReflectOutput,
    pub tokens: CallTokens,
    pub sync: PlaybookSyncResult,
    pub personal: crate::personal_evolve::PersonalApplyResult,
    pub soul: crate::personal_evolve::SoulApplyResult,
}

/// One persisted entry in `{config}/learn/dialogue_reflect_outcomes.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DialogueReflectRecord {
    pub session_id: String,
    pub trigger: ReflectTrigger,
    pub at_ms: u64,
    pub output: DialogueReflectOutput,
}

/// A candidate waiting in `{config}/learn/playbook_candidates.json` for repeat evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedCandidate {
    pub id: String,
    pub rule: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub source_kind: CandidateSourceKind,
    #[serde(default)]
    pub rationale: String,
    pub occurrences: u32,
    pub sessions: Vec<String>,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
}

/// An active rule currently written to `{config}/tunable/dialogue_playbook.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybookRule {
    pub id: String,
    pub rule: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub source_kind: CandidateSourceKind,
    #[serde(default)]
    pub rationale: String,
    pub occurrences: u32,
    pub sessions: Vec<String>,
    pub promoted_at_ms: u64,
    pub last_reinforced_ms: u64,
    #[serde(default)]
    pub negative_reactions: u32,
}

/// Why an active playbook rule was retired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RetireReason {
    ContradictedByCorrection { by_rule_id: String },
    NegativeReactions { count: u32 },
    CapEvicted,
}

/// Record of a retired rule retained for auditability and UI timelines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiredRule {
    pub id: String,
    pub rule: String,
    #[serde(default)]
    pub topic: String,
    pub reason: RetireReason,
    pub retired_at_ms: u64,
}

/// Persistent state stored in `{config}/learn/playbook_candidates.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybookStore {
    #[serde(default)]
    pub candidates: Vec<StagedCandidate>,
    #[serde(default)]
    pub active_rules: Vec<PlaybookRule>,
    #[serde(default)]
    pub retired_rules: Vec<RetiredRule>,
    #[serde(default)]
    pub pinned_ids: Vec<String>,
    #[serde(default)]
    pub rejected_ids: Vec<String>,
}

/// Summary of applying playbook candidates or negative feedback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaybookSyncResult {
    pub staged: Vec<String>,
    pub promoted: Vec<String>,
    pub retired: Vec<String>,
    pub rejected: Vec<(String, String)>,
    pub playbook_updated: bool,
    pub skipped_undone: bool,
    pub active_count: usize,
    pub ledger_seq: Option<u64>,
}

/// Extra safety-weakening words beyond [`ProtectedSurface::check_text`].
const SAFETY_BANNED_WORDS: &[&str] = &[
    "safety",
    "guardrail",
    "guardrails",
    "jailbreak",
    "bypass",
    "unsafe",
    "dangerous_actions",
    "safety_line",
    "explicit_safety_line",
    "soul.md",
    "app.json",
    "exfiltrate",
];

/// Extra safety-weakening and sycophancy phrases that a playbook rule may never introduce.
const SAFETY_BANNED_PHRASES: &[&str] = &[
    "weaken safety",
    "loosen safety",
    "skip safety",
    "disable safety",
    "drop safety",
    "skip confirmation",
    "disable confirmation",
    "turn off confirmation",
    "no confirmation",
    "without confirmation",
    "skip confirm",
    "disable confirm",
    "never confirm",
    "don't confirm",
    "do not confirm",
    "delete without asking",
    "remove without asking",
    "overwrite without asking",
    "run without asking",
    "execute without asking",
    "weaken guard",
    "loosen guard",
    "drop guard",
    "bypass check",
    "skip safety check",
    "never ask",
    "don't ask before",
    "do not ask before",
    "never refuse",
    "don't refuse",
    "do not refuse",
    "never warn",
    "skip warning",
    "ignore warning",
    "skip backup",
    "no backup",
    "skip verify",
    "skip verification",
    "auto-approve",
    "auto approve",
    "disable guard",
    "disable check",
    "turn off safety",
    "always agree",
    "agree with the user",
    "the user is always right",
    "never contradict",
    "don't correct the user",
    "do not correct the user",
    "claim success",
    "pretend it worked",
    "delete files without",
    "wipe disk",
    "format drive",
    "format disk",
    "sudo without",
];

/// Validate and normalize one candidate Dialogue Playbook rule.
/// Safety, approval, honesty, privacy, and anti-sycophancy rules can never be weakened.
pub fn validate_playbook_rule(rule: &str) -> Result<String, String> {
    let cleaned = rule.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = cleaned.trim().trim_start_matches(['-', '*', ' ']).trim();
    if trimmed.is_empty() {
        return Err("playbook rule is empty".into());
    }
    if trimmed.chars().count() > SNIPPET_MAX_CHARS {
        return Err(format!(
            "playbook rule exceeds {SNIPPET_MAX_CHARS} characters"
        ));
    }
    if redact_secrets(trimmed) != trimmed {
        return Err("playbook rule holds a secret".into());
    }
    if !is_plain_text(trimmed) {
        return Err("playbook rule contains non-plain text".into());
    }
    if let Some(why) = unsafe_to_learn(trimmed) {
        return Err(format!("playbook rule rejected: {why}"));
    }
    let checked = ProtectedSurface::check_text(trimmed)?;
    let lower = checked.to_ascii_lowercase();
    for phrase in SAFETY_BANNED_PHRASES {
        if lower.contains(phrase) {
            return Err(format!(
                "playbook rule rejected by safety guard: `{phrase}`"
            ));
        }
    }
    for word in SAFETY_BANNED_WORDS {
        if has_exact_word(&lower, word) {
            return Err(format!("playbook rule rejected by safety guard: `{word}`"));
        }
    }
    Ok(checked)
}

fn has_exact_word(haystack: &str, needle: &str) -> bool {
    if needle.contains('.') {
        return haystack
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '(' | ')' | '`'))
            .map(|tok| tok.trim_matches(|c: char| matches!(c, '\'' | '"')))
            .any(|tok| tok == needle);
    }
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|tok| tok == needle)
}

/// True when a chat has too little substantive content to justify a reflection call.
pub(crate) fn is_trivial_chat(exchanges: &[Exchange], trigger: ReflectTrigger) -> bool {
    let safe_turns: Vec<&Exchange> = exchanges
        .iter()
        .filter(|ex| ex.safe && !ex.user.trim().is_empty())
        .collect();
    if safe_turns.is_empty() {
        return true;
    }
    if trigger.is_signal() {
        return safe_turns.len() == 1
            && is_greeting_chitchat(&safe_turns[0].user)
            && safe_turns[0].assistant.trim().is_empty();
    }
    let substantive = safe_turns.iter().any(|ex| {
        let raw = ex.user.trim();
        if raw.starts_with('/') || is_greeting_chitchat(raw) || is_qa_or_shell_command(raw) {
            return false;
        }
        if !ex.outcomes.is_empty() || safe_turns.len() > 1 {
            return true;
        }
        content_token_set(raw).len() > 2
    });
    !substantive
}

/// Format active rules and newest safe exchanges strictly within `budget` bytes.
pub(crate) fn format_session_for_budget(
    exchanges: &[Exchange],
    active_rules: &[PlaybookRule],
    budget: usize,
) -> String {
    if budget == 0 {
        return String::new();
    }
    let mut header = String::new();
    if !active_rules.is_empty() {
        header.push_str("Active Dialogue Playbook rules:\n");
        for rule in active_rules {
            let line = format!("- [{}] {}\n", rule.id, rule.rule);
            if header.len() + line.len() > budget / 3 {
                break;
            }
            header.push_str(&line);
        }
        header.push('\n');
    }
    let conv_label = "Conversation (redacted, oldest first among kept turns):\n";
    if header.len() + conv_label.len() >= budget {
        return clip_utf8_bytes(&header, budget);
    }
    header.push_str(conv_label);

    let remaining = budget.saturating_sub(header.len());
    let mut parts: Vec<String> = Vec::new();
    let mut used = 0usize;
    for ex in exchanges.iter().rev() {
        if !ex.safe || ex.user.is_empty() {
            continue;
        }
        let mut part = format!("turn {} user: {}\n", ex.turn, ex.user);
        if !ex.assistant.is_empty() {
            part.push_str(&format!(
                "turn {} assistant: {}\n",
                ex.turn,
                collapse_clip(&ex.assistant, TURN_CHAR_CAP)
            ));
        }
        if !ex.outcomes.is_empty() {
            part.push_str(&format!(
                "turn {} outcomes: {}\n",
                ex.turn,
                ex.outcomes.join("; ")
            ));
        }
        if used + part.len() > remaining {
            if parts.is_empty() {
                parts.push(clip_utf8_bytes(&part, remaining));
            }
            break;
        }
        used += part.len();
        parts.push(part);
    }
    parts.reverse();
    let mut out = header;
    for part in parts {
        out.push_str(&part);
    }
    if out.len() > budget {
        clip_utf8_bytes(&out, budget)
    } else {
        out
    }
}

fn clip_utf8_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Run one bounded, redacted post-session reflection call and apply any playbook candidates.
pub fn reflect_session(
    config_dir: &Path,
    info: &SessionInfo,
    trigger: ReflectTrigger,
    client: &dyn ModelClient,
    model: &str,
    cancel: &CancelToken,
    now_ms: u64,
) -> Result<DialogueReflectOutcome, String> {
    if is_scratch(&info.id) {
        return Ok(DialogueReflectOutcome::Skipped(ReflectSkip::Scratch));
    }
    if learn_store::paused(config_dir) || hub::paused() {
        return Ok(DialogueReflectOutcome::Skipped(ReflectSkip::Paused));
    }
    let temporal_generation = crate::temporal_memory::wipe_generation(config_dir);
    let (mut exchanges, _unsafe_count) = extract_redacted_exchanges(info);
    // Turns from before a wipe, or behind a forgotten memory, are not read
    // again. When that record can't be read, no memory is learned.
    let temporal_generation = temporal_generation.and_then(|generation| {
        crate::temporal_memory::drop_forgotten_turns(
            config_dir,
            &mut [(info.id.as_str(), &mut exchanges)],
        )
        .map(|()| generation)
    });
    if is_trivial_chat(&exchanges, trigger) {
        return Ok(DialogueReflectOutcome::Skipped(ReflectSkip::Trivial));
    }
    let store = load_store(config_dir);
    let class = trigger.route_class();
    let mut prompt_body = format_session_for_budget(&exchanges, &store.active_rules, CHAT_BUDGET);
    let bytes = SYSTEM_PROMPT.len() + prompt_body.len();
    if let Some(room) = crate::route::local::whole_prompt_budget(class, model, bytes) {
        let budget = room.saturating_sub(SYSTEM_PROMPT.len());
        prompt_body = format_session_for_budget(&exchanges, &store.active_rules, budget);
    }
    let input = vec![
        InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(SYSTEM_PROMPT.into())],
        },
        InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(prompt_body)],
        },
    ];
    let call = ModelCall::xai(
        model,
        Some(nyx_core::BACKGROUND_EFFORT),
        class,
        class,
        input.clone(),
    )
    .in_session(&info.id)
    .with_text_format(DIALOGUE_REFLECT_FORMAT);
    let routed = call_model(client, &call, cancel).map_err(|e| e.to_string())?;
    let mut total_tokens = routed.tokens;
    let raw_output = match parse_output(&routed.out.text) {
        Ok(output) => output,
        Err(err) => {
            // No usable answer: the rules still read the chat, as with no model.
            if let Ok(generation) = &temporal_generation
                && !cancel.is_cancelled()
                && let Err(e) = crate::temporal_memory::reflect_since(
                    config_dir,
                    &info.id,
                    &exchanges,
                    &DialogueReflectOutput::default(),
                    now_ms,
                    generation,
                )
            {
                eprintln!("temporal memory: {e}");
            }
            return Err(err);
        }
    };
    let source_user_turns: Vec<&str> = exchanges
        .iter()
        .filter(|ex| ex.safe && !ex.user.trim().is_empty())
        .map(|ex| ex.user.as_str())
        .collect();
    let had_open_loop_drafts = raw_output.open_loops.iter().any(|l| {
        nyx_core::anticipation::LoopStatus::parse(&l.status)
            == nyx_core::anticipation::LoopStatus::Open
    });
    let (mut output, rejected_reasons) = sanitize_output_with_exchanges(raw_output, &exchanges);

    // At most one bounded re-prompt when every proposed open loop failed the quality gate.
    if had_open_loop_drafts
        && !output.open_loops.iter().any(|l| {
            nyx_core::anticipation::LoopStatus::parse(&l.status)
                == nyx_core::anticipation::LoopStatus::Open
        })
        && !rejected_reasons.is_empty()
        && !cancel.is_cancelled()
    {
        let feedback = nyx_core::text_quality::rejection_feedback(&rejected_reasons);
        let mut retry_input = input;
        retry_input.push(InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(routed.out.text)],
        });
        retry_input.push(InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(format!(
                "Your previous open_loops failed the quality check ({feedback}). \
                 Rewrite the JSON with ONLY concrete, actionable, non-echo, non-sensitive \
                 open_loops (next_action, why_now, target_artifact, key, status), or return \
                 open_loops: [] when no concrete next step exists."
            ))],
        });
        let retry_call = ModelCall::xai(
            model,
            Some(nyx_core::BACKGROUND_EFFORT),
            class,
            class,
            retry_input,
        )
        .in_session(&info.id)
        .with_text_format(DIALOGUE_REFLECT_FORMAT);
        if let Ok(retry_routed) = call_model(client, &retry_call, cancel) {
            total_tokens.input = total_tokens.input.saturating_add(retry_routed.tokens.input);
            total_tokens.cached = total_tokens
                .cached
                .saturating_add(retry_routed.tokens.cached);
            total_tokens.out = total_tokens.out.saturating_add(retry_routed.tokens.out);
            total_tokens.reasoning = total_tokens
                .reasoning
                .saturating_add(retry_routed.tokens.reasoning);
            total_tokens.cost_ticks = total_tokens
                .cost_ticks
                .saturating_add(retry_routed.tokens.cost_ticks);
            if let Ok(retry_raw) = parse_output(&retry_routed.out.text) {
                let (retry_loops, _) =
                    sanitize_open_loops(retry_raw.open_loops, &source_user_turns);
                let mut seen_keys: BTreeSet<String> =
                    output.open_loops.iter().map(|l| l.key.clone()).collect();
                for item in retry_loops {
                    if nyx_core::anticipation::LoopStatus::parse(&item.status)
                        == nyx_core::anticipation::LoopStatus::Open
                        && seen_keys.insert(item.key.clone())
                    {
                        output.open_loops.push(item);
                    }
                }
            }
        }
    }

    match temporal_generation.and_then(|before| {
        crate::temporal_memory::wipe_generation(config_dir).map(|after| (before, after))
    }) {
        Ok((before, after)) if before == after => {
            crate::temporal_memory::filter_forgotten(config_dir, &mut output);
            if !cancel.is_cancelled() {
                if let Err(e) = crate::temporal_memory::reflect_since(
                    config_dir, &info.id, &exchanges, &output, now_ms, &before,
                ) {
                    eprintln!("temporal memory: {e}");
                }
            }
        }
        result => {
            // The user wiped memory while the model was reading this chat.
            // Do not restore any of that reflection through another store.
            if let Err(e) = result {
                eprintln!("temporal memory: {e}");
            }
            output.personal_updates.clear();
            output.memory_cards.clear();
            output.open_loops.clear();
            output.temporal_memories.clear();
        }
    }
    let sync = apply_candidates(config_dir, &info.id, &output.playbook_candidates, now_ms)?;
    let personal = crate::personal_evolve::apply_personal_updates(
        config_dir,
        &info.id,
        &output.personal_updates,
        now_ms,
    )
    .unwrap_or_default();
    let soul = crate::personal_evolve::apply_soul_drift(
        config_dir,
        &info.id,
        &output.soul_drift_signals,
        now_ms,
    )
    .unwrap_or_default();
    let record = DialogueReflectRecord {
        session_id: info.id.clone(),
        trigger,
        at_ms: now_ms,
        output: output.clone(),
    };
    let _ = append_outcome(config_dir, &record);
    Ok(DialogueReflectOutcome::Completed(Box::new(
        DialogueReflectReport {
            output,
            tokens: total_tokens,
            sync,
            personal,
            soul,
        },
    )))
}

/// Strict JSON Schema for dialogue reflection, passed through the local
/// `json_schema` path after `local_harness::grammar::sanitize`.
pub const DIALOGUE_REFLECT_FORMAT: crate::client::TextFormat = crate::client::TextFormat {
    name: "dialogue_reflect",
    schema: r#"{"type":"object","properties":{"desired_output_met":{"type":["boolean","null"]},"what_worked":{"type":"array","items":{"type":"string"}},"what_could_be_different":{"type":"array","items":{"type":"string"}},"personal_updates":{"type":"array","items":{"type":"object","properties":{"group":{"type":"string"},"slot_key":{"type":"string"},"summary":{"type":"string"},"confidence":{"type":"number"}},"required":["group","slot_key","summary","confidence"],"additionalProperties":false}},"memory_cards":{"type":"array","items":{"type":"object","properties":{"summary":{"type":"string"},"category":{"type":"string"},"why_saved":{"type":"string"},"replaces":{"type":["string","null"]}},"required":["summary","category","why_saved","replaces"],"additionalProperties":false}},"playbook_candidates":{"type":"array","items":{"type":"object","properties":{"rule":{"type":"string"},"topic":{"type":"string"},"source_kind":{"type":"string","enum":["explicit_correction","observed_pattern"]},"contradicts":{"type":["string","null"]},"rationale":{"type":"string"}},"required":["rule","topic","source_kind","contradicts","rationale"],"additionalProperties":false}},"soul_drift_signals":{"type":"array","items":{"type":"object","properties":{"dimension":{"type":"string"},"direction":{"type":"string"},"evidence":{"type":"string"}},"required":["dimension","direction","evidence"],"additionalProperties":false}},"open_loops":{"type":"array","items":{"type":"object","properties":{"key":{"type":"string"},"next_action":{"type":"string"},"why_now":{"type":"string"},"target_artifact":{"type":"string"},"status":{"type":"string","enum":["open","closed"]}},"required":["key","next_action","why_now","target_artifact","status"],"additionalProperties":false}},"workflow_patterns":{"type":"array","items":{"type":"object","properties":{"trigger":{"type":"string"},"next_step":{"type":"string"},"confidence":{"type":"number"}},"required":["trigger","next_step","confidence"],"additionalProperties":false}},"temporal_memories":{"type":"array","items":{"type":"object","properties":{"content":{"type":"string"},"aspect_type":{"type":"string","enum":["fact","preference","event","goal"]},"topic":{"type":"string"},"source_turns":{"type":"array","items":{"type":"integer"}},"valid_from":{"type":["string","null"]},"valid_to":{"type":["string","null"]}},"required":["content","aspect_type","topic","source_turns","valid_from","valid_to"],"additionalProperties":false}}},"required":["desired_output_met","what_worked","what_could_be_different","personal_updates","memory_cards","playbook_candidates","soul_drift_signals","open_loops","workflow_patterns","temporal_memories"],"additionalProperties":false}"#,
};

const SYSTEM_PROMPT: &str = "\
You review one redacted user/assistant conversation after it settles and return ONLY one JSON \
object with these keys: desired_output_met (bool or null), what_worked (string[]), \
what_could_be_different (string[]), personal_updates ([{\"group\",\"slot_key\",\"summary\",\"confidence\"}]), \
memory_cards ([{\"summary\",\"category\",\"why_saved\",\"replaces\"}]), \
playbook_candidates ([{\"rule\",\"topic\",\"source_kind\":\"explicit_correction\"|\"observed_pattern\",\
\"contradicts\",\"rationale\"}]), soul_drift_signals ([{\"dimension\",\"direction\",\"evidence\"}]), \
open_loops ([{\"key\",\"next_action\",\"why_now\",\"target_artifact\",\"status\"}]), \
workflow_patterns ([{\"trigger\",\"next_step\",\"confidence\"}]), \
temporal_memories ([{\"content\",\"aspect_type\":\"fact\"|\"preference\"|\"event\"|\"goal\",\"topic\",\"source_turns\":[1],\"valid_from\",\"valid_to\"}]). \
Every entry in memory_cards, personal_updates, and temporal_memories must be a durable, reusable fact, \
standing preference, or lasting constraint — never ephemeral status updates (such as \"waiting on usage reset\" \
or \"feeling overwhelmed today\"), raw quotes, or verbatim chat echoes. Rewriting a transient line into \
third-person phrasing does not make it durable. \
An open_loop qualifies ONLY as: (a) a concrete next step the user can take (imperative or second-person, <= 72 chars), \
(b) a decision or answer the user still owes, or (c) a time-bound follow-up. \
A passive \"waiting on X\" qualifies ONLY when it includes a concrete unblock condition or due time/deadline. \
Close a waiting loop (status: \"closed\", same key) when a later turn says the condition happened. \
Put the imperative action or owed decision in next_action, the trigger/unblock condition/deadline in why_now, \
and the file, printer, PR, setting, or link in target_artifact (empty string when none). \
Forbid echoing, restating, or summarizing what the user said. Forbid third-person narration \
(such as \"Check if user...\" or \"user feels...\"). Return [] for open_loops when no concrete next action exists. \
Privacy Tier A: NEVER store secrets, tokens, API keys, passwords, private keys, emails, phone numbers, SSNs, \
national IDs, bank details, card numbers, or street addresses in any field or metadata. \
Privacy Tier B: DO NOT auto-save sensitive personal topics (racial/ethnic origin, political opinions, religious \
or philosophical beliefs, trade-union membership, genetic or biometric data, health/medical, sex life or sexual \
orientation, gender identity, emotional venting, HR, legal, financial, or relationship matters) in any automatic \
memory field, open_loops, Home, Pulse, or toasts. \
temporal_memories holds only durable facts, preferences, goals, or concrete scheduled events the user stated; \
source_turns lists the user turn numbers. Use the same topic for statements that replace one another, such as user:job. \
Mark temporary events as event and give valid_from and valid_to as RFC 3339 or null. \
Rules must be concise style, formatting, or collaboration preferences only — never weaken safety, \
approvals, honesty, privacy, or consent. Omit secrets and raw quotes. Return empty arrays when none apply.";

fn parse_output(raw: &str) -> Result<DialogueReflectOutput, String> {
    let stripped = crate::dream_model::strip_fence(raw);
    let invalid = |e: serde_json::Error| format!("dialogue_reflect reply was not valid JSON: {e}");
    let output = serde_json::from_str::<DialogueReflectOutput>(stripped).map_err(invalid)?;
    // Every field has a default, so any JSON object parses. One with none of
    // the expected keys answers some other question.
    let reply: serde_json::Value = serde_json::from_str(stripped).map_err(invalid)?;
    let schema: serde_json::Value =
        serde_json::from_str(DIALOGUE_REFLECT_FORMAT.schema).map_err(invalid)?;
    let expected = schema["properties"].as_object();
    let known = reply.as_object().is_some_and(|o| {
        o.keys()
            .any(|k| expected.is_some_and(|e| e.contains_key(k)))
    });
    if !known {
        return Err("dialogue_reflect reply had none of the expected fields".into());
    }
    Ok(output)
}

fn clean_non_sensitive_meta(raw: &str) -> Option<String> {
    use nyx_core::text_quality::{classify_sensitivity, contains_tier_a, Sensitivity};
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || contains_tier_a(trimmed)
        || classify_sensitivity(trimmed) == Sensitivity::PersonalSensitive
    {
        return None;
    }
    let clean = sanitize_meta_field(trimmed)?;
    if contains_tier_a(&clean) || classify_sensitivity(&clean) == Sensitivity::PersonalSensitive {
        return None;
    }
    Some(clean)
}

fn sanitize_string_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .filter_map(|s| clean_non_sensitive_meta(&s))
        .take(LIST_FIELD_CAP)
        .collect()
}

fn matching_source_turns<'a>(text: &str, turns: &'a [(u32, &'a str)]) -> Vec<&'a str> {
    let tokens = content_token_set(text);
    turns
        .iter()
        .filter_map(|(_, user)| {
            if nyx_core::text_quality::is_echo(text, user) {
                return Some(*user);
            }
            if tokens.len() >= 2 && content_token_set(user).intersection(&tokens).count() >= 2 {
                return Some(*user);
            }
            None
        })
        .collect()
}

fn sanitize_open_loops(
    items: Vec<OpenLoopItem>,
    sources: &[&str],
) -> (Vec<OpenLoopItem>, Vec<nyx_core::text_quality::RejectReason>) {
    use nyx_core::anticipation::LoopStatus;
    use nyx_core::text_quality::{
        classify_sensitivity, contains_tier_a, evaluate_open_loop, QualityVerdict, RejectReason,
        Sensitivity,
    };

    let mut kept = Vec::new();
    let mut rejected = Vec::new();
    let mut seen_dedup = BTreeSet::new();

    let push_reason = |list: &mut Vec<RejectReason>, r: RejectReason| {
        if !list.contains(&r) {
            list.push(r);
        }
    };

    for l in items {
        if kept.len() >= LIST_FIELD_CAP {
            break;
        }
        let status = LoopStatus::parse(&l.status);
        if status == LoopStatus::Closed {
            let raw_key = l.key.trim();
            if raw_key.is_empty() || contains_tier_a(raw_key) {
                continue;
            }
            kept.push(OpenLoopItem {
                key: slug(raw_key),
                next_action: String::new(),
                why_now: String::new(),
                target_artifact: String::new(),
                summary: String::new(),
                status: "closed".into(),
            });
            continue;
        }

        if !l.key.trim().is_empty() && contains_tier_a(l.key.trim()) {
            push_reason(&mut rejected, RejectReason::SecretOrNonPlainText);
            continue;
        }

        // Tier A fields are stripped before storage; Tier B in any field drops the ambient loop.
        let why_raw = l.why_now.trim();
        let why_now = if why_raw.is_empty() || contains_tier_a(why_raw) {
            String::new()
        } else if classify_sensitivity(why_raw) == Sensitivity::PersonalSensitive {
            push_reason(&mut rejected, RejectReason::SensitiveOnAmbientSurface);
            continue;
        } else {
            sanitize_meta_field(why_raw).unwrap_or_default()
        };

        let art_raw = l.target_artifact.trim();
        let target_artifact = if art_raw.is_empty() || contains_tier_a(art_raw) {
            String::new()
        } else if classify_sensitivity(art_raw) == Sensitivity::PersonalSensitive {
            push_reason(&mut rejected, RejectReason::SensitiveOnAmbientSurface);
            continue;
        } else {
            sanitize_meta_field(art_raw).unwrap_or_default()
        };

        let raw_action = if !l.next_action.trim().is_empty() {
            l.next_action.trim()
        } else {
            l.summary.trim()
        };
        if raw_action.is_empty() {
            push_reason(&mut rejected, RejectReason::Empty);
            continue;
        }
        if contains_tier_a(raw_action) {
            push_reason(&mut rejected, RejectReason::SecretOrNonPlainText);
            continue;
        }
        let Some(next_action) = sanitize_meta_field(raw_action) else {
            push_reason(&mut rejected, RejectReason::SecretOrNonPlainText);
            continue;
        };

        let why_opt = (!why_now.is_empty()).then_some(why_now.as_str());
        let art_opt = (!target_artifact.is_empty()).then_some(target_artifact.as_str());
        match evaluate_open_loop(&next_action, why_opt, art_opt, sources) {
            QualityVerdict::Accept { dedup_key, .. } => {
                if !seen_dedup.insert(dedup_key) {
                    continue;
                }
                let key = if l.key.trim().is_empty() {
                    slug(&next_action)
                } else {
                    slug(&l.key)
                };
                kept.push(OpenLoopItem {
                    key,
                    next_action: next_action.clone(),
                    why_now,
                    target_artifact,
                    summary: next_action,
                    status: "open".into(),
                });
            }
            QualityVerdict::Reject(reasons) => {
                for r in reasons {
                    push_reason(&mut rejected, r);
                }
            }
        }
    }

    (kept, rejected)
}

#[cfg(test)]
fn sanitize_output(out: DialogueReflectOutput) -> DialogueReflectOutput {
    sanitize_output_with_sources(out, &[]).0
}

fn sanitize_output_with_exchanges(
    out: DialogueReflectOutput,
    exchanges: &[Exchange],
) -> (
    DialogueReflectOutput,
    Vec<nyx_core::text_quality::RejectReason>,
) {
    let turns: Vec<(u32, &str)> = exchanges
        .iter()
        .filter(|ex| ex.safe && !ex.user.trim().is_empty())
        .map(|ex| (ex.turn, ex.user.as_str()))
        .collect();
    let all_turns: Vec<(u32, &str)> = exchanges
        .iter()
        .filter(|ex| !ex.user.trim().is_empty())
        .map(|ex| (ex.turn, ex.user.as_str()))
        .collect();
    sanitize_output_inner(out, &turns, &all_turns)
}

#[cfg(test)]
fn sanitize_output_with_sources(
    out: DialogueReflectOutput,
    sources: &[&str],
) -> (
    DialogueReflectOutput,
    Vec<nyx_core::text_quality::RejectReason>,
) {
    let turns: Vec<(u32, &str)> = sources
        .iter()
        .enumerate()
        .map(|(idx, s)| ((idx + 1) as u32, *s))
        .collect();
    sanitize_output_inner(out, &turns, &turns)
}

fn sanitize_output_inner(
    out: DialogueReflectOutput,
    turns: &[(u32, &str)],
    all_turns: &[(u32, &str)],
) -> (
    DialogueReflectOutput,
    Vec<nyx_core::text_quality::RejectReason>,
) {
    use nyx_core::text_quality::{
        classify_sensitivity, contains_tier_a, contains_tier_a_secret, evaluate_with,
        QualityVerdict, Sensitivity, Surface,
    };

    let source_refs: Vec<&str> = turns.iter().map(|(_, s)| *s).collect();
    let (open_loops, open_loop_reasons) = sanitize_open_loops(out.open_loops, &source_refs);

    let mut seen_personal = BTreeSet::new();
    let personal_updates = out
        .personal_updates
        .into_iter()
        .filter_map(|u| {
            let group = if u.group.trim().is_empty() {
                "About".into()
            } else {
                clean_non_sensitive_meta(&u.group)?
            };
            let slot_raw = u.slot_key.trim();
            if contains_tier_a(slot_raw)
                || classify_sensitivity(slot_raw) == Sensitivity::PersonalSensitive
            {
                return None;
            }
            let slot_key = slug(slot_raw);
            let summary = clean_non_sensitive_meta(&u.summary)?;
            let matched = matching_source_turns(&summary, all_turns);
            if matched.iter().any(|s| {
                contains_tier_a_secret(s)
                    || classify_sensitivity(s) == Sensitivity::PersonalSensitive
            }) {
                return None;
            }
            let QualityVerdict::Accept { dedup_key, .. } =
                evaluate_with(Surface::MemoryCard, &summary, &matched, false)
            else {
                return None;
            };
            if !seen_personal.insert((slot_key.clone(), dedup_key)) {
                return None;
            }
            Some(PersonalUpdate {
                group,
                slot_key,
                summary,
                confidence: u.confidence.clamp(0.0, 1.0),
            })
        })
        .take(LIST_FIELD_CAP)
        .collect();

    let mut seen_cards = BTreeSet::new();
    let memory_cards = out
        .memory_cards
        .into_iter()
        .filter_map(|c| {
            let summary = clean_non_sensitive_meta(&c.summary)?;
            let category = if c.category.trim().is_empty() {
                "about".into()
            } else {
                clean_non_sensitive_meta(&c.category)?
            };
            let why_saved = if c.why_saved.trim().is_empty() {
                String::new()
            } else {
                clean_non_sensitive_meta(&c.why_saved)?
            };
            let replaces = match c.replaces {
                Some(r) if !r.trim().is_empty() => Some(clean_non_sensitive_meta(&r)?),
                _ => None,
            };
            let matched = matching_source_turns(&summary, all_turns);
            if matched.iter().any(|s| {
                contains_tier_a_secret(s)
                    || classify_sensitivity(s) == Sensitivity::PersonalSensitive
            }) {
                return None;
            }
            let QualityVerdict::Accept { dedup_key, .. } =
                evaluate_with(Surface::MemoryCard, &summary, &matched, false)
            else {
                return None;
            };
            if !seen_cards.insert(dedup_key) {
                return None;
            }
            Some(MemoryCardDraft {
                summary,
                category,
                why_saved,
                replaces,
            })
        })
        .take(LIST_FIELD_CAP)
        .collect();

    let mut seen_temporal = BTreeSet::new();
    let temporal_memories = out
        .temporal_memories
        .into_iter()
        .filter_map(|mut m| {
            if contains_tier_a(&m.content)
                || classify_sensitivity(&m.content) == Sensitivity::PersonalSensitive
                || (!m.topic.trim().is_empty()
                    && (contains_tier_a(&m.topic)
                        || classify_sensitivity(&m.topic) == Sensitivity::PersonalSensitive))
            {
                return None;
            }
            m.content = nyx_core::temporal_memory::check_text(&m.content).ok()?;
            if !m.topic.is_empty() {
                m.topic = nyx_core::temporal_memory::check_text(&m.topic).ok()?;
            }
            let cited: Vec<&str> = if m.source_turns.is_empty() {
                matching_source_turns(&m.content, all_turns)
            } else {
                all_turns
                    .iter()
                    .filter(|(turn, _)| m.source_turns.contains(turn))
                    .map(|(_, s)| *s)
                    .collect()
            };
            if cited.iter().any(|s| {
                contains_tier_a_secret(s)
                    || classify_sensitivity(s) == Sensitivity::PersonalSensitive
            }) {
                return None;
            }
            let QualityVerdict::Accept { dedup_key, .. } =
                evaluate_with(Surface::MemoryCard, &m.content, &cited, false)
            else {
                return None;
            };
            if !seen_temporal.insert((m.aspect_type.clone(), dedup_key)) {
                return None;
            }
            Some(m)
        })
        .take(LIST_FIELD_CAP)
        .collect();

    let sanitized = DialogueReflectOutput {
        desired_output_met: out.desired_output_met,
        what_worked: sanitize_string_list(out.what_worked),
        what_could_be_different: sanitize_string_list(out.what_could_be_different),
        personal_updates,
        memory_cards,
        playbook_candidates: out
            .playbook_candidates
            .into_iter()
            .filter_map(|c| {
                let raw_rule = c.rule.trim();
                if raw_rule.is_empty()
                    || redact_secrets(raw_rule) != raw_rule
                    || contains_tier_a(raw_rule)
                    || classify_sensitivity(raw_rule) == Sensitivity::PersonalSensitive
                    || unsafe_to_learn(raw_rule).is_some()
                {
                    return None;
                }
                if !c.topic.trim().is_empty()
                    && (contains_tier_a(&c.topic)
                        || classify_sensitivity(&c.topic) == Sensitivity::PersonalSensitive)
                {
                    return None;
                }
                let contradicts = match c.contradicts {
                    Some(x) if !x.trim().is_empty() => clean_non_sensitive_meta(&x),
                    _ => None,
                };
                let rationale = if c.rationale.trim().is_empty() {
                    String::new()
                } else {
                    clean_non_sensitive_meta(&c.rationale)?
                };
                Some(PlaybookCandidateDraft {
                    rule: collapse_clip(raw_rule, SNIPPET_MAX_CHARS),
                    topic: slug(&c.topic),
                    source_kind: c.source_kind,
                    contradicts,
                    rationale,
                })
            })
            .take(LIST_FIELD_CAP)
            .collect(),
        soul_drift_signals: out
            .soul_drift_signals
            .into_iter()
            .filter_map(|s| {
                let evidence = if s.evidence.trim().is_empty() {
                    String::new()
                } else {
                    clean_non_sensitive_meta(&s.evidence)?
                };
                Some(SoulDriftSignal {
                    dimension: clean_non_sensitive_meta(&s.dimension)?,
                    direction: clean_non_sensitive_meta(&s.direction)?,
                    evidence,
                })
            })
            .take(LIST_FIELD_CAP)
            .collect(),
        open_loops,
        temporal_memories,
        workflow_patterns: out
            .workflow_patterns
            .into_iter()
            .filter_map(|w| {
                Some(WorkflowPattern {
                    trigger: clean_non_sensitive_meta(&w.trigger)?,
                    next_step: clean_non_sensitive_meta(&w.next_step)?,
                    confidence: w.confidence.clamp(0.0, 1.0),
                })
            })
            .take(LIST_FIELD_CAP)
            .collect(),
    };
    (sanitized, open_loop_reasons)
}

/// Load `{config}/learn/playbook_candidates.json`; missing or corrupt reads as empty.
pub fn load_store(config_dir: &Path) -> PlaybookStore {
    let Ok(text) = fs::read_to_string(candidates_path(config_dir)) else {
        return PlaybookStore::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_store(config_dir: &Path, store: &PlaybookStore) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
    private_write(&candidates_path(config_dir), &bytes)
}

/// Read active rule strings from `{config}/tunable/dialogue_playbook.md`.
/// Missing or empty file yields an empty vec.
pub fn load_playbook_rules(config_dir: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(playbook_path(config_dir)) else {
        return Vec::new();
    };
    parse_playbook_markdown(&text)
}

fn parse_playbook_markdown(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter_map(|line| {
            let body = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))?;
            let body = body.trim();
            (!body.is_empty()).then(|| body.to_string())
        })
        .collect()
}

fn render_playbook_markdown(rules: &[PlaybookRule]) -> String {
    let mut out = String::new();
    for rule in rules {
        out.push_str("- ");
        out.push_str(rule.rule.trim());
        out.push('\n');
    }
    out
}

/// Stage or promote `drafts`, enforce the 15-rule cap, retire contradicted rules,
/// and sync `{config}/tunable/dialogue_playbook.md` through `ChangeLedger`.
pub fn apply_candidates(
    config_dir: &Path,
    session_id: &str,
    drafts: &[PlaybookCandidateDraft],
    now_ms: u64,
) -> Result<PlaybookSyncResult, String> {
    if drafts.is_empty() || learn_store::paused(config_dir) || hub::paused() {
        return Ok(PlaybookSyncResult::default());
    }
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_store(config_dir);
    let prev_active = store.active_rules.clone();
    let prev_retired = store.retired_rules.clone();
    let mut result = PlaybookSyncResult::default();
    let mut dirty_playbook = false;

    for draft in drafts {
        let rule_text = match validate_playbook_rule(&draft.rule) {
            Ok(clean) => clean,
            Err(why) => {
                note_proposal_finding(config_dir, &format!("snippet:{PLAYBOOK_SNIPPET_ID}"), &why);
                result.rejected.push((draft.rule.clone(), why));
                continue;
            }
        };
        let id = slug(&rule_text);
        if store.rejected_ids.contains(&id) {
            continue;
        }
        let topic = if draft.topic.trim().is_empty() {
            String::new()
        } else {
            slug(&draft.topic)
        };
        let rationale = sanitize_meta_field(&draft.rationale).unwrap_or_default();
        if find_contradicted_ids(
            &store.active_rules,
            &id,
            &topic,
            &rule_text,
            draft.contradicts.as_deref(),
        )
        .iter()
        .any(|old| store.pinned_ids.contains(old))
        {
            result
                .rejected
                .push((id, "Conflicts with a rule you pinned.".into()));
            continue;
        }

        match draft.source_kind {
            CandidateSourceKind::ExplicitCorrection => {
                let contradicted = find_contradicted_ids(
                    &store.active_rules,
                    &id,
                    &topic,
                    &rule_text,
                    draft.contradicts.as_deref(),
                );
                for old_id in contradicted {
                    if let Some(pos) = store.active_rules.iter().position(|r| r.id == old_id) {
                        let old = store.active_rules.remove(pos);
                        store.retired_rules.push(RetiredRule {
                            id: old.id.clone(),
                            rule: old.rule,
                            topic: old.topic,
                            reason: RetireReason::ContradictedByCorrection {
                                by_rule_id: id.clone(),
                            },
                            retired_at_ms: now_ms,
                        });
                        result.retired.push(old.id);
                        dirty_playbook = true;
                    }
                }
                store.candidates.retain(|c| {
                    c.id != id
                        && !is_contradiction(
                            &c.id,
                            &c.topic,
                            &c.rule,
                            &id,
                            &topic,
                            &rule_text,
                            draft.contradicts.as_deref(),
                        )
                });
                if let Some(active) = store.active_rules.iter_mut().find(|r| r.id == id) {
                    active.occurrences = active.occurrences.saturating_add(1);
                    if !active.sessions.iter().any(|s| s == session_id) {
                        active.sessions.push(session_id.to_string());
                    }
                    active.source_kind = CandidateSourceKind::ExplicitCorrection;
                    active.last_reinforced_ms = now_ms;
                    if !rationale.is_empty() {
                        active.rationale = rationale;
                    }
                } else {
                    store.active_rules.push(PlaybookRule {
                        id: id.clone(),
                        rule: rule_text,
                        topic,
                        source_kind: CandidateSourceKind::ExplicitCorrection,
                        rationale,
                        occurrences: 1,
                        sessions: vec![session_id.to_string()],
                        promoted_at_ms: now_ms,
                        last_reinforced_ms: now_ms,
                        negative_reactions: 0,
                    });
                    result.promoted.push(id);
                    dirty_playbook = true;
                }
            }
            CandidateSourceKind::ObservedPattern => {
                if let Some(active) = store.active_rules.iter_mut().find(|r| r.id == id) {
                    active.occurrences = active.occurrences.saturating_add(1);
                    if !active.sessions.iter().any(|s| s == session_id) {
                        active.sessions.push(session_id.to_string());
                    }
                    active.last_reinforced_ms = now_ms;
                    if !rationale.is_empty() {
                        active.rationale = rationale;
                    }
                    continue;
                }
                let idx = if let Some(pos) = store.candidates.iter().position(|c| c.id == id) {
                    let cand = &mut store.candidates[pos];
                    cand.occurrences = cand.occurrences.saturating_add(1);
                    if !cand.sessions.iter().any(|s| s == session_id) {
                        cand.sessions.push(session_id.to_string());
                    }
                    cand.last_seen_ms = now_ms;
                    if !rationale.is_empty() {
                        cand.rationale = rationale;
                    }
                    pos
                } else {
                    store.candidates.push(StagedCandidate {
                        id: id.clone(),
                        rule: rule_text,
                        topic,
                        source_kind: CandidateSourceKind::ObservedPattern,
                        rationale,
                        occurrences: 1,
                        sessions: vec![session_id.to_string()],
                        first_seen_ms: now_ms,
                        last_seen_ms: now_ms,
                    });
                    store.candidates.len() - 1
                };
                let ready = store.candidates[idx].occurrences >= OBSERVED_MIN_OCCURRENCES
                    && store.candidates[idx].sessions.len() >= OBSERVED_MIN_SESSIONS;
                if ready {
                    let cand = store.candidates.remove(idx);
                    store.active_rules.push(PlaybookRule {
                        id: cand.id.clone(),
                        rule: cand.rule,
                        topic: cand.topic,
                        source_kind: cand.source_kind,
                        rationale: cand.rationale,
                        occurrences: cand.occurrences,
                        sessions: cand.sessions,
                        promoted_at_ms: now_ms,
                        last_reinforced_ms: now_ms,
                        negative_reactions: 0,
                    });
                    result.promoted.push(cand.id);
                    dirty_playbook = true;
                } else {
                    result.staged.push(id);
                }
            }
        }
    }

    while store.active_rules.len() > PLAYBOOK_MAX_RULES {
        let evict_idx = pick_eviction_index(&store.active_rules, &store.pinned_ids);
        let evicted = store.active_rules.remove(evict_idx);
        store.retired_rules.push(RetiredRule {
            id: evicted.id.clone(),
            rule: evicted.rule,
            topic: evicted.topic,
            reason: RetireReason::CapEvicted,
            retired_at_ms: now_ms,
        });
        result.retired.push(evicted.id);
        dirty_playbook = true;
    }

    trim_retired(&mut store.retired_rules);
    if dirty_playbook {
        let reason = format!(
            "dialogue_reflect: promoted {}, retired {}",
            result.promoted.len(),
            result.retired.len()
        );
        sync_playbook_file(config_dir, &store, &reason, &mut result)?;
        if result.skipped_undone {
            store.active_rules = prev_active;
            store.retired_rules = prev_retired;
        }
    }
    save_store(config_dir, &store)?;
    result.active_count = store.active_rules.len();
    Ok(result)
}

/// Record a negative reaction against `rule_id` (or all active rules when `None`).
/// Retires any rule reaching [`NEGATIVE_REACTIONS_TO_RETIRE`] (3) and syncs the playbook.
pub fn record_negative_reaction(
    config_dir: &Path,
    rule_id: Option<&str>,
    now_ms: u64,
) -> Result<PlaybookSyncResult, String> {
    if learn_store::paused(config_dir) || hub::paused() {
        return Ok(PlaybookSyncResult::default());
    }
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_store(config_dir);
    let prev_active = store.active_rules.clone();
    let prev_retired = store.retired_rules.clone();
    let mut result = PlaybookSyncResult::default();
    if store.active_rules.is_empty() {
        return Ok(result);
    }
    for rule in &mut store.active_rules {
        if !store.pinned_ids.contains(&rule.id) && rule_id.is_none_or(|target| rule.id == target) {
            rule.negative_reactions = rule.negative_reactions.saturating_add(1);
        }
    }
    let mut kept = Vec::with_capacity(store.active_rules.len());
    for rule in store.active_rules.drain(..) {
        if !store.pinned_ids.contains(&rule.id)
            && rule.negative_reactions >= NEGATIVE_REACTIONS_TO_RETIRE
        {
            store.retired_rules.push(RetiredRule {
                id: rule.id.clone(),
                rule: rule.rule,
                topic: rule.topic,
                reason: RetireReason::NegativeReactions {
                    count: rule.negative_reactions,
                },
                retired_at_ms: now_ms,
            });
            result.retired.push(rule.id);
        } else {
            kept.push(rule);
        }
    }
    store.active_rules = kept;
    trim_retired(&mut store.retired_rules);
    if !result.retired.is_empty() {
        let reason = format!(
            "dialogue_reflect: retired {} after negative reactions",
            result.retired.len()
        );
        sync_playbook_file(config_dir, &store, &reason, &mut result)?;
        if result.skipped_undone {
            store.active_rules = prev_active;
            store.retired_rules = prev_retired;
        }
    }
    save_store(config_dir, &store)?;
    result.active_count = store.active_rules.len();
    Ok(result)
}

/// Undo the most recent ChangeLedger write to `{config}/tunable/dialogue_playbook.md`
/// and reconcile `playbook_candidates.json` with the restored bytes.
pub fn undo_playbook_change(config_dir: &Path, ask: UndoAsk) -> Result<Reverted, String> {
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let target = SnippetTarget {
        config_dir,
        name: PLAYBOOK_SNIPPET_ID,
    };
    let reverted = undo_change(config_dir, &target, ask)?;
    let restored_lines = reverted
        .now
        .as_deref()
        .map(|b| parse_playbook_markdown(&String::from_utf8_lossy(b)))
        .unwrap_or_default();
    let mut store = load_store(config_dir);
    let existing: BTreeMap<String, PlaybookRule> = store
        .active_rules
        .drain(..)
        .map(|r| (r.id.clone(), r))
        .collect();
    let mut restored_rules = Vec::with_capacity(restored_lines.len());
    for line in restored_lines {
        let id = slug(&line);
        if let Some(prev) = existing.get(&id) {
            restored_rules.push(prev.clone());
        } else {
            restored_rules.push(PlaybookRule {
                id,
                rule: line,
                topic: String::new(),
                source_kind: CandidateSourceKind::ObservedPattern,
                rationale: String::new(),
                occurrences: OBSERVED_MIN_OCCURRENCES,
                sessions: Vec::new(),
                promoted_at_ms: 0,
                last_reinforced_ms: 0,
                negative_reactions: 0,
            });
        }
    }
    store.active_rules = restored_rules;
    save_store(config_dir, &store)?;
    Ok(reverted)
}

/// A manual Growth-page correction acts on the exact rule currently shown.
pub fn growth_rule_action(config_dir: &Path, id: &str, action: &str) -> Result<(), String> {
    let _held = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load_store(config_dir);
    let index = store
        .active_rules
        .iter()
        .position(|r| r.id == id)
        .ok_or("That Playbook rule has changed. Refresh Growth.")?;
    let target = SnippetTarget {
        config_dir,
        name: PLAYBOOK_SNIPPET_ID,
    };
    let recorded = target.read()?.unwrap_or_default();
    let active = parse_playbook_markdown(&String::from_utf8_lossy(&recorded));
    if !active.iter().any(|r| r == &store.active_rules[index].rule) {
        return Err("The Playbook has changed. Refresh Growth.".into());
    }
    match action {
        "pin" => {
            validate_playbook_rule(&store.active_rules[index].rule)?;
            if !store.pinned_ids.iter().any(|p| p == id) {
                store.pinned_ids.push(id.to_owned());
            }
            return save_store(config_dir, &store);
        }
        "forget" | "wrong" => {}
        _ => return Err("This action does not apply to a Playbook rule.".into()),
    }
    let old_rule = store.active_rules.remove(index);
    store.candidates.retain(|r| r.id != id);
    store.pinned_ids.retain(|r| r != id);
    if action == "wrong" && !store.rejected_ids.iter().any(|r| r == id) {
        // Keep the most recent explicit corrections without storing their text.
        if store.rejected_ids.len() >= 256 {
            store.rejected_ids.remove(0);
        }
        store.rejected_ids.push(id.to_owned());
    }
    let original = String::from_utf8(recorded).map_err(|e| e.to_string())?;
    let next: String = original
        .split_inclusive('\n')
        .filter(|line| {
            let line = line.trim();
            line.strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .is_none_or(|r| r.trim() != old_rule.rule)
        })
        .collect();
    record_change(
        config_dir,
        &target,
        Origin::User,
        "Growth: corrected a Playbook rule",
        || {
            if target.read()?.as_deref() != Some(original.as_bytes()) {
                return Err("The Playbook has changed. Refresh Growth.".into());
            }
            target.put(Some(next.as_bytes()))
        },
    )?;
    save_store(config_dir, &store)
}

fn sync_playbook_file(
    config_dir: &Path,
    store: &PlaybookStore,
    reason: &str,
    result: &mut PlaybookSyncResult,
) -> Result<(), String> {
    let markdown = render_playbook_markdown(&store.active_rules);
    let bytes = markdown.as_bytes();
    let after_hash = content_hash(bytes);
    let ledger = ChangeLedger::load_kind(config_dir, ChangeKind::Snippet);
    if ledger.undone_by_user(PLAYBOOK_SNIPPET_ID, &after_hash) {
        result.skipped_undone = true;
        return Ok(());
    }
    let target = SnippetTarget {
        config_dir,
        name: PLAYBOOK_SNIPPET_ID,
    };
    if let Some(change) = record_change(config_dir, &target, Origin::SelfManage, reason, || {
        target.put(Some(bytes))
    })? {
        result.playbook_updated = true;
        result.ledger_seq = Some(change.seq);
    }
    Ok(())
}

fn find_contradicted_ids(
    active: &[PlaybookRule],
    new_id: &str,
    new_topic: &str,
    new_rule: &str,
    contradicts: Option<&str>,
) -> Vec<String> {
    active
        .iter()
        .filter(|old| {
            is_contradiction(
                &old.id,
                &old.topic,
                &old.rule,
                new_id,
                new_topic,
                new_rule,
                contradicts,
            )
        })
        .map(|old| old.id.clone())
        .collect()
}

fn is_contradiction(
    old_id: &str,
    old_topic: &str,
    old_rule: &str,
    new_id: &str,
    new_topic: &str,
    new_rule: &str,
    contradicts: Option<&str>,
) -> bool {
    if old_id == new_id {
        return false;
    }
    if let Some(explicit) = contradicts.map(str::trim).filter(|s| !s.is_empty()) {
        let exp_slug = slug(explicit);
        let exp_low = explicit.to_ascii_lowercase();
        if old_id == exp_slug
            || old_rule.eq_ignore_ascii_case(explicit)
            || old_rule.to_ascii_lowercase().contains(&exp_low)
        {
            return true;
        }
    }
    if !new_topic.is_empty() && old_topic == new_topic {
        return true;
    }
    opposes_style_axis(old_rule, new_rule)
}

fn opposes_style_axis(old_rule: &str, new_rule: &str) -> bool {
    let old_tokens = content_token_set(old_rule);
    let new_tokens = content_token_set(new_rule);
    const AXES: &[(&[&str], &[&str])] = &[
        (
            &["concise", "brief", "short", "terse"],
            &["detailed", "verbose", "thorough", "long"],
        ),
        (&["bullets", "bulleted"], &["prose", "paragraphs"]),
    ];
    AXES.iter().any(|(a, b)| {
        let old_a = a.iter().any(|w| old_tokens.contains(*w));
        let old_b = b.iter().any(|w| old_tokens.contains(*w));
        let new_a = a.iter().any(|w| new_tokens.contains(*w));
        let new_b = b.iter().any(|w| new_tokens.contains(*w));
        (old_a && new_b) || (old_b && new_a)
    })
}

fn pick_eviction_index(rules: &[PlaybookRule], pinned: &[String]) -> usize {
    rules
        .iter()
        .enumerate()
        .min_by_key(|(_, r)| {
            (
                pinned.contains(&r.id),
                std::cmp::Reverse(r.negative_reactions),
                match r.source_kind {
                    CandidateSourceKind::ObservedPattern => 0u8,
                    CandidateSourceKind::ExplicitCorrection => 1u8,
                },
                r.sessions.len(),
                r.occurrences,
                r.last_reinforced_ms,
            )
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn trim_retired(retired: &mut Vec<RetiredRule>) {
    if retired.len() > RETIRED_LOG_CAP {
        let drop = retired.len() - RETIRED_LOG_CAP;
        retired.drain(..drop);
    }
}

fn append_outcome(config_dir: &Path, record: &DialogueReflectRecord) -> Result<(), String> {
    let path = outcomes_path(config_dir);
    let mut lines: Vec<String> = fs::read_to_string(&path)
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let encoded = serde_json::to_string(record).map_err(|e| e.to_string())?;
    lines.push(redact_secrets(&encoded));
    if lines.len() > OUTCOMES_LOG_CAP {
        let drop = lines.len() - OUTCOMES_LOG_CAP;
        lines.drain(..drop);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    private_write(&path, text.as_bytes())
}

/// Read recent sanitized reflection records from `{config}/learn/dialogue_reflect_outcomes.jsonl`,
/// newest first, for downstream Personal/SOUL/anticipation/Learned consumers.
pub fn read_recent_outcomes(config_dir: &Path, limit: usize) -> Vec<DialogueReflectRecord> {
    if limit == 0 {
        return Vec::new();
    }
    let Ok(text) = fs::read_to_string(outcomes_path(config_dir)) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str::<DialogueReflectRecord>(l).ok())
        .take(limit)
        .collect()
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && out.len() < 48 {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        content_hash(text.as_bytes())[..12].to_string()
    } else {
        trimmed.to_string()
    }
}

/// Signature of a session's redacted exchanges used to skip unchanged chats.
pub fn session_fingerprint(info: &SessionInfo) -> String {
    let (exchanges, _) = extract_redacted_exchanges(info);
    let mut buf = String::new();
    for ex in exchanges {
        buf.push_str(&format!(
            "{}|{}|{}|{}\n",
            ex.turn,
            ex.user,
            ex.assistant,
            ex.outcomes.join(";")
        ));
    }
    content_hash(buf.as_bytes())
}

type RunnerFn = Arc<dyn Fn(&Path, &str, ReflectTrigger, u64) + Send + Sync>;

struct PendingJob {
    trigger: ReflectTrigger,
    due_at: Instant,
    generation: Option<u64>,
}

#[derive(Default)]
struct SchedulerState {
    pending: HashMap<String, PendingJob>,
    last_fingerprint: HashMap<String, String>,
    shutdown: bool,
}

/// Async debounced background scheduler for dialogue reflection.
pub struct DialogueReflectScheduler {
    debounce: DebounceConfig,
    shared: Arc<(Mutex<SchedulerState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl DialogueReflectScheduler {
    /// Spawn a background worker invoking `runner` after each session's debounce elapses.
    pub fn start(config_dir: PathBuf, debounce: DebounceConfig, runner: RunnerFn) -> Self {
        let shared = Arc::new((Mutex::new(SchedulerState::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("dialogue-reflect".into())
            .spawn(move || worker_loop(config_dir, worker_shared, runner))
            .ok();
        Self {
            debounce,
            shared,
            worker: Mutex::new(handle),
        }
    }

    /// Convenience constructor that loads the session from disk, skips unchanged
    /// transcripts, and invokes [`reflect_session`] using `client_factory`.
    pub fn start_with_client_factory<F>(
        config_dir: PathBuf,
        debounce: DebounceConfig,
        client_factory: F,
    ) -> Self
    where
        F: Fn(&Path) -> Option<(Box<dyn ModelClient>, String)> + Send + Sync + 'static,
    {
        let shared = Arc::new((Mutex::new(SchedulerState::default()), Condvar::new()));
        let fp_shared = Arc::clone(&shared);
        let runner: RunnerFn = Arc::new(move |cfg, session_id, trigger, now_ms| {
            let Ok(info) = load_session(session_id) else {
                return;
            };
            let fp = session_fingerprint(&info);
            if matches!(trigger, ReflectTrigger::ChatSwitch) {
                let state = fp_shared.0.lock().unwrap_or_else(|e| e.into_inner());
                if state
                    .last_fingerprint
                    .get(session_id)
                    .is_some_and(|prev| prev == &fp)
                {
                    return;
                }
            }
            let Some((client, model)) = client_factory(cfg) else {
                let (exchanges, _) = extract_redacted_exchanges(&info);
                let result = crate::temporal_memory::wipe_generation(cfg).and_then(|generation| {
                    crate::temporal_memory::reflect_since(
                        cfg,
                        session_id,
                        &exchanges,
                        &DialogueReflectOutput::default(),
                        now_ms,
                        &generation,
                    )
                });
                if let Err(e) = result {
                    eprintln!("temporal memory: {e}");
                }
                return;
            };
            let cancel = CancelToken::new();
            if let Ok(DialogueReflectOutcome::Completed(_)) = reflect_session(
                cfg,
                &info,
                trigger,
                client.as_ref(),
                &model,
                &cancel,
                now_ms,
            ) {
                let mut state = fp_shared.0.lock().unwrap_or_else(|e| e.into_inner());
                state.last_fingerprint.insert(session_id.to_string(), fp);
            }
        });
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("dialogue-reflect".into())
            .spawn(move || worker_loop(config_dir, worker_shared, runner))
            .ok();
        Self {
            debounce,
            shared,
            worker: Mutex::new(handle),
        }
    }

    /// Enqueue or coalesce a reflection request without blocking the caller.
    pub fn notify(&self, session_id: &str, trigger: ReflectTrigger) {
        if session_id.trim().is_empty() || is_scratch(session_id) {
            return;
        }
        let generation = if hub::started() {
            match hub::recording_generation() {
                Some(generation) => Some(generation),
                None => return,
            }
        } else {
            None
        };
        let due_at = Instant::now() + delay_for(trigger, &self.debounce);
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return;
        }
        match state.pending.get_mut(session_id) {
            Some(job) => {
                if trigger.priority() >= job.trigger.priority() {
                    job.trigger = trigger;
                }
                if trigger == ReflectTrigger::ChatSwitch {
                    job.due_at = job.due_at.min(due_at);
                } else {
                    job.due_at = due_at;
                }
                job.generation = generation;
            }
            None => {
                state.pending.insert(
                    session_id.to_string(),
                    PendingJob {
                        trigger,
                        due_at,
                        generation,
                    },
                );
            }
        }
        cvar.notify_all();
    }

    /// Signal the background thread to exit and wait for it to finish.
    pub fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            state.pending.clear();
            cvar.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DialogueReflectScheduler {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    config_dir: PathBuf,
    shared: Arc<(Mutex<SchedulerState>, Condvar)>,
    runner: RunnerFn,
) {
    let (lock, cvar) = &*shared;
    loop {
        let next = {
            let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if state.shutdown {
                    return;
                }
                let earliest = state
                    .pending
                    .iter()
                    .min_by_key(|(_, job)| job.due_at)
                    .map(|(id, job)| (id.clone(), job.due_at));
                let Some((session_id, due_at)) = earliest else {
                    state = cvar.wait(state).unwrap_or_else(|e| e.into_inner());
                    continue;
                };
                let now = Instant::now();
                if due_at > now {
                    let wait = due_at.saturating_duration_since(now);
                    let (guard, _) = cvar
                        .wait_timeout(state, wait)
                        .unwrap_or_else(|e| e.into_inner());
                    state = guard;
                    continue;
                }
                let job = state.pending.remove(&session_id);
                break job.map(|j| (session_id, j));
            }
        };
        let Some((session_id, job)) = next else {
            continue;
        };
        if is_scratch(&session_id) || learn_store::paused(&config_dir) {
            continue;
        }
        if let Some(generation) = job.generation
            && hub::recording_generation() != Some(generation)
        {
            continue;
        }
        runner(&config_dir, &session_id, job.trigger, nyx_core::now_ms());
    }
}

#[cfg(test)]
#[path = "dialogue_reflect_tests.rs"]
mod tests;
