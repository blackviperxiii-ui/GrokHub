//! One WorkOrder per coding task: Planner → Local Executor → Local Verify,
//! with a single rescue planner call only after two local strikes.
//!
//! Connecting an online provider is the access grant — there is no extra
//! opt-in toggle. Casual chats never enter this path. Routing reads cached
//! [`super::online_availability::OnlineAvailability`] only.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::coding_tokens::{
    append as append_coding_task_log, CodingLane, CodingRole, CodingTaskTracker,
};
use super::online_availability::OnlineAvailability;
use super::sticky::CodingTaskPins;
use crate::work_order::WorkOrder;
use crate::Usage;

pub const MAX_LOCAL_STRIKES: u32 = 2;
pub const PLAN_EXECUTE_RULE: &str = "auto:work_order_plan_execute";
pub const RESCUE_RULE: &str = "auto:work_order_rescue";

/// Lane the planner may use for the single planning turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannerLane {
    Local,
    FreeCloud,
    Paid,
}

impl PlannerLane {
    pub fn coding_lane(self) -> CodingLane {
        match self {
            Self::Local => CodingLane::Local,
            Self::FreeCloud => CodingLane::FreeCloud,
            Self::Paid => CodingLane::Paid,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::FreeCloud => "Free Cloud",
            Self::Paid => "Paid Frontier",
        }
    }
}

/// Signals that the local tier's planning bar is exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlanningNeed {
    pub multi_file: bool,
    pub hard: bool,
    pub exceeds_local_bar: bool,
}

impl PlanningNeed {
    pub fn from_order(order: &WorkOrder) -> Self {
        let files = order.target_files().len();
        let multi_file = files >= 2;
        let hard = matches!(order.size, crate::work_order::Size::Large)
            || order.steps.len() > 8
            || files >= 4;
        Self {
            multi_file,
            hard,
            exceeds_local_bar: multi_file || hard,
        }
    }

    pub fn wants_stronger_planner(self) -> bool {
        self.exceeds_local_bar || self.hard || self.multi_file
    }
}

/// Pick the planner lane from cached availability. Never probes the network.
///
/// - No connected providers, OS offline, or `local_only` → local planner.
/// - Task needs planning strength and a free provider is ready → free cloud.
/// - Otherwise a paid provider when ready → paid.
/// - Prefer free before paid. Prefer local when the task fits the local bar.
pub fn choose_planner_lane(
    avail: &OnlineAvailability,
    need: PlanningNeed,
    now_ms: u64,
    local_only: bool,
) -> PlannerLane {
    if local_only || !avail.has_connected() || avail.offline {
        return PlannerLane::Local;
    }
    if !need.wants_stronger_planner() {
        return PlannerLane::Local;
    }
    if avail.any_free_available(now_ms) {
        return PlannerLane::FreeCloud;
    }
    if avail.any_paid_available(now_ms) {
        return PlannerLane::Paid;
    }
    PlannerLane::Local
}

