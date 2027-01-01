//! Auto keeps casual chat on this computer when a local model is installed:
//! cold or warm, whatever kind of model, however long the chat is and wherever
//! its last turn went. With none installed the turn goes online. Hard work
//! still leaves, and every casual turn that leaves says why.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use nyx_core::hardware_tier::HardwareTier;
use nyx_core::model_registry::store::{load_registry, save_registry};
use nyx_core::model_registry::{Listing, ModelMeta, Prices, SourceKind};
use serde_json::{json, Value};

use super::chat_online_first_tests::{
    non_holdout_session, setup_env, CodeSessionGuard, CountingLocalRt, HolderGuard,
};
use super::connectivity::ForceOffline;
use super::hardware_profiler::PlanForTests;
use super::live::{self, RouteCall};
use super::local::{self, ForceOn, LocalRuntime};
use super::local_sidecar::{self, SidecarHolder};
use super::route_mode::{self, RouteMode, TurnOverride};
use super::stages_tests::plan;
use super::{local_fit, Route};
use crate::client::{
    ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
};
use crate::CancelToken;

const NOW: u64 = 1_000_000;
const POKING: &str = "everyone at spacexi is just casually poking the bear...";
const HOWS_YOUR_DAY: &str = "for sure so hows your day going so far";
const HARD: &str = "Refactor the payment service and the ledger across every crate in the repo, \
    migrate the database schema without downtime, and fix the race condition in the worker pool";
const CODER: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const GENERAL: &str = "gemma-4-e2b-it-abliterated-q4_k";

/// An installed model that isn't loaded yet.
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

fn cold_device() -> ForceOn {
    ForceOn::with(Some(Arc::new(ColdRt)))
}

fn warm_device() -> ForceOn {
    ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::new(AtomicUsize::new(0)),
    })))
}

/// The on-device server is up with `model` loaded, until dropped.
struct Loaded;
impl Loaded {
    fn set(model: &str) -> Self {
        let file = nyx_core::local_setup::model_by_id(model)
            .expect("in the catalog")
            .file;
        local_sidecar::plant_model_for_test(&Path::new("/home/user/models").join(file));
        Self
    }
}
impl Drop for Loaded {
    fn drop(&mut self) {
        local_sidecar::stop_global();
    }
}

/// An ordinary chat, signed in to a paid cloud, with `models` installed.
struct Chat {
    dir: PathBuf,
    session: String,
    _guards: (crate::perm::ConfigGuard, HolderGuard, PlanForTests),
}

impl Chat {
    fn new(name: &str, models: &[&str]) -> Self {
        let dir = setup_env(name, true, false, false, None);
        let mut reg = load_registry(&dir);
        let mut rows: Vec<ModelMeta> = local::TIERS.iter().map(|t| local::tier_meta(t)).collect();
        rows.extend(models.iter().map(|id| ModelMeta {
            id: (*id).into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            prices: Prices::default(),
            ..ModelMeta::default()
        }));
        reg.apply_refresh(&[Listing::new(SourceKind::Local, rows)], &[], 2);
        save_registry(&dir, &reg).unwrap();
        super::table::rebuild(&dir, None, true, NOW);
        let guards = (
            crate::perm::ConfigGuard::set(&dir),
            HolderGuard::set(None),
            PlanForTests::set(plan(HardwareTier::Tier1)),
        );
        Self {
            session: non_holdout_session(name),
            dir,
            _guards: guards,
        }
    }

