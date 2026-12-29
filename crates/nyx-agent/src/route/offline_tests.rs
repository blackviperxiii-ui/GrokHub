//! Offline card PR B: connectivity forces local for chat + background;
//! cloud-only classes queue with a named note.

use std::collections::BTreeMap;
use std::sync::Arc;

use nyx_core::model_registry::cost_class::CostClass;
use nyx_core::model_registry::profile::ModelProfile;
use nyx_core::model_registry::{Credential, Listing, ModelMeta, Prices, Registry, SourceKind};

use serde_json::{json, Value};

use super::connectivity::{self, ForceOffline};
use super::local::{self, ForceOn, LocalGate, LocalRuntime};
use super::table::RoutingTable;
use super::{RouteInput, Router};

struct FakeRt;

impl LocalRuntime for FakeRt {
    fn classify(&self, _text: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _text: &str, _max_words: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "two lines" }))
    }
    fn difficulty(&self, _text: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.4 }))
    }
    fn chat_stream(
        &self,
        _messages: &[local::ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        on_delta("hello offline");
        Ok("hello offline".into())
    }
}

fn meta(id: &str) -> ModelMeta {
    ModelMeta {
        id: id.into(),
        context_length: Some(128_000),
        efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
        tool_calling: Some(true),
        prices: Prices {
            prompt: Some(1),
            cached: Some(1),
            completion: Some(1),
            ..Prices::default()
        },
        ..ModelMeta::default()
    }
}

fn fleet() -> Registry {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    let local = Listing::new(
        SourceKind::Local,
        local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
    );
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![meta("grok-4.7")]),
            local,
        ],
        &[],
        1,
    );
    reg
}

fn ask<'a>(class: &'a str, gate: LocalGate) -> RouteInput<'a> {
    RouteInput {
        provider: "xai",
        class,
        current_model: "grok-4.7",
        d: 0.5,
        local: gate,
        ..RouteInput::default()
    }
}

#[test]
fn offline_routes_chat_and_background_to_local_and_queues_image() {
    let reg = fleet();
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    let _off = ForceOffline::on();
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate::now(false, false, false);
    assert!(gate.offline && gate.enabled);

    let r = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(
        (r.provider.as_str(), r.model.as_str()),
        ("local", "local:small")
    );
    assert!(
        r.rule_ids.contains(&"offline:local".into()),
        "{:?}",
        r.rule_ids
    );
    assert_eq!(r.cost_class, CostClass::Included);

    let r = Router::choose(
        &ask("background:summarize", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(r.model, "local:small");

    let r = Router::choose(&ask("media:image", gate), &reg, &profiles, &table, 10);
    assert!(r.no_route, "{:?}", r);
    assert!(
        r.rule_ids.contains(&"offline:cloud_queued".into()),
        "{:?}",
        r.rule_ids
    );
    assert_eq!(
        connectivity::cloud_queue_note("media:image"),
        "Waiting for the network: image generation needs the cloud."
    );
    assert_eq!(
        connectivity::offline_chip("Gemma 4 E2B"),
        "Offline · on Gemma 4 E2B (local)"
    );
}

#[test]
fn online_keeps_chat_on_cloud_even_with_local_runtime() {
    let reg = fleet();
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    connectivity::set_state(connectivity::NetState::Online);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate::now(false, false, false);
    assert!(!gate.offline);
    let r = Router::choose(&ask("chat:default", gate), &reg, &profiles, &table, 10);
    assert_eq!(r.model, "grok-4.7");
}

#[test]
fn offline_serve_chat_uses_chat_stream() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    let out =
        local::serve("chat:default", "hi", &crate::client::CancelToken::new()).expect("serve");
    assert_eq!(out.text, "hello offline");
}

/// Says back the effort each chat turn reached it with.
struct EffortRt;

impl LocalRuntime for EffortRt {
    fn classify(&self, _text: &str, labels: &[&str]) -> Result<Value, String> {
        Ok(json!({ "label": labels[0], "score": 0.9 }))
    }
    fn summarize(&self, _text: &str, _max_words: u32) -> Result<Value, String> {
        Ok(json!({ "summary": "two lines" }))
    }
    fn difficulty(&self, _text: &str) -> Result<Value, String> {
        Ok(json!({ "d": 0.4 }))
    }
    fn chat_stream_at(
        &self,
        _messages: &[local::ChatMessage],
        effort: Option<&str>,
        _on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        Ok(format!("effort {}", effort.unwrap_or("none sent")))
    }
}

#[test]
fn a_local_chat_turn_hands_its_effort_to_the_runtime() {
    use crate::client::{ContentPart, InputItem, ResponsesRequest};
    let _on = ForceOn::with(Some(Arc::new(EffortRt)));
    let go = crate::client::CancelToken::new();
    let req = |effort: Option<&str>, tools: Vec<Value>| ResponsesRequest {
        text_format: None,
        model: "local:small".into(),
        effort: effort.map(str::to_string),
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("hi".into())],
        }],
        conversation_id: "s".into(),
        tools,
        hosted_search: false,
        call_timeout: None,
    };
    let text = |r: &ResponsesRequest| {
        local::serve_request("chat:default", r, &go)
            .expect("serve")
            .text
    };
    assert_eq!(text(&req(Some("xhigh"), Vec::new())), "effort xhigh");
    assert_eq!(text(&req(None, Vec::new())), "effort none sent");
    // With tools, the default `chat_tools` passes it on too.
    let tool = json!({"type": "function", "name": "web_search", "parameters": {}});
    assert_eq!(text(&req(Some("low"), vec![tool])), "effort low");
    // Background helpers never take one.
    let bg = local::serve_request("background:summarize", &req(Some("high"), Vec::new()), &go)
        .expect("serve");
    assert_eq!(bg.text, r#"{"summary":"two lines"}"#);
}

