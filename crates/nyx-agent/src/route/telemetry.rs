//! Live wiring for [`nyx_core::route_telemetry`].
//!
//! Stage, rule id and side come from [`super::stages::Verdict`]. Two-strike
//! handoffs come from [`crate::run`] via `stage4:two_strikes`. One-click
//! Retry on Frontier and Keep Local come from [`super::route_mode::TurnOverride`].
//!
//! All database writes are strictly asynchronous and non-blocking off the
//! routing hot path. No telemetry ever leaves the device.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use nyx_core::hardware_tier::{HardwarePlan, HardwareTier};
use nyx_core::local_facts::routing;
use nyx_core::local_setup::LocalModel;
use nyx_core::local_skills::record;
use nyx_core::route_telemetry::{
    self as core, AsyncTelemetryWriter, ContentionState, QuotaBand, RouteLane, RouteStage,
    RouteTarget, TelemetryEvent, TelemetryStore, TuneOutcome, TunedThresholds, TunerConfig,
    TurnDetail, TurnSettle, UserOverride,
};

use super::action_intent::ActionKind;
use super::ask::{AskKind, AskRead};
use super::contention::{self, Reason as ContentionReason, State as LiveContentionState};
use super::cost_aware::Reason as Reasons;
use super::escalate::{Frontier, StrikeTrigger};
use super::knn::Confidence;
use super::live::{Decision, RouteCall, RouteDone};
use super::log::RouteRecord;
use super::route_mode::TurnOverride;
use super::stages::{Reason, Side, Verdict};
use super::sticky::SwitchReason;

static THRESHOLD_CACHE: Mutex<Option<(PathBuf, TunedThresholds)>> = Mutex::new(None);
static WRITER: Mutex<Option<(PathBuf, AsyncTelemetryWriter)>> = Mutex::new(None);

/// Maps the live contention daemon state into the persisted telemetry label.
pub fn current_contention_state() -> ContentionState {
    if contention::state() != LiveContentionState::ContendedOnline {
        return ContentionState::Idle;
    }
    match contention::reason() {
        Some(ContentionReason::Game) => ContentionState::ContendedGame,
        Some(ContentionReason::Fullscreen) => ContentionState::ContendedFullscreen,
        Some(ContentionReason::Thermal) => ContentionState::ContendedThermal,
        Some(ContentionReason::Battery) => ContentionState::ContendedBattery,
        Some(ContentionReason::LowPower) => ContentionState::ContendedLowPower,
        Some(ContentionReason::HeavyApp) => ContentionState::ContendedHeavyApp,
        Some(ContentionReason::Gpu) => ContentionState::ContendedGpu,
        Some(ContentionReason::Headroom) => ContentionState::ContendedHeadroom,
        None => ContentionState::Contended,
    }
}

/// Returns the effective escalation threshold for `task_class`, clamped to
/// the machine's hardware tier bounds. Uses an in-memory cache so the routing
/// hot path does no disk I/O after the first read for the current hardware.
pub fn effective_escalation_bar(config_dir: &Path, task_class: &str) -> Option<u8> {
    let plan = super::hardware_profiler::current()?;
    Some(effective_for_plan(config_dir, &plan, task_class))
}

pub(super) fn effective_for_plan(config_dir: &Path, plan: &HardwarePlan, task_class: &str) -> u8 {
    let path = config_dir.join(core::THRESHOLDS_FILE);
    let mut cache = THRESHOLD_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = match cache.as_ref() {
        Some((p, t)) => {
            *p == path && t.hardware_fingerprint == plan.fingerprint && t.tier == plan.tier
        }
        None => false,
    };
    if !fresh {
        let loaded = core::load_thresholds(&path, plan);
        let val = loaded.effective(task_class);
        *cache = Some((path, loaded));
        return val;
    }
    cache
        .as_ref()
        .map(|(_, t)| t.effective(task_class))
        .unwrap_or_else(|| core::clamp_threshold(plan.tier, plan.escalation))
}

/// How far tuning moved the free models' bar, by kind of task. Empty until a
/// hardware plan exists, which is when tuning starts.
pub(super) fn free_shifts(config_dir: &Path) -> std::collections::BTreeMap<String, i16> {
    let Some(plan) = super::hardware_profiler::current() else {
        return Default::default();
    };
    // Fills the cache for this folder and hardware.
    effective_for_plan(config_dir, &plan, "");
    let cache = THRESHOLD_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache
        .as_ref()
        .map(|(_, t)| t.free_shift.clone())
        .unwrap_or_default()
}

/// Reloads the in-memory threshold cache from disk for `plan` (called after
/// hardware profiling, reset on hardware change, or a tuning run).
pub fn refresh_thresholds_cache(config_dir: &Path, plan: &HardwarePlan) {
    let path = config_dir.join(core::THRESHOLDS_FILE);
    let loaded = core::load_thresholds(&path, plan);
    *THRESHOLD_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((path, loaded));
}

fn store_thresholds_cache(path: PathBuf, thresholds: TunedThresholds) {
    *THRESHOLD_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((path, thresholds));
}

fn current_tier_and_fp() -> (HardwareTier, String) {
    match super::hardware_profiler::current() {
        Some(plan) => (plan.tier, plan.fingerprint),
        None => (HardwareTier::Tier0, String::new()),
    }
}

