//! The free lane on real calls: `live::stream_routed` over the faked OpenRouter
//! of the free-model tests, next to a signed-in Grok that counts its tokens.

use nyx_core::hardware_tier::HardwareTier;
use nyx_core::model_registry::store::load_registry;
use nyx_core::model_registry::Credential;
use nyx_core::route_telemetry::QuotaBand;

use super::*;
use crate::client::Usage;
use crate::route::cost_aware::{self, Lane, Reason};
use crate::route::hardware_profiler::PlanForTests;
use crate::route::local;
use crate::route::stages_tests::plan;

/// OpenRouter connected next to a Grok plan, Auto over everything, the free
/// list read.
fn auto(label: &str) -> (PathBuf, Arc<Wire>) {
    let (dir, wire) = setup(&format!("cost-{label}"), json!(false));
    select(&dir, Selection::Auto).unwrap();
    let mut reg = load_registry(&dir);
    reg.entitlement.credential = Credential::Plan;
    save_registry(&dir, &reg).unwrap();
    (dir, wire)
}

/// What a turn showed: its answer, the text left on screen, what it asked for.
struct Turn {
    out: Result<TurnOutput, ClientError>,
    shown: String,
    drops: usize,
}

fn turn(grok: &Paid, session: &str, text: &str) -> Turn {
    try_turn(grok, session, vec![said(text)])
}

/// Grok, signed in: every token it is asked for is a frontier token.
#[derive(Default)]
struct Paid {
    calls: AtomicUsize,
    tokens: AtomicUsize,
}

impl Paid {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl ModelClient for Paid {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let usage = Usage {
            input_tokens: crate::route::local_fit::request_tokens(req),
            output_tokens: 300,
            ..Usage::default()
        };
        self.calls.fetch_add(1, Ordering::SeqCst);
        let used = (usage.input_tokens + usage.output_tokens) as usize;
        self.tokens.fetch_add(used, Ordering::SeqCst);
        sink(StreamEvent::TextDelta("paid".into()));
        Ok(TurnOutput {
            text: "paid".into(),
            usage,
            ..TurnOutput::default()
        })
    }
}

fn place_of(session: &str) -> (Option<String>, Option<String>) {
    (
        crate::route::local_live::take_place(session),
        crate::route::local_live::take_reason_code(session),
    )
}

const ASK: &str = "solve for x: 3x + 7 = 22";

#[test]
fn a_plain_ask_goes_to_a_free_model_before_a_frontier_subscription() {
    let (dir, wire) = auto("plain");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Paid::default();
    let t = turn(&grok, "cost-plain", ASK);
    assert_eq!(t.out.unwrap().text, "hello for free");
    assert_eq!(grok.calls(), 0);
    assert_eq!(wire.asked(), [GLM]);
    // Nothing in it needs a certain field, so any free server may take it.
    assert_eq!(wire.sent()[0]["provider"].get("require_parameters"), None);
    assert_eq!(
        crate::route::local_live::take_line("cost-plain").as_deref(),
        Some(GLM.trim_start_matches("z-ai/"))
    );
    assert_eq!(
        place_of("cost-plain"),
        (Some("free".into()), Some("cost:free_local_cold".into()))
    );
    let placed = cost_aware::last("cost-plain").unwrap();
    assert_eq!(placed.lane, Lane::FreeCloud);
    assert_eq!(placed.band, Some(QuotaBand::Plenty));
}

#[test]
fn the_pill_names_the_model_that_answered_not_the_one_asked_first() {
    let (dir, wire) = auto("named");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|b| {
        let second = b["models"][1].as_str().unwrap_or(FLINT);
        let body = json!({
            "model": second,
            "choices": [{"message": {"role": "assistant", "content": "from the backup"}}],
        });
        (200, body.to_string())
    });
    let t = turn(&Paid::default(), "cost-named", ASK);
    assert_eq!(t.out.unwrap().text, "from the backup");
    let sent = &wire.sent()[0];
    let second = sent["models"][1].as_str().unwrap();
    let line = crate::route::local_live::take_line("cost-named").unwrap();
    assert_ne!(
        sent["model"].as_str().or(sent["models"][0].as_str()),
        Some(second)
    );
    assert_eq!(line, second.split_once('/').unwrap().1);
}

#[test]
fn a_hard_ask_and_a_retry_go_straight_to_the_paid_model() {
    use crate::route::route_mode::{self, TurnOverride};
    let (dir, wire) = auto("hard");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Paid::default();
    let hard = "Refactor the payment service and the ledger across every crate in the repo, migrate the database schema without downtime, and fix the race condition in the worker pool";
    assert_eq!(turn(&grok, "cost-hard", hard).out.unwrap().text, "paid");
    assert_eq!(
        place_of("cost-hard"),
        (Some("cloud".into()), Some("cost:frontier_hard".into()))
    );
    route_mode::note_override(&dir, "cost-retry", TurnOverride::RetryFrontier).unwrap();
    assert_eq!(turn(&grok, "cost-retry", ASK).out.unwrap().text, "paid");
    assert_eq!(wire.asked().len(), 0, "no free request was spent");
    assert_eq!(grok.calls(), 2);
}

#[test]
fn every_way_a_free_model_fails_ends_on_the_paid_one_without_a_word() {
    let weak = json!({
        "model": GLM,
        "choices": [{"message": {"role": "assistant", "content": "I'm sorry, but I can't help with that."}}],
    });
    let cases = [
        (
            "platform",
            429,
            DAY_SPENT.to_string(),
            1,
            "cost:escalate_free_rate_limit",
        ),
        (
            "upstream",
            429,
            FULL.to_string(),
            2,
            "cost:escalate_free_rate_limit",
        ),
        (
            "402",
            402,
            r#"{"error":{"message":"Insufficient credits"}}"#.into(),
            1,
            "cost:escalate_free_error",
        ),
        ("down", 503, error(503).1, 2, "cost:escalate_free_error"),
        ("weak", 200, weak.to_string(), 1, "cost:escalate_free_weak"),
    ];
    for (label, status, body, requests, code) in cases {
        let (dir, wire) = auto(label);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        wire.answers(move |_| (status, body.clone()));
        let grok = Paid::default();
        let session = format!("cost-fail-{label}");
        let t = turn(&grok, &session, ASK);
        assert_eq!(t.out.unwrap().text, "paid", "{label}");
        assert_eq!(t.shown, "paid", "{label}: nothing of the free answer stays");
        assert_eq!(grok.calls(), 1, "{label}");
        assert_eq!(wire.asked().len(), requests, "{label}: {:?}", wire.asked());
        all_free(&wire.sent());
        assert_eq!(
            place_of(&session),
            (Some("cloud".into()), Some(code.into())),
            "{label}"
        );
    }
}

