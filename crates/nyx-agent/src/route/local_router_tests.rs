//! Offline card PR E: router awareness — caps in tier_meta, escalate after
//! verify fail, cloud-down → local.

use std::collections::BTreeMap;
use std::sync::Arc;

use nyx_core::model_registry::profile::ModelProfile;
use nyx_core::model_registry::{
    Credential, Listing, ModelMeta, ModelState, Prices, Registry, SourceKind,
};

use serde_json::{json, Value};

use super::local::{self, ForceOn, LocalGate, LocalRuntime, TierCaps};
use super::spend::Spend;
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
        on_delta("hello");
        Ok("hello".into())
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
fn tier_meta_carries_bench_caps_without_claiming_tools() {
    local::set_caps(TierCaps {
        context: 8_192,
        eval_pass_rate: 1.0,
        tokens_per_sec: Some(42.0),
        first_token_ms: Some(120),
    });
    let m = local::tier_meta("local:small");
    assert_eq!(m.context_length, Some(8_192));
    // Chat tools (cabin web_search) are offered; eval pass rate is unrelated.
    assert_eq!(m.tool_calling, Some(true));
    let n = m.notice.expect("notice");
    assert!(
        n.text.contains("42.0") && n.text.contains("120") && n.text.contains("eval"),
        "{}",
        n.text
    );
    assert!(!n.text.contains("tools "), "{}", n.text);
    local::set_caps(TierCaps::default());
}

#[test]
fn online_escalates_to_cloud_after_local_verify_fail() {
    let reg = fleet();
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed_with_reason("local verifier did not pass");
    let mut gate = LocalGate::now(false, false, false);
    gate.offline = false;
    gate.local_verify_failed = true;
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let input = ask("chat:default", gate);
    let preview = Router::choose_shadow(&input, &reg, &profiles, &table, 10);
    assert_eq!(preview.model, "grok-4.7");
    assert!(
        local::local_verify_failed(),
        "a preview must not consume the verdict"
    );
    assert_eq!(
        local::local_verify_reason().as_deref(),
        Some("local verifier did not pass")
    );
    let r = Router::choose(&input, &reg, &profiles, &table, 10);
    assert_eq!(r.model, "grok-4.7");
    assert!(
        r.rule_ids.contains(&"local:escalate_verify".into()),
        "{:?}",
        r.rule_ids
    );
    assert_eq!(r.replaced.as_deref(), Some("local:small"));
    assert!(
        r.reason.contains("local") && r.reason.contains("grok-4.7"),
        "{}",
        r.reason
    );
    assert!(!local::local_verify_failed(), "flag cleared after escalate");
}

