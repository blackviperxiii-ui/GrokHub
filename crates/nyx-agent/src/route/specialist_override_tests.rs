//! Specialist residency overrides: vision, structural coding, complex step-up /
//! drop-back, Quiet Hours, swap-log accuracy, and capability pick under the
//! residency lock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use nyx_core::hardware_tier::HardwareTier;
use nyx_core::local_setup::LocalModel;
use nyx_core::local_skills::TaskKind;
use nyx_core::model_registry::store::{load_registry, save_registry};
use nyx_core::model_registry::{Listing, ModelMeta, Prices, SourceKind};
use serde_json::Value;

use super::ask::{self, AskContext, AskKind};
use super::chat_online_first_tests::{
    non_holdout_session, setup_env, CountingLocalRt, HolderGuard,
};
use super::hardware_profiler::PlanForTests;
use super::light_start::{self, Pressure, Start, TaskClass, Tier};
use super::live::{self, RouteCall};
use super::local::{self, ForceOn};
use super::local_perf;
use super::local_scale::{self, Need, Scale};
use super::local_sidecar;
use super::local_swap::{self, Now, Plan, StandIn};
use super::local_task::{self, Marks};
use super::stages_tests::plan as hw_plan;
use super::sticky::{
    self, clear_all_residency, evaluate_residency, ResidencyDecision, ResidencyInput,
    ResidencyLane, ResidencyLockGuard, ResidencyPlannerAction, SwapTrigger,
    COMPLEX_DROP_BACK_TURNS, EVIDENCE_COMPLEX_DROP_BACK,
};

const LIGHT: &str = "gemma-4-e2b-it-abliterated-q4_k";
const MID: &str = "gemma-4-e4b-it-abliterated-q4_k";
const CODER: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const REASON: &str = "mistral-ministral3-8b-reasoning-q4_k_m";
const NOW: u64 = 1_700_000_000_000;

fn unix_secs() -> u64 {
    local_sidecar::unix_ms() / 1_000
}

fn llama_bin_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

fn catalog(id: &str) -> &'static LocalModel {
    nyx_core::local_setup::model_by_id(id).expect("catalog fixture")
}

fn file(id: &str) -> PathBuf {
    PathBuf::from("/models").join(catalog(id).file)
}

fn on_disk_of(ids: &[&str]) -> Vec<(&'static LocalModel, PathBuf)> {
    ids.iter().map(|id| (catalog(id), file(id))).collect()
}

fn huge_room() -> local_scale::Room {
    local_scale::Room {
        free_vram_mb: Some(48_000),
        free_ram_mb: 64_000,
        cpu_busy_pct: Some(10),
        on_battery: false,
        unified: false,
    }
}

fn with_room(room: local_scale::Room) -> Scale {
    Scale {
        room: Some(room),
        ..Scale::default()
    }
}

static NO_MARKS: Marks = Marks::new();

fn base_now<'a>(home: &'a Path, disk: &'a [(&'static LocalModel, PathBuf)]) -> Now<'a> {
    Now {
        home,
        loaded: None,
        on_disk: disk,
        loaded_paired: false,
        refused: &[],
        low_battery: false,
        kept_loaded: false,
        forced: false,
        in_flight: 0,
        background_in_flight: 0,
        secs_since_swap: u64::MAX,
        need: Need::Normal,
        scale: with_room(huge_room()),
        task: Some(TaskKind::Chat),
        dynamic: true,
        marks: &NO_MARKS,
        chat: None,
        explicit_pick: false,
        start: None,
        secs_since_use: 1,
        load_ms_per_gb: None,
        tier_model: None,
        engine_build: None,
        residency_lock: false,
    }
}

fn start_from_text(text: &str, turn: u64, picture: bool) -> Start {
    let classified = light_start::classify(&light_start::Turn {
        class: "chat:default",
        text,
        ctx_tokens: 200,
        coding: false,
        picture,
        prior_user: &[],
    });
    let mut start = light_start::start_for(classified, Pressure::Normal, false, false, 120, turn);
    start.structural_coding = classified.class == TaskClass::Coding
        || light_start::structural_coding_evidence(text, false);
    start
}

fn warm_device() -> ForceOn {
    ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::new(AtomicUsize::new(0)),
    })))
}

struct LiveHarness {
    dir: PathBuf,
    session: String,
    _plan: PlanForTests,
    _cfg: crate::perm::ConfigGuard,
    _holder: HolderGuard,
    _warm: ForceOn,
}

impl LiveHarness {
    fn new(label: &str, ids: &[&str]) -> Self {
        clear_all_residency();
        light_start::clear_pending_swap();
        live::clear_session_models_for_test();
        local_sidecar::stop_global();
        local_sidecar::set_quiet_hours(false);
        local_sidecar::set_keep_loaded(false);
        local_sidecar::clear_pending_step_up_for_test();
        local_sidecar::set_last_swap_secs_for_test(0);

        let dir = setup_env(label, true, false, false, None);
        let mut reg = load_registry(&dir);
        let mut rows: Vec<ModelMeta> = local::TIERS.iter().map(|t| local::tier_meta(t)).collect();
        for id in ids {
            rows.push(ModelMeta {
                id: (*id).into(),
                context_length: Some(8_192),
                tool_calling: Some(true),
                prices: Prices::default(),
                ..ModelMeta::default()
            });
        }
        reg.apply_refresh(&[Listing::new(SourceKind::Local, rows)], &[], 2);
        save_registry(&dir, &reg).unwrap();
        super::table::rebuild(&dir, None, true, NOW);

        let _plan = PlanForTests::set(hw_plan(HardwareTier::Tier1));
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _holder = HolderGuard::set(None);
        let _warm = warm_device();
        let session = non_holdout_session(label);
        Self {
            dir,
            session,
            _plan,
            _cfg,
            _holder,
            _warm,
        }
    }

    fn turn(&self, turn_id: u64, text: &str, images: u32, planned_tools: u32) -> live::Decision {
        let call = RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.3",
            session: &self.session,
            turn_id: Some(turn_id),
            text,
            ctx_tokens: 200,
            providers: true,
            needs_tools: true,
            needs_image: images > 0,
            images,
            planned_tools,
            ..RouteCall::default()
        };
        live::decide(&self.dir, &call, NOW + turn_id * 1_000)
    }
}