#[test]
fn an_error_in_the_middle_of_a_stream_drops_the_half_answer_once() {
    let (dir, wire) = auto("mid-stream");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    *wire.stream.lock().unwrap() = Some(concat!(
        "data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"A monad is a half \"}}]}\n\n",
        "data: {\"error\":{\"code\":502,\"message\":\"Provider disconnected\"},\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"error\"}]}\n\n",
    ).into());
    let grok = Paid::default();
    let t = turn(&grok, "cost-mid", ASK);
    assert_eq!(t.out.unwrap().text, "paid");
    assert_eq!(t.shown, "paid");
    assert!(t.drops <= 1, "{}", t.drops);
    assert_eq!(grok.calls(), 1);
    assert_eq!(
        wire.asked().len(),
        1,
        "a lane that failed isn't tried twice"
    );
}

#[test]
fn a_402_or_a_spent_day_skips_the_free_lane_on_the_next_turn() {
    for (label, status, body) in [
        ("day", 429, DAY_SPENT),
        (
            "402",
            402,
            r#"{"error":{"message":"Insufficient credits"}}"#,
        ),
    ] {
        let (dir, wire) = auto(&format!("after-{label}"));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        wire.answers(move |_| (status, body.into()));
        let grok = Paid::default();
        let session = format!("cost-after-{label}");
        turn(&grok, &session, ASK).out.unwrap();
        let spent = wire.asked().len();
        let t = turn(&grok, &format!("{session}-2"), ASK);
        assert_eq!(t.out.unwrap().text, "paid", "{label}");
        assert_eq!(wire.asked().len(), spent, "{label}: no request was sent");
        assert_eq!(grok.calls(), 2);
    }
}

#[test]
fn off_means_no_free_request_and_a_picked_free_model_stays_free() {
    let (dir, wire) = auto("off");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    cost_aware::set_enabled(&dir, false).unwrap();
    let grok = Paid::default();
    assert_eq!(turn(&grok, "cost-off", ASK).out.unwrap().text, "paid");
    assert_eq!(wire.asked().len(), 0);
    // The switch is about what the router picks, not what a person does.
    select(&dir, Selection::Model(GLM.into())).unwrap();
    wire.answers(|_| error(503));
    assert!(turn(&grok, "cost-off-2", ASK).out.is_err());
    assert_eq!(grok.calls(), 1, "a picked free model never becomes paid");
    all_free(&wire.sent());
}

#[test]
fn with_free_models_off_a_cold_local_model_goes_before_the_paid_one() {
    let (dir, wire) = auto("off-local");
    with_local(&dir);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let _plan = PlanForTests::set(plan(HardwareTier::Tier2));
    let _on = local::ForceOn::with(Some(Arc::new(Cold)));
    cost_aware::set_enabled(&dir, false).unwrap();
    let decide = |session: &str, text: &str| {
        let call = live::RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.7",
            episode: session,
            session,
            turn_id: Some(1),
            text,
            ctx_tokens: 3_000,
            providers: true,
            ..live::RouteCall::default()
        };
        live::decide(&dir, &call, nyx_core::now_ms())
    };
    let plain = decide("cost-off-local", ASK);
    assert!(plain.on_device(), "{:?}", plain.route);
    let placed = plain.placed.unwrap();
    assert_eq!(placed.lane, Lane::Local);
    assert_eq!(placed.reason, Some(Reason::LocalWarm));
    // The switch doesn't keep a high-stakes ask here either.
    let hard = decide(
        "cost-off-local-hard",
        "should I sell my stocks to pay off the mortgage?",
    );
    assert_eq!(hard.route.model, "grok-4.7");
    let placed = hard.placed.unwrap();
    assert_eq!(placed.lane, Lane::Frontier);
    assert_eq!(placed.reason, Some(Reason::FrontierHard));
    assert_eq!(wire.asked().len(), 0);
}

#[test]
fn a_person_without_a_paid_model_never_sends_a_paid_request() {
    let (dir, wire) = auto("unpaid");
    // OpenRouter lists paid models too, for an account without credit.
    let mut reg = Registry::default();
    let rows = [GLM, FLINT, GEMMA_31, GEMMA_26, ROUTER]
        .iter()
        .map(|id| meta(&format!("openrouter/{id}"), 0))
        .chain([meta(&format!("openrouter/{PAID}"), 50_000)])
        .collect();
    reg.apply_refresh(&[Listing::new(SourceKind::OpenAiCompatible, rows)], &[], 1);
    save_registry(&dir, &reg).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let nobody = Paid::default();
    let hard = turn(
        &nobody,
        "cost-unpaid",
        "Refactor the payment service and the ledger across every crate in the repo",
    );
    assert_eq!(hard.out.unwrap().text, "hello for free");
    assert_eq!(
        place_of("cost-unpaid").1,
        Some("cost:strongest_free".into())
    );
    for (i, answer) in [error(503), (429, FULL.into()), (429, DAY_SPENT.into())]
        .into_iter()
        .enumerate()
    {
        wire.answers(move |_| answer.clone());
        let _ = turn(&nobody, &format!("cost-unpaid-{i}"), ASK);
    }
    all_free(&wire.sent());
}

#[test]
fn a_training_flagged_model_is_never_asked_with_sensitive_text() {
    let (dir, wire) = auto("sensitive");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let need = Need {
        ctx_tokens: 1_000,
        ..Need::default()
    };
    let account = load_quota(&dir).openrouter;
    let providers = ["openrouter".to_string()];
    let now = nyx_core::now_ms();
    let models = |sensitive| lane_models(&dir, &need, sensitive, &account, &providers, now);
    assert_eq!(models(true), [GLM, FLINT, GEMMA_31, GEMMA_26]);
    assert!(models(false).contains(&PARTICLE.to_string()));
    let mut strict = account.clone();
    strict.free_training_disabled = Some(true);
    let mut ledger = load_quota(&dir);
    ledger.openrouter = strict.clone();
    save_quota(&dir, &ledger).unwrap();
    for id in [PARTICLE, INTELLECT, NEMOTRON] {
        let open = lane_models(&dir, &need, false, &strict, &providers, now);
        assert!(!open.contains(&id.to_string()), "{id}");
    }
    assert_eq!(wire.asked().len(), 0);
}

/// This computer's engine, warm, failing every reply.
struct Broken(Arc<AtomicUsize>);

