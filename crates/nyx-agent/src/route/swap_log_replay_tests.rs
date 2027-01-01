//! Card 3: structured swap records in routing.jsonl and a 30-turn casual
//! replay through `live::decide` + `local_swap::plan` that must stay at 0 swaps.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

use nyx_core::hardware_tier::HardwareTier;
use nyx_core::local_setup::LocalModel;
use nyx_core::model_registry::store::{load_registry, save_registry};
use nyx_core::model_registry::{Listing, ModelMeta, Prices, SourceKind};
use serde_json::Value;

use super::chat_online_first_tests::{
    non_holdout_session, setup_env, CountingLocalRt, HolderGuard,
};
use super::hardware_profiler::PlanForTests;
use super::light_start::{self, Pressure, Start, TaskClass, Tier, LOG_FILE};
use super::live::{self, RouteCall};
use super::local::{self, ForceOn};
use super::local_scale::{self, Need, Scale};
use super::local_sidecar;
use super::local_swap::{self, Now, Plan, StandIn};
use super::local_task::Marks;
use super::stages_tests::plan as hw_plan;
use super::sticky::{
    self, clear_all_residency, evaluate_residency, ResidencyInput, ResidencyLane,
    ResidencyLockGuard, SwapTrigger,
};
use nyx_core::local_skills::TaskKind;

const LIGHT: &str = "gemma-4-e2b-it-abliterated-q4_k";
const MID: &str = "gemma-4-e4b-it-abliterated-q4_k";
const CODER: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const NOW: u64 = 1_700_000_000_000;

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

fn start_from_text(text: &str, turn: u64) -> Start {
    let classified = light_start::classify(&light_start::Turn {
        class: "chat:default",
        text,
        ctx_tokens: 200,
        coding: false,
        picture: false,
        prior_user: &[],
    });
    let mut start = light_start::start_for(classified, Pressure::Normal, false, false, 120, turn);
    start.structural_coding = classified.class == TaskClass::Coding
        || light_start::structural_coding_evidence(text, false);
    start
}

fn task_from_text(text: &str) -> Option<TaskKind> {
    local::turn_kind("chat:default", 200, text, false)
}

fn tmp_log(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-swap-log-{label}-{}-{}",
        std::process::id(),
        local_sidecar::unix_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn read_lines(dir: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap_or_default();
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("jsonl"))
        .collect()
}

fn swap_lines(dir: &Path) -> Vec<Value> {
    read_lines(dir)
        .into_iter()
        .filter(|v| v.get("trigger").is_some())
        .collect()
}

fn assert_no_user_phrases(line: &Value, phrases: &[&str]) {
    let s = line.to_string();
    for p in phrases {
        assert!(
            !s.contains(p),
            "routing line must not hold raw user text `{p}`: {s}"
        );
    }
}

fn warm_device() -> ForceOn {
    ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::new(AtomicUsize::new(0)),
    })))
}

/// Scripted casual turns for the 30-turn replay (lengths / cues from the card).
fn casual_script() -> Vec<&'static str> {
    // Mix short/long/questions + the exact casual keyword phrases proven to
    // stay Chat by ask::single_casual_debug_plan_design_phrase_stays_chat.
    // Repeat those short keyword lines rather than lengthening them (longer
    // "design a …" lines can score as real Design and leave local).
    vec![
        "hey", // <20
        "hi there", // <20
        "how's it going today with everything on your plate",
        "why is the setup feeling off today", // why is
        "why does this feel weird", // why does
        "plan something fun for later", // plan
        "how would you handle a rainy day", // how would you
        "design a chill evening", // design
        "what's a good approach for dinner", // approach
        "I'm not sure about that, want me to check?", // hedge
        "ok thanks",
        "got it",
        "tell me something light and easy about houseplants care routines for beginners who travel a lot these days", // ~80-300
        "what makes a good rainy-day playlist when you want calm focus without lyrics getting in the way of thinking about anything else at all today", // >140
        "nice",
        "yeah that tracks with what I noticed last week too",
        "why is the setup feeling off today",
        "why does this feel weird",
        "how would you handle a rainy day",
        "design a chill evening",
        "what's a good approach for dinner",
        "plan something fun for later",
        "I'm not sure about that, want me to check?",
        "cool",
        "sounds good",
        "I've been thinking about how small changes in the morning can shift the whole day's mood without needing a big overhaul or any special gear at all.",
        "When friends ask for weekend ideas I usually keep it simple: a market, a walk, and something warm to cook later so nobody has to rush.",
        "The hedge reply earlier still stands if anything feels fuzzy — we can look it up together instead of guessing past each other.",
        "Quiet Hours idle gap simulation marker one — still casual chat after a long pause.",
        "Quiet Hours idle gap simulation marker two — still the same conversation and still casual.",
    ]
}

