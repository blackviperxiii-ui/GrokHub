//! Auto router acceptance: capability-aware picks, tier/effort rules, and the
//! redirected-flag fix. Pure unit tests, Windows-safe (no network).

use std::collections::BTreeMap;

use nyx_core::model_registry::model_id_stem;
use nyx_core::model_registry::profile::{EffortTiming, ModelProfile, ProbeResult};
use nyx_core::model_registry::{
    Credential, Listing, ModelMeta, ModelState, Prices, Registry, SourceKind,
};

use super::capabilities::{self, class_need};
use super::policy::{self, CLASS_TABLE};
use super::table::{self, build_table, EvalCache, SpeedQuality, TableInputs};
use super::{RouteInput, Router};

const NOW: u64 = 2_000_000;

fn meta(id: &str, reasoning: bool) -> ModelMeta {
    let v: u64 = id
        .rsplit('.')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    // Non-reasoning / mid / flagship price ladder so cost_efficiency differs.
    let prompt = if id.contains("non-reasoning") {
        8_000
    } else if id.contains("4.20") {
        20_000
    } else {
        10_000 * v.max(1)
    };
    ModelMeta {
        id: id.into(),
        context_length: Some(256_000),
        max_output: Some(32_000),
        prices: Prices {
            prompt: Some(prompt),
            cached: Some(prompt / 4),
            completion: Some(prompt * 5),
            long_context_threshold: Some(200_000),
            ..Prices::default()
        },
        efforts: reasoning
            .then(|| vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()]),
        tool_calling: Some(true),
        structured_output: Some(true),
        input_modalities: Some(vec!["text".into(), "image".into()]),
        api_shape: Some("responses".into()),
        ..ModelMeta::default()
    }
}

fn ok_probe() -> ProbeResult {
    ProbeResult {
        status: "ok".into(),
        tool_call: Some(true),
        json_mode: Some(true),
        caching: Some(true),
        cached_tokens: Some(768),
        efforts: vec![EffortTiming {
            effort: "medium".into(),
            measured: "probe".into(),
            reply_ms: Some(900),
            tokens_per_sec: Some(40),
        }],
        ..ProbeResult::default()
    }
}

fn plan_with(ids: &[&str]) -> (Registry, BTreeMap<String, ModelProfile>) {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    let metas: Vec<ModelMeta> = ids
        .iter()
        .map(|id| {
            let reasoning = !id.contains("non-reasoning");
            meta(id, reasoning)
        })
        .collect();
    let mut listing = Listing::new(SourceKind::XaiApi, metas);
    listing.tier = Some("SuperGrok Heavy".into());
    reg.apply_refresh(&[listing], &[], 1);
    let profiles = ids
        .iter()
        .map(|id| {
            let reasoning = !id.contains("non-reasoning");
            (
                id.to_string(),
                ModelProfile::build(&meta(id, reasoning), ok_probe(), 1),
            )
        })
        .collect();
    (reg, profiles)
}

fn ask<'a>(class: &'a str, model: &'a str) -> RouteInput<'a> {
    RouteInput {
        provider: "xai",
        class,
        current_model: model,
        current_effort: None,
        d: 0.5,
        needs_tools: !class.starts_with("background:") && class != "chat:quick",
        ..RouteInput::default()
    }
}

fn ask_text<'a>(class: &'a str, model: &'a str, text: &'a str, d: f64) -> RouteInput<'a> {
    RouteInput {
        text,
        d,
        needs_tools: true,
        ..ask(class, model)
    }
}

fn top_of(table: &table::RoutingTable, class: &str) -> String {
    table.rows(class)[0].model.clone()
}

#[test]
fn each_class_maps_to_its_tier_and_start_effort() {
    let want: &[(&str, SpeedQuality, &str)] = &[
        ("background:classify", SpeedQuality::Speed, "low"),
        ("background:triage", SpeedQuality::Speed, "low"),
        ("background:redact", SpeedQuality::Speed, "low"),
        ("background:summarize", SpeedQuality::Speed, "low"),
        ("background:compact", SpeedQuality::Speed, "low"),
        ("background:memory", SpeedQuality::Balanced, "low"),
        ("chat:quick", SpeedQuality::Speed, "low"),
        ("background:judge", SpeedQuality::Balanced, "low"),
        ("background:dream", SpeedQuality::Balanced, "low"),
        ("chat:default", SpeedQuality::Balanced, "medium"),
        ("chat:reason", SpeedQuality::Quality, "high"),
        ("code:edit-small", SpeedQuality::Balanced, "low"),
        ("plan", SpeedQuality::Quality, "high"),
        ("design", SpeedQuality::Quality, "high"),
        ("debug", SpeedQuality::Quality, "high"),
        ("desktop:soft", SpeedQuality::Balanced, "medium"),
        ("repair:diagnose", SpeedQuality::Quality, "high"),
        ("code:multi-file", SpeedQuality::Quality, "high"),
        ("prepare:hard", SpeedQuality::Quality, "high"),
        ("print_lab:autotune_review", SpeedQuality::Balanced, "low"),
    ];
    assert_eq!(want.len(), CLASS_TABLE.len());
    for (class, tier, start) in want {
        assert_eq!(SpeedQuality::of(class), *tier, "{class}");
        assert_eq!(policy::class_row(class).unwrap().start, *start, "{class}");
    }
    // Speed never pays for high: every speed class ceilings at medium or below.
    for row in CLASS_TABLE {
        if SpeedQuality::of(row.class) == SpeedQuality::Speed {
            let ceil = nyx_core::model_registry::EFFORT_LADDER
                .iter()
                .position(|e| *e == row.ceiling)
                .unwrap();
            let medium = nyx_core::model_registry::EFFORT_LADDER
                .iter()
                .position(|e| *e == "medium")
                .unwrap();
            assert!(ceil <= medium, "{} ceiling {}", row.class, row.ceiling);
        }
    }
}