fn ensure_writer<F>(config_dir: &Path, f: F) -> bool
where
    F: FnOnce(&AsyncTelemetryWriter) -> bool,
{
    let db_path = config_dir.join(core::DB_FILE);
    let mut guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let matches = guard.as_ref().is_some_and(|(p, _)| *p == db_path);
    if !matches {
        let cfg_dir = config_dir.to_path_buf();
        let next_tune_at = AtomicU64::new(core::TUNE_EVERY_TURNS);
        let on_batch = Arc::new(move |written: u64| {
            let target = next_tune_at.load(Ordering::Relaxed);
            if written >= target {
                next_tune_at.store(
                    written.saturating_add(core::TUNE_EVERY_TURNS),
                    Ordering::Relaxed,
                );
                let _ = maybe_tune(&cfg_dir, nyx_core::now_ms());
            }
        });
        match AsyncTelemetryWriter::open(&db_path, Some(on_batch)) {
            Ok(writer) => *guard = Some((db_path, writer)),
            Err(_) => return false,
        }
    }
    guard.as_ref().is_some_and(|(_, w)| f(w))
}

/// Flushes queued asynchronous telemetry writes to SQLite (used by tests and
/// clean shutdowns).
pub fn flush() -> bool {
    let guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some((_, w)) => w.flush(),
        None => true,
    }
}

fn target_of(side: Side) -> RouteTarget {
    match side {
        Side::Local => RouteTarget::Local,
        Side::Frontier => RouteTarget::Frontier,
    }
}

fn stage_of(reason: Reason) -> RouteStage {
    match reason {
        Reason::LocalOnly | Reason::RetryFrontier | Reason::PreferCloud => {
            RouteStage::Stage0PinPrivacy
        }
        Reason::Contended => RouteStage::Stage1ResourceGate,
        Reason::OnlineKind
        | Reason::Context
        | Reason::Prefill
        | Reason::Images
        | Reason::Difficulty => RouteStage::Stage2ComplexityContext,
        Reason::LoopLock | Reason::Cold | Reason::ColdLoad | Reason::Fits => {
            RouteStage::Stage3StickyWarm
        }
        Reason::StruckOut => RouteStage::Stage4RuntimeEscalation,
    }
}

fn auto_escalated(verdict: Verdict) -> bool {
    match verdict.reason {
        Reason::StruckOut => true,
        Reason::Contended
        | Reason::OnlineKind
        | Reason::Context
        | Reason::Prefill
        | Reason::Images
        | Reason::Difficulty
        | Reason::Cold => verdict.side == Side::Frontier,
        Reason::LocalOnly
        | Reason::RetryFrontier
        | Reason::PreferCloud
        | Reason::LoopLock
        | Reason::ColdLoad
        | Reason::Fits => false,
    }
}

fn verdict_from_rule(rule: &str, local: bool) -> Option<Verdict> {
    let (side, reason) = match rule {
        "stage0:local_only" | "mode:always_local" | "mode:keep_local" => {
            (Side::Local, Reason::LocalOnly)
        }
        "stage0:retry_frontier" | "mode:retry_frontier" => (Side::Frontier, Reason::RetryFrontier),
        "stage0:prefer_cloud" => (Side::Frontier, Reason::PreferCloud),
        "stage1:contended" => (Side::Frontier, Reason::Contended),
        "stage2:online_kind" => (Side::Frontier, Reason::OnlineKind),
        "stage2:context" => (Side::Frontier, Reason::Context),
        "stage2:prefill" => (Side::Frontier, Reason::Prefill),
        "stage2:images" => (Side::Frontier, Reason::Images),
        "stage2:difficulty" => (Side::Frontier, Reason::Difficulty),
        "stage3:loop_lock" => (
            if local { Side::Local } else { Side::Frontier },
            Reason::LoopLock,
        ),
        "stage3:cold" => (Side::Frontier, Reason::Cold),
        "stage3:cold_load" => (Side::Local, Reason::ColdLoad),
        "stage3:fits" => (Side::Local, Reason::Fits),
        "stage4:repeat_loop"
        | "stage4:tool_errors"
        | "stage4:edit_misses"
        | "stage4:check_failures"
        | "stage4:contended"
        | "stage4:no_capable_local"
        | "stage4:two_strikes" => (Side::Frontier, Reason::StruckOut),
        _ => return None,
    };
    Some(Verdict { side, reason })
}

fn on_device(rec: &RouteRecord, decision: &Decision) -> bool {
    decision.on_device() || super::local::is_local(&rec.used.model)
}

/// Runtime handoff after the preliminary stage verdict: two strikes, a
/// verify escalate, or a recorded handoff. Only counts when the call
/// actually left the device.
fn runtime_reason(rec: &RouteRecord, local: bool) -> Option<&'static str> {
    if local {
        return None;
    }
    for rule in [
        "stage4:repeat_loop",
        "stage4:tool_errors",
        "stage4:edit_misses",
        "stage4:check_failures",
        "stage4:contended",
        "stage4:no_capable_local",
        "stage4:two_strikes",
    ] {
        if rec.rule_ids.iter().any(|r| r == rule) {
            return Some(rule);
        }
    }
    if rec.rule_ids.iter().any(|r| r == "local:escalate_verify") {
        return Some("local:escalate_verify");
    }
    if rec
        .rule_ids
        .iter()
        .any(|r| r.starts_with("E2:") || r.starts_with("handoff:"))
        || !rec.handoffs.is_empty()
    {
        return rec
            .rule_ids
            .iter()
            .find(|r| r.starts_with("E2:") || r.starts_with("handoff:"))
            .map(|r| {
                if r.starts_with("E2:") {
                    "runtime:e2"
                } else {
                    "runtime:handoff"
                }
            })
            .or(Some("runtime:handoff"));
    }
    None
}

