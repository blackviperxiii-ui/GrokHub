//! The staged router on the live decide path: the loop lock, the hardware
//! plan's gates, the pins, the way back to the device, and a turn that
//! strikes out on the device and finishes on a frontier model.

use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nyx_core::hardware_tier::{
    EngineSupport, HardwarePlan, HardwareTier, KvQuant, MicroBench, Pool, CACHE_VERSION,
};
use serde_json::{json, Value};

use super::chat_online_first_tests::{
    non_holdout_session, setup_env, CodeSessionGuard, CountingLocalRt, HolderGuard,
};
use super::connectivity::ForceOffline;
use super::contention::ForceContendedGuard;
use super::escalate::{self, TurnScope};
use super::hardware_profiler::PlanForTests;
use super::live::{self, RouteCall};
use super::local::{self, ForceOn, LocalRuntime};
use super::local_sidecar::SidecarHolder;
use super::{prefs, Route};
use crate::client::{
    ClientError, ContentPart, FunctionCall, InputItem, ModelClient, ResponsesRequest, StreamEvent,
    TurnOutput, Usage,
};
use crate::gate::{ClosedPermits, Gate};
use crate::run::{run_loop, HaltCheck, LoopIn, LoopOut, SteerQueue, StopReason};
use crate::CancelToken;

const NOW: u64 = 1_000_000;

fn warm_device() -> ForceOn {
    ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::new(AtomicUsize::new(0)),
    })))
}

pub(super) fn plan(tier: HardwareTier) -> HardwarePlan {
    HardwarePlan {
        version: CACHE_VERSION,
        fingerprint: "test".into(),
        backend: "test".into(),
        pool: Pool::Unified,
        tier,
        headroom_mb: 0,
        model_min_b: 1,
        model_max_b: 8,
        model_id: None,
        kv: KvQuant::Q8,
        ctx_ceiling: tier.band().ctx_max,
        escalation: tier.band().escalation,
        fit: true,
        engine: EngineSupport {
            q8_kv: true,
            fit: true,
        },
        bench: None,
    }
}

/// The running engine's context window, until dropped.
struct Window(u64);

impl Window {
    fn set(tokens: u64) -> Self {
        let before = local::ctx_cap();
        local::set_ctx_cap(tokens);
        Self(before)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        local::set_ctx_cap(self.0);
    }
}

/// A code session on a computer with a warm local model and a hardware plan.
struct Cabin {
    dir: PathBuf,
    session: String,
    _guards: (
        crate::perm::ConfigGuard,
        HolderGuard,
        CodeSessionGuard,
        PlanForTests,
    ),
}

impl Cabin {
    fn new(name: &str, cloud: bool, plan: HardwarePlan) -> Self {
        let dir = setup_env(name, cloud, false, false, None);
        let session = non_holdout_session(name);
        let guards = (
            crate::perm::ConfigGuard::set(&dir),
            HolderGuard::set(Some(SidecarHolder::Code)),
            CodeSessionGuard::set(&session),
            PlanForTests::set(plan),
        );
        Self {
            dir,
            session,
            _guards: guards,
        }
    }

    fn call(&self, turn: u64) -> RouteCall<'_> {
        RouteCall {
            turn_id: Some(turn),
            ..code_call(&self.session)
        }
    }

    fn route(&self, call: &RouteCall<'_>) -> Route {
        live::decide(&self.dir, call, NOW).route
    }
}

impl Drop for Cabin {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[track_caller]
fn on_device(route: &Route, rule: &str) {
    assert!(!route.no_route, "{:?}", route.rule_ids);
    assert_eq!(route.model, "local:small", "{:?}", route.rule_ids);
    assert!(
        route.rule_ids.iter().any(|r| r == rule),
        "{:?}",
        route.rule_ids
    );
}

#[track_caller]
fn on_frontier(route: &Route, rule: &str) {
    assert!(!route.no_route, "{:?}", route.rule_ids);
    assert!(!local::is_local(&route.model), "{:?}", route.rule_ids);
    assert!(
        route.rule_ids.iter().any(|r| r == rule),
        "{:?}",
        route.rule_ids
    );
}

fn code_call(session: &str) -> RouteCall<'_> {
    RouteCall {
        provider: "xai",
        class: "code:edit-small",
        model: "grok-4.3",
        episode: session,
        session,
        turn_id: Some(1),
        text: "rename helper to parse_line",
        ctx_tokens: 600,
        providers: true,
        needs_tools: true,
        ..RouteCall::default()
    }
}

