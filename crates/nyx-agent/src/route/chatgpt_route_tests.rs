//! ChatGPT plan and direct-provider Auto routing: lane eligibility, the
//! sensitive/consent gate, outage stand-in, cooldown, and frontier pin.

use std::collections::BTreeMap;

use nyx_core::model_registry::profile::ModelProfile;
use nyx_core::model_registry::store::save_registry;
use nyx_core::model_registry::{Credential, Listing, ModelMeta, Prices, Registry, SourceKind};

use super::live::{self, RouteCall};
use super::policy::{self, Fit};
use super::spend::Spend;
use super::table;
use super::PROVIDER_XAI;
use crate::client::ClientError;

const NOW: u64 = 2_000_000;
const PLAN: &str = "chatgpt/gpt-6.1-sol";
const GROK: &str = "grok-4.7";

fn plan_meta(id: &str) -> ModelMeta {
    let mut meta = ModelMeta::bare(id);
    meta.prices = Prices {
        prompt: Some(0),
        completion: Some(0),
        ..Prices::default()
    };
    meta.tool_calling = Some(true);
    meta.api_shape = Some("responses".into());
    meta.input_modalities = Some(vec!["text".into(), "image".into()]);
    meta.output_modalities = Some(vec!["text".into()]);
    meta
}

fn grok_meta() -> ModelMeta {
    ModelMeta {
        id: GROK.into(),
        context_length: Some(256_000),
        prices: Prices {
            prompt: Some(30_000),
            completion: Some(150_000),
            ..Prices::default()
        },
        efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
        tool_calling: Some(true),
        api_shape: Some("responses".into()),
        ..ModelMeta::default()
    }
}

fn registry_with(chatgpt: bool, grok: bool) -> Registry {
    let mut reg = Registry::default();
    reg.entitlement.credential = if grok {
        Credential::Plan
    } else {
        Credential::None
    };
    let mut listings = Vec::new();
    if grok {
        listings.push(Listing::new(SourceKind::XaiApi, vec![grok_meta()]));
    }
    if chatgpt {
        listings.push(Listing::new(SourceKind::ChatGptPlan, vec![plan_meta(PLAN)]));
    }
    if !listings.is_empty() {
        reg.apply_refresh(&listings, &[], 1);
    }
    reg
}

#[test]
fn reasoning_flag_keeps_chatgpt_and_dated_grok_on_balanced_lanes() {
    let mut chatgpt = registry_with(true, false);
    let rec = chatgpt.get(PLAN).expect("plan row");
    assert_eq!(rec.meta.reasoning, Some(true));
    assert!(
        rec.meta.efforts.as_ref().is_none_or(|e| e.is_empty()),
        "OpenAI plan profiles ship no effort menu: {:?}",
        rec.meta.efforts
    );
    let profiles: BTreeMap<String, ModelProfile> = BTreeMap::new();
    assert!(table::is_reasoning_model(&chatgpt, &profiles, PLAN));
    assert!(super::auto_ok(&chatgpt, &profiles, "chat:default", PLAN));

    let mut grok = Registry::default();
    grok.entitlement.credential = Credential::Plan;
    grok.apply_refresh(
        &[Listing::new(
            SourceKind::XaiApi,
            vec![ModelMeta {
                id: "grok-4.20-0309-reasoning".into(),
                context_length: Some(1_000_000),
                prices: Prices {
                    prompt: Some(12_500),
                    completion: Some(25_000),
                    ..Prices::default()
                },
                tool_calling: Some(true),
                ..ModelMeta::default()
            }],
        )],
        &[],
        1,
    );
    let rec = grok.get("grok-4.20-0309-reasoning").expect("grok row");
    assert_eq!(rec.meta.reasoning, Some(true));
    assert!(
        rec.meta.efforts.as_ref().is_none_or(|e| e.is_empty()),
        "{:?}",
        rec.meta.efforts
    );
    assert!(!nyx_core::accepts_reasoning_effort(
        "grok-4.20-0309-reasoning"
    ));
    assert!(table::is_reasoning_model(
        &grok,
        &profiles,
        "grok-4.20-0309-reasoning"
    ));
    assert!(super::auto_ok(
        &grok,
        &profiles,
        "chat:default",
        "grok-4.20-0309-reasoning"
    ));

    chatgpt.models.get_mut(PLAN).unwrap().meta.reasoning = Some(false);
    assert!(!table::is_reasoning_model(&chatgpt, &profiles, PLAN));
    assert!(!super::auto_ok(&chatgpt, &profiles, "chat:default", PLAN));
}

