use super::*;
use crate::route::live::Decision;
use crate::route::log::RouteRecord;
use crate::route::route_mode::{self, RouteMode, TurnOverride};
use crate::route::stages::{Reason, Side, Verdict};
use crate::route::Route;
use nyx_core::hardware_tier::{EngineSupport, KvQuant, Pool};

fn test_plan(tier: HardwareTier, fp: &str) -> HardwarePlan {
    let band = tier.band();
    HardwarePlan {
        version: nyx_core::hardware_tier::CACHE_VERSION,
        fingerprint: fp.to_string(),
        backend: "cuda".to_string(),
        pool: Pool::Vram,
        tier,
        headroom_mb: 12_000,
        model_min_b: band.model_min_b,
        model_max_b: band.model_max_b,
        model_id: Some("test-model".to_string()),
        kv: KvQuant::Q8,
        ctx_ceiling: band.ctx_max,
        escalation: band.escalation,
        fit: true,
        engine: EngineSupport::default(),
        bench: None,
    }
}

fn dummy_decision(provider: &str, model: &str) -> Decision {
    Decision {
        route: Route {
            provider: provider.to_string(),
            model: model.to_string(),
            effort: None,
            reason: String::new(),
            rule_ids: Vec::new(),
            candidates_n: 0,
            settings: None,
            no_route: false,
            replaced: None,
            cost_class: nyx_core::model_registry::cost_class::CostClass::Included,
            base: None,
            needs_confirm: None,
        },
        d: 0,
        holdout: false,
        recover: false,
        live: true,
        tune: None,
        timing: Default::default(),
        goal: None,
        comparison: None,
        placed: None,
        casual: false,
    }
}

#[test]
fn stage_verdicts_map_to_rule_ids_and_auto_escalation() {
    let fits = Verdict {
        side: Side::Local,
        reason: Reason::Fits,
    };
    assert_eq!(fits.rule(), "stage3:fits");
    assert_eq!(stage_of(fits.reason), RouteStage::Stage3StickyWarm);
    assert!(!auto_escalated(fits));

    let contended = Verdict {
        side: Side::Frontier,
        reason: Reason::Contended,
    };
    assert_eq!(contended.rule(), "stage1:contended");
    assert_eq!(stage_of(contended.reason), RouteStage::Stage1ResourceGate);
    assert!(auto_escalated(contended));

    let struck = Verdict {
        side: Side::Frontier,
        reason: Reason::StruckOut,
    };
    assert_eq!(struck.rule(), "stage4:two_strikes");
    assert_eq!(stage_of(struck.reason), RouteStage::Stage4RuntimeEscalation);
    assert!(auto_escalated(struck));

    let local_only = Verdict {
        side: Side::Local,
        reason: Reason::LocalOnly,
    };
    assert_eq!(local_only.rule(), "stage0:local_only");
    assert_eq!(stage_of(local_only.reason), RouteStage::Stage0PinPrivacy);
    assert!(!auto_escalated(local_only));

    let difficulty = Verdict {
        side: Side::Frontier,
        reason: Reason::Difficulty,
    };
    assert_eq!(difficulty.rule(), "stage2:difficulty");
    assert_eq!(
        stage_of(difficulty.reason),
        RouteStage::Stage2ComplexityContext
    );
    assert!(auto_escalated(difficulty));
}

#[test]
fn record_turn_reads_the_stage_rule_from_the_route_record() {
    let rec = RouteRecord {
        class: "chat:default".to_string(),
        rule_ids: vec!["stage4:two_strikes".to_string()],
        ..RouteRecord::default()
    };
    let cloud_dec = dummy_decision("xai", "grok-4");
    let (verdict, recognized) = verdict_from_record(&rec, &cloud_dec);
    assert!(recognized);
    assert_eq!(verdict.reason, Reason::StruckOut);
    assert_eq!(verdict.side, Side::Frontier);
    assert!(auto_escalated(verdict));
    assert_eq!(runtime_reason(&rec, false), Some("stage4:two_strikes"));
}

