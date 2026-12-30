//! The gate on real calls: `live::stream_routed` and the provider calls under
//! it, against a scripted OpenRouter and a clock that jumps ahead.

use super::clock::FakeClock;
use super::*;
use std::sync::{Arc, Mutex};

use nyx_core::model_registry::free_budget::{next_utc_midnight, DayRead, Snapshot};
use nyx_core::model_registry::quota::OpenRouterState;
use nyx_core::model_registry::store::save_registry;
use nyx_core::model_registry::{Listing, ModelMeta, Prices, Registry, SourceKind};
use serde_json::{json, Value};

use crate::client::{ContentPart, InputItem, ResponsesRequest, TurnOutput};
use crate::harness::{grant_destination, test_dir, OriginScope, UserClick};
use crate::route::providers::{
    self, use_transport_for, use_vault_for, HttpReply, KeyVault, MemoryVault, ProviderTransport,
};
use crate::route::{live, CLASS_COMPACT};

const KEY: &str = "sk-abcdefghijklmnopqrstuv";
const FREE_A: &str = "openrouter/z-ai/glm-5.3:free";
const FREE_B: &str = "openrouter/recursive/flint-v1.1:free";
const FREE_C: &str = "openrouter/google/gemma-4-31b-it:free";
const PAID: &str = "openrouter/vendor/reasoner";
const CHAT: &str = "chat:default";

/// OpenRouter: chats answer from a script and then fine, `/key` answers with
/// the day it is given.
struct OpenRouter {
    script: Mutex<Vec<HttpReply>>,
    key: Mutex<HttpReply>,
    asked: Mutex<Vec<String>>,
    reads: Mutex<u32>,
}

impl ProviderTransport for OpenRouter {
    fn get(&self, _: &str, _: &[(String, String)]) -> Result<HttpReply, String> {
        *self.reads.lock().unwrap() += 1;
        Ok(self.key.lock().unwrap().clone())
    }
    fn post(&self, _: &str, _: &[(String, String)], body: &str) -> Result<HttpReply, String> {
        self.asked.lock().unwrap().push(body.into());
        let mut script = self.script.lock().unwrap();
        Ok(if script.is_empty() {
            reply(
                200,
                r#"{"choices":[{"message":{"content":"hello"},"finish_reason":"stop"}]}"#,
            )
        } else {
            script.remove(0)
        })
    }
}

impl OpenRouter {
    fn models(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .map(|b| {
                let v: Value = serde_json::from_str(b).unwrap();
                format!("openrouter/{}", v["model"].as_str().unwrap())
            })
            .collect()
    }
    fn then(&self, replies: Vec<HttpReply>) {
        *self.script.lock().unwrap() = replies;
    }
    fn day(&self, used: u64, limit: u64) {
        *self.key.lock().unwrap() = key_reply(used, limit);
    }
}

fn reply(status: u16, body: &str) -> HttpReply {
    HttpReply {
        status,
        body: body.into(),
        headers: Vec::new(),
    }
}

fn key_reply(used: u64, limit: u64) -> HttpReply {
    let day = json!({"used": used, "limit": limit, "remaining": limit - used});
    let account = json!({"data": {"is_free_tier": false, "free_model_daily_requests": day}});
    reply(200, &account.to_string())
}

/// A 429 from OpenRouter itself, which names when it opens again.
fn platform_429(reset_ms: u64) -> HttpReply {
    let mut r = reply(
        429,
        r#"{"error":{"code":429,"message":"Rate limit exceeded: free-models-per-min."}}"#,
    );
    r.headers = vec![("X-RateLimit-Reset".into(), reset_ms.to_string())];
    r
}

const UPSTREAM_429: &str = r#"{"error":{"code":429,"message":"Provider returned error","metadata":{"provider_code":429,"provider_name":"Vendor"}}}"#;
const DAY_429: &str =
    r#"{"error":{"code":429,"message":"Rate limit exceeded: free-models-per-day."}}"#;
const OWES_402: &str = r#"{"error":{"code":402,"message":"Insufficient credits"}}"#;

