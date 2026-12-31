use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use nyx_core::model_registry::free_budget;
use nyx_core::model_registry::quota::OpenRouterState;
use nyx_core::model_registry::store::{load_quota, save_quota, save_registry};
use nyx_core::model_registry::{Listing, ModelMeta, Prices, SourceKind};
use serde_json::json;

use super::openrouter::{connect, select, KeyFrom, Selection};
use super::*;
use crate::client::{ModelClient, StreamEvent, TurnOutput};
use crate::harness::test_dir;
use crate::route::free_gate::clock::{self, FakeClock};
use crate::route::policy::CLASS_TABLE;
use crate::route::providers::{HttpReply, MemoryVault, ProviderTransport};
use crate::route::{live, ModelCall};
use crate::CancelToken;

#[path = "cost_aware_live_tests.rs"]
mod cost_lane;
#[path = "free_requests_tests.rs"]
mod free_requests;

const KEY: &str = "sk-abcdefghijklmnopqrstuv";
const GLM: &str = "z-ai/glm-5.3:free";
const FLINT: &str = "recursive/flint-v1.1:free";
const GEMMA_31: &str = "google/gemma-4-31b-it:free";
const GEMMA_26: &str = "google/gemma-4-26b-a4b-it:free";
const PARTICLE: &str = "particle-ai/particle-1:free";
const INTELLECT: &str = "prime-intellect/intellect-4:free";
const NEMOTRON: &str = "nvidia/nemotron-3.5-lightning:free";
const ROUTER: &str = "openrouter/free";
const PAID: &str = "vendor/reasoner";
const CHAT: &str = "https://openrouter.ai/api/v1/chat/completions";

const FULL: &str = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"provider_name":"SomeHost","raw":"busy"}}}"#;
const DAY_SPENT: &str =
    r#"{"error":{"message":"Rate limit exceeded: free-models-per-day","code":429}}"#;

/// What OpenRouter answers a request body with.
type Answer = Box<dyn Fn(&Value) -> (u16, String) + Send>;

/// OpenRouter, faked: `answer` decides each chat reply from its body.
struct Wire {
    answer: Mutex<Answer>,
    training_disabled: Mutex<Value>,
    sent: Mutex<Vec<Value>>,
    lists: AtomicUsize,
    /// Held up at the list until told, when set.
    gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    list_status: Mutex<u16>,
    /// Sent as is to a streamed request, when set.
    stream: Mutex<Option<String>>,
}

impl Wire {
    fn answers(&self, f: impl Fn(&Value) -> (u16, String) + Send + 'static) {
        *self.answer.lock().unwrap() = Box::new(f);
    }
    fn sent(&self) -> Vec<Value> {
        self.sent.lock().unwrap().clone()
    }
    /// The first model of each chat request, in order.
    fn asked(&self) -> Vec<String> {
        self.sent()
            .iter()
            .map(|b| b["model"].as_str().unwrap().to_string())
            .collect()
    }
}

fn ok(model: &str) -> (u16, String) {
    let body = json!({
        "model": model,
        "choices": [{"message": {"role": "assistant", "content": "hello for free"}}],
        "usage": {"prompt_tokens": 9, "completion_tokens": 3, "cost": 0},
    });
    (200, body.to_string())
}

fn error(status: u16) -> (u16, String) {
    let body = json!({"error": {"message": "Provider returned error", "code": status}});
    (status, body.to_string())
}

fn reply(status: u16, body: String) -> Result<HttpReply, String> {
    Ok(HttpReply {
        status,
        body,
        headers: Vec::new(),
    })
}

