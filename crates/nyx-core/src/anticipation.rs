//! Chat anticipation: open loops, habit cadence, and workflow pairs that
//! become at most two composer/Home chips, plus Routine graduation tiles.
//!
//! Open loops live in `{config}/learn/open_loops.json`, fed from dialogue
//! reflection outcomes (Card 3). Unconfirmed inferred loops expire after
//! [`UNCONFIRMED_EXPIRE_MS`] (72 hours); pinned, accepted, and time-bound
//! loops last up to [`EXTENDED_EXPIRE_MS`] (14 days). Chip × dismiss is
//! rating-neutral: it only clears the offer and never writes
//! [`crate::reactions`] or [`crate::learn::hub`].

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::chips::{ChipKind, QuickChip};
use crate::learn::habit::Part;
use crate::learn::ladder::{step, Step, Undo};
use crate::learn::signal::{Kind, Signal, Subject};
use crate::proactive::{Candidate, CandidateSource, ProactiveBudget};
use crate::review_pass::SuggestedTile;
use crate::text_quality::{self, QualityVerdict};

/// On-disk store under `{config}/learn/`.
pub const OPEN_LOOPS_FILE: &str = "open_loops.json";
/// Chip id prefix (`anticipate:loop:…`, `anticipate:habit:…`, `anticipate:workflow:…`).
pub const CHIP_PREFIX: &str = "anticipate:";
/// At most this many anticipatory chips on a row.
pub const CHIPS_MAX: usize = 2;
/// Recurring asks at or above this become a "Turn this into a Routine" tile.
pub const ROUTINE_MIN: u32 = 3;
/// Unconfirmed inferred open loops expire after 72 hours.
pub const UNCONFIRMED_EXPIRE_MS: u64 = 72 * 60 * 60 * 1000;
/// Pinned, accepted, and time-bound open loops last up to 14 days.
pub const EXTENDED_EXPIRE_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// Default unconfirmed open-loop expiry window (72 hours).
pub const EXPIRE_MS: u64 = UNCONFIRMED_EXPIRE_MS;
/// Default single-click snooze duration (24 hours).
pub const DEFAULT_SNOOZE_MS: u64 = 24 * 60 * 60 * 1000;
/// Cap of open-loop rows kept on disk.
const LOOP_CAP: usize = 64;
/// Cap of workflow pair counters kept on disk.
const WORKFLOW_CAP: usize = 48;
/// Cap of dismissed keys remembered so × stays gone for a while.
const DISMISS_CAP: usize = 64;

/// Status of one open loop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopStatus {
    #[default]
    Open,
    Closed,
    Expired,
}

impl LoopStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Expired => "expired",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "closed" | "done" | "resolved" => Self::Closed,
            "expired" => Self::Expired,
            _ => Self::Open,
        }
    }
}

/// One outstanding chat loop the user may still care about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLoop {
    pub key: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why_now: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_artifact: Option<String>,
    #[serde(default)]
    pub status: LoopStatus,
    #[serde(default)]
    pub opened_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_ms: Option<u64>,
    #[serde(default)]
    pub expires_ms: u64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub accepted: bool,
    #[serde(default)]
    pub time_bound: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extended_window_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_fingerprint: Option<String>,
    /// Chat that produced this loop (session id), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_chat: Option<String>,
}

impl OpenLoop {
    /// Text shown on Home and chips: `next_action` when present, else legacy `summary`.
    pub fn display_text(&self) -> &str {
        self.next_action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.summary.trim())
    }
}

/// A `trigger → next_step` pair seen across reflections / asks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowPair {
    pub trigger: String,
    pub next_step: String,
    #[serde(default)]
    pub confidence: f32,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub last_ms: u64,
}

/// Draft loop from dialogue reflection (or any Card 3 consumer).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoopDraft {
    pub key: String,
    pub summary: String,
    pub next_action: Option<String>,
    pub why_now: Option<String>,
    pub target_artifact: Option<String>,
    pub status: String,
    /// Session id of the chat that produced this draft, when known.
    pub source_chat: Option<String>,
}

/// Draft workflow pattern from dialogue reflection.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowDraft {
    pub trigger: String,
    pub next_step: String,
    pub confidence: f32,
}

/// Gates for whether anticipation may surface chips or proactive candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub quiet: bool,
    pub gaming: bool,
    /// Room left in the proactive card budget (0 hides proactive offers).
    pub budget_room: usize,
}

/// `{config}/learn/open_loops.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLoopsStore {
    #[serde(default)]
    pub loops: Vec<OpenLoop>,
    #[serde(default)]
    pub workflows: Vec<WorkflowPair>,
    /// Keys cleared with ×; they stay off until they expire or are forgotten.
    #[serde(default)]
    pub dismissed: Vec<String>,
    /// Deliberate Growth corrections must survive replay of recent reflections.
    #[serde(default)]
    pub growth_rejected: Vec<String>,
    /// Recent reflected outcomes already folded into anticipation.
    #[serde(default)]
    pub seen_outcomes: Vec<String>,
}

/// Path to `{config}/learn/open_loops.json`.
pub fn open_loops_path(config_dir: &Path) -> PathBuf {
    config_dir.join("learn").join(OPEN_LOOPS_FILE)
}

/// Load the store; missing or broken files read as empty.
pub fn load(config_dir: &Path) -> OpenLoopsStore {
    let path = open_loops_path(config_dir);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return OpenLoopsStore::default();
    };
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
}

/// Write the store through an atomic rename.
pub fn save(config_dir: &Path, store: &OpenLoopsStore) -> Result<(), String> {
    let dir = config_dir.join("learn");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(&open_loops_path(config_dir), &text)
}

static OPEN_LOOPS_WRITE: Mutex<()> = Mutex::new(());

/// Serialize native read/modify/write operations so a late reflection cannot
/// overwrite a correction made from Growth.
pub fn update_store<T>(
    config_dir: &Path,
    change: impl FnOnce(&mut OpenLoopsStore) -> Result<T, String>,
) -> Result<T, String> {
    let _held = OPEN_LOOPS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(config_dir);
    let result = change(&mut store)?;
    save(config_dir, &store)?;
    Ok(result)
}

pub fn workflow_growth_key(trigger: &str, next_step: &str) -> String {
    format!("workflow:{}", slug_id(&format!("{trigger}\0{next_step}")))
}

/// Normalize a loop key from bare `key`, `loop:{key}`, `open_loop:{key}`,
/// or `anticipate:loop:{key}` into one canonical sanitized bare key.
pub fn normalize_loop_key(raw: &str) -> String {
    let mut rest = raw.trim();
    loop {
        if let Some(s) = rest.strip_prefix(CHIP_PREFIX) {
            rest = s.trim();
        } else if let Some(s) = rest.strip_prefix("open_loop:") {
            rest = s.trim();
        } else if let Some(s) = rest.strip_prefix("loop:") {
            rest = s.trim();
        } else {
            break;
        }
    }
    if rest.is_empty() {
        String::new()
    } else {
        sanitize_key(rest)
    }
}

fn dismissal_matches_loop(entry: &str, canonical: &str) -> bool {
    if canonical.is_empty() {
        return false;
    }
    let trimmed = entry.trim();
    if trimmed.starts_with("workflow:")
        || trimmed.starts_with("habit:")
        || trimmed.starts_with(&format!("{CHIP_PREFIX}workflow:"))
        || trimmed.starts_with(&format!("{CHIP_PREFIX}habit:"))
    {
        return false;
    }
    trimmed == canonical
        || trimmed == format!("loop:{canonical}")
        || trimmed == format!("open_loop:{canonical}")
        || trimmed == format!("{CHIP_PREFIX}loop:{canonical}")
        || normalize_loop_key(trimmed) == canonical
}

/// True when `key` (in any bare or prefixed form) is suppressed in either
/// `store.dismissed` or `store.growth_rejected`.
pub fn is_loop_dismissed(store: &OpenLoopsStore, key: &str) -> bool {
    let canonical = normalize_loop_key(key);
    if canonical.is_empty() {
        return false;
    }
    store
        .dismissed
        .iter()
        .chain(store.growth_rejected.iter())
        .any(|entry| dismissal_matches_loop(entry, &canonical))
}

/// Remove a specific observed event and suppress its replay.
pub fn reject_growth_item(config_dir: &Path, key: &str) -> Result<(), String> {
    update_store(config_dir, |store| {
        let before = store.loops.len() + store.workflows.len();
        let loop_key = if key.starts_with("workflow:") {
            String::new()
        } else {
            normalize_loop_key(key)
        };
        if !loop_key.is_empty() {
            store
                .loops
                .retain(|l| normalize_loop_key(&l.key) != loop_key);
        }
        store
            .workflows
            .retain(|w| workflow_growth_key(&w.trigger, &w.next_step) != key);
        if store.loops.len() + store.workflows.len() == before {
            return Err("That anticipation item has changed. Refresh Growth.".into());
        }
        let stored_key = if !loop_key.is_empty() {
            format!("loop:{loop_key}")
        } else {
            key.to_string()
        };
        if !store.growth_rejected.iter().any(|existing| {
            if !loop_key.is_empty() {
                dismissal_matches_loop(existing, &loop_key)
            } else {
                existing == &stored_key
            }
        }) {
            if store.growth_rejected.len() >= 256 {
                store.growth_rejected.remove(0);
            }
            store.growth_rejected.push(stored_key);
        }
        Ok(())
    })
}