fn recorded_auto_escalated(rec: &RouteRecord, decision: &Decision) -> bool {
    let (verdict, recognized) = verdict_from_record(rec, decision);
    recognized && auto_escalated(verdict)
}

fn verdict_from_record(rec: &RouteRecord, decision: &Decision) -> (Verdict, bool) {
    let local = on_device(rec, decision);
    let recognized = rec
        .rule_ids
        .iter()
        .find_map(|rule| verdict_from_rule(rule, local));
    let mut verdict = recognized.unwrap_or(Verdict {
        side: if local { Side::Local } else { Side::Frontier },
        reason: if local {
            Reason::Fits
        } else {
            Reason::Difficulty
        },
    });
    // Persist where the call actually ran. A frontier verdict can fall back
    // to the device when no cloud route is available.
    verdict.side = if local { Side::Local } else { Side::Frontier };
    (verdict, recognized.is_some())
}

fn user_override_of(kind: TurnOverride) -> UserOverride {
    match kind {
        TurnOverride::RetryFrontier => UserOverride::RetryFrontier,
        TurnOverride::KeepLocal => UserOverride::KeepLocal,
    }
}

fn task_class_of(rec: &RouteRecord) -> String {
    if rec.class.trim().is_empty() {
        "general".to_string()
    } else {
        core::normalize_label(&rec.class, "general", 48).to_ascii_lowercase()
    }
}

/// What one finished call tells the log.
struct Call<'a> {
    target: RouteTarget,
    stage: RouteStage,
    reason_code: String,
    auto_escalated: bool,
    task_class: &'a str,
    was_warm: bool,
    prompt_tokens: u64,
    ttft_ms: Option<u64>,
    tg_tps: Option<f64>,
    tool_failures: u32,
    lanes: Lanes,
    detail: TurnDetail,
}

/// The cost side of a call: the lane it ran in and what it saved.
#[derive(Debug, Clone, Default)]
struct Lanes {
    route: Option<RouteLane>,
    origin: Option<RouteLane>,
    task_kind: String,
    model_id: String,
    saved: super::cost_aware::Saved,
    band: Option<QuotaBand>,
}

fn turn_telemetry_key(key: &str, id: u64) -> String {
    format!("{key}\u{1f}{id}")
}

/// How hard a turn is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    #[default]
    Light,
    Standard,
    Heavy,
    Extreme,
}

const LEVELS: [(&str, Level, routing::Level); 4] = [
    ("light", Level::Light, routing::Level::Light),
    ("standard", Level::Standard, routing::Level::Standard),
    ("heavy", Level::Heavy, routing::Level::Heavy),
    ("extreme", Level::Extreme, routing::Level::Extreme),
];

impl Level {
    fn row(self) -> (&'static str, Level, u8) {
        let (name, level, core) = LEVELS[self as usize];
        (name, level, routing::current().thresholds().required(core))
    }

    fn of(d: f64) -> Self {
        match (d * 100.0).round() as u32 {
            0..30 => Self::Light,
            30..55 => Self::Standard,
            55..80 => Self::Heavy,
            _ => Self::Extreme,
        }
    }
}

/// The kind of skill a turn asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Domain {
    #[default]
    Chat,
    Writing,
    Agentic,
    Code,
    Reasoning,
    LongContext,
}

const DOMAINS: [(&str, Domain); 6] = [
    ("chat", Domain::Chat),
    ("writing", Domain::Writing),
    ("agentic", Domain::Agentic),
    ("code", Domain::Code),
    ("reasoning", Domain::Reasoning),
    ("long_context", Domain::LongContext),
];

/// Context past which a turn counts as long-context work.
const LONG_CONTEXT_TOKENS: u64 = 60_000;

impl Domain {
    /// The capability record's score, read straight from the routing facts.
    fn skill(self, m: &LocalModel) -> u8 {
        let d = routing::Domain::ALL[self as usize];
        routing::current()
            .model(m.id)
            .and_then(|f| f.skills.get(&d))
            .map_or_else(
                || record::for_catalog(m, None, record::Memory::Gpu).skill(d),
                |s| s.score,
            )
    }

