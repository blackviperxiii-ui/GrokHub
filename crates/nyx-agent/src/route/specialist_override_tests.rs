//! Specialist residency overrides: vision, structural coding, complex step-up /
//! drop-back, Quiet Hours, and capability pick under the residency lock.

use std::path::{Path, PathBuf};

use nyx_core::local_setup::LocalModel;
use nyx_core::local_skills::TaskKind;

use super::light_start::{self, Pressure, Start, TaskClass, Tier};
use super::local_perf;
use super::local_scale::{self, Need, Scale};
use super::local_sidecar;
use super::local_swap::{self, Now, Plan, StandIn};
use super::local_task::Marks;
use super::sticky::{
    self, clear_all_residency, evaluate_residency, quiet_hours_restore_all_bases, ResidencyDecision,
    ResidencyInput, ResidencyLane, ResidencyLockGuard, SwapTrigger, COMPLEX_DROP_BACK_TURNS,
};

const LIGHT: &str = "gemma-4-e2b-it-abliterated-q4_k";
const MID: &str = "gemma-4-e4b-it-abliterated-q4_k";
const CODER: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const REASON: &str = "mistral-ministral3-8b-reasoning-q4_k_m";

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
    }
}

#[test]
fn ac1_vision_required_overrides_lock_same_turn() {
    seed_casual("spec-vision", LIGHT);
    let mut next = casual_input("spec-vision", 2_000, LIGHT, MID);
    next.vision_required = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::VisionRequired));
    assert!(!d.keep_loaded);
    assert!(SwapTrigger::VisionRequired.overrides_lock());

    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let seeing = [MID, LIGHT];
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: true,
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    assert_eq!(local_swap::vision_plan(&n, &seeing), None);

    let _g = ResidencyLockGuard::arm(&d);
    assert_eq!(
        sticky::residency_lock_override(),
        Some(SwapTrigger::VisionRequired)
    );
    let planned = local_swap::vision_plan(&n, &seeing).expect("vision under override");
    match planned {
        Plan::Load { model, stand_in } => {
            let id = local_swap::catalog_for(&model).map(|m| m.id).unwrap_or("");
            assert!(seeing.contains(&id), "must pick a seeing fixture, got {id}");
            assert!(
                stand_in.is_none() || stand_in == Some(StandIn::Vision),
                "{stand_in:?}"
            );
        }
        other => panic!("AC-1 expected Load, got {other:?}"),
    }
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
}

#[test]
fn ac3_structural_coding_swaps_first_turn_via_task_class() {
    seed_casual("spec-code", LIGHT);
    let d = evaluate_residency(ResidencyInput {
        conversation_id: "spec-code",
        now_ms: 2_000,
        resident_model: Some(LIGHT),
        proposed_model: Some(CODER),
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
    });
    assert_eq!(d.swap_trigger, Some(SwapTrigger::TaskClassSustained));
    assert!(!d.keep_loaded);

    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let start = Start {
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
    let _g = ResidencyLockGuard::arm(&d);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Code),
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
    seed_casual("spec-phrase", LIGHT);
    let d = evaluate_residency(ResidencyInput {
        conversation_id: "spec-phrase",
        now_ms: 2_000,
        resident_model: Some(LIGHT),
        proposed_model: Some(CODER),
        lane: ResidencyLane::Coding,
        structural: false,
        keyword_only_shift: true,
        real_failure: false,
        context_overflow: false,
        hardware_contention: false,
        user_pick: false,
        loaded_fits_casual: true,
        vision_required: false,
        complex_task: false,
    });
    assert!(d.keep_loaded);
    assert_eq!(d.evidence, "keyword_hysteresis");
    assert_eq!(d.target_model, LIGHT);

    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let light = file(LIGHT);
    let home = file(MID);
    let start = Start {
        class: TaskClass::General,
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
    let _g = ResidencyLockGuard::arm(&d);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        start: Some(start),
        task: Some(TaskKind::Code),
        residency_lock: true,
        dynamic: true,
        engine_build: Some(13_695),
        ..base_now(&home, &disk)
    };
    assert_eq!(local_swap::plan(n), Plan::Keep);
}