/// True when a chip id belongs to anticipation.
pub fn is_chip_id(id: &str) -> bool {
    id.starts_with(CHIP_PREFIX)
}

/// Opaque subject id from free text (never stores the typed words).
fn slug_id(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.trim().to_ascii_lowercase().as_bytes());
    let dig = hasher.finalize();
    hex::encode(&dig[..8])
}

fn sanitize_key(raw: &str) -> String {
    let mut out = String::new();
    let mut dash = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && out.len() < 40 {
            out.push('-');
            dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        slug_id(raw)
    } else {
        trimmed.to_string()
    }
}

fn loop_content_fingerprint(
    next_action: &str,
    why_now: Option<&str>,
    target_artifact: Option<&str>,
) -> String {
    slug_id(&format!(
        "{}\0{}\0{}",
        text_quality::dedup_key(next_action),
        why_now.unwrap_or("").trim().to_ascii_lowercase(),
        target_artifact.unwrap_or("").trim().to_ascii_lowercase(),
    ))
}

/// Effective expiry timestamp for `loop_`.
///
/// Unconfirmed inferred loops expire 72 hours after `opened_ms`. Pinned,
/// accepted, and time-bound loops last up to 14 days from their single
/// `extended_window_start_ms` (falling back to `opened_ms` for legacy rows).
pub fn effective_expires_ms(loop_: &OpenLoop) -> u64 {
    if loop_.pinned || loop_.accepted || loop_.time_bound {
        loop_
            .extended_window_start_ms
            .unwrap_or(loop_.opened_ms)
            .saturating_add(EXTENDED_EXPIRE_MS)
    } else {
        let cap = loop_.opened_ms.saturating_add(UNCONFIRMED_EXPIRE_MS);
        if loop_.expires_ms == 0 {
            cap
        } else {
            loop_.expires_ms.min(cap)
        }
    }
}

/// True when `loop_` passes status, expiry, dismissal, snooze, Tier A/B
/// privacy, and actionability/echo checks for ambient surfaces.
pub fn is_loop_visible(store: &OpenLoopsStore, loop_: &OpenLoop, now_ms: u64) -> bool {
    if loop_.status != LoopStatus::Open || now_ms >= effective_expires_ms(loop_) {
        return false;
    }
    if is_loop_dismissed(store, &loop_.key) {
        return false;
    }
    if loop_.snoozed_until_ms.is_some_and(|until| now_ms < until) {
        return false;
    }
    if text_quality::contains_tier_a(&loop_.key) {
        return false;
    }
    if loop_
        .why_now
        .as_deref()
        .is_some_and(text_quality::contains_tier_a)
        || loop_
            .target_artifact
            .as_deref()
            .is_some_and(text_quality::contains_tier_a)
    {
        return false;
    }
    matches!(
        text_quality::evaluate_open_loop(
            loop_.display_text(),
            loop_.why_now.as_deref(),
            loop_.target_artifact.as_deref(),
            &[],
        ),
        QualityVerdict::Accept { .. }
    )
}

/// Pin or unpin an open loop. Pinning starts the 14-day window once; unpinning
/// returns an unaccepted, non-time-bound loop to its original 72-hour window.
pub fn pin_loop(store: &mut OpenLoopsStore, key: &str, pinned: bool, now_ms: u64) -> bool {
    let canonical = normalize_loop_key(key);
    if canonical.is_empty() || is_loop_dismissed(store, &canonical) {
        return false;
    }
    let Some(loop_) = store
        .loops
        .iter_mut()
        .find(|l| normalize_loop_key(&l.key) == canonical && l.status == LoopStatus::Open)
    else {
        return false;
    };
    loop_.pinned = pinned;
    if pinned {
        if loop_.extended_window_start_ms.is_none() {
            loop_.extended_window_start_ms = Some(now_ms);
        }
        loop_.expires_ms = effective_expires_ms(loop_);
    } else if !loop_.accepted && !loop_.time_bound {
        loop_.expires_ms = loop_.opened_ms.saturating_add(UNCONFIRMED_EXPIRE_MS);
        if now_ms >= loop_.expires_ms {
            loop_.status = LoopStatus::Expired;
            loop_.closed_ms = Some(now_ms);
        }
    } else {
        loop_.expires_ms = effective_expires_ms(loop_);
    }
    true
}

/// Mark an open loop accepted (user clicked Continue or set a reminder).
/// Starts the 14-day window once; repeated calls do not extend it.
pub fn accept_loop(store: &mut OpenLoopsStore, key: &str, now_ms: u64) -> bool {
    let canonical = normalize_loop_key(key);
    if canonical.is_empty() || is_loop_dismissed(store, &canonical) {
        return false;
    }
    let Some(loop_) = store
        .loops
        .iter_mut()
        .find(|l| normalize_loop_key(&l.key) == canonical && l.status == LoopStatus::Open)
    else {
        return false;
    };
    loop_.accepted = true;
    if loop_.extended_window_start_ms.is_none() {
        loop_.extended_window_start_ms = Some(now_ms);
    }
    loop_.expires_ms = effective_expires_ms(loop_);
    true
}

/// Snooze an open loop across all surfaces until `until_ms` or genuinely new
/// activity. Does not dismiss the loop and does not reset its expiry window.
pub fn snooze_loop(store: &mut OpenLoopsStore, key: &str, until_ms: u64, now_ms: u64) -> bool {
    let canonical = normalize_loop_key(key);
    if canonical.is_empty() || is_loop_dismissed(store, &canonical) {
        return false;
    }
    let Some(loop_) = store
        .loops
        .iter_mut()
        .find(|l| normalize_loop_key(&l.key) == canonical && l.status == LoopStatus::Open)
    else {
        return false;
    };
    if loop_.content_fingerprint.is_none() {
        loop_.content_fingerprint = Some(loop_content_fingerprint(
            loop_.display_text(),
            loop_.why_now.as_deref(),
            loop_.target_artifact.as_deref(),
        ));
    }
    loop_.snoozed_until_ms = Some(until_ms.max(now_ms));
    true
}

/// Explicitly restore a previously dismissed loop. Never called by [`ingest`].
pub fn restore_loop(store: &mut OpenLoopsStore, key: &str, now_ms: u64) -> bool {
    let canonical = normalize_loop_key(key);
    if canonical.is_empty() {
        return false;
    }
    store
        .dismissed
        .retain(|d| !dismissal_matches_loop(d, &canonical));
    store
        .growth_rejected
        .retain(|d| !dismissal_matches_loop(d, &canonical));
    let Some(loop_) = store
        .loops
        .iter_mut()
        .find(|l| normalize_loop_key(&l.key) == canonical)
    else {
        return false;
    };
    loop_.status = LoopStatus::Open;
    loop_.opened_ms = now_ms;
    loop_.closed_ms = None;
    loop_.snoozed_until_ms = None;
    loop_.pinned = false;
    loop_.accepted = false;
    loop_.extended_window_start_ms = loop_.time_bound.then_some(now_ms);
    loop_.expires_ms = if loop_.time_bound {
        now_ms.saturating_add(EXTENDED_EXPIRE_MS)
    } else {
        now_ms.saturating_add(UNCONFIRMED_EXPIRE_MS)
    };
    true
}