    fn say<'a>(&'a self, turn: u64, text: &'a str) -> RouteCall<'a> {
        RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.3",
            session: &self.session,
            turn_id: Some(turn),
            text,
            ctx_tokens: 900,
            providers: true,
            needs_tools: true,
            ..RouteCall::default()
        }
    }

    fn route(&self, call: &RouteCall<'_>) -> Route {
        let route = live::decide(&self.dir, call, NOW).route;
        route_mode::end_turn(&self.session);
        route
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[track_caller]
fn here(route: &Route, model: &str) {
    assert!(!route.no_route, "{:?}", route.rule_ids);
    assert_eq!(
        (route.provider.as_str(), route.model.as_str()),
        ("local", model),
        "{:?}",
        route.rule_ids
    );
}

/// The reply came from the cloud, and its footer names `reason`.
#[track_caller]
fn away(route: &Route, reason: &str) {
    assert!(!route.no_route, "{:?}", route.rule_ids);
    assert_ne!(route.provider, "local", "{:?}", route.rule_ids);
    assert_eq!(
        route_mode::reason_code(&route.rule_ids, false),
        reason,
        "{:?}",
        route.rule_ids
    );
}

/// Casual chat paused instead of leaving this computer.
#[track_caller]
fn held(route: &Route, rule: &str) {
    assert!(route.no_route, "{:?}", route.rule_ids);
    assert!(
        route.rule_ids.iter().any(|r| r == rule),
        "{:?}",
        route.rule_ids
    );
}

/// A saved chat of `turns` long exchanges that ends in `ask`.
fn long_chat(session: &str, turns: usize, ask: &str) -> ResponsesRequest {
    let say = |role: &str, text: String| InputItem::Message {
        role: role.into(),
        content: vec![ContentPart::InputText(text)],
    };
    let mut input = vec![say("system", "You are Nyx.".into())];
    for i in 0..turns {
        input.push(say("user", format!("question {i} {}", "word ".repeat(400))));
        input.push(say(
            "assistant",
            format!("answer {i} {}", "word ".repeat(400)),
        ));
    }
    input.push(say("user", ask.into()));
    ResponsesRequest {
        model: "grok-4.3".into(),
        effort: None,
        input,
        conversation_id: session.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    }
}

#[test]
fn both_reported_messages_stay_here_cold_and_warm() {
    for (i, text) in [POKING, HOWS_YOUR_DAY].into_iter().enumerate() {
        let chat = Chat::new(&format!("lf-reported-{i}"), &[GENERAL]);
        {
            let _cold = cold_device();
            let route = chat.route(&chat.say(1, text));
            here(&route, GENERAL);
            assert!(
                route.rule_ids.iter().any(|r| r == "stage3:cold_load"),
                "{:?}",
                route.rule_ids
            );
        }
        let _warm = warm_device();
        let _loaded = Loaded::set(GENERAL);
        let route = chat.route(&chat.say(2, text));
        here(&route, GENERAL);
        assert!(
            route.rule_ids.iter().any(|r| r == "stage3:fits"),
            "{:?}",
            route.rule_ids
        );
    }
}

#[test]
fn a_computer_that_was_never_profiled_still_answers_casual_chat() {
    let chat = Chat::new("lf-unprofiled", &[GENERAL]);
    drop(PlanForTests::set(plan(HardwareTier::Tier1)));
    super::hardware_profiler::forget_live_for_tests();
    assert!(super::hardware_profiler::current().is_none());
    let _cold = cold_device();
    here(&chat.route(&chat.say(1, HOWS_YOUR_DAY)), GENERAL);
}

#[test]
fn keep_local_on_a_coder_keeps_the_next_casual_turn_here_too() {
    let chat = Chat::new("lf-keep", &[CODER]);
    let sent = long_chat(&chat.session, 40, POKING);
    let tokens = crate::compact::estimate_input_tokens(&sent.input);
    assert!(tokens > 16_000, "{tokens}");
    let long = |turn, text| RouteCall {
        ctx_tokens: tokens,
        request: Some(&sent),
        ..chat.say(turn, text)
    };
    let _warm = warm_device();
    {
        // Code has the model, so this turn went to the cloud.
        let _code = CodeSessionGuard::set("lf-keep-code");
        local_sidecar::set_holder(SidecarHolder::Code);
        held(&chat.route(&long(1, POKING)), "chat:code_holds_local");
        local_sidecar::clear_holder();
    }
    route_mode::note_override(&chat.dir, &chat.session, TurnOverride::KeepLocal).unwrap();
    assert_eq!(live::session_model(&chat.session), None);

    let _loaded = Loaded::set(CODER);
    here(&chat.route(&long(2, POKING)), CODER);
    here(&chat.route(&long(3, HOWS_YOUR_DAY)), CODER);
}

#[test]
fn keep_local_drops_a_frontier_retry_that_never_ran() {
    let chat = Chat::new("lf-keep-retry", &[GENERAL]);
    let _warm = warm_device();
    let _loaded = Loaded::set(GENERAL);
    route_mode::note_override(&chat.dir, &chat.session, TurnOverride::RetryFrontier).unwrap();
    route_mode::note_override(&chat.dir, &chat.session, TurnOverride::KeepLocal).unwrap();
    for turn in 1..3 {
        let _turn = super::escalate::TurnScope::begin(&chat.session);
        here(&chat.route(&chat.say(turn, HOWS_YOUR_DAY)), GENERAL);
    }
}

#[test]
fn a_long_history_is_judged_by_its_trimmed_size_and_stays_as_it_was() {
    let chat = Chat::new("lf-trim", &[GENERAL]);
    let sent = long_chat(&chat.session, 60, HOWS_YOUR_DAY);
    let before = sent.clone();
    let tokens = crate::compact::estimate_input_tokens(&sent.input);
    // Far past Tier 1's 32,768-token ceiling.
    assert!(tokens > 60_000, "{tokens}");
    let _cold = cold_device();
    let call = RouteCall {
        ctx_tokens: tokens,
        request: Some(&sent),
        ..chat.say(1, HOWS_YOUR_DAY)
    };
    here(&chat.route(&call), GENERAL);
    assert_eq!(sent, before);
    // Asking twice cuts nothing for later: a real fit still starts clean.
    assert!(local_fit::would_fit(&sent, 8_192));
    let (roomy, done) = local_fit::fit(&sent, 262_144, false, false);
    assert_eq!(done.turns_dropped, 0);
    assert_eq!(roomy.input.len(), 122);
}

#[test]
fn an_ask_that_needs_more_than_the_window_stays_on_this_computer() {
    let chat = Chat::new("lf-needs-all", &[GENERAL]);
    let _cold = cold_device();
    for (turn, ask) in [
        (1, "summarize this whole chat for me".to_string()),
        (
            2,
            format!("what do you think of this? {}", "la ".repeat(60_000)),
        ),
    ] {
        let sent = long_chat(&chat.session, 60, &ask);
        let call = RouteCall {
            ctx_tokens: crate::compact::estimate_input_tokens(&sent.input),
            request: Some(&sent),
            ..chat.say(turn, &ask)
        };
        here(&chat.route(&call), GENERAL);
    }
}

#[test]
fn any_installed_model_takes_casual_chat() {
    let coder = Chat::new("lf-only-coder", &[CODER]);
    {
        let _cold = cold_device();
        here(&coder.route(&coder.say(1, HOWS_YOUR_DAY)), CODER);
    }
    drop(coder);

    let both = Chat::new("lf-both", &[CODER, GENERAL]);
    {
        let _cold = cold_device();
        here(&both.route(&both.say(1, HOWS_YOUR_DAY)), GENERAL);
    }
    // Card 2 residency: turn 1 seeded GENERAL as the resident. A warm coder
    // loaded beside it must not steal the casual turn — episode:keep holds.
    let _warm = warm_device();
    let _loaded = Loaded::set(CODER);
    let kept = both.route(&both.say(2, HOWS_YOUR_DAY));
    here(&kept, GENERAL);
    assert!(
        kept.rule_ids.iter().any(|r| r == "episode:keep"),
        "Card 2: resident GENERAL must stay via episode:keep, got {:?}",
        kept.rule_ids
    );
}

#[test]
fn with_no_local_model_the_footer_says_so() {
    let chat = Chat::new("lf-none", &[]);
    let _off = ForceOn::with(None);
    away(
        &chat.route(&chat.say(1, HOWS_YOUR_DAY)),
        "local:none_installed",
    );
}

/// A client that must not be asked: the turn has nowhere to go.
struct Nowhere;

impl ModelClient for Nowhere {
    fn stream(
        &self,
        _req: &ResponsesRequest,
        _cancel: &CancelToken,
        _on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        panic!("no model should be asked");
    }
}

fn casual_ask(session: &str) -> ResponsesRequest {
    ResponsesRequest {
        model: "grok-4.3".into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(HOWS_YOUR_DAY.into())],
        }],
        conversation_id: session.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    }
}