impl ProviderTransport for Wire {
    fn get(&self, url: &str, _: &[(String, String)]) -> Result<HttpReply, String> {
        let path = url.strip_prefix("https://openrouter.ai/api/v1").unwrap();
        if path == "/key" {
            let training = self.training_disabled.lock().unwrap().clone();
            let body = json!({"data": {
                "is_free_tier": true, "limit": null, "limit_remaining": null,
                "free_model_daily_requests": {"used": 0, "limit": 50, "remaining": 50},
                "data_policy": {"free_model_training_disabled": training, "paid_model_training_disabled": true},
            }});
            return reply(200, body.to_string());
        }
        if path == "/models" {
            self.lists.fetch_add(1, Ordering::SeqCst);
            if let Some((here, go)) = &*self.gate.lock().unwrap() {
                here.send(()).unwrap();
                go.recv().unwrap();
            }
            let status = *self.list_status.lock().unwrap();
            let row = |id: &str, input: &[&str]| {
                json!({
                    "id": id, "name": format!("Maker: {} (free)", &id[id.find('/').unwrap() + 1..]), "context_length": 262_144,
                    "architecture": {"input_modalities": input, "output_modalities": ["text"]},
                    "pricing": {"prompt": "0", "completion": "0"},
                    "supported_parameters": ["tools", "structured_outputs", "max_tokens", "temperature", "reasoning"],
                })
            };
            let mut rows: Vec<Value> = [GLM, FLINT, PARTICLE, INTELLECT, NEMOTRON]
                .iter()
                .map(|id| row(id, &["text"]))
                .collect();
            rows.extend([GEMMA_31, GEMMA_26, ROUTER].map(|id| row(id, &["text", "image"])));
            return reply(status, json!({ "data": rows }).to_string());
        }
        let id = path
            .strip_prefix("/models/")
            .and_then(|p| p.strip_suffix("/endpoints"))
            .unwrap();
        let endpoint = json!({
            "model_id": id, "status": 0, "uptime_last_30m": 99.0,
            "pricing": {"prompt": "0", "completion": "0"},
        });
        reply(200, json!({"data": {"endpoints": [endpoint]}}).to_string())
    }

    fn post(&self, url: &str, _: &[(String, String)], body: &str) -> Result<HttpReply, String> {
        assert_eq!(url, CHAT);
        let body: Value = serde_json::from_str(body).unwrap();
        self.sent.lock().unwrap().push(body.clone());
        if let Some(raw) = &*self.stream.lock().unwrap() {
            return reply(200, raw.clone());
        }
        let (status, text) = (self.answer.lock().unwrap())(&body);
        let raw = text.starts_with("data:") || text.starts_with(r#"{"error""#);
        if status == 200 && body["stream"] == true && !raw {
            let v: Value = serde_json::from_str(&text).unwrap();
            let chunk = json!({"model": v["model"], "choices": [{"delta": v["choices"][0]["message"], "finish_reason": v["choices"][0]["finish_reason"]}], "usage": v["usage"]});
            return reply(200, format!("data: {chunk}\n\ndata: [DONE]\n\n"));
        }
        reply(status, text)
    }
}

/// Grok, signed in: it must never hear from a turn in free mode.
#[derive(Default)]
struct Grok(AtomicUsize);

impl ModelClient for Grok {
    fn stream(
        &self,
        _: &ResponsesRequest,
        _: &CancelToken,
        _: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(TurnOutput {
            text: "paid".into(),
            ..TurnOutput::default()
        })
    }
}

fn meta(id: &str, price: u64) -> ModelMeta {
    let mut m = ModelMeta {
        id: id.into(),
        context_length: Some(262_144),
        tool_calling: Some(true),
        prices: Prices {
            prompt: Some(price),
            completion: Some(price),
            ..Prices::default()
        },
        ..ModelMeta::default()
    };
    if id.starts_with("grok") {
        m.input_modalities = Some(vec!["text".into(), "image".into()]);
    }
    m
}

/// OpenRouter connected and set to free models, next to a signed-in Grok and
/// a paid OpenRouter model.
fn setup(label: &str, training_disabled: Value) -> (PathBuf, Arc<Wire>) {
    let dir = test_dir(&format!("free-roster-{label}"));
    providers::use_vault_for(&dir, Arc::new(MemoryVault::default()));
    let wire = Arc::new(Wire {
        answer: Mutex::new(Box::new(|b| ok(b["model"].as_str().unwrap()))),
        training_disabled: Mutex::new(training_disabled),
        sent: Mutex::default(),
        lists: AtomicUsize::new(0),
        gate: Mutex::default(),
        list_status: Mutex::new(200),
        stream: Mutex::default(),
    });
    providers::use_transport_for(&dir, wire.clone());
    let now = nyx_core::now_ms();
    connect(&dir, KEY, KeyFrom::SignIn, false, &|| false, now).unwrap();
    refresh(&dir, now).unwrap();
    let mut reg = Registry::default();
    let provider = [GLM, FLINT, GEMMA_31, GEMMA_26, ROUTER]
        .iter()
        .map(|id| meta(&format!("openrouter/{id}"), 0))
        .chain([meta(&format!("openrouter/{PAID}"), 50_000)])
        .collect();
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![meta("grok-4.7", 350_000)]),
            Listing::new(SourceKind::OpenAiCompatible, provider),
        ],
        &[],
        1,
    );
    save_registry(&dir, &reg).unwrap();
    (dir, wire)
}