impl Drop for LiveHarness {
    fn drop(&mut self) {
        local_sidecar::set_quiet_hours(false);
        local_sidecar::clear_pending_step_up_for_test();
        local_sidecar::stop_global();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn setup_sidecar_dir(label: &str, ids: &[&str], active: &str) -> (PathBuf, Vec<(String, PathBuf)>) {
    let dir = crate::harness::test_dir(label);
    let bin_dir = dir.join("bin");
    let models_dir = dir.join("models");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(&models_dir).unwrap();
    std::fs::write(bin_dir.join(llama_bin_name()), b"fake-llama").unwrap();

    let mut paths = Vec::new();
    for id in ids {
        let m = catalog(id);
        let p = nyx_core::model_download::final_path(&models_dir, m);
        std::fs::write(&p, format!("gguf-{id}")).unwrap();
        if *id == active {
            nyx_core::model_download::activate(&models_dir, m).unwrap();
        }
        paths.push(((*id).to_string(), p));
    }
    local_sidecar::clear_paths_cache();
    (dir, paths)
}

fn seed_casual(id: &str, model: &str) {
    clear_all_residency();
    let _ = evaluate_residency(ResidencyInput {
        conversation_id: id,
        now_ms: 1_000,
        resident_model: Some(model),
        proposed_model: Some(model),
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
}

fn casual_input<'a>(
    id: &'a str,
    now_ms: u64,
    resident: &'a str,
    proposed: &'a str,
) -> ResidencyInput<'a> {
    ResidencyInput {
        conversation_id: id,
        now_ms,
        resident_model: Some(resident),
        proposed_model: Some(proposed),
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
    }
}

fn read_swap_lines(log_dir: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(log_dir.join(light_start::LOG_FILE)).unwrap_or_default();
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("routing.jsonl line"))
        .filter(|v| v.get("trigger").is_some())
        .collect()
}

#[test]
fn ac1_vision_required_overrides_lock_same_turn() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("spec-vision-path", &[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let seeing = [MID, LIGHT];

    // Turn 1: casual chat seeds the resident light model through live::decide.
    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let t1_text = "hey there";
    let r1 = ask::read(t1_text, &AskContext::default());
    assert!(r1.light_chat(), "expected casual light chat, got {r1:?}");
    assert_eq!(r1.kind, AskKind::Greeting);
    let d1 = h.turn(1, t1_text, 0, 0);
    assert_eq!(d1.route.provider, "local");
    assert_eq!(d1.route.model, LIGHT);

    // Turn 2: picture turn drives ask::read -> live::decide -> arm_residency_for_serve -> vision_plan.
    let t2_text = "what is in this photo?";
    let r2 = ask::read(
        t2_text,
        &AskContext {
            needs_image: true,
            ..AskContext::default()
        },
    );
    assert!(r2.light_chat(), "expected casual light chat, got {r2:?}");
    assert_eq!(r2.kind, AskKind::QuickFact);
    let d2 = h.turn(2, t2_text, 1, 0);
    assert_eq!(
        d2.route.provider, "local",
        "casual picture turn must not route to cloud"
    );
    let last2 = sticky::last_decision(&h.session).expect("residency decision");
    assert_eq!(last2.swap_trigger, Some(SwapTrigger::VisionRequired));
    assert!(!last2.keep_loaded);

    let g2 = local::arm_residency_for_serve("chat:default", &h.session);
    assert!(sticky::residency_locked());
    assert_eq!(
        sticky::residency_lock_override(),
        Some(SwapTrigger::VisionRequired)
    );
    let n2 = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start_from_text(t2_text, 2, true)),
        residency_lock: sticky::residency_locked(),
        secs_since_swap: 5,
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    match local_swap::vision_plan(&n2, &seeing).expect("vision swap under override") {
        Plan::Load { model, stand_in } => {
            let id = local_swap::catalog_for(&model).map(|m| m.id).unwrap_or("");
            assert!(seeing.contains(&id), "must pick a seeing fixture, got {id}");
            assert_eq!(
                id, MID,
                "same-turn vision swap should pick the best seeing model, not stay on StartLight"
            );
            assert!(
                stand_in.is_none() || stand_in == Some(StandIn::Vision),
                "{stand_in:?}"
            );
        }
        other => panic!("AC-1 expected Load, got {other:?}"),
    }
    drop(g2);

    // Turn 3: casual text turn with no image must hold the lock (vision_plan returns None, plan returns Keep).
    let t3_text = "cool thanks";
    let _d3 = h.turn(3, t3_text, 0, 0);
    let _g3 = local::arm_residency_for_serve("chat:default", &h.session);
    assert_eq!(sticky::residency_lock_override(), None);
    let n3 = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start_from_text(t3_text, 3, false)),
        residency_lock: sticky::residency_locked(),
        secs_since_swap: 5,
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    assert_eq!(local_swap::vision_plan(&n3, &seeing), None);
    assert_eq!(local_swap::plan(n3), Plan::Keep);
}

#[test]
fn ac2_no_vision_model_keeps_fallback_no_crash() {
    seed_casual("spec-novision", LIGHT);
    let mut next = casual_input("spec-novision", 2_000, LIGHT, LIGHT);
    next.vision_required = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::VisionRequired));
    let disk = on_disk_of(&[LIGHT, CODER]);
    let light = file(LIGHT);
    let home = file(LIGHT);
    let _g = ResidencyLockGuard::arm(&d);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: true,
        ..base_now(&home, &disk)
    };
    assert_eq!(local_swap::vision_plan(&n, &[]), None);
    assert_eq!(local_swap::plan(n), Plan::Keep);
}

