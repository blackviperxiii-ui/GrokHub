//! Live wiring for [`nyx_core::route_telemetry`], plus thin adapter seams
//! for the 5-stage auto-router (Auto-Route 3) and UI route-pill overrides
//! (Auto-Route 4).
//!
//! All database writes are strictly asynchronous and non-blocking off the
//! routing hot path. No telemetry ever leaves the device.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use nyx_core::hardware_tier::{HardwarePlan, HardwareTier};
use nyx_core::route_telemetry::{
    self as core, AsyncTelemetryWriter, ContentionState, RouteStage, RouteTarget, TelemetryEvent,
    TelemetryStore, TuneOutcome, TunedThresholds, TunerConfig, UserOverride,
};

use super::contention::{self, Reason as ContentionReason, State as LiveContentionState};
use super::live::{Decision, RouteCall, RouteDone};
use super::log::RouteRecord;

static THRESHOLD_CACHE: Mutex<Option<(PathBuf, TunedThresholds)>> = Mutex::new(None);
static WRITER: Mutex<Option<(PathBuf, AsyncTelemetryWriter)>> = Mutex::new(None);

/// Thin Auto-Route 3 adapter describing the 5-stage router decision for one
/// turn. Replace this struct's construction with the real 5-stage router type
/// once Auto-Route 3 merges into `beta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageDecision {
    pub target: RouteTarget,
    pub stage: RouteStage,
    pub reason_code: String,
    pub auto_escalated: bool,
    pub was_warm: bool,
    pub task_class: String,
}

/// Thin Auto-Route 4 adapter describing a 1-click user override from the
/// route pill (`Retry on Frontier` or `Keep Local`). Replace with the real
/// Auto-Route 4 event type once it merges into `beta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserOverrideEvent {
    pub override_kind: UserOverride,
    pub task_class: String,
    pub prompt_tokens: u64,
    pub was_warm: bool,
}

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

/// Infers a [`StageDecision`] from the current router's [`RouteRecord`] and
/// [`Decision`] until Auto-Route 3's 5-stage router types land in `beta`.
pub fn infer_stage_decision(
    rec: &RouteRecord,
    decision: &Decision,
    contended: bool,
    was_warm: bool,
) -> StageDecision {
    let target = if decision.on_device() || super::local::is_local(&rec.used.model) {
        RouteTarget::Local
    } else {
        RouteTarget::Frontier
    };
    let has = |needle: &str| rec.rule_ids.iter().any(|r| r == needle);
    let has_prefix = |prefix: &str| rec.rule_ids.iter().any(|r| r.starts_with(prefix));

    let (stage, reason_code, auto_escalated) = if let Some(code) = rec
        .rule_ids
        .iter()
        .find(|r| {
            r.starts_with("stage0:")
                || r.starts_with("stage1:")
                || r.starts_with("stage2:")
                || r.starts_with("stage3:")
                || r.starts_with("stage4:")
        })
        .cloned()
    {
        let stage = if code.starts_with("stage0:") {
            RouteStage::Stage0PinPrivacy
        } else if code.starts_with("stage1:") {
            RouteStage::Stage1ResourceGate
        } else if code.starts_with("stage2:") {
            RouteStage::Stage2ComplexityContext
        } else if code.starts_with("stage3:") {
            RouteStage::Stage3StickyWarm
        } else {
            RouteStage::Stage4RuntimeEscalation
        };
        let auto_escalated = target == RouteTarget::Frontier
            && matches!(
                code.as_str(),
                "stage1:contended"
                    | "stage2:online_kind"
                    | "stage2:context"
                    | "stage2:prefill"
                    | "stage2:images"
                    | "stage2:difficulty"
                    | "stage4:two_strikes"
            );
        (stage, code, auto_escalated)
    } else if has("local:escalate_verify")
        || has("E15:next_model")
        || has_prefix("E2:")
        || has_prefix("handoff:")
        || !rec.handoffs.is_empty()
    {
        let code = rec
            .rule_ids
            .iter()
            .find(|r| {
                *r == "local:escalate_verify"
                    || *r == "E15:next_model"
                    || r.starts_with("E2:")
                    || r.starts_with("handoff:")
            })
            .cloned()
            .unwrap_or_else(|| "runtime_escalation".to_string());
        (RouteStage::Stage4RuntimeEscalation, code, true)
    } else if contended || has(contention::RULE) || has("auto:gaming_online") {
        let code = if has(contention::RULE) {
            contention::RULE.to_string()
        } else if has("auto:gaming_online") {
            "auto:gaming_online".to_string()
        } else {
            "contended_online".to_string()
        };
        (
            RouteStage::Stage1ResourceGate,
            code,
            target == RouteTarget::Frontier,
        )
    } else if has("offline:switch")
        || has("offline:local_unavailable")
        || has("adult:local_only")
        || has("code:no_local")
        || has("privacy:local_only")
        || has("voice:no_local")
        || has("user_pin")
    {
        let code = rec
            .rule_ids
            .first()
            .cloned()
            .unwrap_or_else(|| "pin_or_privacy".to_string());
        (RouteStage::Stage0PinPrivacy, code, false)
    } else if has("size:upgrade:long")
        || has("size:long:no_free")
        || has("auto:big_online")
        || has("route:code_online")
        || has("route:research_online")
        || has("route:research_by_search")
    {
        let code = rec
            .rule_ids
            .iter()
            .find(|r| {
                matches!(
                    r.as_str(),
                    "size:upgrade:long"
                        | "size:long:no_free"
                        | "auto:big_online"
                        | "route:code_online"
                        | "route:research_online"
                        | "route:research_by_search"
                )
            })
            .cloned()
            .unwrap_or_else(|| "complexity_gate".to_string());
        (
            RouteStage::Stage2ComplexityContext,
            code,
            target == RouteTarget::Frontier,
        )
    } else if has("size:warm_local")
        || has("route:light_chat_local")
        || has("pin:keep")
        || has("pin:upgrade")
        || has("pin:downgrade")
        || was_warm
    {
        let code = rec
            .rule_ids
            .iter()
            .find(|r| {
                matches!(
                    r.as_str(),
                    "size:warm_local"
                        | "route:light_chat_local"
                        | "pin:keep"
                        | "pin:upgrade"
                        | "pin:downgrade"
                )
            })
            .cloned()
            .unwrap_or_else(|| {
                if target == RouteTarget::Local {
                    "warm_local".to_string()
                } else {
                    "sticky_frontier".to_string()
                }
            });
        (RouteStage::Stage3StickyWarm, code, false)
    } else {
        let code = rec
            .rule_ids
            .first()
            .cloned()
            .unwrap_or_else(|| "default_route".to_string());
        (RouteStage::Stage2ComplexityContext, code, false)
    };

    let task_class = if rec.class.trim().is_empty() {
        "general".to_string()
    } else {
        core::normalize_label(&rec.class, "general", 48).to_ascii_lowercase()
    };

    StageDecision {
        target,
        stage,
        reason_code,
        auto_escalated,
        was_warm,
        task_class,
    }
}