#[test]
fn cloud_down_falls_back_to_local_when_eligible() {
    let mut reg = fleet();
    // Quarantine the only cloud model so pick_model has nowhere to go.
    if let Some(row) = reg.models.get_mut("grok-4.7") {
        row.state = ModelState::Quarantined;
    }
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let mut gate = LocalGate::now(false, false, false);
    gate.offline = false;
    // Background summarize is eligible for local while online.
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let r = Router::choose(
        &ask("background:summarize", gate),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(r.model, "local:small");
    assert!(
        r.rule_ids.contains(&"local:cloud_down".into()),
        "{:?}",
        r.rule_ids
    );
    assert_eq!(r.provider, local::PROVIDER_LOCAL);
}

#[test]
fn escalate_verify_falls_back_to_local_when_cloud_down() {
    let mut reg = fleet();
    if let Some(row) = reg.models.get_mut("grok-4.7") {
        row.state = ModelState::Quarantined;
    }
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(true);
    let mut gate = LocalGate::now(false, false, false);
    gate.offline = false;
    gate.local_verify_failed = true;
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    // Chat is not local-eligible online — use background so cloud_down can fire.
    let r = Router::choose(
        &ask("background:summarize", gate),
        &reg,
        &profiles,
        &table,
        10,
    );
    assert_eq!(r.model, "local:small");
    assert!(
        r.rule_ids.contains(&"local:cloud_down".into()),
        "{:?}",
        r.rule_ids
    );
    assert!(
        !r.rule_ids.contains(&"local:escalate_verify".into()),
        "{:?}",
        r.rule_ids
    );
    assert!(
        !local::local_verify_failed(),
        "flag cleared after cloud_down fallback"
    );
}

#[test]
fn escalate_note_names_both_models() {
    let n = local::escalate_note("local:small", "grok-4.7");
    assert!(
        n.contains("local:small") && n.contains("grok-4.7") && n.contains("failed"),
        "{n}"
    );
}

#[test]
fn online_chat_uses_the_frontier_and_falls_back_to_local_only_when_no_cloud_model_can_answer() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let online = || {
        let mut gate = LocalGate::now(false, false, false);
        gate.offline = false;
        gate
    };
    // The cloud answers: the frontier model takes chat and background work.
    let up = fleet();
    for class in ["chat:default", "background:summarize"] {
        let r = Router::choose(&ask(class, online()), &up, &profiles, &table, 10);
        assert_eq!(r.model, "grok-4.7", "{class}");
    }
    // Every cloud model down: the device takes chat too, and says so.
    let mut down = fleet();
    down.models.get_mut("grok-4.7").unwrap().state = ModelState::Quarantined;
    let r = Router::choose(&ask("chat:default", online()), &down, &profiles, &table, 10);
    assert_eq!(r.model, "local:small");
    assert!(
        r.rule_ids.contains(&"local:cloud_down".into()),
        "{:?}",
        r.rule_ids
    );
    assert!(r.reason.contains("using local"), "{}", r.reason);
    // No sign-in or key: the device answers, and the note names why.
    let mut no_keys = fleet();
    no_keys.entitlement.credential = Credential::None;
    for class in ["chat:default", "background:summarize"] {
        let r = Router::choose(&ask(class, online()), &no_keys, &profiles, &table, 10);
        assert_eq!(r.model, "local:small", "{class}");
        assert!(
            r.rule_ids.contains(&"local:no_keys".into()),
            "{class}: {:?}",
            r.rule_ids
        );
        assert!(r.reason.contains("sign-in or key"), "{}", r.reason);
    }
    // Hard work never falls back to the device.
    let r = Router::choose(&ask("prepare:hard", online()), &down, &profiles, &table, 10);
    assert_ne!(r.model, "local:small");
}

fn online() -> LocalGate {
    let mut gate = LocalGate::now(false, false, false);
    gate.offline = false;
    gate
}

#[test]
fn hard_chat_never_falls_back_to_local_with_the_cloud_down() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let mut down = fleet();
    down.models.get_mut("grok-4.7").unwrap().state = ModelState::Quarantined;
    let mut hard = ask("chat:default", online());
    hard.d = 0.8;
    let r = Router::choose(&hard, &down, &profiles, &table, 10);
    assert_ne!(r.model, "local:small", "{:?}", r.rule_ids);
    assert!(
        !r.rule_ids.iter().any(|x| x.starts_with("local:")),
        "{:?}",
        r.rule_ids
    );
    // Nothing answers: the turn pauses until the cloud is back.
    assert!(r.no_route, "{:?}", r.rule_ids);
}

#[test]
fn with_no_sign_in_hard_chat_goes_to_the_device_but_prepare_hard_does_not() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let mut no_keys = fleet();
    no_keys.entitlement.credential = Credential::None;
    // No sign-in or key: the device is the only model there is, so a hard
    // chat goes there instead of failing at xAI.
    let mut hard = ask("chat:default", online());
    hard.d = 0.8;
    let r = Router::choose(&hard, &no_keys, &profiles, &table, 10);
    assert_eq!(
        (r.model.as_str(), r.no_route, r.provider.as_str()),
        ("local:small", false, local::PROVIDER_LOCAL),
        "{:?}",
        r.rule_ids
    );
    assert!(
        r.rule_ids.contains(&"local:no_keys".into()),
        "{:?}",
        r.rule_ids
    );
    // prepare:hard still never runs on the device.
    let r = Router::choose(
        &ask("prepare:hard", online()),
        &no_keys,
        &profiles,
        &table,
        10,
    );
    assert_ne!(r.model, "local:small", "{:?}", r.rule_ids);
    assert!(
        r.rule_ids.contains(&"cost:not_included".into()),
        "{:?}",
        r.rule_ids
    );
    // A step that offers a send, delete or credential tool stays off it too.
    let mut gate = online();
    gate.hard_tool = true;
    let r = Router::choose(&ask("chat:default", gate), &no_keys, &profiles, &table, 10);
    assert_ne!(r.model, "local:small", "{:?}", r.rule_ids);
}