impl local::LocalRuntime for Broken {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "x" }))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.1 }))
    }
    fn chat_stream(
        &self,
        _: &[local::ChatMessage],
        _: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("engine stopped".into())
    }
}

/// This computer's engine, installed and not loaded yet.
struct Cold;

impl local::LocalRuntime for Cold {
    fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "x" }))
    }
    fn difficulty(&self, _: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.1 }))
    }
    fn warmed(&self) -> bool {
        false
    }
}

#[test]
fn a_local_engine_that_fails_on_casual_chat_does_not_leave() {
    let (dir, wire) = auto("local-casual");
    with_local(&dir);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let tries = Arc::new(AtomicUsize::new(0));
    let _plan = PlanForTests::set(plan(HardwareTier::Tier2));
    let _on = local::ForceOn::with(Some(Arc::new(Broken(tries.clone()))));
    let grok = Paid::default();
    let t = turn(&grok, "cost-local-casual", "hi");
    assert!(t.out.is_err(), "{:?}", t.out);
    assert!(tries.load(Ordering::SeqCst) >= 1, "local went first");
    assert_eq!(grok.calls(), 0);
    assert_eq!(wire.asked().len(), 0);
}

#[test]
fn a_local_engine_that_fails_hands_over_to_free_then_paid() {
    for (label, free_up, text, place, code) in [
        (
            "free",
            true,
            "hello for free",
            "free",
            "cost:escalate_local_to_free",
        ),
        ("paid", false, "paid", "cloud", "cost:escalate_free_error"),
    ] {
        let (dir, wire) = auto(&format!("local-{label}"));
        with_local(&dir);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        let tries = Arc::new(AtomicUsize::new(0));
        let _plan = PlanForTests::set(plan(HardwareTier::Tier2));
        let _on = local::ForceOn::with(Some(Arc::new(Broken(tries.clone()))));
        if !free_up {
            wire.answers(|_| error(503));
        }
        let grok = Paid::default();
        let session = format!("cost-local-{label}");
        let t = turn(&grok, &session, ASK);
        assert_eq!(t.out.unwrap().text, text, "{label}");
        assert!(
            tries.load(Ordering::SeqCst) >= 1,
            "{label}: local went first"
        );
        assert_eq!(grok.calls(), usize::from(!free_up), "{label}");
        assert_eq!(place_of(&session), (Some(place.into()), Some(code.into())));
    }
}

fn with_local(dir: &Path) {
    let mut reg = load_registry(dir);
    let tiers = local::TIERS.iter().map(|t| local::tier_meta(t)).collect();
    reg.apply_refresh(&[Listing::new(SourceKind::Local, tiers)], &[], 2);
    save_registry(dir, &reg).unwrap();
}

struct NeverHalt;
impl crate::run::HaltCheck for NeverHalt {
    fn halted(&self) -> bool {
        false
    }
}

/// One whole turn of the agent loop, tools and all.
fn run_turn(
    grok: &Paid,
    dir: &Path,
    session: &str,
    ask: &str,
) -> (crate::run::StopReason, Vec<InputItem>) {
    let (cancel, steer) = (CancelToken::new(), crate::run::SteerQueue::new());
    let input = crate::run::LoopIn {
        client: grok,
        workspace: dir,
        model: "grok-4.7",
        effort: None,
        system: "sys",
        conversation_id: session,
        max_turns: 8,
        usage_base: Usage::default(),
        cancel: &cancel,
        steer: &steer,
        halt: &NeverHalt,
        gate: crate::gate::Gate::phase_readonly(),
        desktop: None,
        permits: &crate::gate::ClosedPermits,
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
    let mut history = Vec::new();
    let out = crate::run::run_loop(&input, &mut history, ask, None, &mut |_| {});
    (out.stop, history)
}

#[test]
fn a_finished_tool_call_is_not_run_again_after_the_free_model_drops_out() {
    let (dir, wire) = auto("resume");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    std::fs::write(dir.join("notes.txt"), "the parser lives in lex.rs").unwrap();
    let step = AtomicUsize::new(0);
    wire.answers(move |b| {
        if step.fetch_add(1, Ordering::SeqCst) > 0 {
            return error(503);
        }
        let call = json!({"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"target_file\":\"notes.txt\"}"}});
        let body = json!({
            "model": b["model"],
            "choices": [{"message": {"role": "assistant", "content": "", "tool_calls": [call]}}],
        });
        (200, body.to_string())
    });
    let grok = Paid::default();
    let ask = "rename helper in src/lib.rs";
    let (stop, history) = run_turn(&grok, &dir, "cost-resume", ask);
    assert_eq!(stop, crate::run::StopReason::EndTurn);
    assert_eq!(grok.calls(), 1);
    let outputs: Vec<&String> = history
        .iter()
        .filter_map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => Some(output),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 1, "{outputs:?}");
    assert!(outputs[0].contains("the parser lives in lex.rs"));
}

#[test]
fn two_bad_tool_calls_on_a_free_model_finish_the_turn_on_the_paid_one() {
    let (dir, wire) = auto("strikes");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|b| {
        let call = json!({"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"limit\":1}"}});
        let body = json!({
            "model": b["model"],
            "choices": [{"message": {"role": "assistant", "content": "", "tool_calls": [call]}}],
        });
        (200, body.to_string())
    });
    let grok = Paid::default();
    let ask = "rename helper in src/lib.rs";
    let (stop, history) = run_turn(&grok, &dir, "cost-strikes", ask);
    assert_eq!(stop, crate::run::StopReason::EndTurn);
    assert_eq!(
        wire.asked().len(),
        2,
        "two strikes, then no more: {:?}",
        wire.asked()
    );
    let asked = wire.asked();
    assert_eq!(asked[0], asked[1], "a loop keeps its model");
    assert_eq!(grok.calls(), 1);
    let notes: Vec<&String> = history
        .iter()
        .filter_map(|item| match item {
            InputItem::Message { content, .. } => content.iter().find_map(|c| match c {
                ContentPart::InputText(t) if t.contains("[Escalation Context]") => Some(t),
                _ => None,
            }),
            _ => None,
        })
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("The free cloud model got stuck on"),
        "{}",
        notes[0]
    );
    assert!(notes[0].contains("The ask: rename helper in src/lib.rs"));
}

