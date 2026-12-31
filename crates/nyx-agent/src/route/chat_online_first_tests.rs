//! Tests for Order 0.117: Chat is online-first always and never uses or
//! evicts Code's loaded local model.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use nyx_core::model_registry::profile::{write_profile, EffortTiming, ModelProfile, ProbeResult};
use nyx_core::model_registry::quota::{OpenRouterQuota, OpenRouterState, QuotaLedger};
use nyx_core::model_registry::store::{save_quota, save_registry};
use nyx_core::model_registry::{Credential, Listing, ModelMeta, Prices, Registry, SourceKind};

use super::connectivity::{self, ForceOffline};
use super::live::{self, RouteCall};
use super::local::{self, ForceOn, LocalRuntime};
use super::local_sidecar::{self, SidecarHolder};
use super::providers::{self, add_provider, MemoryVault, CALL_DATA};
use crate::client::{
    ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
};
use crate::code_guard;
use crate::code_panel::{bind_session, save_settings, PanelSettings, TestSessionScope};
use crate::gate::Decision as GateDecision;
use crate::harness::{grant_destination, test_dir, UserClick};
use crate::CancelToken;

const NOW: u64 = 1_000_000;
const KEY: &str = "sk-abcdefghijklmnopqrstuv";
const OR_FREE: &str = "openrouter/nvidia/nemotron-3.5-super-vl:free";
const OR_PAID: &str = "openrouter/vendor/reasoner";
const XAI_MODEL: &str = "grok-4.7";
const LITERAL_CODE_HOLDS_MSG: &str =
    "No online model is available and the local model is in use by Code.";

static HOLDER_TEST_LOCK: Mutex<()> = Mutex::new(());

pub(super) struct HolderGuard {
    prev: Option<SidecarHolder>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl HolderGuard {
    pub(super) fn set(holder: Option<SidecarHolder>) -> Self {
        let lock = HOLDER_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = local_sidecar::holder();
        match holder {
            Some(h) => local_sidecar::set_holder(h),
            None => local_sidecar::clear_holder(),
        }
        Self { prev, _lock: lock }
    }
}

impl Drop for HolderGuard {
    fn drop(&mut self) {
        match self.prev {
            Some(h) => local_sidecar::set_holder(h),
            None => local_sidecar::clear_holder(),
        }
    }
}

pub(super) struct CodeSessionGuard {
    session: String,
}

impl CodeSessionGuard {
    pub(super) fn set(session: &str) -> Self {
        let g: code_guard::Guard = Arc::new(|_, _, _| Some(GateDecision::Run));
        code_guard::set(session, Some(g));
        Self {
            session: session.to_string(),
        }
    }
}

impl Drop for CodeSessionGuard {
    fn drop(&mut self) {
        code_guard::set(&self.session, None);
    }
}

pub(super) struct CountingLocalRt {
    pub(super) calls: Arc<AtomicUsize>,
}

impl LocalRuntime for CountingLocalRt {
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
        self.calls.fetch_add(1, Ordering::SeqCst);
        d("local reply");
        Ok("local reply".into())
    }
    fn chat_tools(
        &self,
        _req: &ResponsesRequest,
        _cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(TurnOutput {
            text: "local reply".into(),
            ..TurnOutput::default()
        })
    }
}

struct DummyXai;

impl ModelClient for DummyXai {
    fn stream(
        &self,
        _req: &ResponsesRequest,
        _cancel: &CancelToken,
        _on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        Err(ClientError::Protocol("unexpected xai call".into()))
    }
}

fn xai_meta(id: &str) -> ModelMeta {
    ModelMeta {
        id: id.into(),
        efforts: Some(vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ]),
        tool_calling: Some(true),
        structured_output: Some(true),
        api_shape: Some("responses".into()),
        context_length: Some(256_000),
        ..ModelMeta::default()
    }
}