#[test]
fn quality_and_balanced_never_pick_non_reasoning_and_speed_never_gets_high_effort() {
    let ids = [
        "grok-4.7",
        "grok-4.3",
        "grok-4.20-0309-reasoning",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg, profiles) = plan_with(&ids);
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    for row in CLASS_TABLE {
        let r = Router::choose(
            &ask(row.class, "grok-4.20-0309-non-reasoning"),
            &reg,
            &profiles,
            &table,
            NOW,
        );
        let need = class_need(row.class);
        if SpeedQuality::of(row.class).needs_reasoning() || need.require_reasoning {
            assert!(
                !r.model.contains("non-reasoning"),
                "{} → {}",
                row.class,
                r.model
            );
            assert!(
                table::is_reasoning_model(&reg, &profiles, &r.model),
                "{} → {}",
                row.class,
                r.model
            );
        }
        if SpeedQuality::of(row.class) == SpeedQuality::Speed {
            if let Some(e) = r.effort.as_deref() {
                let rung = nyx_core::model_registry::EFFORT_LADDER
                    .iter()
                    .position(|x| *x == e)
                    .unwrap();
                let medium = nyx_core::model_registry::EFFORT_LADDER
                    .iter()
                    .position(|x| *x == "medium")
                    .unwrap();
                assert!(rung <= medium, "{} effort {}", row.class, e);
            }
        }
        assert!(
            r.reason.contains(SpeedQuality::of(row.class).word()),
            "{} reason {}",
            row.class,
            r.reason
        );
    }
    for row in CLASS_TABLE {
        if SpeedQuality::of(row.class).needs_reasoning() || class_need(row.class).require_reasoning
        {
            assert!(
                table
                    .rows(row.class)
                    .iter()
                    .all(|r| !r.model.contains("non-reasoning")),
                "{}",
                row.class
            );
        }
    }
}

/// Literal pick diversity: given a mixed plan catalog, classes must not all
/// collapse to the same two model ids (the v11 failure mode).
#[test]
fn capability_fit_diversifies_picks_across_task_classes() {
    let ids = [
        "grok-4.7",
        "grok-4.5",
        "grok-4.3",
        "grok-4.20-0309-reasoning",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg, profiles) = plan_with(&ids);
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );

    // Speed / light work → cheapest fast non-reasoning.
    for class in [
        "background:triage",
        "background:redact",
        "background:summarize",
        "background:compact",
        "chat:quick",
    ] {
        assert_eq!(
            top_of(&table, class),
            "grok-4.20-0309-non-reasoning",
            "{class}"
        );
    }

    // Workhorse backgrounds / chat: mid reasoning, not flagship or non-reasoning.
    for class in [
        "background:memory",
        "background:judge",
        "background:dream",
        "chat:default",
        "code:edit-small",
    ] {
        assert_eq!(top_of(&table, class), "grok-4.20-0309-reasoning", "{class}");
    }

    // Multi-file prefers the coding-strong family; Flagship classes take 4.7.
    assert_eq!(top_of(&table, "code:multi-file"), "grok-4.3");
    assert_eq!(top_of(&table, "debug"), "grok-4.7");
    assert_eq!(top_of(&table, "prepare:hard"), "grok-4.7");
    assert_eq!(top_of(&table, "repair:diagnose"), "grok-4.7");
    assert_eq!(top_of(&table, "plan"), "grok-4.7");
    assert_eq!(
        table.classes["repair:diagnose"].speed_quality,
        SpeedQuality::Quality
    );

    let mut tops: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for row in CLASS_TABLE {
        tops.entry(top_of(&table, row.class))
            .or_default()
            .push(row.class);
    }
    // At least three distinct model ids across the table (was two in v11).
    assert!(
        tops.len() >= 3,
        "only {} distinct tops: {tops:?}",
        tops.len()
    );

    // Router::choose matches the table tops for these classes.
    for (class, want) in [
        ("background:triage", "grok-4.20-0309-non-reasoning"),
        ("background:memory", "grok-4.20-0309-reasoning"),
        ("chat:default", "grok-4.20-0309-reasoning"),
        ("code:multi-file", "grok-4.3"),
        ("debug", "grok-4.7"),
        ("plan", "grok-4.7"),
    ] {
        let r = Router::choose(&ask(class, "grok-4.5"), &reg, &profiles, &table, NOW);
        assert_eq!(r.model, want, "{class}");
    }
}