#[test]
fn a_turn_logs_its_lane_what_it_saved_and_nothing_that_was_said() {
    use crate::route::route_mode::{self, TurnOverride};
    use crate::route::telemetry;
    use nyx_core::route_telemetry::{RouteLane, TelemetryStore, UserOverride, DB_FILE};
    let (dir, wire) = auto("telemetry");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Paid::default();
    turn(&grok, "cost-log", ASK).out.unwrap();
    assert_eq!(cost_aware::tokens_saved("cost-log"), 12);
    route_mode::note_override(&dir, "cost-log", TurnOverride::RetryFrontier).unwrap();
    wire.answers(|_| error(503));
    turn(&grok, "cost-log-2", ASK).out.unwrap();
    assert_eq!(cost_aware::tokens_saved("cost-log-2"), 0);
    assert!(telemetry::flush());
    let file = dir.join(DB_FILE);
    let rows = TelemetryStore::open(&file).unwrap().recent(10).unwrap();
    let rows: Vec<_> = rows.iter().rev().map(|r| &r.event).collect();
    let first = rows[0];
    assert_eq!(first.route_lane, RouteLane::FreeCloud);
    assert_eq!(first.model_id, format!("openrouter/{GLM}"));
    assert_eq!(first.task_kind, "chat");
    assert_eq!(first.route_reason_code, "cost:free_local_cold");
    assert_eq!(first.estimated_frontier_tokens_saved, 12);
    assert!(first.estimated_cost_saved_usd > 0.0);
    assert_eq!(first.free_quota_band, Some(QuotaBand::Plenty));
    let retry = rows[1];
    assert_eq!(retry.user_override, Some(UserOverride::RetryFrontier));
    assert_eq!(retry.origin_lane, Some(RouteLane::FreeCloud));
    let moved = rows.last().unwrap();
    assert_eq!(moved.route_lane, RouteLane::Frontier);
    assert_eq!(moved.origin_lane, Some(RouteLane::FreeCloud));
    assert_eq!(moved.route_reason_code, "cost:escalate_free_error");
    assert_eq!(moved.estimated_frontier_tokens_saved, 0);
    assert!(!moved.auto_escalated, "an outage isn't a weak model");
    let raw = std::fs::read(&file).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("3x + 7"));
}

/// The same day of chats with the switch on and off. Run with `--nocapture`
/// to read the numbers.
#[test]
fn a_day_of_chats_uses_fewer_frontier_tokens_with_the_switch_on() {
    let asks = [
        "solve for x: 3x + 7 = 22",
        "prove that the square root of 2 is irrational",
        "compute the eigenvalues of [[2, 1], [1, 2]]",
        "refactor the parser in src/lex.rs",
        "rename helper in src/lib.rs",
        "integrate x squared from 0 to 1",
        "Refactor the payment service and the ledger across every crate in the repo",
        "solve the linear system 2x + y = 5 and x - y = 1",
        "review the pull request that changes the auth middleware",
        "migrate the database schema without downtime across every crate in the repo",
    ];
    let day = |on: bool| {
        let (dir, wire) = auto(if on { "day-on" } else { "day-off" });
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        cost_aware::set_enabled(&dir, on).unwrap();
        let grok = Paid::default();
        let start = nyx_core::now_ms();
        for (i, ask) in asks.iter().enumerate() {
            let _clock = FakeClock::at(start + i as u64 * 60_000);
            turn(&grok, &format!("cost-day-{on}-{i}"), ask).out.unwrap();
        }
        (
            grok.calls(),
            grok.tokens.load(Ordering::SeqCst),
            wire.asked().len(),
        )
    };
    let (off, on) = (day(false), day(true));
    println!(
        "10 chats, switch off: {} frontier calls, {} frontier tokens, {} free requests",
        off.0, off.1, off.2
    );
    println!(
        "10 chats, switch on:  {} frontier calls, {} frontier tokens, {} free requests",
        on.0, on.1, on.2
    );
    assert_eq!((off.0, off.2), (10, 0));
    assert_eq!((on.0, on.2), (2, 8));
    assert!(on.1 < off.1 / 3, "{} vs {}", on.1, off.1);
}

/// Prints how long a whole decision and the lane choice inside it take.
#[test]
fn choosing_a_lane_takes_far_less_than_five_milliseconds() {
    let task = cost_aware::classify(&cost_aware::Signals {
        text: ASK,
        class: "chat:default",
        score: 30,
        ctx_tokens: 3_000,
        ..Default::default()
    });
    let models: Vec<String> = [GLM, FLINT, GEMMA_31, GEMMA_26].map(String::from).into();
    let quota = cost_aware::Quota::load(&test_dir("cost-latency"), 1);
    let rounds = 1_000;
    let started = std::time::Instant::now();
    for _ in 0..rounds {
        let task = std::hint::black_box(&task);
        let best = cost_aware::best_of(task, &models, |_| 0);
        let choice = cost_aware::choose(&cost_aware::Input {
            pin: cost_aware::Pin::Auto,
            task,
            local: cost_aware::Local::default(),
            free: best.map(|(_, bar)| cost_aware::Free { bar, quota }),
            free_on: true,
            paid: true,
            casual: false,
        });
        assert_eq!(
            std::hint::black_box(choice).and_then(|c| c.reason),
            Some(Reason::FreeLocalCold)
        );
    }
    let each = started.elapsed() / rounds;
    println!("lane choice: {each:?}");
    assert!(each < Duration::from_millis(5), "{each:?}");

    // The whole decision, off and on, to see what the lanes add to it.
    let (dir, _) = auto("latency");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let now = nyx_core::now_ms();
    let median = |on: bool| {
        cost_aware::set_enabled(&dir, on).unwrap();
        let mut took: Vec<Duration> = (0..41u64)
            .map(|n| {
                let session = format!("latency-{on}-{n}");
                let call = live::RouteCall {
                    provider: "xai",
                    class: "chat:default",
                    model: "grok-4.7",
                    episode: &session,
                    session: &session,
                    turn_id: Some(1),
                    text: ASK,
                    ctx_tokens: 3_000,
                    providers: true,
                    ..live::RouteCall::default()
                };
                let started = std::time::Instant::now();
                let decision = live::decide(&dir, &call, now + n);
                let took = started.elapsed();
                assert_eq!(decision.route.model.ends_with(":free"), on);
                took
            })
            .collect();
        took.sort();
        took[20]
    };
    let (off, on) = (median(false), median(true));
    println!("whole decision, median of 41: {off:?} with the switch off, {on:?} on");

    // Reading a long chat for private text, the first time and after.
    let chat: Vec<InputItem> = (0..40)
        .map(|n| {
            said(&format!(
                "{n} {}",
                "some plain words about a monad. ".repeat(80)
            ))
        })
        .collect();
    let read = || {
        let started = std::time::Instant::now();
        assert!(!crate::route::private_text::found(&chat));
        started.elapsed()
    };
    let (first, again) = (read(), read());
    println!("private-text check of 100 KB: {first:?} the first time, {again:?} after");
}