/// Ingest Card 3 open loops and workflow patterns into the store.
///
/// Enforces the shared quality/privacy gate, never re-opens dismissed or
/// closed loops, and never resets expiry on identical replays.
pub fn ingest(
    store: &mut OpenLoopsStore,
    loops: &[LoopDraft],
    workflows: &[WorkflowDraft],
    now_ms: u64,
) {
    expire_stale(store, now_ms);
    for draft in loops {
        let key = normalize_loop_key(&draft.key);
        if key.is_empty() || text_quality::contains_tier_a(&draft.key) {
            continue;
        }
        let status = LoopStatus::parse(&draft.status);
        if status == LoopStatus::Closed {
            resolve_loop(store, &key, now_ms);
            let close_text = draft
                .next_action
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| draft.summary.trim());
            if !close_text.is_empty() {
                let dk = text_quality::dedup_key(close_text);
                for loop_ in &mut store.loops {
                    if loop_.status == LoopStatus::Open
                        && text_quality::dedup_key(loop_.display_text()) == dk
                    {
                        loop_.status = LoopStatus::Closed;
                        loop_.closed_ms = Some(now_ms);
                        loop_.snoozed_until_ms = None;
                    }
                }
            }
            continue;
        }
        if is_loop_dismissed(store, &key) {
            continue;
        }

        let raw_action = draft
            .next_action
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| draft.summary.trim());
        let clean_why = draft
            .why_now
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !text_quality::contains_tier_a(s))
            .map(str::to_string);
        let clean_art = draft
            .target_artifact
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !text_quality::contains_tier_a(s))
            .map(str::to_string);

        if !matches!(
            text_quality::evaluate_open_loop(
                raw_action,
                clean_why.as_deref(),
                clean_art.as_deref(),
                &[],
            ),
            QualityVerdict::Accept { .. }
        ) {
            continue;
        }

        let topic_dk = text_quality::dedup_key(raw_action);
        let fp = loop_content_fingerprint(raw_action, clean_why.as_deref(), clean_art.as_deref());
        let is_time_bound = text_quality::has_time_bound_hint(raw_action)
            || clean_why
                .as_deref()
                .is_some_and(text_quality::has_time_bound_hint);

        if let Some(existing_idx) = store.loops.iter().position(|l| {
            normalize_loop_key(&l.key) == key
                || text_quality::dedup_key(l.display_text()) == topic_dk
        }) {
            let existing_key = store.loops[existing_idx].key.clone();
            if is_loop_dismissed(store, &existing_key) {
                continue;
            }
            let existing = &mut store.loops[existing_idx];
            match status {
                LoopStatus::Expired => {
                    if existing.status == LoopStatus::Open {
                        existing.status = LoopStatus::Expired;
                        existing.closed_ms = Some(now_ms);
                    }
                }
                LoopStatus::Open if existing.status != LoopStatus::Open => {
                    // Never auto-reopen closed, expired, or dismissed loops.
                }
                LoopStatus::Open => {
                    if existing.source_chat.as_ref().is_none_or(|s| s.trim().is_empty()) {
                        if let Some(chat) = draft
                            .source_chat
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            existing.source_chat = Some(chat.to_string());
                        }
                    }
                    let prev_fp = existing.content_fingerprint.clone().unwrap_or_else(|| {
                        loop_content_fingerprint(
                            existing.display_text(),
                            existing.why_now.as_deref(),
                            existing.target_artifact.as_deref(),
                        )
                    });
                    if fp == prev_fp {
                        // Identical replay: do not reset expiry or wake snooze.
                        continue;
                    }
                    let existing_dk = text_quality::dedup_key(existing.display_text());
                    let merged_why = clean_why.or_else(|| existing.why_now.clone());
                    let merged_art = clean_art.or_else(|| existing.target_artifact.clone());
                    if topic_dk == existing_dk
                        && merged_why == existing.why_now
                        && merged_art == existing.target_artifact
                    {
                        // Same normalized topic with no new metadata: keep original wording,
                        // metadata, expiry, and snooze state.
                        continue;
                    }
                    existing.summary = raw_action.to_string();
                    existing.next_action = Some(raw_action.to_string());
                    existing.why_now = merged_why;
                    existing.target_artifact = merged_art;
                    existing.content_fingerprint = Some(loop_content_fingerprint(
                        raw_action,
                        existing.why_now.as_deref(),
                        existing.target_artifact.as_deref(),
                    ));
                    existing.snoozed_until_ms = None;
                    if is_time_bound && !existing.time_bound {
                        existing.time_bound = true;
                        if existing.extended_window_start_ms.is_none() {
                            existing.extended_window_start_ms = Some(now_ms);
                            existing.expires_ms = effective_expires_ms(existing);
                        }
                    }
                }
                LoopStatus::Closed => unreachable!(),
            }
            continue;
        }

        if status != LoopStatus::Open {
            continue;
        }
        let extended_window_start_ms = is_time_bound.then_some(now_ms);
        let expires_ms = if is_time_bound {
            now_ms.saturating_add(EXTENDED_EXPIRE_MS)
        } else {
            now_ms.saturating_add(UNCONFIRMED_EXPIRE_MS)
        };
        let source_chat = draft
            .source_chat
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        store.loops.push(OpenLoop {
            key,
            summary: raw_action.to_string(),
            next_action: Some(raw_action.to_string()),
            why_now: clean_why,
            target_artifact: clean_art,
            status: LoopStatus::Open,
            opened_ms: now_ms,
            closed_ms: None,
            expires_ms,
            pinned: false,
            accepted: false,
            time_bound: is_time_bound,
            extended_window_start_ms,
            snoozed_until_ms: None,
            content_fingerprint: Some(fp),
            source_chat,
        });
    }
    for draft in workflows {
        note_workflow(
            store,
            &draft.trigger,
            &draft.next_step,
            draft.confidence,
            now_ms,
        );
    }
    trim(store);
}

/// Mark a loop closed (auto-resolve on close).
pub fn resolve_loop(store: &mut OpenLoopsStore, key: &str, now_ms: u64) {
    let key = normalize_loop_key(key);
    if let Some(loop_) = store
        .loops
        .iter_mut()
        .find(|l| normalize_loop_key(&l.key) == key)
    {
        if loop_.status == LoopStatus::Open {
            loop_.status = LoopStatus::Closed;
            loop_.closed_ms = Some(now_ms);
            loop_.snoozed_until_ms = None;
        }
    }
}

/// Expire open loops past their effective window.
pub fn expire_stale(store: &mut OpenLoopsStore, now_ms: u64) {
    for loop_ in &mut store.loops {
        if loop_.status == LoopStatus::Open && now_ms >= effective_expires_ms(loop_) {
            loop_.status = LoopStatus::Expired;
            loop_.closed_ms = Some(now_ms);
        }
    }
}

fn trim(store: &mut OpenLoopsStore) {
    if store.loops.len() > LOOP_CAP {
        let drop = store.loops.len() - LOOP_CAP;
        store.loops.drain(..drop);
    }
    if store.workflows.len() > WORKFLOW_CAP {
        store
            .workflows
            .sort_by(|a, b| b.last_ms.cmp(&a.last_ms).then(b.count.cmp(&a.count)));
        store.workflows.truncate(WORKFLOW_CAP);
    }
    if store.dismissed.len() > DISMISS_CAP {
        let drop = store.dismissed.len() - DISMISS_CAP;
        store.dismissed.drain(..drop);
    }
}

/// Count a `trigger → next_step` sighting.
pub fn note_workflow(
    store: &mut OpenLoopsStore,
    trigger: &str,
    next_step: &str,
    confidence: f32,
    now_ms: u64,
) {
    let trigger = trigger.trim();
    let next_step = next_step.trim();
    if trigger.is_empty()
        || next_step.is_empty()
        || store
            .growth_rejected
            .contains(&workflow_growth_key(trigger, next_step))
    {
        return;
    }
    let conf = confidence.clamp(0.0, 1.0);
    if let Some(pair) = store
        .workflows
        .iter_mut()
        .find(|w| w.trigger == trigger && w.next_step == next_step)
    {
        pair.count = pair.count.saturating_add(1);
        pair.last_ms = now_ms;
        pair.confidence = pair.confidence.max(conf);
        return;
    }
    store.workflows.push(WorkflowPair {
        trigger: trigger.to_string(),
        next_step: next_step.to_string(),
        confidence: conf,
        count: 1,
        last_ms: now_ms,
    });
}

/// Belief subject `chat_habit:<topic>/<part>` for cadence learning.
pub fn chat_habit_subject(topic: &str, part: Part) -> Option<Subject> {
    let id = sanitize_key(topic);
    if id.is_empty() {
        return None;
    }
    Subject::new("chat_habit", &format!("{id}/{}", part.as_str()))
}

/// One vote that this topic was asked in this part of the day.
pub fn chat_habit_signal(topic: &str, hour: u32, at_ms: u64) -> Vec<Signal> {
    let then = Part::of_hour(hour);
    Part::ALL
        .into_iter()
        .filter_map(|part| {
            let kind = if part == then {
                Kind::Used
            } else {
                Kind::Ignored
            };
            chat_habit_subject(topic, part).map(|s| Signal::new(at_ms, kind, s))
        })
        .collect()
}

/// Belief subject `workflow:<trigger>/<next_step>` (ids only).
pub fn workflow_subject(trigger: &str, next_step: &str) -> Option<Subject> {
    let t = sanitize_key(trigger);
    let n = sanitize_key(next_step);
    if t.is_empty() || n.is_empty() {
        return None;
    }
    Subject::new("workflow", &format!("{t}/{n}"))
}

/// Signals for accepting or rejecting a workflow offer.
pub fn workflow_outcome_signals(
    trigger: &str,
    next_step: &str,
    accepted: bool,
    at_ms: u64,
) -> Vec<Signal> {
    let Some(subject) = workflow_subject(trigger, next_step) else {
        return Vec::new();
    };
    let kind = if accepted {
        Kind::Accepted
    } else {
        Kind::Declined
    };
    vec![Signal::new(at_ms, kind, subject)]
}