    fn of(call: &RouteCall<'_>, ask: Option<&AskRead>, prior: &[&str]) -> Self {
        let class = call.class.trim();
        let action = || super::action_intent::classify(call.text, prior).map(|a| a.kind);
        match ask.map(|a| a.kind) {
            Some(AskKind::CodeSmall | AskKind::CodeMulti | AskKind::Debug | AskKind::Design) => {
                Self::Code
            }
            Some(AskKind::Math) => Self::Reasoning,
            Some(AskKind::Creative) => Self::Writing,
            Some(AskKind::Greeting) => Self::Chat,
            Some(kind) => match action() {
                Some(ActionKind::Coding) => Self::Code,
                Some(ActionKind::Agentic) => Self::Agentic,
                None if call.ctx_tokens > LONG_CONTEXT_TOKENS => Self::LongContext,
                None if kind == AskKind::Plan => Self::Reasoning,
                None if kind == AskKind::Research => Self::Agentic,
                None => Self::Chat,
            },
            None if class.starts_with("code:") || class == "debug" || class == "design" => {
                Self::Code
            }
            None if class == "plan" || class == "chat:reason" => Self::Reasoning,
            None if class.starts_with("chat:") => Self::Chat,
            None => Self::Agentic,
        }
    }
}

/// What the router knew about a user turn's call when it decided, and what
/// the call went through before it ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capture {
    /// The local model loaded before the call.
    pub resident: Option<String>,
    pub knn: Option<Confidence>,
    pub looped: bool,
    /// The user sent the turn online.
    pub user_choice: bool,
    /// The window the device would have run the call in.
    pub local_window: Option<u64>,
    pub level: Level,
    pub domain: Domain,
    /// Best skill any installed local model has in `domain`.
    pub best_skill: u8,
    pub routed: String,
    pub routed_local: bool,
    /// Retries and failovers inside the call.
    pub retries: u32,
    /// Local models tried inside the call.
    pub tried: Vec<String>,
}

/// The call belongs to a user turn of the run loop.
pub(super) fn in_user_turn(call: &RouteCall<'_>) -> bool {
    call.turn_id.is_some()
        && !super::live::chat_key(call).is_empty()
        && super::ladder::user_facing(call.class)
        && !super::live::in_helper()
}

fn catalog(id: &str) -> Option<&'static LocalModel> {
    nyx_core::local_setup::model_by_id(id.strip_prefix("local:").unwrap_or(id))
}

fn model_name(id: &str) -> String {
    catalog(id).map_or_else(|| id.to_string(), |m| m.id.to_string())
}

fn file_name(file: &Path) -> String {
    match super::local_swap::catalog_for(file) {
        Some(m) => m.id.to_string(),
        None => super::local::discovered_model_id(file, None),
    }
}

/// The local model that runs a call sent to `id`.
fn local_name(id: &str) -> String {
    if id == super::local::FLEET_GPU_ROUTE_ID {
        return id.to_string();
    }
    super::local_sidecar::loaded().map_or_else(|| model_name(id), |l| file_name(&l.model))
}

fn tagged<'a>(rules: &'a [String], tag: &'a str) -> impl Iterator<Item = &'a str> {
    rules.iter().filter_map(move |r| r.strip_prefix(tag))
}

/// What [`capture`] reads from a decision.
pub(super) struct Seen<'a> {
    pub ask: Option<&'a AskRead>,
    pub prior: &'a [&'a str],
    pub d: f64,
    pub rules: &'a [String],
    pub installed: &'a [&'a str],
    pub resident: Option<&'a Path>,
    pub knn: Option<Confidence>,
    pub looped: bool,
    pub user_choice: bool,
    pub local_window: Option<u64>,
    pub routed: String,
    pub routed_local: bool,
}

/// Reads the turn. `level:<name>` and `domain:<name>` rule ids win over the
/// reading made here from difficulty and the kind of ask. A follow-up keeps
/// the reading of the turn before.
pub(super) fn capture(call: &RouteCall<'_>, seen: Seen<'_>) -> Capture {
    let level = tagged(seen.rules, "level:")
        .find_map(|n| LEVELS.iter().find(|l| l.0 == n))
        .map(|l| l.1);
    let domain = tagged(seen.rules, "domain:")
        .find_map(|n| DOMAINS.iter().find(|d| d.0 == n))
        .map(|d| d.1);
    let kept = (level.is_none() && domain.is_none())
        .then(|| kept_reading(call, seen.ask))
        .flatten();
    let (level, domain) = kept.unwrap_or_else(|| {
        (
            level.unwrap_or_else(|| Level::of(seen.d)),
            domain.unwrap_or_else(|| Domain::of(call, seen.ask, seen.prior)),
        )
    });
    let best_skill = if level >= Level::Heavy {
        seen.installed
            .iter()
            .filter_map(|id| catalog(id))
            .map(|m| domain.skill(m))
            .max()
            .unwrap_or(0)
    } else {
        0
    };
    Capture {
        resident: seen.resident.map(file_name),
        knn: seen.knn,
        looped: seen.looped,
        user_choice: seen.user_choice,
        local_window: seen.local_window,
        level,
        domain,
        best_skill,
        routed: model_name(&seen.routed),
        routed_local: seen.routed_local,
        retries: 0,
        tried: Vec::new(),
    }
}

impl Capture {
    /// The call goes out to `id`.
    pub(super) fn sent_to(&mut self, id: &str, local: bool) {
        self.routed = model_name(id);
        self.routed_local = local;
    }

    /// A local model just ran (or failed to run) this call sent to `id`.
    pub(super) fn tried_local(&mut self, id: &str) {
        push_new(&mut self.tried, local_name(id));
    }
}

fn push_new(list: &mut Vec<String>, id: String) {
    if !list.contains(&id) {
        list.push(id);
    }
}

