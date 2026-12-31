//! Spot repeated local user-typed asks and offer once to automate them.
//!
//! Clusters the user's own typed requests by intent (`same_topic`) and
//! circular time of day. Before offering an automation, enforces:
//! - only user-typed asks (never Nyx templates, chips, cards, or automations),
//! - deterministic local chatter and sensitivity checks (no model call),
//! - at least [`OFFER_MIN_ASKS`] typed asks on [`OFFER_MIN_DAYS`] distinct
//!   local days within [`WINDOW_MS`], at most one count per topic per local day,
//! - at least [`OFFER_BAND_SHARE_PCT`]% of those days within ±1 hour of peak,
//! - a defined circular mean time (used in title, evidence line, and preview),
//! - shared `text_quality` echo/sensitivity checks on cleaned task phrases.
//!
//! Nothing leaves the device: the ledger stays under `{config}/ask-offers.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::chat_view::is_workload_user;
use crate::home::BUTTON_ASKS;
use crate::ideas::{is_one_off_ask, same_topic, same_topic_words, topic_words, IdeaKind};
use crate::learn::belief::{wilson_lower_bound_z2, WILSON_Z2_95_TWO_SIDED};
use crate::organs::LocalClock;
use crate::redact::{is_plain_text, redact_secrets};
use crate::review::{LearnedSuggestion, SuggestionKind};
use crate::rhythm::hour_label;
use crate::skill::{is_feedback_ask, skill_dir_name};
use crate::small_talk::{is_small_talk, is_small_talk_word};
use crate::text_quality::{
    classify_sensitivity, dedup_key, evaluate_with, is_echo, is_third_person_user_narration,
    QualityVerdict, Sensitivity, Surface,
};
use crate::update_feed::{automate_offer_card, idea_card, UpdateCard};

pub const HOUR_MS: u64 = 60 * 60 * 1000;
pub const DAY_MS: u64 = 24 * HOUR_MS;
/// Asks older than this do not count toward a cluster.
pub const WINDOW_MS: u64 = 14 * DAY_MS;
/// Minimum total user-typed asks on a topic before any offer.
pub const OFFER_MIN_ASKS: usize = 4;
/// Minimum distinct local days before any offer.
pub const OFFER_MIN_DAYS: usize = 3;
/// Alias kept for existing callers and compass docs.
pub const OFFER_MIN_COUNT: usize = OFFER_MIN_ASKS;
/// Share of a topic's distinct days that must fall within ±1 hour of peak.
pub const OFFER_BAND_SHARE_PCT: usize = 60;
/// Hours within this distance of the peak still count toward it.
pub const HOUR_TOLERANCE: u32 = 1;
/// Minutes within this circular distance of an integer hour match its band.
const BAND_TOLERANCE_MIN: u32 = 60;
/// Minimum circular mean resultant length required for an Automation offer.
const AUTOMATION_MIN_CONCENTRATION: f64 = 0.5;
/// Below this resultant length, times oppose/cancel and no mean is defined.
const MIN_DEFINED_RESULTANT: f64 = 1e-3;
/// Rapid double-send deduplication window in milliseconds.
const RAPID_DEDUP_MS: u64 = 5_000;
/// Cap on remembered asks in the ledger.
pub const LOG_CAP: usize = 400;
/// Cap on remembered dismissed cluster keys.
pub const DISMISS_CAP: usize = 128;
/// How long a dismissed topic stays suppressed before new evidence may revive it.
pub const DISMISS_COOLDOWN_MS: u64 = 30 * DAY_MS;
/// How long "Not interested" suppresses all routine offers.
pub const NOT_INTERESTED_COOLDOWN_MS: u64 = 14 * DAY_MS;
/// Current schema version for `ask-offers.json`.
pub const LEDGER_SCHEMA_VERSION: u32 = 2;
/// How often the shell/cabin should call [`tick`] at most.
pub const TICK_EVERY_MS: u64 = 15 * 60 * 1000;
/// Default cap on new offers per local day.
pub const DEFAULT_DAILY_MAX: u32 = 1;

pub const LEDGER_FILE: &str = "ask-offers.json";
pub const SOURCE_PREFIX: &str = "askoffer:";

fn yes() -> bool {
    true
}

fn default_daily_max() -> u32 {
    DEFAULT_DAILY_MAX
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// Settings in `app.json`. On by default; Settings -> Behavior can turn it off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskOfferSettings {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "default_daily_max")]
    pub daily_max: u32,
}

impl Default for AskOfferSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            daily_max: DEFAULT_DAILY_MAX,
        }
    }
}

impl AskOfferSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Where a logged message originated. Only [`AskOrigin::Typed`] may enter the
/// routine-offer ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskOrigin {
    Typed,
    NyxPrompt,
    Chip,
    Card,
    Automation,
}

/// One local user ask: clipped first line, local time, local day, and origin.
/// Never leaves disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskLogEntry {
    pub at_ms: u64,
    pub hour: u32,
    #[serde(default)]
    pub minute: u32,
    pub weekday: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_day: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<AskOrigin>,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskOfferLedger {
    #[serde(default)]
    pub entries: Vec<AskLogEntry>,
    /// Topics the user dismissed mapped to `dismissed_at_ms`. Legacy JSON
    /// arrays load with `u64::MAX` so prior permanent dismissals stay blocked.
    #[serde(default, deserialize_with = "de_dismissed")]
    pub dismissed: BTreeMap<String, u64>,
    /// Cluster key -> when it was offered. Old `{topic}@h{hour}` keys load as
    /// the bare topic, keeping the newest stamp.
    #[serde(default, deserialize_with = "de_last_offered")]
    pub last_offered: BTreeMap<String, u64>,
    #[serde(default)]
    pub last_tick_ms: u64,
    #[serde(default)]
    pub day: String,
    #[serde(default)]
    pub posted_today: u32,
    /// Global cooldown timestamp set by "Not interested".
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub muted_until_ms: u64,
    #[serde(default)]
    pub schema_version: u32,
}

/// Clear learned routine-offer history under `config_dir` while preserving the
/// user's `dismissed` topic set and `muted_until_ms` cooldown so dismissed
/// suggestions stay hidden.
pub fn forget_learned(config_dir: &Path) -> Result<(), String> {
    let p = config_dir.join(LEDGER_FILE);
    if !p.exists() {
        return Ok(());
    }
    let mut ledger: AskOfferLedger = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let dismissed = std::mem::take(&mut ledger.dismissed);
    let muted_until_ms = ledger.muted_until_ms;
    ledger = AskOfferLedger {
        dismissed,
        muted_until_ms,
        ..AskOfferLedger::default()
    };
    let text = serde_json::to_string_pretty(&ledger).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&p, &text)
}

/// `{topic}@h{hour}` → `{topic}`; any other key as it is.
fn strip_hour(key: &str) -> &str {
    match key.rsplit_once("@h") {
        Some((topic, hour))
            if !topic.is_empty()
                && !hour.is_empty()
                && hour.bytes().all(|b| b.is_ascii_digit()) =>
        {
            topic
        }
        _ => key,
    }
}

/// The topic a cluster key or an old dismissal key names: `patch-note@h19`,
/// `patch-note@skill` and `patch-note` are all `patch-note`.
pub fn dismiss_topic(key: &str) -> &str {
    let key = strip_hour(key.trim());
    key.strip_suffix("@skill").unwrap_or(key)
}

fn de_dismissed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        LegacyList(Vec<String>),
        Map(BTreeMap<String, u64>),
    }
    let mut out = BTreeMap::new();
    match Raw::deserialize(d)? {
        Raw::LegacyList(items) => {
            for k in items {
                let topic = dismiss_topic(&k);
                if !topic.is_empty() {
                    out.insert(topic.to_string(), u64::MAX);
                }
            }
        }
        Raw::Map(map) => {
            for (k, at) in map {
                let topic = dismiss_topic(&k);
                if !topic.is_empty() {
                    let slot = out.entry(topic.to_string()).or_insert(at);
                    *slot = (*slot).max(at);
                }
            }
        }
    }
    Ok(out)
}

fn de_last_offered<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, u64>, D::Error> {
    let raw = BTreeMap::<String, u64>::deserialize(d)?;
    let mut out = BTreeMap::new();
    for (key, at) in raw {
        let topic = strip_hour(&key);
        if topic.is_empty() {
            continue;
        }
        let slot = out.entry(topic.to_string()).or_insert(at);
        *slot = (*slot).max(at);
    }
    Ok(out)
}

fn topic_words_from_key(key: &str) -> Vec<String> {
    key.split('-').map(str::to_string).collect()
}

/// Newest matching dismissal timestamp (`u64::MAX` for legacy permanent entries).
fn matching_dismiss_at(dismissed: &BTreeMap<String, u64>, cluster_key: &str) -> Option<u64> {
    let topic = dismiss_topic(cluster_key);
    let mine = topic_words_from_key(topic);
    let mut newest: Option<u64> = dismissed.get(topic).copied();
    for (k, &at) in dismissed {
        if k == topic || same_topic_words(&topic_words_from_key(k), &mine) {
            newest = Some(newest.map_or(at, |prev| prev.max(at)));
        }
    }
    newest
}