#[test]
fn ac3_structural_coding_swaps_first_turn_via_task_class() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("spec-code-path", &[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let disk = on_disk_of(&[LIGHT, MID, CODER]);

    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let d1 = h.turn(1, "hey there", 0, 0);
    assert_eq!(d1.route.provider, "local");
    assert_eq!(d1.route.model, LIGHT);

    let code_text = "Fix the borrow error in crates/nyx-agent/src/route/sticky.rs:\n```rust\npub fn f(x: &str) -> String { x.to_string() }\n```";
    let read = ask::read(code_text, &AskContext::default());
    assert!(
        read.structural,
        "code prompt must carry structural evidence"
    );
    assert!(!read.keyword_only);

    let _d2 = h.turn(2, code_text, 0, 0);
    let last2 = sticky::last_decision(&h.session).expect("coding decision");
    assert_eq!(last2.swap_trigger, Some(SwapTrigger::TaskClassSustained));
    assert_eq!(last2.evidence, "structural");
    assert!(!last2.keep_loaded);

    let _g = local::arm_residency_for_serve("chat:default", &h.session);
    assert!(!sticky::residency_locked());
    let start = start_from_text(code_text, 2, false);
    assert!(start.structural_coding);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start),
        task: local::turn_kind("chat:default", 200, code_text, false),
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        engine_build: Some(13_695),
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    match local_swap::plan(n) {
        Plan::Load { model, stand_in } | Plan::Later { model, stand_in } => {
            assert_eq!(model, file(CODER));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("AC-3 structural coding must swap on first turn, got {other:?}"),
    }
}

#[test]
fn ac4_phrasing_only_never_swaps_under_lock() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("spec-phrase-path", &[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let disk = on_disk_of(&[LIGHT, MID, CODER]);

    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let _ = h.turn(1, "hey", 0, 0);

    for (idx, text) in [
        "why is this slow",
        "plan my day",
        "how would you design a birdhouse",
    ]
    .iter()
    .enumerate()
    {
        let turn = (idx + 2) as u64;
        let read = ask::read(text, &AskContext::default());
        assert!(
            !read.structural,
            "phrasing-only must not be structural: {text}"
        );
        let d = h.turn(turn, text, 0, 0);
        assert_eq!(d.route.provider, "local", "{text}");
        assert_eq!(d.route.model, LIGHT, "{text}: {:?}", d.route.rule_ids);
        let res = sticky::last_decision(&h.session).expect("residency decision");
        assert!(res.keep_loaded, "must hold lock for `{text}`: {res:?}");
        let _g = local::arm_residency_for_serve("chat:default", &h.session);
        let n = Now {
            loaded: Some((&light, Some(StandIn::StartLight))),
            start: Some(start_from_text(text, turn, false)),
            task: local::turn_kind("chat:default", 200, text, false),
            residency_lock: sticky::residency_locked(),
            dynamic: true,
            engine_build: Some(13_695),
            ..base_now(&home, &disk)
        };
        assert_eq!(local_swap::plan(n), Plan::Keep, "must Keep for `{text}`");
    }
}

#[test]
fn ac5_complex_steps_up_then_drops_back_once() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("spec-complex-path", &[LIGHT, MID, REASON]);
    let light = file(LIGHT);
    let mid = file(MID);
    let reason = file(REASON);
    let disk = on_disk_of(&[LIGHT, MID, REASON]);

    // Turn 1: casual seeds LIGHT.
    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let d1 = h.turn(1, "hey", 0, 0);
    assert_eq!(d1.route.provider, "local");
    assert_eq!(d1.route.model, LIGHT);

    // Turn 2: real multi-step complex ask (planned_tools = 3) steps up immediately.
    let complex_text =
        "Compare the trade-offs across three modules and lay out the exact migration steps.";
    let _r2 = ask::read(
        complex_text,
        &AskContext {
            planned_tools: 3,
            ..AskContext::default()
        },
    );
    let _d2 = h.turn(2, complex_text, 0, 3);
    let up = sticky::last_decision(&h.session).expect("complex decision");
    assert_eq!(up.swap_trigger, Some(SwapTrigger::ComplexTask));
    assert_eq!(up.evidence, "complex_task");
    assert_eq!(
        sticky::residency(&h.session).and_then(|s| s.base_model),
        Some(LIGHT.into()),
        "must remember LIGHT base before sidecar picks specialist"
    );

    let g2 = local::arm_residency_for_serve("chat:default", &h.session);
    assert_eq!(
        sticky::residency_planner_action(),
        ResidencyPlannerAction::Override(SwapTrigger::ComplexTask)
    );
    let n2 = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        task: Some(TaskKind::Chat),
        secs_since_swap: 5,
        secs_since_use: 1,
        scale: with_room(huge_room()),
        ..base_now(&mid, &disk)
    };
    let (loaded_model, loaded_stand_in) = match local_swap::plan(n2) {
        Plan::Load { model, stand_in } => {
            let id = local_swap::catalog_for(&model).map(|m| m.id).unwrap_or("");
            assert_ne!(id, LIGHT, "complex must leave the light resident");
            assert!(
                matches!(
                    stand_in,
                    Some(StandIn::BestFor(TaskKind::Reason) | StandIn::Performance)
                ),
                "{stand_in:?}"
            );
            (model, stand_in)
        }
        other => panic!("AC-5 complex step-up must Load immediately, got {other:?}"),
    };
    drop(g2);

    // Sidecar now holds the specialist selected by Turn 2.
    local_sidecar::plant_model_for_test_with_stand_in(&loaded_model, loaded_stand_in);

    // Turn 3 (calm 1): holds the specialist.
    let _d3 = h.turn(3, "thanks, that helps", 0, 0);
    let calm1 = sticky::last_decision(&h.session).expect("calm1");
    assert_eq!(calm1.evidence, "complex_calm");
    assert!(calm1.keep_loaded);
    let g3 = local::arm_residency_for_serve("chat:default", &h.session);
    let n3 = Now {
        loaded: Some((&loaded_model, loaded_stand_in)),
        residency_lock: sticky::residency_locked(),
        secs_since_swap: 5,
        scale: with_room(huge_room()),
        ..base_now(&mid, &disk)
    };
    assert_eq!(local_swap::plan(n3), Plan::Keep);
    drop(g3);

    // Turn 4 (calm 2): distinct DropBack action loads LIGHT through serve guard & plan.
    let d4 = h.turn(4, "what's for dinner?", 0, 0);
    assert_eq!(d4.route.provider, "local");
    assert_eq!(d4.route.model, LIGHT);
    let calm2 = sticky::last_decision(&h.session).expect("calm2");
    assert_eq!(calm2.evidence, EVIDENCE_COMPLEX_DROP_BACK);
    assert_eq!(calm2.target_model, LIGHT);
    assert!(calm2.is_drop_back());

    let g4 = local::arm_residency_for_serve("chat:default", &h.session);
    assert_eq!(
        sticky::residency_planner_action(),
        ResidencyPlannerAction::DropBack(LIGHT.into())
    );
    assert_eq!(sticky::residency_lock_override(), None);
    let n4 = Now {
        loaded: Some((&loaded_model, loaded_stand_in)),
        residency_lock: sticky::residency_locked(),
        secs_since_swap: 5,
        secs_since_use: 1,
        scale: with_room(huge_room()),
        ..base_now(&mid, &disk)
    };
    match local_swap::plan(n4) {
        Plan::Load { model, .. } => assert_eq!(model, light),
        other => panic!("AC-5 drop-back must immediately Load base LIGHT, got {other:?}"),
    }
    drop(g4);

    // Sidecar is back on LIGHT; Turn 5 stays put without flapping.
    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let d5 = h.turn(5, "sounds good", 0, 0);
    assert_eq!(d5.route.model, LIGHT);
    let again = sticky::last_decision(&h.session).expect("calm3");
    assert!(again.keep_loaded);
    assert!(again.swap_trigger.is_none());
    let _g5 = local::arm_residency_for_serve("chat:default", &h.session);
    let n5 = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: sticky::residency_locked(),
        secs_since_swap: 5,
        scale: with_room(huge_room()),
        ..base_now(&reason, &disk)
    };
    assert_eq!(local_swap::plan(n5), Plan::Keep);
}

#[test]
fn ac6_long_casual_never_complex() {
    assert!(!sticky::complex_task_signal(
        false,
        0,
        Some(AskKind::Chat),
        false,
        0.95,
        false
    ));
    seed_casual("spec-long", LIGHT);
    let d = evaluate_residency(casual_input("spec-long", 2_000, LIGHT, REASON));
    assert!(d.keep_loaded);
    assert!(d.swap_trigger.is_none());
}

#[test]
fn ac7_vision_picks_better_capable_fixture_by_speed_fit() {
    let disk = on_disk_of(&[LIGHT, MID]);
    let light = file(LIGHT);
    let home = file(LIGHT);
    let seeing = [MID, LIGHT];
    let d = ResidencyDecision {
        target_model: MID.into(),
        keep_loaded: false,
        swap_trigger: Some(SwapTrigger::VisionRequired),
        evidence: "vision_required",
    };
    let _g = ResidencyLockGuard::arm(&d);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: true,
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    let a = local_swap::vision_plan(&n, &seeing).expect("vision a");
    let b = local_swap::vision_plan(&n, &[MID]).expect("vision b");
    match (a, b) {
        (Plan::Load { model: ma, .. }, Plan::Load { model: mb, .. }) => {
            assert_eq!(mb, file(MID));
            let id = local_swap::catalog_for(&ma).map(|m| m.id).unwrap_or("");
            assert!(seeing.contains(&id));
        }
        other => panic!("AC-7 expected Loads, got {other:?}"),
    }
}

#[test]
fn ac8_user_pick_still_wins_over_specialist() {
    seed_casual("spec-pick", LIGHT);
    let mut next = casual_input("spec-pick", 2_000, LIGHT, CODER);
    next.user_pick = true;
    next.vision_required = true;
    next.complex_task = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::UserPick));
    assert_eq!(d.evidence, "user_pick");
}