/// Direct seam for Auto-Route 3 to record a completed routed turn without
/// blocking the routing path.
pub fn record_stage_turn(
    config_dir: &Path,
    stage: &StageDecision,
    prompt_tokens: u64,
    ttft_ms: Option<u64>,
    tg_tps: Option<f64>,
    tool_failures: u32,
    now_ms: u64,
) -> bool {
    let (hardware_tier, hardware_fingerprint) = current_tier_and_fp();
    let event = TelemetryEvent {
        timestamp: i64::try_from(now_ms).unwrap_or(i64::MAX),
        hardware_tier,
        hardware_fingerprint,
        os_backend: super::hardware_profiler::os_backend(),
        task_class: stage.task_class.clone(),
        route_target: stage.target,
        route_stage: stage.stage,
        route_reason_code: stage.reason_code.clone(),
        was_warm: stage.was_warm,
        prompt_tokens,
        ttft_ms,
        tg_tps,
        tool_failures,
        auto_escalated: stage.auto_escalated,
        user_override: None,
        contention_state: current_contention_state(),
    };
    ensure_writer(config_dir, |w| w.enqueue(event))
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
    let contention_state = current_contention_state();
    let stage = infer_stage_decision(rec, decision, !contention_state.is_idle(), was_warm);
    let tg_tps = rec.local.as_ref().and_then(|l| l.decode_tps);
    let tool_failures = call.failures.max(rec.signals.failures);
    record_stage_turn(
        config_dir,
        &stage,
        done.usage.input_tokens,
        ttft_ms,
        tg_tps,
        tool_failures,
        now_ms,
    )
}

/// Direct seam for Auto-Route 4 to record a 1-click user override
/// (`Retry on Frontier` or `Keep Local`) asynchronously.
pub fn record_user_override(config_dir: &Path, event: UserOverrideEvent, now_ms: u64) -> bool {
    let (hardware_tier, hardware_fingerprint) = current_tier_and_fp();
    let (target, reason_code) = match event.override_kind {
        UserOverride::RetryFrontier => (RouteTarget::Frontier, "override:retry_frontier"),
        UserOverride::KeepLocal => (RouteTarget::Local, "override:keep_local"),
    };
    let row = TelemetryEvent {
        timestamp: i64::try_from(now_ms).unwrap_or(i64::MAX),
        hardware_tier,
        hardware_fingerprint,
        os_backend: super::hardware_profiler::os_backend(),
        task_class: core::normalize_label(&event.task_class, "general", 48).to_ascii_lowercase(),
        route_target: target,
        route_stage: RouteStage::Stage0PinPrivacy,
        route_reason_code: reason_code.to_string(),
        was_warm: event.was_warm,
        prompt_tokens: event.prompt_tokens,
        ttft_ms: None,
        tg_tps: None,
        tool_failures: 0,
        auto_escalated: false,
        user_override: Some(event.override_kind),
        contention_state: current_contention_state(),
    };
    ensure_writer(config_dir, |w| w.enqueue(row))
}

/// Records an Auto-Route 4 [`super::route_mode::TurnOverride`] directly into
/// the local async telemetry queue.
pub fn record_turn_override(
    config_dir: &Path,
    kind: super::route_mode::TurnOverride,
    task_class: &str,
    prompt_tokens: u64,
    was_warm: bool,
    now_ms: u64,
) -> bool {
    let override_kind = match kind {
        super::route_mode::TurnOverride::RetryFrontier => UserOverride::RetryFrontier,
        super::route_mode::TurnOverride::KeepLocal => UserOverride::KeepLocal,
    };
    record_user_override(
        config_dir,
        UserOverrideEvent {
            override_kind,
            task_class: task_class.to_string(),
            prompt_tokens,
            was_warm,
        },
        now_ms,
    )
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