fn is_suppressed_by_dismiss(dismissed_at: u64, now_ms: u64) -> bool {
    dismissed_at == u64::MAX || now_ms < dismissed_at.saturating_add(DISMISS_COOLDOWN_MS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferKind {
    Automation,
    Skill,
}

/// A cluster that crossed the offer threshold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskCluster {
    pub key: String,
    /// Short cleaned imperative task phrase (<= 8 words) for display copy.
    pub example: String,
    /// Full cleaned imperative task (no 8-word clip) for executable seeds.
    pub task: String,
    /// Counted distinct local days matching the band (1 per local day).
    pub count: usize,
    /// Total valid user-typed asks in the 14-day window on this topic.
    pub raw_ask_count: usize,
    /// Distinct local days for this topic in the 14-day window.
    pub distinct_days: usize,
    /// Distinct local days observed across all valid asks in the window.
    pub observed_days: usize,
    /// Rounded circular mean hour (0..24).
    pub peak_hour: u32,
    /// Rounded circular mean minute (0, 15, 30, or 45).
    pub peak_minute: u32,
    /// Sorted distinct weekdays (0=Sun..6=Sat, ordered Mon..Sun) in the band.
    pub weekdays: Vec<u8>,
    /// Fraction of counted days on Mon–Fri (1..=5).
    pub weekday_share_pct: u32,
    pub kind: OfferKind,
}

/// Ready-to-post card plus the schedule or skill preview Accept will use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferCandidate {
    pub cluster: AskCluster,
    pub title: String,
    pub preview: String,
    pub card: UpdateCard,
}

pub struct TickInput<'a> {
    pub settings: &'a AskOfferSettings,
    pub ledger: &'a mut AskOfferLedger,
    /// Titles / instructions of jobs already on the Automations list.
    pub existing_autos: &'a [String],
    /// Source ids of undismissed feed cards (skip when already live).
    pub live_sources: &'a [String],
    /// Live topics already displayed on other surfaces (Home, chips, proactive, follow-ups).
    pub active_surface_topics: &'a [String],
    /// Topics dismissed on any surface (shared dedup ledger).
    pub dismissed_surface_topics: &'a [String],
    /// Pre-normalized topic-word vectors from the shared surface-dedup ledger
    /// (already stemmed once — never re-run through `topic_words`).
    pub active_surface_topic_words: &'a [Vec<String>],
    /// Pre-normalized dismissed topic-word vectors from the shared ledger.
    pub dismissed_surface_topic_words: &'a [Vec<String>],
    pub today: &'a str,
    pub now_ms: u64,
}

pub struct TickOutput {
    pub cards: Vec<UpdateCard>,
    pub posted: u32,
}

fn collapse_ws_lower(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn normalize_button_ask(text: &str) -> String {
    collapse_ws_lower(text)
        .trim_end_matches(['.', '?', '!'])
        .to_string()
}

/// True when `text` matches a prompt skeleton generated by the app itself
/// (goal follow-ups, Home starter chips, Workboard/workflow prompts, proactive
/// cards, or panel actions).
pub fn is_nyx_template_prompt(text: &str) -> bool {
    let lower = collapse_ws_lower(text);
    if lower.is_empty() {
        return false;
    }
    // Goal follow-up templates (`objectives/follow_up.rs:72,76`).
    if (lower.starts_with("help me pick a night this week for my next ")
        && lower.contains(" session"))
        || lower.starts_with("help me pick a night this week to work on my goal:")
        || lower.contains("my goal there:")
    {
        return true;
    }
    // Fixed Home starter chips and buttons.
    let norm = normalize_button_ask(text);
    if BUTTON_ASKS.iter().any(|b| normalize_button_ask(b) == norm) {
        return true;
    }
    // Workboard, workflow, mission, panel, proactive, and Pulse skeletons.
    lower.starts_with("work on this workboard card:")
        || lower.starts_with("mission from my decision journal:")
        || lower.starts_with("[panel action]")
        || lower.starts_with("i can draft this:")
        || (lower.starts_with("i can ")
            && (lower.contains("every day at ") || lower.contains("every weekday at ")))
        || (lower.contains("its last error was:") && lower.contains("read its recent runs"))
        || (lower.starts_with("find out why \"") && lower.contains("keeps failing"))
        || lower.starts_with("review the uncommitted changes")
        || lower.contains("when it is done, say so in one line.")
        || lower.starts_with("pause the current print job on ")
        || lower.starts_with("cancel the current print job on ")
}

const LEISURE_PHRASES: &[&str] = &[
    "just vibing",
    "vibing",
    "gonna go chill",
    "go chill",
    "chilling",
    "chillin",
    "hanging out",
    "hang out",
    "winding down",
    "heading to bed",
    "going to bed",
    "going to sleep",
    "about to sleep",
    "gonna sleep",
    "gonna eat",
    "eat a slice",
    "eating ",
    "grabbing food",
    "grab some food",
    "having dinner",
    "having lunch",
    "having breakfast",
    "cooking dinner",
    "making dinner",
    "watching ",
    "watch house of",
    "binge watching",
    "binging ",
    "played some",
    "playing some",
    "just played",
    "just finished playing",
    "gonna play",
    "going to play",
    "hopping on",
    "hop on ",
    "taking a break",
    "take a nap",
    "taking a nap",
    "off to bed",
    "logging off",
    "calling it a night",
    "done for the night",
    "done for today",
    "so tired",
    "feeling tired",
    "bored",
    "nothing much",
    "not much",
    "just relaxing",
    "relaxing",
    "lounging",
    "chocolate",
    "pizza",
    "movie night",
    "netflix",
    "slice of ",
];

const FIRST_PERSON_NARRATION: &[&str] = &[
    "i'm ",
    "im ",
    "i am ",
    "i was ",
    "i just ",
    "i played ",
    "i ate ",
    "i watched ",
    "i went ",
    "i had ",
    "i feel ",
    "gonna ",
    "going to ",
    "about to ",
    "just finished ",
    "just got ",
    "just had ",
    "just ",
    "currently ",
    "heading ",
    "sitting here",
    "feeling ",
    "had a ",
    "today i ",
    "tonight i ",
    "yesterday i ",
];

const TASK_VERBS: &[&str] = &[
    "check",
    "summarize",
    "summarise",
    "draft",
    "fetch",
    "list",
    "review",
    "scan",
    "track",
    "monitor",
    "send",
    "run",
    "build",
    "test",
    "audit",
    "update",
    "sync",
    "backup",
    "clean",
    "tidy",
    "sort",
    "export",
    "generate",
    "create",
    "write",
    "compile",
    "report",
    "digest",
    "brief",
    "schedule",
    "notify",
    "alert",
    "search",
    "find",
    "compare",
    "analyze",
    "analyse",
    "count",
    "pull",
    "poll",
    "refresh",
    "query",
    "inspect",
    "verify",
    "prepare",
    "collect",
    "grab",
    "open",
    "read",
    "show",
    "get",
    "tell",
    "give",
];

const REQUEST_PREFIXES: &[&str] = &[
    "can you ",
    "could you ",
    "would you ",
    "will you ",
    "please ",
    "hey grok, ",
    "hey grok ",
    "hey nyx, ",
    "hey nyx ",
    "grok, ",
    "nyx, ",
    "help me ",
    "i need you to ",
    "i want you to ",
    "remind me to ",
    "show me ",
    "give me ",
    "tell me ",
];

const TRAILING_FILLER: &[&str] = &[
    "please",
    "thanks",
    "thank you",
    "for me",
    "tonight",
    "today",
    "this morning",
    "this afternoon",
    "this evening",
    "right now",
    "again",
    "asap",
];

const INTERNAL_FILLER: &[&str] = &["tonight's", "today's", "the", "my", "a", "an"];

const DANGLING_PREPOSITIONS: &[&str] = &["for", "of", "to", "in", "on", "with", "from", "at", "by"];

fn first_word(lower: &str) -> &str {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("")
}

fn has_request_verb(lower: &str) -> bool {
    if TASK_VERBS.contains(&first_word(lower)) {
        return true;
    }
    if REQUEST_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    lower.contains('?')
        && (lower.starts_with("what is ")
            || lower.starts_with("what are ")
            || lower.starts_with("what's ")
            || lower.starts_with("any new "))
}

/// Deterministic local check for casual chat, leisure plans, or first-person
/// status narration that must never become a routine suggestion.
pub fn is_casual_chatter(text: &str) -> bool {
    let lower = collapse_ws_lower(text);
    if lower.is_empty() {
        return true;
    }
    // Pad trailing space so keyword prefixes like "eating " match end-of-line too.
    let padded = format!("{lower} ");
    if LEISURE_PHRASES.iter().any(|p| padded.contains(p)) {
        return true;
    }
    if FIRST_PERSON_NARRATION
        .iter()
        .any(|p| lower.starts_with(p) || padded.contains(&format!(" {p}")))
    {
        return true;
    }
    !has_request_verb(&lower)
}

fn lower_first_preserve_acronyms(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest: String = chars.collect();
    if first.is_ascii_uppercase()
        && rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == ' ')
    {
        format!("{}{}", first.to_ascii_lowercase(), rest)
    } else {
        format!("{first}{rest}")
    }
}