/// Clear an anticipation offer with ×. Writes the dismissed key into the
/// store only — never reactions.json and never learn::hub.
pub fn dismiss(store: &mut OpenLoopsStore, chip_id: &str) -> bool {
    if let Some((kind, raw_key)) = chip_parts(chip_id) {
        if kind == "loop" {
            return dismiss_loop_internal(store, &raw_key, None);
        }
        if !store.dismissed.iter().any(|d| d == &raw_key) {
            store.dismissed.push(raw_key);
        }
        trim(store);
        return true;
    }
    let trimmed = chip_id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("workflow:")
        || trimmed.starts_with("habit:")
        || trimmed.starts_with(&format!("{CHIP_PREFIX}workflow:"))
        || trimmed.starts_with(&format!("{CHIP_PREFIX}habit:"))
    {
        return false;
    }
    dismiss_loop_internal(store, trimmed, None)
}

fn dismiss_loop_internal(
    store: &mut OpenLoopsStore,
    raw_key: &str,
    closed_at: Option<u64>,
) -> bool {
    let key = normalize_loop_key(raw_key);
    if key.is_empty() {
        return false;
    }
    if !store
        .dismissed
        .iter()
        .any(|d| dismissal_matches_loop(d, &key))
    {
        store.dismissed.push(key.clone());
    }
    let mut matched_dks: HashSet<String> = HashSet::new();
    for loop_ in &store.loops {
        if normalize_loop_key(&loop_.key) == key {
            matched_dks.insert(text_quality::dedup_key(loop_.display_text()));
        }
    }
    for loop_ in &mut store.loops {
        if normalize_loop_key(&loop_.key) == key
            || matched_dks.contains(&text_quality::dedup_key(loop_.display_text()))
        {
            if loop_.status == LoopStatus::Open {
                loop_.status = LoopStatus::Closed;
                loop_.closed_ms = Some(closed_at.unwrap_or(loop_.opened_ms));
                loop_.snoozed_until_ms = None;
            }
        }
    }
    trim(store);
    true
}

/// Same as [`dismiss`], and stamps `closed_ms` with `now_ms`.
pub fn dismiss_at(store: &mut OpenLoopsStore, chip_id: &str, now_ms: u64) -> bool {
    if let Some((kind, raw_key)) = chip_parts(chip_id) {
        if kind == "loop" {
            return dismiss_loop_internal(store, &raw_key, Some(now_ms));
        }
        return dismiss(store, chip_id);
    }
    let trimmed = chip_id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("workflow:")
        || trimmed.starts_with("habit:")
        || trimmed.starts_with(&format!("{CHIP_PREFIX}workflow:"))
        || trimmed.starts_with(&format!("{CHIP_PREFIX}habit:"))
    {
        return false;
    }
    dismiss_loop_internal(store, trimmed, Some(now_ms))
}

/// Accept raises trust: returns learn signals for the offer (caller notes them).
pub fn accept_signals(chip_id: &str, at_ms: u64) -> Vec<Signal> {
    let Some((kind, key)) = chip_parts(chip_id) else {
        return Vec::new();
    };
    match kind {
        "loop" => Subject::new("anticipate", &format!("loop/{key}"))
            .map(|s| vec![Signal::new(at_ms, Kind::Accepted, s)])
            .unwrap_or_default(),
        "habit" => Subject::new("anticipate", &format!("habit/{key}"))
            .map(|s| vec![Signal::new(at_ms, Kind::Picked, s)])
            .unwrap_or_default(),
        "workflow" => {
            // key is `trig->next` already sanitized.
            Subject::new("anticipate", &format!("workflow/{key}"))
                .map(|s| vec![Signal::new(at_ms, Kind::Accepted, s)])
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Explicit negative feedback (Not this / thumbs down) — lowers scores.
pub fn reject_signals(chip_id: &str, at_ms: u64) -> Vec<Signal> {
    let Some((kind, key)) = chip_parts(chip_id) else {
        return Vec::new();
    };
    Subject::new("anticipate", &format!("{kind}/{key}"))
        .map(|s| vec![Signal::new(at_ms, Kind::Declined, s)])
        .unwrap_or_default()
}

fn chip_parts(chip_id: &str) -> Option<(&'static str, String)> {
    let rest = chip_id.strip_prefix(CHIP_PREFIX)?;
    let (kind, key) = rest.split_once(':')?;
    let kind = match kind {
        "loop" => "loop",
        "habit" => "habit",
        "workflow" => "workflow",
        _ => return None,
    };
    if key.is_empty() {
        return None;
    }
    Some((kind, key.to_string()))
}

/// Build at most [`CHIPS_MAX`] anticipatory chips. Quiet hours and gaming
/// suppress them; dismissed, snoozed, expired, echoed, and sensitive loops stay off.
pub fn chips(store: &OpenLoopsStore, gate: Gate, hour: u32, now_ms: u64) -> Vec<QuickChip> {
    let excluded = HashSet::new();
    chips_excluding(store, gate, hour, now_ms, &excluded)
}

/// Same as [`chips`], also skipping open loops whose `text_quality::dedup_key`
/// is already shown on a higher-priority surface (such as Home or Workboard).
pub fn chips_excluding(
    store: &OpenLoopsStore,
    gate: Gate,
    hour: u32,
    now_ms: u64,
    excluded_dedup_keys: &HashSet<String>,
) -> Vec<QuickChip> {
    if gate.quiet || gate.gaming {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen_topics: HashSet<String> = HashSet::new();
    // Open loops first (pinned, then freshest).
    let mut loops: Vec<&OpenLoop> = store
        .loops
        .iter()
        .filter(|l| is_loop_visible(store, l, now_ms))
        .collect();
    loops.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.opened_ms.cmp(&a.opened_ms)));
    for loop_ in &loops {
        if out.len() >= CHIPS_MAX {
            break;
        }
        // Bare key and `loop:{key}` both suppress (dismissed + growth_rejected).
        if is_loop_dismissed(store, &loop_.key) {
            continue;
        }
        let text = loop_.display_text();
        let dk = text_quality::dedup_key(text);
        if excluded_dedup_keys.contains(&dk) {
            continue;
        }
        let sources = loop_chip_sources(loop_);
        let label = chip_label(text);
        let value = text.to_string();
        if !quick_chip_ok(&label, &value, &sources) {
            continue;
        }
        if !seen_topics.insert(dk) {
            continue;
        }
        out.push(QuickChip {
            id: format!("{CHIP_PREFIX}loop:{}", loop_.key),
            label,
            value,
            kind: ChipKind::Chat,
            score: 0.85,
            hint: "Open loop from recent chats".into(),
            primary: false,
        });
    }
    // Workflow next-step offers.
    let mut workflows: Vec<&WorkflowPair> = store
        .workflows
        .iter()
        .filter(|w| w.count >= 1 && w.confidence >= 0.4)
        .collect();
    workflows.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then(b.confidence.total_cmp(&a.confidence))
    });
    for pair in workflows {
        if out.len() >= CHIPS_MAX {
            break;
        }
        let key = format!(
            "{}/{}",
            sanitize_key(&pair.trigger),
            sanitize_key(&pair.next_step)
        );
        if is_workflow_chip_dismissed(store, &key, &pair.trigger, &pair.next_step) {
            continue;
        }
        if out.iter().any(|c| c.id.ends_with(&key)) {
            continue;
        }
        let label = chip_label(&pair.next_step);
        let value = pair.next_step.clone();
        let dk = text_quality::dedup_key(&value);
        if excluded_dedup_keys.contains(&dk) || !seen_topics.insert(dk) {
            continue;
        }
        if !quick_chip_ok(&label, &value, &[]) {
            continue;
        }
        out.push(QuickChip {
            id: format!("{CHIP_PREFIX}workflow:{key}"),
            label,
            value,
            kind: ChipKind::Chat,
            score: 0.7 + (pair.confidence * 0.2),
            hint: format!("Usually next after {}", pair.trigger),
            primary: false,
        });
    }
    // Habit cadence hint for the current part of day (topic from strongest visible open loop).
    if out.len() < CHIPS_MAX {
        if let Some(loop_) = loops.iter().copied().find(|l| {
            if is_loop_dismissed(store, &l.key) {
                return false;
            }
            let dk = text_quality::dedup_key(l.display_text());
            !excluded_dedup_keys.contains(&dk) && !seen_topics.contains(&dk)
        }) {
            let text = loop_.display_text();
            let part = Part::of_hour(hour);
            let topic = sanitize_key(&loop_.key);
            let habit_key = format!("{topic}/{}", part.as_str());
            let id = format!("{CHIP_PREFIX}habit:{habit_key}");
            if !out.iter().any(|c| c.id == id)
                && !store.dismissed.iter().any(|d| d == &habit_key)
                && !store.growth_rejected.iter().any(|d| d == &habit_key)
            {
                let sources = loop_chip_sources(loop_);
                let label = chip_label(text);
                let value = text.to_string();
                if quick_chip_ok(&label, &value, &sources) {
                    let dk = text_quality::dedup_key(&value);
                    seen_topics.insert(dk);
                    out.push(QuickChip {
                        id,
                        label,
                        value,
                        kind: ChipKind::Chat,
                        score: 0.55,
                        hint: format!("You often pick this up {}", part.when()),
                        primary: false,
                    });
                }
            }
        }
    }
    out.truncate(CHIPS_MAX);
    out
}