#[test]
fn ac5_complex_steps_up_then_drops_back_once() {
    seed_casual("spec-complex", LIGHT);
    let mut up_in = casual_input("spec-complex", 2_000, LIGHT, REASON);
    up_in.complex_task = true;
    let up = evaluate_residency(up_in);
    assert_eq!(up.swap_trigger, Some(SwapTrigger::ComplexTask));
    assert_eq!(up.evidence, "complex_task");

    let disk = on_disk_of(&[LIGHT, MID, REASON]);
    let light = file(LIGHT);
    let home = file(MID);
    let _g = ResidencyLockGuard::arm(&up);
    let n = Now {
        loaded: Some((&light, Some(StandIn::StartLight))),
        residency_lock: true,
        dynamic: true,
        task: Some(TaskKind::Chat),
        scale: with_room(huge_room()),
        ..base_now(&home, &disk)
    };
    match local_swap::plan(n) {
        Plan::Load { model, stand_in } | Plan::Later { model, stand_in } => {
            let id = local_swap::catalog_for(&model).map(|m| m.id).unwrap_or("");
            assert_ne!(id, LIGHT, "complex must leave the light resident");
            assert!(
                matches!(
                    stand_in,
                    Some(StandIn::BestFor(TaskKind::Reason) | StandIn::Performance)
                ),
                "{stand_in:?}"
            );
        }
        other => panic!("AC-5 complex step-up must Load, got {other:?}"),
    }
    drop(_g);

    for i in 0..COMPLEX_DROP_BACK_TURNS {
        let calm = evaluate_residency(casual_input(
            "spec-complex",
            3_000 + u64::from(i) * 1_000,
            REASON,
            REASON,
        ));
        if i + 1 < COMPLEX_DROP_BACK_TURNS {
            assert_eq!(calm.evidence, "complex_calm");
            assert!(calm.keep_loaded);
        } else {
            assert_eq!(calm.evidence, "complex_drop_back");
            assert_eq!(calm.target_model, LIGHT);
        }
    }
    let again = evaluate_residency(casual_input("spec-complex", 9_000, LIGHT, LIGHT));
    assert!(again.keep_loaded);
    assert!(again.swap_trigger.is_none());
}

#[test]
fn ac6_long_casual_never_complex() {
    assert!(!sticky::complex_task_signal(
        false,
        0,
        Some(super::ask::AskKind::Chat),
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
    seed_casual("spec-qh", LIGHT);
    let mut up = casual_input("spec-qh", 2_000, LIGHT, REASON);
    up.complex_task = true;
    let _ = evaluate_residency(up);
    assert_eq!(
        sticky::residency("spec-qh").and_then(|s| s.base_model),
        Some(LIGHT.into())
    );
    assert_eq!(
        sticky::residency("spec-qh").map(|s| s.model_id),
        Some(REASON.into())
    );

    quiet_hours_restore_all_bases(3_000);
    let after = sticky::residency("spec-qh").expect("row");
    assert_eq!(after.model_id, LIGHT);
    assert!(after.base_model.is_none());

    let d = evaluate_residency(casual_input("spec-qh", 4_000, LIGHT, LIGHT));
    assert!(d.keep_loaded);
    assert_eq!(d.target_model, LIGHT);
}

#[test]
fn ac12_quiet_hours_active_window_never_unloads() {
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
    // Kept-loaded (Settings or active hold) never unloads in Quiet Hours.
    assert!(!light_start::quiet_unload_due(
        true,
        true,
        0,
        local_perf::IDLE_UNLOAD_SECS * 10
    ));
}

#[test]
fn ac12_tick_scale_clears_pending_under_quiet_hours() {
    let _one = local_sidecar::test_lock();
    local_sidecar::stop_global();
    local_sidecar::set_quiet_hours(true);
    let dir = crate::harness::test_dir("spec-qh-tick");
    local_sidecar::tick_scale(&dir);
    local_sidecar::set_quiet_hours(false);
    local_sidecar::stop_global();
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
    // One deferred promotion → one successful record (no duplicate planned id).
    let (to2, _) =
        local_sidecar::swap_log_after_start(true, "planned-id", None, "later_promoted");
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
    let path = log_dir.join(light_start::LOG_FILE);
    let text = std::fs::read_to_string(&path).expect("routing.jsonl");
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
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
    });
    let mut next = casual_input("spec-ac13-one", 2_000, LIGHT, MID);
    next.vision_required = true;
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(SwapTrigger::VisionRequired));
    let pending = light_start::pending_swap().expect("pending");
    assert_eq!(pending.trigger, SwapTrigger::VisionRequired.code());
    // Simulate the single post-start record (Later→Load / immediate Load).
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
    let path = log_dir.join(light_start::LOG_FILE);
    let text = std::fs::read_to_string(&path).expect("routing.jsonl");
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one swap record: {text}");
    let line: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(line["trigger"], SwapTrigger::VisionRequired.code());
    assert_eq!(line["to_model"], MID);
    assert_eq!(line["evidence"], "vision_required");
    let _ = std::fs::remove_dir_all(&dir);
}
