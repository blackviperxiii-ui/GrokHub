use super::*;
use crate::route::live::Decision;
use crate::route::log::RouteRecord;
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
    }
}

#[test]
fn infer_stage_decision_maps_rules_to_five_stages() {
    let mut rec = RouteRecord {
        class: "chat:default".to_string(),
        rule_ids: vec!["size:warm_local".to_string()],
        ..RouteRecord::default()
    };
    let local_dec = dummy_decision(crate::route::local::PROVIDER_LOCAL, "local:std");
    let s3 = infer_stage_decision(&rec, &local_dec, false, true);
    assert_eq!(s3.target, RouteTarget::Local);
    assert_eq!(s3.stage, RouteStage::Stage3StickyWarm);
    assert!(!s3.auto_escalated);

    let cloud_dec = dummy_decision("xai", "grok-4");
    rec.rule_ids = vec![contention::RULE.to_string()];
    let s1 = infer_stage_decision(&rec, &cloud_dec, true, false);
    assert_eq!(s1.target, RouteTarget::Frontier);
    assert_eq!(s1.stage, RouteStage::Stage1ResourceGate);
    assert!(s1.auto_escalated);

    rec.rule_ids = vec!["local:escalate_verify".to_string()];
    let s4 = infer_stage_decision(&rec, &cloud_dec, false, false);
    assert_eq!(s4.stage, RouteStage::Stage4RuntimeEscalation);
    assert!(s4.auto_escalated);

    rec.rule_ids = vec!["offline:switch".to_string()];
    let s0 = infer_stage_decision(&rec, &local_dec, false, false);
    assert_eq!(s0.stage, RouteStage::Stage0PinPrivacy);
    assert!(!s0.auto_escalated);

    rec.rule_ids = vec!["auto:big_online".to_string()];
    let s2 = infer_stage_decision(&rec, &cloud_dec, false, false);
    assert_eq!(s2.stage, RouteStage::Stage2ComplexityContext);
    assert!(s2.auto_escalated);

    // Real Auto-Route 3 Verdict::rule() strings.
    rec.rule_ids = vec!["stage0:local_only".to_string()];
    let real0 = infer_stage_decision(&rec, &local_dec, false, false);
    assert_eq!(real0.stage, RouteStage::Stage0PinPrivacy);
    assert_eq!(real0.reason_code, "stage0:local_only");
    assert!(!real0.auto_escalated);

    rec.rule_ids = vec!["stage1:contended".to_string()];
    let real1 = infer_stage_decision(&rec, &cloud_dec, false, false);
    assert_eq!(real1.stage, RouteStage::Stage1ResourceGate);
    assert_eq!(real1.reason_code, "stage1:contended");
    assert!(real1.auto_escalated);

    rec.rule_ids = vec!["stage2:difficulty".to_string()];
    let real2 = infer_stage_decision(&rec, &cloud_dec, false, false);
    assert_eq!(real2.stage, RouteStage::Stage2ComplexityContext);
    assert_eq!(real2.reason_code, "stage2:difficulty");
    assert!(real2.auto_escalated);

    rec.rule_ids = vec!["stage3:fits".to_string()];
    let real3 = infer_stage_decision(&rec, &local_dec, false, true);
    assert_eq!(real3.stage, RouteStage::Stage3StickyWarm);
    assert_eq!(real3.reason_code, "stage3:fits");
    assert!(!real3.auto_escalated);

    rec.rule_ids = vec!["stage4:two_strikes".to_string()];
    let real4 = infer_stage_decision(&rec, &cloud_dec, false, false);
    assert_eq!(real4.stage, RouteStage::Stage4RuntimeEscalation);
    assert_eq!(real4.reason_code, "stage4:two_strikes");
    assert!(real4.auto_escalated);
}

#[test]
fn adapters_record_stage_turns_and_user_overrides_asynchronously() {
    let dir = crate::harness::test_dir("route-telemetry-adapters");
    let stage = StageDecision {
        target: RouteTarget::Local,
        stage: RouteStage::Stage3StickyWarm,
        reason_code: "size:warm_local".to_string(),
        auto_escalated: false,
        was_warm: true,
        task_class: "chat:default".to_string(),
    };
    assert!(record_stage_turn(
        &dir,
        &stage,
        256,
        Some(120),
        Some(38.0),
        0,
        1_000_000
    ));
    assert!(record_user_override(
        &dir,
        UserOverrideEvent {
            override_kind: UserOverride::RetryFrontier,
            task_class: "chat:default".to_string(),
            prompt_tokens: 256,
            was_warm: true,
        },
        1_000_500,
    ));
    assert!(record_user_override(
        &dir,
        UserOverrideEvent {
            override_kind: UserOverride::KeepLocal,
            task_class: "chat:default".to_string(),
            prompt_tokens: 128,
            was_warm: false,
        },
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
            route_reason_code: "size:warm_local".to_string(),
            was_warm: true,
            prompt_tokens: 256,
            ttft_ms: Some(150),
            tg_tps: Some(60.0),
            tool_failures: 0,
            auto_escalated: i < 30,
            user_override: None,
            contention_state: ContentionState::Idle,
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