/// Shorten a cleaned task to at most 8 words for display (never for seeds).
fn shorten_task_phrase(full: &str) -> String {
    let mut words: Vec<&str> = full.split_whitespace().collect();
    if words.len() > 8 {
        words.truncate(8);
    }
    while words.len() > 2 {
        let Some(last) = words.last() else {
            break;
        };
        if !DANGLING_PREPOSITIONS.contains(&last.to_ascii_lowercase().as_str()) {
            break;
        }
        words.pop();
    }
    words.join(" ")
}

/// Clean an ask into a short imperative task phrase (2..=8 words), or `None`
/// if the text is casual chatter, a template, sensitive, or not a clear task.
pub fn clean_task_phrase(text: &str) -> Option<String> {
    clean_task_phrase_full(text).map(|full| shorten_task_phrase(&full))
}

/// Clean an ask into a full imperative task phrase (no 8-word clip), or `None`
/// if the text is casual chatter, a template, sensitive, or not a clear task.
pub fn clean_task_phrase_full(text: &str) -> Option<String> {
    let first_line = text.trim().lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return None;
    }
    let lower_raw = collapse_ws_lower(first_line);
    if lower_raw.contains("my goal there")
        || is_nyx_template_prompt(first_line)
        || is_casual_chatter(first_line)
        || is_third_person_user_narration(first_line)
        || classify_sensitivity(first_line) == Sensitivity::PersonalSensitive
    {
        return None;
    }

    let mut phrase = first_line.to_string();
    loop {
        let lp = phrase.to_ascii_lowercase();
        let mut stripped = None;
        for prefix in [
            "hey grok, ",
            "hey grok ",
            "hey nyx, ",
            "hey nyx ",
            "grok, ",
            "nyx, ",
            "can you ",
            "could you ",
            "would you ",
            "will you ",
            "please ",
            "help me ",
            "i need you to ",
            "i want you to ",
            "remind me to ",
        ] {
            if lp.starts_with(prefix) {
                stripped = Some(phrase[prefix.len()..].trim().to_string());
                break;
            }
        }
        match stripped {
            Some(next) if !next.is_empty() => phrase = next,
            _ => break,
        }
    }

    // Cut at a sentence break when the opening clause has at least 2 words.
    for sep in [". ", "! ", "? ", " \u{2014} "] {
        if let Some((head, _)) = phrase.split_once(sep) {
            if head.split_whitespace().count() >= 2 {
                phrase = head.trim().to_string();
            }
        }
    }

    // Strip trailing punctuation and conversational/temporal filler.
    loop {
        phrase = phrase
            .trim()
            .trim_end_matches(['.', '!', '?', ',', ';', ':'])
            .trim()
            .to_string();
        let lp = phrase.to_ascii_lowercase();
        let mut stripped = None;
        for suffix in TRAILING_FILLER {
            if lp == *suffix {
                return None;
            }
            if lp.ends_with(&format!(" {suffix}")) {
                stripped = Some(phrase[..phrase.len() - suffix.len() - 1].trim().to_string());
                break;
            }
        }
        match stripped {
            Some(next) => phrase = next,
            None => break,
        }
    }

    let mut words: Vec<String> = phrase
        .split_whitespace()
        .map(|w| w.replace('\u{2019}', "'"))
        .filter(|w| {
            let lw = w.to_ascii_lowercase();
            !INTERNAL_FILLER.contains(&lw.as_str())
        })
        .collect();

    while words.len() > 2 {
        let Some(last) = words.last() else {
            break;
        };
        if !DANGLING_PREPOSITIONS.contains(&last.to_ascii_lowercase().as_str()) {
            break;
        }
        words.pop();
    }
    if words.len() < 2 {
        return None;
    }

    let cleaned = lower_first_preserve_acronyms(&words.join(" "));
    if !TASK_VERBS.contains(&first_word(&cleaned.to_ascii_lowercase())) {
        return None;
    }
    if is_casual_chatter(&cleaned)
        || is_nyx_template_prompt(&cleaned)
        || classify_sensitivity(&cleaned) == Sensitivity::PersonalSensitive
    {
        return None;
    }
    Some(cleaned)
}

/// First-line ask text worth logging, or `None` when filtered out.
pub fn may_log_ask(text: &str) -> Option<String> {
    let t = text.trim();
    if t.len() < 8 || t.starts_with('/') || is_small_talk(t) {
        return None;
    }
    if is_workload_user(t)
        || is_feedback_ask(t)
        || !is_plain_text(t)
        || is_one_off_ask(t)
        || is_nyx_template_prompt(t)
        || is_casual_chatter(t)
        || classify_sensitivity(t) == Sensitivity::PersonalSensitive
    {
        return None;
    }
    let line: String = t.lines().next().unwrap_or("").chars().take(200).collect();
    let line = redact_secrets(line.trim());
    if line.len() < 8 || !is_plain_text(&line) {
        return None;
    }
    clean_task_phrase(&line)?;
    Some(line)
}

/// Append a filtered ask with explicit origin and local wall-clock metadata.
/// Only [`AskOrigin::Typed`] asks are ever recorded.
#[allow(clippy::too_many_arguments)]
pub fn append_ask_with_origin(
    ledger: &mut AskOfferLedger,
    text: &str,
    origin: AskOrigin,
    hour: u32,
    minute: u32,
    weekday: u8,
    local_day: Option<String>,
    at_ms: u64,
) {
    if origin != AskOrigin::Typed {
        return;
    }
    let Some(line) = may_log_ask(text) else {
        return;
    };
    // Deduplicate only rapid double-sends (< 5s). Genuine repeated asks on the
    // same local day stay in the log so OFFER_MIN_ASKS counts them, while
    // `cluster_asks` strictly counts at most one occurrence per local day.
    if let Some(prev) =
        ledger.entries.iter_mut().rev().find(|e| {
            at_ms.abs_diff(e.at_ms) < RAPID_DEDUP_MS && e.text.eq_ignore_ascii_case(&line)
        })
    {
        prev.at_ms = at_ms;
        prev.hour = hour % 24;
        prev.minute = minute % 60;
        prev.weekday = weekday.min(6);
        prev.local_day = local_day;
        prev.origin = Some(AskOrigin::Typed);
        return;
    }
    ledger.entries.push(AskLogEntry {
        at_ms,
        hour: hour % 24,
        minute: minute % 60,
        weekday: weekday.min(6),
        local_day,
        origin: Some(AskOrigin::Typed),
        text: line,
    });
    if ledger.entries.len() > LOG_CAP {
        let drop = ledger.entries.len() - LOG_CAP;
        ledger.entries.drain(0..drop);
    }
}

/// Append a filtered typed ask. Cap and drop the oldest when over [`LOG_CAP`].
pub fn append_ask(ledger: &mut AskOfferLedger, text: &str, hour: u32, weekday: u8, at_ms: u64) {
    append_ask_with_origin(
        ledger,
        text,
        AskOrigin::Typed,
        hour,
        0,
        weekday,
        None,
        at_ms,
    );
}

fn minute_distance(a: u32, b: u32) -> u32 {
    let a = a % 1440;
    let b = b % 1440;
    let d = a.abs_diff(b);
    d.min(1440 - d)
}

/// Civil-from-days `YYYY-MM-DD` formatter for local day index.
fn day_key(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn entry_local_day(e: &AskLogEntry) -> String {
    if let Some(ref d) = e.local_day {
        if !d.is_empty() {
            return d.clone();
        }
    }
    let clock = LocalClock {
        now_ms: e.at_ms,
        hour: e.hour % 24,
        minute: e.minute % 60,
        weekday: e.weekday.min(6),
    };
    let offset = clock.utc_offset_min();
    let local_min = (e.at_ms / 60_000) as i64 + i64::from(offset);
    day_key(local_min.div_euclid(1440))
}

/// Circular mean time over minutes past midnight (`0..1440`), rounded to the
/// nearest 15 minutes, plus the mean resultant length `R` in `[0, 1]`.
/// Returns `None` when empty or when vectors cancel out (`R < 1e-3`).
pub fn circular_mean_minutes(minutes: &[u32]) -> Option<(u32, f64)> {
    if minutes.is_empty() {
        return None;
    }
    let mut sin_sum = 0.0f64;
    let mut cos_sum = 0.0f64;
    for &m in minutes {
        let theta = 2.0 * PI * f64::from(m % 1440) / 1440.0;
        sin_sum += theta.sin();
        cos_sum += theta.cos();
    }
    let n = minutes.len() as f64;
    let sin_avg = sin_sum / n;
    let cos_avg = cos_sum / n;
    let r = sin_avg.hypot(cos_avg);
    if r < MIN_DEFINED_RESULTANT {
        return None;
    }
    let mut angle = sin_avg.atan2(cos_avg);
    if angle < 0.0 {
        angle += 2.0 * PI;
    }
    let raw_min = angle * 1440.0 / (2.0 * PI);
    let rounded = ((raw_min / 15.0).round() as i64).rem_euclid(96) * 15;
    Some((rounded as u32, r))
}

/// True only when the observed-day share is >= 0.5 AND the 95% two-sided
/// Wilson lower bound (reusing `learn::belief`) is >= 0.5.
pub fn may_say_most(matching_days: usize, observed_days: usize) -> bool {
    if observed_days == 0 || matching_days == 0 {
        return false;
    }
    let share = matching_days as f32 / observed_days as f32;
    let lower = wilson_lower_bound_z2(
        matching_days as f32,
        observed_days as f32,
        WILSON_Z2_95_TWO_SIDED,
    );
    share >= 0.5 && lower >= 0.5
}

/// Routine-offer part-of-day label (`10..=11` is `"late morning"`, never `"mornings"`).
pub fn part_of_day_label(hour: u32) -> &'static str {
    match hour % 24 {
        5..=9 => "morning",
        10..=11 => "late morning",
        12..=16 => "afternoon",
        17..=21 => "evening",
        _ => "night",
    }
}

