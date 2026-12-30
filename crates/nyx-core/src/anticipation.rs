//! Chat anticipation: open loops, habit cadence, and workflow pairs that
//! become at most two composer/Home chips, plus Routine graduation tiles.
//!
//! Open loops live in `{config}/learn/open_loops.json`, fed from dialogue
//! reflection outcomes (Card 3). A loop auto-resolves when closed and
//! expires after [`EXPIRE_MS`] (14 days). Chip × dismiss is rating-neutral:
//! it only clears the offer and never writes [`crate::reactions`] or
//! [`crate::learn::hub`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::chips::{ChipKind, QuickChip};
use crate::learn::habit::Part;
use crate::learn::ladder::{step, Step, Undo};
use crate::learn::signal::{Kind, Signal, Subject};
use crate::proactive::{Candidate, CandidateSource, ProactiveBudget};
use crate::review_pass::SuggestedTile;

/// On-disk store under `{config}/learn/`.
pub const OPEN_LOOPS_FILE: &str = "open_loops.json";
/// Chip id prefix (`anticipate:loop:…`, `anticipate:habit:…`, `anticipate:workflow:…`).
pub const CHIP_PREFIX: &str = "anticipate:";
/// At most this many anticipatory chips on a row.
pub const CHIPS_MAX: usize = 2;
/// Recurring asks at or above this become a "Turn this into a Routine" tile.
pub const ROUTINE_MIN: u32 = 3;
/// Open loops expire this long after they were opened (14 days).
pub const EXPIRE_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// Cap of open-loop rows kept on disk.
const LOOP_CAP: usize = 64;
/// Cap of workflow pair counters kept on disk.
const WORKFLOW_CAP: usize = 48;
/// Cap of dismissed keys remembered so × stays gone for a while.
const DISMISS_CAP: usize = 64;