fn listed(id: &str, price: u64) -> ModelMeta {
    ModelMeta {
        context_length: Some(128_000),
        prices: Prices {
            prompt: Some(price),
            completion: Some(price),
            ..Prices::default()
        },
        tool_calling: Some(true),
        ..ModelMeta::bare(id)
    }
}

struct Setup {
    chat: String,
    dir: std::path::PathBuf,
    wire: Arc<OpenRouter>,
    clock: FakeClock,
    start: u64,
    _cfg: crate::perm::ConfigGuard,
}

/// "Free and paid": three free models, one paid one, and nothing else that
/// can answer. A paid request anywhere is a failure.
fn setup(label: &str) -> Setup {
    let dir = test_dir(&format!("free-gate-{label}"));
    use_vault_for(&dir, Arc::new(MemoryVault::default()));
    let wire = Arc::new(OpenRouter {
        script: Mutex::default(),
        key: Mutex::new(key_reply(0, 50)),
        asked: Mutex::default(),
        reads: Mutex::default(),
    });
    use_transport_for(&dir, wire.clone());
    let start = nyx_core::now_ms();
    providers::add_provider(&dir, "https://openrouter.ai/api/v1", KEY, start).unwrap();
    let data = providers::CALL_DATA;
    grant_destination(&dir, "openrouter.ai", data, UserClick::from_click()).unwrap();
    let mut reg = Registry::default();
    let rows = vec![
        listed(FREE_A, 0),
        listed(FREE_B, 0),
        listed(FREE_C, 0),
        listed(PAID, 50),
    ];
    reg.apply_refresh(
        &[Listing::new(SourceKind::OpenAiCompatible, rows)],
        &[],
        start,
    );
    save_registry(&dir, &reg).unwrap();
    Setup {
        // The router remembers each chat for as long as the process runs.
        chat: format!("conv-free-{label}"),
        _cfg: crate::perm::ConfigGuard::set(&dir),
        clock: FakeClock::at(start),
        dir,
        wire,
        start,
    }
}

impl Setup {
    fn today(&self) -> Snapshot {
        free_budget::load(&self.dir).snapshot(clock::now())
    }

    /// The day as the server just told it.
    fn known(&self, used: u64, limit: u64) {
        self.wire.day(used, limit);
        free_budget::change(&self.dir, |b| {
            assert!(b.begin_sync(true, self.start));
            let remaining = limit - used;
            b.end_sync(
                Some(DayRead {
                    used,
                    limit,
                    remaining,
                }),
                self.start,
            );
        });
    }

    fn say(
        &self,
        class: &str,
        cancel: &CancelToken,
    ) -> (Result<TurnOutput, ClientError>, Vec<u64>) {
        let mut waits = Vec::new();
        let out = live::stream_routed(
            &NoXai,
            &request(&self.chat, PAID),
            cancel,
            &mut |ev| {
                if let StreamEvent::RateWait(d) = ev {
                    waits.push(d.as_millis() as u64);
                }
            },
            class,
        );
        (out, waits)
    }

    fn chat(&self) -> (Result<TurnOutput, ClientError>, Vec<u64>) {
        self.say(CHAT, &CancelToken::new())
    }

    /// One provider call, past the router.
    fn send(&self, model: &str, class: &str) -> Result<TurnOutput, ClientError> {
        providers::call_model(
            &self.dir,
            class,
            model,
            None,
            &request(&self.chat, model),
            providers::CALL_DATA,
            "conv-free:1",
            &CancelToken::new(),
        )
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn request(chat: &str, model: &str) -> ResponsesRequest {
    ResponsesRequest {
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(
                "What are the patch notes for today's update?".into(),
            )],
        }],
        text_format: None,
        model: model.into(),
        effort: None,
        conversation_id: chat.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    }
}

/// Nothing here may reach xAI.
struct NoXai;

impl crate::client::ModelClient for NoXai {
    fn stream(
        &self,
        _: &ResponsesRequest,
        _: &CancelToken,
        _: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        panic!("a free step reached xAI");
    }
}

fn free(models: &[String]) -> bool {
    models.iter().all(|m| m.ends_with(":free"))
}