#[test]
fn local_fallback_keeps_the_completed_route_target() {
    let rec = RouteRecord {
        class: "chat:default".to_string(),
        rule_ids: vec!["stage2:difficulty".to_string()],
        ..RouteRecord::default()
    };
    let local_dec = dummy_decision(crate::route::local::PROVIDER_LOCAL, "local:std");
    let (verdict, recognized) = verdict_from_record(&rec, &local_dec);
    assert!(recognized);
    assert_eq!(verdict.reason, Reason::Difficulty);
    assert_eq!(verdict.side, Side::Local);
    assert!(!auto_escalated(verdict));
    assert!(!recorded_auto_escalated(&rec, &local_dec));
}

#[test]
fn unmatched_cloud_calls_are_not_marked_auto_escalated() {
    let rec = RouteRecord {
        class: "chat:default".to_string(),
        rule_ids: vec!["model:next".to_string()],
        ..RouteRecord::default()
    };
    let cloud_dec = dummy_decision("xai", "grok-4");
    let (verdict, recognized) = verdict_from_record(&rec, &cloud_dec);
    assert!(!recognized);
    assert_eq!(verdict.side, Side::Frontier);
    assert!(!recorded_auto_escalated(&rec, &cloud_dec));
}

#[test]
fn verify_escalate_beats_the_preliminary_fits_verdict() {
    let rec = RouteRecord {
        class: "chat:default".to_string(),
        rule_ids: vec![
            "stage3:fits".to_string(),
            "local:escalate_verify".to_string(),
        ],
        ..RouteRecord::default()
    };
    assert_eq!(runtime_reason(&rec, false), Some("local:escalate_verify"));
    assert_eq!(runtime_reason(&rec, true), None);
}