// ---- What a review found ------------------------------------------------------

/// A client that never answers: signed out, or down.
struct Down(AtomicUsize);

impl ModelClient for Down {
    fn stream(
        &self,
        _: &ResponsesRequest,
        _: &CancelToken,
        _: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(ClientError::Server {
            status: 503,
            message: "down".into(),
            retry_after_secs: None,
        })
    }
}

fn try_turn(client: &dyn ModelClient, session: &str, input: Vec<InputItem>) -> Turn {
    let (mut shown, mut drops) = (String::new(), 0);
    let out = live::stream_routed(
        client,
        &request(session, input),
        &CancelToken::new(),
        &mut |ev| match ev {
            StreamEvent::TextDelta(t) => shown.push_str(&t),
            StreamEvent::DraftDropped => {
                shown.clear();
                drops += 1;
            }
            _ => {}
        },
        "chat:default",
    );
    Turn { out, shown, drops }
}

#[test]
fn private_text_anywhere_in_a_chat_never_reaches_a_model_that_trains() {
    for (label, input) in [
        (
            "key",
            vec![said("why is sk-abcdefghijklmnopqrstuv refused?")],
        ),
        (
            "health",
            vec![said("is my insulin dose too high for lunch?")],
        ),
        (
            "earlier",
            vec![said("write to user@example.com"), said("make it shorter")],
        ),
    ] {
        let (dir, wire) = auto(&format!("private-{label}"));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        // Only the models that may train on it are up.
        let now = nyx_core::now_ms();
        for wire_id in [GLM, FLINT, GEMMA_31, GEMMA_26] {
            let id = format!("openrouter/{wire_id}");
            live::cool_down_for(&dir, &id, &ClientError::Disconnect, now);
        }
        let grok = Paid::default();
        let t = try_turn(&grok, &format!("cost-private-{label}"), input);
        // With no local model, private chat still answers online and never
        // uses a model that trains.
        assert_eq!(t.out.unwrap().text, "paid", "{label}");
        assert_eq!(wire.asked().len(), 0, "{label}: {:?}", wire.asked());
        // The same models take a chat with nothing private in it.
        let t = try_turn(&grok, &format!("cost-open-{label}"), vec![said(ASK)]);
        assert_eq!(t.out.unwrap().text, "hello for free", "{label}");
        assert_eq!(wire.asked().len(), 1, "{label}");
    }
}

#[test]
fn backups_named_beside_a_private_ask_do_not_train_on_it_either() {
    for select_free in [false, true] {
        let (dir, wire) = auto(&format!("private-backups-{select_free}"));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        if select_free {
            select(&dir, Selection::Free).unwrap();
        }
        let input = vec![said(
            "solve the recurrence T(n) = 2T(n/2) + n for user@example.com",
        )];
        let t = try_turn(&Paid::default(), "cost-private-backups", input);
        assert_eq!(t.out.unwrap().text, "hello for free");
        for body in wire.sent() {
            for id in body["models"].as_array().into_iter().flatten() {
                let id = id.as_str().unwrap();
                assert!([GLM, FLINT, GEMMA_31, GEMMA_26].contains(&id), "{id}");
            }
        }
    }
}

#[test]
fn a_cut_off_free_answer_comes_back_when_nobody_else_answers() {
    let (dir, wire) = auto("spare-weak");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|b| {
        let body = json!({
            "model": b["model"],
            "choices": [{
                "message": {"role": "assistant", "content": "A monad is a long story"},
                "finish_reason": "length",
            }],
        });
        (200, body.to_string())
    });
    let down = Down(AtomicUsize::new(0));
    let t = try_turn(&down, "cost-spare-weak", vec![said(ASK)]);
    assert!(
        down.0.load(Ordering::SeqCst) >= 1,
        "the paid model was asked"
    );
    assert_eq!(t.out.unwrap().text, "A monad is a long story");
    assert_eq!(t.shown, "A monad is a long story");
    assert_eq!(wire.asked().len(), 1);
    assert_eq!(place_of("cost-spare-weak").0, Some("free".into()));
}

#[test]
fn a_half_streamed_free_answer_comes_back_with_the_error() {
    let (dir, wire) = auto("spare-half");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    *wire.stream.lock().unwrap() = Some(concat!(
        "data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"A monad is a half \"}}]}\n\n",
        "data: {\"error\":{\"code\":502,\"message\":\"Provider disconnected\"},\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"error\"}]}\n\n",
    ).into());
    let down = Down(AtomicUsize::new(0));
    let t = try_turn(&down, "cost-spare-half", vec![said(ASK)]);
    assert!(t.out.is_err(), "the chat still offers Retry");
    assert_eq!(t.shown.trim(), "A monad is a half");
    assert_eq!(down.0.load(Ordering::SeqCst), 1);
    // The account has no credit, so OpenRouter's paid models aren't asked.
    assert_eq!(wire.asked(), [GLM]);
}

#[test]
fn a_failed_local_engine_is_not_asked_again_after_free_and_paid_fail() {
    let run = |label: &str, up: bool| {
        let (dir, wire) = auto(&format!("once-{label}"));
        with_local(&dir);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        let tries = Arc::new(AtomicUsize::new(0));
        let _plan = PlanForTests::set(plan(HardwareTier::Tier2));
        let _on = local::ForceOn::with(Some(Arc::new(Broken(tries.clone()))));
        if !up {
            wire.answers(|_| error(503));
        }
        let down = Down(AtomicUsize::new(0));
        let t = try_turn(&down, &format!("cost-once-{label}"), vec![said(ASK)]);
        assert_eq!(t.out.is_ok(), up, "{label}");
        tries.load(Ordering::SeqCst)
    };
    // What one go at the engine costs, then the same when all else fails too.
    let one_go = run("free", true);
    assert!(one_go >= 1);
    assert_eq!(run("none", false), one_go);
}

#[test]
fn a_loop_keeps_its_free_model_on_prefer_cloud_and_moves_on_after_twelve() {
    use crate::route::route_mode::{self, RouteMode};
    let (dir, _) = auto("loop-cap");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    route_mode::save(&dir, RouteMode::PreferCloud).unwrap();
    let now = nyx_core::now_ms();
    let models: Vec<String> = (0..14u64)
        .map(|n| {
            let call = live::RouteCall {
                provider: "xai",
                class: "chat:default",
                model: "grok-4.7",
                episode: "cost-loop-cap",
                session: "cost-loop-cap",
                turn_id: Some(1),
                text: ASK,
                // The prompt grows past the size that would change the class.
                ctx_tokens: 3_000 + n * 5_000,
                needs_tools: true,
                providers: true,
                ..live::RouteCall::default()
            };
            live::decide(&dir, &call, now + n).route.model
        })
        .collect();
    let glm = format!("openrouter/{GLM}");
    assert!(models[..12].iter().all(|m| *m == glm), "{models:?}");
    assert!(
        models[12..].iter().all(|m| !m.ends_with(":free")),
        "{models:?}"
    );
}