/// The newest user turn of one chat.
#[derive(Debug, Clone, Default)]
struct Turn {
    id: u64,
    hash: String,
    index: u32,
    level: Level,
    domain: Domain,
    best_skill: u8,
    resident: Option<String>,
    retries: u32,
    tried: Vec<String>,
    fallback: Option<String>,
    looped: bool,
    last_local: bool,
    last_failed: bool,
    /// The model a stall moved the turn to.
    moved_to: Option<String>,
    struck_out: bool,
}

const TURNS_CAP: usize = 128;
static TURNS: Mutex<BTreeMap<String, Turn>> = Mutex::new(BTreeMap::new());

fn turns() -> std::sync::MutexGuard<'static, BTreeMap<String, Turn>> {
    TURNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The reading a later call of the same turn, or a follow-up, keeps.
fn kept_reading(call: &RouteCall<'_>, ask: Option<&AskRead>) -> Option<(Level, Domain)> {
    let follows = ask.is_some_and(|a| a.rules.iter().any(|r| r == "ask:follow"));
    turns()
        .get(super::live::chat_key(call))
        .filter(|t| follows || Some(t.id) == call.turn_id)
        .map(|t| (t.level, t.domain))
}

thread_local! {
    /// Tests or lint that ran on this thread since its last call.
    static CHECKED: Cell<Option<bool>> = const { Cell::new(None) };
}

/// A test, build or lint run on this thread ended.
pub(crate) fn note_check(passed: bool) {
    CHECKED.with(|c| c.set(Some(c.get().unwrap_or(true) && passed)));
}

/// This call opens a user turn the chat hasn't counted yet.
pub(super) fn opens_turn(call: &RouteCall<'_>, decision: &Decision) -> bool {
    decision.capture.is_some()
        && turns()
            .get(super::live::chat_key(call))
            .is_none_or(|t| Some(t.id) != call.turn_id)
}

/// Whether a local model struck out in `key`'s running turn, and whether a
/// loop caused it.
fn strike_of(key: &str) -> (bool, bool) {
    if super::escalate::frontier_turn(key) != Some(Frontier::StruckOut) {
        return (false, false);
    }
    match super::escalate::strike_detail(key).map(|s| s.trigger) {
        Some(StrikeTrigger::Gaming | StrikeTrigger::Contended) => (false, false),
        Some(StrikeTrigger::RepeatLoop) => (true, true),
        _ => (true, false),
    }
}

impl Turn {
    /// Folds in what happened since the turn's last call.
    fn catch_up(&mut self, key: &str) -> TurnSettle {
        let (struck, looped) = strike_of(key);
        let mut climbed = false;
        let held = super::escalate::held(key);
        if held.is_some() && held != self.moved_to {
            self.moved_to = held;
            // Only the calls before the climb failed. The stronger model
            // gets its own outcome.
            climbed = self.last_local;
            self.retries += 1;
        } else if struck && !self.struck_out {
            self.retries += 1;
        }
        let newly_looped = looped && !self.looped;
        self.looped |= looped;
        self.struck_out |= struck;
        TurnSettle {
            conversation_id: self.hash.clone(),
            turn_index: self.index,
            struck_out: struck || climbed,
            test_or_lint_passed: CHECKED.with(Cell::take),
            loop_detected: newly_looped,
        }
    }
}

fn settle(config_dir: &Path, settle: TurnSettle) {
    if !settle.struck_out && settle.test_or_lint_passed.is_none() && !settle.loop_detected {
        return;
    }
    let db_path = config_dir.join(core::DB_FILE);
    let guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, w)) = guard.as_ref()
        && *p == db_path
    {
        w.settle_turn(settle);
    }
}

/// Why a switch to an online model happened, when the stage sent the turn
/// there.
pub(super) fn switch_reason(why: Reason) -> SwitchReason {
    match why {
        Reason::RetryFrontier | Reason::PreferCloud => SwitchReason::UserPick,
        Reason::StruckOut => SwitchReason::Failure,
        Reason::Contended => SwitchReason::Hardware,
        Reason::Context | Reason::Prefill => SwitchReason::ContextOverflow,
        Reason::Images => SwitchReason::Vision,
        Reason::Difficulty => SwitchReason::Complex,
        Reason::Cold => SwitchReason::Unavailable,
        Reason::OnlineKind
        | Reason::LoopLock
        | Reason::LocalOnly
        | Reason::ColdLoad
        | Reason::Fits => SwitchReason::TaskClass,
    }
}

/// Why a call ran online.
fn fallback_reason(key: &str, rec: &RouteRecord, cap: &Capture) -> String {
    let mut rules: Vec<String> = rec.handoffs.iter().map(|h| h.rule.clone()).collect();
    rules.extend(rec.rule_ids.iter().cloned());
    rules.extend(super::route_mode::mode_rules(
        super::route_mode::last_steer(key),
    ));
    if cap.routed_local {
        rules.push("handoff:error".into());
    }
    if let Some(code) = core::fallback_code(rules.iter().map(String::as_str)) {
        return code.into();
    }
    let legacy = super::route_mode::reason_code(&rules, false);
    let chosen = matches!(
        legacy.as_str(),
        "mode:retry_frontier"
            | "stage0:retry_frontier"
            | "mode:prefer_cloud"
            | "stage0:prefer_cloud"
            | "words:model"
            | super::free_roster::PICK_RULE
    );
    if chosen || (cap.user_choice && !cap.routed_local) {
        return core::USER_CHOICE.into();
    }
    legacy
}

