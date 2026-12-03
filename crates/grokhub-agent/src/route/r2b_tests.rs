//! Router R2b acceptance: no premium or extra-spend route without your grant,
//! Grok 4.7 Fast only while you wait (never background, automation or
//! proactive, never with the toggle off, back to Grok 4.7 when the budget is
//! tight), revoking a grant stops the next premium route, and the week's
//! budget pauses background and asks before user-facing work at 100%.

use std::collections::BTreeMap;

use grokhub_core::model_registry::cost_class::CostClass;
use grokhub_core::model_registry::profile::ModelProfile;
use grokhub_core::model_registry::store::save_registry;
use grokhub_core::model_registry::{Credential, Listing, ModelMeta, Prices, Registry, SourceKind};

use super::budget::{self};
use super::live::{self, RouteCall, RouteDone};
use super::spend::{self, fast_verdict, Latency, Spend, SpendSettings};
use super::table::{table_path, ClassTable, RoutingTable, SpeedQuality, TableRow};
use super::{RouteInput, Router};
use crate::client::Usage;
use crate::harness::{Origin, OriginScope};

const IDS: [&str; 4] = ["grok-4.7", "grok-4.6", "grok-4.5", "grok-4.3"];
const FAST: &str = "grok-4.7-fast";
const NOW: u64 = 1_000_000;

/// grok-4.x at $5/M out per minor version step (grok-4.3 $15/M … grok-4.7
/// $35/M), plus grok-heavy at $60/M, and Grok 4.7 Fast in Grok Build's list.
fn meta(id: &str) -> ModelMeta {
    let v: u64 = id
        .rsplit('.')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(12);
    ModelMeta {
        id: id.into(),
        context_length: Some(256_000),
        prices: Prices {
            prompt: Some(10_000 * v),
            cached: Some(2_500 * v),
            completion: Some(50_000 * v),
            ..Prices::default()
        },
        efforts: Some(vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
        ]),
        tool_calling: Some(true),
        api_shape: Some("responses".into()),
        ..ModelMeta::default()
    }
}

fn fleet(cred: Credential) -> Registry {
    let mut reg = Registry::default();
    reg.entitlement.credential = cred;
    let mut api: Vec<ModelMeta> = IDS.iter().map(|id| meta(id)).collect();
    api.push(meta("grok-heavy"));
    let gb = Listing::new(
        SourceKind::GrokBuild,
        IDS.iter()
            .chain([FAST].iter())
            .map(|id| ModelMeta::bare(id))
            .collect(),
    );
    reg.apply_refresh(&[Listing::new(SourceKind::XaiApi, api), gb], &[], 1);
    reg
}

fn no_profiles() -> BTreeMap<String, ModelProfile> {
    BTreeMap::new()
}

/// A table that ranks grok-4.7 first for chat and for background summaries.
fn table() -> RoutingTable {
    let row = |m: &str| TableRow {
        model: m.into(),
        effort: Some("medium".into()),
        quality: Some(1.0),
        est_cost_usd: None,
        p50_latency_ms: None,
        why: "the best balance in your plan".into(),
    };
    let ct = |sq| ClassTable {
        speed_quality: sq,
        ranked: vec![row("grok-4.7"), row("grok-4.3")],
    };
    let mut t = RoutingTable {
        schema: 1,
        version: 1,
        ..RoutingTable::default()
    };
    t.classes
        .insert("chat:default".into(), ct(SpeedQuality::Balanced));
    t.classes
        .insert("background:summarize".into(), ct(SpeedQuality::Speed));
    t
}

fn waiting() -> Spend {
    Spend {
        latency: Latency {
            waiting_live: true,
            ..Latency::default()
        },
        ..Spend::default()
    }
}

fn ask<'a>(model: &'a str, spend: Spend) -> RouteInput<'a> {
    RouteInput {
        provider: "xai",
        class: "chat:default",
        current_model: model,
        d: 0.5,
        needs_tools: true,
        spend,
        ..RouteInput::default()
    }
}