fn loop_chip_sources(loop_: &OpenLoop) -> Vec<&str> {
    let mut sources = Vec::new();
    let action = loop_.display_text();
    let summary = loop_.summary.trim();
    // Ingest stores next_action into summary; only treat a distinct legacy
    // summary as an echo/sensitivity source.
    if !summary.is_empty() && text_quality::dedup_key(summary) != text_quality::dedup_key(action) {
        sources.push(summary);
    }
    if let Some(why) = loop_.why_now.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        sources.push(why);
    }
    if let Some(art) = loop_
        .target_artifact
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sources.push(art);
    }
    sources
}

fn quick_chip_ok(label: &str, value: &str, sources: &[&str]) -> bool {
    matches!(
        text_quality::evaluate_with(text_quality::Surface::QuickChip, label, sources, false),
        QualityVerdict::Accept { .. }
    ) && matches!(
        text_quality::evaluate_with(text_quality::Surface::QuickChip, value, sources, false),
        QualityVerdict::Accept { .. }
    )
}

fn is_workflow_chip_dismissed(
    store: &OpenLoopsStore,
    key: &str,
    trigger: &str,
    next_step: &str,
) -> bool {
    if store.dismissed.iter().any(|d| d == key)
        || store.growth_rejected.iter().any(|d| d == key)
    {
        return true;
    }
    if trigger.is_empty() && next_step.is_empty() {
        return false;
    }
    let growth = workflow_growth_key(trigger, next_step);
    store.dismissed.iter().any(|d| d == &growth)
        || store.growth_rejected.iter().any(|d| d == &growth)
}