/// The v3 detail of one finished call. `counted` is how many user turns the
/// chat has had, this one included.
pub(super) fn turn_detail(
    config_dir: &Path,
    call: &RouteCall<'_>,
    rec: &RouteRecord,
    decision: &Decision,
    done: &RouteDone,
    counted: u32,
) -> Option<TurnDetail> {
    let cap = decision.capture.as_ref()?;
    let id = call.turn_id?;
    let key = super::live::chat_key(call);
    let local = on_device(rec, decision);
    let model = if local {
        local_name(&rec.used.model)
    } else {
        rec.used.model.clone()
    };
    let loaded = super::local_sidecar::loaded();
    let now_loaded = loaded.as_ref().map(|l| file_name(&l.model));
    let window = if local {
        // The window the server runs with now, which a cold start or a swap
        // may have changed since the decision.
        loaded
            .filter(|_| model != super::local::FLEET_GPU_ROUTE_ID)
            .map(|l| {
                l.launch
                    .map_or_else(super::local_perf::effective_ctx, |a| u64::from(a.ctx))
            })
            .or(cap.local_window)
    } else {
        super::live::snapshot(config_dir)
            .0
            .get(&rec.used.model)
            .and_then(|r| r.meta.context_length)
    };
    let reason = (!local).then(|| fallback_reason(key, rec, cap));

    let mut map = turns();
    let mut earlier = None;
    if map.get(key).is_none_or(|t| t.id != id) {
        CHECKED.with(|c| c.set(None));
        if map.len() >= TURNS_CAP && !map.contains_key(key) {
            map.clear();
        }
        let mut turn = Turn {
            id,
            hash: core::conversation_hash(key),
            index: counted.saturating_sub(1),
            level: cap.level,
            domain: cap.domain,
            best_skill: cap.best_skill,
            resident: cap.resident.clone(),
            moved_to: super::escalate::held(key),
            ..Turn::default()
        };
        (turn.struck_out, turn.looped) = strike_of(key);
        map.insert(key.to_string(), turn);
    } else if let Some(turn) = map.get_mut(key) {
        turn.retries += u32::from(turn.last_failed);
        earlier = Some(turn.catch_up(key));
    }
    let turn = map.get_mut(key)?;
    turn.retries += cap.retries.max(rec.handoffs.len() as u32);
    turn.looped |= cap.looped;
    for m in &cap.tried {
        push_new(&mut turn.tried, m.clone());
    }
    if local {
        push_new(&mut turn.tried, model.clone());
    }
    turn.last_local = local;
    turn.last_failed = !done.ok;
    let fallback_reason = reason.map(|r| match &turn.fallback {
        // A later step only holds the lock an earlier one took.
        Some(first) if r == "stage3:loop_lock" => first.clone(),
        _ => r,
    });
    if fallback_reason.is_some() {
        turn.fallback.clone_from(&fallback_reason);
    }
    let swapped = cap
        .resident
        .as_ref()
        .zip(now_loaded.as_ref())
        .is_some_and(|(before, after)| before != after);
    let (level, _, need) = turn.level.row();
    let under_powered = (done.ok && turn.level >= Level::Heavy && turn.best_skill >= need)
        .then(|| local && catalog(&model).map_or(0, |m| turn.domain.skill(m)) < need);
    let load_ms = rec.switch.as_ref().map_or(0, |s| s.load_ms);
    let detail = TurnDetail {
        conversation_id: Some(turn.hash.clone()),
        turn_index: Some(turn.index),
        turn_success: Some(done.ok && !(local && turn.struck_out)),
        resident_model_before: turn.resident.clone(),
        swapped: Some(swapped),
        swap_cost_ms: Some(load_ms),
        difficulty_score: Some(rec.d),
        knn_confidence: cap.knn.map(|c| Confidence::share(c.raw)),
        knn_confidence_calibrated: cap.knn.and_then(|c| c.calibrated).map(Confidence::share),
        ctx_fill_pct: core::ctx_fill_pct(rec.ctx_tokens, window),
        retry_count: Some(turn.retries),
        user_correction: Some(false),
        has_image: Some(call.needs_image || call.images > 0),
        needs_tools: Some(call.needs_tools || call.planned_tools > 0),
        loop_detected: Some(turn.looped),
        test_or_lint_passed: None,
        served_model: done.ok.then_some(model),
        routed_model: Some(cap.routed.clone()),
        fallback_reason,
        local_tried: turn.tried.clone(),
        task_level: Some(level.into()),
        under_powered,
        active_ms: rec.signals.latency.map(|ms| ms.max(load_ms)),
    };
    drop(map);
    if let Some(earlier) = earlier {
        settle(config_dir, earlier);
    }
    Some(detail)
}

/// Marks the newest recorded call of `conversation_id` as corrected by the
/// user, and failed. Queue it before the correcting turn's own first call.
pub fn mark_correction(config_dir: &Path, conversation_id: &str) -> bool {
    if conversation_id.is_empty() {
        return false;
    }
    let hash = core::conversation_hash(conversation_id);
    ensure_writer(config_dir, |w| w.mark_correction(hash))
}