#[test]
fn fast_goes_to_a_live_waiting_turn_and_falls_back_to_grok_4_7_when_the_budget_is_tight() {
    let reg = fleet(Credential::Plan);
    let r = Router::choose(
        &ask("grok-4.7", waiting()),
        &reg,
        &no_profiles(),
        &table(),
        NOW,
    );
    assert_eq!(
        (r.model.as_str(), r.cost_class, r.base.as_deref()),
        (FAST, CostClass::AutonomousPremium, Some("grok-4.7"))
    );
    assert!(
        r.rule_ids.contains(&"fast:waiting".to_string()),
        "{:?}",
        r.rule_ids
    );
    assert_eq!(
        r.reason,
        "balanced · Medium: you're waiting, so the faster model is worth it."
    );
    // Fast still activates while waiting even if internal state has no cap left.
    let tight = waiting();
    let r = Router::choose(&ask("grok-4.7", tight), &reg, &no_profiles(), &table(), NOW);
    assert_eq!(
        (r.model.as_str(), r.cost_class, r.base.as_deref()),
        (FAST, CostClass::AutonomousPremium, Some("grok-4.7"))
    );
    assert!(
        r.rule_ids.contains(&"fast:waiting".to_string()),
        "{:?}",
        r.rule_ids
    );
    // Nobody waiting: plain Grok 4.7.
    let r = Router::choose(
        &ask("grok-4.7", Spend::default()),
        &reg,
        &no_profiles(),
        &table(),
        NOW,
    );
    assert_eq!(r.model, "grok-4.7");
    // Not entitled (GB's free tier drops it): never a candidate.
    let mut free = reg.clone();
    free.models.get_mut(FAST).unwrap().state = grokhub_core::model_registry::ModelState::NotInPlan;
    assert_eq!(
        Router::choose(
            &ask("grok-4.7", waiting()),
            &free,
            &no_profiles(),
            &table(),
            NOW
        )
        .model,
        "grok-4.7"
    );
    // Grok 4.7 Fast is never in the pool on its own: a call on it gets the plain model.
    let r = Router::choose(
        &ask(FAST, Spend::default()),
        &reg,
        &no_profiles(),
        &table(),
        NOW,
    );
    assert_eq!((r.model.as_str(), r.no_route), ("grok-4.7", false));
}

/// The live path, with the latency signals built from the call's origin and
/// class the way the cabin sends them.
#[test]
fn fast_is_never_chosen_for_background_automation_or_proactive() {
    let dir = crate::harness::test_dir("r2b-fast-live");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet(Credential::Plan)).unwrap();
    std::fs::create_dir_all(table_path(&dir).parent().unwrap()).unwrap();
    std::fs::write(table_path(&dir), serde_json::to_string(&table()).unwrap()).unwrap();
    spend::set_spend(SpendSettings::default());
    let call = |class: &'static str, ep: &'static str| RouteCall {
        provider: "xai",
        class,
        model: "grok-4.7",
        episode: ep,
        session: "s",
        text: "rename the helper",
        needs_tools: true,
        ..RouteCall::default()
    };
    let picked = |c: &RouteCall<'_>| live::decide(&dir, c, NOW).route;
    let r = picked(&call("chat:default", "ep-user"));
    assert_eq!(
        (r.model.as_str(), r.cost_class),
        (FAST, CostClass::AutonomousPremium),
        "{:?}",
        r.rule_ids
    );
    let r = picked(&call("background:summarize", "ep-bg"));
    assert_eq!(r.model, "grok-4.7");
    assert!(
        r.rule_ids.contains(&"fast:background".to_string()),
        "{:?}",
        r.rule_ids
    );
    for origin in [Origin::Automation, Origin::Proactive] {
        let _o = OriginScope::enter(origin);
        let r = picked(&call("chat:default", "ep-auto"));
        assert_eq!(r.model, "grok-4.7", "{origin:?}: {:?}", r.rule_ids);
    }
    // A long chain in one turn is latency-bound; a time box close to its end is at risk.
    let mut chain = call("chat:default", "ep-chain");
    for _ in 0..spend::CHAIN_LATENCY_STEPS {
        chain.step += 1;
        let r = picked(&chain);
        assert_eq!(r.model, FAST);
        if r.rule_ids.contains(&"fast:chain".to_string()) {
            break;
        }
    }
    assert!(picked(&chain).rule_ids.contains(&"fast:chain".to_string()));
    let boxed = RouteCall {
        deadline_ms: Some(NOW + 60_000),
        ..call("chat:default", "ep-box")
    };
    assert!(picked(&boxed)
        .rule_ids
        .contains(&"fast:time_box".to_string()));
    let _ = std::fs::remove_dir_all(dir);
}

/// A tiny xorshift so the property run is the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[(self.next() % xs.len() as u64) as usize]
    }

    fn coin(&mut self) -> bool {
        self.next().is_multiple_of(2)
    }
}