#[test]
fn ac12_quiet_hours_restores_base_not_another_model() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("spec-qh-restore", &[LIGHT, MID, REASON]);
    let light = file(LIGHT);
    let mid = file(MID);
    let reason = file(REASON);
    let disk = on_disk_of(&[LIGHT, MID, REASON]);

    // Seed casual residency on LIGHT, then step up to REASON via live::decide.
    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let _ = h.turn(1, "hey", 0, 0);
    let _ = h.turn(2, "analyze this multi-step migration plan", 0, 3);
    assert_eq!(
        sticky::residency(&h.session).and_then(|s| s.base_model),
        Some(LIGHT.into())
    );

    // Sidecar now holds the stepped-up specialist and goes idle past IDLE_UNLOAD_SECS.
    local_sidecar::plant_model_for_test_with_stand_in(
        &reason,
        Some(StandIn::BestFor(TaskKind::Reason)),
    );
    let stale = unix_secs().saturating_sub(local_perf::IDLE_UNLOAD_SECS + 10);
    local_sidecar::set_idle_timestamps_for_test(stale);
    local_sidecar::set_quiet_hours(true);
    local_sidecar::tick_quiet_unload();
    local_sidecar::set_quiet_hours(false);

    assert!(
        local_sidecar::loaded().is_none(),
        "legitimate idle unload during Quiet Hours must unload the specialist"
    );
    let after = sticky::residency(&h.session).expect("residency row");
    assert_eq!(after.model_id, LIGHT);
    assert_eq!(after.lane, ResidencyLane::Casual);
    assert!(after.base_model.is_none());

    // Next casual turn reloads the exact same LIGHT resident — not REASON or larger MID home.
    let d3 = h.turn(3, "back now, hi", 0, 0);
    assert_eq!(d3.route.provider, "local");
    assert_eq!(d3.route.model, LIGHT);
    let res3 = sticky::last_decision(&h.session).expect("residency decision");
    assert!(res3.keep_loaded);
    assert_eq!(res3.target_model, LIGHT);

    let _g3 = local::arm_residency_for_serve("chat:default", &h.session);
    let n3 = Now {
        loaded: None,
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        start: Some(start_from_text("back now, hi", 3, false)),
        scale: with_room(huge_room()),
        ..base_now(&mid, &disk)
    };
    match local_swap::plan(n3) {
        Plan::Load { model, .. } => assert_eq!(
            model, light,
            "cold reload after Quiet Hours unload must reload LIGHT, not MID or REASON"
        ),
        other => panic!("AC-12(b) expected Load(LIGHT), got {other:?}"),
    }
}

#[test]
fn ac12_quiet_hours_active_window_never_unloads() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    clear_all_residency();
    local_sidecar::set_quiet_hours(true);
    local_sidecar::set_keep_loaded(false);

    assert!(!light_start::quiet_unload_due(
        true,
        false,
        0,
        local_perf::IDLE_UNLOAD_SECS.saturating_sub(1)
    ));
    assert!(light_start::quiet_unload_due(
        true,
        false,
        0,
        local_perf::IDLE_UNLOAD_SECS
    ));
    assert!(!light_start::quiet_unload_due(
        true,
        true,
        0,
        local_perf::IDLE_UNLOAD_SECS * 10
    ));

    let light = file(LIGHT);
    let reason = file(REASON);
    // Casual resident inside active window.
    seed_casual("spec-qh-active", LIGHT);
    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let light_pid = local_sidecar::global_pid().expect("planted light pid");
    let now = unix_secs();
    local_sidecar::set_idle_timestamps_for_test(now);
    local_sidecar::tick_quiet_unload();
    assert_eq!(local_sidecar::global_pid(), Some(light_pid));
    assert_eq!(
        local_sidecar::loaded().map(|l| l.model),
        Some(light.clone())
    );

    // Just-stepped-up specialist at IDLE_UNLOAD_SECS - 1 stays resident.
    let mut up = casual_input("spec-qh-active", 2_000, LIGHT, REASON);
    up.complex_task = true;
    let _ = evaluate_residency(up);
    local_sidecar::plant_model_for_test_with_stand_in(
        &reason,
        Some(StandIn::BestFor(TaskKind::Reason)),
    );
    let reason_pid = local_sidecar::global_pid().expect("planted reason pid");
    let almost = now.saturating_sub(local_perf::IDLE_UNLOAD_SECS.saturating_sub(1));
    local_sidecar::set_idle_timestamps_for_test(almost);
    local_sidecar::tick_quiet_unload();
    assert_eq!(local_sidecar::global_pid(), Some(reason_pid));
    assert_eq!(local_sidecar::loaded().map(|l| l.model), Some(reason));
    assert_eq!(
        sticky::residency("spec-qh-active").and_then(|s| s.base_model),
        Some(LIGHT.into()),
        "active-window tick must not clear residency base_model"
    );

    local_sidecar::set_quiet_hours(false);
    local_sidecar::stop_global();
}

#[test]
fn ac12_tick_scale_clears_pending_under_quiet_hours() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    clear_all_residency();
    local_sidecar::set_quiet_hours(false);
    local_sidecar::set_keep_loaded(false);
    local_sidecar::clear_pending_step_up_for_test();

    let (dir, paths) = setup_sidecar_dir("spec-qh-tick", &[LIGHT, MID], LIGHT);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let light_path = paths[0].1.clone();
    let mid_path = paths[1].1.clone();

    let starts = Arc::new(AtomicUsize::new(0));
    let starts_cb = Arc::clone(&starts);
    let _hook = local_sidecar::set_test_start_hook(Box::new(move |p| {
        starts_cb.fetch_add(1, Ordering::SeqCst);
        Ok(local_sidecar::make_idle_sidecar_for_test(&p.model, None))
    }));

    seed_casual("spec-qh-tick", LIGHT);
    local_sidecar::plant_model_for_test_with_stand_in(&light_path, Some(StandIn::StartLight));
    let before_pid = local_sidecar::global_pid().expect("planted light pid");
    let idle = unix_secs().saturating_sub(local_sidecar::QUIET_SECS + 10);
    local_sidecar::set_idle_timestamps_for_test(idle);
    local_sidecar::set_pending_step_up_for_test(
        mid_path,
        Some(StandIn::Performance),
        Need::Normal,
        Some(TaskKind::Reason),
    );
    assert!(local_sidecar::has_pending_step_up_for_test());

    local_sidecar::set_quiet_hours(true);
    local_sidecar::tick_scale(&dir);
    assert!(
        !local_sidecar::has_pending_step_up_for_test(),
        "Quiet Hours tick_scale must clear PENDING_STEP_UP"
    );
    assert_eq!(
        local_sidecar::global_pid(),
        Some(before_pid),
        "Quiet Hours tick_scale must not unload or swap the resident sidecar"
    );
    assert_eq!(
        local_sidecar::loaded().map(|l| l.model),
        Some(light_path.clone())
    );
    assert_eq!(starts.load(Ordering::SeqCst), 0);

    // Turning Quiet Hours off afterward must NOT promote a stale step-up.
    local_sidecar::set_quiet_hours(false);
    local_sidecar::tick_scale(&dir);
    assert_eq!(local_sidecar::global_pid(), Some(before_pid));
    assert_eq!(
        starts.load(Ordering::SeqCst),
        0,
        "cleared PENDING_STEP_UP must never fire after Quiet Hours ends"
    );

    local_sidecar::set_quiet_hours(false);
    local_sidecar::clear_pending_step_up_for_test();
    local_sidecar::stop_global();
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac13_swap_log_after_start_ok_writes_actual_to_model() {
    let (to, evidence) = local_sidecar::swap_log_after_start(
        true,
        "planned-id",
        Some("actual-id"),
        "deferred_step_up",
    );
    assert_eq!(to.as_deref(), Some("actual-id"));
    assert_eq!(evidence, "deferred_step_up");
    let (to2, _) = local_sidecar::swap_log_after_start(true, "planned-id", None, "later_promoted");
    assert_eq!(to2.as_deref(), Some("planned-id"));
}