#[test]
fn never_signed_in_and_online_chat_goes_to_the_installed_local_model() {
    // A fresh install: online, no sign-in or key ever, so the model list holds
    // only the device's tiers.
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::None;
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::Local,
            local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
        )],
        &[],
        1,
    );
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    for class in ["chat:default", "chat:quick", "background:summarize"] {
        let gate = online();
        assert!(!gate.offline, "{class}: online");
        let r = Router::choose(&ask(class, gate), &reg, &profiles, &table, 10);
        assert_eq!(
            (r.model.as_str(), r.no_route, r.provider.as_str()),
            ("local:small", false, local::PROVIDER_LOCAL),
            "{class}: {:?}",
            r.rule_ids
        );
        assert!(
            r.rule_ids.contains(&"local:no_keys".into()),
            "{class}: {:?}",
            r.rule_ids
        );
    }
}

#[test]
fn a_hard_step_that_failed_verify_never_goes_back_to_the_device_with_the_cloud_down() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(true);
    let mut gate = online();
    gate.local_verify_failed = true;
    let mut down = fleet();
    down.models.get_mut("grok-4.7").unwrap().state = ModelState::Quarantined;
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let mut hard = ask("background:summarize", gate);
    hard.d = 0.8;
    let r = Router::choose(&hard, &down, &profiles, &table, 10);
    assert_ne!(r.model, "local:small", "{:?}", r.rule_ids);
    assert!(
        !r.rule_ids.contains(&"local:cloud_down".into()),
        "{:?}",
        r.rule_ids
    );
    local::note_local_verify_failed(false);
}

#[test]
fn verify_escalation_with_no_keys_keeps_the_device() {
    let mut reg = fleet();
    reg.entitlement.credential = Credential::None;
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(true);
    let mut gate = online();
    gate.local_verify_failed = true;
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let r = Router::choose(&ask("chat:default", gate), &reg, &profiles, &table, 10);
    assert_eq!(r.model, "local:small", "{:?}", r.rule_ids);
    assert!(
        r.rule_ids.contains(&"local:no_keys".into()),
        "{:?}",
        r.rule_ids
    );
    assert!(
        !r.rule_ids.contains(&"local:escalate_verify".into()),
        "{:?}",
        r.rule_ids
    );
    assert_eq!(r.provider, local::PROVIDER_LOCAL);
    assert!(!local::local_verify_failed(), "flag cleared");
}

#[test]
fn no_keys_with_a_granted_provider_routes_to_that_provider() {
    const OR: &str = "openrouter/vendor/model";
    let mut reg = fleet();
    reg.entitlement.credential = Credential::None;
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![meta("grok-4.7")]),
            Listing::new(
                SourceKind::Local,
                local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
            ),
            Listing::new(SourceKind::OpenAiCompatible, vec![meta(OR)]),
        ],
        &[],
        2,
    );
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let granted = Spend {
        providers: vec!["openrouter".into()],
        ..Spend::default()
    };
    // Auto, with no sign-in: the provider you set up answers on its own key.
    let mut auto = ask("chat:default", online());
    auto.spend = granted.clone();
    let r = Router::choose(&auto, &reg, &profiles, &table, 10);
    assert_eq!(
        (r.provider.as_str(), r.model.as_str(), r.no_route),
        ("openrouter", OR, false),
        "{:?}",
        r.rule_ids
    );
    assert!(
        r.rule_ids.contains(&"provider:auto".into()),
        "{:?}",
        r.rule_ids
    );
    assert!(
        !r.rule_ids.iter().any(|x| x.starts_with("local:")),
        "{:?}",
        r.rule_ids
    );
    // With the verify flag set, it escalates there too.
    local::note_local_verify_failed(true);
    let mut verify = ask("chat:default", online());
    verify.local.local_verify_failed = true;
    verify.spend = granted;
    let r = Router::choose(&verify, &reg, &profiles, &table, 10);
    assert_eq!(r.model, OR, "{:?}", r.rule_ids);
    assert!(
        r.rule_ids.contains(&"local:escalate_verify".into()),
        "{:?}",
        r.rule_ids
    );
    // No grant for it: no cloud route, so the device answers.
    local::note_local_verify_failed(false);
    let ungranted = ask("chat:default", online());
    let r = Router::choose(&ungranted, &reg, &profiles, &table, 10);
    assert_eq!(r.model, "local:small", "{:?}", r.rule_ids);
    assert!(
        r.rule_ids.contains(&"local:no_keys".into()),
        "{:?}",
        r.rule_ids
    );
}