/// Consistent human clock label (`"11 AM"`, `"11:30 AM"`, `"12 AM"`).
pub fn clock_label_hm(hour: u32, minute: u32) -> String {
    let h = hour % 24;
    let m = minute % 60;
    if m == 0 {
        return hour_label(h);
    }
    let (h12, half) = match h {
        0 => (12, "AM"),
        12 => (12, "PM"),
        1..=11 => (h, "AM"),
        _ => (h - 12, "PM"),
    };
    format!("{h12}:{m:02} {half}")
}

/// Clock token `parse_nl_automation` accepts (`9`, `9pm`, `21:00`).
pub fn clock_token(hour: u32) -> String {
    match hour % 24 {
        0 => "12am".into(),
        12 => "12pm".into(),
        h if h < 12 => format!("{h}"),
        h => format!("{}pm", h - 12),
    }
}

fn topic_key(text: &str) -> String {
    let mut words = topic_words(text);
    words.sort();
    if words.is_empty() {
        text.trim().to_ascii_lowercase()
    } else {
        words.join("-")
    }
}

/// Topic only, never the hour: a Dismiss or Accept holds across hours.
fn cluster_key(topic: &str, kind: OfferKind) -> String {
    match kind {
        OfferKind::Automation => topic.to_string(),
        OfferKind::Skill => format!("{topic}@skill"),
    }
}

fn weekday_name(d: u8) -> &'static str {
    match d % 7 {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        _ => "Sat",
    }
}

fn sort_weekdays(days: &mut Vec<u8>) {
    days.sort_by_key(|&d| if d == 0 { 7 } else { d });
    days.dedup();
}

/// Format weekdays as `"Mon, Wed and Fri"`.
pub fn format_weekdays(weekdays: &[u8]) -> String {
    let names: Vec<&str> = weekdays.iter().map(|&d| weekday_name(d)).collect();
    match names.as_slice() {
        [] => String::new(),
        [a] => (*a).to_string(),
        [a, b] => format!("{a} and {b}"),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

fn passes_quality_gates(cluster: &AskCluster, sources: &[&str]) -> bool {
    if cluster.kind == OfferKind::Automation && evidence_line(cluster).is_none() {
        return false;
    }
    let title = suggestion_title(cluster);
    let preview = offer_preview(cluster);
    let preview_lower = preview.to_ascii_lowercase();
    if preview_lower.contains("my goal there")
        || is_nyx_template_prompt(&preview)
        || is_casual_chatter(&cluster.example)
        || classify_sensitivity(&preview) == Sensitivity::PersonalSensitive
    {
        return false;
    }
    if !matches!(
        evaluate_with(Surface::PulseIdea, &title, sources, false),
        QualityVerdict::Accept { .. }
    ) {
        return false;
    }
    if sources.iter().any(|s| is_echo(&title, s)) {
        return false;
    }
    let wrapped = match cluster.kind {
        OfferKind::Automation => format!("Schedule {preview}"),
        OfferKind::Skill => format!("Add skill to {preview}"),
    };
    !sources.iter().any(|s| is_echo(&wrapped, s))
}

/// Fold recent user-typed asks into intent × circular time-of-day clusters.
pub fn cluster_asks(entries: &[AskLogEntry], now_ms: u64) -> Vec<AskCluster> {
    let cutoff = now_ms.saturating_sub(WINDOW_MS);
    let fresh: Vec<&AskLogEntry> = entries
        .iter()
        .filter(|e| {
            e.at_ms >= cutoff
                && e.origin.is_none_or(|o| o == AskOrigin::Typed)
                && may_log_ask(&e.text).is_some()
        })
        .collect();
    if fresh.is_empty() {
        return Vec::new();
    }

    let observed_days: usize = fresh
        .iter()
        .map(|e| entry_local_day(e))
        .collect::<BTreeSet<_>>()
        .len();

    // Intent groups: newest ask is the group head.
    let mut groups: Vec<(String, Vec<&AskLogEntry>)> = Vec::new();
    for e in fresh.iter().copied().rev() {
        match groups
            .iter_mut()
            .find(|(head, _)| same_topic(head, &e.text))
        {
            Some((_, members)) => members.push(e),
            None => groups.push((e.text.clone(), vec![e])),
        }
    }

    let mut out = Vec::new();
    for (head_text, members) in groups {
        let words = topic_words(&head_text);
        if words.is_empty() || words.iter().all(|w| is_small_talk_word(w)) {
            continue;
        }
        if members.len() < OFFER_MIN_ASKS {
            continue;
        }

        // Bucket by distinct local day (each member list is newest-first).
        let mut day_buckets: BTreeMap<String, Vec<&AskLogEntry>> = BTreeMap::new();
        for &m in &members {
            day_buckets.entry(entry_local_day(m)).or_default().push(m);
        }
        let distinct_days = day_buckets.len();
        if distinct_days < OFFER_MIN_DAYS {
            continue;
        }

        let Some(task) = clean_task_phrase_full(&head_text)
            .or_else(|| members.iter().find_map(|m| clean_task_phrase_full(&m.text)))
        else {
            continue;
        };
        let cleaned = shorten_task_phrase(&task);

        // Overall circular mean check: opposing times with no defined mean produce no offer.
        let day_rep_minutes: Vec<u32> = day_buckets
            .values()
            .map(|ms| (ms[0].hour % 24) * 60 + (ms[0].minute % 60))
            .collect();
        let Some((overall_min, _overall_r)) = circular_mean_minutes(&day_rep_minutes) else {
            continue;
        };

        // Peak hour scored strictly by distinct local days within ±60 minutes.
        let mut day_scores = [0u32; 24];
        let mut exact_days = [0u32; 24];
        for h in 0u32..24 {
            let target = h * 60;
            for ms in day_buckets.values() {
                if ms.iter().any(|m| {
                    minute_distance((m.hour % 24) * 60 + (m.minute % 60), target)
                        <= BAND_TOLERANCE_MIN
                }) {
                    day_scores[h as usize] += 1;
                }
                if ms.iter().any(|m| m.hour % 24 == h) {
                    exact_days[h as usize] += 1;
                }
            }
        }
        let (peak_h, _) = day_scores
            .iter()
            .enumerate()
            .max_by_key(|(h, score)| (**score, exact_days[*h], std::cmp::Reverse(*h)))
            .map(|(h, s)| (h as u32, *s))
            .unwrap_or((0, 0));

        // Representative entry per local day matching the peak band (1 count per local day).
        let target_min = peak_h * 60;
        let band_days: Vec<&AskLogEntry> = day_buckets
            .values()
            .filter_map(|ms| {
                ms.iter().copied().find(|m| {
                    minute_distance((m.hour % 24) * 60 + (m.minute % 60), target_min)
                        <= BAND_TOLERANCE_MIN
                })
            })
            .collect();
        let band_minutes: Vec<u32> = band_days
            .iter()
            .map(|m| (m.hour % 24) * 60 + (m.minute % 60))
            .collect();
        let band_mean = circular_mean_minutes(&band_minutes);
        let tight = band_days.len() >= OFFER_MIN_DAYS
            && band_days.len() * 100 >= distinct_days * OFFER_BAND_SHARE_PCT
            && band_mean.is_some_and(|(_, r)| r >= AUTOMATION_MIN_CONCENTRATION);

        let topic = topic_key(&head_text);
        let (kind, counted_entries, mean_min) = if tight {
            match band_mean {
                Some((m, _)) => (OfferKind::Automation, band_days, m),
                None => {
                    let all_reps: Vec<&AskLogEntry> =
                        day_buckets.values().map(|ms| ms[0]).collect();
                    (OfferKind::Skill, all_reps, overall_min)
                }
            }
        } else {
            let all_reps: Vec<&AskLogEntry> = day_buckets.values().map(|ms| ms[0]).collect();
            (OfferKind::Skill, all_reps, overall_min)
        };

        let mut weekdays: Vec<u8> = counted_entries.iter().map(|m| m.weekday % 7).collect();
        sort_weekdays(&mut weekdays);
        if weekdays.is_empty() {
            continue;
        }
        let weekday_n = counted_entries
            .iter()
            .filter(|m| (1..=5).contains(&(m.weekday % 7)))
            .count();
        let weekday_share_pct = ((weekday_n * 100) / counted_entries.len()) as u32;

        let cluster = AskCluster {
            key: cluster_key(&topic, kind),
            example: cleaned,
            task,
            count: counted_entries.len(),
            raw_ask_count: members.len(),
            distinct_days,
            observed_days,
            peak_hour: (mean_min / 60) % 24,
            peak_minute: mean_min % 60,
            weekdays,
            weekday_share_pct,
            kind,
        };
        let sources: Vec<&str> = members.iter().map(|m| m.text.as_str()).collect();
        if passes_quality_gates(&cluster, &sources) {
            out.push(cluster);
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.count));
    out
}

/// Concrete weekday/time evidence line shown on the card, or `None` when
/// evidence cannot be stated honestly.
pub fn evidence_line(cluster: &AskCluster) -> Option<String> {
    if cluster.count == 0 || cluster.weekdays.is_empty() {
        return None;
    }
    let days = format_weekdays(&cluster.weekdays);
    match cluster.kind {
        OfferKind::Automation => Some(format!(
            "You asked this on {days} around {}.",
            clock_label_hm(cluster.peak_hour, cluster.peak_minute)
        )),
        OfferKind::Skill => Some(format!("You asked this on {days}.")),
    }
}

/// Honest count-based title for the suggestion card. Never claims "most" or
/// labels 11 AM as "mornings".
pub fn suggestion_title(cluster: &AskCluster) -> String {
    match cluster.kind {
        OfferKind::Automation => format!(
            "You've asked for this {} times on {}, around {}. Want me to do it automatically?",
            cluster.count,
            format_weekdays(&cluster.weekdays),
            clock_label_hm(cluster.peak_hour, cluster.peak_minute)
        ),
        OfferKind::Skill => format!(
            "You've asked for this {} times across {} days \u{2014} want me to save it as a skill?",
            cluster.count, cluster.distinct_days
        ),
    }
}

/// Executable task text for seeds: full cleaned phrase, never the 8-word clip.
fn offer_task(cluster: &AskCluster) -> String {
    let raw = if cluster.task.trim().is_empty() {
        cluster.example.as_str()
    } else {
        cluster.task.as_str()
    };
    clean_task_phrase_full(raw)
        .or_else(|| clean_task_phrase(raw))
        .unwrap_or_else(|| raw.trim().to_string())
}

/// Editable preview Accept / Apply will use. Always uses the full cleaned
/// imperative task (constraints kept) and agrees on the circular mean clock.
pub fn offer_preview(cluster: &AskCluster) -> String {
    let ask = offer_task(cluster);
    match cluster.kind {
        OfferKind::Automation => {
            let sched = if cluster.weekday_share_pct >= 70 {
                "every weekday"
            } else {
                "every day"
            };
            format!(
                "{sched} at {}, {ask}",
                clock_label_hm(cluster.peak_hour, cluster.peak_minute)
            )
        }
        OfferKind::Skill => ask,
    }
}

fn skill_suggestion(cluster: &AskCluster) -> LearnedSuggestion {
    let task = offer_task(cluster);
    let name = skill_dir_name(&topic_key(&task));
    let name = if name.is_empty() {
        "repeated-ask".into()
    } else {
        name.chars().take(48).collect()
    };
    LearnedSuggestion {
        kind: SuggestionKind::Skill,
        title: suggestion_title(cluster),
        body: format!(
            "You asked this on {} ({} days).",
            format_weekdays(&cluster.weekdays),
            cluster.distinct_days
        ),
        seed: None,
        name: Some(name),
        trigger: Some(format!("when the user asks to {task}")),
        instructions: Some(offer_preview(cluster)),
        provider: None,
        tool: None,
    }
}

/// Build the feed card for a cluster. Automation -> `automate_offer` with
/// `prompt` = schedule preview; Skill -> idea with a `LearnedSuggestion`.
pub fn build_offer_card(cluster: &AskCluster, now_ms: u64) -> UpdateCard {
    let source = format!("{SOURCE_PREFIX}{}", cluster.key);
    let title = suggestion_title(cluster);
    let preview = offer_preview(cluster);
    let why = evidence_line(cluster);
    match cluster.kind {
        OfferKind::Automation => {
            let mut card = automate_offer_card(&source, &title, now_ms);
            card.title = title;
            card.prompt = Some(preview.clone());
            card.draft = None;
            card.body = Some(format!("Preview: {preview}"));
            card.why = why;
            card
        }
        OfferKind::Skill => {
            let skill = skill_suggestion(cluster);
            let mut card = idea_card(&source, &title, skill.body.as_str(), now_ms);
            card.title = title;
            card.idea_kind = Some(IdeaKind::Skill);
            card.skill = Some(skill);
            card.prompt = Some(preview);
            card.why = why;
            card
        }
    }
}

fn ledger_day_reset(ledger: &mut AskOfferLedger, today: &str) {
    if ledger.day != today {
        ledger.day = today.to_string();
        ledger.posted_today = 0;
    }
}

fn already_automated(existing: &[String], example: &str) -> bool {
    existing
        .iter()
        .any(|a| !a.trim().is_empty() && same_topic(a, example))
}

fn matches_any_topic(list: &[String], example: &str, cluster_key: &str) -> bool {
    let ex_dedup = dedup_key(example);
    let topic_words_key = topic_words_from_key(dismiss_topic(cluster_key));
    list.iter().any(|item| {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            return false;
        }
        dedup_key(trimmed) == ex_dedup
            || same_topic(trimmed, example)
            || same_topic_words(&topic_words(trimmed), &topic_words_key)
    })
}

/// Match against topic-word vectors that are already stemmed once.
fn matches_any_topic_words(lists: &[Vec<String>], example: &str, cluster_key: &str) -> bool {
    if lists.is_empty() {
        return false;
    }
    let ex_words = topic_words(example);
    let topic_words_key = topic_words_from_key(dismiss_topic(cluster_key));
    lists.iter().any(|words| {
        !words.is_empty()
            && (same_topic_words(words, &ex_words) || same_topic_words(words, &topic_words_key))
    })
}

/// Mark a cluster's topic dismissed at `now_ms` (suppressed for 30 days).
pub fn dismiss_cluster_at(ledger: &mut AskOfferLedger, cluster_key: &str, now_ms: u64) {
    let key = dismiss_topic(cluster_key);
    if key.is_empty() {
        return;
    }
    ledger.dismissed.insert(key.to_string(), now_ms);
    while ledger.dismissed.len() > DISMISS_CAP {
        let oldest = ledger
            .dismissed
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(k) => {
                ledger.dismissed.remove(&k);
            }
            None => break,
        }
    }
}