#[test]
fn ac13_swap_log_after_start_failed_never_claims_to_model() {
    let (to, evidence) = local_sidecar::swap_log_after_start(
        false,
        "planned-id",
        Some("should-not-appear"),
        "deferred_step_up",
    );
    assert!(to.is_none(), "failed start must not log to_model");
    assert_eq!(evidence, "deferred_step_up:start_failed");

    let dir = crate::harness::test_dir("spec-ac13-fail");
    let log_dir = dir.join("local");
    let _ = std::fs::create_dir_all(&log_dir);
    light_start::log_swap(
        &log_dir,
        1_700_000_000_000,
        Some(LIGHT),
        to.as_deref(),
        SwapTrigger::ComplexTask.code(),
        &evidence,
        None,
        Some(1),
    );
    let lines = read_swap_lines(&log_dir);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    assert!(line.get("to_model").is_none(), "{line}");
    assert_eq!(line["evidence"], "deferred_step_up:start_failed");
    assert_eq!(line["trigger"], SwapTrigger::ComplexTask.code());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac13_specialist_trigger_writes_exactly_one_swap_record() {
    clear_all_residency();
    light_start::clear_pending_swap();
    let dir = crate::harness::test_dir("spec-ac13-one");
    let log_dir = dir.join("local");
    let _ = std::fs::create_dir_all(&log_dir);
    let _ = evaluate_residency(ResidencyInput {
        conversation_id: "spec-ac13-one",
        now_ms: 1_000,
        resident_model: Some(LIGHT),
        proposed_model: Some(LIGHT),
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
    let mut next = casual_input("spec-ac13-one", 2_000, LIGHT, MID);
    next.vision_required = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::VisionRequired));
    let pending = light_start::pending_swap().expect("pending");
    assert_eq!(pending.trigger, SwapTrigger::VisionRequired.code());
    let (to, evidence) =
        local_sidecar::swap_log_after_start(true, &pending.to_model, Some(MID), &pending.evidence);
    light_start::log_swap(
        &log_dir,
        2_000,
        pending.from_model.as_deref(),
        to.as_deref(),
        &pending.trigger,
        &evidence,
        pending.conversation_hash.as_deref(),
        Some(pending.turn_index),
    );
    let lines = read_swap_lines(&log_dir);
    assert_eq!(lines.len(), 1, "exactly one swap record: {lines:?}");
    let line = &lines[0];
    assert_eq!(line["trigger"], SwapTrigger::VisionRequired.code());
    assert_eq!(line["to_model"], MID);
    assert_eq!(line["evidence"], "vision_required");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac13_later_to_load_promotion_writes_exactly_one_swap_record_on_real_load() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    local_sidecar::stop_global();
    clear_all_residency();
    light_start::clear_pending_swap();
    light_start::reset_turns();
    super::local_gov::reset_for_test();
    local_sidecar::set_keep_loaded(false);
    local_sidecar::set_quiet_hours(false);

    // LIGHT (3888 MB) running with stand_in: None while MID (5868 MB) is the
    // larger default home guarantees local_swap::plan returns Plan::Later and
    // promote_later promotes it to Plan::Load (bypassing log_start's swap fields).
    let (dir, paths) = setup_sidecar_dir("spec-ac13-real", &[LIGHT, MID], MID);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _on = ForceOn::with(None);
    let light_path = paths[0].1.clone();
    let mid_path = paths[1].1.clone();
    let log_dir = dir.join("local");
    local_scale::set_room(huge_room(), local_sidecar::unix_ms());

    let structural = Start {
        class: TaskClass::Coding,
        tier: Tier::Standard,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: true,
    };
    let _start = light_start::StartGuard::set(Some(structural));
    let _kind = local_task::KindGuard::set(Some(TaskKind::Code));

    // Sub-case 1: Later -> Load promotion succeeds; exactly one swap record with actual to_model.
    seed_casual("spec-ac13-real", LIGHT);
    let d_code = evaluate_residency(ResidencyInput {
        conversation_id: "spec-ac13-real",
        now_ms: 2_000,
        resident_model: Some(LIGHT),
        proposed_model: Some(MID),
        lane: ResidencyLane::Coding,
        structural: true,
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
    assert_eq!(d_code.swap_trigger, Some(SwapTrigger::TaskClassSustained));
    assert!(!d_code.keep_loaded);
    let _lock = ResidencyLockGuard::arm(&d_code);

    // Sanity check: before promote_later, local_swap::plan produces Plan::Later (not Plan::Load).
    let disk = on_disk_of(&[LIGHT, MID]);
    let pre = Now {
        loaded: Some((&light_path, None)),
        start: Some(structural),
        task: Some(TaskKind::Code),
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        secs_since_swap: u64::MAX,
        secs_since_use: local_sidecar::QUIET_SECS + 10,
        scale: with_room(huge_room()),
        ..base_now(&mid_path, &disk)
    };
    assert!(
        matches!(local_swap::plan(pre), Plan::Later { .. }),
        "setup must exercise a real Plan::Later -> Plan::Load promotion"
    );

    local_sidecar::plant_model_for_test_with_stand_in(&light_path, None);
    local_sidecar::set_last_swap_secs_for_test(0);
    local_sidecar::set_idle_timestamps_for_test(
        unix_secs().saturating_sub(local_sidecar::QUIET_SECS + 10),
    );

    let ok_starts = Arc::new(AtomicUsize::new(0));
    let ok_starts_cb = Arc::clone(&ok_starts);
    let expected_mid = mid_path.clone();
    let hook = local_sidecar::set_test_start_hook(Box::new(move |p| {
        ok_starts_cb.fetch_add(1, Ordering::SeqCst);
        assert_eq!(p.model, expected_mid);
        Ok(local_sidecar::make_idle_sidecar_for_test(&p.model, None))
    }));
    let busy = local_sidecar::acquire_for_request_model(&dir, None, false)
        .expect("promoted Later -> Load must succeed");
    drop(busy);
    drop(hook);
    assert_eq!(ok_starts.load(Ordering::SeqCst), 1);

    let lines = read_swap_lines(&log_dir);
    assert_eq!(
        lines.len(),
        1,
        "promoted Later -> Load must write exactly one swap record: {lines:?}"
    );
    assert_eq!(lines[0]["from_model"], LIGHT);
    assert_eq!(lines[0]["to_model"], MID);
    assert_eq!(lines[0]["trigger"], SwapTrigger::TaskClassSustained.code());
    assert_eq!(lines[0]["evidence"], "structural");

    // Sub-case 2: Later -> Load promotion fails to start; never claims to_model.
    local_sidecar::plant_model_for_test_with_stand_in(&light_path, None);
    local_sidecar::set_last_swap_secs_for_test(0);
    local_sidecar::set_idle_timestamps_for_test(
        unix_secs().saturating_sub(local_sidecar::QUIET_SECS + 10),
    );
    let fail_hook =
        local_sidecar::set_test_start_hook(Box::new(|_| Err("simulated start failure".into())));
    let err = local_sidecar::acquire_for_request_model(&dir, None, false);
    drop(fail_hook);
    assert!(err.is_err(), "expected start failure to propagate");

    let lines_after = read_swap_lines(&log_dir);
    assert_eq!(lines_after.len(), 2, "{lines_after:?}");
    assert!(
        lines_after[1].get("to_model").is_none(),
        "failed promoted load must not record to_model: {}",
        lines_after[1]
    );
    assert_eq!(lines_after[1]["from_model"], LIGHT);
    assert_eq!(lines_after[1]["evidence"], "structural:start_failed");

    local_sidecar::stop_global();
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c1_complex_override_bypasses_cooldown_and_deferral_but_respects_in_flight() {
    seed_casual("spec-c1", LIGHT);
    let mut up_in = casual_input("spec-c1", 2_000, LIGHT, REASON);
    up_in.complex_task = true;
    let up = evaluate_residency(up_in);
    let _g = ResidencyLockGuard::arm(&up);

    let disk = on_disk_of(&[LIGHT, MID, REASON]);
    let light = file(LIGHT);
    let mid = file(MID);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        task: Some(TaskKind::Chat),
        secs_since_swap: 5,
        secs_since_use: 1,
        in_flight: 0,
        background_in_flight: 0,
        scale: with_room(huge_room()),
        ..base_now(&mid, &disk)
    };
    match local_swap::plan(n) {
        Plan::Load { model, .. } => {
            let id = local_swap::catalog_for(&model).map(|m| m.id).unwrap_or("");
            assert_ne!(id, LIGHT);
        }
        other => {
            panic!("C.1 complex override must return Load inside cooldown/quiet gap, got {other:?}")
        }
    }

    // Background work in flight must not block complex step-up,
    // while a user reply in flight MUST be protected.
    let bg_only = Now {
        in_flight: 1,
        background_in_flight: 1,
        ..n
    };
    assert!(matches!(local_swap::plan(bg_only), Plan::Load { .. }));

    let user_reply = Now {
        in_flight: 1,
        background_in_flight: 0,
        ..n
    };
    assert_eq!(local_swap::plan(user_reply), Plan::Keep);
}

#[test]
fn c2_complex_step_up_remembers_base_when_proposed_matches_resident() {
    seed_casual("spec-c2", LIGHT);
    // Exact live::decide input shape: proposed_model equals resident_model before sidecar picks.
    let mut up_in = casual_input("spec-c2", 2_000, LIGHT, LIGHT);
    up_in.complex_task = true;
    let up = evaluate_residency(up_in);
    assert_eq!(up.swap_trigger, Some(SwapTrigger::ComplexTask));
    assert_eq!(
        sticky::residency("spec-c2").and_then(|s| s.base_model),
        Some(LIGHT.into()),
        "C.2 must remember LIGHT even when proposed_model == resident_model"
    );

    // Calm turn 1 holds, calm turn 2 emits complex_drop_back to LIGHT.
    let calm1 = evaluate_residency(casual_input("spec-c2", 3_000, REASON, LIGHT));
    assert_eq!(calm1.evidence, "complex_calm");
    assert!(calm1.keep_loaded);
    assert_eq!(calm1.target_model, REASON);

    let calm2 = evaluate_residency(casual_input("spec-c2", 4_000, REASON, LIGHT));
    assert_eq!(calm2.evidence, EVIDENCE_COMPLEX_DROP_BACK);
    assert_eq!(calm2.target_model, LIGHT);
    assert!(calm2.is_drop_back());

    // Quiet Hours restore also resets lane/base_model when prev.model_id == base.
    seed_casual("spec-c2-qh", LIGHT);
    let mut up_qh = casual_input("spec-c2-qh", 2_000, LIGHT, LIGHT);
    up_qh.complex_task = true;
    let _ = evaluate_residency(up_qh);
    let restored = sticky::quiet_hours_restore_base("spec-c2-qh", 3_000);
    assert_eq!(restored.as_deref(), Some(LIGHT));
    let row = sticky::residency("spec-c2-qh").expect("row");
    assert_eq!(row.model_id, LIGHT);
    assert_eq!(row.lane, ResidencyLane::Casual);
    assert!(row.base_model.is_none());
}

#[test]
fn c3_drop_back_executes_load_of_base_through_serve_guard_and_plan() {
    seed_casual("spec-c3", LIGHT);
    let mut up_in = casual_input("spec-c3", 2_000, LIGHT, REASON);
    up_in.complex_task = true;
    let _ = evaluate_residency(up_in);

    for i in 0..COMPLEX_DROP_BACK_TURNS {
        let _ = evaluate_residency(casual_input(
            "spec-c3",
            3_000 + u64::from(i) * 1_000,
            REASON,
            REASON,
        ));
    }
    let drop_decision = sticky::last_decision("spec-c3").expect("drop-back decision");
    assert_eq!(
        drop_decision.planner_action(),
        ResidencyPlannerAction::DropBack(LIGHT.into())
    );

    let _g = local::arm_residency_for_serve("chat:default", "spec-c3");
    assert_eq!(sticky::residency_lock_override(), None);
    assert_eq!(sticky::residency_drop_back_target(), Some(LIGHT.into()));

    let disk = on_disk_of(&[LIGHT, MID, REASON]);
    let light = file(LIGHT);
    let mid = file(MID);
    let reason = file(REASON);
    for (home, stand_in) in [
        (&mid, Some(StandIn::BestFor(TaskKind::Reason))),
        (&light, Some(StandIn::Performance)),
    ] {
        let n = Now {
            loaded: Some((&reason, stand_in)),
            residency_lock: sticky::residency_locked(),
            secs_since_swap: 5,
            secs_since_use: 1,
            dynamic: true,
            scale: with_room(huge_room()),
            ..base_now(home, &disk)
        };
        match local_swap::plan(n) {
            Plan::Load { model, .. } => assert_eq!(
                model, light,
                "C.3 drop-back must load LIGHT for home={home:?}, stand_in={stand_in:?}"
            ),
            other => panic!("C.3 drop-back must Load LIGHT, got {other:?}"),
        }
    }
}

#[test]
fn c4_no_vision_swap_preserves_start_light_without_loading_blind_home() {
    seed_casual("spec-c4", LIGHT);
    let mut next = casual_input("spec-c4", 2_000, LIGHT, LIGHT);
    next.vision_required = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::VisionRequired));
    let _g = local::arm_residency_for_serve("chat:default", "spec-c4");

    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let mid = file(MID);
    let casual_light = Start {
        class: TaskClass::Casual,
        tier: Tier::Light,
        pressure: Pressure::Normal,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 120,
        turn: 2,
        structural_coding: false,
    };

    for locked in [true, false] {
        let n = Now {
            loaded: Some((&light, Some(StandIn::StartLight))),
            start: Some(casual_light),
            residency_lock: locked,
            secs_since_swap: u64::MAX,
            secs_since_use: u64::MAX,
            scale: with_room(huge_room()),
            ..base_now(&mid, &disk)
        };
        assert_eq!(local_swap::vision_plan(&n, &[]), None);
        assert_eq!(
            local_swap::plan(n),
            Plan::Keep,
            "C.4 declined vision swap must keep StartLight (locked={locked}) instead of loading blind MID home"
        );
    }
}

const BIG_CODER: &str = "qwen3-coder-30b-a3b-instruct-q4_k_m";

#[test]
fn prose_coding_ac1_parser_test_steps_up_on_first_turn() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("prose-ac1", &[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let disk = on_disk_of(&[LIGHT, MID, CODER]);

    // Turn 1 of a fresh conversation resident on the small chat model LIGHT.
    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let prompt = "fix the failing test in the parser";
    let read = ask::read(prompt, &AskContext::default());
    assert!(
        !read.structural,
        "AC-1 prompt must have no structural code evidence"
    );
    let d1 = h.turn(1, prompt, 0, 0);
    assert_eq!(
        d1.route.provider, "local",
        "must stay local: {:?}",
        d1.route
    );
    let res = sticky::last_decision(&h.session).expect("residency decision");
    assert_eq!(res.swap_trigger, Some(SwapTrigger::CodingIntent));
    assert_eq!(res.evidence, "coding_intent");
    assert!(!res.keep_loaded);
    assert_eq!(
        sticky::residency(&h.session).and_then(|s| s.base_model),
        Some(LIGHT.into()),
        "must record LIGHT as drop-back base"
    );

    let _g = local::arm_residency_for_serve("chat:default", &h.session);
    assert_eq!(
        sticky::residency_planner_action(),
        ResidencyPlannerAction::Override(SwapTrigger::CodingIntent)
    );
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start_from_text(prompt, 1, false)),
        task: local::turn_kind("chat:default", 200, prompt, false),
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        secs_since_swap: 5,
        secs_since_use: 1,
        engine_build: Some(13_695),
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    match local_swap::plan(n) {
        Plan::Load { model, stand_in } => {
            assert_eq!(model, file(CODER));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("AC-1 expected immediate Load(CODER), got {other:?}"),
    }

    // Best capable installed coding model wins when multiple coders fit;
    // falls back to smaller coder when tight room excludes the bigger one.
    let big_disk = on_disk_of(&[LIGHT, MID, CODER, BIG_CODER]);
    let n_big = Now {
        on_disk: &big_disk,
        scale: with_room(huge_room()),
        ..n
    };
    match local_swap::plan(n_big) {
        Plan::Load { model, stand_in } => {
            assert_eq!(model, file(BIG_CODER));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("expected Load(BIG_CODER) on 48GB room, got {other:?}"),
    }

    let tight_room = local_scale::Room {
        free_vram_mb: Some(8_000),
        free_ram_mb: 2_000,
        cpu_busy_pct: Some(10),
        on_battery: false,
        unified: false,
    };
    let n_tight = Now {
        on_disk: &big_disk,
        scale: with_room(tight_room),
        ..n
    };
    match local_swap::plan(n_tight) {
        Plan::Load { model, stand_in } => {
            assert_eq!(model, file(CODER));
            assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
        }
        other => panic!("expected Load(CODER) when BIG_CODER does not fit, got {other:?}"),
    }

    // Already resident on the best coding model -> Plan::Keep.
    let big_path = file(BIG_CODER);
    let n_already = Now {
        on_disk: &big_disk,
        loaded: Some((&big_path, Some(StandIn::BestFor(TaskKind::Code)))),
        scale: with_room(huge_room()),
        ..n
    };
    assert_eq!(local_swap::plan(n_already), Plan::Keep);
}

#[test]
fn prose_coding_ac2_three_more_prompts_step_up_on_turn_1() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let light = file(LIGHT);
    let home = file(MID);
    let disk = on_disk_of(&[LIGHT, MID, CODER]);

    for (idx, prompt) in [
        "refactor the login module",
        "add a unit test for the date helper",
        "the build is broken, please fix it",
    ]
    .iter()
    .enumerate()
    {
        let h = LiveHarness::new(&format!("prose-ac2-{idx}"), &[LIGHT, MID, CODER]);
        local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
        let read = ask::read(prompt, &AskContext::default());
        assert!(
            !read.structural,
            "AC-2 prompt must be non-structural: {prompt}"
        );
        let d1 = h.turn(1, prompt, 0, 0);
        assert_eq!(
            d1.route.provider, "local",
            "AC-2 must stay local for `{prompt}`: {:?}",
            d1.route
        );
        let res = sticky::last_decision(&h.session).expect("residency decision");
        assert_eq!(
            res.swap_trigger,
            Some(SwapTrigger::CodingIntent),
            "AC-2 trigger for `{prompt}`"
        );
        assert_eq!(
            res.evidence, "coding_intent",
            "AC-2 evidence for `{prompt}`"
        );
        assert!(!res.keep_loaded, "AC-2 keep_loaded for `{prompt}`");

        let _g = local::arm_residency_for_serve("chat:default", &h.session);
        let n = Now {
            loaded: Some((&light, Some(StandIn::StartLight))),
            start: Some(start_from_text(prompt, 1, false)),
            task: local::turn_kind("chat:default", 200, prompt, false),
            residency_lock: sticky::residency_locked(),
            dynamic: true,
            secs_since_swap: 5,
            secs_since_use: 1,
            engine_build: Some(13_695),
            scale: with_room(huge_room()),
            ..base_now(&home, &disk)
        };
        match local_swap::plan(n) {
            Plan::Load { model, stand_in } => {
                assert_eq!(model, file(CODER), "AC-2 model for `{prompt}`");
                assert_eq!(
                    stand_in,
                    Some(StandIn::BestFor(TaskKind::Code)),
                    "AC-2 stand_in for `{prompt}`"
                );
            }
            other => panic!("AC-2 expected Load(CODER) for `{prompt}`, got {other:?}"),
        }
    }
}

#[test]
fn prose_coding_ac4_phrasing_only_and_greetings_never_swap() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("prose-ac4", &[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let disk = on_disk_of(&[LIGHT, MID, CODER]);

    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let _ = h.turn(1, "hey", 0, 0);

    for (idx, text) in ["why is this slow", "plan my day", "design a logo", "hey"]
        .iter()
        .enumerate()
    {
        let turn = (idx + 2) as u64;
        assert!(
            !super::action_intent::prose_coding_intent(text, &[]),
            "AC-4 must not mark prose coding intent: {text}"
        );
        let d = h.turn(turn, text, 0, 0);
        assert_eq!(d.route.provider, "local", "{text}");
        assert_eq!(d.route.model, LIGHT, "{text}: {:?}", d.route.rule_ids);
        let res = sticky::last_decision(&h.session).expect("residency decision");
        assert!(res.keep_loaded, "must hold lock for `{text}`: {res:?}");
        assert_ne!(res.swap_trigger, Some(SwapTrigger::CodingIntent));
        let _g = local::arm_residency_for_serve("chat:default", &h.session);
        let n = Now {
            loaded: Some((&light, Some(StandIn::StartLight))),
            start: Some(start_from_text(text, turn, false)),
            task: local::turn_kind("chat:default", 200, text, false),
            residency_lock: sticky::residency_locked(),
            dynamic: true,
            engine_build: Some(13_695),
            ..base_now(&home, &disk)
        };
        assert_eq!(local_swap::plan(n), Plan::Keep, "must Keep for `{text}`");
    }
}

#[test]
fn prose_coding_ac6_no_better_coder_stays_resident_no_swap_no_cloud() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = LiveHarness::new("prose-ac6", &[LIGHT]);
    let light = file(LIGHT);
    let disk = on_disk_of(&[LIGHT]);
    let prompt = "fix the failing test in the parser";

    local_sidecar::plant_model_for_test_with_stand_in(&light, Some(StandIn::StartLight));
    let d1 = h.turn(1, prompt, 0, 0);
    assert_eq!(
        d1.route.provider, "local",
        "AC-6 must not call cloud when no better coder is installed"
    );
    assert_eq!(d1.route.model, LIGHT);

    let g = local::arm_residency_for_serve("chat:default", &h.session);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start_from_text(prompt, 1, false)),
        task: local::turn_kind("chat:default", 200, prompt, false),
        residency_lock: sticky::residency_locked(),
        dynamic: true,
        secs_since_swap: 5,
        scale: with_room(huge_room()),
        ..base_now(&light, &disk)
    };
    assert_eq!(local_swap::plan(n), Plan::Keep);

    // Real sidecar acquire with only LIGHT on disk writes 0 swap records and succeeds.
    let (dir, paths) = setup_sidecar_dir("prose-ac6-sidecar", &[LIGHT], LIGHT);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _on = ForceOn::with(None);
    let log_dir = dir.join("local");
    let light_path = paths[0].1.clone();
    local_scale::set_room(huge_room(), local_sidecar::unix_ms());
    local_sidecar::plant_model_for_test_with_stand_in(&light_path, Some(StandIn::StartLight));
    let busy = local_sidecar::acquire_for_request_model(&dir, None, false)
        .expect("AC-6 acquire must succeed without error");
    drop(busy);
    assert!(
        read_swap_lines(&log_dir).is_empty(),
        "AC-6 must log 0 swaps when no better coding model is installed"
    );

    // Case B: CODER installed, room too small to fit it -> stay on LIGHT.
    let disk_with_coder = on_disk_of(&[LIGHT, CODER]);
    let tiny_room = local_scale::Room {
        free_vram_mb: Some(1_000),
        free_ram_mb: 1_000,
        cpu_busy_pct: Some(10),
        on_battery: false,
        unified: false,
    };
    let n_no_room = Now {
        on_disk: &disk_with_coder,
        scale: with_room(tiny_room),
        ..n
    };
    assert_eq!(
        local_swap::plan(n_no_room),
        Plan::Keep,
        "AC-6 must stay on resident when CODER does not fit"
    );
    drop(g);

    // Case C: gaming / low battery -> existing hardware rules win.
    let mut gaming_scale = with_room(huge_room());
    gaming_scale.gaming = true;
    let n_gaming = Now {
        on_disk: &disk_with_coder,
        scale: gaming_scale,
        low_battery: true,
        ..n
    };
    let _g2 = local::arm_residency_for_serve("chat:default", &h.session);
    assert!(
        !matches!(
            local_swap::plan(n_gaming),
            Plan::Load {
                stand_in: Some(StandIn::BestFor(TaskKind::Code)),
                ..
            }
        ),
        "gaming/low_battery must win over coding step-up"
    );

    local_sidecar::stop_global();
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prose_coding_ac7_user_pick_wins_over_coding_step_up() {
    seed_casual("prose-ac7", LIGHT);
    let mut next = casual_input("prose-ac7", 2_000, LIGHT, CODER);
    next.user_pick = true;
    next.coding_intent = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::UserPick));
    assert_eq!(d.evidence, "user_pick");

    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let _g = ResidencyLockGuard::arm(&d);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: true,
        forced: true,
        ..base_now(&home, &disk)
    };
    match local_swap::plan(n) {
        Plan::Load { model, stand_in } => {
            assert_eq!(model, home);
            assert_eq!(stand_in, None);
        }
        other => panic!("AC-7 forced user pick must win, got {other:?}"),
    }
}

