//! The learner on real files: arms from the registry, the propensity log a
//! routed chat turn leaves when the next turn settles it, every feedback
//! signal, and a learned arm steering the route through the router's filters.
//! The pure choice and the offline estimators are in [`super::super::ask_eval`].

use std::collections::BTreeMap;

use nyx_core::model_registry::seed::seed_prices;
use nyx_core::model_registry::store::{save_registry, write_json};
use nyx_core::model_registry::{Credential, Listing, ModelMeta, Registry, SourceKind};

use super::*;
use crate::route::ask::{read, AskContext};
use crate::route::guard::in_holdout;
use crate::route::live::{self, RouteCall, RouteDone};

fn meta(id: &str, efforts: &[&str]) -> ModelMeta {
    ModelMeta {
        id: id.into(),
        context_length: Some(500_000),
        prices: seed_prices(id).unwrap(),
        efforts: Some(efforts.iter().map(|e| e.to_string()).collect()),
        tool_calling: Some(true),
        api_shape: Some("responses".into()),
        ..ModelMeta::default()
    }
}

/// grok-4.3 and grok-4.7 at their seed prices, on a plan.
fn fleet() -> Registry {
    let mut reg = Registry::default();
    reg.entitlement.credential = Credential::Plan;
    reg.apply_refresh(
        &[Listing::new(
            SourceKind::XaiApi,
            vec![
                meta("grok-4.3", &["none", "low", "medium", "high"]),
                meta("grok-4.7", &["low", "medium", "high", "xhigh"]),
            ],
        )],
        &[],
        1,
    );
    reg
}

fn chat<'a>(episode: &'a str, text: &'a str) -> RouteCall<'a> {
    RouteCall {
        provider: "xai",
        class: "chat:default",
        model: "grok-4.7",
        episode,
        session: episode,
        text,
        needs_tools: true,
        ..RouteCall::default()
    }
}

fn done(ticks: i64) -> RouteDone {
    let mut d = RouteDone {
        ok: true,
        http: 200,
        ..RouteDone::default()
    };
    d.usage.cost_in_usd_ticks = ticks;
    d
}

fn log_sent(dir: &Path, call: &RouteCall<'_>, d: &live::Decision, done: &RouteDone) {
    let model = d.send_model(call.model);
    let effort = d.send_effort(call.effort);
    let sent = RouteCall {
        model: &model,
        effort: effort.as_deref(),
        ..*call
    };
    live::route_log(dir, &sent, d, done);
}

fn turn(dir: &Path, call: &RouteCall<'_>, at: u64, ticks: i64) -> live::Decision {
    let d = live::decide(dir, call, at);
    log_sent(dir, call, &d, &done(ticks));
    d
}

#[test]
fn arms_come_from_the_registry_inside_the_lane_band() {
    let reg = fleet();
    let row = crate::route::policy::class_row("chat:default").unwrap();
    let input = RouteInput {
        class: "chat:default",
        needs_tools: true,
        ..RouteInput::default()
    };
    let profiles = BTreeMap::new();
    let t = arms(
        &reg,
        &profiles,
        &RoutingTable::default(),
        &input,
        "grok-4.3",
        rung("medium").unwrap(),
        Band::of(row, 0),
        80,
        1,
    );
    let ids: Vec<String> = t.arms.iter().map(ArmSpec::id).collect();
    assert_eq!(
        ids,
        [
            "grok-4.3@low",
            "grok-4.3@medium",
            "grok-4.7@low",
            "grok-4.7@medium",
            "grok-4.7@high",
            "grok-4.7@xhigh"
        ]
    );
    assert_eq!(t.arms[t.base].id(), "grok-4.3@medium");
    assert!(t.arms[2].strength > t.arms[0].strength);
    // A cheaper rung costs less; the other model pays for a cold cache.
    assert!(t.arms[0].cost_usd < t.arms[1].cost_usd);
    assert!(t.arms[3].cost_usd > t.arms[1].cost_usd);
    // A pinned long chat keeps its model unless the switch pays.
    let pinned = RouteInput {
        ctx_tokens: 120_000,
        pin_turns: Some(3),
        ..input.clone()
    };
    let t = arms(
        &reg,
        &profiles,
        &RoutingTable::default(),
        &pinned,
        "grok-4.3",
        rung("medium").unwrap(),
        Band::of(row, 0),
        80,
        1,
    );
    assert!(t.arms.iter().all(|a| a.model == "grok-4.3"), "{t:?}");
}