#[test]
fn openrouters_own_limit_waits_for_its_reset_and_asks_the_same_model_again() {
    let s = setup("platform");
    s.wire.then(vec![platform_429(s.start + 9_000)]);
    let (out, waits) = s.chat();
    assert_eq!(out.unwrap().text, "hello");
    let asked = s.wire.models();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], asked[1]);
    assert!(free(&asked), "{asked:?}");
    assert_eq!(waits.len(), 1);
    assert!((9_250..=10_000).contains(&waits[0]), "{waits:?}");
    assert!((s.start + 9_250..=s.start + 10_000).contains(&clock::now()));
    assert_eq!(s.today().minute_used, 2, "the retry went through the gate");
}

#[test]
fn a_limit_that_stays_ends_the_step_after_one_retry() {
    let s = setup("platform-stays");
    let busy = r#"{"error":{"code":429,"message":"Rate limit exceeded"}}"#;
    s.wire.then(vec![reply(429, busy); 9]);
    let (out, waits) = s.chat();
    assert!(
        matches!(out, Err(ClientError::FreePool(FreeStop::Busy { .. }))),
        "{out:?}"
    );
    let asked = s.wire.models();
    assert_eq!(asked, vec![asked[0].clone(); 2]);
    assert!(free(&asked), "{asked:?}");
    // No time named: 2 s and its jitter, then 4 s for whoever asks next.
    assert_eq!(waits.len(), 1);
    assert!((2_250..=3_000).contains(&waits[0]), "{waits:?}");
    let left = s.today().paused_until_ms - clock::now();
    assert!((4_250..=5_000).contains(&left), "{left}");
}

#[test]
fn a_busy_provider_rests_its_model_and_the_next_free_one_answers() {
    let s = setup("upstream");
    s.wire.then(vec![reply(429, UPSTREAM_429)]);
    let (out, waits) = s.chat();
    assert_eq!(out.unwrap().text, "hello");
    assert_eq!(waits, Vec::<u64>::new());
    let asked = s.wire.models();
    assert_eq!(asked.len(), 2);
    assert_ne!(asked[0], asked[1]);
    assert!(free(&asked), "{asked:?}");
    let now = nyx_core::now_ms();
    assert!(live::cooling(&s.dir, &asked[0], now + 50_000));
    assert!(!live::cooling(&s.dir, &asked[0], now + 61_000));
    assert!(!live::cooling(&s.dir, &asked[1], now));
    assert_eq!(s.today().paused_until_ms, 0, "nobody else waits");
}

#[test]
fn three_busy_providers_end_the_step_and_never_reach_a_paid_model() {
    let s = setup("upstream-all");
    s.wire.then(vec![reply(429, UPSTREAM_429); 9]);
    let (out, _) = s.chat();
    assert_eq!(
        out.unwrap_err().to_string(),
        "OpenRouter's free models are busy right now. Your message is kept."
    );
    let mut asked = s.wire.models();
    asked.sort();
    let mut want = [FREE_A, FREE_B, FREE_C];
    want.sort();
    assert_eq!(asked, want);
}

#[test]
fn a_limit_inside_an_answer_that_began_fine_is_read_the_same_way() {
    let sse = r#"data: {"choices":[{"delta":{},"finish_reason":"error","error":{"code":429,"message":"Provider returned error","metadata":{"provider_code":429}}}]}

"#;
    for (name, body) in [("sse", sse), ("json", UPSTREAM_429)] {
        let s = setup(&format!("inside-{name}"));
        s.wire.then(vec![reply(200, body)]);
        let (out, _) = s.chat();
        assert_eq!(out.unwrap().text, "hello", "{name}");
        let asked = s.wire.models();
        assert_eq!(asked.len(), 2, "{name}");
        assert_ne!(asked[0], asked[1], "{name}");
        assert!(free(&asked), "{asked:?}");
    }
}

#[test]
fn a_used_up_day_stops_every_free_request_and_sends_none() {
    let s = setup("day");
    // The account says one is left when asked; the call hears otherwise.
    s.wire.day(49, 50);
    s.wire.then(vec![reply(429, DAY_429)]);
    let stop = ClientError::FreePool(FreeStop::DailyCap {
        until_ms: next_utc_midnight(s.start),
    });
    assert_eq!(s.chat().0.unwrap_err(), stop);
    assert_eq!(s.wire.models().len(), 1);
    assert!(free(&s.wire.models()));
    assert_eq!(s.send(FREE_B, CHAT).unwrap_err(), stop);
    assert_eq!(s.send(FREE_B, CLASS_COMPACT).unwrap_err(), stop);
    assert_eq!(s.wire.models().len(), 1, "nothing more went out");
    let today = s.today();
    assert_eq!((today.used, today.limit, today.daily_cap), (50, 50, true));
    let q = quota::standing(&s.dir, s.start).openrouter;
    assert_eq!(q.free_daily_remaining, Some(0));
}