#[test]
fn a_free_request_names_only_models_that_can_take_the_task() {
    let (dir, wire) = auto("backups");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let named = |n: usize| -> Vec<String> {
        let sent = wire.sent();
        let models = sent[n]["models"].as_array().cloned();
        models.map_or(vec![sent[n]["model"].as_str().unwrap().into()], |m| {
            m.iter().map(|v| v.as_str().unwrap().into()).collect()
        })
    };
    // Any of them can answer a plain question.
    turn(&Paid::default(), "cost-backups-easy", ASK)
        .out
        .unwrap();
    assert_eq!(named(0), [GLM, FLINT, GEMMA_31]);
    // Only the strongest is trusted with this one.
    let ask = "fix the bug in src/queue.rs";
    turn(&Paid::default(), "cost-backups-code", ask)
        .out
        .unwrap();
    assert_eq!(named(1), [GLM]);
    // And when it is down, the paid model is next, not a weaker free one.
    wire.answers(|_| error(503));
    let grok = Paid::default();
    let t = turn(&grok, "cost-backups-down", ask);
    assert_eq!(t.out.unwrap().text, "paid");
    assert_eq!(named(2), [GLM]);
    assert_eq!(wire.sent().len(), 3);
}

#[test]
fn off_holds_for_a_person_who_has_nothing_but_free_models() {
    let (dir, wire) = auto("off-alone");
    let mut reg = Registry::default();
    let rows = [GLM, FLINT]
        .iter()
        .map(|id| meta(&format!("openrouter/{id}"), 0));
    reg.apply_refresh(
        &[Listing::new(SourceKind::OpenAiCompatible, rows.collect())],
        &[],
        1,
    );
    save_registry(&dir, &reg).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    cost_aware::set_enabled(&dir, false).unwrap();
    let nobody = Paid::default();
    let err = turn(&nobody, "cost-off-alone", ASK).out.unwrap_err();
    assert!(
        err.to_string()
            .contains("Free cloud models are turned off."),
        "{err}"
    );
    // Nor does the last model the chat used get in that way.
    let last = format!("openrouter/{GLM}");
    let call = live::RouteCall {
        provider: "xai",
        class: "chat:default",
        model: &last,
        episode: "cost-off-last",
        session: "cost-off-last",
        turn_id: Some(1),
        text: ASK,
        ctx_tokens: 3_000,
        providers: true,
        ..live::RouteCall::default()
    };
    assert!(live::decide(&dir, &call, nyx_core::now_ms()).route.no_route);
    assert_eq!(wire.asked().len(), 0);
    // Picking one is a person's own choice.
    select(&dir, Selection::Model(GLM.into())).unwrap();
    let t = turn(&nobody, "cost-off-picked", ASK);
    assert_eq!(t.out.unwrap().text, "hello for free");
    // So is turning the switch back on.
    select(&dir, Selection::Auto).unwrap();
    cost_aware::set_enabled(&dir, true).unwrap();
    let t = turn(&nobody, "cost-on-alone", ASK);
    assert_eq!(t.out.unwrap().text, "hello for free");
    assert_eq!(nobody.calls(), 0);
}

#[allow(clippy::too_many_arguments)]
fn run_turn_with(
    grok: &Paid,
    dir: &Path,
    session: &str,
    ask: &str,
    max_turns: u32,
    depth: u32,
    gate: crate::gate::Gate,
    cancel: &CancelToken,
) -> (crate::run::LoopOut, Vec<InputItem>) {
    let steer = crate::run::SteerQueue::new();
    let input = crate::run::LoopIn {
        client: grok,
        workspace: dir,
        model: "grok-4.7",
        effort: None,
        system: "sys",
        conversation_id: session,
        max_turns,
        usage_base: Usage::default(),
        cancel,
        steer: &steer,
        halt: &NeverHalt,
        gate,
        desktop: None,
        permits: &crate::gate::ClosedPermits,
        perms: None,
        context_length: 0,
        tasks: None,
        depth,
        agent_id: (depth > 0).then_some("helper-1"),
        shared_client: None,
        shared_permits: None,
        shared_desktop: None,
        plan: Default::default(),
    };
    let mut history = Vec::new();
    let out = crate::run::run_loop(&input, &mut history, ask, None, &mut |_| {});
    (out, history)
}

fn auto_gate() -> crate::gate::Gate {
    crate::gate::Gate {
        mode: crate::gate::PermMode::Auto,
        readonly_session: false,
        attended: true,
        desktop: false,
    }
}

#[test]
fn blocked_end_turn_zeroes_saved_tokens_and_persisted_telemetry_savings() {
    use crate::route::telemetry;
    use nyx_core::route_telemetry::{TelemetryStore, DB_FILE};

    let (dir, wire) = auto("ac1-blocked");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    std::fs::write(dir.join("README.md"), "hello world").unwrap();
    let step = AtomicUsize::new(0);
    wire.answers(move |b| {
        let n = step.fetch_add(1, Ordering::SeqCst);
        let msg = if n == 0 {
            let todos = r#"{"todos":[{"id":"chg","content":"the asked change is made","status":"pending"},{"id":"chk","content":"result checked","status":"pending"}]}"#;
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "t1", "type": "function", "function": {"name": "todo_write", "arguments": todos}}]
            })
        } else if n == 1 {
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "r1", "type": "function", "function": {"name": "read_file", "arguments": "{\"target_file\":\"README.md\"}"}}]
            })
        } else {
            json!({
                "role": "assistant",
                "content": "The task is done! No further action is needed."
            })
        };
        let body = json!({
            "model": b["model"],
            "choices": [{"message": msg}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 2},
        });
        (200, body.to_string())
    });

    let grok = Paid::default();
    let cancel = CancelToken::new();
    let conv = "cost-ac1-blocked";
    let (out, history) = run_turn_with(
        &grok,
        &dir,
        conv,
        "fix the bug in README.md and run checks",
        12,
        0,
        auto_gate(),
        &cancel,
    );
    assert_eq!(out.stop, crate::run::StopReason::EndTurn);
    assert!(out.completion_failed, "drive_blocked must mark completion_failed");
    assert!(
        history.iter().any(|item| matches!(
            item,
            InputItem::Message { role, content }
                if role == "assistant"
                    && content.iter().any(|p| matches!(p, ContentPart::InputText(t) if t.contains("Not done:")))
        )),
        "expected drive_blocked reply in history"
    );
    assert_eq!(cost_aware::tokens_saved(conv), 0);

    assert!(telemetry::flush());
    let rows = TelemetryStore::open(&dir.join(DB_FILE))
        .unwrap()
        .recent(20)
        .unwrap();
    assert!(!rows.is_empty(), "expected persisted telemetry rows");
    for row in &rows {
        assert_eq!(row.event.estimated_frontier_tokens_saved, 0);
        assert_eq!(row.event.estimated_cost_saved_usd, 0.0);
    }
    assert!(rows.iter().any(|r| r.event.prompt_tokens > 0));
    crate::session_tools::invalidate_todos(conv);
}