fn no_local_casual_call<'a>(session: &'a str) -> RouteCall<'a> {
    RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        session,
        turn_id: Some(1),
        text: HOWS_YOUR_DAY,
        ctx_tokens: 900,
        providers: true,
        needs_tools: true,
        ..RouteCall::default()
    }
}

fn assert_no_local_stream_fails_without_asking_for_a_local_model(session: &str) {
    let streamed = live::stream_routed(
        &Nowhere,
        &casual_ask(session),
        &CancelToken::new(),
        &mut |_| {},
        "chat:default",
    );
    let err = streamed.expect_err("no local model and no online route");
    let text = err.to_string();
    assert_eq!(text, local::NO_RUNTIME_MSG);
    assert!(!text.contains("needs a local model"), "{text}");
}

#[test]
fn casual_chat_with_no_local_and_no_online_fails_without_asking_for_a_local_model() {
    // Offline, and nothing installed to answer here.
    let dir = setup_env("lf-none-offline", true, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _off = ForceOn::with(None);
    let _offline = ForceOffline::on();
    super::connectivity::sync_from_core();
    let session = non_holdout_session("lf-none-offline");
    let decision = live::decide(&dir, &no_local_casual_call(&session), NOW);
    assert_eq!(decision.route.provider, "local");
    assert!(!decision
        .route
        .rule_ids
        .iter()
        .any(|r| r == live::CASUAL_NEEDS_LOCAL));
    assert_no_local_stream_fails_without_asking_for_a_local_model(&session);
    let _ = std::fs::remove_dir_all(dir);
    drop(_offline);
    super::connectivity::set_state(super::connectivity::NetState::Online);

    // Online, but no sign-in, no key, and no local model.
    let _online = nyx_core::offline::force_for_thread(false);
    super::connectivity::set_state(super::connectivity::NetState::Online);
    let dir = setup_env("lf-none-unsigned", false, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _off = ForceOn::with(None);
    let session = non_holdout_session("lf-none-unsigned");
    let decision = live::decide(&dir, &no_local_casual_call(&session), NOW);
    assert!(
        decision.route.rule_ids.iter().any(|r| r == "local:no_keys"),
        "{:?}",
        decision.route.rule_ids
    );
    assert!(!decision
        .route
        .rule_ids
        .iter()
        .any(|r| r == live::CASUAL_NEEDS_LOCAL));
    assert_no_local_stream_fails_without_asking_for_a_local_model(&session);
    let _ = std::fs::remove_dir_all(dir);
}

/// Counts replies from the loaded on-device model.
struct CoderRt(Arc<AtomicUsize>);
impl LocalRuntime for CoderRt {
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
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        d("fn add() {}");
        Ok("fn add() {}".into())
    }
}

/// `Nowhere` panics on any online call, so a reply proves none was made.
#[test]
fn offline_a_code_turn_is_answered_by_the_installed_coder_with_no_online_call() {
    const CODER_30B: &str = "qwen3-coder-30b-a3b-instruct-q4_k_m";
    let chat = Chat::new("lf-offline-coder", &[GENERAL, CODER_30B]);
    let _offline = ForceOffline::on();
    let _refuse = nyx_core::offline::force_for_thread(true);
    super::connectivity::sync_from_core();
    let replies = Arc::new(AtomicUsize::new(0));
    let _device = ForceOn::with(Some(Arc::new(CoderRt(replies.clone()))));
    let _loaded = Loaded::set(CODER_30B);
    let ask = "write a rust function that adds two numbers";
    let mut req = casual_ask(&chat.session);
    req.input = vec![InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(ask.into())],
    }];
    let route = chat.route(&RouteCall {
        class: "code:edit-small",
        ..chat.say(1, ask)
    });
    assert_eq!(route.provider, "local", "{:?}", route.rule_ids);
    assert_eq!(route.model, CODER_30B, "{:?}", route.rule_ids);
    let out = live::stream_routed(
        &Nowhere,
        &req,
        &CancelToken::new(),
        &mut |_| {},
        "code:edit-small",
    )
    .expect("answered here");
    assert_eq!(out.text, "fn add() {}");
    assert_eq!(replies.load(std::sync::atomic::Ordering::SeqCst), 1);
}