#[test]
fn a_tool_loop_stays_on_the_device_model_that_started_it() {
    let dir = setup_env("stages-loop-lock", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _code = CodeSessionGuard::set("stages-loop-lock");
    let _on = warm_device();
    let first = live::decide(&dir, &code_call("stages-loop-lock"), NOW).route;
    assert_eq!(first.model, "local:small", "{:?}", first.rule_ids);
    for step in 1..4 {
        let next = live::decide(&dir, &code_call("stages-loop-lock"), NOW + step).route;
        assert_eq!(next.model, "local:small", "{step}: {:?}", next.rule_ids);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_plan_keeps_a_small_turn_here_and_sends_one_too_big_for_it_away() {
    let cabin = Cabin::new("stages-plan", true, plan(HardwareTier::Tier0));
    let _on = warm_device();
    on_device(&cabin.route(&cabin.call(1)), "stage3:fits");
    let _window = Window::set(65_536);
    // 85% of Tier 0's 8,192 tokens is 6,963.
    let big = RouteCall {
        ctx_tokens: 7_000,
        ..cabin.call(2)
    };
    on_frontier(&cabin.route(&big), "stage2:context");
    let guided = RouteCall {
        guidance_tokens: 6_000,
        ..RouteCall {
            turn_id: Some(3),
            ..big
        }
    };
    on_device(&cabin.route(&guided), "stage3:fits");
    let picture = RouteCall {
        needs_image: true,
        images: 1,
        ..cabin.call(4)
    };
    on_frontier(&cabin.route(&picture), "stage2:images");
}

#[test]
fn a_slow_measured_prompt_read_sends_the_turn_away() {
    let slow = HardwarePlan {
        bench: Some(MicroBench {
            model_id: "test".into(),
            prefill_tok_s: 50.0,
            decode_tok_s: 5.0,
        }),
        ..plan(HardwareTier::Tier0)
    };
    let cabin = Cabin::new("stages-prefill", true, slow);
    let _on = warm_device();
    // 600 tokens / 50 tok/s = 12s: fits inside Tier 0 coding's 30s allowance.
    on_device(&cabin.route(&cabin.call(1)), "stage3:fits");
    // 2000 tokens / 50 tok/s = 40s: exceeds Tier 0 coding's 30s allowance.
    let slow_long = RouteCall {
        ctx_tokens: 2_000,
        ..cabin.call(2)
    };
    on_frontier(&cabin.route(&slow_long), "stage2:prefill");
}

#[test]
fn a_loop_that_outgrows_the_device_still_ends_on_it_and_the_next_turn_leaves() {
    let cabin = Cabin::new("stages-grow", true, plan(HardwareTier::Tier0));
    let _on = warm_device();
    on_device(&cabin.route(&cabin.call(1)), "stage3:fits");
    let grown = |turn| RouteCall {
        ctx_tokens: 7_500,
        ..cabin.call(turn)
    };
    on_device(&cabin.route(&grown(1)), "stage3:loop_lock");
    on_frontier(&cabin.route(&grown(2)), "stage2:context");
}

#[test]
fn a_busy_machine_moves_a_running_loop_and_the_next_calm_turn_comes_back() {
    let cabin = Cabin::new("stages-busy", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    on_device(&cabin.route(&cabin.call(1)), "stage3:fits");
    let cloud = {
        let _busy = ForceContendedGuard::set(true);
        let moved = cabin.route(&cabin.call(1));
        on_frontier(&moved, "stage1:contended");
        moved.model
    };
    // The turn finishes where it moved to; the next one is judged fresh.
    let same_turn = cabin.route(&cabin.call(1));
    on_frontier(&same_turn, "stage3:loop_lock");
    assert_eq!(same_turn.model, cloud);
    on_device(&cabin.route(&cabin.call(2)), "stage3:fits");
}

#[test]
fn a_long_chat_leaves_its_kept_cloud_model_once_it_fits_the_device() {
    let cabin = Cabin::new("stages-back", true, plan(HardwareTier::Tier3));
    let _on = warm_device();
    let _window = Window::set(32_768);
    let long = |turn| RouteCall {
        ctx_tokens: 20_000,
        ..cabin.call(turn)
    };
    {
        let _busy = ForceContendedGuard::set(true);
        on_frontier(&cabin.route(&long(1)), "stage1:contended");
    }
    on_device(&cabin.route(&long(2)), "stage3:fits");
}

#[test]
fn prefer_cloud_holds_until_it_is_turned_off() {
    let cabin = Cabin::new("stages-prefer", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    prefs::set_prefer_cloud(&cabin.dir, true).unwrap();
    on_frontier(&cabin.route(&cabin.call(1)), "stage0:prefer_cloud");
    prefs::set_prefer_cloud(&cabin.dir, false).unwrap();
    on_device(&cabin.route(&cabin.call(2)), "stage3:fits");
}

#[test]
fn retry_on_frontier_covers_one_turn() {
    let cabin = Cabin::new("stages-retry", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    escalate::retry_on_frontier(&cabin.session);
    {
        let _turn = TurnScope::begin(&cabin.session);
        on_frontier(&cabin.route(&cabin.call(1)), "stage0:retry_frontier");
    }
    let _turn = TurnScope::begin(&cabin.session);
    on_device(&cabin.route(&cabin.call(2)), "stage3:fits");
}

#[test]
fn offline_beats_every_cloud_pin() {
    let cabin = Cabin::new("stages-offline", true, plan(HardwareTier::Tier0));
    let _on = warm_device();
    let _offline = ForceOffline::on();
    prefs::set_prefer_cloud(&cabin.dir, true).unwrap();
    escalate::retry_on_frontier(&cabin.session);
    let _turn = TurnScope::begin(&cabin.session);
    on_device(&cabin.route(&cabin.call(1)), "stage0:local_only");
    assert!(!live::frontier_ready(&cabin.dir, &cabin.session, &[]));
}

#[test]
fn always_local_beats_retry_and_prefer_cloud() {
    let cabin = Cabin::new("stages-always-local", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    super::route_mode::save(&cabin.dir, super::route_mode::RouteMode::AlwaysLocal).unwrap();
    prefs::set_prefer_cloud(&cabin.dir, true).unwrap();
    escalate::retry_on_frontier(&cabin.session);
    let _turn = TurnScope::begin(&cabin.session);
    on_device(&cabin.route(&cabin.call(1)), "stage0:local_only");
    assert!(!live::frontier_ready(&cabin.dir, &cabin.session, &[]));
}

#[test]
fn an_offline_step_does_not_keep_the_rest_of_a_cloud_turn_on_the_device() {
    let cabin = Cabin::new("stages-blip", true, plan(HardwareTier::Tier0));
    let _on = warm_device();
    let big = RouteCall {
        ctx_tokens: 50_000,
        ..cabin.call(1)
    };
    let first = cabin.route(&big);
    on_frontier(&first, "stage2:context");
    {
        let _offline = ForceOffline::on();
        cabin.route(&cabin.call(1));
    }
    let back = cabin.route(&big);
    on_frontier(&back, "stage3:loop_lock");
    assert_eq!(back.model, first.model);
}

#[test]
fn a_turn_the_cloud_already_refused_is_not_handed_to_it() {
    let cabin = Cabin::new("stages-refused", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    let ready = || live::frontier_ready(&cabin.dir, &cabin.session, &[]);
    assert!(ready());
    super::refusal_retry::hold(&cabin.session);
    assert!(!ready());
    super::refusal_retry::release(&cabin.session);
    assert!(ready());
}

#[test]
fn with_no_cloud_model_every_gate_still_answers_on_the_device() {
    let cabin = Cabin::new("stages-no-cloud", false, plan(HardwareTier::Tier0));
    let _on = warm_device();
    prefs::set_prefer_cloud(&cabin.dir, true).unwrap();
    on_device(&cabin.route(&cabin.call(1)), "stage0:prefer_cloud");
    on_device(&cabin.route(&cabin.call(1)), "stage0:prefer_cloud");
    prefs::set_prefer_cloud(&cabin.dir, false).unwrap();
    let hard = RouteCall {
        ctx_tokens: 50_000,
        text: "debug the deadlock in the scheduler and refactor the lock order across every crate",
        class: "code:multi-file",
        ..cabin.call(2)
    };
    let route = cabin.route(&hard);
    assert!(!route.no_route, "{:?}", route.rule_ids);
    assert_eq!(route.model, "local:small", "{:?}", route.rule_ids);
}

/// Fixed independent workload executed on the test's own config directory so
/// the staged-decision timing ratio scales with CPU speed, filesystem latency,
/// and concurrent scheduling load without deriving its budget from routing.
fn baseline_probe(present: &std::path::Path, absent: &std::path::Path) -> u64 {
    let mut acc = 0xcbf2_9ce4_8422_2325u64;
    let bytes = std::fs::read(present).expect("read baseline probe");
    if std::fs::metadata(absent).is_ok() {
        acc ^= 1;
    }
    let parsed: Value = serde_json::from_slice(&bytes).expect("parse baseline probe");
    let seed = parsed
        .get("seed")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    acc ^= seed;
    for round in 0..500u64 {
        for &b in &bytes {
            acc ^= u64::from(b).wrapping_add(round);
            acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    std::hint::black_box(acc)
}

/// The whole decision, folder reads included, measured against an interleaved
/// calibrated baseline plus deterministic per-decision work counters.
#[test]
fn a_staged_decision_takes_under_five_milliseconds() {
    // Calibrated across 40 runs (20x threads=1, 20x threads=4) with the
    // 500-round baseline (~1.9ms median): min 1.44x, median 1.68x, max 2.30x.
    // ceil(2.30 * 2.0) = 5.0x (~2.17x headroom above worst observed run).
    const MAX_P95_TO_BASELINE_RATIO: f64 = 5.0;
    const MAX_CONFIG_READS_PER_DECISION: usize = 19;
    const SANITY_LIMIT: Duration = Duration::from_secs(1);

    let cabin = Cabin::new("stages-latency", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    let probe_file = cabin.dir.join("baseline_probe.json");
    let absent_file = cabin.dir.join("baseline_absent.json");
    std::fs::write(
        &probe_file,
        serde_json::to_vec(&json!({
            "seed": 42,
            "kind": "baseline",
            "payload": "x".repeat(400),
            "items": [1, 2, 3, 4, 5, 6, 7, 8]
        }))
        .unwrap(),
    )
    .unwrap();

    for turn in 0..20 {
        let _ = std::hint::black_box(baseline_probe(&probe_file, &absent_file));
        cabin.route(&cabin.call(turn));
    }

    let mut decision_took: Vec<Duration> = Vec::with_capacity(200);
    let mut baseline_took: Vec<Duration> = Vec::with_capacity(200);
    let mut counters: Vec<live::DecideWorkCounters> = Vec::with_capacity(200);
    for turn in 0..200 {
        let call = cabin.call(100 + turn);
        let (decision, counts, d_took, b_took) = if turn % 2 == 0 {
            let b_start = Instant::now();
            let _ = std::hint::black_box(baseline_probe(&probe_file, &absent_file));
            let b_took = b_start.elapsed();
            let d_start = Instant::now();
            let (decision, counts) = live::decide_counted(&cabin.dir, &call, NOW);
            let d_took = d_start.elapsed();
            (decision, counts, d_took, b_took)
        } else {
            let d_start = Instant::now();
            let (decision, counts) = live::decide_counted(&cabin.dir, &call, NOW);
            let d_took = d_start.elapsed();
            let b_start = Instant::now();
            let _ = std::hint::black_box(baseline_probe(&probe_file, &absent_file));
            let b_took = b_start.elapsed();
            (decision, counts, d_took, b_took)
        };
        on_device(&decision.route, "stage3:fits");
        decision_took.push(d_took);
        baseline_took.push(b_took);
        counters.push(counts);
    }

    decision_took.sort();
    baseline_took.sort();
    let d_p50 = decision_took[100];
    let d_p95 = decision_took[190];
    let d_max = decision_took[199];
    let b_p50 = baseline_took[100];
    let b_p95 = baseline_took[190];
    assert!(b_p50 > Duration::ZERO, "baseline p50 was zero");
    let ratio = d_p95.as_secs_f64() / b_p50.as_secs_f64();

    let min_reads = counters.iter().map(|c| c.config_reads).min().unwrap();
    let max_reads = counters.iter().map(|c| c.config_reads).max().unwrap();
    let first_half_reads: usize = counters[..100].iter().map(|c| c.config_reads).sum();
    let second_half_reads: usize = counters[100..].iter().map(|c| c.config_reads).sum();
    let max_choose = counters.iter().map(|c| c.choose_calls).max().unwrap();
    println!(
        "p50 {:?}, p95 {:?}, max {:?}, baseline_p50 {:?}, baseline_p95 {:?}, ratio {:.2}x (limit {:.2}x), reads min={} max={} first={} last={} halves={}/{}, max_choose={}",
        d_p50,
        d_p95,
        d_max,
        b_p50,
        b_p95,
        ratio,
        MAX_P95_TO_BASELINE_RATIO,
        min_reads,
        max_reads,
        counters[0].config_reads,
        counters[199].config_reads,
        first_half_reads,
        second_half_reads,
        max_choose
    );

    for (i, c) in counters.iter().enumerate() {
        assert_eq!(
            c.snapshot_reloads, 0,
            "turn {i}: unexpected snapshot reload"
        );
        assert_eq!(c.table_reloads, 0, "turn {i}: unexpected table reload");
        assert_eq!(c.stage_evals, 1, "turn {i}: expected one stage eval");
        assert!(
            c.choose_calls <= 2,
            "turn {i}: too many Router::choose calls: {}",
            c.choose_calls
        );
        assert!(
            c.config_reads <= MAX_CONFIG_READS_PER_DECISION,
            "turn {i}: too many config reads: {} > {}",
            c.config_reads,
            MAX_CONFIG_READS_PER_DECISION
        );
    }
    assert_eq!(
        min_reads, max_reads,
        "config read count varied across turns: min={min_reads} max={max_reads}"
    );
    assert_eq!(
        counters[0].config_reads, counters[199].config_reads,
        "config read count drifted between first and last turn"
    );
    assert!(
        second_half_reads <= first_half_reads,
        "config reads grew across turns: first_half={first_half_reads} second_half={second_half_reads}"
    );

    assert!(
        ratio <= MAX_P95_TO_BASELINE_RATIO,
        "p95 {d_p95:?} / baseline_p50 {b_p50:?} = {ratio:.2}x exceeds {MAX_P95_TO_BASELINE_RATIO:.2}x"
    );
    // Hang-only sanity guard independent of CPU speed; ratio above is the real assertion.
    assert!(d_p95 < SANITY_LIMIT, "p95 {d_p95:?} exceeded sanity limit");
}

/// A device model that sends the same call every step.
struct StuckRt {
    call: (&'static str, &'static str),
    steps: Arc<AtomicUsize>,
}

impl LocalRuntime for StuckRt {
    fn classify(&self, _t: &str, l: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": l[0], "score": 0.9 }))
    }
    fn summarize(&self, _t: &str, _m: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "x" }))
    }
    fn difficulty(&self, _t: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.2 }))
    }
    fn chat_tools(
        &self,
        _req: &ResponsesRequest,
        _cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        let n = self.steps.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(TurnOutput {
            calls: vec![FunctionCall {
                call_id: format!("local-{n}"),
                name: self.call.0.into(),
                arguments: self.call.1.into(),
            }],
            ..TurnOutput::default()
        })
    }
}

/// The frontier side: answers at once, and keeps what it was sent.
#[derive(Default)]
struct Frontier {
    seen: Mutex<Vec<Vec<InputItem>>>,
}

impl ModelClient for Frontier {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.seen.lock().unwrap().push(req.input.clone());
        sink(StreamEvent::TextDelta("fixed".into()));
        Ok(TurnOutput {
            text: "fixed".into(),
            ..TurnOutput::default()
        })
    }
}

struct NeverHalt;
impl HaltCheck for NeverHalt {
    fn halted(&self) -> bool {
        false
    }
}

fn run_turn(cabin: &Cabin, client: &Frontier, history: &mut Vec<InputItem>) -> LoopOut {
    let cancel = CancelToken::new();
    let steer = SteerQueue::new();
    let input = LoopIn {
        client,
        workspace: &cabin.dir,
        model: "grok-4.3",
        effort: None,
        system: "sys",
        conversation_id: &cabin.session,
        max_turns: 8,
        usage_base: Usage::default(),
        cancel: &cancel,
        steer: &steer,
        halt: &NeverHalt,
        gate: Gate::phase_readonly(),
        desktop: None,
        permits: &ClosedPermits,
        perms: None,
        context_length: 0,
        tasks: None,
        depth: 0,
        agent_id: None,
        shared_client: None,
        shared_permits: None,
        shared_desktop: None,
        plan: Default::default(),
    };
    run_loop(
        &input,
        history,
        "rename helper to parse_line",
        None,
        &mut |_| {},
    )
}

fn escalation_notes(items: &[InputItem]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match item {
            InputItem::Message { content, .. } => content.iter().find_map(|part| match part {
                ContentPart::InputText(t) if t.contains("[Escalation Context]") => Some(t.clone()),
                _ => None,
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn two_bad_calls_on_the_device_finish_the_turn_on_a_frontier_model() {
    let cabin = Cabin::new("stages-strikes", true, plan(HardwareTier::Tier2));
    let steps = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(StuckRt {
        call: ("read_file", r#"{"limit":1}"#),
        steps: Arc::clone(&steps),
    })));
    let cloud = Frontier::default();
    let mut history = Vec::new();
    let out = run_turn(&cabin, &cloud, &mut history);
    assert_eq!(out.stop, StopReason::EndTurn);
    assert_eq!(steps.load(std::sync::atomic::Ordering::SeqCst), 2);
    let seen = cloud.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let notes = escalation_notes(&seen[0]);
    assert_eq!(notes.len(), 1, "{notes:?}");
    for part in [
        "tool calls that don't fit their tool, twice in a row",
        "The ask: rename helper to parse_line",
        "missing target_file",
    ] {
        assert!(notes[0].contains(part), "{part}: {}", notes[0]);
    }
    // Only that turn: the next one starts on the device again.
    assert_eq!(escalate::frontier_turn(&cabin.session), None);
}

#[test]
fn two_bad_calls_with_no_cloud_model_end_the_turn_as_before() {
    let cabin = Cabin::new("stages-strikes-alone", false, plan(HardwareTier::Tier2));
    let steps = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(StuckRt {
        call: ("read_file", r#"{"limit":1}"#),
        steps: Arc::clone(&steps),
    })));
    let cloud = Frontier::default();
    let mut history = Vec::new();
    let out = run_turn(&cabin, &cloud, &mut history);
    assert_eq!(out.stop, StopReason::EndTurn);
    assert_eq!(steps.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(cloud.seen.lock().unwrap().len(), 0);
    assert_eq!(escalation_notes(&history), Vec::<String>::new());
}

#[test]
fn paid_ready_returns_true_when_paid_provider_reachable_even_with_openrouter_configured() {
    {
        let cabin = Cabin::new("stages-paid-ready", true, plan(HardwareTier::Tier2));
        // Even if OpenRouter free-only is enabled or has a pick saved, a reachable
        // signed-in paid provider (xAI) still allows Free Cloud -> Paid escalation.
        let _ = std::fs::create_dir_all(cabin.dir.join("models"));
        std::fs::write(
            cabin.dir.join("models").join("providers.json"),
            serde_json::json!([{
                "id": "openrouter",
                "kind": "open_ai_compatible",
                "base_url": "https://openrouter.ai/api/v1",
                "added_at": 1,
                "free_only": true,
                "pick": "google/gemma-4-31b-it:free"
            }])
            .to_string(),
        )
        .unwrap();
        super::online_availability::invalidate(&cabin.dir);
        assert!(
            live::paid_ready(&cabin.dir, &cabin.session, &[]),
            "paid_ready must return true when xAI paid credential is reachable even with OpenRouter configured"
        );
        {
            let _off = ForceOffline::on();
            assert!(!live::paid_ready(&cabin.dir, &cabin.session, &[]));
        }
    }
    let no_cloud = Cabin::new("stages-paid-ready-none", false, plan(HardwareTier::Tier2));
    assert!(!live::paid_ready(&no_cloud.dir, &no_cloud.session, &[]));
}

struct ColdRt;

impl LocalRuntime for ColdRt {
    fn classify(&self, _t: &str, l: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": l[0], "score": 0.9 }))
    }
    fn summarize(&self, _t: &str, _m: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "x" }))
    }
    fn difficulty(&self, _t: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.4 }))
    }
    fn chat_stream(
        &self,
        _m: &[local::ChatMessage],
        d: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        d("ok");
        Ok("ok".into())
    }
    fn warmed(&self) -> bool {
        false
    }
}

#[test]
fn tier2_and_tier3_route_debug_and_code_multi_local_first_even_when_cold_or_hard() {
    for tier in [HardwareTier::Tier2, HardwareTier::Tier3] {
        let cabin = Cabin::new(&format!("stages-cold-code-{tier:?}"), true, plan(tier));
        // Installed local runtime that is not warmed yet.
        let _on = ForceOn::with(Some(Arc::new(ColdRt)));
        assert!(local::warm_runtime().is_none() && local::installed());
        for (turn, text, class) in [
            (
                1,
                "cargo test fails with error[E0502]: cannot borrow x as mutable",
                "code:edit-small",
            ),
            (
                2,
                "Rename Config across every file in the repo and update all call sites",
                "code:multi-file",
            ),
        ] {
            let call = RouteCall {
                text,
                class,
                ..cabin.call(turn)
            };
            let route = cabin.route(&call);
            assert!(
                !route.no_route && local::is_local(&route.model),
                "{tier:?} {class}: expected local first, got model={} rules={:?}",
                route.model,
                route.rule_ids
            );
        }
    }
}

#[test]
fn online_availability_addendum_local_only_no_cloud_and_casual_stays_local() {
    let _on = warm_device();
    // (a) No providers configured -> coding stays local with fast non-blocking decision.
    {
        let no_cloud = Cabin::new("oa-live-none", false, plan(HardwareTier::Tier0));
        let started = Instant::now();
        let route = no_cloud.route(&RouteCall {
            text: "debug the deadlock across every crate in the repo",
            class: "code:multi-file",
            ..no_cloud.call(1)
        });
        assert!(started.elapsed() < Duration::from_millis(50));
        assert!(
            !route.no_route && local::is_local(&route.model),
            "{:?}",
            route.rule_ids
        );
    }

    // (e) Casual chat with providers connected stays local.
    {
        let dir = setup_env("oa-live-casual", true, false, false, None);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _holder = HolderGuard::set(None);
        let _plan = PlanForTests::set(plan(HardwareTier::Tier1));
        let session = non_holdout_session("oa-live-casual");
        let casual = RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.3",
            episode: &session,
            session: &session,
            turn_id: Some(1),
            text: "hey how is it going",
            ctx_tokens: 200,
            providers: true,
            ..RouteCall::default()
        };
        let casual_route = live::decide(&dir, &casual, NOW).route;
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !casual_route.no_route && local::is_local(&casual_route.model),
            "casual chat must stay local: model={} rules={:?}",
            casual_route.model,
            casual_route.rule_ids
        );
    }
}