#[test]
fn an_expensive_model_routes_directly_without_asking_for_an_ok() {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::ApiKey;
    let mut pricey = meta("grok-4.7");
    // $75/M output: routes without any price-limit approval card or local downgrade.
    pricey.prices.completion = Some(750_000);
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::XaiApi, vec![pricey]),
            Listing::new(
                SourceKind::Local,
                local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
            ),
        ],
        &[],
        1,
    );
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    for class in ["chat:default", "background:summarize"] {
        let r = Router::choose(&ask(class, online()), &reg, &profiles, &table, 10);
        assert_eq!(r.model, "grok-4.7", "{class}: {:?}", r.rule_ids);
        assert!(
            !r.rule_ids.contains(&"local:cloud_down".into()),
            "{class}: {:?}",
            r.rule_ids
        );
    }
    // The same model actually down: the device is the last resort.
    reg.models.get_mut("grok-4.7").unwrap().state = ModelState::Quarantined;
    let r = Router::choose(&ask("chat:default", online()), &reg, &profiles, &table, 10);
    assert_eq!(r.model, "local:small", "{:?}", r.rule_ids);
    assert!(
        r.rule_ids.contains(&"local:cloud_down".into()),
        "{:?}",
        r.rule_ids
    );
}

#[test]
fn the_tier_escalation_bar_sends_harder_turns_to_a_frontier_model() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);
    let reg = fleet();
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let mut coding = ask("code:edit-small", online());
    coding.local_warm = true;
    coding.local_coding_first = true;
    coding.d = 0.6;
    coding.escalation_bar = Some(75);
    let kept = Router::choose(&coding, &reg, &profiles, &table, 10);
    assert_eq!(kept.model, "local:small", "{:?}", kept.rule_ids);
    coding.escalation_bar = Some(55);
    let up = Router::choose(&coding, &reg, &profiles, &table, 10);
    assert_eq!(up.model, "grok-4.7", "{:?}", up.rule_ids);
    let mut down = reg.clone();
    down.models.get_mut("grok-4.7").unwrap().state = ModelState::Quarantined;
    let fallback = Router::choose(&coding, &down, &profiles, &table, 10);
    assert_eq!(fallback.model, "local:small", "{:?}", fallback.rule_ids);
    let mut no_keys = reg.clone();
    no_keys.entitlement.credential = Credential::None;
    let mut chat = ask("chat:default", online());
    chat.d = 0.6;
    chat.local_warm = true;
    chat.light_chat = true;
    chat.size = Some(super::sizing::SizeEstimate {
        size: super::sizing::TaskSize::Tiny,
        ..Default::default()
    });
    chat.escalation_bar = Some(75);
    let kept = Router::choose(&chat, &reg, &profiles, &table, 10);
    assert!(
        kept.rule_ids.contains(&"size:warm_local".into()),
        "{:?}",
        kept.rule_ids
    );
    chat.escalation_bar = Some(55);
    let up = Router::choose(&chat, &reg, &profiles, &table, 10);
    assert_eq!(up.model, "grok-4.7", "{:?}", up.rule_ids);
    let fallback = Router::choose(&chat, &no_keys, &profiles, &table, 10);
    assert_eq!(fallback.model, "local:small", "{:?}", fallback.rule_ids);
}