struct GovReset;
impl Drop for GovReset {
    fn drop(&mut self) {
        super::local_gov::reset_for_test();
    }
}

#[test]
fn casual_chat_pauses_when_an_installed_model_is_unloaded_for_a_game() {
    use nyx_core::local_governor::Level;
    let chat = Chat::new("lf-unload", &[GENERAL]);
    let _cold = cold_device();
    let _lock = super::local_gov::test_lock();
    let _reset = GovReset;
    super::local_gov::reset_for_test();
    super::local_gov::apply(Level::Unload, "a game is running");
    let _game = super::gaming::ForceGamingGuard::set(Some(true));
    let decision = live::decide(&chat.dir, &chat.say(1, HOWS_YOUR_DAY), NOW);
    assert!(decision.paused(), "{:?}", decision.route.rule_ids);
    assert!(
        decision.route.rule_ids.iter().any(|r| r == "local:paused"),
        "{:?}",
        decision.route.rule_ids
    );
    assert!(
        !decision
            .route
            .rule_ids
            .iter()
            .any(|r| r == live::CASUAL_NEEDS_LOCAL),
        "{:?}",
        decision.route.rule_ids
    );
    assert_eq!(decision.pause_text(), local::LOCAL_PAUSED_MSG);
    let streamed = live::stream_routed(
        &Nowhere,
        &casual_ask(&chat.session),
        &CancelToken::new(),
        &mut |_| {},
        "chat:default",
    );
    let err = streamed.expect_err("paused local model must not go online");
    let text = err.to_string();
    assert_eq!(text, local::LOCAL_PAUSED_MSG);
    assert!(!text.contains("needs a local model"), "{text}");
}