#[test]
fn error_turn_cap_and_cancelled_turns_publish_zero_saved_tokens() {
    use crate::route::telemetry;
    use nyx_core::route_telemetry::{TelemetryStore, DB_FILE};

    // 1) Turn cap (MaxTurns) after a successful free call.
    {
        let (dir, wire) = auto("ac2-cap");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        std::fs::write(dir.join("a.txt"), "abc").unwrap();
        wire.answers(|b| {
            let body = json!({
                "model": b["model"],
                "choices": [{"message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"target_file\":\"a.txt\"}"}}]
                }}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 2},
            });
            (200, body.to_string())
        });
        let grok = Paid::default();
        let cancel = CancelToken::new();
        let (out, _) = run_turn_with(
            &grok,
            &dir,
            "cost-ac2-cap",
            ASK,
            1,
            0,
            auto_gate(),
            &cancel,
        );
        assert_eq!(out.stop, crate::run::StopReason::MaxTurns);
        assert_eq!(cost_aware::tokens_saved("cost-ac2-cap"), 0);
        assert!(telemetry::flush());
        let rows = TelemetryStore::open(&dir.join(DB_FILE))
            .unwrap()
            .recent(10)
            .unwrap();
        assert!(!rows.is_empty());
        assert!(rows
            .iter()
            .all(|r| r.event.estimated_frontier_tokens_saved == 0));
    }

    // 2) Cancelled after a successful call.
    {
        let (dir, wire) = auto("ac2-cancel");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        std::fs::write(dir.join("b.txt"), "xyz").unwrap();
        let cancel = CancelToken::new();
        let cancel_on_second = cancel.clone();
        let step = AtomicUsize::new(0);
        wire.answers(move |b| {
            if step.fetch_add(1, Ordering::SeqCst) == 1 {
                cancel_on_second.cancel();
            }
            let body = json!({
                "model": b["model"],
                "choices": [{"message": {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"target_file\":\"b.txt\"}"}}]
                }}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 2},
            });
            (200, body.to_string())
        });
        let grok = Paid::default();
        let (out, _) = run_turn_with(
            &grok,
            &dir,
            "cost-ac2-cancel",
            ASK,
            6,
            0,
            auto_gate(),
            &cancel,
        );
        assert_eq!(out.stop, crate::run::StopReason::Cancelled);
        assert_eq!(cost_aware::tokens_saved("cost-ac2-cancel"), 0);
    }

    // 3) Error after a successful call (free engine fails on step 2 with no cloud fallback).
    {
        let (dir, wire) = auto("ac2-error");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        let mut reg = Registry::default();
        let rows = [GLM].iter().map(|id| meta(&format!("openrouter/{id}"), 0));
        reg.apply_refresh(
            &[Listing::new(SourceKind::OpenAiCompatible, rows.collect())],
            &[],
            1,
        );
        save_registry(&dir, &reg).unwrap();
        std::fs::write(dir.join("c.txt"), "err").unwrap();
        let step = AtomicUsize::new(0);
        wire.answers(move |b| {
            if step.fetch_add(1, Ordering::SeqCst) == 0 {
                let body = json!({
                    "model": b["model"],
                    "choices": [{"message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"target_file\":\"c.txt\"}"}}]
                    }}],
                    "usage": {"prompt_tokens": 10, "completion_tokens": 2},
                });
                (200, body.to_string())
            } else {
                error(500)
            }
        });
        let grok = Paid::default();
        let cancel = CancelToken::new();
        let (out, _) = run_turn_with(
            &grok,
            &dir,
            "cost-ac2-error",
            ASK,
            6,
            0,
            auto_gate(),
            &cancel,
        );
        assert!(matches!(out.stop, crate::run::StopReason::Error(_)), "{:?}", out.stop);
        assert_eq!(cost_aware::tokens_saved("cost-ac2-error"), 0);
    }
}

#[test]
fn success_recovered_tool_reset_and_helper_isolation_preserve_accurate_savings() {
    let (dir, wire) = auto("ac3-ok");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    std::fs::write(dir.join("ok.txt"), "content").unwrap();
    let step = Arc::new(AtomicUsize::new(0));
    let step_wire = step.clone();
    wire.answers(move |b| {
        let n = step_wire.fetch_add(1, Ordering::SeqCst);
        let msg = if n == 0 {
            // One failed tool call (missing file) followed by recovery.
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "bad", "type": "function", "function": {"name": "read_file", "arguments": "{\"target_file\":\"missing.txt\"}"}}]
            })
        } else {
            json!({
                "role": "assistant",
                "content": "Recovered and finished."
            })
        };
        let body = json!({
            "model": b["model"],
            "choices": [{"message": msg}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 2},
        });
        (200, body.to_string())
    });

    let grok = Paid::default();
    let cancel = CancelToken::new();
    let conv = "cost-ac3-conv";

    // First, a turn that fails at turn cap leaves 0.
    let (cap_out, _) = run_turn_with(&grok, &dir, conv, ASK, 1, 0, auto_gate(), &cancel);
    assert_eq!(cap_out.stop, crate::run::StopReason::MaxTurns);
    assert_eq!(cost_aware::tokens_saved(conv), 0);

    // Next, a turn in the same chat that recovers from a failed tool call keeps savings.
    step.store(0, Ordering::SeqCst);
    let (ok_out, _) = run_turn_with(&grok, &dir, conv, ASK, 6, 0, auto_gate(), &cancel);
    assert_eq!(ok_out.stop, crate::run::StopReason::EndTurn);
    let parent_saved = cost_aware::tokens_saved(conv);
    assert!(parent_saved > 0, "expected positive savings after recovery");

    // A failing helper run (depth == 1) sharing the conversation id must not clear parent savings.
    let cancel_helper = CancelToken::new();
    cancel_helper.cancel();
    let (helper_out, _) = run_turn_with(
        &grok,
        &dir,
        conv,
        "helper task",
        2,
        1,
        crate::gate::Gate::phase_readonly(),
        &cancel_helper,
    );
    assert_eq!(helper_out.stop, crate::run::StopReason::Cancelled);
    assert_eq!(cost_aware::tokens_saved(conv), parent_saved);
}