#[test]
fn coding_first_tries_local_then_escalates_to_frontier_with_reason_and_usage_log() {
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);

    // 1. Coding turn with local_coding_first picks the local model first.
    let reg_grok = fleet();
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let mut coding = ask("code:edit-small", online());
    coding.local_warm = true;
    coding.local_coding_first = true;
    let first = Router::choose(&coding, &reg_grok, &profiles, &table, 10);
    assert_eq!(first.model, "local:small", "{:?}", first.rule_ids);
    assert_eq!(first.provider, local::PROVIDER_LOCAL);
    assert!(
        first.rule_ids.contains(&"local:coding_first".into()),
        "{:?}",
        first.rule_ids
    );
    assert!(
        first.reason.contains("local coding model first"),
        "{}",
        first.reason
    );
    let local_why = super::local_live::routing_reason(&first.rule_ids, None);
    assert!(
        local_why.contains("local coding model first"),
        "{local_why}"
    );

    // 2. After local verify exhausts, router escalates to Grok with the exact verify reason
    //    and emits an escalated Frontier event for the usage meter.
    local::note_local_verify_failed_with_reason(
        "verification failed after 3 attempts (cargo test)",
    );
    let mut esc_grok = ask("code:edit-small", online());
    esc_grok.local_warm = true;
    esc_grok.local_coding_first = true;
    esc_grok.local.local_verify_failed = true;
    let second = Router::choose(&esc_grok, &reg_grok, &profiles, &table, 10);
    assert_eq!(second.model, "grok-4.7", "{:?}", second.rule_ids);
    assert!(
        second.rule_ids.contains(&"local:escalate_verify".into()),
        "{:?}",
        second.rule_ids
    );
    assert!(
        second.reason.contains("local:small")
            && second.reason.contains("grok-4.7")
            && second
                .reason
                .contains("verification failed after 3 attempts (cargo test)"),
        "{}",
        second.reason
    );
    assert!(!local::local_verify_failed());
    assert!(local::local_verify_reason().is_none());

    let rec = super::log::RouteRecord {
        class: "code:edit-small".into(),
        chosen: super::log::Chosen {
            provider: second.provider.clone(),
            model: second.model.clone(),
            effort: None,
        },
        used: super::log::Chosen {
            provider: second.provider.clone(),
            model: second.model.clone(),
            effort: None,
        },
        rule_ids: second.rule_ids.clone(),
        reason: second.reason.clone(),
        outcome: Some(super::log::RouteOutcome {
            ok: true,
            tokens: super::log::RouteTokens {
                input: 1_200,
                cached: 0,
                out: 240,
                reasoning: 0,
            },
            cost_usd: 0.004,
            ..super::log::RouteOutcome::default()
        }),
        ..super::log::RouteRecord::default()
    };
    let ev = super::frontier_usage::event_from(&rec, "proj", 1_795_651_200_000, 0.004);
    assert_eq!(ev.lane, super::frontier_usage::Lane::Frontier);
    assert!(ev.escalated);
    assert_eq!(ev.reason, second.reason);
    assert!(ev.rules.contains(&"local:escalate_verify".to_string()));

    // 3. When only a configured Claude (Anthropic) frontier provider is available,
    //    failed verify escalates cleanly to Claude with the verify failure reason.
    const CLAUDE: &str = "anthropic/claude-sonnet-4-5";
    let mut reg_claude = Registry::default();
    reg_claude.entitlement.credential = Credential::None;
    reg_claude.apply_refresh(
        &[
            Listing::new(
                SourceKind::Local,
                local::TIERS.iter().map(|t| local::tier_meta(t)).collect(),
            ),
            Listing::new(SourceKind::Anthropic, vec![meta(CLAUDE)]),
        ],
        &[],
        2,
    );
    local::note_local_verify_failed_with_reason("verification failed after 3 attempts (npm test)");
    let mut esc_claude = ask("code:edit-small", online());
    esc_claude.local_warm = true;
    esc_claude.local_coding_first = true;
    esc_claude.local.local_verify_failed = true;
    esc_claude.spend = Spend {
        providers: vec!["anthropic".into()],
        ..Spend::default()
    };
    let claude_pick = Router::choose(&esc_claude, &reg_claude, &profiles, &table, 10);
    assert_eq!(claude_pick.model, CLAUDE, "{:?}", claude_pick.rule_ids);
    assert!(
        claude_pick
            .rule_ids
            .contains(&"local:escalate_verify".into()),
        "{:?}",
        claude_pick.rule_ids
    );
    assert!(
        claude_pick.reason.contains(CLAUDE)
            && claude_pick
                .reason
                .contains("verification failed after 3 attempts (npm test)"),
        "{}",
        claude_pick.reason
    );
    local::note_local_verify_failed(false);
}