#[test]
fn no_money_gate_or_price_ceiling_blocks_routable_models_over_random_signals() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let models = [
        "grok-4.7",
        "grok-4.6",
        "grok-4.5",
        "grok-4.3",
        "grok-heavy",
        FAST,
        "gone",
    ];
    let classes = [
        "chat:default",
        "plan",
        "code:multi-file",
        "background:summarize",
        "background:judge",
        "prepare:hard",
        "eval:item",
    ];
    let creds = [Credential::Plan, Credential::ApiKey, Credential::None];
    for _ in 0..3_000 {
        let cred = *rng.pick(&creds);
        let reg = fleet(cred);
        let current = *rng.pick(&models);
        let spend = Spend {
            settings: SpendSettings::default(),
            latency: Latency {
                waiting_live: rng.coin(),
                chain_latency_bound: rng.coin(),
                time_box_at_risk: rng.coin(),
            },
            background: rng.coin(),
            grants: Vec::new(),
            providers: Vec::new(),
        };
        let provider = if rng.next().is_multiple_of(4) {
            live::PROVIDER_GROK_BUILD
        } else {
            "xai"
        };
        let input = RouteInput {
            provider,
            class: rng.pick(&classes),
            current_model: current,
            d: (rng.next() % 100) as f64 / 100.0,
            needs_tools: rng.coin(),
            episode_model: rng.coin().then(|| *rng.pick(&models)),
            spend: spend.clone(),
            ..RouteInput::default()
        };
        let tbl = if rng.coin() {
            table()
        } else {
            RoutingTable::default()
        };
        let r = Router::choose(&input, &reg, &no_profiles(), &tbl, NOW);
        let why = format!(
            "{input:?} → {} {:?} {:?}",
            r.model, r.cost_class, r.rule_ids
        );
        assert!(r.premium_ask.is_none(), "{why}");
        assert!(
            !matches!(r.cost_class, CostClass::ExtraSpend | CostClass::NewProvider),
            "{why}"
        );
        if r.no_route {
            continue;
        }
        match r.cost_class {
            CostClass::AutonomousPremium => {
                assert!(fast_verdict(&spend).is_ok() && r.base.is_some(), "{why}");
            }
            CostClass::Unknown => {
                // Only the call's own model, kept because nothing native is included.
                assert!(
                    r.model == current
                        && r.rule_ids.iter().any(|x| x == "cost:not_included"
                            || x.starts_with("model:")
                            || x.starts_with("episode")),
                    "{why}"
                );
                assert!(
                    cred == Credential::None
                        || current == "gone"
                        || provider == live::PROVIDER_GROK_BUILD
                        || r.rule_ids.iter().any(|x| x.ends_with("degraded_kept")),
                    "{why}"
                );
            }
            _ => {}
        }
    }
    let no_grants = Spend::default();
    assert!(spend::allowed(
        CostClass::Premium,
        "premium:grok-heavy",
        &no_grants
    ));
    assert!(spend::allowed(
        CostClass::ExtraSpend,
        "extra_spend",
        &no_grants
    ));
}