#[test]
fn a_casual_turn_after_a_cloud_turn_comes_back_at_any_length() {
    for tokens in [2_000, 15_999, 16_000, 40_000] {
        let chat = Chat::new(&format!("lf-back-{tokens}"), &[GENERAL]);
        let _cold = cold_device();
        // Each exchange of `long_chat` is about 1,000 tokens.
        let sent = long_chat(&chat.session, tokens as usize / 1_000, HOWS_YOUR_DAY);
        let at = |turn, text| RouteCall {
            ctx_tokens: tokens,
            request: Some(&sent),
            ..chat.say(turn, text)
        };
        let first = chat.route(&at(1, HARD));
        assert_eq!(first.provider, "xai", "{tokens}: {:?}", first.rule_ids);
        assert!(live::session_model(&chat.session).is_some());
        here(&chat.route(&at(2, HOWS_YOUR_DAY)), GENERAL);
        let again = chat.route(&at(3, HARD));
        assert_eq!(again.provider, "xai", "{tokens}: {:?}", again.rule_ids);
        here(&chat.route(&at(4, POKING)), GENERAL);
    }
}

/// An everyday cloud model is pinned to a long chat where a flagship isn't.
#[test]
fn a_long_chat_leaves_the_everyday_cloud_model_it_was_on() {
    for warm in [false, true] {
        let chat = Chat::new(&format!("lf-pin-{warm}"), &[GENERAL]);
        let sent = long_chat(&chat.session, 40, HOWS_YOUR_DAY);
        live::keep_session_model(&chat.session, 1, "grok-4.3");
        let _device = if warm { warm_device() } else { cold_device() };
        let _loaded = warm.then(|| Loaded::set(GENERAL));
        let call = RouteCall {
            ctx_tokens: 40_000,
            request: Some(&sent),
            ..chat.say(2, HOWS_YOUR_DAY)
        };
        here(&chat.route(&call), GENERAL);
    }
}

#[test]
fn a_question_about_what_was_said_before_needs_the_untrimmed_chat() {
    let chat = Chat::new("lf-look-back", &[GENERAL]);
    let _cold = cold_device();
    let ask = "what did I say at the start of this conversation?";
    let route = |turns, turn| {
        let sent = long_chat(&chat.session, turns, ask);
        chat.route(&RouteCall {
            ctx_tokens: crate::compact::estimate_input_tokens(&sent.input),
            request: Some(&sent),
            ..chat.say(turn, ask)
        })
    };
    // Look-back asks need the whole chat (`needs_whole_chat`), but casual
    // chat still stays on this computer even when the untrimmed window is
    // long — length never sends a casual turn to the cloud.
    here(&route(2, 1), GENERAL);
    here(&route(60, 2), GENERAL);
}

#[test]
fn small_talk_never_asks_for_the_whole_chat() {
    for text in [
        POKING,
        HOWS_YOUR_DAY,
        "earlier today I went for a run",
        "tell me a joke",
    ] {
        assert!(!super::ask::needs_whole_chat(text), "{text}");
    }
    for text in [
        "What did I say at the start of this conversation?",
        "what did we decide about the name",
        "recap our chat",
    ] {
        assert!(super::ask::needs_whole_chat(text), "{text}");
    }
}