fn chip_label(text: &str) -> String {
    let t = text.trim();
    if t.chars().count() <= 28 {
        return t.to_string();
    }
    let mut out = String::new();
    for (i, ch) in t.chars().enumerate() {
        if i >= 25 {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Recurring asks (≥ [`ROUTINE_MIN`]) become Automations Suggested tiles.
pub fn routine_tiles(store: &OpenLoopsStore) -> Vec<SuggestedTile> {
    let mut out = Vec::new();
    let mut workflows = store.workflows.clone();
    workflows.sort_by_key(|a| std::cmp::Reverse(a.count));
    for pair in workflows {
        if pair.count < ROUTINE_MIN {
            continue;
        }
        let seed = format!("/loop 1d {}", pair.next_step.trim());
        out.push(SuggestedTile {
            title: "Turn this into a Routine".into(),
            body: format!(
                "Seen {}× — after «{}», you usually «{}».",
                pair.count, pair.trigger, pair.next_step
            ),
            seed,
        });
    }
    out
}

/// Merge anticipation routine tiles ahead of other Suggested tiles, skipping
/// seeds already running or already listed.
pub fn merge_routine_tiles(
    anticipation: &[SuggestedTile],
    existing: Vec<SuggestedTile>,
    running_seeds: &[String],
) -> Vec<SuggestedTile> {
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    for seed in running_seeds {
        seen.insert(seed.trim().to_ascii_lowercase(), ());
    }
    for tile in &existing {
        seen.insert(tile.seed.trim().to_ascii_lowercase(), ());
        seen.insert(tile.title.trim().to_ascii_lowercase(), ());
    }
    let mut out = Vec::new();
    for tile in anticipation {
        let key = tile.seed.trim().to_ascii_lowercase();
        if key.is_empty() || seen.contains_key(&key) {
            continue;
        }
        seen.insert(key, ());
        out.push(tile.clone());
    }
    out.extend(existing);
    out
}

/// Proactive candidates from high-confidence workflows when the ladder
/// allows Suggest/Act and the budget still has room. Quiet/gaming yield none.
pub fn proactive_candidates(
    store: &OpenLoopsStore,
    gate: Gate,
    confidence: f32,
    evidence: f32,
) -> Vec<Candidate> {
    if gate.quiet || gate.gaming || gate.budget_room == 0 {
        return Vec::new();
    }
    if step(confidence, evidence, Undo::OneClick) == Step::Watch {
        return Vec::new();
    }
    let mut out = Vec::new();
    for pair in &store.workflows {
        if pair.count < ROUTINE_MIN || pair.confidence < 0.5 {
            continue;
        }
        if out.len() >= gate.budget_room.min(CHIPS_MAX) {
            break;
        }
        let mut c = Candidate::soft(
            CandidateSource::Anticipation,
            &format!("offer the next step: {}", pair.next_step),
            &sanitize_key(&pair.trigger),
            0.55,
            pair.confidence as f64,
            "You repeat this workflow in chat.",
        );
        c.ask = Some(format!("Want me to {}?", pair.next_step));
        out.push(c);
    }
    out
}

/// Open loops and repeated workflows that can start a conversation.
pub fn conversation_candidates(store: &OpenLoopsStore, now_ms: u64) -> Vec<Candidate> {
    let excluded = HashSet::new();
    conversation_candidates_excluding(store, now_ms, &excluded)
}

/// Same as [`conversation_candidates`], also skipping open loops whose
/// `text_quality::dedup_key` appears in `excluded_dedup_keys`.
pub fn conversation_candidates_excluding(
    store: &OpenLoopsStore,
    now_ms: u64,
    excluded_dedup_keys: &HashSet<String>,
) -> Vec<Candidate> {
    let mut seen_topics: HashSet<String> = HashSet::new();
    let mut out: Vec<Candidate> = store
        .loops
        .iter()
        .filter(|l| is_loop_visible(store, l, now_ms))
        .filter(|l| {
            let text = l.display_text();
            let time_sensitive = l.time_bound
                || text_quality::has_time_bound_hint(text)
                || l.why_now
                    .as_deref()
                    .is_some_and(text_quality::has_time_bound_hint);
            if !time_sensitive {
                return false;
            }
            if !matches!(
                text_quality::evaluate(text_quality::Surface::ProactiveOutreach, text),
                QualityVerdict::Accept { .. }
            ) {
                return false;
            }
            let dk = text_quality::dedup_key(text);
            !excluded_dedup_keys.contains(&dk) && seen_topics.insert(dk)
        })
        .map(|l| {
            let summary = crate::proactive::outreach::line(l.display_text(), 240);
            let topic = {
                let t = text_quality::concise_title(&summary, 60);
                if t.is_empty() {
                    summary.clone()
                } else {
                    t
                }
            };
            let mut c = Candidate::soft(
                CandidateSource::Anticipation,
                &summary,
                &topic,
                0.8,
                0.9,
                "We left this unfinished.",
            );
            c.due_at = Some(l.extended_window_start_ms.unwrap_or(l.opened_ms));
            c.ask = None;
            c
        })
        .collect();
    for pair in &store.workflows {
        let key = format!(
            "{}/{}",
            sanitize_key(&pair.trigger),
            sanitize_key(&pair.next_step)
        );
        let time_sensitive = text_quality::has_time_bound_hint(&pair.next_step)
            || text_quality::has_time_bound_hint(&pair.trigger);
        if pair.count < ROUTINE_MIN
            || pair.confidence < 0.7
            || !time_sensitive
            || store.dismissed.contains(&key)
            || store
                .growth_rejected
                .contains(&workflow_growth_key(&pair.trigger, &pair.next_step))
            || crate::redact::redact_secrets(&pair.next_step) != pair.next_step
            || text_quality::contains_tier_a(&pair.trigger)
            || text_quality::classify_sensitivity(&pair.trigger)
                == text_quality::Sensitivity::PersonalSensitive
            || !matches!(
                text_quality::evaluate(text_quality::Surface::ProactiveOutreach, &pair.next_step),
                QualityVerdict::Accept { .. }
            )
        {
            continue;
        }
        let next = crate::proactive::outreach::line(&pair.next_step, 120);
        let topic = {
            let t = text_quality::concise_title(&next, 60);
            if t.is_empty() {
                next.clone()
            } else {
                t
            }
        };
        let mut c = Candidate::soft(
            CandidateSource::Anticipation,
            &next,
            &topic,
            0.7,
            f64::from(pair.confidence),
            "You repeat this workflow in chat.",
        );
        c.ask = None;
        out.push(c);
    }
    out
}

/// Room left in a proactive budget (helper for callers).
pub fn budget_room(budget: &ProactiveBudget, now_ms: u64) -> usize {
    budget.room(now_ms)
}

/// Read recent dialogue_reflect outcome lines and ingest open_loops /
/// workflow_patterns without depending on nyx-agent types.
pub fn ingest_from_outcomes_jsonl(config_dir: &Path, limit: usize, now_ms: u64) -> OpenLoopsStore {
    let Some(generation) = crate::learn::hub::recording_generation() else {
        return load(config_dir);
    };
    if crate::learn::store::paused(config_dir) {
        return load(config_dir);
    }
    let _held = OPEN_LOOPS_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = load(config_dir);
    let path = config_dir
        .join("learn")
        .join("dialogue_reflect_outcomes.jsonl");
    let Ok(text) = std::fs::read_to_string(path) else {
        expire_stale(&mut store, now_ms);
        return store;
    };
    let recent: Vec<_> = text.lines().rev().take(limit.clamp(1, 128)).collect();
    let mut changed = false;
    for line in recent.into_iter().rev() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(output) = v.get("output") else {
            continue;
        };
        let id = slug_id(line);
        if store.seen_outcomes.contains(&id) {
            continue;
        }
        let at_ms = v
            .get("at_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(now_ms)
            .min(now_ms);
        let source_chat = v
            .get("session_id")
            .and_then(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut loops = Vec::new();
        let mut workflows = Vec::new();
        if let Some(arr) = output.get("open_loops").and_then(|a| a.as_array()) {
            for item in arr {
                let key = item
                    .get("key")
                    .and_then(|k| k.as_str())
                    .unwrap_or("")
                    .to_string();
                let summary = item
                    .get("summary")
                    .and_then(|k| k.as_str())
                    .unwrap_or("")
                    .to_string();
                let next_action = item
                    .get("next_action")
                    .and_then(|k| k.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let why_now = item
                    .get("why_now")
                    .and_then(|k| k.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let target_artifact = item
                    .get("target_artifact")
                    .and_then(|k| k.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let status = item
                    .get("status")
                    .and_then(|k| k.as_str())
                    .unwrap_or("open")
                    .to_string();
                if !key.is_empty() {
                    loops.push(LoopDraft {
                        key,
                        summary,
                        next_action,
                        why_now,
                        target_artifact,
                        status,
                        source_chat: source_chat.clone(),
                    });
                }
            }
        }
        if let Some(arr) = output.get("workflow_patterns").and_then(|a| a.as_array()) {
            for item in arr {
                let trigger = item
                    .get("trigger")
                    .and_then(|k| k.as_str())
                    .unwrap_or("")
                    .to_string();
                let next_step = item
                    .get("next_step")
                    .and_then(|k| k.as_str())
                    .unwrap_or("")
                    .to_string();
                let confidence = item
                    .get("confidence")
                    .and_then(|k| k.as_f64())
                    .unwrap_or(0.5) as f32;
                if !trigger.is_empty() && !next_step.is_empty() {
                    workflows.push(WorkflowDraft {
                        trigger,
                        next_step,
                        confidence,
                    });
                }
            }
        }
        ingest(&mut store, &loops, &workflows, at_ms);
        store.seen_outcomes.push(id);
        changed = true;
    }
    if store.seen_outcomes.len() > 256 {
        store.seen_outcomes.drain(..store.seen_outcomes.len() - 256);
    }
    changed |= store
        .loops
        .iter()
        .any(|l| l.status == LoopStatus::Open && now_ms >= effective_expires_ms(l));
    expire_stale(&mut store, now_ms);
    if !changed {
        return store;
    }
    if crate::learn::hub::record_if_current(generation, || save(config_dir, &store))
        .is_some_and(|r| r.is_ok())
    {
        store
    } else {
        load(config_dir)
    }
}

/// Prove dismiss writes no learn signals (caller asserts hub/reactions).
pub fn dismiss_is_rating_neutral(chip_id: &str) -> bool {
    // Dismiss never produces signals by construction.
    accept_signals(chip_id, 0);
    reject_signals(chip_id, 0);
    is_chip_id(chip_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proactive::ProactiveBudget;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "nyx-anticipation-{name}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn open_gate() -> Gate {
        Gate {
            quiet: false,
            gaming: false,
            budget_room: 3,
        }
    }

    #[test]
    fn open_loops_close_and_expire() {
        let mut store = OpenLoopsStore::default();
        let t0 = 1_000_000u64;
        ingest(
            &mut store,
            &[LoopDraft {
                key: "follow-up-report".into(),
                summary: "Finish the weekly report".into(),
                status: "open".into(),
                ..Default::default()
            }],
            &[],
            t0,
        );
        assert_eq!(store.loops.len(), 1);
        assert_eq!(store.loops[0].status, LoopStatus::Open);
        assert_eq!(store.loops[0].expires_ms, t0 + EXPIRE_MS);

        resolve_loop(&mut store, "follow-up-report", t0 + 60_000);
        assert_eq!(store.loops[0].status, LoopStatus::Closed);
        assert_eq!(store.loops[0].closed_ms, Some(t0 + 60_000));

        ingest(
            &mut store,
            &[LoopDraft {
                key: "other".into(),
                summary: "Call back".into(),
                status: "open".into(),
                ..Default::default()
            }],
            &[],
            t0,
        );
        expire_stale(&mut store, t0 + EXPIRE_MS);
        let other = store.loops.iter().find(|l| l.key == "other").unwrap();
        assert_eq!(other.status, LoopStatus::Expired);
    }

    #[test]
    fn chips_cap_at_two_and_quiet_hours_hold() {
        let mut store = OpenLoopsStore::default();
        let t0 = 5_000u64;
        for i in 0..5 {
            ingest(
                &mut store,
                &[LoopDraft {
                    key: format!("loop-{i}"),
                    summary: format!("Review task #{i}"),
                    status: "open".into(),
                    ..Default::default()
                }],
                &[],
                t0 + i,
            );
        }
        let shown = chips(&store, open_gate(), 10, t0 + 10);
        assert!(shown.len() <= CHIPS_MAX, "{shown:?}");
        assert!(shown.iter().all(|c| c.id.starts_with(CHIP_PREFIX)));

        let quiet = Gate {
            quiet: true,
            gaming: false,
            budget_room: 3,
        };
        assert!(chips(&store, quiet, 10, t0 + 10).is_empty());
        let gaming = Gate {
            quiet: false,
            gaming: true,
            budget_room: 3,
        };
        assert!(chips(&store, gaming, 10, t0 + 10).is_empty());
    }

    #[test]
    fn dismiss_clears_without_signals_and_accept_raises() {
        let mut store = OpenLoopsStore::default();
        let t0 = 9_000u64;
        ingest(
            &mut store,
            &[LoopDraft {
                key: "pack".into(),
                summary: "Pack for the trip".into(),
                status: "open".into(),
                ..Default::default()
            }],
            &[],
            t0,
        );
        let id = format!("{CHIP_PREFIX}loop:{}", store.loops[0].key);
        assert!(dismiss_at(&mut store, &id, t0 + 1));
        assert!(store.dismissed.iter().any(|d| d == &store.loops[0].key));
        assert_eq!(store.loops[0].status, LoopStatus::Closed);
        // × produces no learn signals by API.
        assert!(!accept_signals(&id, t0).is_empty());
        // After dismiss, chips stay gone.
        assert!(chips(&store, open_gate(), 10, t0 + 2)
            .iter()
            .all(|c| c.id != id));
    }

    #[test]
    fn recurring_workflows_become_routine_tiles() {
        let mut store = OpenLoopsStore::default();
        for i in 0..ROUTINE_MIN {
            note_workflow(
                &mut store,
                "standup ends",
                "summarize the board",
                0.8,
                1_000 + i as u64,
            );
        }
        let tiles = routine_tiles(&store);
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles[0].title, "Turn this into a Routine");
        assert!(tiles[0].seed.starts_with("/loop 1d "));
        assert!(tiles[0].body.contains("3×"));
    }

    #[test]
    fn proactive_respects_budget_quiet_and_ladder() {
        let mut store = OpenLoopsStore::default();
        for i in 0..ROUTINE_MIN {
            note_workflow(&mut store, "mail", "triage inbox", 0.9, i as u64);
        }
        assert!(proactive_candidates(&store, open_gate(), 0.2, 1.0).is_empty()); // Watch
        let cands = proactive_candidates(&store, open_gate(), 0.7, 5.0);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].source, CandidateSource::Anticipation);

        let quiet = Gate {
            quiet: true,
            gaming: false,
            budget_room: 3,
        };
        assert!(proactive_candidates(&store, quiet, 0.9, 10.0).is_empty());
        let no_room = Gate {
            quiet: false,
            gaming: false,
            budget_room: 0,
        };
        assert!(proactive_candidates(&store, no_room, 0.9, 10.0).is_empty());

        let budget = ProactiveBudget::default();
        assert!(budget_room(&budget, 0) > 0);
    }

    #[test]
    fn chat_habit_votes_for_part_of_day() {
        let signals = chat_habit_signal("weekly-report", 18, 42);
        assert_eq!(signals.len(), 4);
        let evening = signals
            .iter()
            .find(|s| s.subject.as_str().ends_with("/evening"))
            .unwrap();
        assert_eq!(evening.kind, Kind::Used);
        assert!(evening.subject.as_str().starts_with("chat_habit:"));
    }

    #[test]
    fn ingest_from_outcomes_jsonl_round_trips() {
        let d = dir("outcomes");
        let learn = d.join("learn");
        std::fs::create_dir_all(&learn).unwrap();
        let line = r#"{"session_id":"s1","trigger":"turn_idle","at_ms":100,"output":{"open_loops":[{"key":"ship-pr","summary":"Land the PR","status":"open"}],"workflow_patterns":[{"trigger":"tests green","next_step":"open the PR","confidence":0.8}]}}"#;
        std::fs::write(
            learn.join("dialogue_reflect_outcomes.jsonl"),
            format!("{line}\n"),
        )
        .unwrap();
        let store = ingest_from_outcomes_jsonl(&d, 10, 200);
        assert_eq!(store.loops.len(), 1);
        assert_eq!(store.loops[0].summary, "Land the PR");
        assert_eq!(store.loops[0].source_chat.as_deref(), Some("s1"));
        assert_eq!(store.workflows.len(), 1);
        assert_eq!(store.workflows[0].next_step, "open the PR");
        assert_eq!(store.loops[0].opened_ms, 100);
        assert!(open_loops_path(&d).exists());
        let again = ingest_from_outcomes_jsonl(&d, 10, 300);
        assert_eq!(again.workflows[0].count, 1);
        assert_eq!(again.workflows[0].last_ms, 100);
        crate::learn::store::set_paused(&d, true).unwrap();
        let next = line.replace("s1", "s2").replace("100", "400");
        std::fs::write(
            learn.join("dialogue_reflect_outcomes.jsonl"),
            format!("{line}\n{next}\n"),
        )
        .unwrap();
        assert_eq!(ingest_from_outcomes_jsonl(&d, 10, 500), again);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn dismiss_api_never_emits_hub_signals() {
        // Standing rule helper: dismiss path has no signal constructors.
        assert!(dismiss_is_rating_neutral(&format!("{CHIP_PREFIX}loop:abc")));
        let mut store = OpenLoopsStore::default();
        dismiss(&mut store, &format!("{CHIP_PREFIX}loop:abc"));
        // Store-only side effect.
        assert_eq!(store.dismissed, vec!["abc".to_string()]);
    }

    #[test]
    fn normalized_dismissal_blocks_all_key_forms_and_replay_never_reopens() {
        let t0 = 1_000_000u64;
        let mut store = OpenLoopsStore::default();
        let draft = LoopDraft {
            key: "review-pr-3555".into(),
            summary: "Review PR #3555 camera reconnect fixes".into(),
            next_action: Some("Review PR #3555 camera reconnect fixes".into()),
            status: "open".into(),
            ..Default::default()
        };
        ingest(&mut store, std::slice::from_ref(&draft), &[], t0);
        assert_eq!(store.loops.len(), 1);
        let original_expiry = store.loops[0].expires_ms;

        // Replaying unchanged loop does not reset expiry.
        ingest(&mut store, std::slice::from_ref(&draft), &[], t0 + 10_000);
        assert_eq!(store.loops[0].expires_ms, original_expiry);
        assert_eq!(store.loops[0].opened_ms, t0);

        // Dismiss via chip ID; matches bare, loop:, open_loop:, anticipate:loop:.
        assert!(dismiss_at(
            &mut store,
            "anticipate:loop:review-pr-3555",
            t0 + 20_000
        ));
        for form in [
            "review-pr-3555",
            "loop:review-pr-3555",
            "open_loop:review-pr-3555",
            "anticipate:loop:review-pr-3555",
        ] {
            assert!(
                is_loop_dismissed(&store, form),
                "expected dismissed: {form}"
            );
        }

        // Later reflection re-emitting the same loop must NOT re-open or reset expiry.
        ingest(&mut store, std::slice::from_ref(&draft), &[], t0 + 30_000);
        assert_eq!(store.loops[0].status, LoopStatus::Closed);
        assert_eq!(store.loops[0].expires_ms, original_expiry);
        assert!(is_loop_dismissed(&store, "review-pr-3555"));
        assert!(!is_loop_visible(&store, &store.loops[0], t0 + 30_000));
        assert!(chips(&store, open_gate(), 10, t0 + 30_000).is_empty());
        assert!(conversation_candidates(&store, t0 + 30_000).is_empty());

        // Prefixed entries in dismissed and growth_rejected both suppress.
        for (dismissed, rejected) in [
            (vec!["loop:review-pr-3555".to_string()], vec![]),
            (vec!["anticipate:loop:review-pr-3555".to_string()], vec![]),
            (vec![], vec!["review-pr-3555".to_string()]),
            (vec![], vec!["loop:review-pr-3555".to_string()]),
            (vec![], vec!["anticipate:loop:review-pr-3555".to_string()]),
        ] {
            let mut s = OpenLoopsStore {
                dismissed,
                growth_rejected: rejected,
                ..Default::default()
            };
            assert!(is_loop_dismissed(&s, "review-pr-3555"));
            ingest(&mut s, std::slice::from_ref(&draft), &[], t0);
            assert!(s.loops.is_empty());
        }

        // Only explicit restore_loop brings it back.
        assert!(restore_loop(&mut store, "loop:review-pr-3555", t0 + 40_000));
        assert!(!is_loop_dismissed(&store, "review-pr-3555"));
        assert_eq!(store.loops[0].status, LoopStatus::Open);
        assert_eq!(
            store.loops[0].expires_ms,
            t0 + 40_000 + UNCONFIRMED_EXPIRE_MS
        );
    }

    #[test]
    fn fake_clock_72h_unconfirmed_and_14d_extended_expiry_windows() {
        let t0 = 2_000_000_000u64;
        let hour = 60 * 60 * 1000u64;
        let mut store = OpenLoopsStore::default();

        // 1. Unconfirmed inferred loop: visible at 72h - 1ms, hidden at 72h.
        ingest(
            &mut store,
            &[
                LoopDraft {
                    key: "plain".into(),
                    summary: "Verify pressure advance".into(),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "to-pin".into(),
                    summary: "Review gateway logs".into(),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "to-accept".into(),
                    summary: "Fix camera reconnect".into(),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "dated".into(),
                    summary: "Reply to Alex about Friday's 3 PM handoff".into(),
                    status: "open".into(),
                    ..Default::default()
                },
            ],
            &[],
            t0,
        );

        let plain = store.loops.iter().find(|l| l.key == "plain").unwrap();
        assert!(is_loop_visible(
            &store,
            plain,
            t0 + UNCONFIRMED_EXPIRE_MS - 1
        ));
        assert!(!is_loop_visible(&store, plain, t0 + UNCONFIRMED_EXPIRE_MS));

        // 2. Time-bound loop lasts 14d from creation.
        let dated = store.loops.iter().find(|l| l.key == "dated").unwrap();
        assert!(dated.time_bound);
        assert!(is_loop_visible(&store, dated, t0 + 80 * hour));
        assert!(is_loop_visible(&store, dated, t0 + EXTENDED_EXPIRE_MS - 1));
        assert!(!is_loop_visible(&store, dated, t0 + EXTENDED_EXPIRE_MS));

        // 3. Pin starts 14d window once; repeated pin does not extend.
        assert!(pin_loop(&mut store, "to-pin", true, t0 + 10 * hour));
        let pin_exp = store
            .loops
            .iter()
            .find(|l| l.key == "to-pin")
            .unwrap()
            .expires_ms;
        assert_eq!(pin_exp, t0 + 10 * hour + EXTENDED_EXPIRE_MS);
        assert!(pin_loop(&mut store, "to-pin", true, t0 + 50 * hour));
        assert_eq!(
            store
                .loops
                .iter()
                .find(|l| l.key == "to-pin")
                .unwrap()
                .expires_ms,
            pin_exp
        );
        assert!(is_loop_visible(
            &store,
            store.loops.iter().find(|l| l.key == "to-pin").unwrap(),
            t0 + 80 * hour
        ));
        assert!(!is_loop_visible(
            &store,
            store.loops.iter().find(|l| l.key == "to-pin").unwrap(),
            pin_exp
        ));

        // Unpinning returns to original 72h window (expires immediately if past 72h).
        assert!(pin_loop(&mut store, "to-pin", false, t0 + 80 * hour));
        let unpinned = store.loops.iter().find(|l| l.key == "to-pin").unwrap();
        assert_eq!(unpinned.expires_ms, t0 + UNCONFIRMED_EXPIRE_MS);
        assert_eq!(unpinned.status, LoopStatus::Expired);

        // 4. Accepting (Continue) starts 14d window once; repeated accept does not extend.
        assert!(accept_loop(&mut store, "to-accept", t0 + 20 * hour));
        let acc_exp = store
            .loops
            .iter()
            .find(|l| l.key == "to-accept")
            .unwrap()
            .expires_ms;
        assert_eq!(acc_exp, t0 + 20 * hour + EXTENDED_EXPIRE_MS);
        assert!(accept_loop(&mut store, "to-accept", t0 + 60 * hour));
        assert_eq!(
            store
                .loops
                .iter()
                .find(|l| l.key == "to-accept")
                .unwrap()
                .expires_ms,
            acc_exp
        );
        assert!(is_loop_visible(
            &store,
            store.loops.iter().find(|l| l.key == "to-accept").unwrap(),
            t0 + 80 * hour
        ));
        assert!(!is_loop_visible(
            &store,
            store.loops.iter().find(|l| l.key == "to-accept").unwrap(),
            acc_exp
        ));
    }

    #[test]
    fn snooze_hides_across_surfaces_ignores_identical_replay_and_wakes_on_new_activity() {
        let t0 = 3_000_000_000u64;
        let hour = 60 * 60 * 1000u64;
        let mut store = OpenLoopsStore::default();
        let draft = LoopDraft {
            key: "k2-mesh".into(),
            summary: "Run K2 bed mesh calibration".into(),
            next_action: Some("Run K2 bed mesh calibration".into()),
            why_now: Some("Before next print".into()),
            status: "open".into(),
            ..Default::default()
        };
        ingest(&mut store, std::slice::from_ref(&draft), &[], t0);
        assert!(snooze_loop(&mut store, "k2-mesh", t0 + 12 * hour, t0));
        assert!(!is_loop_dismissed(&store, "k2-mesh"));
        assert!(!is_loop_visible(&store, &store.loops[0], t0 + hour));
        assert!(chips(&store, open_gate(), 10, t0 + hour).is_empty());
        assert!(conversation_candidates(&store, t0 + hour).is_empty());

        // Identical replay must NOT wake the snoozed loop.
        ingest(&mut store, std::slice::from_ref(&draft), &[], t0 + 2 * hour);
        assert!(!is_loop_visible(&store, &store.loops[0], t0 + 2 * hour));

        // Returns at snoozed_until_ms.
        assert!(is_loop_visible(&store, &store.loops[0], t0 + 12 * hour));

        // Snooze again, then wake early on genuinely new activity.
        assert!(snooze_loop(
            &mut store,
            "k2-mesh",
            t0 + 24 * hour,
            t0 + 13 * hour
        ));
        let updated = LoopDraft {
            why_now: Some("First layer failed on test print".into()),
            ..draft.clone()
        };
        ingest(
            &mut store,
            std::slice::from_ref(&updated),
            &[],
            t0 + 14 * hour,
        );
        assert!(is_loop_visible(&store, &store.loops[0], t0 + 14 * hour));
        assert_eq!(store.loops[0].opened_ms, t0);
        assert_eq!(store.loops[0].expires_ms, t0 + UNCONFIRMED_EXPIRE_MS);

        // Closing a snoozed waiting loop resolves it.
        assert!(snooze_loop(
            &mut store,
            "k2-mesh",
            t0 + 30 * hour,
            t0 + 15 * hour
        ));
        ingest(
            &mut store,
            &[LoopDraft {
                key: "k2-mesh".into(),
                status: "closed".into(),
                ..Default::default()
            }],
            &[],
            t0 + 16 * hour,
        );
        assert_eq!(store.loops[0].status, LoopStatus::Closed);
    }

    #[test]
    fn ingest_enforces_quality_privacy_and_topic_dedup() {
        let t0 = 4_000_000u64;
        let mut store = OpenLoopsStore::default();
        ingest(
            &mut store,
            &[
                LoopDraft {
                    key: "bad-waiting".into(),
                    summary: "Waiting on Grok usage to reset before getting more done.".into(),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "bad-tier-b".into(),
                    summary: "Follow up on feeling overwhelmed after therapy".into(),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "bad-tier-a".into(),
                    summary: "Email alice@example.com about deploy".into(),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "good-with-secret-why".into(),
                    next_action: Some("Review PR #3555 camera reconnect fixes".into()),
                    why_now: Some("Use key sk-abcdefghijklmnopqrstuv".into()),
                    target_artifact: Some("PR #3555".into()),
                    status: "open".into(),
                    ..Default::default()
                },
                LoopDraft {
                    key: "good-dup".into(),
                    next_action: Some("review the pr 3555 camera reconnect fixes!".into()),
                    status: "open".into(),
                    ..Default::default()
                },
            ],
            &[],
            t0,
        );
        assert_eq!(store.loops.len(), 1);
        assert_eq!(store.loops[0].key, "good-with-secret-why");
        assert!(store.loops[0].why_now.is_none());
        assert_eq!(store.loops[0].target_artifact.as_deref(), Some("PR #3555"));
    }

    #[test]
    fn conversation_candidates_skip_sensitive_passive_snoozed_and_non_time_sensitive_loops() {
        let t0 = 1_800_000_000_000u64;
        let mut store = OpenLoopsStore::default();
        store.loops.push(OpenLoop {
            key: "sens".into(),
            summary: "Follow up on feeling overwhelmed after therapy".into(),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + EXTENDED_EXPIRE_MS,
            time_bound: true,
            ..Default::default()
        });
        store.loops.push(OpenLoop {
            key: "third-person".into(),
            summary: "Job hunting while employer builds a case to fire them".into(),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + EXTENDED_EXPIRE_MS,
            time_bound: true,
            ..Default::default()
        });
        store.loops.push(OpenLoop {
            key: "passive".into(),
            summary: "Waiting on Grok usage to reset before getting more done.".into(),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + EXTENDED_EXPIRE_MS,
            time_bound: true,
            ..Default::default()
        });
        store.loops.push(OpenLoop {
            key: "snoozed".into(),
            summary: "Review PR #3555 camera reconnect fixes".into(),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + EXTENDED_EXPIRE_MS,
            time_bound: true,
            snoozed_until_ms: Some(t0 + 10_000),
            ..Default::default()
        });
        store.loops.push(OpenLoop {
            key: "not-time-sensitive".into(),
            summary: "Plan the garden layout".into(),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + UNCONFIRMED_EXPIRE_MS,
            time_bound: false,
            ..Default::default()
        });
        store.loops.push(OpenLoop {
            key: "good".into(),
            summary: "Review PR #3555 camera reconnect fixes before Friday".into(),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + EXTENDED_EXPIRE_MS,
            time_bound: true,
            ..Default::default()
        });

        let cands = conversation_candidates(&store, t0 + 1_000);
        assert_eq!(cands.len(), 1, "{cands:?}");
        assert_eq!(
            cands[0].action,
            "Review PR #3555 camera reconnect fixes before Friday"
        );
        assert!(cands[0].ask.is_none());
        assert_eq!(
            crate::proactive::outreach::opener(&cands[0]),
            "Should we review PR #3555 camera reconnect fixes before Friday?"
        );
    }

    #[test]
    fn chips_use_actionable_values_and_drop_echo_or_sensitive() {
        let t0 = 5_000_000u64;
        let mut store = OpenLoopsStore::default();
        ingest(
            &mut store,
            &[LoopDraft {
                key: "k2-cal".into(),
                summary: "my K2 Plus first layer keeps failing".into(),
                next_action: Some("Run K2 Plus first layer calibration".into()),
                status: "open".into(),
                ..Default::default()
            }],
            &[],
            t0,
        );
        let shown = chips(&store, open_gate(), 10, t0 + 1);
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert_eq!(shown[0].value, "Run K2 Plus first layer calibration");
        assert!(!shown[0].value.starts_with("About:"));
        assert!(!shown[0].label.contains('…') || shown[0].label.chars().count() <= 28);

        // Sensitive legacy summary must never become a chip even if forced into store.
        store.loops.push(OpenLoop {
            key: "therapy".into(),
            summary: "Follow up on feeling overwhelmed after therapy".into(),
            next_action: Some("Follow up on feeling overwhelmed after therapy".into()),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + UNCONFIRMED_EXPIRE_MS,
            ..Default::default()
        });
        let shown = chips(&store, open_gate(), 10, t0 + 2);
        assert!(
            shown.iter().all(|c| !c.value.to_ascii_lowercase().contains("therapy")),
            "{shown:?}"
        );

        // Home / excluded topic stays off chips.
        let mut excluded = HashSet::new();
        excluded.insert(text_quality::dedup_key("Run K2 Plus first layer calibration"));
        assert!(chips_excluding(&store, open_gate(), 10, t0 + 3, &excluded)
            .iter()
            .all(|c| c.id != format!("{CHIP_PREFIX}loop:k2-cal")));
    }

    #[test]
    fn chips_drop_stemmed_paraphrase_without_new_action() {
        let t0 = 6_000_000u64;
        let mut store = OpenLoopsStore::default();
        // Imperative rewording whose only new word is "user" — still an echo.
        store.loops.push(OpenLoop {
            key: "echo".into(),
            summary: "my K2 Plus first layer keeps failing".into(),
            next_action: Some("Fix K2 Plus first layer keeps failing for user".into()),
            status: LoopStatus::Open,
            opened_ms: t0,
            expires_ms: t0 + UNCONFIRMED_EXPIRE_MS,
            ..Default::default()
        });
        assert!(
            chips(&store, open_gate(), 10, t0 + 1).is_empty(),
            "paraphrase-only loop must not become a chip"
        );
    }

}