#[test]
fn offline_work_goes_local_at_every_level_but_unload_which_pauses_with_a_chip() {
    use nyx_core::local_governor::Level;
    let reg = fleet();
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    for level in [Level::RampUp, Level::Normal, Level::Throttle, Level::Unload] {
        let capacity = local::LocalCapacity { ready: true, level };
        let gate = LocalGate {
            enabled: capacity.available(),
            tier: "local:small".into(),
            offline: true,
            capacity,
            ..LocalGate::default()
        };
        for class in ["chat:default", "background:summarize"] {
            let r = Router::choose(&ask(class, gate.clone()), &reg, &profiles, &table, 10);
            if level == Level::Unload {
                assert!(r.no_route, "{class}: {r:?}");
                assert!(
                    r.rule_ids.contains(&"local:paused".into()),
                    "{:?}",
                    r.rule_ids
                );
                assert_eq!(r.reason, local::LOCAL_PAUSED_MSG);
            } else {
                assert_eq!(
                    (r.model.as_str(), r.no_route),
                    ("local:small", false),
                    "{level:?} {class}"
                );
                assert!(
                    r.rule_ids.contains(&"offline:local".into()),
                    "{:?}",
                    r.rule_ids
                );
            }
        }
        // Cloud-only work still queues for the network, paused or not.
        let r = Router::choose(&ask("media:image", gate), &reg, &profiles, &table, 10);
        assert!(
            r.rule_ids.contains(&"offline:cloud_queued".into()),
            "{:?}",
            r.rule_ids
        );
    }
}

