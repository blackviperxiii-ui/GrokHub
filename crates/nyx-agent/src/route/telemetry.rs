//! Live wiring for [`nyx_core::route_telemetry`].
//!
//! Stage, rule id and side come from [`super::stages::Verdict`]. Two-strike
//! handoffs come from [`crate::run`] via `stage4:two_strikes`. One-click
//! Retry on Frontier and Keep Local come from [`super::route_mode::TurnOverride`].
//!
//! All database writes are strictly asynchronous and non-blocking off the
//! routing hot path. No telemetry ever leaves the device.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use nyx_core::hardware_tier::{HardwarePlan, HardwareTier};
use nyx_core::route_telemetry::{
    self as core, AsyncTelemetryWriter, ContentionState, QuotaBand, RouteLane, RouteStage,
    RouteTarget, TelemetryEvent, TelemetryStore, TuneOutcome, TunedThresholds, TunerConfig,
    UserOverride,
};

use super::contention::{self, Reason as ContentionReason, State as LiveContentionState};
use super::cost_aware::Reason as Reasons;
use super::live::{Decision, RouteCall, RouteDone};
use super::log::RouteRecord;
use super::route_mode::TurnOverride;
use super::stages::{Reason, Side, Verdict};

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

/// Schedules a non-blocking finalization command for a tracked root turn's
/// persisted savings. Does not open a new database when none is already open
/// for `config_dir`.
pub fn finalize_turn(config_dir: &Path, key: &str, id: u64, succeeded: bool) -> bool {
    if key.is_empty() {
        return true;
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
