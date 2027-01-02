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

/// The whole decision, folder reads included, at p95.
#[test]
fn a_staged_decision_takes_under_five_milliseconds() {
    let cabin = Cabin::new("stages-latency", true, plan(HardwareTier::Tier2));
    let _on = warm_device();
    for turn in 0..20 {
        cabin.route(&cabin.call(turn));
    }
    let mut took: Vec<Duration> = (0..200)
        .map(|turn| {
            let began = Instant::now();
            let route = cabin.route(&cabin.call(100 + turn));
            let took = began.elapsed();
            on_device(&route, "stage3:fits");
            took
        })
        .collect();
    took.sort();
    println!(
        "p50 {:?}, p95 {:?}, max {:?}",
        took[100], took[190], took[199]
    );
    assert!(took[190] < Duration::from_millis(5), "p95 {:?}", took[190]);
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

/// A device whose tool calls go to a scripted llama-server.
struct ScriptedRt(super::local_http::HttpLocalRuntime);

impl LocalRuntime for ScriptedRt {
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
        req: &ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        self.0.chat_tools(req, cancel)
    }
}

fn scripted_turn(
    name: &str,
    script: Vec<crate::local_harness::repair::tests::Scripted>,
) -> (Vec<InputItem>, Vec<Value>, usize) {
    let cabin = Cabin::new(name, true, plan(HardwareTier::Tier2));
    std::fs::write(cabin.dir.join("notes-for-the-parser.txt"), "alpha\nbeta\n").unwrap();
    let engine = crate::local_harness::repair::tests::FakeEngine::start(script);
    let rt = super::local_http::HttpLocalRuntime::new(&engine.base, "t");
    let _on = ForceOn::with(Some(Arc::new(ScriptedRt(rt))));
    let cloud = Frontier::default();
    let mut history = Vec::new();
    let out = run_turn(&cabin, &cloud, &mut history);
    assert_eq!(out.stop, StopReason::EndTurn);
    let online = cloud.seen.lock().unwrap().len();
    (history, engine.seen(), online)
}

fn outputs(history: &[InputItem]) -> Vec<&str> {
    history
        .iter()
        .filter_map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn repaired_device_calls_finish_the_turn_without_the_cloud() {
    use crate::local_harness::repair::tests::{calls, cut_call, says};
    let file = "notes-for-the-parser.txt";
    let (history, seen, online) = scripted_turn(
        "stages-repair",
        vec![
            calls("read_file", &format!("{{'target_file': '{file}',}}")),
            calls(
                "read_file",
                &format!(r#"{{"file_path":"{file}","limit":1}}"#),
            ),
            calls(
                "read_file",
                &format!(r#"{{"target_file":"{file}","offset":"2"}}"#),
            ),
            cut_call(
                "read_file",
                r#"{"offset":2,"limit":1,"target_file":"notes-for"#,
            ),
            says(r#"-the-parser.txt"}}]}"#),
            says("The helper is in notes-for-the-parser.txt."),
        ],
    );
    assert_eq!(online, 0);
    assert_eq!(seen.len(), 6);
    let out = outputs(&history);
    assert_eq!(out.len(), 4, "{out:?}");
    for (text, want) in out.iter().zip(["beta", "alpha", "beta", "beta"]) {
        assert!(text.contains(want), "{out:?}");
    }
    assert_eq!(escalation_notes(&history), Vec::<String>::new());
}

#[test]
fn strikes_count_once_repair_has_failed() {
    use crate::local_harness::repair::tests::{calls, says};
    let bad = || calls("read_file", r#"{"limit":1}"#);
    let listed = || says(r#"{"calls":[{"name":"read_file","arguments":{"limit":1}}]}"#);
    let (_, seen, online) = scripted_turn(
        "stages-repair-spent",
        vec![bad(), bad(), listed(), bad(), bad(), listed()],
    );
    // Two steps, each with its two repair generations.
    assert_eq!(seen.len(), 6);
    assert_eq!(online, 1);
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