fn said(text: &str) -> InputItem {
    InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(text.into())],
    }
}

fn request(session: &str, input: Vec<InputItem>) -> ResponsesRequest {
    ResponsesRequest {
        text_format: None,
        model: "grok-4.7".into(),
        effort: None,
        input,
        conversation_id: session.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    }
}

fn say(client: &dyn ModelClient, session: &str, text: &str) -> Result<TurnOutput, ClientError> {
    live::stream_routed(
        client,
        &request(session, vec![said(text)]),
        &CancelToken::new(),
        &mut |_| {},
        "chat:default",
    )
}

fn all_free(sent: &[Value]) {
    assert!(!sent.is_empty());
    for body in sent {
        assert!(costs_nothing(CHAT, body), "{body}");
    }
}

// ---- Reading the list ---------------------------------------------------------

#[test]
fn two_refreshes_at_once_read_the_list_once() {
    let (dir, wire) = setup("coalesce", json!(true));
    let before = wire.lists.load(Ordering::SeqCst);
    let (here, arrived) = mpsc::channel();
    let (release, go) = mpsc::channel();
    *wire.gate.lock().unwrap() = Some((here, go));
    let now = nyx_core::now_ms();
    std::thread::scope(|s| {
        let first = s.spawn(|| refresh(&dir, now));
        arrived.recv().unwrap();
        let second = s.spawn(|| refresh(&dir, now));
        std::thread::sleep(Duration::from_millis(150));
        release.send(()).unwrap();
        // A second read would wait here for a release of its own.
        drop(release);
        assert_eq!(first.join().unwrap(), Ok(()));
        assert_eq!(second.join().unwrap(), Ok(()));
    });
    assert_eq!(wire.lists.load(Ordering::SeqCst), before + 1);
    assert_eq!(wire.sent().len(), 0, "no model was asked for an answer");
}

#[test]
fn a_failed_refresh_keeps_the_list_and_waits_before_it_tries_again() {
    let (dir, wire) = setup("failed", json!(true));
    let saved = roster::load(&dir);
    let later = saved.fetched_ms + 4 * 60 * 60 * 1000;
    let count = || wire.lists.load(Ordering::SeqCst);
    let start = count();
    refresh_if_due(&dir, false, later - 1);
    assert_eq!(count(), start, "under four hours old");
    *wire.list_status.lock().unwrap() = 502;
    refresh_if_due(&dir, false, later);
    refresh_if_due(&dir, false, later + 60_000);
    assert_eq!(count(), start + 1);
    assert_eq!(roster::load(&dir), saved);
    *wire.list_status.lock().unwrap() = 200;
    refresh_if_due(&dir, false, later + 5 * 60_000);
    assert_eq!(count(), start + 2);
    assert_eq!(roster::load(&dir).fetched_ms, later + 5 * 60_000);
}

// ---- The order ----------------------------------------------------------------