/// The routing report over the last [`core::REPORT_DAYS`] days. `None`
/// before anything was recorded.
pub fn report(config_dir: &Path, now_ms: u64) -> Result<Option<core::RouteReport>, String> {
    let db_path = config_dir.join(core::DB_FILE);
    if !db_path.exists() {
        return Ok(None);
    }
    TelemetryStore::open(&db_path)?
        .report(now_ms, core::REPORT_DAYS)
        .map(Some)
}

/// Schedules a non-blocking finalization command for a tracked root turn's
/// persisted savings, and settles what happened after its last call. Does
/// not open a new database when none is already open for `config_dir`.
pub fn finalize_turn(config_dir: &Path, key: &str, id: u64, succeeded: bool) -> bool {
    if key.is_empty() {
        return true;
    }
    let after = turns()
        .get_mut(key)
        .filter(|t| t.id == id)
        .map(|t| t.catch_up(key));
    if let Some(after) = after {
        settle(config_dir, after);
    }
    let db_path = config_dir.join(core::DB_FILE);
    let guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some((p, w)) if *p == db_path => w.finalize_turn(turn_telemetry_key(key, id), succeeded),
        _ => true,
    }
}

fn enqueue_turn(config_dir: &Path, call: Call<'_>, now_ms: u64, turn_key: Option<String>) -> bool {
    let (hardware_tier, hardware_fingerprint) = current_tier_and_fp();
    let event = TelemetryEvent {
        timestamp: i64::try_from(now_ms).unwrap_or(i64::MAX),
        hardware_tier,
        hardware_fingerprint,
        os_backend: super::hardware_profiler::os_backend(),
        task_class: core::normalize_label(call.task_class, "general", 48).to_ascii_lowercase(),
        route_target: call.target,
        route_stage: call.stage,
        route_reason_code: call.reason_code,
        was_warm: call.was_warm,
        prompt_tokens: call.prompt_tokens,
        ttft_ms: call.ttft_ms,
        tg_tps: call.tg_tps,
        tool_failures: call.tool_failures,
        auto_escalated: call.auto_escalated,
        user_override: None,
        contention_state: current_contention_state(),
        route_lane: call.lanes.route.unwrap_or(match call.target {
            RouteTarget::Local => RouteLane::Local,
            RouteTarget::Frontier => RouteLane::Frontier,
        }),
        origin_lane: call.lanes.origin,
        task_kind: call.lanes.task_kind,
        model_id: call.lanes.model_id,
        estimated_frontier_tokens_saved: call.lanes.saved.tokens,
        estimated_cost_saved_usd: call.lanes.saved.usd,
        free_quota_band: call.lanes.band,
        detail: call.detail,
    };
    ensure_writer(config_dir, |w| w.enqueue_for_turn(event, turn_key))
}

/// Records a completed routed turn from the stage verdict without blocking.
pub fn record_stage_turn(
    config_dir: &Path,
    verdict: Verdict,
    task_class: &str,
    was_warm: bool,
    prompt_tokens: u64,
    ttft_ms: Option<u64>,
    tg_tps: Option<f64>,
    tool_failures: u32,
    now_ms: u64,
) -> bool {
    let call = Call {
        target: target_of(verdict.side),
        stage: stage_of(verdict.reason),
        reason_code: verdict.rule().to_string(),
        auto_escalated: auto_escalated(verdict),
        task_class,
        was_warm,
        prompt_tokens,
        ttft_ms,
        tg_tps,
        tool_failures,
        lanes: Lanes::default(),
        detail: TurnDetail::default(),
    };
    enqueue_turn(config_dir, call, now_ms, None)
}

/// Records a completed turn from `live::route_log` via the async writer.
#[allow(clippy::too_many_arguments)]
pub fn record_turn(
    config_dir: &Path,
    call: &RouteCall<'_>,
    rec: &RouteRecord,
    decision: &Decision,
    done: &RouteDone,
    ttft_ms: Option<u64>,
    was_warm: bool,
    now_ms: u64,
) -> bool {
    let tg_tps = rec.local.as_ref().and_then(|l| l.decode_tps);
    let tool_failures = call.failures.max(rec.signals.failures);
    let key = super::live::chat_key(call);
    let turn_id = super::live::call_turn(call);
    let turn_key =
        super::cost_aware::is_tracked(key, turn_id).then(|| turn_telemetry_key(key, turn_id));
    let lanes = lanes_of(call, rec, decision, done, |id| {
        super::live::snapshot(config_dir)
            .0
            .get(id)
            .map(|r| r.meta.prices.clone())
    });
    let class = task_class_of(rec);
    let placed = decision.placed.as_ref();
    let code = placed.and_then(|p| p.reason).map(Reasons::code);
    let row = |target, stage, reason_code, auto_escalated| Call {
        target,
        stage,
        reason_code,
        auto_escalated,
        task_class: &class,
        was_warm,
        prompt_tokens: done.usage.input_tokens,
        ttft_ms,
        tg_tps,
        tool_failures,
        lanes: lanes.clone(),
        detail: rec.turn.clone().unwrap_or_default(),
    };
    if lanes.origin == Some(RouteLane::FreeCloud) {
        // Only an answer that wasn't good enough counts against the free
        // models. A limit or an outage says nothing about what they can do.
        let weak = placed.and_then(|p| p.reason) == Some(Reasons::EscalateFreeWeak);
        let code = code.unwrap_or("runtime:handoff").to_string();
        let target = target_of(verdict_from_record(rec, decision).0.side);
        let call = row(target, RouteStage::Stage4RuntimeEscalation, code, weak);
        return enqueue_turn(config_dir, call, now_ms, turn_key);
    }
    if let Some(runtime) = runtime_reason(rec, on_device(rec, decision)) {
        let call = row(
            RouteTarget::Frontier,
            RouteStage::Stage4RuntimeEscalation,
            code.unwrap_or(runtime).to_string(),
            true,
        );
        return enqueue_turn(config_dir, call, now_ms, turn_key);
    }
    let (verdict, recognized) = verdict_from_record(rec, decision);
    let reason_code = match code {
        Some(code) => code.to_string(),
        None if recognized => verdict.rule().to_string(),
        None => rec
            .rule_ids
            .first()
            .cloned()
            .unwrap_or_else(|| "default_route".to_string()),
    };
    let call = row(
        target_of(verdict.side),
        stage_of(verdict.reason),
        reason_code,
        recorded_auto_escalated(rec, decision),
    );
    enqueue_turn(config_dir, call, now_ms, turn_key)
}