#[test]
fn owed_credit_stops_the_turn_on_a_paid_account_until_the_person_checks_again() {
    let s = setup("owes");
    s.wire.then(vec![reply(402, OWES_402)]);
    let stop = ClientError::FreePool(FreeStop::NoCredit);
    assert_eq!(s.chat().0.unwrap_err(), stop);
    let first = s.wire.models();
    assert_eq!(first.len(), 1);
    assert!(free(&first), "{first:?}");
    let state = || quota::standing(&s.dir, s.start).openrouter.state;
    assert_eq!(state(), OpenRouterState::Negative);
    assert_eq!(s.chat().0.unwrap_err(), stop);
    assert_eq!(s.send(FREE_A, CLASS_COMPACT).unwrap_err(), stop);
    assert_eq!(s.wire.models().len(), 1);

    let p = providers::provider(&s.dir, "openrouter").unwrap();
    quota::retry_credit(&s.dir, &p, s.start).unwrap();
    assert_eq!(s.chat().0.unwrap().text, "hello");
    assert!(free(&s.wire.models()), "{:?}", s.wire.models());
    assert_eq!(s.wire.models().len(), 2);
    assert_ne!(state(), OpenRouterState::Negative);
}

#[test]
fn a_402_with_a_retry_after_waits_and_is_not_owed_credit() {
    let s = setup("held");
    let mut held = reply(402, OWES_402);
    held.headers = vec![("Retry-After".into(), "3".into())];
    s.wire.then(vec![held]);
    let (out, waits) = s.chat();
    assert_eq!(out.unwrap().text, "hello");
    assert_eq!(waits, [3_000]);
    assert_eq!(s.wire.models().len(), 2);
    assert!(!s.today().no_credit);
    assert_ne!(
        quota::standing(&s.dir, s.start).openrouter.state,
        OpenRouterState::Negative
    );
}

#[test]
fn stop_ends_a_wait_and_costs_nothing() {
    let s = setup("stop");
    s.known(4, 50);
    free_budget::change(&s.dir, |b| {
        let fault = Fault::Platform {
            reset_at_ms: Some(s.start + 60_000),
            retry_after_ms: None,
        };
        b.note(fault, s.start, 250);
    });
    let cancel = CancelToken::new();
    s.clock.stop_at(s.start + 5_000, &cancel);
    let (out, _) = s.say(CHAT, &cancel);
    assert_eq!(out.unwrap_err(), ClientError::Cancelled);
    assert_eq!(clock::now(), s.start + 5_000);
    assert_eq!(s.wire.models(), Vec::<String>::new());
    let today = s.today();
    assert_eq!((today.used, today.minute_used), (4, 0));
}