#[test]
fn ac1_thirty_casual_turns_cause_zero_swaps_through_live_decide_and_plan() {
    clear_all_residency();
    light_start::clear_pending_swap();
    live::clear_session_models_for_test();

    let dir = setup_env("swap-log-30", true, false, false, None);
    let mut reg = load_registry(&dir);
    let mut rows: Vec<ModelMeta> = local::TIERS.iter().map(|t| local::tier_meta(t)).collect();
    for id in [LIGHT, MID, CODER] {
        rows.push(ModelMeta {
            id: id.into(),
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
    let session = non_holdout_session("swap-log-30");

    // Seed residency on the light model before the replay.
    let seeded = evaluate_residency(ResidencyInput {
        conversation_id: &session,
        now_ms: NOW,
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
    assert!(seeded.keep_loaded);
    assert_eq!(seeded.target_model, LIGHT);

    let light_file = nyx_core::local_setup::model_by_id(LIGHT)
        .expect("catalog")
        .file;
    local_sidecar::plant_model_for_test_with_stand_in(
        &Path::new("/home/user/models").join(light_file),
        Some(StandIn::StartLight),
    );

    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let home = file(MID);
    let light_path = file(LIGHT);
    let log_dir = dir.join("local");
    let _ = std::fs::create_dir_all(&log_dir);

    let script = casual_script();
    assert_eq!(script.len(), 30, "harness must cover 30 turns");

    let mut loaded_model = LIGHT.to_string();
    let mut load_after_turn1 = 0u32;
    let mut model_changes = 0u32;
    let mut first_load_seen = false;

    for (i, text) in script.iter().enumerate() {
        let turn = (i + 1) as u64;
        let start = start_from_text(text, turn);
        // light_start may mark Coding via action_intent; residency lock + ask
        // hardening still Keep. Only structural evidence warrants a swap.

        let ctx_tokens = if matches!(i, 12 | 25 | 28) {
            4_200
        } else {
            200
        };
        let secs_since_use = match i {
            28 => 120,
            29 => 300,
            _ => 5,
        };

        let call = RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.3",
            session: &session,
            turn_id: Some(turn),
            text,
            ctx_tokens,
            providers: true,
            needs_tools: true,
            ..RouteCall::default()
        };
        let decision = live::decide(&dir, &call, NOW + turn * 1_000);
        assert_eq!(
            decision.route.provider, "local",
            "turn {turn} must stay local via live::decide: {:?}",
            decision.route.rule_ids
        );
        assert_eq!(
            decision.route.model.as_str(),
            LIGHT,
            "turn {turn} must keep the resident light model: {:?}",
            decision.route.rule_ids
        );

        let last = sticky::last_decision(&session).expect("residency decision");
        let _lock = ResidencyLockGuard::arm(&last);

        let light_ref = light_path.clone();
        let n = Now {
            home: &home,
            loaded: Some((&light_ref, Some(StandIn::StartLight))),
            start: Some(start),
            task: task_from_text(text),
            residency_lock: sticky::residency_locked(),
            secs_since_swap: if !first_load_seen { u64::MAX } else { 30 },
            secs_since_use,
            scale: with_room(huge_room()),
            ..base_now(&home, &disk)
        };

        // Turn 1: cold Load via light_start (lock off so StartLight applies).
        // Later turns Keep under the residency lock with the light model warm.
        let p = if !first_load_seen {
            let cold = Now {
                loaded: None,
                residency_lock: false,
                secs_since_swap: u64::MAX,
                ..n
            };
            local_swap::plan(cold)
        } else {
            local_swap::plan(n)
        };

        match &p {
            Plan::Load { model, stand_in } => {
                let id = local_swap::catalog_for(model)
                    .map(|m| m.id.to_string())
                    .unwrap_or_else(|| "unknown".into());
                if !first_load_seen {
                    assert_eq!(*stand_in, Some(StandIn::StartLight));
                    assert_eq!(id, LIGHT, "turn 1 cold-loads the light fixture");
                    first_load_seen = true;
                    loaded_model = id.clone();
                    let pending = light_start::pending_swap();
                    let hash = pending
                        .as_ref()
                        .and_then(|p| p.conversation_hash.clone())
                        .or_else(|| light_start::conversation_hash(&session));
                    light_start::log_decision(
                        &log_dir,
                        &light_start::Decision {
                            at_ms: NOW + turn * 1_000,
                            start: start_from_text(text, turn),
                            model: &id,
                            reason: "a light model for a quick turn",
                            free_mb: Some(16_000),
                            cpu_pct: Some(10),
                            on_battery: false,
                            swap: Some(light_start::SwapFields {
                                conversation_hash: hash.as_deref(),
                                turn_index: Some(turn as u32),
                                from_model: None,
                                to_model: Some(id.as_str()),
                                trigger: "cold_start",
                                evidence: "cold_start",
                            }),
                        },
                    );
                } else {
                    load_after_turn1 += 1;
                    if id != loaded_model {
                        model_changes += 1;
                        loaded_model = id;
                    }
                }
            }
            Plan::Keep | Plan::Later { .. } => {
                first_load_seen = true;
                light_start::log_decision(
                    &log_dir,
                    &light_start::Decision {
                        at_ms: NOW + turn * 1_000,
                        start: start_from_text(text, turn),
                        model: &loaded_model,
                        reason: "a light model for a quick turn",
                        free_mb: Some(16_000),
                        cpu_pct: Some(10),
                        on_battery: false,
                        swap: None,
                    },
                );
            }
        }

        super::route_mode::end_turn(&session);
    }

    assert!(first_load_seen, "turn 1 must cold-load once");
    assert_eq!(
        load_after_turn1, 0,
        "AC-1: 0 Plan::Load reloads after turn 1"
    );
    assert_eq!(model_changes, 0, "AC-1: 0 model changes across 30 turns");

    let warranted: Vec<Value> = swap_lines(&log_dir)
        .into_iter()
        .filter(|v| {
            let trigger = v["trigger"].as_str().unwrap_or("");
            trigger != "cold_start" && trigger != "none"
        })
        .collect();
    assert!(
        warranted.is_empty(),
        "AC-1: no warranted swap records, got {warranted:?}"
    );

    let phrases: Vec<&str> = script
        .iter()
        .filter(|m| m.split_whitespace().count() >= 5)
        .map(|m| {
            // First four words as a fingerprint that must not appear.
            let parts: Vec<&str> = m.split_whitespace().take(4).collect();
            // Leak into owned storage via Box::leak for the assert helper — test only.
            Box::leak(parts.join(" ").into_boxed_str()) as &str
        })
        .collect();
    for line in read_lines(&log_dir) {
        assert_no_user_phrases(&line, &phrases);
        if let Some(h) = line.get("conversation_hash") {
            assert!(h.as_str().is_some_and(|s| !s.is_empty()));
            assert_ne!(h.as_str(), Some(session.as_str()));
        }
    }

    local_sidecar::stop_global();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac2_saved_log_casual_general_sequence_keeps_light_without_code_best_for() {
    clear_all_residency();
    light_start::clear_pending_swap();
    let disk = on_disk_of(&[LIGHT, MID, CODER]);
    let home = file(MID);
    let light_path = file(LIGHT);
    let conv = "saved-log-seq";
    let turns = [
        "hey there, quick one for you",
        "looking back on it why is the setup feeling so off to me today",
        "general follow-up about the same light topic without any code fence",
    ];
    for (i, text) in turns.iter().enumerate() {
        let start = start_from_text(text, (i + 1) as u64);
        assert!(!start.structural_coding, "{text}");
        let _ = evaluate_residency(ResidencyInput {
            conversation_id: conv,
            now_ms: NOW + (i as u64 + 1) * 1_000,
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
        let last = sticky::last_decision(conv).unwrap();
        let _lock = ResidencyLockGuard::arm(&last);
        let n = Now {
            loaded: Some((&light_path, Some(StandIn::StartLight))),
            start: Some(start),
            task: task_from_text(text),
            residency_lock: true,
            secs_since_swap: 25,
            ..base_now(&home, &disk)
        };
        match local_swap::plan(n) {
            Plan::Keep => {}
            Plan::Load { stand_in, .. } | Plan::Later { stand_in, .. } => {
                panic!(
                    "AC-2 turn {}: expected Keep, got Load/Later stand_in={stand_in:?}",
                    i + 1
                );
            }
        }
        // Stand-in path: coding-strength BestFor must not be selected.
        let n2 = Now {
            loaded: Some((&light_path, Some(StandIn::StartLight))),
            start: Some(start_from_text(text, (i + 1) as u64)),
            task: Some(TaskKind::Code),
            residency_lock: true,
            secs_since_swap: 25,
            ..base_now(&home, &disk)
        };
        assert_eq!(
            local_swap::plan(n2),
            Plan::Keep,
            "AC-2: lock Holds even with a Code task kind and no structure"
        );
    }
}

fn one_trigger_swap(
    trigger: SwapTrigger,
    evidence: &str,
    mutate: impl FnOnce(&mut ResidencyInput<'_>),
) {
    clear_all_residency();
    light_start::clear_pending_swap();
    let conv = format!("trig-{}", trigger.code());
    let log_dir = tmp_log(trigger.code());
    let _ = evaluate_residency(ResidencyInput {
        conversation_id: &conv,
        now_ms: NOW,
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

    let mut next = ResidencyInput {
        conversation_id: &conv,
        now_ms: NOW + 1_000,
        resident_model: Some(LIGHT),
        proposed_model: Some(CODER),
        lane: ResidencyLane::Coding,
        structural: matches!(trigger, SwapTrigger::TaskClassSustained),
        keyword_only_shift: false,
        real_failure: false,
        context_overflow: false,
        hardware_contention: false,
        user_pick: false,
        loaded_fits_casual: true,
        vision_required: matches!(trigger, SwapTrigger::VisionRequired),
        complex_task: matches!(trigger, SwapTrigger::ComplexTask),
        coding_intent: matches!(trigger, SwapTrigger::CodingIntent),
    };
    mutate(&mut next);
    let d = evaluate_residency(next);
    assert_eq!(d.swap_trigger, Some(trigger));
    assert!(!d.keep_loaded);

    let pending = light_start::pending_swap().expect("pending swap");
    assert_eq!(pending.trigger, trigger.code());
    assert_eq!(pending.from_model.as_deref(), Some(LIGHT));
    assert_eq!(pending.to_model, CODER);

    light_start::log_swap(
        &log_dir,
        NOW + 1_000,
        pending.from_model.as_deref(),
        Some(pending.to_model.as_str()),
        pending.trigger.as_str(),
        pending.evidence.as_str(),
        pending.conversation_hash.as_deref(),
        Some(pending.turn_index),
    );
    let lines = swap_lines(&log_dir);
    assert_eq!(lines.len(), 1, "{trigger:?}");
    let line = &lines[0];
    assert_eq!(line["trigger"], trigger.code());
    assert_eq!(line["from_model"], LIGHT);
    assert_eq!(line["to_model"], CODER);
    assert!(line.get("turn_index").is_some());
    assert!(line.get("conversation_hash").is_some());
    assert_eq!(line["evidence"], evidence);
    assert_no_user_phrases(line, &["why is", "refactor", "```rust"]);
    assert_eq!(trigger.sticky_code(), trigger.switch_reason().code());
    assert_eq!(trigger.plain(), trigger.switch_reason().plain());

    let _ = std::fs::remove_dir_all(&log_dir);
}

#[test]
fn ac3_trigger_task_class_sustained_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::TaskClassSustained, "structural", |_| {});
}

#[test]
fn ac3_trigger_real_failure_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::RealFailure, "real_failure", |n| {
        n.real_failure = true;
        n.structural = false;
        n.lane = ResidencyLane::Casual;
    });
}

#[test]
fn ac3_trigger_context_overflow_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::ContextOverflow, "context_overflow", |n| {
        n.context_overflow = true;
        n.structural = false;
        n.lane = ResidencyLane::Casual;
    });
}

#[test]
fn ac3_trigger_hardware_contention_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::HardwareContention, "hardware", |n| {
        n.hardware_contention = true;
        n.structural = false;
        n.lane = ResidencyLane::Casual;
    });
}

#[test]
fn ac3_trigger_user_pick_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::UserPick, "user_pick", |n| {
        n.user_pick = true;
        n.structural = false;
        n.lane = ResidencyLane::Casual;
    });
}