#[test]
fn adding_a_stronger_flagship_moves_reasoning_heavy_classes_not_speed() {
    let base = [
        "grok-4.3",
        "grok-4.5",
        "grok-4.7",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg, profiles) = plan_with(&base);
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    assert_eq!(top_of(&table, "debug"), "grok-4.7");
    assert_eq!(
        top_of(&table, "background:triage"),
        "grok-4.20-0309-non-reasoning"
    );

    let with8 = [
        "grok-4.3",
        "grok-4.5",
        "grok-4.7",
        "grok-4.8",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg8, profiles8) = plan_with(&with8);
    let table8 = build_table(
        &TableInputs {
            reg: &reg8,
            profiles: &profiles8,
        },
        &EvalCache::default(),
        NOW,
    );
    // Flagship reasoning classes (including repair) move to 4.8; speed and code-specialist stay put.
    assert_eq!(top_of(&table8, "debug"), "grok-4.8");
    assert_eq!(top_of(&table8, "prepare:hard"), "grok-4.8");
    assert_eq!(top_of(&table8, "repair:diagnose"), "grok-4.8");
    assert_eq!(
        top_of(&table8, "background:triage"),
        "grok-4.20-0309-non-reasoning"
    );
    assert_eq!(top_of(&table8, "code:multi-file"), "grok-4.3");
    let r = Router::choose(&ask("debug", "grok-4.7"), &reg8, &profiles8, &table8, NOW);
    assert_eq!(r.model, "grok-4.8");
}

#[test]
fn a_model_outside_the_plan_is_never_picked_even_when_plan_models_are_down() {
    let (mut reg, profiles) = plan_with(&["grok-4.7", "grok-4.6"]);
    let outside = meta("grok-4.8", true);
    reg.models.insert(
        "grok-4.8".into(),
        nyx_core::model_registry::ModelRecord {
            meta: outside.clone(),
            state: ModelState::NotInPlan,
            reason: "Not in your plan.".into(),
            ..nyx_core::model_registry::ModelRecord::default()
        },
    );
    let mut profiles = profiles;
    profiles.insert(
        "grok-4.8".into(),
        ModelProfile::build(&outside, ok_probe(), 1),
    );
    for id in ["grok-4.7", "grok-4.6"] {
        reg.models.get_mut(id).unwrap().state = ModelState::Quarantined;
    }
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    assert!(table
        .classes
        .values()
        .all(|c| c.ranked.iter().all(|r| r.model != "grok-4.8")));
    let r = Router::choose(&ask("plan", "grok-4.7"), &reg, &profiles, &table, NOW);
    assert_ne!(r.model, "grok-4.8");
    assert!(
        r.no_route || r.model == "grok-4.7" || r.model == "grok-4.6",
        "{}",
        r.model
    );
}

#[test]
fn dated_and_alias_response_ids_are_not_redirected() {
    assert_eq!(model_id_stem("grok-4.7"), "grok-4.7");
    assert_eq!(model_id_stem("grok-4.7-latest"), "grok-4.7");
    assert_eq!(model_id_stem("grok-4.7-0414"), "grok-4.7");
    assert_eq!(model_id_stem("grok-4.7-20260415"), "grok-4.7");
    let rec = nyx_core::model_registry::ModelRecord {
        meta: ModelMeta {
            id: "grok-4.7".into(),
            aliases: vec!["grok-4.7-latest".into()],
            ..ModelMeta::default()
        },
        state: ModelState::Live,
        ..nyx_core::model_registry::ModelRecord::default()
    };
    assert!(rec.answers_as("grok-4.7"));
    assert!(rec.answers_as("grok-4.7-latest"));
    assert!(rec.answers_as("grok-4.7-0414"));
    assert!(rec.answers_as("grok-4.7-20260415"));
    assert!(!rec.answers_as("grok-4.5"));
    let obs = nyx_core::model_registry::Observation {
        model: "grok-4.7".into(),
        ts_ms: 1,
        status: nyx_core::model_registry::CallStatus::Ok,
        latency_ms: 100,
        served_model: Some("grok-4.7-0414".into()),
        endpoint_ok: true,
        reasoning_tokens: 0,
        cost_ticks: 0,
        http: 200,
    };
    let mut reg = Registry::default();
    reg.models.insert("grok-4.7".into(), rec);
    let (events, _) = reg.fold(&[obs]);
    assert!(events.is_empty(), "{events:?}");
    assert_eq!(reg.get("grok-4.7").unwrap().state, ModelState::Live);
}