#[test]
fn a_coder_pinned_in_settings_may_chat() {
    let dir = crate::harness::test_dir("lf-pinned-coder");
    let requested = GENERAL;
    assert!(super::local_swap::chat_avoids_coders(&dir, requested));
    std::fs::write(
        dir.join("local_ai.json"),
        json!({ "preferredModel": CODER }).to_string(),
    )
    .unwrap();
    assert!(!super::local_swap::chat_avoids_coders(&dir, requested));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_pinned_model_is_the_one_planned() {
    let dir = std::env::temp_dir().join(format!("grokhub-lf-forced-{}", std::process::id()));
    let forced = dir.join("mine.gguf");
    let listed = dir.join("listed.gguf");
    assert_eq!(
        super::cold_start::file_to_start(true, forced.clone(), Some(listed.clone())),
        forced
    );
    assert_eq!(
        super::cold_start::file_to_start(false, forced.clone(), Some(listed.clone())),
        listed
    );
    assert_eq!(
        super::cold_start::file_to_start(false, forced.clone(), None),
        forced
    );
}

#[test]
fn earlier_pictures_and_tool_output_do_not_send_a_text_turn_away() {
    let chat = Chat::new("lf-old-media", &[GENERAL]);
    let _cold = cold_device();
    let mut sent = long_chat(&chat.session, 2, HOWS_YOUR_DAY);
    sent.input.splice(
        1..1,
        [
            InputItem::Message {
                role: "user".into(),
                content: vec![
                    ContentPart::InputText("what is in these?".into()),
                    ContentPart::InputImage("data:image/png;base64,AAAA".into()),
                    ContentPart::InputImage("data:image/png;base64,AAAA".into()),
                    ContentPart::InputImage("data:image/png;base64,AAAA".into()),
                ],
            },
            InputItem::FunctionCallOutput {
                call_id: "c1".into(),
                output: "log line\n".repeat(30_000),
            },
        ],
    );
    let (text, picture) = live::last_user_text(&sent.input);
    assert_eq!((text.as_str(), picture), (HOWS_YOUR_DAY, false));
    let call = RouteCall {
        ctx_tokens: crate::compact::estimate_input_tokens(&sent.input),
        needs_image: picture,
        request: Some(&sent),
        ..chat.say(1, HOWS_YOUR_DAY)
    };
    here(&chat.route(&call), GENERAL);
}

#[test]
fn hard_work_still_leaves_and_always_local_never_does() {
    let chat = Chat::new("lf-hard", &[GENERAL]);
    let _warm = warm_device();
    let _loaded = Loaded::set(GENERAL);
    let hard = chat.route(&chat.say(1, HARD));
    assert_eq!(hard.provider, "xai", "{:?}", hard.rule_ids);

    route_mode::save(&chat.dir, RouteMode::AlwaysLocal).unwrap();
    for (turn, text) in [(2, HARD), (3, HOWS_YOUR_DAY)] {
        here(&chat.route(&chat.say(turn, text)), GENERAL);
    }
    route_mode::save(&chat.dir, RouteMode::Auto).unwrap();
    let private = RouteCall {
        sensitive: true,
        ..chat.say(4, HARD)
    };
    here(&chat.route(&private), GENERAL);
}

#[test]
fn always_local_starts_a_coder_when_it_is_the_only_model() {
    let chat = Chat::new("lf-always-coder", &[CODER]);
    let _cold = cold_device();
    route_mode::save(&chat.dir, RouteMode::AlwaysLocal).unwrap();
    here(&chat.route(&chat.say(1, HOWS_YOUR_DAY)), CODER);
}

/// Router-wide session affinity: coding turns keep the same model absent a
/// warrant (failure, user pick, hardware, task-class change).
#[test]
fn coding_session_stays_on_one_local_model_across_turns() {
    let chat = Chat::new("lf-code-sticky", &[CODER]);
    let _warm = warm_device();
    let _loaded = Loaded::set(CODER);
    route_mode::save(&chat.dir, RouteMode::AlwaysLocal).unwrap();
    const CODE: &str = "fix the off-by-one in parse_args and add a unit test";
    let first = chat.route(&chat.say(1, CODE));
    here(&first, CODER);
    let pinned = live::session_model(&chat.session).map(|(m, _)| m);
    assert_eq!(pinned.as_deref(), Some(CODER));
    for turn in 2..=5 {
        let r = chat.route(&chat.say(turn, CODE));
        here(&r, CODER);
        assert_eq!(
            live::session_model(&chat.session).map(|(m, _)| m).as_deref(),
            Some(CODER),
            "turn {turn} must keep coding sticky"
        );
        // No sticky switch reason on a keep.
        assert!(
            !r.rule_ids
                .iter()
                .any(|id| id.starts_with("sticky:switch:")),
            "turn {turn} must not log a swap: {:?}",
            r.rule_ids
        );
    }
    assert!(live::session_dwell(&chat.session) >= 2);
}

#[test]
fn session_dwell_resets_only_when_the_model_changes() {
    let key = "lf-dwell-reset";
    live::keep_session_model_kind(key, 1, "gemma-4-e2b", Some("chat"));
    assert_eq!(live::session_dwell(key), 1);
    live::keep_session_model_kind(key, 2, "gemma-4-e2b", Some("chat"));
    assert_eq!(live::session_dwell(key), 2);
    live::keep_session_model_kind(key, 3, "qwen-coder", Some("code_small"));
    assert_eq!(live::session_dwell(key), 1);
    assert_eq!(
        live::session_model(key),
        Some(("qwen-coder".into(), 3))
    );
}

#[test]
fn retry_on_frontier_still_leaves_a_coding_sticky_session() {
    // Casual chat intentionally stays local even on Retry (stages::decide).
    // Coding sticky must still honor Retry on Frontier as a user warrant.
    let chat = Chat::new("lf-retry-frontier-sticky", &[CODER]);
    let _warm = warm_device();
    let _loaded = Loaded::set(CODER);
    route_mode::save(&chat.dir, RouteMode::AlwaysLocal).unwrap();
    const CODE: &str = "refactor parse_args and add a failing unit test for the off-by-one";
    here(&chat.route(&chat.say(1, CODE)), CODER);
    assert_eq!(
        live::session_model(&chat.session).map(|(m, _)| m).as_deref(),
        Some(CODER)
    );
    route_mode::save(&chat.dir, RouteMode::Auto).unwrap();
    route_mode::note_override(&chat.dir, &chat.session, TurnOverride::RetryFrontier).unwrap();
    let retried = chat.route(&chat.say(2, CODE));
    assert_eq!(
        retried.provider, "xai",
        "Retry on Frontier must leave coding sticky for the cloud: {:?}",
        retried.rule_ids
    );
    assert!(
        retried
            .rule_ids
            .iter()
            .any(|id| id.contains("retry_frontier") || id.starts_with("sticky:switch:user_pick")),
        "expected retry/user-pick reason: {:?}",
        retried.rule_ids
    );
}

#[test]
fn ac1_live_decide_and_choose_keep_resident_local_on_casual() {
    // F4: residency → episode_model must keep the resident id specifically.
    // Seed residency on the heavier chat model; with session cleared and no
    // sidecar, warm/cold choose picks light GENERAL. Only the residency
    // episode pin keeps RESIDENT. Must fail if residency→episode_model
    // (including is_local_model catalog ids) is reverted.
    use super::sticky::{
        self, clear_all_residency, evaluate_residency, ResidencyInput, ResidencyLane,
    };

    const RESIDENT: &str = "gemma-4-e4b-it-abliterated-q4_k";
    let chat = Chat::new("ac1-residency-keep", &[GENERAL, RESIDENT]);
    clear_all_residency();
    live::clear_session_models_for_test();
    let _warm = warm_device();
    let key = chat.session.as_str();

    let seeded = evaluate_residency(ResidencyInput {
        conversation_id: key,
        now_ms: NOW,
        resident_model: Some(RESIDENT),
        proposed_model: Some(RESIDENT),
        lane: ResidencyLane::Casual,
        structural: false,
        keyword_only_shift: false,
        real_failure: false,
        context_overflow: false,
        hardware_contention: false,
        user_pick: false,
        loaded_fits_casual: true,
        vision_required: false,
        complex_task: false,
        coding_intent: false,
    });
    assert_eq!(seeded.target_model, RESIDENT);
    assert!(seeded.keep_loaded);
    assert_eq!(
        sticky::residency(key).map(|r| r.model_id),
        Some(RESIDENT.into())
    );

    // No session sticky, no loaded sidecar → cold-start would pick GENERAL.
    live::clear_session_models_for_test();
    assert!(live::session_model(key).is_none());
    local_sidecar::stop_global();
    assert!(local_sidecar::loaded().is_none());

    let d2 = live::decide(&chat.dir, &chat.say(2, POKING), NOW + 1_000);
    here(&d2.route, RESIDENT);
    assert!(
        d2.route.rule_ids.iter().any(|r| r == "episode:keep"),
        "F4: expected episode:keep from residency pin, got {:?}",
        d2.route.rule_ids
    );
    assert_ne!(
        d2.route.model.as_str(),
        GENERAL,
        "F4: residency episode pin must keep RESIDENT over cold-start GENERAL"
    );
    let last2 = sticky::last_decision(key).expect("keep decision");
    assert!(last2.keep_loaded);
    assert_eq!(last2.target_model, RESIDENT);
    assert!(
        d2.route
            .rule_ids
            .iter()
            .any(|r| r == "episode:keep" || r.starts_with("pin:") || r.contains("local")),
        "F4: residency must pin episode / local route, got {:?}",
        d2.route.rule_ids
    );
}

#[test]
fn ac2_start_light_warm_reused_via_live_decide_without_residency_lock() {
    // F5: StartLight warm reuse through live::decide / chat_may_use_warm.
    // No residency lock, no session pin, warm model is NOT the resident.
    // Plant WARM as StandIn::StartLight. With StartLight in chat_may_use_warm
    // the stage is Fits (warm reuse, no reload). If StartLight is stripped,
    // the same turn falls to ColdLoad — even when the cold pick happens to
    // keep the same model id — so stage3:fits uniquely proves the warm path.
    use super::sticky::{self, clear_all_residency};

    const WARM: &str = "gemma-4-e4b-it-abliterated-q4_k";
    let chat = Chat::new("ac2-startlight-warm", &[GENERAL, WARM]);
    clear_all_residency();
    live::clear_session_models_for_test();
    let _warm = warm_device();
    let file = nyx_core::local_setup::model_by_id(WARM)
        .expect("catalog")
        .file;
    local_sidecar::plant_model_for_test_with_stand_in(
        &Path::new("/home/user/models").join(file),
        Some(super::local_swap::StandIn::StartLight),
    );
    assert_eq!(
        local_sidecar::loaded().and_then(|l| l.stand_in),
        Some(super::local_swap::StandIn::StartLight)
    );
    assert!(
        sticky::residency(chat.session.as_str()).is_none(),
        "F5: lock must not be armed"
    );

    let d = live::decide(&chat.dir, &chat.say(1, HOWS_YOUR_DAY), NOW);
    here(&d.route, WARM);
    assert!(
        d.route.rule_ids.iter().any(|r| r == "stage3:fits"),
        "F5: StartLight warm reuse must stage Fits (no reload), got {:?}",
        d.route.rule_ids
    );
    assert!(
        !d.route.rule_ids.iter().any(|r| r == "stage3:cold_load"),
        "F5: must not ColdLoad when StartLight counts as warm: {:?}",
        d.route.rule_ids
    );
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "route:light_chat_local" || r.contains("local")),
        "F5: StartLight warm must stay local via chat_may_use_warm: {:?}",
        d.route.rule_ids
    );
    local_sidecar::stop_global();
}

#[test]
fn ac9_casual_stays_local_with_online_detection_cached() {
    let chat = Chat::new("ac9-online-cached", &[GENERAL]);
    let _warm = warm_device();
    let _loaded = Loaded::set(GENERAL);
    // Online detection already cached (not Unknown / not forcing a fresh probe).
    super::connectivity::set_state(super::connectivity::NetState::Online);
    let _online = nyx_core::offline::force_for_thread(false);
    let route = chat.route(&chat.say(1, HOWS_YOUR_DAY));
    here(&route, GENERAL);
    assert!(
        route.provider == "local",
        "AC-9: casual stays local while online is cached: {:?}",
        route.rule_ids
    );
}