#[test]
fn prose_coding_ac8_real_load_writes_exactly_one_swap_record() {
    let _one = local_sidecar::test_lock();
    let _turns = light_start::TURN_TESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    local_sidecar::stop_global();
    clear_all_residency();
    light_start::clear_pending_swap();
    light_start::reset_turns();
    super::local_gov::reset_for_test();
    local_sidecar::set_keep_loaded(false);
    local_sidecar::set_quiet_hours(false);

    let (dir, paths) = setup_sidecar_dir("prose-ac8", &[LIGHT, MID, CODER], MID);
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _on = ForceOn::with(None);
    let light_path = paths[0].1.clone();
    let coder_path = paths[2].1.clone();
    let log_dir = dir.join("local");
    local_scale::set_room(huge_room(), local_sidecar::unix_ms());

    let prompt = "fix the failing test in the parser";
    let start = start_from_text(prompt, 1, false);
    let _start = light_start::StartGuard::set(Some(start));
    let _kind = local_task::KindGuard::set(local::turn_kind("chat:default", 200, prompt, false));

    let d = evaluate_residency(ResidencyInput {
        conversation_id: "prose-ac8",
        now_ms: 1_000,
        resident_model: Some(LIGHT),
        proposed_model: Some(LIGHT),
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
        coding_intent: true,
    });
    assert_eq!(d.swap_trigger, Some(SwapTrigger::CodingIntent));
    assert_eq!(d.evidence, "coding_intent");
    let _lock = ResidencyLockGuard::arm(&d);

    local_sidecar::plant_model_for_test_with_stand_in(&light_path, Some(StandIn::StartLight));
    local_sidecar::set_last_swap_secs_for_test(unix_secs());
    let starts = Arc::new(AtomicUsize::new(0));
    let starts_cb = Arc::clone(&starts);
    let expected_coder = coder_path.clone();
    let hook = local_sidecar::set_test_start_hook(Box::new(move |p| {
        starts_cb.fetch_add(1, Ordering::SeqCst);
        assert_eq!(p.model, expected_coder, "must start CODER");
        Ok(local_sidecar::make_idle_sidecar_for_test(&p.model, None))
    }));
    let busy = local_sidecar::acquire_for_request_model(&dir, None, false)
        .expect("AC-8 coding step-up load must succeed");
    drop(busy);
    drop(hook);
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    let lines = read_swap_lines(&log_dir);
    assert_eq!(
        lines.len(),
        1,
        "AC-8 must write exactly one swap record: {lines:?}"
    );
    assert_eq!(lines[0]["from_model"], LIGHT);
    assert_eq!(lines[0]["to_model"], CODER);
    assert_eq!(lines[0]["trigger"], SwapTrigger::CodingIntent.code());
    assert_eq!(lines[0]["evidence"], "coding_intent");

    local_sidecar::stop_global();
    local_sidecar::clear_paths_cache();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prose_coding_drop_back_after_calm_turns_without_flapping() {
    clear_all_residency();
    let mut up = casual_input("prose-drop", 1_000, LIGHT, LIGHT);
    up.coding_intent = true;
    let d1 = evaluate_residency(up);
    assert_eq!(d1.swap_trigger, Some(SwapTrigger::CodingIntent));
    assert_eq!(
        sticky::residency("prose-drop").and_then(|s| s.base_model),
        Some(LIGHT.into())
    );

    let calm1 = evaluate_residency(casual_input("prose-drop", 2_000, CODER, CODER));
    assert!(calm1.keep_loaded);
    assert_eq!(calm1.evidence, "complex_calm");

    let calm2 = evaluate_residency(casual_input("prose-drop", 3_000, CODER, CODER));
    assert_eq!(calm2.evidence, EVIDENCE_COMPLEX_DROP_BACK);
    assert_eq!(calm2.target_model, LIGHT);
    assert!(calm2.is_drop_back());

    let calm3 = evaluate_residency(casual_input("prose-drop", 4_000, LIGHT, LIGHT));
    assert!(calm3.keep_loaded);
    assert_eq!(calm3.target_model, LIGHT);
    assert!(calm3.swap_trigger.is_none());
}