fn or_meta(id: &str, free: bool) -> ModelMeta {
    ModelMeta {
        id: id.into(),
        efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
        tool_calling: Some(true),
        context_length: Some(128_000),
        prices: Prices {
            prompt: Some(if free { 0 } else { 200_000 }),
            completion: Some(if free { 0 } else { 800_000 }),
            ..Prices::default()
        },
        ..ModelMeta::default()
    }
}

fn probe() -> ProbeResult {
    ProbeResult {
        status: "ok".into(),
        tool_call: Some(true),
        json_mode: Some(true),
        caching: Some(true),
        cached_tokens: Some(768),
        efforts: vec![EffortTiming {
            effort: "medium".into(),
            measured: "probe".into(),
            reply_ms: Some(700),
            tokens_per_sec: Some(60),
        }],
        ..ProbeResult::default()
    }
}

pub(super) fn setup_env(
    label: &str,
    with_xai: bool,
    with_or_free: bool,
    with_or_paid: bool,
    or_quota: Option<OpenRouterQuota>,
) -> std::path::PathBuf {
    let dir = test_dir(label);
    providers::use_vault_for(&dir, Arc::new(MemoryVault::default()));
    let mut reg = Registry::default();
    let mut listings = Vec::new();
    if with_xai {
        reg.entitlement.credential = Credential::Plan;
        let mut l = Listing::new(
            SourceKind::XaiApi,
            vec![xai_meta(XAI_MODEL), xai_meta("grok-4.3")],
        );
        l.tier = Some("SuperGrok Heavy".into());
        listings.push(l);
    }
    let mut or_models = Vec::new();
    if with_or_free {
        or_models.push(or_meta(OR_FREE, true));
    }
    if with_or_paid {
        or_models.push(or_meta(OR_PAID, false));
    }
    if !or_models.is_empty() {
        add_provider(&dir, "https://openrouter.ai/api/v1", KEY, NOW).unwrap();
        grant_destination(&dir, "openrouter.ai", CALL_DATA, UserClick::from_click()).unwrap();
        listings.push(Listing::new(SourceKind::OpenAiCompatible, or_models));
    }
    listings.push(Listing::new(
        SourceKind::Local,
        local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
    ));
    reg.apply_refresh(&listings, &[], 1);
    save_registry(&dir, &reg).unwrap();
    for id in reg.models.keys() {
        if let Some(meta) = reg.get(id).map(|r| r.meta.clone()) {
            let mut p = ModelProfile::build(&meta, probe(), 1);
            let _ = write_profile(&dir, &mut p);
        }
    }
    if let Some(or_q) = or_quota {
        let ledger = QuotaLedger {
            openrouter: or_q,
            ..QuotaLedger::default()
        };
        save_quota(&dir, &ledger).unwrap();
    }
    super::table::rebuild(&dir, None, true, NOW);
    dir
}

pub(super) fn non_holdout_session(prefix: &str) -> String {
    let mut s = prefix.to_string();
    while super::guard::in_holdout(&s) {
        s.push('x');
    }
    s
}