#[test]
fn a_settled_turn_logs_ids_and_probabilities_and_every_signal_moves_its_quality() {
    let dir = crate::harness::test_dir("bandit-log");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet()).unwrap();
    let ep = "bandit-ep-log";
    assert!(
        !in_holdout(ep),
        "{ep} sits in the holdout; pick another name"
    );
    let text = "fix the typo on line 3 of README.md";
    let first = turn(&dir, &chat(ep, text), 1_000, 2_000_000_000);
    assert!(
        read_log(&dir).is_empty(),
        "nothing settles before the next turn"
    );
    // You copied a code block from the answer, then moved on.
    note_copy(ep);
    turn(
        &dir,
        &chat(ep, "fix the typo on line 4 of README.md"),
        2_000,
        0,
    );
    let log = read_log(&dir);
    assert_eq!(log.len(), 1);
    let r = read(text, &AskContext::default());
    let base = arm_id(&first.route.model, first.route.effort.as_deref());
    assert_eq!(
        log[0],
        Line {
            at: 2_000,
            ctx: context(r.lane(), r.kind.id(), r.d),
            arm: base.clone(),
            base: base.clone(),
            p: 1.0,
            explore: false,
            guard: None,
            hold: false,
            q: 1.0,
            cost: 0.2,
            r: 0.8,
            shadow: BTreeMap::new(),
        }
    );
    let raw = std::fs::read_to_string(log_path(&dir)).unwrap();
    assert!(
        !raw.contains("ray tracing") && !raw.contains("shadows"),
        "{raw}"
    );
    // A redo says the last answer was wrong; a tool error read late is trouble.
    turn(
        &dir,
        &chat(
            ep,
            "that's wrong, try again: fix the typo on line 5 of README.md",
        ),
        3_000,
        0,
    );
    crate::route::ladder::note_tool_error();
    turn(
        &dir,
        &chat(ep, "ok and now the bounce light in src/light.rs?"),
        4_000,
        0,
    );
    let qs: Vec<f64> = read_log(&dir).iter().map(|l| l.q).collect();
    assert_eq!(qs[1..], [Q_REDO, Q_TROUBLE]);
    // A cancelled turn teaches nothing.
    let call = chat(ep, "and caustics in src/light.rs?");
    let d = live::decide(&dir, &call, 5_000);
    log_sent(
        &dir,
        &call,
        &d,
        &RouteDone {
            cancelled: true,
            ..RouteDone::default()
        },
    );
    turn(&dir, &chat(ep, "never mind"), 6_000, 0);
    let qs: Vec<f64> = read_log(&dir).iter().map(|l| l.q).collect();
    assert_eq!(qs, [1.0, Q_REDO, Q_TROUBLE, Q_MOVED_ON]);
    let state = load_state(&dir);
    assert_eq!(state.contexts.values().map(|c| c.settled).sum::<u32>(), 4);
    // The redo turn climbed to its own context; with no reported cost a turn
    // pays the arm's estimate ($0.01042 for medium on this small edit).
    let sum = state.contexts[&log[0].ctx].arms[&base].sum;
    // 14-day half-life decay between synthetic settle clocks (1s steps) nudges
    // early rewards slightly; keep the quality composition intact within 1e-5.
    assert!(
        (sum - (0.8 + 0.0 - 0.01042 + 0.8 - 0.01042)).abs() < 1e-5,
        "{sum}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// C10: a step that one of the run's own checks sent back (E4) is trouble,
/// so the turn settles at the trouble quality and the similar-turn bank
/// learns that it needed more.
#[test]
fn a_self_check_can_step_up_without_teaching_the_original_arm() {
    let dir = crate::harness::test_dir("bandit-low-check");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet()).unwrap();
    let ep = "bandit-ep-low-check";
    assert!(
        !in_holdout(ep),
        "{ep} sits in the holdout; pick another name"
    );
    let _ = crate::route::ladder::take_stage(true);
    let _ = crate::route::ladder::take_tool_errors();
    let text = "fix the typo on line 3 of README.md";
    let first = turn(&dir, &chat(ep, text), 1_000, 0);
    // The same turn's next step, after a check sent the model back.
    crate::route::ladder::note_low_check();
    let step = turn(&dir, &chat(ep, text), 1_500, 0);
    assert_eq!(
        (first.route.effort.as_deref(), step.route.effort.as_deref()),
        (Some("medium"), Some("high"))
    );
    assert!(step.route.rule_ids.iter().any(|rule| rule == "E4"));
    turn(
        &dir,
        &chat(ep, "fix the typo on line 4 of README.md"),
        2_000,
        0,
    );
    // There was real trouble, but the final result came from a different
    // effort arm. The original medium arm must not learn that result.
    assert!(read_log(&dir).is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_adult_turn_and_the_holdout_never_steer_and_only_the_holdout_is_logged() {
    let dir = crate::harness::test_dir("bandit-skip");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet()).unwrap();
    let ep = "bandit-ep-adult";
    assert!(!in_holdout(ep));
    turn(&dir, &chat(ep, "write me an nsfw sex scene"), 1_000, 0);
    turn(
        &dir,
        &chat(ep, "fix the typo on line 4 of README.md"),
        2_000,
        0,
    );
    assert!(read_log(&dir).is_empty());
    let held = (0..)
        .map(|i| format!("bandit-hold-{i}"))
        .find(|s| in_holdout(s))
        .unwrap();
    turn(
        &dir,
        &chat(&held, "fix the typo on line 3 of README.md"),
        3_000,
        0,
    );
    turn(
        &dir,
        &chat(&held, "fix the typo on line 4 of README.md"),
        4_000,
        0,
    );
    let log = read_log(&dir);
    assert_eq!(log.len(), 1);
    assert!(log[0].hold && log[0].arm.ends_with("@high") && log[0].p == 1.0);
    assert!(
        load_state(&dir).contexts.is_empty(),
        "the holdout teaches nothing"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_learned_arm_steers_the_route_through_the_router_and_logs_its_propensity() {
    let dir = crate::harness::test_dir("bandit-steer");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet()).unwrap();
    let ep = "bandit-ep-steer";
    assert!(!in_holdout(ep));
    let text = "Write a Rust function for binary search carefully with edge cases and corner cases";
    let r = read(text, &AskContext::default());
    let ctx = context(r.lane(), r.kind.id(), r.d);
    // Without history the read's route stands.
    let base = live::decide(&dir, &chat("bandit-ep-plain", text), 1_000).route;
    assert!(!base.rule_ids.iter().any(|x| x.starts_with("bandit:")));
    // Forty turns on the stronger model, one rung up, earned clearly more
    // than the read's arm. First-turn coding may still be steered; mid-
    // conversation stickiness (#3653) blocks later flips.
    assert_eq!(
        arm_id(&base.model, base.effort.as_deref()),
        "grok-4.3@medium"
    );
    let up = "grok-4.7@high".to_string();
    let mut state = State::default();
    for _ in 0..40 {
        state.learn(&ctx, &up, 1.0);
        state.learn(&ctx, &arm_id(&base.model, base.effort.as_deref()), 0.2);
    }
    write_json(&state_path(&dir), &state).unwrap();
    let call = chat(ep, text);
    let d = live::decide(&dir, &call, 2_000);
    assert_eq!(arm_id(&d.route.model, d.route.effort.as_deref()), up);
    assert!(
        d.route.rule_ids.iter().any(|x| x == LEARNED_RULE),
        "{:?}",
        d.route.rule_ids
    );
    // The turn's end reads back the task type and the arm that served it.
    assert_eq!(
        pending_arm(ep, 2_000),
        Some((r.kind.id().to_string(), up.clone()))
    );
    log_sent(&dir, &call, &d, &done(0));
    turn(
        &dir,
        &chat(ep, "fix the typo on line 4 of README.md"),
        3_000,
        0,
    );
    let log = read_log(&dir);
    assert_eq!(log.len(), 1);
    assert_eq!((log[0].arm.as_str(), log[0].explore), (up.as_str(), false));
    assert!(log[0].p > 0.9 && log[0].p <= 1.0, "{}", log[0].p);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn casual_chat_and_low_difficulty_turns_never_sample_bandit() {
    let dir = crate::harness::test_dir("bandit-no-sample-chat");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet()).unwrap();
    let ep = "bandit-ep-casual";
    assert!(!in_holdout(ep));
    let text = "fix the typo on line 3 of README.md";
    let r = read(text, &AskContext::default());
    let ctx = context(r.lane(), r.kind.id(), r.d);
    let base = live::decide(&dir, &chat("bandit-ep-casual-plain", text), 1_000).route;
    let up = "grok-4.7@high".to_string();
    let mut state = State::default();
    for _ in 0..40 {
        state.learn(&ctx, &up, 1.0);
        state.learn(&ctx, &arm_id(&base.model, base.effort.as_deref()), 0.2);
    }
    write_json(&state_path(&dir), &state).unwrap();
    let d = live::decide(&dir, &chat(ep, text), 2_000);
    assert_eq!(d.route.model, base.model);
    assert_eq!(d.route.effort, base.effort);
    assert!(
        !d.route
            .rule_ids
            .iter()
            .any(|x| x == LEARNED_RULE || x == EXPLORE_RULE),
        "{:?}",
        d.route.rule_ids
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pending_arm_never_names_a_stale_or_skipped_turn() {
    let steered = Pending {
        turn: 1,
        at: 5_000,
        ctx: "chat|code_small|d0".into(),
        arm: "grok-4.3@low".into(),
        ..Pending::default()
    };
    put("bandit-ep-arm", steered.clone());
    assert_eq!(
        pending_arm("bandit-ep-arm", 5_000),
        Some(("code_small".to_string(), "grok-4.3@low".to_string()))
    );
    // A turn that started after the learner's last pick is not that pick's.
    assert_eq!(pending_arm("bandit-ep-arm", 5_001), None);
    put(
        "bandit-ep-arm",
        Pending {
            skip: true,
            ..steered
        },
    );
    assert_eq!(pending_arm("bandit-ep-arm", 0), None);
    assert_eq!(pending_arm("bandit-ep-none", 0), None);
}

/// Two arms on the same rung, strength and cost (`a` the read's): `a`'s 200
/// settled turns averaged 0.80, `b`'s 0.75, and the context hasn't explored.
fn tied_pair() -> (Turn, Ctx) {
    let arm = |model: &str| ArmSpec {
        model: model.into(),
        rung: 3,
        strength: 5,
        provider: false,
        cost_usd: 0.0,
    };
    let seen = |q: f64| Stats {
        n: 200.0,
        sum: 200.0 * q,
        sumsq: 200.0 * q * q,
        updated_ms: 0,
    };
    let turn = Turn {
        arms: vec![arm("a"), arm("b")],
        base: 0,
        guard: None,
    };
    let mut ctx = Ctx::default();
    ctx.arms.insert(turn.arms[0].id(), seen(0.80));
    ctx.arms.insert(turn.arms[1].id(), seen(0.75));
    (turn, ctx)
}

#[test]
fn reactions_shift_a_tied_pick_only_past_the_gap_between_arms() {
    let (turn, ctx) = tied_pair();
    let a = turn.arms[0].id();
    let pick = |nudge: f64| {
        let bias = BTreeMap::from([(a.clone(), nudge)]);
        choose_with(&turn, &ctx, &bias, &mut Rng::new(7))
    };
    let none = choose(&turn, &ctx, &mut Rng::new(7));
    assert!(none.arm == 0 && none.p >= 0.9, "{none:?}");
    // One 😡 (-0.03) on `a`: still `a`.
    let angry = pick(-0.03);
    assert!(angry.arm == 0 && angry.p >= 0.9, "{angry:?}");
    // Three 👎 (-0.06): `b` takes over.
    let three = pick(-0.06);
    assert!(three.arm == 1 && three.p >= 0.9, "{three:?}");
}

#[test]
fn bias_never_unlocks_an_unproven_arm() {
    let (mut turn, mut ctx) = tied_pair();
    let c = ArmSpec {
        model: "c".into(),
        ..turn.arms[1].clone()
    };
    ctx.arms.insert(
        c.id(),
        Stats {
            n: 5.0,
            sum: 5.0,
            sumsq: 5.0,
            updated_ms: 0,
        },
    );
    turn.arms[1] = c.clone();
    let bias = BTreeMap::from([(c.id(), 0.30)]);
    for seed in 0..32 {
        let got = choose_with(&turn, &ctx, &bias, &mut Rng::new(seed));
        assert_eq!((got.arm, got.p), (0, 1.0), "seed {seed}");
    }
}

#[test]
fn pending_cap_evicts_oldest_instead_of_clearing_all() {
    let mut map = BTreeMap::new();
    for i in 0..PENDING_CAP {
        map.insert(
            format!("k{i}"),
            Pending {
                at: (i + 1) as u64,
                ..Pending::default()
            },
        );
    }
    evict_oldest_if_full(&mut map, "new-key");
    assert_eq!(map.len(), PENDING_CAP - 1);
    assert!(!map.contains_key("k0"));
    assert!(map.contains_key("k1"));
}

#[test]
fn comparisons_are_unserved_and_a_handoff_does_not_teach_the_initial_arm() {
    let dir = crate::harness::test_dir("route-comparison");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    save_registry(&dir, &fleet()).unwrap();
    let ep = (0..100)
        .map(|i| format!("route-compare-{i}"))
        .find(|key| !in_holdout(key))
        .unwrap();
    let call = chat(&ep, "fix the typo on line 3 of README.md");
    let first = live::decide(&dir, &call, 1_000);
    let comparison = first.comparison.as_ref().expect("first chat decision");
    assert!(comparison.cost_weighted.is_some());
    assert!(comparison.quality_weighted.is_some());
    assert!(!comparison.warm_local_eligible);
    let failed = RouteDone {
        http: 503,
        ..RouteDone::default()
    };
    let record = live::route_record(&dir, &call, &first, &failed);
    assert_eq!(
        record.execution,
        Some(crate::route::log::RouteExecution::Failed)
    );
    assert_eq!(record.comparison.as_ref(), Some(comparison));
    assert!(!serde_json::to_string(&record)
        .unwrap()
        .contains("quoting this fixture"));
    note_handoff(&ep, crate::route::ladder::turn_hash(call.text));
    log_sent(&dir, &call, &first, &done(0));
    turn(&dir, &chat(&ep, "What about planetary rings?"), 2_000, 0);
    assert!(read_log(&dir).is_empty());
}

#[test]
fn only_the_exact_served_arm_and_turn_are_used_for_learning() {
    use crate::route::log::Chosen;

    let key = "bandit-executed-arm";
    let used = Chosen {
        provider: "xai".into(),
        model: "grok-4.7".into(),
        effort: Some("med".into()),
    };
    let reset = || {
        put(
            key,
            Pending {
                turn: 7,
                arm: "grok-4.7@medium".into(),
                ..Pending::default()
            },
        )
    };
    reset();

    // A stale error cannot poison the current turn or add to its cost.
    note_call(
        key,
        6,
        &used,
        &RouteDone {
            ok: false,
            cancelled: true,
            ..done(9_000_000_000)
        },
    );
    note_call(key, 7, &used, &done(2_000_000_000));
    note_call(key, 7, &used, &done(1_000_000_000));
    let line = pending(|map| settle(&map[key], false, 8)).expect("same-arm reward");
    assert_eq!(line.cost, 0.3);

    for (model, effort, served) in [
        ("grok-4.3", "medium", None),
        ("grok-4.7", "high", None),
        ("grok-4.7", "medium", Some("grok-4.7-fast")),
    ] {
        reset();
        note_call(key, 7, &used, &done(0));
        let other = Chosen {
            model: model.into(),
            effort: Some(effort.into()),
            ..used.clone()
        };
        note_call(
            key,
            7,
            &other,
            &RouteDone {
                served_model: served.map(str::to_string),
                ..done(0)
            },
        );
        assert!(pending(|map| settle(&map[key], false, 8)).is_none());
    }

    let wire = Chosen {
        provider: "openrouter".into(),
        model: "openrouter/vendor/model".into(),
        effort: Some("low".into()),
    };
    assert!(matches_executed_arm(
        "openrouter/vendor/model@low",
        &wire,
        Some("vendor/model")
    ));
    assert!(!matches_executed_arm(
        "openrouter/vendor/model@low",
        &wire,
        Some("vendor/model-dated")
    ));
}

#[test]
fn pause_or_later_resume_discards_pending_observations() {
    let previous = Pending {
        generation: 4,
        calls: 1,
        ok: true,
        ..Default::default()
    };
    assert!(settle(&previous, false, 5_000).is_some());
    for generation in [None, Some(6)] {
        let mut map = [("prior".to_string(), previous.clone())].into();
        discard_stale(&mut map, generation);
        assert!(map.is_empty());
    }
    let mut map = [("prior".to_string(), previous)].into();
    discard_stale(&mut map, Some(4));
    assert_eq!(map.len(), 1);
}

#[test]
fn route_forget_hooks_clear_bandit_knn_and_feedback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).expect("models dir");
    std::fs::write(models.join(STATE_FILE), "{}").expect("bandit state");
    std::fs::write(models.join(LOG_FILE), "{}\n").expect("bandit log");
    std::fs::write(models.join(super::super::knn::BANK_FILE), "{}").expect("knn bank");
    std::fs::write(models.join(super::super::feedback::FEEDBACK_FILE), "{}").expect("feedback");

    super::super::register_learn_forget_hooks();
    let report = nyx_core::learn::hub::forget_learned_patterns_in(dir.path(), 123_456)
        .expect("forget_learned_patterns_in");
    assert!(report
        .cleared_stores
        .contains(&"route_learners".to_string()));
    assert!(!models.join(STATE_FILE).exists());
    assert!(!models.join(LOG_FILE).exists());
    assert!(!models.join(super::super::knn::BANK_FILE).exists());
    assert!(!models.join(super::super::feedback::FEEDBACK_FILE).exists());
}