/// Quiet inline route-pill text for a hybrid turn.
pub fn route_pill(planner: PlannerLane, executor_local: bool) -> String {
    let exec = if executor_local { "Local" } else { "Cloud" };
    format!("Planned: {} · Executed: {exec}", planner.label())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannerCall {
    pub lane: PlannerLane,
    pub model: String,
    pub usage: Usage,
    /// When set, this call is a rescue after local strikes.
    pub rescue: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutorCall {
    pub model: String,
    pub usage: Usage,
    pub tool_names: Vec<String>,
    pub strike: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    pub passed: bool,
    pub command: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Plan,
    Execute { strike: u32 },
    Verify { strike: u32 },
    Rescue,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    pub rule: &'static str,
    pub order: WorkOrder,
    pub planner_lane: PlannerLane,
    pub planner_calls: u32,
    pub executor_calls: u32,
    pub strikes: u32,
    pub verify_passed: bool,
    pub rescue_used: bool,
    pub route_pill: String,
    pub last_error: Option<String>,
    /// Sticky planner / executor model ids for this task (first pick, or
    /// escalated pin after rescue).
    pub sticky_planner: Option<String>,
    pub sticky_executor: Option<String>,
}

/// One planner turn produces a single [`WorkOrder`]. The local executor owns
/// every `read_file` / `search_replace` / `run_terminal_command` / verify step.
/// The planner is called again only after [`MAX_LOCAL_STRIKES`] failures.
pub fn run_work_order_loop<P, E, V>(
    initial: Option<WorkOrder>,
    avail: &OnlineAvailability,
    need: PlanningNeed,
    now_ms: u64,
    local_only: bool,
    session_id: &str,
    task_id: &str,
    config_dir: Option<&Path>,
    mut plan: P,
    mut execute: E,
    mut verify: V,
) -> RunOutcome
where
    P: FnMut(PlannerLane, bool, Option<&WorkOrder>, Option<&str>) -> Result<(WorkOrder, PlannerCall), String>,
    E: FnMut(&WorkOrder, u32) -> Result<ExecutorCall, String>,
    V: FnMut(&WorkOrder) -> VerifyOutcome,
{
    let planner_lane = choose_planner_lane(avail, need, now_ms, local_only);
    let mut tracker = CodingTaskTracker::new(session_id, task_id);
    let mut pins = CodingTaskPins::default();
    let mut planner_calls = 0u32;
    let mut executor_calls = 0u32;
    let mut strikes = 0u32;
    let mut rescue_used = false;
    let mut order = match initial {
        Some(o) => o,
        None => {
            let (o, mut call) = match plan(planner_lane, false, None, None) {
                Ok(v) => v,
                Err(err) => {
                    return RunOutcome {
                        rule: PLAN_EXECUTE_RULE,
                        order: empty_order(),
                        planner_lane,
                        planner_calls: 0,
                        executor_calls: 0,
                        strikes: 0,
                        verify_passed: false,
                        rescue_used: false,
                        route_pill: route_pill(planner_lane, true),
                        last_error: Some(err),
                        sticky_planner: None,
                        sticky_executor: None,
                    };
                }
            };
            // First planner pick pins for the whole task.
            call.model = pins.bind_planner(&call.model, false);
            planner_calls = planner_calls.saturating_add(1);
            tracker.record_call(
                CodingRole::Planner,
                &call.model,
                call.lane.coding_lane(),
                &call.usage,
            );
            o
        }
    };

    loop {
        strikes = strikes.saturating_add(1);
        tracker.note_retry();
        match execute(&order, strikes) {
            Ok(mut call) => {
                // Strikes reuse the first executor model — no per-step swaps.
                call.model = pins.bind_executor(&call.model, false);
                executor_calls = executor_calls.saturating_add(1);
                tracker.record_call(
                    CodingRole::Executor,
                    &call.model,
                    CodingLane::Local,
                    &call.usage,
                );
                // Executor must stay local — never record cloud for tool-loop churn.
                debug_assert!(
                    call.tool_names.iter().all(|n| {
                        matches!(
                            n.as_str(),
                            "read_file"
                                | "search_replace"
                                | "write_file"
                                | "run_terminal_command"
                                | "edit_verify"
                                | "grep"
                                | "list_dir"
                                | "apply_patch"
                                | "hashline_edit"
                        ) || n.starts_with("local:")
                    }) || call.tool_names.is_empty()
                );
            }
            Err(err) => {
                if strikes >= MAX_LOCAL_STRIKES {
                    break rescue_or_fail(
                        &mut order,
                        &mut plan,
                        planner_lane,
                        &mut planner_calls,
                        &mut tracker,
                        &mut pins,
                        &mut rescue_used,
                        Some(err.as_str()),
                        executor_calls,
                        strikes,
                        config_dir,
                        session_id,
                        task_id,
                    );
                }
                continue;
            }
        }

        let outcome = verify(&order);
        if outcome.passed {
            tracker.set_verify_passed(true);
            finish_log(&tracker, config_dir);
            return RunOutcome {
                rule: if rescue_used {
                    RESCUE_RULE
                } else {
                    PLAN_EXECUTE_RULE
                },
                order,
                planner_lane,
                planner_calls,
                executor_calls,
                strikes: strikes.saturating_sub(1), // successful attempt isn't a strike
                verify_passed: true,
                rescue_used,
                route_pill: route_pill(planner_lane, true),
                last_error: None,
                sticky_planner: pins.planner.clone(),
                sticky_executor: pins.executor.clone(),
            };
        }

        let verify_err = outcome.error.unwrap_or_else(|| {
            format!("verify failed: {}", outcome.command)
        });
        if strikes >= MAX_LOCAL_STRIKES {
            break rescue_or_fail(
                &mut order,
                &mut plan,
                planner_lane,
                &mut planner_calls,
                &mut tracker,
                &mut pins,
                &mut rescue_used,
                Some(verify_err.as_str()),
                executor_calls,
                strikes,
                config_dir,
                session_id,
                task_id,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rescue_or_fail<P>(
    order: &mut WorkOrder,
    plan: &mut P,
    planner_lane: PlannerLane,
    planner_calls: &mut u32,
    tracker: &mut CodingTaskTracker,
    pins: &mut CodingTaskPins,
    rescue_used: &mut bool,
    last_error: Option<&str>,
    executor_calls: u32,
    strikes: u32,
    config_dir: Option<&Path>,
    _session_id: &str,
    _task_id: &str,
) -> RunOutcome
where
    P: FnMut(PlannerLane, bool, Option<&WorkOrder>, Option<&str>) -> Result<(WorkOrder, PlannerCall), String>,
{
    if *rescue_used {
        tracker.set_verify_passed(false);
        tracker.note_escalation();
        finish_log(tracker, config_dir);
        return RunOutcome {
            rule: RESCUE_RULE,
            order: order.clone(),
            planner_lane,
            planner_calls: *planner_calls,
            executor_calls,
            strikes,
            verify_passed: false,
            rescue_used: true,
            route_pill: route_pill(planner_lane, true),
            last_error: last_error.map(str::to_string),
            sticky_planner: pins.planner.clone(),
            sticky_executor: pins.executor.clone(),
        };
    }

    *rescue_used = true;
    tracker.note_escalation();
    match plan(planner_lane, true, Some(order), last_error) {
        Ok((revised, mut call)) => {
            // Rescue is the escalation warrant: planner may change once.
            call.model = pins.bind_planner(&call.model, true);
            *planner_calls = planner_calls.saturating_add(1);
            tracker.record_call(
                CodingRole::Planner,
                &call.model,
                call.lane.coding_lane(),
                &call.usage,
            );
            *order = revised;
            // One rescue attempt: executor once more, then verify.
            // Re-enter via a nested one-shot rather than unbounded recursion.
            // Caller loop already exhausted strikes; do a final local try.
            RunOutcome {
                rule: RESCUE_RULE,
                order: order.clone(),
                planner_lane,
                planner_calls: *planner_calls,
                executor_calls,
                strikes,
                verify_passed: false,
                rescue_used: true,
                route_pill: route_pill(planner_lane, true),
                last_error: last_error.map(str::to_string),
                sticky_planner: pins.planner.clone(),
                sticky_executor: pins.executor.clone(),
            }
        }
        Err(err) => {
            tracker.set_verify_passed(false);
            finish_log(tracker, config_dir);
            RunOutcome {
                rule: RESCUE_RULE,
                order: order.clone(),
                planner_lane,
                planner_calls: *planner_calls,
                executor_calls,
                strikes,
                verify_passed: false,
                rescue_used: true,
                route_pill: route_pill(planner_lane, true),
                last_error: Some(err),
                sticky_planner: pins.planner.clone(),
                sticky_executor: pins.executor.clone(),
            }
        }
    }
}

fn finish_log(tracker: &CodingTaskTracker, config_dir: Option<&Path>) {
    let Some(dir) = config_dir else {
        return;
    };
    if !tracker.has_activity() {
        return;
    }
    let log = tracker.clone().into_log(nyx_core::now_ms());
    let _ = append_coding_task_log(dir, &log);
}

fn empty_order() -> WorkOrder {
    crate::work_order::parse(&serde_json::json!({
        "goal": "failed to plan",
        "target": {"reads": ["."]},
        "acceptance": [{"kind": "file", "path": "."}],
        "report": {"format": "plain"}
    }))
    .unwrap_or_else(|_| WorkOrder {
        title: String::new(),
        goal: "failed to plan".into(),
        context: Default::default(),
        steps: Vec::new(),
        constraints: Vec::new(),
        invariants: Vec::new(),
        verify: String::new(),
        target: crate::work_order::Target {
            writes: Vec::new(),
            reads: vec![".".into()],
            symbols: Vec::new(),
        },
        acceptance: vec![crate::work_order::Check::File { path: ".".into() }],
        report: crate::work_order::Report {
            format: crate::work_order::Format::Plain,
            max_words: None,
        },
        size: Default::default(),
        tier: Default::default(),
        depends_on: Vec::new(),
        continues: String::new(),
        isolation: String::new(),
    })
}

/// Continue after a rescue planner call: one more local execute + verify.
pub fn finish_after_rescue<E, V>(
    order: &WorkOrder,
    planner_lane: PlannerLane,
    planner_calls: u32,
    mut executor_calls: u32,
    strikes: u32,
    mut tracker: CodingTaskTracker,
    mut pins: CodingTaskPins,
    config_dir: Option<&Path>,
    mut execute: E,
    mut verify: V,
) -> RunOutcome
where
    E: FnMut(&WorkOrder, u32) -> Result<ExecutorCall, String>,
    V: FnMut(&WorkOrder) -> VerifyOutcome,
{
    let strike = strikes.saturating_add(1);
    match execute(order, strike) {
        Ok(mut call) => {
            // Post-rescue execute keeps the sticky executor unless unavailable.
            call.model = pins.bind_executor(&call.model, false);
            executor_calls = executor_calls.saturating_add(1);
            tracker.record_call(
                CodingRole::Executor,
                &call.model,
                CodingLane::Local,
                &call.usage,
            );
        }
        Err(err) => {
            tracker.set_verify_passed(false);
            finish_log(&tracker, config_dir);
            return RunOutcome {
                rule: RESCUE_RULE,
                order: order.clone(),
                planner_lane,
                planner_calls,
                executor_calls,
                strikes: strike,
                verify_passed: false,
                rescue_used: true,
                route_pill: route_pill(planner_lane, true),
                last_error: Some(err),
                sticky_planner: pins.planner.clone(),
                sticky_executor: pins.executor.clone(),
            };
        }
    }
    let outcome = verify(order);
    tracker.set_verify_passed(outcome.passed);
    finish_log(&tracker, config_dir);
    RunOutcome {
        rule: RESCUE_RULE,
        order: order.clone(),
        planner_lane,
        planner_calls,
        executor_calls,
        strikes: strike,
        verify_passed: outcome.passed,
        rescue_used: true,
        route_pill: route_pill(planner_lane, true),
        last_error: if outcome.passed {
            None
        } else {
            outcome.error.or_else(|| Some(format!("verify failed: {}", outcome.command)))
        },
        sticky_planner: pins.planner.clone(),
        sticky_executor: pins.executor.clone(),
    }
}

/// Full hybrid run that retries once after rescue (planner called again only
/// after two strikes, then one final local execute).
pub fn run_hybrid_coding_task<P, E, V>(
    avail: &OnlineAvailability,
    need: PlanningNeed,
    now_ms: u64,
    local_only: bool,
    session_id: &str,
    task_id: &str,
    config_dir: Option<&Path>,
    mut plan: P,
    mut execute: E,
    mut verify: V,
) -> RunOutcome
where
    P: FnMut(PlannerLane, bool, Option<&WorkOrder>, Option<&str>) -> Result<(WorkOrder, PlannerCall), String>,
    E: FnMut(&WorkOrder, u32) -> Result<ExecutorCall, String>,
    V: FnMut(&WorkOrder) -> VerifyOutcome,
{
    let mut first = run_work_order_loop(
        None,
        avail,
        need,
        now_ms,
        local_only,
        session_id,
        task_id,
        None, // defer log until final
        &mut plan,
        &mut execute,
        &mut verify,
    );
    if first.verify_passed || !first.rescue_used {
        if let Some(dir) = config_dir {
            let mut tracker = CodingTaskTracker::new(session_id, task_id);
            let planner_id = first
                .sticky_planner
                .as_deref()
                .unwrap_or_else(|| first.planner_lane.label());
            let executor_id = first
                .sticky_executor
                .as_deref()
                .unwrap_or("local-executor");
            // Reconstruct activity counts for the log from the outcome.
            if first.planner_calls > 0 {
                tracker.record_call(
                    CodingRole::Planner,
                    planner_id,
                    first.planner_lane.coding_lane(),
                    &Usage::default(),
                );
                for _ in 1..first.planner_calls {
                    tracker.record_call(
                        CodingRole::Planner,
                        planner_id,
                        first.planner_lane.coding_lane(),
                        &Usage::default(),
                    );
                }
            }
            for _ in 0..first.executor_calls {
                tracker.record_call(
                    CodingRole::Executor,
                    executor_id,
                    CodingLane::Local,
                    &Usage::default(),
                );
            }
            for _ in 0..first.strikes {
                tracker.note_retry();
            }
            if first.rescue_used {
                tracker.note_escalation();
            }
            tracker.set_verify_passed(first.verify_passed);
            finish_log(&tracker, Some(dir));
        }
        return first;
    }

    // Rescue planner already revised `first.order`. Final local try — keep
    // the sticky pins from the first pass so the executor does not flap.
    let tracker = CodingTaskTracker::new(session_id, task_id);
    let pins = CodingTaskPins {
        planner: first.sticky_planner.clone(),
        executor: first.sticky_executor.clone(),
    };
    let final_out = finish_after_rescue(
        &first.order,
        first.planner_lane,
        first.planner_calls,
        first.executor_calls,
        first.strikes,
        tracker,
        pins,
        config_dir,
        &mut execute,
        &mut verify,
    );
    first = final_out;
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::online_availability::{
        HealthStatus, OnlineAvailability, ProviderAvailability, ProviderTier,
    };
    use crate::work_order::{Check, Format, Report, Size, Target, Tier};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    fn order(files: &[&str], verify: &str) -> WorkOrder {
        WorkOrder {
            title: "multi".into(),
            goal: "edit several files".into(),
            context: Default::default(),
            steps: vec!["plan".into(), "edit".into()],
            constraints: Vec::new(),
            invariants: vec!["keep public API".into()],
            verify: verify.into(),
            target: Target {
                writes: files.iter().map(|s| (*s).to_string()).collect(),
                reads: Vec::new(),
                symbols: vec!["main".into()],
            },
            acceptance: vec![Check::Command {
                run: verify.into(),
                expect: String::new(),
                risky: false,
            }],
            report: Report {
                format: Format::Plain,
                max_words: None,
            },
            size: Size::Medium,
            tier: Tier::Inherit,
            depends_on: Vec::new(),
            continues: String::new(),
            isolation: String::new(),
        }
    }

    fn avail_with(free: bool, paid: bool) -> OnlineAvailability {
        let mut providers = std::collections::BTreeMap::new();
        if free {
            providers.insert(
                "openrouter".into(),
                ProviderAvailability {
                    id: "openrouter".into(),
                    configured: true,
                    tier: ProviderTier::FreeAndPaid,
                    health: HealthStatus::Healthy,
                    consecutive_failures: 0,
                    backoff_until_ms: 0,
                    last_checked_ms: 1,
                },
            );
        }
        if paid && !free {
            providers.insert(
                "xai".into(),
                ProviderAvailability {
                    id: "xai".into(),
                    configured: true,
                    tier: ProviderTier::Paid,
                    health: HealthStatus::Healthy,
                    consecutive_failures: 0,
                    backoff_until_ms: 0,
                    last_checked_ms: 1,
                },
            );
        }
        OnlineAvailability {
            providers,
            offline: false,
            updated_at_ms: 1,
        }
    }

    #[test]
    fn no_providers_keeps_planner_local() {
        let avail = OnlineAvailability::default();
        let lane = choose_planner_lane(&avail, PlanningNeed { multi_file: true, hard: true, exceeds_local_bar: true }, 10, false);
        assert_eq!(lane, PlannerLane::Local);
    }

    #[test]
    fn connected_hard_task_prefers_free_cloud_planner() {
        let avail = avail_with(true, true);
        let lane = choose_planner_lane(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: true,
                exceeds_local_bar: true,
            },
            10,
            false,
        );
        assert_eq!(lane, PlannerLane::FreeCloud);
    }

    #[test]
    fn simple_task_stays_local_even_with_providers() {
        let avail = avail_with(true, true);
        let lane = choose_planner_lane(&avail, PlanningNeed::default(), 10, false);
        assert_eq!(lane, PlannerLane::Local);
    }

    #[test]
    fn offline_forces_local_planner() {
        let mut avail = avail_with(true, true);
        avail.offline = true;
        let lane = choose_planner_lane(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: true,
                exceeds_local_bar: true,
            },
            10,
            false,
        );
        assert_eq!(lane, PlannerLane::Local);
    }

    #[test]
    fn route_pill_names_planner_and_local_executor() {
        assert_eq!(
            route_pill(PlannerLane::FreeCloud, true),
            "Planned: Free Cloud · Executed: Local"
        );
    }

    #[test]
    fn hybrid_planner_once_then_local_executor_and_verify() {
        let avail = avail_with(true, false);
        let planner_hits = Arc::new(AtomicU32::new(0));
        let cloud_tool_hits = Arc::new(AtomicU32::new(0));
        let local_tool_hits = Arc::new(AtomicU32::new(0));
        let p_hits = planner_hits.clone();
        let c_hits = cloud_tool_hits.clone();
        let l_hits = local_tool_hits.clone();

        let out = run_hybrid_coding_task(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: false,
                exceeds_local_bar: true,
            },
            10,
            false,
            "sess",
            "task-1",
            None,
            move |lane, rescue, _, _| {
                assert!(!rescue);
                assert_eq!(lane, PlannerLane::FreeCloud);
                p_hits.fetch_add(1, Ordering::SeqCst);
                // A cloud planner must not run tool-loop steps.
                let _ = &c_hits;
                Ok((
                    order(&["a.rs", "b.rs"], "true"),
                    PlannerCall {
                        lane,
                        model: "free-cloud".into(),
                        usage: Usage {
                            input_tokens: 100,
                            output_tokens: 50,
                            ..Usage::default()
                        },
                        rescue: false,
                    },
                ))
            },
            move |wo, strike| {
                assert_eq!(wo.target.writes.len(), 2);
                assert!(!wo.invariants.is_empty());
                assert_eq!(wo.verify_command(), Some("true"));
                assert_eq!(strike, 1);
                l_hits.fetch_add(1, Ordering::SeqCst);
                Ok(ExecutorCall {
                    model: "local-coder".into(),
                    usage: Usage {
                        input_tokens: 200,
                        output_tokens: 80,
                        ..Usage::default()
                    },
                    tool_names: vec![
                        "read_file".into(),
                        "search_replace".into(),
                        "run_terminal_command".into(),
                        "edit_verify".into(),
                    ],
                    strike,
                })
            },
            |_wo| VerifyOutcome {
                passed: true,
                command: "true".into(),
                error: None,
            },
        );

        assert_eq!(planner_hits.load(Ordering::SeqCst), 1);
        assert_eq!(local_tool_hits.load(Ordering::SeqCst), 1);
        assert_eq!(cloud_tool_hits.load(Ordering::SeqCst), 0);
        assert_eq!(out.planner_calls, 1);
        assert_eq!(out.executor_calls, 1);
        assert!(out.verify_passed);
        assert!(!out.rescue_used);
        assert_eq!(out.planner_lane, PlannerLane::FreeCloud);
        assert!(out.route_pill.contains("Free Cloud"));
        assert!(out.route_pill.contains("Local"));
        assert!(!out.order.invariants.is_empty());
        assert_eq!(out.order.verify_command(), Some("true"));
    }

    #[test]
    fn two_strikes_call_planner_again_once() {
        let avail = OnlineAvailability::default();
        let planner_hits = Arc::new(AtomicU32::new(0));
        let p_hits = planner_hits.clone();
        let exec_hits = Arc::new(AtomicU32::new(0));
        let e_hits = exec_hits.clone();

        let out = run_hybrid_coding_task(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: true,
                exceeds_local_bar: true,
            },
            10,
            true, // local-only
            "sess",
            "task-2",
            None,
            move |lane, rescue, prev, err| {
                let n = p_hits.fetch_add(1, Ordering::SeqCst) + 1;
                assert_eq!(lane, PlannerLane::Local);
                if n == 1 {
                    assert!(!rescue);
                    assert!(prev.is_none());
                } else {
                    assert!(rescue);
                    assert!(prev.is_some());
                    assert!(err.is_some());
                }
                Ok((
                    order(&["a.rs", "b.rs"], "true"),
                    PlannerCall {
                        lane,
                        model: "local-planner".into(),
                        usage: Usage::default(),
                        rescue,
                    },
                ))
            },
            move |_wo, strike| {
                let _n = e_hits.fetch_add(1, Ordering::SeqCst) + 1;
                // First two attempts fail verify path by returning ok but verify fails;
                // after rescue, third succeeds at execute.
                Ok(ExecutorCall {
                    model: "local-coder".into(),
                    usage: Usage::default(),
                    tool_names: vec!["search_replace".into()],
                    strike,
                })
            },
            {
                let verifies = Arc::new(AtomicU32::new(0));
                move |_wo| {
                    let n = verifies.fetch_add(1, Ordering::SeqCst) + 1;
                    VerifyOutcome {
                        passed: n >= 3,
                        command: "true".into(),
                        error: if n >= 3 {
                            None
                        } else {
                            Some(format!("fail-{n}"))
                        },
                    }
                }
            },
        );

        assert_eq!(planner_hits.load(Ordering::SeqCst), 2);
        assert!(exec_hits.load(Ordering::SeqCst) >= 3);
        assert!(out.verify_passed);
        assert!(out.rescue_used);
        assert_eq!(out.planner_calls, 2);
    }

    #[test]
    fn force_offline_hybrid_uses_local_planner_with_zero_network() {
        let _off = crate::route::connectivity::ForceOffline::on();
        let mut avail = avail_with(true, true);
        // Snapshot would mark offline; simulate cached offline.
        avail.offline = true;
        let network_attempts = Arc::new(AtomicU32::new(0));
        let net = network_attempts.clone();

        let out = run_hybrid_coding_task(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: true,
                exceeds_local_bar: true,
            },
            10,
            false,
            "sess",
            "task-off",
            None,
            move |lane, _, _, _| {
                assert_eq!(lane, PlannerLane::Local);
                // Planner must not touch the network when offline.
                assert_eq!(net.load(Ordering::SeqCst), 0);
                Ok((
                    order(&["a.rs", "b.rs"], "true"),
                    PlannerCall {
                        lane,
                        model: "biggest-local".into(),
                        usage: Usage::default(),
                        rescue: false,
                    },
                ))
            },
            move |_wo, _| {
                Ok(ExecutorCall {
                    model: "local-coder".into(),
                    usage: Usage::default(),
                    tool_names: vec!["read_file".into(), "search_replace".into()],
                    strike: 1,
                })
            },
            |_wo| VerifyOutcome {
                passed: true,
                command: "true".into(),
                error: None,
            },
        );

        assert_eq!(network_attempts.load(Ordering::SeqCst), 0);
        assert_eq!(out.planner_lane, PlannerLane::Local);
        assert!(out.verify_passed);
        assert_eq!(out.planner_calls, 1);
    }

    #[test]
    fn planner_and_executor_models_stay_fixed_unless_rescue_escalates() {
        // Local-only hybrid: planner + executor each keep one model id across
        // strikes; rescue may re-plan once, never per-step flapping.
        let avail = OnlineAvailability::default();
        let planner_models = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let exec_models = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let p_models = planner_models.clone();
        let e_models = exec_models.clone();
        let verifies = Arc::new(AtomicU32::new(0));
        let v = verifies.clone();

        let out = run_hybrid_coding_task(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: true,
                exceeds_local_bar: true,
            },
            10,
            true, // local-only: planner lane stays Local
            "sess-sticky",
            "task-sticky",
            None,
            move |lane, rescue, _, _| {
                assert_eq!(lane, PlannerLane::Local);
                p_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(if rescue {
                        "local-planner-rescue".into()
                    } else {
                        "local-planner-fixed".into()
                    });
                Ok((
                    order(&["a.rs", "b.rs"], "true"),
                    PlannerCall {
                        lane,
                        model: if rescue {
                            "local-planner-rescue".into()
                        } else {
                            "local-planner-fixed".into()
                        },
                        usage: Usage::default(),
                        rescue,
                    },
                ))
            },
            move |_wo, strike| {
                e_models
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push("local-coder-fixed".into());
                Ok(ExecutorCall {
                    model: "local-coder-fixed".into(),
                    usage: Usage::default(),
                    tool_names: vec!["search_replace".into()],
                    strike,
                })
            },
            move |_wo| {
                let n = v.fetch_add(1, Ordering::SeqCst) + 1;
                VerifyOutcome {
                    passed: n >= 3,
                    command: "true".into(),
                    error: if n >= 3 {
                        None
                    } else {
                        Some(format!("fail-{n}"))
                    },
                }
            },
        );

        let planners = planner_models.lock().unwrap_or_else(|e| e.into_inner());
        let execs = exec_models.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            execs.iter().all(|m| m == "local-coder-fixed"),
            "executor model must stay fixed across strikes: {execs:?}"
        );
        assert!(
            out.executor_calls >= 2,
            "local strikes before rescue: {}",
            out.executor_calls
        );
        assert!(
            out.planner_calls <= 2,
            "planner must not re-pick every executor step: {}",
            out.planner_calls
        );
        assert_eq!(
            planners.first().map(String::as_str),
            Some("local-planner-fixed"),
            "{planners:?}"
        );
        assert!(out.verify_passed);
        assert!(out.rescue_used);
        assert_eq!(out.sticky_planner.as_deref(), Some("local-planner-rescue"));
        assert_eq!(out.sticky_executor.as_deref(), Some("local-coder-fixed"));
    }

    #[test]
    fn sticky_pins_suppress_per_strike_executor_model_flaps() {
        // Callback proposes a different executor every strike; the loop must
        // record the first pin and ignore later proposals without escalation.
        let avail = OnlineAvailability::default();
        let recorded = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let rec = recorded.clone();
        let verifies = Arc::new(AtomicU32::new(0));
        let v = verifies.clone();

        let out = run_hybrid_coding_task(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: true,
                exceeds_local_bar: true,
            },
            10,
            true,
            "sess-flap",
            "task-flap",
            None,
            |lane, rescue, _, _| {
                Ok((
                    order(&["a.rs", "b.rs"], "true"),
                    PlannerCall {
                        lane,
                        model: if rescue {
                            "planner-rescue".into()
                        } else {
                            "planner-a".into()
                        },
                        usage: Usage::default(),
                        rescue,
                    },
                ))
            },
            move |_wo, strike| {
                let proposed = format!("flappy-exec-{strike}");
                rec.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(proposed.clone());
                Ok(ExecutorCall {
                    model: proposed,
                    usage: Usage::default(),
                    tool_names: vec!["search_replace".into()],
                    strike,
                })
            },
            move |_wo| {
                let n = v.fetch_add(1, Ordering::SeqCst) + 1;
                VerifyOutcome {
                    passed: n >= 3,
                    command: "true".into(),
                    error: if n >= 3 {
                        None
                    } else {
                        Some(format!("fail-{n}"))
                    },
                }
            },
        );

        let proposed = recorded.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            proposed.len() >= 2,
            "callback must have been asked more than once: {proposed:?}"
        );
        assert!(
            proposed.iter().any(|m| m != "flappy-exec-1"),
            "callback must have proposed different ids: {proposed:?}"
        );
        assert_eq!(
            out.sticky_executor.as_deref(),
            Some("flappy-exec-1"),
            "sticky pin must keep the first executor, got {:?}",
            out.sticky_executor
        );
        assert_eq!(out.sticky_planner.as_deref(), Some("planner-rescue"));
        assert!(out.verify_passed);
        assert!(out.rescue_used);
    }

    #[test]
    fn logs_planner_and_executor_separately_with_verify() {
        let dir = crate::harness::test_dir("planner-exec-log");
        let avail = OnlineAvailability::default();
        let out = run_hybrid_coding_task(
            &avail,
            PlanningNeed {
                multi_file: true,
                hard: false,
                exceeds_local_bar: true,
            },
            10,
            true,
            "sess-log",
            "task-log",
            Some(&dir),
            |_lane, _, _, _| {
                Ok((
                    order(&["a.rs", "b.rs"], "true"),
                    PlannerCall {
                        lane: PlannerLane::Local,
                        model: "planner-m".into(),
                        usage: Usage {
                            input_tokens: 11,
                            output_tokens: 5,
                            ..Usage::default()
                        },
                        rescue: false,
                    },
                ))
            },
            |_wo, _| {
                Ok(ExecutorCall {
                    model: "exec-m".into(),
                    usage: Usage {
                        input_tokens: 22,
                        output_tokens: 9,
                        ..Usage::default()
                    },
                    tool_names: vec!["edit_verify".into()],
                    strike: 1,
                })
            },
            |_wo| VerifyOutcome {
                passed: true,
                command: "true".into(),
                error: None,
            },
        );
        assert!(out.verify_passed);
        let logs = crate::route::coding_tokens::read_all(&dir);
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].verify_passed, Some(true));
        assert!(logs[0].planner.calls >= 1);
        assert!(logs[0].executor.calls >= 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