#[test]
fn frontier_models_are_heavy_and_stay_off_casual_pin() {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    let ids = [
        "openai/gpt-6.1-sol",
        "google/gemini-4-argon",
        "openai/gpt-6.3-astra",
        PLAN,
    ];
    let metas: Vec<ModelMeta> = ids
        .iter()
        .map(|id| {
            let mut m = ModelMeta::bare(id);
            m.prices = Prices {
                prompt: Some(20_000),
                completion: Some(100_000),
                ..Prices::default()
            };
            m.tool_calling = Some(true);
            m
        })
        .collect();
    reg.apply_refresh(&[Listing::new(SourceKind::OpenAiCompatible, metas)], &[], 1);
    for id in [
        "openai/gpt-6.1-sol",
        "google/gemini-4-argon",
        "openai/gpt-6.3-astra",
    ] {
        let rec = reg.get(id).unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(
            rec.meta.card.tier.as_deref(),
            Some("frontier"),
            "{id} tier {:?}",
            rec.meta.card.tier
        );
        assert!(super::is_heavy_tier(&reg, id), "{id} should be heavy");
    }
    let mut astra = Registry::default();
    astra.entitlement.credential = Credential::None;
    astra.apply_refresh(
        &[Listing::new(
            SourceKind::ChatGptPlan,
            vec![plan_meta("chatgpt/gpt-6.3-astra")],
        )],
        &[],
        1,
    );
    let rec = astra.get("chatgpt/gpt-6.3-astra").expect("plan astra");
    assert_eq!(rec.meta.card.tier.as_deref(), Some("frontier"));
    assert!(super::is_heavy_tier(&astra, "chatgpt/gpt-6.3-astra"));
}

#[test]
fn chatgpt_plan_needs_the_call_grant() {
    let reg = registry_with(true, false);
    let profiles = BTreeMap::new();
    let fit = Fit {
        needs_image: false,
        needs_tools: false,
        ctx_tokens: 100,
        grok_build: false,
    };
    assert!(!policy::approved(&reg, PLAN, false, &Spend::default()));
    assert!(policy::approved(
        &reg,
        PLAN,
        false,
        &Spend {
            chatgpt_plan: true,
            ..Spend::default()
        }
    ));
    assert!(!policy::fits(
        &reg,
        &profiles,
        PLAN,
        fit,
        &Spend::default(),
        NOW
    ));
}

#[test]
fn decide_and_outage_keep_chatgpt_off_without_a_usable_plan() {
    let dir = crate::harness::test_dir("chatgpt-route-gate");
    let reg = registry_with(true, true);
    save_registry(&dir, &reg).unwrap();

    let call = RouteCall {
        provider: PROVIDER_XAI,
        class: "chat:default",
        model: GROK,
        session: "s-chatgpt-gate",
        episode: "e-chatgpt-gate",
        text: "hello",
        providers: true,
        ..RouteCall::default()
    };
    let closed = live::decide(&dir, &call, NOW);
    assert_ne!(
        closed.route.model, PLAN,
        "unsigned plan must stay out: {:?}",
        closed.route.rule_ids
    );
    assert!(live::outage_stand_in(&dir, &call, NOW).is_none());

    crate::chatgpt_plan::install_signed_plan_for_tests(&dir);
    let open = live::decide(&dir, &call, NOW + 1);
    let stand_in = live::outage_stand_in(&dir, &call, NOW + 1);
    assert_eq!(
        stand_in.as_deref(),
        Some(PLAN),
        "usable plan should stand in: {open:?} {stand_in:?}"
    );

    let sensitive = RouteCall {
        sensitive: true,
        ..call
    };
    let gated = live::decide(&dir, &sensitive, NOW + 2);
    assert_ne!(
        gated.route.model, PLAN,
        "sensitive turn without a Sensitive grant must not pick the plan: {:?}",
        gated.route.rule_ids
    );
    assert!(live::outage_stand_in(&dir, &sensitive, NOW + 2).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plan_limit_and_ineligible_cool_down_and_capability_errors_do_not_fail_over() {
    let dir = crate::harness::test_dir("chatgpt-route-cool");
    let limit = ClientError::RateLimited {
        retry_after_secs: None,
        message: "ChatGPT plan usage limit reached.".into(),
    };
    let ineligible = ClientError::Auth {
        status: 403,
        message: "This ChatGPT account is not eligible.".into(),
    };
    let unsupported = ClientError::Protocol("This ChatGPT plan can't run that capability.".into());
    assert!(live::provider_fallible(&limit));
    assert!(live::provider_fallible(&ineligible));
    assert!(!live::provider_fallible(&unsupported));
    assert!(!unsupported.is_retryable());

    live::cool_down_for(&dir, PLAN, &limit, NOW);
    assert!(live::cooling(&dir, PLAN, NOW + 1));
    live::cool_down_for(&dir, PLAN, &ineligible, NOW + 10);
    assert!(live::cooling(&dir, PLAN, NOW + 11));
    assert!(
        live::cooling(&dir, "chatgpt/gpt-6-luna", NOW + 11),
        "403 cools the ChatGPT account, not xAI"
    );
    assert!(!live::cooling(&dir, GROK, NOW + 11));
    let _ = std::fs::remove_dir_all(&dir);
}