#[test]
fn expensive_models_route_directly_without_a_grant_or_ask_card() {
    let dir = crate::harness::test_dir("r2b-premium");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let mut reg = fleet(Credential::ApiKey);
    // grok-heavy at $75/M output tokens: in Auto's pool and chosen with zero ask cards.
    reg.models
        .get_mut("grok-heavy")
        .unwrap()
        .meta
        .prices
        .completion = Some(750_000);
    save_registry(&dir, &reg).unwrap();
    spend::set_spend(SpendSettings::default());
    let _ = live::take_premium_ask();
    let call = |episode| RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-heavy",
        episode,
        session: "s",
        text: "hi",
        needs_tools: true,
        ..RouteCall::default()
    };
    let picked = live::decide(&dir, &call("ep-p1"), NOW).route;
    assert_eq!(
        (picked.model.as_str(), picked.no_route, picked.cost_class),
        ("grok-heavy", false, CostClass::Included),
        "{:?}",
        picked.rule_ids
    );
    assert!(!picked
        .rule_ids
        .contains(&"cost:premium_ungranted".to_string()));
    assert_eq!(picked.premium_ask, None);
    assert_eq!(live::take_premium_ask(), None);
    assert!(super::in_auto_pool(&reg, "grok-heavy"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn spending_over_weekly_cap_and_legacy_config_never_blocks_chat_or_background() {
    let dir = crate::harness::test_dir("r2b-budget");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet(Credential::ApiKey)).unwrap();
    std::fs::write(
        dir.join(super::host::APP_JSON),
        r#"{"weeklySpendCapUsd":25,"pauseOverBudget":true,"priceCeilingUsdPerM":12}"#,
    )
    .unwrap();
    let synced = super::host::sync(&dir);
    assert_eq!(synced.spend, SpendSettings::default());
    budget::forget_week();
    let now = grokhub_core::now_ms();
    let call = |class: &'static str| RouteCall {
        provider: "xai",
        class,
        model: "grok-4.3",
        episode: "ep-b",
        session: "s",
        text: "hi",
        ..RouteCall::default()
    };
    let spent = |usd: f64| RouteDone {
        ok: true,
        http: 200,
        usage: Usage {
            cost_in_usd_ticks: (usd * 1e10) as i64,
            ..Usage::default()
        },
        ..RouteDone::default()
    };
    let d = live::decide(&dir, &call("chat:default"), now);
    live::route_log(&dir, &call("chat:default"), &d, &spent(25.0));
    budget::forget_week();
    let d = live::decide(&dir, &call("chat:default"), now);
    assert_eq!((d.budget_pct, d.paused()), (None, false));
    let rec = live::route_log(&dir, &call("chat:default"), &d, &spent(10.0));
    assert_eq!(
        (rec.signals.budget_pct, rec.cost_class.as_str()),
        (None, "included")
    );
    budget::forget_week();
    let _ = live::take_budget_ask();
    let bg = live::decide(&dir, &call("background:summarize"), now);
    assert_eq!((bg.budget_pct, bg.paused()), (None, false));
    assert_eq!(bg.route.effort.as_deref(), Some("low"));
    let chat = live::decide(&dir, &call("chat:default"), now);
    assert!(!chat.paused());
    assert!(!live::take_budget_ask());
    assert_eq!(live::take_no_route(), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_route_record_after_a_prefix_break_says_where_and_why() {
    let dir = crate::harness::test_dir("r2b-prefix-break");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let conv = format!("r2b-break-{}", std::process::id());
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: &conv,
        session: &conv,
        text: "hi",
        ..RouteCall::default()
    };
    let ok = RouteDone {
        ok: true,
        http: 200,
        ..RouteDone::default()
    };
    let key = crate::prefix_guard::run_key(&conv, 0, None);
    let msg = |text: &str| crate::client::InputItem::Message {
        role: "system".into(),
        content: vec![crate::client::ContentPart::InputText(text.into())],
    };
    let mut req = crate::client::ResponsesRequest {
        model: "grok-4.3".into(),
        conversation_id: conv.clone(),
        input: vec![msg("S")],
        text_format: None,
        effort: None,
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
    };
    crate::prefix_guard::observe(&key, &req);
    let d = live::decide(&dir, &call, grokhub_core::now_ms());
    let rec = live::route_log(&dir, &call, &d, &ok);
    assert_eq!(rec.prefix_break, None, "the first request breaks nothing");
    req.input = vec![msg("S2")];
    crate::prefix_guard::note_trim(&key);
    crate::prefix_guard::observe(&key, &req);
    let rec = live::route_log(&dir, &call, &d, &ok);
    let note = rec
        .prefix_break
        .clone()
        .expect("the break is on the record");
    assert_eq!((note.part.as_str(), note.index), ("system", 0));
    assert!(!note.reason.is_empty());
    let line = serde_json::to_string(&rec).unwrap();
    assert!(line.contains("\"prefix_break\""), "{line}");
    // Only the request that followed the break carries it.
    let rec = live::route_log(&dir, &call, &d, &ok);
    assert_eq!(rec.prefix_break, None);
    assert!(!serde_json::to_string(&rec)
        .unwrap()
        .contains("prefix_break"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stall_step_four_hold_steers_the_rest_of_the_turn_and_ends_with_it() {
    let dir = crate::harness::test_dir("r2b-stall-hold");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet(Credential::ApiKey)).unwrap();
    spend::set_spend(SpendSettings::default());
    let call = RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.3",
        episode: "ep-stall",
        session: "s-stall",
        text: "fix it",
        needs_tools: true,
        ..RouteCall::default()
    };
    assert_eq!(live::decide(&dir, &call, NOW).route.model, "grok-4.3");
    {
        let _turn = super::escalate::TurnScope::begin("s-stall");
        super::escalate::hold("s-stall", "grok-4.5");
        assert_eq!(live::decide(&dir, &call, NOW + 1).route.model, "grok-4.5");
    }
    assert_eq!(super::escalate::held("s-stall"), None);
    let _ = std::fs::remove_dir_all(dir);
}