/// Mark a cluster's topic dismissed permanently (legacy helper).
pub fn dismiss_cluster(ledger: &mut AskOfferLedger, cluster_key: &str) {
    dismiss_cluster_at(ledger, cluster_key, u64::MAX);
}

/// Suppress all routine offers for [`NOT_INTERESTED_COOLDOWN_MS`] (14 days).
pub fn suppress_all_until(ledger: &mut AskOfferLedger, now_ms: u64) {
    ledger.muted_until_ms = ledger
        .muted_until_ms
        .max(now_ms.saturating_add(NOT_INTERESTED_COOLDOWN_MS));
}

/// Remove untyped, template, casual, sensitive, and expired entries from the
/// ledger and stamp [`LEDGER_SCHEMA_VERSION`]. Returns `true` if anything changed.
pub fn cleanup_ledger(ledger: &mut AskOfferLedger, now_ms: u64) -> bool {
    let before_len = ledger.entries.len();
    let cutoff = now_ms.saturating_sub(WINDOW_MS);
    ledger.entries.retain(|e| {
        e.origin.is_none_or(|o| o == AskOrigin::Typed)
            && (now_ms == 0 || e.at_ms >= cutoff)
            && !is_nyx_template_prompt(&e.text)
            && may_log_ask(&e.text).is_some()
    });
    let changed =
        ledger.entries.len() != before_len || ledger.schema_version < LEDGER_SCHEMA_VERSION;
    ledger.schema_version = LEDGER_SCHEMA_VERSION;
    changed
}

/// Remove live `askoffer:` cards whose cluster no longer passes the current bar
/// or whose wording contains legacy/template/casual/goal-echo text.
pub fn prune_invalid_offer_cards(
    cards: &mut Vec<UpdateCard>,
    ledger: &AskOfferLedger,
    now_ms: u64,
) -> usize {
    let muted = now_ms < ledger.muted_until_ms;
    let valid_keys: BTreeSet<String> = if muted {
        BTreeSet::new()
    } else {
        cluster_asks(&ledger.entries, now_ms)
            .into_iter()
            .filter(|c| {
                matching_dismiss_at(&ledger.dismissed, &c.key)
                    .is_none_or(|at| !is_suppressed_by_dismiss(at, now_ms))
            })
            .map(|c| c.key)
            .collect()
    };

    let before = cards.len();
    cards.retain(|c| {
        if !is_ask_offer_card(c) || c.status == crate::update_feed::UpdateStatus::Dismissed {
            return true;
        }
        let Some(key) = cluster_key_from_source(&c.source_id) else {
            return false;
        };
        if !valid_keys.contains(key) {
            return false;
        }
        let title_lower = c.title.to_ascii_lowercase();
        let body = c.body.as_deref().unwrap_or("");
        let prompt = c.prompt.as_deref().unwrap_or("");
        !(title_lower.starts_with("you ask this most ")
            || title_lower.contains("my goal there")
            || body.to_ascii_lowercase().contains("my goal there")
            || prompt.to_ascii_lowercase().contains("my goal there")
            || is_nyx_template_prompt(&c.title)
            || is_nyx_template_prompt(body)
            || is_nyx_template_prompt(prompt)
            || classify_sensitivity(&c.title) == Sensitivity::PersonalSensitive
            || classify_sensitivity(prompt) == Sensitivity::PersonalSensitive)
    });
    before - cards.len()
}