#[test]
fn a_turn_starts_on_the_first_free_model_and_names_the_next_ones() {
    let (dir, wire) = setup("first", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    let out = say(&grok, "first-1", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(out.text, "hello for free");
    let sent = wire.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], GLM);
    assert_eq!(sent[0]["models"], json!([GLM, FLINT, GEMMA_31]));
    assert_eq!(sent[0]["provider"]["data_collection"], "allow");
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

#[test]
fn a_model_that_is_gone_or_down_hands_the_same_turn_to_the_next_free_one() {
    for (status, body) in [
        (404, error(404).1),
        (502, error(502).1),
        (503, error(503).1),
        (429, FULL.to_string()),
    ] {
        let (dir, wire) = setup(&format!("next-{status}"), json!(false));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        wire.answers(move |b| {
            let first = b["model"].as_str().unwrap();
            if first == GLM {
                (status, body.clone())
            } else {
                ok(first)
            }
        });
        let grok = Grok::default();
        let out = say(&grok, &format!("next-{status}"), "solve for x: 3x + 7 = 22");
        assert_eq!(out.unwrap().text, "hello for free", "{status}");
        let asked = wire.asked();
        assert_eq!(asked.len(), 2, "{status}: {asked:?}");
        assert_eq!(asked[0], GLM);
        // 404 speaks for the model asked; the rest for all three OpenRouter tried.
        let expect = if status == 404 { FLINT } else { GEMMA_26 };
        assert_eq!(asked[1], expect, "{status}");
        assert_eq!(wire.sent()[0]["models"], json!([GLM, FLINT, GEMMA_31]));
        all_free(&wire.sent());
        assert_eq!(grok.0.load(Ordering::SeqCst), 0);
        // The next turn doesn't start on the one that just failed.
        say(
            &grok,
            &format!("after-{status}"),
            "solve for x: 3x + 7 = 22",
        )
        .unwrap();
        assert_eq!(wire.asked()[2], expect);
    }
}

#[test]
fn every_free_model_down_is_asked_once_and_nothing_is_paid() {
    let (dir, wire) = setup("all-down", json!(false));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|_| error(404));
    let grok = Grok::default();
    let out = say(&grok, "all-down", "solve for x: 3x + 7 = 22");
    assert!(out.is_err(), "{out:?}");
    assert_eq!(
        wire.asked(),
        [GLM, FLINT, GEMMA_31, GEMMA_26, PARTICLE, INTELLECT, NEMOTRON, ROUTER]
    );
    all_free(&wire.sent());
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

#[test]
fn busy_providers_cost_the_step_two_more_requests_at_most() {
    let (dir, wire) = setup("all-busy", json!(false));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    wire.answers(|_| (429, FULL.into()));
    let grok = Grok::default();
    // It carries GLM's thinking, so the first request names GLM alone.
    let details = json!([{"type": "reasoning.text", "text": "2+2"}]);
    let thought = InputItem::provider_reasoning(&details, GLM).unwrap();
    let out = live::stream_routed(
        &grok,
        &request(
            "all-busy",
            vec![
                said("solve for x: 3x + 7 = 22"),
                thought,
                said("solve for y: 2y - 4 = 10"),
            ],
        ),
        &CancelToken::new(),
        &mut |_| {},
        "chat:default",
    );
    assert!(
        matches!(out, Err(ClientError::FreePool(FreeStop::Busy { .. }))),
        "{out:?}"
    );
    assert_eq!(wire.asked(), [GLM, FLINT, PARTICLE]);
    let today = free_budget::load(&dir).snapshot(nyx_core::now_ms());
    assert_eq!(today.minute_used, 3, "each one was counted");
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
    // All of those rest. The next turn starts on the one not asked yet.
    wire.answers(|b| ok(b["model"].as_str().unwrap()));
    say(&grok, "all-busy-2", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(wire.asked()[3], ROUTER);
}

#[test]
fn openrouters_own_limit_keeps_the_free_model_and_asks_it_again() {
    let (dir, wire) = setup("platform", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let start = nyx_core::now_ms();
    let _clock = FakeClock::at(start);
    let asked = AtomicUsize::new(0);
    wire.answers(move |b| {
        if asked.fetch_add(1, Ordering::SeqCst) > 0 {
            return ok(b["model"].as_str().unwrap());
        }
        let headers = json!({"X-RateLimit-Reset": (start + 9_000).to_string()});
        let message = "Rate limit exceeded: free-models-per-min.";
        let error = json!({"code": 429, "message": message, "metadata": {"headers": headers}});
        (429, json!({ "error": error }).to_string())
    });
    let grok = Grok::default();
    let out = say(&grok, "platform", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(out.text, "hello for free");
    assert_eq!(wire.asked(), [GLM, GLM]);
    assert!(clock::now() >= start + 9_250, "it waited for the reset");
    all_free(&wire.sent());
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

#[test]
fn the_accounts_own_limit_or_a_402_ends_the_turn_without_a_paid_request() {
    for (label, status, body) in [
        ("day", 429, DAY_SPENT),
        (
            "402",
            402,
            r#"{"error":{"message":"Insufficient credits"}}"#,
        ),
    ] {
        let (dir, wire) = setup(&format!("limit-{label}"), json!(true));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        wire.answers(move |_| (status, body.into()));
        let grok = Grok::default();
        let out = say(&grok, label, "solve for x: 3x + 7 = 22");
        assert!(out.is_err(), "{label}: {out:?}");
        assert_eq!(wire.asked().len(), 1, "{label}: {:?}", wire.asked());
        all_free(&wire.sent());
        assert_eq!(grok.0.load(Ordering::SeqCst), 0);
        // Nor does the next turn try again, on anything.
        assert!(say(&grok, &format!("{label}-2"), "solve for x: 3x + 7 = 22").is_err());
        assert_eq!(wire.asked().len(), 1, "{label}");
        assert_eq!(grok.0.load(Ordering::SeqCst), 0);
    }
}

fn picture(session: &str) -> ResponsesRequest {
    let mut req = request(session, Vec::new());
    req.input = vec![InputItem::Message {
        role: "user".into(),
        content: vec![
            ContentPart::InputText("debug the panic shown in this screenshot".into()),
            ContentPart::InputImage("data:image/png;base64,iVBORw0KGgo=".into()),
        ],
    }];
    req
}

#[test]
fn a_picture_starts_on_gemma_and_never_goes_out_without_the_picture() {
    let (dir, wire) = setup("picture", json!(false));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    let send = |session: &str| {
        live::stream_routed(
            &grok,
            &picture(session),
            &CancelToken::new(),
            &mut |_| {},
            "chat:default",
        )
    };
    send("picture-1").unwrap();
    let sent = wire.sent();
    assert_eq!(sent[0]["models"], json!([GEMMA_31, GEMMA_26, ROUTER]));
    let messages = sent[0]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["content"][1]["type"], "image_url");
    // With every model that reads images down it says so, and sends nothing.
    wire.answers(|_| error(503));
    assert!(send("picture-2").is_err());
    let asked = wire.asked().len();
    let paused = format!("{:?}", send("picture-3"));
    assert!(paused.contains("can read images"), "{paused}");
    assert_eq!(wire.asked().len(), asked);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

#[test]
fn a_model_you_picked_leads_and_a_retired_one_is_passed_over() {
    let (dir, wire) = setup("picked", json!(false));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    let grok = Grok::default();
    select(&dir, Selection::Model(NEMOTRON.into())).unwrap();
    say(&grok, "picked-1", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(wire.asked(), [NEMOTRON]);
    // OpenRouter dropped it since: the turn still answers, still for free.
    select(
        &dir,
        Selection::Model("nvidia/nemotron-3-super-120b-a12b:free".into()),
    )
    .unwrap();
    say(&grok, "picked-2", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(wire.asked(), [NEMOTRON, GLM]);
    // A paid model you picked answers you, and only then is anything paid.
    let mut ledger = load_quota(&dir);
    ledger.openrouter.state = OpenRouterState::Paid;
    save_quota(&dir, &ledger).unwrap();
    select(&dir, Selection::Model(PAID.into())).unwrap();
    assert!(!on(&dir));
    say(&grok, "picked-3", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(wire.asked(), [NEMOTRON, GLM, PAID]);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}

// ---- Privacy ------------------------------------------------------------------

/// The "Allow free models that retain" switch on, for one test.
struct Retain(providers::Routing);

impl Retain {
    fn on() -> Self {
        let was = providers::routing();
        providers::set_routing(providers::Routing {
            retain: true,
            ..was.clone()
        });
        Self(was)
    }
}

impl Drop for Retain {
    fn drop(&mut self) {
        providers::set_routing(self.0.clone());
    }
}

#[test]
fn a_model_that_trains_is_never_asked_when_the_account_forbids_it() {
    let (dir, wire) = setup("no-training", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    assert_eq!(
        load_quota(&dir).openrouter.free_training_disabled,
        Some(true)
    );
    wire.answers(|_| error(404));
    assert!(say(&Grok::default(), "no-training", "solve for x: 3x + 7 = 22").is_err());
    assert_eq!(wire.asked(), [GLM, FLINT, GEMMA_31, GEMMA_26, ROUTER]);
    for body in wire.sent() {
        for id in [PARTICLE, INTELLECT, NEMOTRON] {
            assert!(!body.to_string().contains(id), "{body}");
        }
    }
}

#[test]
fn with_the_switch_off_only_providers_that_keep_nothing_are_asked() {
    let (dir, wire) = setup("no-retain", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    say(&Grok::default(), "no-retain", "solve for x: 3x + 7 = 22").unwrap();
    assert_eq!(wire.asked(), [ROUTER]);
    assert_eq!(wire.sent()[0]["provider"]["data_collection"], "deny");
}

#[test]
fn one_training_models_refusal_leaves_the_private_ones_in() {
    let (dir, _) = setup("narrow", json!(false));
    let refused = ClientError::Protocol(providers::POLICY_REFUSED.into());
    let now = nyx_core::now_ms();
    let id = |wire: &str| format!("openrouter/{wire}");
    live::cool_down_for(&dir, &id(PARTICLE), &refused, now);
    assert!(live::cooling(&dir, &id(PARTICLE), now));
    assert!(live::cooling(&dir, &id(INTELLECT), now));
    assert!(!live::cooling(&dir, &id(GLM), now));
    assert!(!live::cooling(&dir, &id(GEMMA_31), now));
    assert!(!live::cooling(&dir, &id(ROUTER), now));
}

/// The reasoning a request gives back, `null` when it carries none.
fn thinking(body: &Value) -> Value {
    let messages = body["messages"].as_array().unwrap();
    messages
        .iter()
        .map(|m| &m["reasoning_details"])
        .find(|d| !d.is_null())
        .cloned()
        .unwrap_or_default()
}

#[test]
fn reasoning_goes_back_only_to_the_model_that_wrote_it() {
    let (dir, wire) = setup("reasoning", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _routing = Retain::on();
    // Flint stands in for GLM and thinks.
    wire.answers(|_| {
        let body = json!({
            "model": FLINT,
            "choices": [{"message": {"role": "assistant", "content": "four", "reasoning_details": [{"type": "reasoning.text", "text": "2+2"}]}}],
        });
        (200, body.to_string())
    });
    let ask = |input: Vec<InputItem>| {
        providers::call_model(
            &dir,
            "chat:default",
            &format!("openrouter/{GLM}"),
            None,
            &request("reasoning", input),
            providers::CALL_DATA,
            "span",
            &CancelToken::new(),
        )
        .unwrap()
    };
    let out = ask(vec![said("2+2?")]);
    assert_eq!(out.reasoning_items.len(), 1);
    let mut input = vec![said("2+2?")];
    input.extend(out.reasoning_items);
    input.push(InputItem::Message {
        role: "assistant".into(),
        content: vec![ContentPart::InputText("four".into())],
    });
    input.push(said("sure?"));
    ask(input);
    let second = &wire.sent()[1];
    assert_eq!(second["model"], GLM);
    assert_eq!(thinking(second), Value::Null);
}

#[test]
fn a_request_that_carries_thinking_passes_over_only_the_model_it_named() {
    for (status, body) in [(503, error(503).1), (429, FULL.to_string())] {
        let (dir, wire) = setup(&format!("alone-{status}"), json!(true));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        wire.answers(move |b| match b["model"].as_str().unwrap() {
            GLM => (status, body.clone()),
            next => ok(next),
        });
        let details = json!([{"type": "reasoning.text", "text": "2+2"}]);
        let input = vec![
            said("2+2?"),
            InputItem::provider_reasoning(&details, GLM).unwrap(),
            InputItem::Message {
                role: "assistant".into(),
                content: vec![ContentPart::InputText("four".into())],
            },
            said("sure?"),
        ];
        providers::call_model(
            &dir,
            "chat:default",
            &format!("openrouter/{GLM}"),
            None,
            &request("alone", input),
            providers::CALL_DATA,
            "span",
            &CancelToken::new(),
        )
        .unwrap();
        let sent = wire.sent();
        assert_eq!(thinking(&sent[0]), details);
        assert_eq!(sent[0]["models"], Value::Null);
        // Flint was never asked, so it is next, and not GEMMA_26.
        assert_eq!(wire.asked(), [GLM, FLINT], "{status}");
    }
}

// ---- The last look ------------------------------------------------------------

#[test]
fn only_a_request_that_costs_nothing_passes() {
    let base = json!({"model": GLM, "messages": [{"role": "user", "content": "hi"}]});
    let with = |k: &str, v: Value| {
        let mut b = base.clone();
        b[k] = v;
        b
    };
    let file =
        json!([{"role": "user", "content": [{"type": "file", "file": {"filename": "a.pdf"}}]}]);
    let seen = json!([{"role": "user", "content": [{"type": "text", "text": "x"}, {"type": "image_url", "image_url": {"url": "data:"}}]}]);
    let (dir, _) = setup("validator", json!(true));
    for (name, url, body, passes) in [
        ("free", CHAT, base.clone(), true),
        ("free router", CHAT, with("model", json!(ROUTER)), true),
        (
            "free list",
            CHAT,
            with("models", json!([GLM, FLINT, ROUTER])),
            true,
        ),
        (
            "own tool",
            CHAT,
            with("tools", json!([{"type": "function"}])),
            true,
        ),
        ("image", CHAT, with("messages", seen), true),
        ("paid", CHAT, with("model", json!(PAID)), false),
        (
            "same model, paid",
            CHAT,
            with("model", json!("z-ai/glm-5.3")),
            false,
        ),
        (
            "auto router",
            CHAT,
            with("model", json!("openrouter/auto")),
            false,
        ),
        (
            "online",
            CHAT,
            with("model", json!("z-ai/glm-5.3:online")),
            false,
        ),
        (
            "free online",
            CHAT,
            with("model", json!("z-ai/glm-5.3:free:online")),
            false,
        ),
        ("no model", CHAT, json!({"messages": []}), false),
        (
            "one paid in list",
            CHAT,
            with("models", json!([GLM, PAID])),
            false,
        ),
        ("list isn't one", CHAT, with("models", json!(PAID)), false),
        (
            "plugin",
            CHAT,
            with("plugins", json!([{"id": "web"}])),
            false,
        ),
        ("empty plugins", CHAT, with("plugins", json!([])), false),
        ("search", CHAT, with("web_search_options", json!({})), false),
        ("preset", CHAT, with("preset", json!("mine")), false),
        (
            "server tool",
            CHAT,
            with("tools", json!([{"type": "openrouter:web_search"}])),
            false,
        ),
        ("pdf", CHAT, with("messages", file), false),
        (
            "other path",
            "https://openrouter.ai/api/v1/responses",
            base.clone(),
            false,
        ),
        (
            "lookalike",
            "https://openrouter.ai.example.com/api/v1/chat/completions",
            base.clone(),
            false,
        ),
        (
            "other provider",
            "https://api.example.com/v1/chat/completions",
            base.clone(),
            false,
        ),
        (
            "this computer",
            "http://127.0.0.1:8080/v1/chat/completions",
            with("model", json!("own")),
            true,
        ),
    ] {
        let got = check_send(&dir, url, &body);
        assert_eq!(got.is_ok(), passes, "{name}");
        if let Err(e) = got {
            assert!(
                matches!(&e, ClientError::Protocol(m) if m == "This request was stopped because it would have used a paid model."),
                "{name}: {e:?}"
            );
        }
    }
    // Outside free mode it stays out of the way.
    select(&dir, Selection::Auto).unwrap();
    assert!(check_send(&dir, CHAT, &with("model", json!(PAID))).is_ok());
}

#[test]
fn no_kind_of_call_leaves_for_a_paid_model_in_free_mode() {
    // Chats, titles, compaction, agents, background work: every listed class,
    // with a free model up, and with every one of them down.
    for (label, up) in [("up", true), ("down", false)] {
        let (dir, wire) = setup(&format!("paths-{label}"), json!(false));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _routing = Retain::on();
        wire.answers(move |b| {
            if up {
                ok(b["model"].as_str().unwrap())
            } else {
                error(502)
            }
        });
        let grok = Grok::default();
        let start = nyx_core::now_ms();
        for (i, row) in CLASS_TABLE.iter().enumerate() {
            // A day of its own for each, so the day's limit holds none back.
            let _clock = FakeClock::at(start + i as u64 * 86_400_000);
            let session = format!("paths-{label}-{i}");
            let _ = live::stream_routed(
                &grok,
                &request(&session, vec![said("plan the migration step by step")]),
                &CancelToken::new(),
                &mut |_| {},
                row.class,
            );
            for step_up in [false, true] {
                // `step_up`: escalation after a re-plan.
                let call = ModelCall {
                    provider: "xai".into(),
                    model: "grok-4.7".into(),
                    effort: Some("high".into()),
                    class: row.class.into(),
                    conversation_id: session.clone(),
                    input: vec![said("sum this up")],
                    tools: Vec::new(),
                    session: session.clone(),
                    deadline_ms: None,
                    step_up,
                    text_format: None,
                };
                let _ = crate::route::call_model(&grok, &call, &CancelToken::new());
            }
        }
        assert_eq!(grok.0.load(Ordering::SeqCst), 0, "{label}");
        all_free(&wire.sent());
        assert!(!up || wire.sent().len() >= CLASS_TABLE.len());
    }
}

#[test]
fn an_agents_own_folder_is_in_free_mode_too() {
    let (dir, _) = setup("agent-home", json!(true));
    let home = nyx_core::agent_team::home(&dir, "scout").unwrap();
    assert!(on(&home));
    select(&dir, Selection::Auto).unwrap();
    assert!(!on(&home));
}

#[test]
fn paid_services_are_stopped_before_anything_is_sent() {
    let (dir, _) = setup("services", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let stopped = |e: &ClientError| e.to_string().contains(PAID_STOPPED);
    for url in [
        "https://api.x.ai/v1/responses",
        "https://chatgpt.com/backend-api/codex/responses",
    ] {
        assert!(
            check_paid_service(&dir, url).is_err_and(|e| stopped(&e)),
            "{url}"
        );
    }
    assert!(check_paid_service(&dir, "http://localhost:9000/v1").is_ok());
    let grok =
        crate::client::XaiClient::new(KEY, crate::client::AuthKind::ApiKey, Duration::from_secs(1));
    let out = grok.stream(
        &request("services", vec![said("hi")]),
        &CancelToken::new(),
        &mut |_| {},
    );
    assert!(out.as_ref().is_err_and(stopped), "{out:?}");
}

#[test]
fn a_spent_free_day_says_so_and_sends_nothing() {
    let (dir, wire) = setup("spent-day", json!(true));
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let mut ledger = load_quota(&dir);
    ledger.openrouter.free_daily_remaining = Some(0);
    save_quota(&dir, &ledger).unwrap();
    let grok = Grok::default();
    let out = format!("{:?}", say(&grok, "spent-day", "solve for x: 3x + 7 = 22"));
    assert!(out.contains("free OpenRouter requests"), "{out}");
    assert_eq!(wire.asked().len(), 0);
    assert_eq!(grok.0.load(Ordering::SeqCst), 0);
}