#[test]
fn a_pause_too_long_to_wait_for_stops_the_turn_at_once() {
    let s = setup("long");
    let mut far = reply(429, r#"{"error":{"code":429,"message":"slow down"}}"#);
    far.headers = vec![("retry-after".into(), "1200".into())];
    s.wire.then(vec![far]);
    let (out, waits) = s.chat();
    assert_eq!(
        out.unwrap_err(),
        ClientError::FreePool(FreeStop::Busy {
            until_ms: s.start + 1_200_000
        })
    );
    assert_eq!(waits, Vec::<u64>::new());
    assert_eq!(s.wire.models().len(), 1);
}

#[test]
fn background_work_leaves_the_last_fifth_of_the_day_alone() {
    let s = setup("reserve");
    s.known(40, 50);
    let kept = ClientError::FreePool(FreeStop::Reserve);
    assert_eq!(s.send(FREE_A, CLASS_COMPACT).unwrap_err(), kept);
    assert_eq!(s.send(FREE_A, "background:probe").unwrap_err(), kept);
    {
        let _by_itself = OriginScope::enter(Origin::Automation);
        assert_eq!(s.send(FREE_A, CHAT).unwrap_err(), kept);
    }
    assert_eq!(s.wire.models(), Vec::<String>::new());
    // The person's message, and the summary it can't go on without.
    assert_eq!(s.send(FREE_A, CHAT).unwrap().text, "hello");
    let _urgent = UrgentSummary::enter();
    assert_eq!(s.send(FREE_A, CLASS_COMPACT).unwrap().text, "hello");
    assert_eq!(s.today().used, 42);
}

#[test]
fn paid_requests_pass_a_stopped_pool_and_cost_it_nothing() {
    let s = setup("paid");
    s.known(50, 50);
    assert!(s.send(FREE_A, CHAT).is_err());
    assert_eq!(s.send(PAID, CHAT).unwrap().text, "hello");
    assert_eq!(s.wire.models(), [PAID]);
    assert_eq!(s.today().minute_used, 0);
}

#[test]
fn the_day_is_read_with_the_first_request_and_then_once_a_minute() {
    let s = setup("sync");
    s.wire.day(36, 50);
    for _ in 0..3 {
        s.send(FREE_A, CHAT).unwrap();
    }
    assert_eq!(*s.wire.reads.lock().unwrap(), 1);
    let today = s.today();
    assert_eq!((today.used, today.limit, today.known), (39, 50, true));
}

#[test]
fn a_free_step_only_moves_to_what_costs_nothing() {
    let goes = |to, plan| may_follow(FREE_A, to, plan);
    assert!(goes(FREE_B, false));
    assert!(goes("openrouter/openrouter/free", false));
    assert!(goes("grok-4.7", true));
    assert!(!goes("grok-4.7", false));
    assert!(!goes(PAID, true));
    assert!(!goes("anthropic/claude-sonnet", true));
    assert!(may_follow(PAID, "anthropic/claude-sonnet", false));
}

#[test]
fn a_message_waiting_when_openrouter_is_disconnected_is_not_sent() {
    for change in ["disconnected", "another key", "not allowed"] {
        let s = setup(&format!("gone-{}", change.replace(' ', "-")));
        s.known(4, 50);
        free_budget::change(&s.dir, |b| {
            let fault = Fault::Platform {
                reset_at_ms: Some(s.start + 30_000),
                retry_after_ms: None,
            };
            b.note(fault, s.start, 250);
        });
        let dir = s.dir.clone();
        s.clock.then_at(s.start + 5_000, move || match change {
            "disconnected" => providers::openrouter::disconnect(&dir).unwrap(),
            "another key" => {
                let vault = MemoryVault::default();
                vault.set("openrouter", "sk-zyxwvutsrqponmlkjihgf").unwrap();
                use_vault_for(&dir, Arc::new(vault));
            }
            _ => {
                let ledger = crate::harness::ConsentLedger::load(&dir);
                let id = ledger.active().next().unwrap().id.clone();
                crate::harness::revoke_grant(&dir, &id).unwrap();
            }
        });
        let out = s.send(FREE_A, CHAT).unwrap_err();
        assert_eq!(
            out,
            ClientError::Protocol(
                "OpenRouter's connection changed while this waited, so it was not sent.".into()
            ),
            "{change}"
        );
        assert_eq!(s.wire.models(), Vec::<String>::new(), "{change}");
        assert_eq!(s.today().minute_used, 0, "{change}: nothing was counted");
    }
}

#[test]
fn a_day_only_this_app_thinks_is_used_up_is_read_again_before_routing() {
    let s = setup("estimate");
    s.known(49, 50);
    assert_eq!(s.chat().0.unwrap().text, "hello");
    assert!(s.today().daily_cap, "the last one, by this app's count");
    // OpenRouter counted fewer, and the last read is over a minute old.
    s.wire.day(40, 50);
    clock::sleep(61_000, &CancelToken::new());
    assert_eq!(s.chat().0.unwrap().text, "hello");
    assert_eq!(s.wire.models().len(), 2);
    assert!(free(&s.wire.models()), "{:?}", s.wire.models());
    assert_eq!(s.today().used, 41);
}