#[test]
fn offline_with_no_local_runtime_waits_and_says_why_instead_of_trying_the_cloud() {
    let reg = fleet();
    let _off = ForceOffline::on();
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    // The toggle is on but no runtime is installed (no fake, no files).
    let gate = LocalGate {
        offline: true,
        ..LocalGate::default()
    };
    let r = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert!(r.no_route, "{r:?}");
    assert!(
        r.rule_ids.contains(&"offline:local_unavailable".into()),
        "{:?}",
        r.rule_ids
    );
    // Cloud-only work keeps its own named queue note.
    let r = Router::choose(
        &ask("media:image", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert!(r.rule_ids.contains(&"offline:cloud_queued".into()));
    // Online, the same gate goes to the cloud as before.
    let online = LocalGate {
        offline: false,
        ..gate
    };
    let r = Router::choose(&ask("chat:default", online), &reg, &profiles, &table, 10);
    assert_eq!((r.no_route, r.model.as_str()), (false, "grok-4.7"));
    assert_eq!(
        local::offline_pause_text("runtime missing"),
        "Offline, local model unavailable: runtime missing. Nyx Agent keeps your message and answers it once you're back online."
    );
    local::set_enabled(false);
    assert_eq!(local::unavailable_reason(), "Local AI is off in Settings");
}

#[test]
fn offline_only_reads_offline_and_the_gate_carries_the_switch() {
    connectivity::set_state(connectivity::NetState::Online);
    let _on = nyx_core::offline::force_for_thread(true);
    assert_eq!(connectivity::state(), connectivity::NetState::Offline);
    assert_eq!(
        nyx_core::connectivity::state(),
        nyx_core::connectivity::ConnectivityState::Offline
    );
    let gate = LocalGate::now(false, false, false);
    assert_eq!((gate.offline, gate.offline_switch), (true, true));
    assert_eq!(
        connectivity::cloud_queue_note("web:search"),
        "Offline only is on: web search needs the internet."
    );
}

fn switched(gate: LocalGate) -> LocalGate {
    LocalGate {
        offline: true,
        offline_switch: true,
        ..gate
    }
}

/// Settings preferred model: live sets offline + offline_switch so chat and
/// background go local, and a verify failure never escalates online.
#[test]
fn preferred_model_offline_switch_never_picks_an_online_provider() {
    let reg = fleet();
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    // preferred_set → live sets both flags (offline opens offline:local).
    let gate = LocalGate {
        offline: true,
        offline_switch: true,
        ..LocalGate::now(false, false, false)
    };
    assert!(gate.enabled);

    let chat = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(
        (chat.provider.as_str(), chat.model.as_str(), chat.no_route),
        ("local", "local:small", false),
        "{chat:?}"
    );
    assert!(
        chat.rule_ids.contains(&"offline:local".into()),
        "{:?}",
        chat.rule_ids
    );

    let bg = Router::choose(
        &ask("background:classify", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(
        (bg.provider.as_str(), bg.no_route),
        ("local", false),
        "{bg:?}"
    );
    assert!(
        bg.model.starts_with("local:"),
        "background must stay local: {}",
        bg.model
    );

    let failed = LocalGate {
        local_verify_failed: true,
        ..gate
    };
    assert!(!local::escalate_after_verify(&failed));
    let r = Router::choose(&ask("chat:default", failed), &reg, &profiles, &table, 10);
    assert_eq!((r.provider.as_str(), r.no_route), ("local", false), "{r:?}");
    assert!(!r.rule_ids.iter().any(|x| x == "local:escalate_verify"));
}

/// Always Local (and Keep Local): live sets both `offline` and
/// `offline_switch`, the same pair as a Settings preferred model. Chat stays
/// on this computer, and a failed local check never escalates.
#[test]
fn always_local_switch_never_picks_an_online_provider() {
    let reg = fleet();
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate {
        offline: true,
        offline_switch: true,
        ..LocalGate::now(false, false, false)
    };
    assert!(gate.enabled);

    let chat = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(
        (chat.provider.as_str(), chat.no_route),
        ("local", false),
        "{chat:?}"
    );
    assert!(
        chat.model.starts_with("local:"),
        "Always Local must stay on this computer: {}",
        chat.model
    );

    let failed = LocalGate {
        local_verify_failed: true,
        ..gate
    };
    assert!(!local::escalate_after_verify(&failed));
    let r = Router::choose(&ask("chat:default", failed), &reg, &profiles, &table, 10);
    assert_eq!((r.provider.as_str(), r.no_route), ("local", false), "{r:?}");
    assert!(
        r.model.starts_with("local:"),
        "a failed local check must not send Always Local to the cloud: {}",
        r.model
    );
    assert!(!r.rule_ids.iter().any(|x| x == "local:escalate_verify"));
}

/// Preferred model: a scheduled/routine job (memory upkeep, dream, automation
/// origin) stays on local with zero online providers — same gate as chat.
#[test]
fn preferred_model_keeps_routine_and_scheduled_dispatch_local() {
    let reg = fleet();
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = LocalGate {
        offline: true,
        offline_switch: true,
        ..LocalGate::now(false, false, false)
    };
    assert!(gate.enabled);

    for class in [
        "background:memory",
        "background:dream",
        "background:classify",
    ] {
        let mut input = ask(class, gate.clone());
        // Automation / scheduled work never faces the user waiting.
        input.spend.background = true;
        let r = Router::choose(&input, &reg, &profiles, &table, 10);
        assert_eq!(
            (r.provider.as_str(), r.no_route),
            ("local", false),
            "{class}: {r:?}"
        );
        assert!(
            r.model.starts_with("local:"),
            "{class} must stay local: {}",
            r.model
        );
        assert!(
            r.rule_ids.contains(&"offline:local".into()),
            "{class} rules: {:?}",
            r.rule_ids
        );
        assert_ne!(
            r.provider.as_str(),
            "xai",
            "{class} must not call online xAI"
        );
        assert!(
            !r.rule_ids
                .iter()
                .any(|id| id.contains("escalate") || id.contains("online")),
            "{class} must not escalate online: {:?}",
            r.rule_ids
        );
    }

    let failed = LocalGate {
        local_verify_failed: true,
        ..gate
    };
    assert!(!local::escalate_after_verify(&failed));
    let mut mem = ask("background:memory", failed);
    mem.spend.background = true;
    let r = Router::choose(&mem, &reg, &profiles, &table, 10);
    assert_eq!(
        (r.provider.as_str(), r.no_route),
        ("local", false),
        "failed verify still local for routine: {r:?}"
    );
    assert!(!r.rule_ids.iter().any(|x| x == "local:escalate_verify"));
}

#[test]
fn offline_only_sends_chat_local_queues_cloud_work_and_never_picks_the_cloud() {
    let reg = fleet();
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = switched(LocalGate::now(false, false, false));
    assert!(gate.enabled);

    let r = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(
        (r.provider.as_str(), r.model.as_str(), r.no_route),
        ("local", "local:small", false)
    );
    assert!(
        r.rule_ids.contains(&"offline:local".into()),
        "{:?}",
        r.rule_ids
    );

    let r = Router::choose(
        &ask("media:image", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert!(r.no_route, "{r:?}");
    assert!(
        r.rule_ids.contains(&"offline:cloud_queued".into()),
        "{:?}",
        r.rule_ids
    );

    // A failed on-device check never escalates to the cloud with the switch on.
    let failed = LocalGate {
        local_verify_failed: true,
        ..gate.clone()
    };
    assert!(!local::escalate_after_verify(&failed));
    let r = Router::choose(&ask("chat:default", failed), &reg, &profiles, &table, 10);
    assert_eq!((r.model.as_str(), r.no_route), ("local:small", false));
    assert!(!r.rule_ids.iter().any(|x| x == "local:escalate_verify"));

    // A long chat still goes to the device: the request is trimmed to its
    // window on the way (oldest turns first), never held for its length.
    let mut long = ask("chat:default", gate.clone());
    long.ctx_tokens = 50_000;
    let r = Router::choose(&long, &reg, &profiles, &table, 10);
    assert_eq!(
        (r.model.as_str(), r.provider.as_str(), r.no_route),
        ("local:small", "local", false)
    );
    assert!(
        r.rule_ids.contains(&"offline:local".into()),
        "{:?}",
        r.rule_ids
    );
    // A long background step sends its text whole, so the switch holds it.
    let mut long_bg = ask("background:summarize", gate);
    long_bg.ctx_tokens = 50_000;
    let r = Router::choose(&long_bg, &reg, &profiles, &table, 10);
    assert!(r.no_route, "{r:?}");
    assert!(
        r.rule_ids.contains(&"offline:switch".into()),
        "{:?}",
        r.rule_ids
    );
}

#[test]
fn offline_only_with_no_local_runtime_waits_and_never_falls_to_the_cloud() {
    let reg = fleet();
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = switched(LocalGate::default());
    let r = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert!(r.no_route, "{r:?}");
    assert!(
        r.rule_ids.contains(&"offline:local_unavailable".into()),
        "{:?}",
        r.rule_ids
    );
    for class in ["background:summarize", "prepare:hard", "web:fetch"] {
        let r = Router::choose(&ask(class, gate.clone()), &reg, &profiles, &table, 10);
        assert!(r.no_route, "{class}: {r:?}");
        assert!(
            r.rule_ids.iter().any(|x| x.starts_with("offline:")),
            "{class}: {:?}",
            r.rule_ids
        );
    }
}

#[test]
fn ready_for_offline_needs_local_ai_on_and_a_runtime() {
    let dir = crate::harness::test_dir("ready-for-offline");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    local::set_enabled(false);
    assert!(
        !local::ready_for_offline(),
        "Local AI off, nothing installed"
    );
    local::set_enabled(true);
    assert!(
        !local::ready_for_offline(),
        "on, but no engine or model in this config dir"
    );
    local::set_enabled(false);
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    assert!(local::ready_for_offline());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn online_chat_stays_on_the_cloud_and_only_a_chat_is_trimmed_to_the_device_window() {
    let reg = fleet();
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let mut gate = LocalGate::now(false, false, false);
    gate.offline = false;
    gate.offline_switch = false;
    assert!(gate.enabled);

    // Online chat stays on the cloud: the device is the fallback only.
    let r = Router::choose(
        &ask("chat:default", gate.clone()),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!((r.provider.as_str(), r.model.as_str()), ("xai", "grok-4.7"));
    assert!(local::fits_by_trimming("chat:default"));
    assert!(!local::fits_by_trimming("background:summarize"));
    // A desktop step keeps the cap: trimming would drop its desktop tools.
    assert!(!local::fits_by_trimming("desktop:soft"));
    assert!(!local::fits_by_trimming("episode:step"));
}

#[test]
fn a_local_answer_streams_to_the_chat_like_any_other() {
    use crate::client::{
        ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
    };
    struct Never;
    impl ModelClient for Never {
        fn stream(
            &self,
            _r: &ResponsesRequest,
            _c: &crate::client::CancelToken,
            _s: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            panic!("an offline chat never reaches the xAI client")
        }
    }
    let dir = std::env::temp_dir().join(format!("gh-local-stream-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &fleet()).unwrap();
    let _rt = ForceOn::with(Some(Arc::new(FakeRt)));
    let _off = nyx_core::offline::force_for_thread(true);
    let req = ResponsesRequest {
        text_format: None,
        model: "grok-4.7".into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("hi".into())],
        }],
        conversation_id: "local-stream-1".into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    };
    let _mark = super::live::StepOnDeviceForTests::set(false);
    let mut shown = String::new();
    let mut here_at_first_piece = None;
    let out = super::live::stream_routed(
        &Never,
        &req,
        &crate::client::CancelToken::new(),
        &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                // Written before the model call, so the first spoken piece
                // already uses this computer's voice.
                here_at_first_piece
                    .get_or_insert_with(|| super::local_live::runs_here("local-stream-1"));
                shown.push_str(&t);
            }
        },
        "chat:default",
    )
    .expect("the device answers");
    assert_eq!(here_at_first_piece, Some(true));
    assert_eq!(out.text, "hello offline");
    // The run loop shows only streamed text: a local answer that is returned
    // but never streamed is saved to the session and never seen in the chat.
    assert_eq!(shown, "hello offline");
    // The step ran here, so the tools it calls (a picture) run here too.
    assert!(super::live::step_on_device());
    // And so does the chat's voice: the record says this chat runs here.
    assert!(super::local_live::runs_here("local-stream-1"));
    assert!(!super::local_live::must_stay_here("local-stream-1"));
    // The app's own call on the device leaves the chat step's mark alone.
    let _cloud_step = super::live::StepOnDeviceForTests::set(false);
    let summary = ResponsesRequest {
        conversation_id: "local-stream-2".into(),
        ..req.clone()
    };
    super::live::stream_routed(
        &Never,
        &summary,
        &crate::client::CancelToken::new(),
        &mut |_| {},
        "background:summarize",
    )
    .expect("the device sums it up");
    assert!(!super::live::step_on_device());
    // The app's own call writes no record: that chat still reads as cloud.
    assert!(!super::local_live::runs_here("local-stream-2"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Offline, the difficulty estimator never starts the on-device model: a
/// start before the turn's own would load a model without knowing the turn
/// carries a picture. With a runtime installed it is used as before.
#[test]
fn offline_the_difficulty_estimator_rides_on_what_is_loaded_and_starts_nothing() {
    let _off = ForceOffline::on();
    let health = super::local_health::path(&crate::perm::config_dir());
    let lines = || std::fs::read_to_string(&health).map_or(0, |t| t.lines().count());
    {
        // Local AI on, nothing loaded and nothing installed to load.
        let _on = ForceOn::with(None);
        let before = lines();
        assert!(super::live::offline_estimator().is_none());
        assert_eq!(lines(), before, "no start was tried");
    }
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    let rt = super::live::offline_estimator().expect("the installed runtime");
    assert_eq!(rt.difficulty("x").unwrap(), json!({ "d": 0.4 }));
}