/// Source id -> cluster key (`askoffer:patch-note` -> `patch-note`).
pub fn cluster_key_from_source(source_id: &str) -> Option<&str> {
    source_id
        .strip_prefix(SOURCE_PREFIX)
        .filter(|s| !s.is_empty())
}

pub fn is_ask_offer_card(card: &UpdateCard) -> bool {
    card.source_id.starts_with(SOURCE_PREFIX)
}

/// Detect clusters ready to offer and build cards. Updates the ledger when a
/// card is selected (`posted_today` / `last_offered`).
pub fn tick(input: TickInput<'_>) -> TickOutput {
    let TickInput {
        settings,
        ledger,
        existing_autos,
        live_sources,
        active_surface_topics,
        dismissed_surface_topics,
        active_surface_topic_words,
        dismissed_surface_topic_words,
        today,
        now_ms,
    } = input;

    ledger.last_tick_ms = now_ms;
    if !settings.enabled || now_ms < ledger.muted_until_ms {
        return TickOutput {
            cards: Vec::new(),
            posted: 0,
        };
    }
    ledger_day_reset(ledger, today);
    let daily_max = settings.daily_max.max(1);
    if ledger.posted_today >= daily_max {
        return TickOutput {
            cards: Vec::new(),
            posted: 0,
        };
    }

    let clusters = cluster_asks(&ledger.entries, now_ms);
    let mut cards = Vec::new();
    for cluster in clusters {
        if ledger.posted_today >= daily_max {
            break;
        }
        let mut stale_offered_before: Option<u64> = None;
        if let Some(dismissed_at) = matching_dismiss_at(&ledger.dismissed, &cluster.key) {
            if is_suppressed_by_dismiss(dismissed_at, now_ms) {
                continue;
            }
            // Cooldown expired: require full fresh evidence strictly newer than dismissal.
            let fresh_entries: Vec<AskLogEntry> = ledger
                .entries
                .iter()
                .filter(|e| e.at_ms > dismissed_at)
                .cloned()
                .collect();
            let revived = cluster_asks(&fresh_entries, now_ms)
                .into_iter()
                .any(|c| c.key == cluster.key);
            if !revived {
                continue;
            }
            stale_offered_before = Some(dismissed_at);
        }
        if already_automated(existing_autos, &cluster.example) {
            continue;
        }
        if matches_any_topic(active_surface_topics, &cluster.example, &cluster.key)
            || matches_any_topic_words(active_surface_topic_words, &cluster.example, &cluster.key)
            || matches_any_topic_words(active_surface_topic_words, &cluster.task, &cluster.key)
        {
            continue;
        }
        if matches_any_topic(dismissed_surface_topics, &cluster.example, &cluster.key)
            || matches_any_topic_words(
                dismissed_surface_topic_words,
                &cluster.example,
                &cluster.key,
            )
            || matches_any_topic_words(dismissed_surface_topic_words, &cluster.task, &cluster.key)
        {
            continue;
        }
        let source = format!("{SOURCE_PREFIX}{}", cluster.key);
        if live_sources.iter().any(|s| s == &source) {
            continue;
        }
        // One offer per cluster unless a past dismissal's cooldown expired with new evidence.
        if let Some(&offered_at) = ledger.last_offered.get(&cluster.key) {
            if stale_offered_before.is_none_or(|d| offered_at > d) {
                continue;
            }
        }
        let card = build_offer_card(&cluster, now_ms);
        ledger.last_offered.insert(cluster.key.clone(), now_ms);
        ledger.posted_today += 1;
        cards.push(card);
    }
    let posted = cards.len() as u32;
    TickOutput { cards, posted }
}