#[test]
fn signed_out_router_emits_cloud_wanted_unsigned_only_when_cloud_was_wanted() {
    use crate::route::{route_mode, RouteInput, Router};

    let dir = test_dir("ac5-unsigned-signal");
    let mut reg = Registry::default();
    let local_tiers: Vec<_> = local::TIERS.iter().map(|t| local::tier_meta(t)).collect();
    let cloud_models = vec![meta("grok-4.7", 1)];
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::Local, local_tiers),
            Listing::new(SourceKind::XaiApi, cloud_models),
        ],
        &[],
        1,
    );
    reg.entitlement.credential = Credential::None;
    save_registry(&dir, &reg).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _plan = PlanForTests::set(plan(HardwareTier::Tier2));
    let _on = local::ForceOn::with(Some(Arc::new(Cold)));

    let ask_router = |class: &str, text: &str, light_chat: bool, sensitive: bool, offline: bool| {
        let input = RouteInput {
            provider: "xai",
            class,
            current_model: "grok-4.7",
            current_effort: None,
            d: if light_chat { 0.1 } else { 0.9 },
            ctx_tokens: 2_000,
            text,
            light_chat,
            local: local::LocalGate {
                enabled: true,
                tier: "local:small".into(),
                sensitive,
                cloud_grant: false,
                offline,
                ..local::LocalGate::default()
            },
            stage: if !light_chat && !sensitive && !offline {
                Some(crate::route::stages::Verdict {
                    side: crate::route::stages::Side::Frontier,
                    reason: crate::route::stages::Reason::Difficulty,
                })
            } else {
                None
            },
            ..RouteInput::default()
        };
        let picked = Router::choose(&input, &reg, &Default::default(), &Default::default(), 100);
        route_mode::reason_code(&picked.rule_ids, true)
    };

    // Eligible non-casual task that wanted cloud without sign-in emits the dedicated signal.
    assert_eq!(
        ask_router(
            "chat:default",
            "Refactor the entire payment ledger across crates",
            false,
            false,
            false
        ),
        crate::route::CLOUD_WANTED_UNSIGNED
    );

    // Non-casual PreferCloud, Contended/Throttle, and verify escalation also emit it.
    for (label, stage_reason, throttle, verify_failed) in [
        ("prefer_cloud", crate::route::stages::Reason::PreferCloud, false, false),
        ("contended", crate::route::stages::Reason::Contended, true, false),
        ("verify_escalate", crate::route::stages::Reason::Fits, false, true),
    ] {
        let mut gate = local::LocalGate {
            enabled: true,
            tier: "local:small".into(),
            local_verify_failed: verify_failed,
            ..local::LocalGate::default()
        };
        if throttle {
            gate.capacity.level = nyx_core::local_governor::Level::Throttle;
        }
        let input = RouteInput {
            provider: "xai",
            class: "chat:default",
            current_model: "grok-4.7",
            d: 0.6,
            ctx_tokens: 2_000,
            text: "refactor the parser in src/lib.rs",
            local: gate,
            stage: Some(crate::route::stages::Verdict {
                side: if verify_failed {
                    crate::route::stages::Side::Local
                } else {
                    crate::route::stages::Side::Frontier
                },
                reason: stage_reason,
            }),
            ..RouteInput::default()
        };
        let picked = Router::choose(&input, &reg, &Default::default(), &Default::default(), 100);
        assert_eq!(
            route_mode::reason_code(&picked.rule_ids, true),
            crate::route::CLOUD_WANTED_UNSIGNED,
            "case {label}: {:?}",
            picked.rule_ids
        );
    }

    // Casual chat, ordinary local task, and privacy/offline tasks do NOT emit it.
    assert_ne!(
        ask_router("chat:default", "hi there", true, false, false),
        crate::route::CLOUD_WANTED_UNSIGNED
    );
    assert_ne!(
        ask_router("chat:default", "what is rust?", false, true, false),
        crate::route::CLOUD_WANTED_UNSIGNED
    );
    assert_ne!(
        ask_router("chat:default", "refactor everything", false, false, true),
        crate::route::CLOUD_WANTED_UNSIGNED
    );
    let ordinary = RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: "grok-4.7",
        d: 0.2,
        ctx_tokens: 1_000,
        text: "rename this variable",
        local: local::LocalGate {
            enabled: true,
            tier: "local:small".into(),
            ..local::LocalGate::default()
        },
        stage: Some(crate::route::stages::Verdict {
            side: crate::route::stages::Side::Local,
            reason: crate::route::stages::Reason::Fits,
        }),
        ..RouteInput::default()
    };
    let ordinary_pick =
        Router::choose(&ordinary, &reg, &Default::default(), &Default::default(), 100);
    assert_ne!(
        route_mode::reason_code(&ordinary_pick.rule_ids, true),
        crate::route::CLOUD_WANTED_UNSIGNED
    );

    // live::decide on the same signed-out setup: hard non-casual emits, casual "hi" does not.
    let hard_dec = live::decide(
        &dir,
        &live::RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.7",
            episode: "ac5-live-hard",
            session: "ac5-live-hard",
            turn_id: Some(1),
            text: "Refactor the payment service and the ledger across every crate in the repo, migrate the database schema without downtime, and fix the race condition in the worker pool",
            ctx_tokens: 2_000,
            providers: true,
            ..live::RouteCall::default()
        },
        nyx_core::now_ms(),
    );
    assert_eq!(
        route_mode::reason_code(&hard_dec.route.rule_ids, true),
        crate::route::CLOUD_WANTED_UNSIGNED,
        "hard live::decide rules: {:?}",
        hard_dec.route.rule_ids
    );
    let casual_dec = live::decide(
        &dir,
        &live::RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.7",
            episode: "ac5-live-casual",
            session: "ac5-live-casual",
            turn_id: Some(1),
            text: "hi",
            ctx_tokens: 500,
            providers: true,
            ..live::RouteCall::default()
        },
        nyx_core::now_ms(),
    );
    assert_ne!(
        route_mode::reason_code(&casual_dec.route.rule_ids, true),
        crate::route::CLOUD_WANTED_UNSIGNED,
        "casual live::decide rules: {:?}",
        casual_dec.route.rule_ids
    );
}