#[test]
fn stage_turns_and_user_overrides_record_asynchronously() {
    let dir = crate::harness::test_dir("route-telemetry-verdicts");
    assert!(record_stage_turn(
        &dir,
        Verdict {
            side: Side::Local,
            reason: Reason::Fits,
        },
        "chat:default",
        true,
        256,
        Some(120),
        Some(38.0),
        0,
        1_000_000
    ));
    assert!(record_user_override(
        &dir,
        "chat",
        TurnOverride::RetryFrontier,
        1_000_500,
    ));
    assert!(record_user_override(
        &dir,
        "chat",
        TurnOverride::KeepLocal,
        1_001_000,
    ));
    assert!(flush());

    let store = TelemetryStore::open(&dir.join(core::DB_FILE)).unwrap();
    let rows = store.recent(10).unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].event.user_override, Some(UserOverride::KeepLocal));
    assert_eq!(
        rows[1].event.user_override,
        Some(UserOverride::RetryFrontier)
    );
    assert_eq!(rows[2].event.tg_tps, Some(38.0));
    assert_eq!(rows[2].event.route_reason_code, "stage3:fits");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn note_override_records_retry_and_keep_local_and_always_local_refuses_retry() {
    let dir = crate::harness::test_dir("route-telemetry-overrides");
    route_mode::save(&dir, RouteMode::Auto).unwrap();
    route_mode::note_override(&dir, "chat-retry", TurnOverride::RetryFrontier).unwrap();
    route_mode::note_override(&dir, "chat-keep", TurnOverride::KeepLocal).unwrap();
    assert!(flush());
    let store = TelemetryStore::open(&dir.join(core::DB_FILE)).unwrap();
    let rows = store.recent(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].event.user_override, Some(UserOverride::KeepLocal));
    assert_eq!(
        rows[1].event.user_override,
        Some(UserOverride::RetryFrontier)
    );
    drop(store);

    route_mode::save(&dir, RouteMode::AlwaysLocal).unwrap();
    let err =
        route_mode::note_override(&dir, "chat-local", TurnOverride::RetryFrontier).unwrap_err();
    assert!(err.contains("Always Local"));
    assert!(flush());
    let store = TelemetryStore::open(&dir.join(core::DB_FILE)).unwrap();
    assert_eq!(store.recent(10).unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn effective_for_plan_reads_tuned_values_and_resets_on_new_hardware() {
    let dir = crate::harness::test_dir("route-telemetry-cache");
    let p1 = test_plan(HardwareTier::Tier2, "fp-one");
    let mut t = TunedThresholds::for_plan(&p1);
    t.by_class.insert("code:edit-small".to_string(), 65);
    core::save_thresholds(&dir.join(core::THRESHOLDS_FILE), &t).unwrap();

    assert_eq!(effective_for_plan(&dir, &p1, "code:edit-small"), 65);
    assert_eq!(effective_for_plan(&dir, &p1, "chat:default"), 75);

    let p2 = test_plan(HardwareTier::Tier1, "fp-two");
    assert_eq!(effective_for_plan(&dir, &p2, "code:edit-small"), 55);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn maybe_tune_updates_threshold_and_requests_reprobe_on_tps_drop() {
    let _lock = super::super::hardware_profiler::TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    use nyx_core::hardware_tier::MicroBench;
    use nyx_core::local_picker::CpuSimd;
    use nyx_core::local_profile::{
        CpuInfo, DiskKind, Gpu, GpuVendor, LocalProfile, PowerInfo, Thermal,
    };

    let dir = crate::harness::test_dir("route-telemetry-e2e-tune");
    let profile = LocalProfile {
        os: "linux",
        arch: "x86_64",
        gpus: vec![Gpu {
            vendor: GpuVendor::Nvidia,
            name: "test GPU".into(),
            vram_mb: 16_384,
            free_vram_mb: Some(16_000),
            integrated: false,
            unified: false,
            driver: String::new(),
            device_id: None,
            gfx: None,
        }],
        cpu: CpuInfo::new(16, 8, 0, CpuSimd::Avx2),
        ram_mb: 32_768,
        free_ram_mb: Some(24_000),
        power: PowerInfo::default(),
        thermal: Thermal::Nominal,
        free_disk_mb: 500_000,
        disk_kind: DiskKind::Nvme,
        ram_speed_mhz: None,
    };

    super::super::hardware_profiler::start(&dir, &profile);
    let initial = MicroBench {
        model_id: "gemma-4-e2b-it-abliterated-q4_k".into(),
        prefill_tok_s: 2_000.0,
        decode_tok_s: 100.0,
    };
    super::super::hardware_profiler::record(&dir, initial);
    let plan = super::super::hardware_profiler::current().expect("hardware plan set");
    let base_bar = plan.escalation;

    let store = TelemetryStore::open(&dir.join(core::DB_FILE)).unwrap();
    for i in 0..100 {
        let ev = TelemetryEvent {
            timestamp: 10_000 + i,
            hardware_tier: plan.tier,
            hardware_fingerprint: plan.fingerprint.clone(),
            os_backend: "linux/cuda".to_string(),
            task_class: "chat:default".to_string(),
            route_target: RouteTarget::Local,
            route_stage: RouteStage::Stage3StickyWarm,
            route_reason_code: "stage3:fits".to_string(),
            was_warm: true,
            prompt_tokens: 256,
            ttft_ms: Some(150),
            tg_tps: Some(60.0),
            tool_failures: 0,
            auto_escalated: i < 30,
            user_override: None,
            contention_state: ContentionState::Idle,
            route_lane: RouteLane::Local,
            origin_lane: None,
            task_kind: String::new(),
            model_id: String::new(),
            estimated_frontier_tokens_saved: 0,
            estimated_cost_saved_usd: 0.0,
            free_quota_band: None,
        };
        store.insert(&ev).unwrap();
    }
    drop(store);

    let outcome = maybe_tune(&dir, 50_000).expect("tuner should fire at 100 turns");
    assert!(outcome.reprobe_required);
    assert_eq!(
        effective_escalation_bar(&dir, "chat:default"),
        Some(base_bar - core::THRESHOLD_STEP)
    );

    let refreshed = MicroBench {
        model_id: "gemma-4-e2b-it-abliterated-q4_k".into(),
        prefill_tok_s: 1_200.0,
        decode_tok_s: 60.0,
    };
    super::super::hardware_profiler::record(&dir, refreshed.clone());
    assert_eq!(
        super::super::hardware_profiler::current().unwrap().bench,
        Some(refreshed)
    );
    let _ = std::fs::remove_dir_all(dir);
}