#[test]
fn a_grok_sign_in_without_a_plan_is_skipped_for_the_device_with_no_failed_call() {
    use super::{grok_skip, live};
    use crate::client::ClientError;

    let dir = crate::harness::test_dir("grok-skip-route");
    grok_skip::forget_for_test(&dir);
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    let table = RoutingTable::default();
    let gate = || {
        let mut gate = LocalGate::now(false, false, false);
        gate.offline = false;
        gate
    };
    let reg = Arc::new(fleet());
    let pick =
        |view: &Registry| Router::choose(&ask("chat:default", gate()), view, &profiles, &table, 10);
    let _on = ForceOn::with(Some(Arc::new(FakeRt)));
    local::note_local_verify_failed(false);

    let before = live::paced(&dir, reg.clone(), 5);
    assert_eq!(before.entitlement.credential, Credential::Plan);
    assert_eq!(pick(&before).model, "grok-4.7");

    let refused = ClientError::KeyOffer {
        status: 403,
        message: "You have either run out of available resources or do not have an active Grok subscription.".into(),
    };
    grok_skip::note_failure(&dir, &refused, true, 10);

    let after = live::paced(&dir, reg.clone(), 20);
    assert_eq!(after.entitlement.credential, Credential::None);
    let r = pick(&after);
    assert_eq!(r.model, "local:small");
    assert!(
        r.rule_ids.contains(&"local:no_keys".into()),
        "{:?}",
        r.rule_ids
    );
    let other = crate::harness::test_dir("grok-skip-route-other");
    assert_eq!(
        live::paced(&other, reg.clone(), 20).entitlement.credential,
        Credential::Plan,
        "another config folder is not skipped"
    );
    assert_eq!(
        live::paced(&dir, reg.clone(), 10 + grok_skip::NO_SUBSCRIPTION_MS)
            .entitlement
            .credential,
        Credential::Plan,
        "Grok is tried again once the window ends"
    );
    grok_skip::clear(&dir);
    assert_eq!(
        live::paced(&dir, reg, 20).entitlement.credential,
        Credential::Plan,
        "a fresh sign-in clears the skip"
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(other);
}

#[test]
fn a_skipped_grok_account_with_no_other_route_is_still_tried() {
    use super::{grok_skip, live};
    use crate::client::ClientError;

    let dir = crate::harness::test_dir("grok-skip-alone");
    grok_skip::forget_for_test(&dir);
    let refused = ClientError::KeyOffer {
        status: 403,
        message: "do not have an active Grok subscription".into(),
    };
    grok_skip::note_failure(&dir, &refused, true, 10);
    let view = live::paced(&dir, Arc::new(fleet()), 20);
    assert_eq!(
        view.entitlement.credential,
        Credential::Plan,
        "with no device model or provider, the real reason must reach the person"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_local_turn_stopped_before_the_server_teaches_the_registry_nothing() {
    use nyx_core::model_registry::CallStatus;
    let call = super::live::RouteCall {
        provider: local::PROVIDER_LOCAL,
        class: "chat:default",
        model: "local:qwen3.8-flash-next",
        ..super::live::RouteCall::default()
    };
    let failed = |error: &str| super::live::RouteDone {
        error: error.into(),
        latency_ms: 2,
        ..super::live::RouteDone::default()
    };
    for error in [
        "The on-device model isn't installed.",
        "The model is on this computer, but it didn't start: the pinned model Qwen3.8-Flash-Next isn't on disk. It tries again on your next message.",
        "Use Local AI on this computer is turned off in Settings.",
        "The on-device model is unloading right now. Try again in a moment.",
        "Local paused: game or low power",
    ] {
        assert_eq!(super::live::observation(&call, &failed(error), 1_000), None, "{error}");
    }
    // The server answered with an error: that still counts.
    let obs = super::live::observation(&call, &failed("model stopped responding"), 1_000)
        .expect("a server failure is observed");
    assert_eq!(obs.status, CallStatus::Error);
    assert_eq!(obs.model, "local:qwen3.8-flash-next");
    // The same text from a cloud model is still that model's failure.
    let cloud = super::live::RouteCall {
        provider: "xai",
        model: "grok-4.7",
        ..call
    };
    assert!(super::live::observation(
        &cloud,
        &failed("The on-device model isn't installed."),
        1_000
    )
    .is_some());
}

#[test]
fn a_catalog_models_registry_card_carries_its_skills_and_a_bare_tier_has_none() {
    let qwen = nyx_core::local_setup::model_by_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m")
        .expect("catalog model");
    let s = nyx_core::local_skills::resolved(qwen);
    let card = local::catalog_model_meta(qwen).card;
    assert_eq!(
        (
            card.caps.chat,
            card.caps.code,
            card.caps.reasoning,
            card.caps.long_context,
            card.intelligence,
        ),
        (
            Some(s.chat),
            Some(s.code),
            Some(s.reason),
            Some(s.long),
            Some(s.quality),
        )
    );
    // The catalog says what a coder is for: its code score leads its chat.
    assert!(card.caps.code > card.caps.chat, "{:?}", card.caps);
    assert_eq!(card.caps.tools, None);
    assert_eq!(card.caps.search, Some(55));

    // A tier id has no catalog row: no scores, not zeros.
    let tier = local::tier_meta("local:tiny").card;
    assert_eq!(
        tier.caps,
        nyx_core::model_registry::CapabilityScores::default()
    );
    assert_eq!(tier.intelligence, None);
}

#[test]
fn bench_speed_lands_on_the_live_tiers_card_only() {
    local::set_caps(TierCaps {
        context: 8_192,
        eval_pass_rate: 1.0,
        tokens_per_sec: Some(41.6),
        first_token_ms: Some(350),
    });
    let live = local::live_tier();
    let other = local::TIERS
        .iter()
        .find(|t| **t != live)
        .expect("two tiers");
    let live_card = local::tier_meta(live).card;
    let other_card = local::tier_meta(other).card;
    local::set_caps(TierCaps::default());
    assert_eq!(
        (live_card.speed_tps, live_card.ttft_ms),
        (Some(42), Some(350))
    );
    assert_eq!((other_card.speed_tps, other_card.ttft_ms), (None, None));
}

#[test]
fn one_registry_gives_the_same_score_fields_for_a_cloud_and_a_local_model() {
    use nyx_core::model_registry::{CapabilityScores, ModelCard, RouterScores};
    let qwen = nyx_core::local_setup::model_by_id("nvidia-nemotron-labs-cascade-3-30b-a3b-q4_k_m")
        .expect("catalog model");
    let s = nyx_core::local_skills::resolved(qwen);
    let cloud = ModelMeta {
        card: ModelCard {
            caps: CapabilityScores {
                chat: Some(88),
                code: Some(91),
                reasoning: Some(95),
                search: Some(72),
                ..CapabilityScores::default()
            },
            intelligence: Some(70),
            speed_tps: Some(110),
            ..ModelCard::default()
        },
        ..ModelMeta::bare("acme/cloud-scored")
    };
    let mut reg = Registry::default();
    reg.apply_refresh(
        &[
            Listing::new(SourceKind::OpenAiCompatible, vec![cloud]),
            Listing::new(
                SourceKind::Local,
                vec![
                    local::catalog_model_meta(qwen),
                    local::tier_meta("local:tiny"),
                ],
            ),
        ],
        &[],
        1_000,
    );
    assert_eq!(
        reg.scores("acme/cloud-scored"),
        Some(RouterScores {
            speed_tps: Some(110),
            intelligence: Some(70),
            reasoning: Some(95),
            code: Some(91),
            search: Some(72),
            chat: Some(88),
        })
    );
    assert_eq!(
        reg.scores(qwen.id),
        Some(RouterScores {
            speed_tps: None,
            intelligence: Some(s.quality),
            reasoning: Some(s.reason),
            code: Some(s.code),
            search: Some(55),
            chat: Some(s.chat),
        })
    );
    assert_eq!(reg.scores("local:tiny"), Some(RouterScores::default()));
}