#[test]
fn chat_online_code_loaded_light_ask_pauses_instead_of_leaving() {
    let dir = setup_env(
        "c0117-light-or",
        true,
        true,
        false,
        Some(OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            is_free_tier: Some(true),
            free_daily_remaining: Some(25),
            ..OpenRouterQuota::default()
        }),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _code = CodeSessionGuard::set("code-session-1");
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("chat-light-or");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &ep,
        session: &ep,
        text: "hi there!",
        ctx_tokens: 400,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(d.paused(), "{:?}", d.route);
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "chat:code_holds_local"),
        "{:?}",
        d.route.rule_ids
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn chat_online_heavy_ask_with_free_openrouter_escalates_to_xai() {
    let dir = setup_env(
        "c0117-heavy-xai",
        true,
        true,
        false,
        Some(OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            is_free_tier: Some(true),
            free_daily_remaining: Some(25),
            ..OpenRouterQuota::default()
        }),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("chat-heavy-xai");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &ep,
        session: &ep,
        text: "think hard: design a fault-tolerant Raft consensus engine and analyze split-brain recovery",
        ctx_tokens: 2_500,
        needs_tools: true,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(
        d.route.model.starts_with("grok-"),
        "expected xAI grok-*, got {} rules={:?}",
        d.route.model,
        d.route.rule_ids
    );
    assert!(
        d.route.rule_ids.iter().any(|r| r == "chat:escalate"),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn chat_online_heavy_ask_with_paid_openrouter_credit_stays_on_openrouter() {
    let dir = setup_env(
        "c0117-heavy-or-paid",
        true,
        true,
        true,
        Some(OpenRouterQuota {
            state: OpenRouterState::Paid,
            is_free_tier: Some(false),
            limit_remaining_usd: Some(12.5),
            ..OpenRouterQuota::default()
        }),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let ep = non_holdout_session("chat-heavy-or-paid");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &ep,
        session: &ep,
        text: "think hard: design a fault-tolerant Raft consensus engine and analyze split-brain recovery",
        ctx_tokens: 2_500,
        needs_tools: true,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(
        d.route.model.starts_with("openrouter/"),
        "expected openrouter/*, got {} rules={:?}",
        d.route.model,
        d.route.rule_ids
    );
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "chat:openrouter_paid_stay"),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn chat_offline_code_holds_sidecar_returns_literal_message_without_touching_sidecar() {
    let dir = setup_env("c0117-offline-held", true, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _offline = ForceOffline::on();
    connectivity::sync_from_core();
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("chat-offline-held");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &ep,
        session: &ep,
        text: "hello",
        ctx_tokens: 200,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(d.paused(), "{:?}", d.route);
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "chat:code_holds_local"),
        "{:?}",
        d.route.rule_ids
    );
    assert_eq!(d.pause_text(), LITERAL_CODE_HOLDS_MSG);

    let req = ResponsesRequest {
        model: "grok-4.3".into(),
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("hello".into())],
        }],
        conversation_id: ep,
        effort: None,
        tools: Vec::new(),
        hosted_search: false,
        text_format: None,
        call_timeout: None,
    };
    let out = live::stream_routed(
        &DummyXai,
        &req,
        &CancelToken::new(),
        &mut |_| {},
        "chat:default",
    )
    .expect("plain message reply when Code holds sidecar");
    assert_eq!(out.text, LITERAL_CODE_HOLDS_MSG);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "sidecar must not be called"
    );
    assert_eq!(
        local_sidecar::holder(),
        Some(SidecarHolder::Code),
        "Code holder must remain intact"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn chat_offline_nothing_held_by_code_uses_local_fallback() {
    let dir = setup_env("c0117-offline-free", true, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(None);
    let _offline = ForceOffline::on();
    connectivity::sync_from_core();
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("chat-offline-free");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &ep,
        session: &ep,
        text: "hello",
        ctx_tokens: 200,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(!d.paused(), "{:?}", d.route);
    assert!(local::is_local(&d.route.model), "{:?}", d.route);
    assert!(
        d.route.rule_ids.iter().any(|r| r == "chat:local_fallback"),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn regression_code_tab_with_warm_runtime_keeps_warm_local_coding_first() {
    let dir = setup_env("c0117-code-warm", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _code = CodeSessionGuard::set("code-tab-0117");
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let call = RouteCall {
        provider: "xai",
        class: "code:edit-small",
        model: "grok-4.3",
        episode: "code-tab-0117",
        session: "code-tab-0117",
        text: "rename helper to parse_line",
        ctx_tokens: 600,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(
        local::is_local(&d.route.model),
        "project chat should still take warm local, got {} rules={:?}",
        d.route.model,
        d.route.rule_ids
    );
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "local:coding_first" || r == "size:warm_local"),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_busy_machine_sends_warm_local_code_turns_to_the_cloud() {
    let dir = setup_env("contended-code-warm", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _code = CodeSessionGuard::set("code-contended");
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::new(AtomicUsize::new(0)),
    })));
    let call = RouteCall {
        provider: "xai",
        class: "code:edit-small",
        model: "grok-4.3",
        episode: "code-contended",
        session: "code-contended",
        text: "rename helper to parse_line",
        ctx_tokens: 600,
        providers: true,
        ..RouteCall::default()
    };
    let calm = live::decide(&dir, &call, NOW);
    assert!(
        local::is_local(&calm.route.model),
        "{:?}",
        calm.route.rule_ids
    );

    let _busy = super::contention::ForceContendedGuard::set(true);
    let busy = live::decide(&dir, &call, NOW + 1);
    assert!(!busy.route.no_route);
    assert!(
        !local::is_local(&busy.route.model),
        "{:?}",
        busy.route.rule_ids
    );
    assert!(
        busy.route
            .rule_ids
            .iter()
            .any(|r| r == "auto:contended_online"),
        "{:?}",
        busy.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn live_path_chat_pauses_while_code_holds_local() {
    let dir = setup_env("c0117-live-path", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _code = CodeSessionGuard::set("code-live-0117");
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("chat-live-0117");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &ep,
        session: &ep,
        text: "quick question: what port is HTTP on?",
        ctx_tokens: 300,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    println!(
        "route-trace: provider={} model={} rules={:?}",
        d.route.provider, d.route.model, d.route.rule_ids
    );
    assert!(d.paused(), "{:?}", d.route);
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "chat:code_holds_local"),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn guard_table_every_chat_call_path_clears_code_and_warm_flags() {
    let dir = setup_env("c0117-guard-table", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _scope = TestSessionScope::enter();
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _code = CodeSessionGuard::set("code-other-session");
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));

    // Bind a separate Code session with code_local_only enabled.
    let proj = dir.join("code-proj");
    std::fs::create_dir_all(&proj).unwrap();
    save_settings(
        &dir,
        &proj,
        PanelSettings {
            code_local_only: true,
            ..PanelSettings::default()
        },
    )
    .unwrap();
    bind_session("code-other-session", &dir, Some(&proj));

    let cases = [
        ("chat_default_plain", "chat:default", "chat-1", "", "hello"),
        ("chat_quick", "chat:quick", "chat-2", "", "hey"),
        (
            "chat_reason",
            "chat:reason",
            "chat-3",
            "",
            "why does TCP use a three-way handshake?",
        ),
        (
            "chat_with_episode",
            "chat:default",
            "chat-4",
            "chat-4-ep",
            "tell me a joke",
        ),
        (
            "chat_default_tools",
            "chat:default",
            "chat-5",
            "",
            "check the latest release",
        ),
    ];

    for (label, class, session, episode, text) in cases {
        let ep = if episode.is_empty() {
            non_holdout_session(session)
        } else {
            non_holdout_session(episode)
        };
        let call = RouteCall {
            provider: "xai",
            class,
            model: "grok-4.3",
            episode: &ep,
            session,
            text,
            ctx_tokens: 400,
            needs_tools: label == "chat_default_tools",
            providers: true,
            ..RouteCall::default()
        };
        let d = live::decide_inspect(&dir, &call, NOW, |input| {
            assert!(
                !input.local_coding_first,
                "{label}: local_coding_first must be false"
            );
            assert!(
                !input.code_local_only,
                "{label}: code_local_only must be false"
            );
            assert!(
                input.chat_online_first,
                "{label}: chat_online_first must be true"
            );
        });
        if d.casual {
            assert!(d.paused(), "{label}: {:?}", d.route.rule_ids);
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn code_connector_ask_with_two_of_four_malformed_routes_online_without_touching_sidecar() {
    use nyx_core::model_registry::store::load_registry;
    use std::collections::BTreeMap;

    let dir = setup_env("c0119-conn-malformed", true, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let _mcp =
        crate::mcp::install_test_tools(&[("notion", "notion-search", "Search Notion", false)]);
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let _cg = CodeSessionGuard::set("code-conn-ep");

    // Record 2/4 malformed local tool calls on this Code session.
    for i in 0..4 {
        crate::route::session_metrics::note_local_tool(&dir, "code-conn-ep", i < 2, NOW + i as u64);
    }

    let mut reg = load_registry(&dir);
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::Local,
            vec![ModelMeta {
                id: "local:coder-30b".into(),
                tool_calling: Some(true),
                context_length: Some(32_000),
                ..ModelMeta::default()
            }],
        )],
        &[],
        1,
    );
    let profiles = BTreeMap::new();
    let table = super::table::RoutingTable::default();
    let mut input = super::RouteInput {
        provider: local::PROVIDER_LOCAL,
        class: "code:edit-small",
        current_model: "local:coder-30b",
        ctx_tokens: 2_000,
        needs_tools: true,
        code_local_only: true,
        local_coding_first: true,
        text: "use the notion connection to get my card",
        local: local::LocalGate {
            enabled: true,
            tier: "local:coder-30b".into(),
            connector_ask: Some(true),
            connector_malformed: super::session_metrics::malformed_over_threshold(
                &dir,
                "code-conn-ep",
            ),
            capacity: local::LocalCapacity {
                ready: true,
                level: nyx_core::local_governor::Level::Normal,
            },
            ..local::LocalGate::default()
        },
        ..super::RouteInput::default()
    };
    let routed = super::Router::choose(&input, &reg, &profiles, &table, NOW);
    assert!(
        routed.rule_ids.iter().any(|r| r == "code:connector_online"),
        "expected code:connector_online, got {:?}",
        routed.rule_ids
    );
    assert!(
        !local::is_local(&routed.model) && routed.provider != local::PROVIDER_LOCAL,
        "expected online route, got provider={} model={}",
        routed.provider,
        routed.model
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "sidecar must stay untouched"
    );
    assert_eq!(local_sidecar::holder(), Some(SidecarHolder::Code));

    // A pure Code ask with no connector stays local, unchanged.
    input.local.connector_ask = Some(false);
    input.text = "fix the parser in src/lib.rs";
    let local_code = super::Router::choose(&input, &reg, &profiles, &table, NOW);
    assert!(
        local::is_local(&local_code.model) && local_code.provider == local::PROVIDER_LOCAL,
        "non-connector Code ask must stay local, got provider={} model={} rules={:?}",
        local_code.provider,
        local_code.model,
        local_code.rule_ids
    );
    assert!(!local_code
        .rule_ids
        .iter()
        .any(|r| r == "code:connector_online"));

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn code_connector_ask_on_local_model_without_tool_support_routes_online() {
    use nyx_core::model_registry::store::load_registry;
    use std::collections::BTreeMap;

    let dir = setup_env("c0119-conn-notools", true, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let mut reg = load_registry(&dir);
    let non_local: Vec<_> = reg
        .models
        .keys()
        .filter(|id| !local::is_local(id))
        .cloned()
        .collect();
    reg.models.retain(|id, _| non_local.contains(id));
    let mut no_tools_meta = ModelMeta {
        id: "local:plain-model".into(),
        tool_calling: Some(false),
        context_length: Some(16_000),
        ..ModelMeta::default()
    };
    no_tools_meta.card.caps.tools = Some(0);
    reg.apply_refresh(
        &[Listing::new(SourceKind::Local, vec![no_tools_meta])],
        &[],
        1,
    );
    let profiles = BTreeMap::new();
    let table = super::table::RoutingTable::default();
    let input = super::RouteInput {
        provider: local::PROVIDER_LOCAL,
        class: "code:edit-small",
        current_model: "local:plain-model",
        ctx_tokens: 2_000,
        needs_tools: true,
        code_local_only: true,
        text: "use the notion connection to get my card",
        local: local::LocalGate {
            enabled: true,
            tier: "local:plain-model".into(),
            connector_ask: Some(true),
            capacity: local::LocalCapacity {
                ready: true,
                level: nyx_core::local_governor::Level::Normal,
            },
            ..local::LocalGate::default()
        },
        ..super::RouteInput::default()
    };
    let routed = super::Router::choose(&input, &reg, &profiles, &table, NOW);
    assert!(routed.rule_ids.iter().any(|r| r == "code:connector_online"));
    assert!(!local::is_local(&routed.model) && routed.provider != local::PROVIDER_LOCAL);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn auto_route_gaming_forces_online_zero_gpu_and_cancels_prewarm() {
    use super::gaming::ForceGamingGuard;
    use super::local_prewarm;

    let dir = setup_env("c01195-s1-gaming", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _gaming = ForceGamingGuard::set(Some(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    local_sidecar::tick_prewarm(&dir);
    assert!(local_prewarm::cancelled());

    let ep = non_holdout_session("auto-gaming-code");
    let _code = CodeSessionGuard::set(&ep);
    let call = RouteCall {
        provider: "xai",
        class: "code:edit-small",
        model: "grok-4.7",
        episode: &ep,
        session: &ep,
        text: "rename helper in src/lib.rs",
        ctx_tokens: 1_500,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(
        !local::is_local(&d.route.model) && d.route.provider != local::PROVIDER_LOCAL,
        "gaming must force online, got {:?} rules={:?}",
        d.route.model,
        d.route.rule_ids
    );
    assert!(
        d.route.rule_ids.iter().any(|r| r == "auto:gaming_online"),
        "{:?}",
        d.route.rule_ids
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn auto_route_offline_plus_gaming_pauses_without_gpu_load() {
    use super::auto_route::OFFLINE_GAMING_MSG;
    use super::gaming::ForceGamingGuard;

    let dir = setup_env("c01195-s1-off-game", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _gaming = ForceGamingGuard::set(Some(true));
    let _off = ForceOffline::on();
    connectivity::sync_from_core();
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));

    let ep = non_holdout_session("auto-off-game");
    let _code = CodeSessionGuard::set(&ep);
    let call = RouteCall {
        provider: "xai",
        class: "code:edit-small",
        model: "grok-4.7",
        episode: &ep,
        session: &ep,
        text: "edit src/main.rs",
        ctx_tokens: 1_500,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(d.paused(), "expected hold pause, got {:?}", d.route);
    assert!(
        d.route
            .rule_ids
            .iter()
            .any(|r| r == "auto:offline_gaming_hold"),
        "{:?}",
        d.route.rule_ids
    );
    assert_eq!(d.pause_text(), OFFLINE_GAMING_MSG);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn auto_route_respects_local_first_toggle_when_not_gaming() {
    use super::auto_route::is_active;
    use super::gaming::ForceGamingGuard;

    assert!(is_active(false));
    assert!(!is_active(true));

    let dir = setup_env("c01195-s1-local-first", true, true, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _scope = TestSessionScope::enter();
    let _gaming = ForceGamingGuard::set(Some(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));

    let proj = dir.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    save_settings(
        &dir,
        &proj,
        PanelSettings {
            code_local_only: true,
            ..PanelSettings::default()
        },
    )
    .unwrap();
    let ep = non_holdout_session("auto-local-first");
    let _code = CodeSessionGuard::set(&ep);
    bind_session(&ep, &dir, Some(&proj));

    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.7",
        episode: &ep,
        session: &ep,
        text: "fix bug in src/lib.rs",
        ctx_tokens: 1_500,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(
        local::is_local(&d.route.model),
        "local-first toggle must stay local, got {} rules={:?}",
        d.route.model,
        d.route.rule_ids
    );
    assert!(
        d.route.rule_ids.iter().any(|r| r == "code:local_only"),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Live Auto path that supersedes the dead `auto_route()` table in #3558/#3563.
fn subscriber_route(label: &str, warm: bool, text: &str) -> String {
    let dir = setup_env(
        label,
        true,
        true,
        false,
        Some(OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            is_free_tier: Some(true),
            free_daily_remaining: Some(25),
            ..OpenRouterQuota::default()
        }),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _on = warm.then(|| {
        ForceOn::with(Some(Arc::new(CountingLocalRt {
            calls: Arc::new(AtomicUsize::new(0)),
        })))
    });
    let ep = non_holdout_session(label);
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: XAI_MODEL,
        episode: &ep,
        session: &ep,
        text,
        ctx_tokens: 400,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert!(!d.route.no_route, "{:?}", d.route);
    let model = d.route.model.clone();
    let _ = std::fs::remove_dir_all(dir);
    model
}

#[test]
fn live_casual_small_ask_stays_local_then_free_and_hard_ask_goes_frontier() {
    let small = "what port is HTTP on?";
    let here = subscriber_route("live-sub-local", true, small);
    assert!(local::is_local(&here), "{here}");
    // No local runtime connected: free cloud before a frontier plan.
    assert_eq!(subscriber_route("live-sub-free", false, small), OR_FREE);
    let hard = "think hard: design a fault-tolerant Raft consensus engine and analyze split-brain recovery";
    assert_eq!(subscriber_route("live-sub-hard", true, hard), XAI_MODEL);
}

#[test]
fn live_non_casual_small_ask_takes_free_when_code_holds_the_gpu() {
    let dir = setup_env(
        "live-code-holds-free",
        true,
        true,
        false,
        Some(OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            is_free_tier: Some(true),
            free_daily_remaining: Some(25),
            ..OpenRouterQuota::default()
        }),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _holder = HolderGuard::set(Some(SidecarHolder::Code));
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("live-held-small");
    // Chat surface, but not casual light chat: a short research ask.
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: XAI_MODEL,
        episode: &ep,
        session: &ep,
        text: "summarize the tradeoffs between B-trees and LSM trees for a write-heavy database",
        ctx_tokens: 800,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert_eq!(
        d.route.model, OR_FREE,
        "code holding the GPU must take free cloud for a non-casual small ask, got {} rules={:?}",
        d.route.model, d.route.rule_ids
    );
    assert!(!d.route.rule_ids.iter().any(|r| r == "chat:code_holds_local"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn live_gaming_small_ask_takes_free_cloud_when_connected() {
    use super::gaming::ForceGamingGuard;

    let dir = setup_env(
        "live-game-free",
        true,
        true,
        false,
        Some(OpenRouterQuota {
            state: OpenRouterState::FreeOnly,
            is_free_tier: Some(true),
            free_daily_remaining: Some(25),
            ..OpenRouterQuota::default()
        }),
    );
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _gaming = ForceGamingGuard::set(Some(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("live-game-small");
    let _code = CodeSessionGuard::set(&ep);
    let call = RouteCall {
        provider: "xai",
        class: "code:edit-small",
        model: XAI_MODEL,
        episode: &ep,
        session: &ep,
        text: "rename helper in src/lib.rs",
        ctx_tokens: 1_500,
        providers: true,
        ..RouteCall::default()
    };
    let d = live::decide(&dir, &call, NOW);
    assert_eq!(
        d.route.model, OR_FREE,
        "gaming small ask must take free cloud, got {} rules={:?}",
        d.route.model, d.route.rule_ids
    );
    assert!(
        d.route.rule_ids.iter().any(|r| r == "auto:gaming_online"),
        "{:?}",
        d.route.rule_ids
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn live_no_cloud_connected_keeps_small_asks_local() {
    let dir = setup_env("live-no-cloud", false, false, false, None);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let calls = Arc::new(AtomicUsize::new(0));
    let _on = ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::clone(&calls),
    })));
    let ep = non_holdout_session("live-local-only");
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: XAI_MODEL,
        episode: &ep,
        session: &ep,
        text: "what port is HTTP on?",
        ctx_tokens: 400,
        providers: true,
        ..RouteCall::default()
    };
    let started = std::time::Instant::now();
    let d = live::decide(&dir, &call, NOW);
    let took = started.elapsed();
    assert!(
        local::is_local(&d.route.model),
        "no cloud connected must stay local, got {} rules={:?}",
        d.route.model,
        d.route.rule_ids
    );
    assert!(
        took < std::time::Duration::from_millis(50),
        "cached availability must not block the turn: {took:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}