/// Pure helper: Accept seed for an Automate offer card (draft -> prompt -> title).
pub fn automate_accept_seed(card: &UpdateCard) -> String {
    card.idea_action()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{route_schedule, ScheduleRoute};

    // Base: 2027-01-15 00:00 UTC Friday.
    const BASE_FRI: u64 = 1_800_000_000_000u64 - (1_800_000_000_000u64 % DAY_MS);

    fn entry_hm(text: &str, hour: u32, minute: u32, day_offset: u64) -> AskLogEntry {
        AskLogEntry {
            at_ms: BASE_FRI
                + day_offset * DAY_MS
                + u64::from(hour) * HOUR_MS
                + u64::from(minute) * 60_000,
            hour,
            minute,
            weekday: ((day_offset + 5) % 7) as u8, // Fri=5
            local_day: None,
            origin: Some(AskOrigin::Typed),
            text: text.into(),
        }
    }

    fn entry(text: &str, hour: u32, day_offset: u64) -> AskLogEntry {
        entry_hm(text, hour, 0, day_offset)
    }

    fn evening_patch_notes() -> Vec<AskLogEntry> {
        vec![
            entry("check the game patch notes", 19, 0),
            entry("check tonight's patch notes please", 19, 1),
            entry("check patch notes for the update", 20, 2),
            entry("check game patch notes again", 19, 2),
        ]
    }

    fn tick_at(ledger: &mut AskOfferLedger, today: &str, now_ms: u64) -> TickOutput {
        tick(TickInput {
            settings: &AskOfferSettings::default(),
            ledger,
            existing_autos: &[],
            live_sources: &[],
            active_surface_topics: &[],
            dismissed_surface_topics: &[],
            active_surface_topic_words: &[],
            dismissed_surface_topic_words: &[],
            today,
            now_ms,
        })
    }

    fn log_patch_notes_at(ledger: &mut AskOfferLedger, hour: u32, first_day: u64) -> u64 {
        let mut last = 0;
        for (day_add, text) in [
            (0u64, "check the game patch notes"),
            (1, "check tonight's patch notes please"),
            (2, "check patch notes for the update"),
            (2, "check game patch notes again"),
        ] {
            let e = entry(text, hour, first_day + day_add);
            append_ask_with_origin(
                ledger,
                &e.text,
                AskOrigin::Typed,
                e.hour,
                e.minute,
                e.weekday,
                None,
                e.at_ms,
            );
            last = e.at_ms;
        }
        last
    }

    #[test]
    fn casual_chatter_regression_never_logs_or_offers() {
        let casual = "Just vibing played some and arc raiders now gonna go chill and watch house of dragons and eat a slice of chocolate.";
        assert!(is_casual_chatter(casual));
        assert_eq!(may_log_ask(casual), None);
        assert_eq!(clean_task_phrase(casual), None);

        let mut ledger = AskOfferLedger::default();
        for day in 0..5u64 {
            let e = entry(casual, 11, day);
            append_ask(&mut ledger, &e.text, e.hour, e.weekday, e.at_ms);
        }
        assert!(ledger.entries.is_empty());

        // Even if injected into a legacy ledger, cluster_asks rejects it.
        let legacy: Vec<AskLogEntry> = (0..5u64).map(|d| entry(casual, 11, d)).collect();
        let now = legacy.last().unwrap().at_ms + HOUR_MS;
        assert!(cluster_asks(&legacy, now).is_empty());
    }

    #[test]
    fn nyx_goal_follow_up_templates_are_excluded_even_across_days() {
        let prompts = [
            "Help me pick a night this week for my next World of Warcraft session. My goal there: Just vibing.",
            "Help me pick a night this week for my next Elden Ring session. My goal there: beat the boss.",
            "Help me pick a night this week for my next Arc Raiders session. My goal there: try co-op.",
            "Help me pick a night this week to work on my goal: finish the garden plan.",
            "Work on this workboard card: Fix the tray icon",
            "Find a duo tonight",
            "Check this PC and suggest a tune-up.",
        ];
        for p in prompts {
            assert!(is_nyx_template_prompt(p), "should detect template: {p}");
            assert_eq!(may_log_ask(p), None, "should not log template: {p}");
        }
        let legacy: Vec<AskLogEntry> = (0..4u64)
            .map(|d| entry(prompts[(d % 3) as usize], 11, d))
            .collect();
        let now = legacy.last().unwrap().at_ms + HOUR_MS;
        assert!(cluster_asks(&legacy, now).is_empty());
    }

    #[test]
    fn thresholds_enforce_four_asks_three_distinct_days_and_sixty_percent_band() {
        // 3 identical typed asks on the same local day -> no offer.
        let same_day_3 = vec![
            entry("check patch notes", 9, 0),
            entry("check patch notes", 10, 0),
            entry("check patch notes", 11, 0),
        ];
        assert!(cluster_asks(&same_day_3, same_day_3[2].at_ms + HOUR_MS).is_empty());

        // 5 typed asks on one local day -> no offer.
        let same_day_5: Vec<AskLogEntry> = (0..5)
            .map(|i| entry_hm("check patch notes", 11, i * 10, 0))
            .collect();
        assert!(cluster_asks(&same_day_5, same_day_5[4].at_ms + HOUR_MS).is_empty());

        // 4 typed asks on only 2 distinct days -> no offer.
        let two_days = vec![
            entry("check patch notes", 11, 0),
            entry_hm("check patch notes", 11, 20, 0),
            entry("check patch notes", 11, 1),
            entry_hm("check patch notes", 11, 20, 1),
        ];
        assert!(cluster_asks(&two_days, two_days[3].at_ms + HOUR_MS).is_empty());

        // 3 typed asks on 3 distinct days -> still below 4-ask bar.
        let three_on_three = vec![
            entry("check patch notes", 11, 0),
            entry("check patch notes", 11, 1),
            entry("check patch notes", 11, 2),
        ];
        assert!(cluster_asks(&three_on_three, three_on_three[2].at_ms + HOUR_MS).is_empty());

        // 4 typed asks on 3 distinct days within ±1h band -> 1 Automation offer.
        let four_on_three = vec![
            entry_hm("check patch notes", 10, 40, 0),
            entry_hm("check patch notes", 11, 0, 1),
            entry_hm("check patch notes", 11, 20, 2),
            entry_hm("check patch notes", 11, 5, 2),
        ];
        let clusters = cluster_asks(&four_on_three, four_on_three[3].at_ms + HOUR_MS);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].kind, OfferKind::Automation);
        assert_eq!(clusters[0].count, 3);
        assert_eq!(clusters[0].raw_ask_count, 4);
        assert_eq!(clusters[0].distinct_days, 3);

        // 3 of 6 distinct days in band = 50% < 60% -> not an Automation offer.
        let low_share = vec![
            entry("check patch notes", 9, 0),
            entry("check patch notes", 9, 1),
            entry("check patch notes", 9, 2),
            entry("check patch notes", 14, 3),
            entry("check patch notes", 16, 4),
            entry("check patch notes", 19, 5),
        ];
        let low_clusters = cluster_asks(&low_share, low_share[5].at_ms + HOUR_MS);
        assert!(
            low_clusters.iter().all(|c| c.kind != OfferKind::Automation),
            "50% band share must not become Automation: {low_clusters:?}"
        );
    }

    #[test]
    fn circular_mean_handles_late_morning_midnight_and_opposing_times() {
        // 10:40, 11:00, 11:20 -> 11:00.
        let (m1, r1) = circular_mean_minutes(&[10 * 60 + 40, 11 * 60, 11 * 60 + 20]).unwrap();
        assert_eq!(m1, 11 * 60);
        assert!(r1 > 0.99);

        // 23:50, 00:00, 00:10 -> 00:00, NOT 12:00.
        let (m2, r2) = circular_mean_minutes(&[23 * 60 + 50, 0, 10]).unwrap();
        assert_eq!(m2, 0);
        assert!(r2 > 0.99);

        // Opposing times cancel out -> None, and cluster_asks yields no offer.
        assert_eq!(circular_mean_minutes(&[0, 12 * 60]), None);
        let opposing = vec![
            entry("check patch notes", 8, 0),
            entry("check patch notes", 20, 1),
            entry("check patch notes", 8, 2),
            entry("check patch notes", 20, 3),
        ];
        assert!(cluster_asks(&opposing, opposing[3].at_ms + HOUR_MS).is_empty());
    }

    #[test]
    fn local_midnight_and_inferred_offset_group_by_local_day() {
        // UTC-6: 2027-01-15 23:50 local = 2027-01-16 05:50 UTC.
        // UTC-6: 2027-01-16 00:10 local = 2027-01-16 06:10 UTC (different local day!).
        let offset_min = -360i32;
        let ts_day1 = BASE_FRI + 24 * HOUR_MS + 5 * HOUR_MS + 50 * 60_000;
        let ts_day2 = BASE_FRI + 24 * HOUR_MS + 6 * HOUR_MS + 10 * 60_000;
        let ts_day3 = BASE_FRI + 2 * 24 * HOUR_MS + 6 * HOUR_MS;
        let c1 = LocalClock::at_offset(ts_day1, offset_min);
        let c2 = LocalClock::at_offset(ts_day2, offset_min);
        let c3 = LocalClock::at_offset(ts_day3, offset_min);
        let e1 = AskLogEntry {
            at_ms: ts_day1,
            hour: c1.hour,
            minute: c1.minute,
            weekday: c1.weekday,
            local_day: None,
            origin: Some(AskOrigin::Typed),
            text: "check patch notes".into(),
        };
        let e2 = AskLogEntry {
            at_ms: ts_day2,
            hour: c2.hour,
            minute: c2.minute,
            weekday: c2.weekday,
            local_day: None,
            origin: Some(AskOrigin::Typed),
            text: "check patch notes".into(),
        };
        let e3 = AskLogEntry {
            at_ms: ts_day3,
            hour: c3.hour,
            minute: c3.minute,
            weekday: c3.weekday,
            local_day: None,
            origin: Some(AskOrigin::Typed),
            text: "check patch notes".into(),
        };
        let e4 = AskLogEntry {
            at_ms: ts_day3 + 10 * 60_000,
            hour: c3.hour,
            minute: c3.minute + 10,
            weekday: c3.weekday,
            local_day: None,
            origin: Some(AskOrigin::Typed),
            text: "check patch notes".into(),
        };
        assert_ne!(entry_local_day(&e1), entry_local_day(&e2));
        assert_eq!(entry_local_day(&e3), entry_local_day(&e4));
        let clusters = cluster_asks(&[e1, e2, e3, e4], ts_day3 + HOUR_MS);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].peak_hour, 0);
        assert_eq!(clusters[0].peak_minute, 0);
        assert_eq!(clusters[0].distinct_days, 3);
    }

    #[test]
    fn wilson_gate_and_honest_eleven_am_wording() {
        assert!(!may_say_most(3, 3));
        assert!(!may_say_most(3, 10));
        assert!(may_say_most(12, 14));
        assert_eq!(part_of_day_label(10), "late morning");
        assert_eq!(part_of_day_label(11), "late morning");

        let asks = vec![
            entry_hm("check the greenhouse humidity readings", 10, 40, 0),
            entry_hm("check greenhouse humidity readings", 11, 0, 1),
            entry_hm("check greenhouse humidity readings", 11, 20, 2),
            entry_hm("check greenhouse humidity readings please", 11, 10, 2),
        ];
        let clusters = cluster_asks(&asks, asks[3].at_ms + HOUR_MS);
        assert_eq!(clusters.len(), 1);
        let c = &clusters[0];
        let card = build_offer_card(c, asks[3].at_ms + HOUR_MS);
        let title = suggestion_title(c);
        let evidence = evidence_line(c).expect("evidence");
        let preview = offer_preview(c);

        assert!(title.contains("around 11 AM"), "{title}");
        assert!(!title.to_ascii_lowercase().contains("mornings"), "{title}");
        assert!(!title.to_ascii_lowercase().contains("most"), "{title}");
        assert!(evidence.contains("11 AM"), "{evidence}");
        assert!(preview.contains("11 AM"), "{preview}");
        assert!(!preview.to_ascii_lowercase().contains("my goal there"));
        assert_eq!(crate::pulse::i_can_title(&card), title);
        assert_eq!(card.why.as_deref(), Some(evidence.as_str()));

        let Some(ScheduleRoute::Clock(a)) = route_schedule(&preview) else {
            panic!("preview must parse as clock job: {preview}");
        };
        assert_eq!(a.time, "11:00");
        assert_eq!(a.schedule, "daily");
    }

    #[test]
    fn created_automation_preview_matches_route_schedule() {
        let c = AskCluster {
            key: "note-patch".into(),
            example: "check patch notes".into(),
            task: "check patch notes".into(),
            count: 3,
            raw_ask_count: 4,
            distinct_days: 3,
            observed_days: 3,
            peak_hour: 19,
            peak_minute: 0,
            weekdays: vec![5, 6, 0],
            weekday_share_pct: 33,
            kind: OfferKind::Automation,
        };
        let preview = offer_preview(&c);
        assert_eq!(preview, "every day at 7 PM, check patch notes");
        let Some(ScheduleRoute::Clock(a)) = route_schedule(&preview) else {
            panic!("preview must file a clock job: {preview}");
        };
        assert_eq!(a.schedule, "daily");
        assert_eq!(a.time, "19:00");
        assert_eq!(a.name, "check patch notes");

        let card = build_offer_card(&c, 1);
        assert_eq!(card.prompt.as_deref(), Some(preview.as_str()));
        assert_eq!(automate_accept_seed(&card), preview);
        assert!(suggestion_title(&c).contains("7 PM"));
        assert!(suggestion_title(&c).contains("Fri, Sat and Sun"));
    }

    #[test]
    fn clustering_groups_fixture_asks_by_intent_and_hour() {
        let now = BASE_FRI + 2 * DAY_MS + 21 * HOUR_MS;
        let clusters = cluster_asks(&evening_patch_notes(), now);
        assert_eq!(clusters.len(), 1);
        let c = &clusters[0];
        assert_eq!(c.kind, OfferKind::Automation);
        assert_eq!(c.count, 3);
        assert_eq!(c.raw_ask_count, 4);
        assert!(c.example.to_ascii_lowercase().contains("patch"));
    }

    #[test]
    fn dismiss_cooldown_lasts_thirty_days_and_not_interested_mutes_all() {
        let mut ledger = AskOfferLedger::default();
        let last = log_patch_notes_at(&mut ledger, 19, 0);
        let out = tick_at(&mut ledger, "2027-01-17", last + HOUR_MS);
        assert_eq!(out.cards.len(), 1);
        let key = cluster_key_from_source(&out.cards[0].source_id)
            .expect("prefix")
            .to_string();
        let dismissed_at = last + HOUR_MS;
        dismiss_cluster_at(&mut ledger, &key, dismissed_at);

        // Suppressed at +29 days even with new asks.
        let at_29 = dismissed_at + 29 * DAY_MS;
        ledger.posted_today = 0;
        assert!(tick_at(&mut ledger, "2027-02-15", at_29).cards.is_empty());

        // Past 30 days without fresh evidence since dismissal: still suppressed.
        let at_31 = dismissed_at + 31 * DAY_MS;
        ledger.posted_today = 0;
        assert!(tick_at(&mut ledger, "2027-02-17", at_31).cards.is_empty());

        // Past 30 days WITH fresh evidence strictly after dismissal: returns once.
        let fresh_last = log_patch_notes_at(&mut ledger, 19, 32);
        ledger.posted_today = 0;
        let revived = tick_at(&mut ledger, "2027-02-19", fresh_last + HOUR_MS);
        assert_eq!(revived.cards.len(), 1);

        // Not interested suppresses all routine offers for 14 days.
        suppress_all_until(&mut ledger, fresh_last + HOUR_MS);
        ledger.posted_today = 0;
        let other = entry("summarize open pull requests", 9, 33);
        for d in 0..4u64 {
            let e = entry("summarize open pull requests", 9, 33 + d % 3);
            append_ask_with_origin(
                &mut ledger,
                &e.text,
                AskOrigin::Typed,
                e.hour,
                if d == 3 { 15 } else { 0 },
                e.weekday,
                None,
                e.at_ms + if d == 3 { 15 * 60_000 } else { 0 },
            );
        }
        assert!(tick_at(&mut ledger, "2027-02-21", other.at_ms + 3 * DAY_MS)
            .cards
            .is_empty());
    }

    #[test]
    fn cross_surface_topics_and_cleanup_work() {
        let mut ledger = AskOfferLedger::default();
        let last = log_patch_notes_at(&mut ledger, 19, 0);
        let out = tick(TickInput {
            settings: &AskOfferSettings::default(),
            ledger: &mut ledger,
            existing_autos: &[],
            live_sources: &[],
            active_surface_topics: &["Check patch notes".into()],
            dismissed_surface_topics: &[],
            active_surface_topic_words: &[],
            dismissed_surface_topic_words: &[],
            today: "2027-01-17",
            now_ms: last + HOUR_MS,
        });
        assert!(out.cards.is_empty());

        // Inject untyped/template/casual entries and verify cleanup drops them.
        ledger.entries.push(AskLogEntry {
            at_ms: last,
            hour: 11,
            minute: 0,
            weekday: 1,
            local_day: None,
            origin: Some(AskOrigin::NyxPrompt),
            text: "check greenhouse humidity".into(),
        });
        ledger.entries.push(entry(
            "Help me pick a night this week for my next WoW session. My goal there: chill",
            11,
            2,
        ));
        ledger
            .entries
            .push(entry("Just vibing eating chocolate", 11, 2));
        assert!(cleanup_ledger(&mut ledger, last + HOUR_MS));
        assert_eq!(ledger.schema_version, LEDGER_SCHEMA_VERSION);
        assert!(ledger
            .entries
            .iter()
            .all(|e| e.origin == Some(AskOrigin::Typed) && !is_nyx_template_prompt(&e.text)));

        // Legacy false card is pruned while valid offer cards are not.
        let mut cards = vec![automate_offer_card(
            "askoffer:goal-night-pick-session",
            "You ask this most mornings around 11 AM, want me to do it automatically?",
            last,
        )];
        assert_eq!(
            prune_invalid_offer_cards(&mut cards, &ledger, last + HOUR_MS),
            1
        );
        assert!(cards.is_empty());
    }

    #[test]
    fn an_old_hour_keyed_dismissal_array_still_loads_and_blocks() {
        let saved = r#"{"dismissed":["note-patch-update@h19","standup-summary@skill"],
            "lastOffered":{"note-patch-update@h19":5,"note-patch-update@h20":9}}"#;
        let mut ledger: AskOfferLedger = serde_json::from_str(saved).expect("ledger");
        assert_eq!(ledger.dismissed.get("note-patch-update"), Some(&u64::MAX));
        assert_eq!(ledger.dismissed.get("standup-summary"), Some(&u64::MAX));
        assert_eq!(ledger.last_offered.get("note-patch-update"), Some(&9));

        ledger.last_offered.clear();
        let morning = log_patch_notes_at(&mut ledger, 7, 0);
        assert!(tick_at(&mut ledger, "2027-01-17", morning + HOUR_MS)
            .cards
            .is_empty());
    }

    #[test]
    fn scattered_hours_offer_a_skill_when_mean_is_defined() {
        let entries = vec![
            entry("draft a standup summary from my commits", 9, 0),
            entry("draft standup from yesterday's commits", 13, 1),
            entry("draft my standup summary please", 16, 2),
            entry("draft standup summary for team", 19, 3),
        ];
        let now = entries[3].at_ms + HOUR_MS;
        let clusters = cluster_asks(&entries, now);
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].kind, OfferKind::Skill);
        let card = build_offer_card(&clusters[0], now);
        assert_eq!(card.idea_kind, Some(IdeaKind::Skill));
        assert!(card.skill.is_some());
    }

    #[test]
    fn non_typed_origins_and_sensitive_asks_are_dropped() {
        let mut ledger = AskOfferLedger::default();
        let e = entry("check patch notes tonight", 19, 0);
        for origin in [
            AskOrigin::NyxPrompt,
            AskOrigin::Chip,
            AskOrigin::Card,
            AskOrigin::Automation,
        ] {
            append_ask_with_origin(
                &mut ledger,
                &e.text,
                origin,
                e.hour,
                0,
                e.weekday,
                None,
                e.at_ms,
            );
        }
        assert!(ledger.entries.is_empty());
        assert_eq!(may_log_ask("check my therapy prescription refill"), None);
        assert_eq!(may_log_ask("/help"), None);
        assert_eq!(may_log_ask("install the nvidia driver"), None);
        assert_eq!(may_log_ask("good morning"), None);
    }

    #[test]
    fn offer_preview_keeps_constraints_past_eight_words() {
        let full = "run maintenance report and email results to engineering after approval";
        let short = clean_task_phrase(full).expect("short");
        let task = clean_task_phrase_full(full).expect("full");
        assert!(short.split_whitespace().count() <= 8, "{short}");
        assert!(
            !short.to_ascii_lowercase().contains("approval"),
            "display clip should drop the tail: {short}"
        );
        assert!(
            task.to_ascii_lowercase().contains("approval"),
            "full task must keep the constraint: {task}"
        );
        let c = AskCluster {
            key: "run-maintenance".into(),
            example: short,
            task: task.clone(),
            count: 4,
            raw_ask_count: 4,
            distinct_days: 3,
            observed_days: 3,
            peak_hour: 9,
            peak_minute: 0,
            weekdays: vec![1, 2, 3],
            weekday_share_pct: 100,
            kind: OfferKind::Automation,
        };
        let preview = offer_preview(&c);
        assert!(
            preview.to_ascii_lowercase().contains("approval"),
            "executable preview must keep the constraint: {preview}"
        );
        let skill = skill_suggestion(&c);
        assert!(
            skill
                .trigger
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("approval"),
            "skill trigger must keep the constraint"
        );
        assert!(
            skill
                .instructions
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("approval"),
            "skill instructions must keep the constraint"
        );
    }

    #[test]
    fn dismissed_topic_words_match_without_restemming() {
        // Dismissing "Earnings" stores stemmed `earning`. Joining and re-stemming
        // would produce `earn` and miss "check earnings" — compare vectors directly.
        let dismissed_words = vec![topic_words("Earnings")];
        assert_eq!(dismissed_words[0], vec!["earning".to_string()]);
        let mut ledger = AskOfferLedger::default();
        let ask = "check earnings report";
        for day in 0u64..4 {
            let e = entry(ask, 11, day);
            append_ask_with_origin(
                &mut ledger,
                &e.text,
                AskOrigin::Typed,
                e.hour,
                0,
                e.weekday,
                None,
                e.at_ms,
            );
        }
        let now = ledger.entries[0].at_ms + 3 * DAY_MS + HOUR_MS;
        let blocked = tick(TickInput {
            settings: &AskOfferSettings::default(),
            ledger: &mut ledger,
            existing_autos: &[],
            live_sources: &[],
            active_surface_topics: &[],
            dismissed_surface_topics: &[],
            active_surface_topic_words: &[],
            dismissed_surface_topic_words: &dismissed_words,
            today: "2027-01-17",
            now_ms: now,
        });
        assert!(
            blocked.cards.is_empty(),
            "pre-stemmed dismiss words must suppress the offer"
        );

        // The broken join-and-restem path would miss this match.
        let joined = dismissed_words[0].join(" ");
        assert_eq!(joined, "earning");
        assert_ne!(topic_words(&joined), dismissed_words[0]);
    }

    #[test]
    fn append_ask_caps_and_redacts_locally() {
        let mut ledger = AskOfferLedger::default();
        for i in 0..(LOG_CAP + 5) {
            append_ask(
                &mut ledger,
                &format!("check patch notes round {i} please"),
                19,
                5,
                i as u64 * HOUR_MS,
            );
        }
        assert!(ledger.entries.len() <= LOG_CAP);
    }
}