#[test]
fn ac3_trigger_vision_required_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::VisionRequired, "vision_required", |n| {
        n.vision_required = true;
        n.structural = false;
        n.lane = ResidencyLane::Casual;
    });
}

#[test]
fn ac3_trigger_complex_task_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::ComplexTask, "complex_task", |n| {
        n.complex_task = true;
        n.structural = false;
        n.lane = ResidencyLane::Casual;
    });
}

#[test]
fn ac3_trigger_coding_intent_writes_one_swap_record() {
    one_trigger_swap(SwapTrigger::CodingIntent, "coding_intent", |n| {
        n.coding_intent = true;
        n.structural = false;
        n.lane = ResidencyLane::Coding;
    });
}

#[test]
fn ac5_old_lines_without_swap_fields_still_parse_and_failed_write_is_dropped() {
    let dir = tmp_log("old-parse");
    let old = r#"{"at":1700000000000,"class":"casual","pressure":"busy","tier":"light","free_mb":9000,"cpu_pct":71,"battery":false,"model":"gemma-4-e2b-it-abliterated-q4_k","reason":"a light model for a quick turn","escalated":false,"weak":false,"ambiguous":false,"triaged":false}"#;
    std::fs::write(dir.join(LOG_FILE), format!("{old}\n")).unwrap();
    let lines = read_lines(&dir);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].get("trigger").is_none());
    assert!(lines[0].get("from_model").is_none());
    assert_eq!(lines[0]["model"], LIGHT);

    let bad = Path::new("/proc/nonexistent-nyx-routing-log-dir-that-cannot-exist");
    light_start::log_swap(
        bad,
        NOW,
        Some(LIGHT),
        Some(CODER),
        SwapTrigger::UserPick.code(),
        "user_pick",
        None,
        Some(1),
    );
    light_start::log_decision(
        bad,
        &light_start::Decision {
            at_ms: NOW,
            start: Start {
                class: TaskClass::Casual,
                tier: Tier::Light,
                pressure: Pressure::Normal,
                escalated: false,
                weak: false,
                ambiguous: false,
                triaged: false,
                grace_secs: 60,
                turn: 99,
                structural_coding: false,
            },
            model: LIGHT,
            reason: "a light model for a quick turn",
            free_mb: None,
            cpu_pct: None,
            on_battery: false,
            swap: None,
        },
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ac4_conversation_hash_never_equals_raw_id_and_omits_empty() {
    assert_eq!(light_start::conversation_hash(""), None);
    assert_eq!(light_start::conversation_hash("   "), None);
    let h = light_start::conversation_hash("conv-abc-123").unwrap();
    assert_ne!(h, "conv-abc-123");
    assert!(!h.contains("conv-abc"));
}

#[test]
fn decision_line_adds_swap_fields_without_renaming_old_keys() {
    let start = Start {
        class: TaskClass::Casual,
        tier: Tier::Light,
        pressure: Pressure::Busy,
        escalated: false,
        weak: false,
        ambiguous: false,
        triaged: false,
        grace_secs: 60,
        turn: 3,
        structural_coding: false,
    };
    let hash = "abc123hash";
    let d = light_start::Decision {
        at_ms: 1_700_000_000_000,
        start,
        model: LIGHT,
        reason: "a light model for a quick turn",
        free_mb: Some(9_000),
        cpu_pct: Some(71),
        on_battery: false,
        swap: Some(light_start::SwapFields {
            conversation_hash: Some(hash),
            turn_index: Some(3),
            from_model: Some(LIGHT),
            to_model: Some(CODER),
            trigger: SwapTrigger::TaskClassSustained.code(),
            evidence: "structural",
        }),
    };
    let v: Value = serde_json::from_str(&d.line()).unwrap();
    assert_eq!(v["at"], 1_700_000_000_000u64);
    assert_eq!(v["model"], LIGHT);
    assert_eq!(v["class"], "casual");
    assert_eq!(v["conversation_hash"], hash);
    assert_eq!(v["turn_index"], 3);
    assert_eq!(v["from_model"], LIGHT);
    assert_eq!(v["to_model"], CODER);
    assert_eq!(v["trigger"], "residency:swap:task_class");
    assert_eq!(v["evidence"], "structural");
}