/// Settles what the turn saved with this call and names its lanes.
fn lanes_of(
    call: &RouteCall<'_>,
    rec: &RouteRecord,
    decision: &Decision,
    done: &RouteDone,
    prices: impl Fn(&str) -> Option<nyx_core::model_registry::Prices>,
) -> Lanes {
    let route = super::cost_aware::lane_of(&rec.used.provider, &rec.used.model);
    let placed = decision.placed.as_ref();
    let paid = placed.and_then(|p| p.instead_of.as_deref());
    let billed = match route {
        RouteLane::Frontier => Some(rec.used.model.as_str()),
        _ => paid,
    };
    let (origin, saved) = super::cost_aware::settle(
        super::live::chat_key(call),
        super::live::call_turn(call),
        route,
        done.ok,
        (done.usage.input_tokens, done.usage.output_tokens),
        billed.and_then(prices).as_ref(),
    );
    Lanes {
        route: Some(route),
        origin,
        task_kind: placed.map_or(String::new(), |p| p.kind.as_str().into()),
        model_id: rec.used.model.clone(),
        saved,
        band: placed.and_then(|p| p.band),
    }
}

/// Records a 1-click Retry on Frontier or Keep Local asynchronously, with the
/// lane that gave the reply it is about.
pub fn record_user_override(
    config_dir: &Path,
    conversation_id: &str,
    kind: TurnOverride,
    now_ms: u64,
) -> bool {
    let about = super::cost_aware::last(conversation_id);
    let (hardware_tier, hardware_fingerprint) = current_tier_and_fp();
    let override_kind = user_override_of(kind);
    let (target, reason_code) = match override_kind {
        UserOverride::RetryFrontier => (RouteTarget::Frontier, "stage0:retry_frontier"),
        UserOverride::KeepLocal => (RouteTarget::Local, "mode:keep_local"),
    };
    let row = TelemetryEvent {
        timestamp: i64::try_from(now_ms).unwrap_or(i64::MAX),
        hardware_tier,
        hardware_fingerprint,
        os_backend: super::hardware_profiler::os_backend(),
        task_class: "general".to_string(),
        route_target: target,
        route_stage: RouteStage::Stage0PinPrivacy,
        route_reason_code: reason_code.to_string(),
        was_warm: false,
        prompt_tokens: 0,
        ttft_ms: None,
        tg_tps: None,
        tool_failures: 0,
        auto_escalated: false,
        user_override: Some(override_kind),
        contention_state: current_contention_state(),
        route_lane: match target {
            RouteTarget::Local => RouteLane::Local,
            RouteTarget::Frontier => RouteLane::Frontier,
        },
        origin_lane: about.as_ref().map(|p| p.lane),
        task_kind: about.map_or(String::new(), |p| p.kind.as_str().into()),
        model_id: String::new(),
        estimated_frontier_tokens_saved: 0,
        estimated_cost_saved_usd: 0.0,
        free_quota_band: None,
        detail: TurnDetail::default(),
    };
    ensure_writer(config_dir, |w| w.enqueue(row))
}

/// Evaluates the local auto-tuner when due (every 100 turns or weekly).
/// Refreshes the in-memory threshold cache and requests a silent hardware
/// micro-benchmark re-probe if live throughput dropped >30% below baseline.
pub fn maybe_tune(config_dir: &Path, now_ms: u64) -> Option<TuneOutcome> {
    let plan = super::hardware_profiler::current()?;
    let db_path = config_dir.join(core::DB_FILE);
    if !db_path.exists() {
        return None;
    }
    let thresholds_path = config_dir.join(core::THRESHOLDS_FILE);
    let store = TelemetryStore::open(&db_path).ok()?;
    let cfg = TunerConfig::default();
    let outcome = core::run_tuner_if_due(&store, &thresholds_path, &plan, &cfg, now_ms, false)
        .ok()
        .flatten()?;
    store_thresholds_cache(thresholds_path, outcome.thresholds.clone());
    if outcome.reprobe_required {
        super::hardware_profiler::request_reprobe();
    }
    Some(outcome)
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod tests;