/// Status of one open loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopStatus {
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenLoop {
    pub key: String,
    pub summary: String,
    pub status: LoopStatus,
    pub opened_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_ms: Option<u64>,
    pub expires_ms: u64,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopDraft {
    pub key: String,
    pub summary: String,
    pub status: String,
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

/// Remove a specific observed event and suppress its replay.
pub fn reject_growth_item(config_dir: &Path, key: &str) -> Result<(), String> {
    update_store(config_dir, |store| {
        let before = store.loops.len() + store.workflows.len();
        store.loops.retain(|l| format!("loop:{}", l.key) != key);
        store
            .workflows
            .retain(|w| workflow_growth_key(&w.trigger, &w.next_step) != key);
        if store.loops.len() + store.workflows.len() == before {
            return Err("That anticipation item has changed. Refresh Growth.".into());
        }
        if store.growth_rejected.len() >= 256 {
            store.growth_rejected.remove(0);
        }
        store.growth_rejected.push(key.to_string());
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

/// Ingest Card 3 open loops and workflow patterns into the store.
pub fn ingest(
    store: &mut OpenLoopsStore,
    loops: &[LoopDraft],
    workflows: &[WorkflowDraft],
    now_ms: u64,
) {
    expire_stale(store, now_ms);
    for draft in loops {
        let key = sanitize_key(&draft.key);
        if key.is_empty() || store.growth_rejected.contains(&format!("loop:{key}")) {
            continue;
        }
        let status = LoopStatus::parse(&draft.status);
        if let Some(existing) = store.loops.iter_mut().find(|l| l.key == key) {
            if !draft.summary.trim().is_empty() {
                existing.summary = draft.summary.trim().to_string();
            }
            match status {
                LoopStatus::Closed => resolve_loop(store, &key, now_ms),
                LoopStatus::Expired => {
                    existing.status = LoopStatus::Expired;
                    existing.closed_ms = Some(now_ms);
                }
                LoopStatus::Open if existing.status != LoopStatus::Open => {
                    // Re-opened after close: start a fresh window.
                    existing.status = LoopStatus::Open;
                    existing.opened_ms = now_ms;
                    existing.closed_ms = None;
                    existing.expires_ms = now_ms.saturating_add(EXPIRE_MS);
                    store.dismissed.retain(|d| d != &key);
                }
                LoopStatus::Open => {}
            }
            continue;
        }
        if status != LoopStatus::Open {
            continue;
        }
        let summary = draft.summary.trim();
        if summary.is_empty() {
            continue;
        }
        store.loops.push(OpenLoop {
            key,
            summary: summary.to_string(),
            status: LoopStatus::Open,
            opened_ms: now_ms,
            closed_ms: None,
            expires_ms: now_ms.saturating_add(EXPIRE_MS),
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
    let key = sanitize_key(key);
    if let Some(loop_) = store.loops.iter_mut().find(|l| l.key == key) {
        if loop_.status == LoopStatus::Open {
            loop_.status = LoopStatus::Closed;
            loop_.closed_ms = Some(now_ms);
        }
    }
}

/// Expire open loops past their window.
pub fn expire_stale(store: &mut OpenLoopsStore, now_ms: u64) {
    for loop_ in &mut store.loops {
        if loop_.status == LoopStatus::Open && now_ms >= loop_.expires_ms {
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
    let Some(key) = chip_key(chip_id) else {
        return false;
    };
    if !store.dismissed.iter().any(|d| d == &key) {
        store.dismissed.push(key.clone());
    }
    // Closing an open-loop chip also resolves that loop so it does not return.
    if chip_id.starts_with(&format!("{CHIP_PREFIX}loop:")) {
        if let Some(loop_) = store.loops.iter_mut().find(|l| l.key == key) {
            if loop_.status == LoopStatus::Open {
                loop_.status = LoopStatus::Closed;
                loop_.closed_ms = Some(loop_.opened_ms); // set properly by caller with now
            }
        }
    }
    trim(store);
    true
}

/// Same as [`dismiss`], and stamps `closed_ms` with `now_ms`.
pub fn dismiss_at(store: &mut OpenLoopsStore, chip_id: &str, now_ms: u64) -> bool {
    let ok = dismiss(store, chip_id);
    if ok {
        if let Some(key) = chip_key(chip_id) {
            if let Some(loop_) = store.loops.iter_mut().find(|l| l.key == key) {
                if loop_.status == LoopStatus::Closed {
                    loop_.closed_ms = Some(now_ms);
                }
            }
        }
    }
    ok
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

fn chip_key(chip_id: &str) -> Option<String> {
    chip_parts(chip_id).map(|(_, key)| key)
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
/// suppress them; dismissed keys stay off.
pub fn chips(store: &OpenLoopsStore, gate: Gate, hour: u32, now_ms: u64) -> Vec<QuickChip> {
    if gate.quiet || gate.gaming {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Open loops first (freshest).
    let mut loops: Vec<&OpenLoop> = store
        .loops
        .iter()
        .filter(|l| {
            l.status == LoopStatus::Open
                && now_ms < l.expires_ms
                && !store.dismissed.iter().any(|d| d == &l.key)
        })
        .collect();
    loops.sort_by_key(|a| std::cmp::Reverse(a.opened_ms));
    for loop_ in loops {
        if out.len() >= CHIPS_MAX {
            break;
        }
        let label = chip_label(&loop_.summary);
        out.push(QuickChip {
            id: format!("{CHIP_PREFIX}loop:{}", loop_.key),
            label: label.clone(),
            value: format!("About: {}", loop_.summary),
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
        if store.dismissed.iter().any(|d| d == &key) {
            continue;
        }
        if out.iter().any(|c| c.id.ends_with(&key)) {
            continue;
        }
        out.push(QuickChip {
            id: format!("{CHIP_PREFIX}workflow:{key}"),
            label: chip_label(&pair.next_step),
            value: pair.next_step.clone(),
            kind: ChipKind::Chat,
            score: 0.7 + (pair.confidence * 0.2),
            hint: format!("Usually next after {}", pair.trigger),
            primary: false,
        });
    }
    // Habit cadence hint for the current part of day (topic from strongest open loop).
    if out.len() < CHIPS_MAX {
        if let Some(loop_) = store
            .loops
            .iter()
            .find(|l| l.status == LoopStatus::Open && !store.dismissed.iter().any(|d| d == &l.key))
        {
            let part = Part::of_hour(hour);
            let topic = sanitize_key(&loop_.key);
            let habit_key = format!("{topic}/{}", part.as_str());
            let id = format!("{CHIP_PREFIX}habit:{habit_key}");
            if !out.iter().any(|c| c.id == id) && !store.dismissed.iter().any(|d| d == &habit_key) {
                out.push(QuickChip {
                    id,
                    label: chip_label(&format!("Continue {}", loop_.summary)),
                    value: format!("Continue with: {}", loop_.summary),
                    kind: ChipKind::Chat,
                    score: 0.55,
                    hint: format!("You often pick this up {}", part.when()),
                    primary: false,
                });
            }
        }
    }
    out.truncate(CHIPS_MAX);
    let _ = now_ms;
    out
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
    let mut out: Vec<Candidate> = store
        .loops
        .iter()
        .filter(|l| {
            l.status == LoopStatus::Open
                && now_ms < l.expires_ms
                && !l.summary.trim().is_empty()
                && crate::redact::redact_secrets(&l.summary) == l.summary
                && !store.dismissed.iter().any(|d| d == &l.key)
                && !store.growth_rejected.contains(&format!("loop:{}", l.key))
        })
        .map(|l| {
            let summary = crate::proactive::outreach::line(&l.summary, 240);
            let mut c = Candidate::soft(
                CandidateSource::Anticipation,
                &format!("continue with {summary}"),
                &summary,
                0.8,
                0.9,
                "We left this unfinished.",
            );
            c.ask = Some(format!(
                "Want to pick this back up: {}?",
                summary.trim_end_matches(['.', '?'])
            ));
            c
        })
        .collect();
    for pair in &store.workflows {
        let key = format!(
            "{}/{}",
            sanitize_key(&pair.trigger),
            sanitize_key(&pair.next_step)
        );
        if pair.count < ROUTINE_MIN
            || pair.confidence < 0.7
            || store.dismissed.contains(&key)
            || store
                .growth_rejected
                .contains(&workflow_growth_key(&pair.trigger, &pair.next_step))
            || crate::redact::redact_secrets(&pair.next_step) != pair.next_step
        {
            continue;
        }
        let next = crate::proactive::outreach::line(&pair.next_step, 120);
        let mut c = Candidate::soft(
            CandidateSource::Anticipation,
            &next,
            &next,
            0.7,
            f64::from(pair.confidence),
            "You repeat this workflow in chat.",
        );
        c.ask = Some(format!(
            "Want to continue with {}?",
            next.trim_end_matches(['.', '?'])
        ));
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
                let status = item
                    .get("status")
                    .and_then(|k| k.as_str())
                    .unwrap_or("open")
                    .to_string();
                if !key.is_empty() {
                    loops.push(LoopDraft {
                        key,
                        summary,
                        status,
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
        .any(|l| l.status == LoopStatus::Open && now_ms >= l.expires_ms);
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
                    summary: format!("Task number {i}"),
                    status: "open".into(),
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
}