/// Hard rule: host repair must never land on a balanced/cheap/mid model when a
/// stronger reasoning model is on the plan.
#[test]
fn repair_diagnose_always_picks_the_strongest_reasoning_model() {
    let ids = [
        "grok-4.7",
        "grok-4.5",
        "grok-4.3",
        "grok-4.20-0309-reasoning",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg, profiles) = plan_with(&ids);
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    assert_eq!(SpeedQuality::of("repair:diagnose"), SpeedQuality::Quality);
    assert!(class_need("repair:diagnose").require_reasoning);
    assert_eq!(class_need("repair:diagnose").cost, 0);
    assert_eq!(class_need("repair:diagnose").speed, 0);
    assert_eq!(top_of(&table, "repair:diagnose"), "grok-4.7");
    assert_ne!(top_of(&table, "repair:diagnose"), "grok-4.3");
    assert_ne!(
        top_of(&table, "repair:diagnose"),
        "grok-4.20-0309-reasoning"
    );
    let r = Router::choose(
        &ask("repair:diagnose", "grok-4.20-0309-non-reasoning"),
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(r.model, "grok-4.7");
    assert!(r.reason.contains("quality"), "{}", r.reason);
    // Stronger flagship on the plan moves repair with it.
    let with8 = [
        "grok-4.7",
        "grok-4.8",
        "grok-4.3",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg8, profiles8) = plan_with(&with8);
    let table8 = build_table(
        &TableInputs {
            reg: &reg8,
            profiles: &profiles8,
        },
        &EvalCache::default(),
        NOW,
    );
    assert_eq!(top_of(&table8, "repair:diagnose"), "grok-4.8");
    let r8 = Router::choose(
        &ask("repair:diagnose", "grok-4.7"),
        &reg8,
        &profiles8,
        &table8,
        NOW,
    );
    assert_eq!(r8.model, "grok-4.8");
}

#[test]
fn high_risk_ask_escalates_off_chat_baseline_and_trivial_background_stays_cheap() {
    let ids = [
        "grok-4.7",
        "grok-4.3",
        "grok-4.20-0309-reasoning",
        "grok-4.20-0309-non-reasoning",
    ];
    let (reg, profiles) = plan_with(&ids);
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    // Baseline chat is mid workhorse.
    assert_eq!(top_of(&table, "chat:default"), "grok-4.20-0309-reasoning");
    // Host-risk ask escalates to strongest reasoning (built-in logic, no LLM).
    let hot = Router::choose(
        &ask_text(
            "chat:default",
            "grok-4.20-0309-reasoning",
            "Please sudo rm -rf /etc/old after backup — diagnose the boot issue",
            0.4,
        ),
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(hot.model, "grok-4.7");
    assert!(
        hot.rule_ids.iter().any(|r| r.starts_with("attn:escalate")),
        "{:?}",
        hot.rule_ids
    );
    assert!(
        hot.reason.contains("host") || hot.reason.contains("escalat"),
        "{}",
        hot.reason
    );

    // Trivial background stays on the cheap task model.
    let cold = Router::choose(
        &ask_text(
            "background:triage",
            "grok-4.7",
            "Label this line as bug or feature",
            0.1,
        ),
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(cold.model, "grok-4.20-0309-non-reasoning");
    assert!(!cold.rule_ids.iter().any(|r| r.starts_with("attn:escalate")));
}

/// SuperGrok-shaped plan: flagship + coding mid + non-reasoning speed slug
/// (no dated mid workhorse). Baselines must still reserve 4.7 for Flagship.
#[test]
fn supergrok_shaped_plan_baselines_reserve_flagship_for_quality() {
    let ids = ["grok-4.7", "grok-4.3", "grok-4.20-0309-non-reasoning"];
    let (reg, profiles) = plan_with(&ids);
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );

    for class in [
        "background:triage",
        "background:redact",
        "background:summarize",
        "background:compact",
        "chat:quick",
    ] {
        assert_eq!(
            top_of(&table, class),
            "grok-4.20-0309-non-reasoning",
            "{class}"
        );
    }
    // Workhorse: coding mid, not flagship.
    for class in [
        "background:memory",
        "background:judge",
        "background:dream",
        "chat:default",
        "code:edit-small",
        "desktop:soft",
    ] {
        assert_eq!(top_of(&table, class), "grok-4.3", "{class}");
    }
    assert_eq!(top_of(&table, "code:multi-file"), "grok-4.3");
    // Flagship: strongest reasoner — including repair:diagnose.
    for class in ["plan", "design", "debug", "prepare:hard", "repair:diagnose"] {
        assert_eq!(top_of(&table, class), "grok-4.7", "{class}");
    }

    let hot = Router::choose(
        &ask_text(
            "chat:default",
            "grok-4.3",
            "Please sudo rm -rf /etc/old after backup",
            0.4,
        ),
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(
        hot.model, "grok-4.7",
        "attention escalate still reaches flagship"
    );
}

#[test]
fn catalog_build_covers_every_live_plan_model() {
    let ids = ["grok-4.7", "grok-4.3", "grok-4.20-0309-non-reasoning"];
    let (reg, _) = plan_with(&ids);
    let cat = capabilities::build_catalog(&reg, NOW);
    assert_eq!(cat.seed_version, capabilities::SEED_VERSION);
    for id in ids {
        assert!(cat.entries.contains_key(id), "missing {id}");
        assert!(cat.entries[id].caps.speed > 0);
    }
    assert!(cat.entries["grok-4.3"].caps.code > cat.entries["grok-4.7"].caps.code);
}

fn ma_fleet() -> (
    Registry,
    BTreeMap<String, ModelProfile>,
    table::RoutingTable,
) {
    let ids = [
        "grok-4.7",
        "grok-4.3",
        "grok-4.20-0309-reasoning",
        "grok-4.20-0309-non-reasoning",
        "grok-4.20-multi-agent-0309",
    ];
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    let metas: Vec<ModelMeta> = ids
        .iter()
        .map(|id| {
            let reasoning = !id.contains("non-reasoning");
            let mut m = meta(id, reasoning);
            if super::is_multi_agent(id) {
                m.tool_calling = Some(false);
            }
            nyx_core::model_registry::card::fill(&mut m, &[SourceKind::XaiApi]);
            m
        })
        .collect();
    let mut listing = Listing::new(SourceKind::XaiApi, metas);
    listing.tier = Some("SuperGrok Heavy".into());
    reg.apply_refresh(&[listing], &[], 1);
    let profiles: BTreeMap<String, ModelProfile> = ids
        .iter()
        .map(|id| {
            let reasoning = !id.contains("non-reasoning");
            let mut m = meta(id, reasoning);
            if super::is_multi_agent(id) {
                m.tool_calling = Some(false);
            }
            (id.to_string(), ModelProfile::build(&m, ok_probe(), 1))
        })
        .collect();
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW,
    );
    (reg, profiles, table)
}

#[test]
fn multi_agent_never_enters_routing_table_or_casual_chat() {
    let (reg, profiles, table) = ma_fleet();
    for row in CLASS_TABLE {
        let models: Vec<&str> = table
            .rows(row.class)
            .iter()
            .map(|r| r.model.as_str())
            .collect();
        assert!(
            !models.iter().any(|m| super::is_multi_agent(m)),
            "multi-agent leaked into table class {}: {models:?}",
            row.class
        );
    }
    for text in [
        "hey!",
        "what is the capital of France?",
        "just chatting about weekend hobbies",
        "write a short poem about rain",
        "explain how a bicycle stays upright",
    ] {
        let read = super::ask::read(text, &super::ask::AskContext::default());
        let input = RouteInput {
            lane: Some(read.lane()),
            ask_kind: Some(read.kind),
            light_chat: read.light_chat(),
            chat_online_first: true,
            d: read.d,
            text,
            ..ask("chat:default", "grok-4.3")
        };
        let r = Router::choose(&input, &reg, &profiles, &table, NOW);
        assert!(
            !super::is_multi_agent(&r.model),
            "casual prompt {text:?} picked {} ({:?})",
            r.model,
            r.rule_ids
        );
        if matches!(
            read.kind,
            super::ask::AskKind::Greeting
                | super::ask::AskKind::QuickFact
                | super::ask::AskKind::Chat
                | super::ask::AskKind::Creative
        ) {
            assert!(
                !super::is_heavy_tier(&reg, &r.model),
                "casual prompt {text:?} picked heavy model {} ({:?})",
                r.model,
                r.rule_ids
            );
        }
    }
}

#[test]
fn casual_prompts_with_time_or_ambiguity_words_never_pick_multi_agent() {
    let (reg, profiles, table) = ma_fleet();
    for text in [
        "hey how is your day going today?",
        "any fun plans for 2026?",
        "maybe we should chat right now?",
        "currently just hanging out?",
        "this week feels slow, maybe talk about movies?",
    ] {
        let read = super::ask::read(text, &super::ask::AskContext::default());
        assert_ne!(
            read.kind,
            super::ask::AskKind::Research,
            "casual time prompt misclassified as Research: {text:?} ({:?})",
            read.rules
        );
        let input = RouteInput {
            lane: Some(read.lane()),
            ask_kind: Some(read.kind),
            light_chat: read.light_chat(),
            chat_online_first: true,
            d: read.d,
            text,
            ..ask("chat:default", "grok-4.3")
        };
        let r = Router::choose(&input, &reg, &profiles, &table, NOW);
        assert!(
            !super::is_multi_agent(&r.model),
            "prompt {text:?} picked multi-agent: {:?}",
            r.rule_ids
        );
        assert!(
            !r.rule_ids.iter().any(|x| x.starts_with("attn:escalate")),
            "casual ambiguity/question escalated on {text:?}: {:?}",
            r.rule_ids
        );
    }
}

#[test]
fn single_lookup_research_and_follow_ups_never_pick_multi_agent() {
    let (mut reg, profiles, table) = ma_fleet();
    if let Some(ma) = reg.models.get_mut("grok-4.20-multi-agent-0309") {
        ma.meta.card.caps.search = Some(99);
    }
    if let Some(g47) = reg.models.get_mut("grok-4.7") {
        g47.meta.card.caps.search = Some(96);
    }

    let lookup = "What are the patch notes for today's update?";
    let read = super::ask::read(lookup, &super::ask::AskContext::default());
    assert_eq!(read.kind, super::ask::AskKind::Research);
    assert!(!super::ask::is_deep_research(lookup));
    let input = RouteInput {
        lane: Some(read.lane()),
        ask_kind: Some(read.kind),
        light_chat: false,
        chat_online_first: true,
        needs_tools: false,
        d: read.d,
        text: lookup,
        ..ask("chat:default", "grok-4.3")
    };
    let r = Router::choose(&input, &reg, &profiles, &table, NOW);
    assert_eq!(r.model, "grok-4.7", "rules: {:?}", r.rule_ids);
    assert!(!super::is_multi_agent(&r.model));

    for follow in ["oh cool, thanks!", "what about the second one?"] {
        let fr = super::ask::read(
            follow,
            &super::ask::AskContext {
                prior: Some(super::ask::AskKind::Research),
                ..Default::default()
            },
        );
        assert_ne!(
            fr.kind,
            super::ask::AskKind::Research,
            "follow-up inherited Research: {follow:?} ({:?})",
            fr.rules
        );
        let fi = RouteInput {
            lane: Some(fr.lane()),
            ask_kind: Some(fr.kind),
            light_chat: fr.light_chat(),
            chat_online_first: true,
            needs_tools: false,
            d: fr.d,
            text: follow,
            ..ask("chat:default", "grok-4.3")
        };
        let picked = Router::choose(&fi, &reg, &profiles, &table, NOW);
        assert!(
            !super::is_multi_agent(&picked.model),
            "follow-up {follow:?} picked multi-agent: {:?}",
            picked.rule_ids
        );
    }
}

#[test]
fn casual_threads_at_16k_drop_back_off_multi_agent_and_heavy_tier() {
    let (reg, profiles, table) = ma_fleet();
    let casual = "thanks, sounds good";
    let read = super::ask::read(casual, &super::ask::AskContext::default());

    for pinned in ["grok-4.20-multi-agent-0309", "grok-4.7"] {
        let input = RouteInput {
            lane: Some(read.lane()),
            ask_kind: Some(read.kind),
            light_chat: true,
            chat_online_first: true,
            ctx_tokens: 20_000,
            episode_model: Some(pinned),
            pin_turns: Some(5),
            d: read.d,
            text: casual,
            ..ask("chat:default", pinned)
        };
        let r = Router::choose(&input, &reg, &profiles, &table, NOW);
        assert!(
            !super::is_multi_agent(&r.model) && !super::is_heavy_tier(&reg, &r.model),
            "16k pin on {pinned} did not drop back: {} ({:?})",
            r.model,
            r.rule_ids
        );
        assert!(
            r.rule_ids.iter().any(|x| x == "pin:drop_heavy"),
            "missing pin:drop_heavy for {pinned}: {:?}",
            r.rule_ids
        );
    }

    let dir = crate::harness::test_dir("auto-16k-drop");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &reg).unwrap();
    for (ep, pinned) in [
        ("ep-16k-ma", "grok-4.20-multi-agent-0309"),
        ("ep-16k-heavy", "grok-4.7"),
    ] {
        super::live::keep_session_model(ep, 1, pinned);
        let call = super::live::RouteCall {
            provider: "xai",
            class: "chat:default",
            model: pinned,
            episode: ep,
            session: ep,
            text: "hey, thanks",
            ctx_tokens: 20_000,
            needs_tools: true,
            ..super::live::RouteCall::default()
        };
        let d = super::live::decide(&dir, &call, NOW);
        assert!(
            !super::is_multi_agent(&d.route.model) && !super::is_heavy_tier(&reg, &d.route.model),
            "live 16k pin on {pinned} stayed on {} ({:?})",
            d.route.model,
            d.route.rule_ids
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn ten_similar_casual_turns_pick_the_exact_same_model() {
    let (mut reg, profiles, _) = ma_fleet();
    let dir = crate::harness::test_dir("auto-ten-casual");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    nyx_core::model_registry::store::save_registry(&dir, &reg).unwrap();
    let prompts = [
        "hey there",
        "how is it going",
        "nice weather",
        "just relaxing today",
        "good morning",
        "cool idea",
        "sounds fun",
        "tell me a quick joke",
        "what's a fun fact",
        "thanks for chatting",
    ];
    let mut picked = Vec::new();
    for (idx, text) in prompts.iter().enumerate() {
        let call = super::live::RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.3",
            episode: "ep-ten-casual",
            session: "ep-ten-casual",
            text,
            needs_tools: true,
            ..super::live::RouteCall::default()
        };
        let d = super::live::decide(&dir, &call, NOW + idx as u64 * 1_000);
        assert!(
            !super::is_multi_agent(&d.route.model),
            "turn {idx} {text:?} picked multi-agent"
        );
        picked.push(d.route.model);
    }
    assert!(
        picked.iter().all(|m| m == &picked[0]),
        "casual turns drifted across models: {picked:?}"
    );
    let _ = std::fs::remove_dir_all(dir);

    // Light-chat provider path stays on its session provider across tier flips
    // until that provider's quota is exhausted.
    let or_free_id = "openrouter/vendor/light-free:free";
    let or_paid_id = "openrouter/vendor/light-paid";
    let mut or_free = meta(or_free_id, false);
    or_free.prices = Prices {
        prompt: Some(0),
        completion: Some(0),
        ..Prices::default()
    };
    or_free.card.speed_tier = Some("fast".into());
    or_free.card.cost_efficiency = Some(100);
    let mut or_paid = meta(or_paid_id, false);
    or_paid.prices = Prices {
        prompt: Some(500),
        completion: Some(1_000),
        ..Prices::default()
    };
    or_paid.card.speed_tier = Some("fast".into());
    or_paid.card.cost_efficiency = Some(90);
    let or_listing = Listing::new(SourceKind::OpenAiCompatible, vec![or_free, or_paid]);
    reg.apply_refresh(&[or_listing], &[], 2);
    let table = table::RoutingTable::default();
    let spend = super::spend::Spend {
        providers: vec!["openrouter".into()],
        ..Default::default()
    };
    let mut quota_flipped = nyx_core::model_registry::quota::QuotaLedger::default();
    quota_flipped.openrouter.is_free_tier = Some(false);
    quota_flipped.openrouter.free_daily_remaining = Some(10);
    let stayed = Router::choose(
        &RouteInput {
            lane: Some("chat:quick"),
            ask_kind: Some(super::ask::AskKind::Chat),
            light_chat: true,
            light_provider: Some(nyx_core::model_registry::Route::OpenRouterFree),
            chat_online_first: true,
            needs_tools: false,
            quota: quota_flipped,
            spend: spend.clone(),
            text: "just chatting",
            ..ask("chat:default", "grok-4.3")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(stayed.model, or_free_id, "rules: {:?}", stayed.rule_ids);

    let mut quota_exhausted = nyx_core::model_registry::quota::QuotaLedger::default();
    quota_exhausted.openrouter.state = nyx_core::model_registry::quota::OpenRouterState::Paid;
    quota_exhausted.openrouter.is_free_tier = Some(false);
    quota_exhausted.openrouter.free_daily_remaining = Some(0);
    let switched = Router::choose(
        &RouteInput {
            lane: Some("chat:quick"),
            ask_kind: Some(super::ask::AskKind::Chat),
            light_chat: true,
            light_provider: Some(nyx_core::model_registry::Route::OpenRouterFree),
            chat_online_first: true,
            needs_tools: false,
            quota: quota_exhausted,
            spend,
            text: "just chatting",
            ..ask("chat:default", "grok-4.3")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_ne!(switched.model, or_free_id, "rules: {:?}", switched.rule_ids);
}

#[test]
fn deep_multi_angle_research_without_tools_may_pick_multi_agent_and_with_tools_blocks_it() {
    let (mut reg, profiles, table) = ma_fleet();
    if let Some(ma) = reg.models.get_mut("grok-4.20-multi-agent-0309") {
        ma.meta.card.caps.search = Some(99);
    }
    if let Some(g47) = reg.models.get_mut("grok-4.7") {
        g47.meta.card.caps.search = Some(96);
    }
    let prompt = "Do a deep dive research report comparing PostgreSQL, MySQL, and SQLite across durability, indexing, concurrency, and scaling";
    assert!(super::ask::is_deep_research(prompt));

    let no_tools = Router::choose(
        &RouteInput {
            lane: Some("chat:reason"),
            ask_kind: Some(super::ask::AskKind::Research),
            light_chat: false,
            chat_online_first: true,
            needs_tools: false,
            d: 0.75,
            text: prompt,
            ..ask("chat:default", "grok-4.3")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(
        no_tools.model, "grok-4.20-multi-agent-0309",
        "rules: {:?}",
        no_tools.rule_ids
    );

    let with_tools = Router::choose(
        &RouteInput {
            lane: Some("chat:reason"),
            ask_kind: Some(super::ask::AskKind::Research),
            light_chat: false,
            chat_online_first: true,
            needs_tools: true,
            d: 0.75,
            text: prompt,
            ..ask("chat:default", "grok-4.3")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert!(
        !super::is_multi_agent(&with_tools.model),
        "tools enabled must block multi-agent: {:?}",
        with_tools.rule_ids
    );
}

#[test]
fn explicit_user_pick_of_multi_agent_wins() {
    let (reg, profiles, table) = ma_fleet();
    for named in ["grok-4.20-multi-agent-0309", "multi-agent"] {
        let r = Router::choose(
            &RouteInput {
                lane: Some("chat:quick"),
                ask_kind: Some(super::ask::AskKind::Chat),
                light_chat: true,
                chat_online_first: true,
                named_model: Some(named),
                text: "hey there",
                ..ask("chat:default", "grok-4.3")
            },
            &reg,
            &profiles,
            &table,
            NOW,
        );
        assert_eq!(
            r.model, "grok-4.20-multi-agent-0309",
            "explicit pick {named:?} lost: {:?}",
            r.rule_ids
        );
    }

    let sized = Router::choose(
        &RouteInput {
            lane: Some("chat:quick"),
            ask_kind: Some(super::ask::AskKind::Chat),
            light_chat: true,
            chat_online_first: true,
            named_model: Some("grok-4.20-multi-agent-0309"),
            size: Some(super::sizing::SizeEstimate {
                size: super::sizing::TaskSize::Short,
                needs: super::sizing::SizeNeeds {
                    tools: true,
                    ..Default::default()
                },
                ..Default::default()
            }),
            text: "hey there",
            ..ask("chat:default", "grok-4.3")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(
        sized.model, "grok-4.20-multi-agent-0309",
        "explicit pick with size lost: {:?}",
        sized.rule_ids
    );
}

#[test]
fn gone_since_models_are_skipped_by_auto() {
    const NOW_2026: u64 = 1_800_000_000_000;
    let (mut reg, profiles, _) = ma_fleet();
    let gone_id = "openrouter/vendor/retired-fast";
    let live_id = "openrouter/vendor/live-fast";
    let mut gone = meta(gone_id, false);
    gone.card.gone_since = Some("2026-11-12".into());
    gone.card.speed_tier = Some("instant".into());
    gone.card.cost_efficiency = Some(100);
    gone.prices = Prices {
        prompt: Some(10),
        completion: Some(10),
        ..Prices::default()
    };
    let mut live = meta(live_id, false);
    live.card.speed_tier = Some("fast".into());
    live.card.cost_efficiency = Some(80);
    live.prices = Prices {
        prompt: Some(500),
        completion: Some(1_000),
        ..Prices::default()
    };
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::OpenAiCompatible,
            vec![gone.clone(), live.clone()],
        )],
        &[],
        2,
    );
    assert!(!super::in_auto_pool(&reg, gone_id));
    assert!(super::in_auto_pool(&reg, live_id));
    assert!(!super::providers::auto_pickable(
        gone_id,
        &gone,
        &super::providers::PickNeed {
            tools: false,
            reasoning: false,
            ctx_tokens: 0,
        }
    ));
    let table = build_table(
        &TableInputs {
            reg: &reg,
            profiles: &profiles,
        },
        &EvalCache::default(),
        NOW_2026,
    );
    for row in CLASS_TABLE {
        assert!(
            table.rows(row.class).iter().all(|r| r.model != gone_id),
            "gone model entered table class {}",
            row.class
        );
    }
    let spend = super::spend::Spend {
        providers: vec!["openrouter".into()],
        ..Default::default()
    };
    let r = Router::choose(
        &RouteInput {
            lane: Some("chat:quick"),
            ask_kind: Some(super::ask::AskKind::Chat),
            light_chat: true,
            chat_online_first: true,
            needs_tools: false,
            spend,
            text: "hey",
            ..ask("chat:default", "grok-4.3")
        },
        &reg,
        &profiles,
        &table,
        NOW_2026,
    );
    assert_eq!(r.model, live_id, "rules: {:?}", r.rule_ids);
}

#[test]
fn superseded_cloud_rows_cannot_split_auto_picks() {
    let paid = "openrouter/deepseek/deepseek-v4.1-flash-1214";
    let free = [
        "openrouter/recursive/flint-v1.1:free",
        "openrouter/z-ai/glm-5.3:free",
    ];
    let excluded = [
        "openrouter/deepseek/deepseek-v4.1-flash-1017",
        "openrouter/recursive/flint-v1.0:free",
        "openrouter/~recursive/flint-latest:free",
        "openrouter/~z-ai/glm-latest:free",
    ];
    let mut reg = Registry::default();
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::OpenAiCompatible,
            [paid]
                .iter()
                .chain(&free)
                .chain(&excluded)
                .map(|id| ModelMeta::bare(id))
                .collect(),
        )],
        &[],
        NOW,
    );
    assert!(excluded.iter().all(|id| reg.get(id).is_none()));
    let profiles = BTreeMap::new();
    let table = table::RoutingTable::default();
    let spend = super::spend::Spend {
        providers: vec!["openrouter".into()],
        ..Default::default()
    };
    let mut quota = nyx_core::model_registry::quota::QuotaLedger::default();
    quota.openrouter.state = nyx_core::model_registry::quota::OpenRouterState::Paid;
    quota.openrouter.is_free_tier = Some(false);
    quota.openrouter.free_daily_remaining = Some(0);
    let code = Router::choose(
        &RouteInput {
            lane: Some("code:edit-small"),
            ask_kind: Some(super::ask::AskKind::CodeSmall),
            spend: spend.clone(),
            quota,
            text: "write a function that adds two numbers",
            ..ask("code:edit-small", "grok-4.7")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert_eq!(code.model, paid, "rules: {:?}", code.rule_ids);
    let mut quota = nyx_core::model_registry::quota::QuotaLedger::default();
    quota.openrouter.state = nyx_core::model_registry::quota::OpenRouterState::FreeOnly;
    quota.openrouter.is_free_tier = Some(true);
    quota.openrouter.free_daily_remaining = Some(10);
    let quick = Router::choose(
        &RouteInput {
            lane: Some("chat:quick"),
            ask_kind: Some(super::ask::AskKind::Chat),
            light_chat: true,
            chat_online_first: true,
            needs_tools: false,
            spend,
            quota,
            text: "hello",
            ..ask("chat:default", "grok-4.7")
        },
        &reg,
        &profiles,
        &table,
        NOW,
    );
    assert!(
        free.contains(&quick.model.as_str()),
        "picked {}: {:?}",
        quick.model,
        quick.rule_ids
    );
}
