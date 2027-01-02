use std::sync::atomic::AtomicUsize;

use nyx_core::model_registry::store::{load_registry, save_registry};
use nyx_core::model_registry::{Listing, ModelMeta, SourceKind};
use nyx_core::route_telemetry::{Rate, StoredTelemetryRow};

use super::*;
use crate::client::{
    ClientError, ContentPart, InputItem, ModelClient, ResponsesRequest, StreamEvent, TurnOutput,
};
use crate::route::ask::AskContext;
use crate::route::chat_online_first_tests::{
    non_holdout_session, setup_env, CountingLocalRt, HolderGuard,
};
use crate::route::hardware_profiler::PlanForTests;
use crate::route::live::Decision;
use crate::route::local::{ForceOn, PROVIDER_LOCAL};
use crate::route::log::RouteRecord;
use crate::route::route_mode::{self, RouteMode, TurnOverride};
use crate::route::stages::{Reason, Side, Verdict};
use crate::route::Route;
use crate::route::{escalate, handoff, knn, ladder, live, local_sidecar, log};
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
        capture: None,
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
            detail: Default::default(),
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

#[test]
fn persisted_telemetry_finalizes_savings_for_tracked_turns_and_preserves_history() {
    let dir = crate::harness::test_dir("route-telemetry-finalize-savings");
    let db_path = dir.join(core::DB_FILE);

    // Pre-existing historical row keeps its stored savings untouched.
    let store = TelemetryStore::open(&db_path).unwrap();
    let historical = TelemetryEvent {
        timestamp: 1_000,
        hardware_tier: HardwareTier::Tier2,
        hardware_fingerprint: "fp-hist".to_string(),
        os_backend: "linux/cuda".to_string(),
        task_class: "chat:default".to_string(),
        route_target: RouteTarget::Local,
        route_stage: RouteStage::Stage3StickyWarm,
        route_reason_code: "cost:local_warm".to_string(),
        was_warm: true,
        prompt_tokens: 111,
        ttft_ms: None,
        tg_tps: None,
        tool_failures: 0,
        auto_escalated: false,
        user_override: None,
        contention_state: ContentionState::Idle,
        route_lane: RouteLane::Local,
        origin_lane: None,
        task_kind: "chat".to_string(),
        model_id: "local:small".to_string(),
        estimated_frontier_tokens_saved: 777,
        estimated_cost_saved_usd: 0.007,
        free_quota_band: None,
        detail: Default::default(),
    };
    store.insert(&historical).unwrap();
    drop(store);

    let make_ev =
        |ts: i64, prompt_tokens: u64, tool_failures: u32, saved: u64, usd: f64| TelemetryEvent {
            timestamp: ts,
            prompt_tokens,
            tool_failures,
            estimated_frontier_tokens_saved: saved,
            estimated_cost_saved_usd: usd,
            ..historical.clone()
        };

    // Enqueue tracked failed turn, tracked succeeded turn, and untracked call.
    let fail_key = Some(turn_telemetry_key("chat-fail", 1));
    let ok_key = Some(turn_telemetry_key("chat-ok", 2));
    assert!(ensure_writer(&dir, |w| {
        w.enqueue_for_turn(make_ev(2_000, 321, 2, 1_500, 0.015), fail_key.clone())
            && w.finalize_turn(fail_key.clone().unwrap(), false)
            && w.enqueue_for_turn(make_ev(3_000, 654, 1, 2_400, 0.024), ok_key.clone())
            && w.finalize_turn(ok_key.clone().unwrap(), true)
            && w.enqueue_for_turn(make_ev(4_000, 222, 0, 900, 0.009), None)
    }));
    assert!(flush());

    let store = TelemetryStore::open(&db_path).unwrap();
    let rows: Vec<_> = store.recent(10).unwrap().into_iter().rev().collect();
    assert_eq!(rows.len(), 4);

    // Historical row untouched.
    assert_eq!(rows[0].event.prompt_tokens, 111);
    assert_eq!(rows[0].event.estimated_frontier_tokens_saved, 777);
    assert!((rows[0].event.estimated_cost_saved_usd - 0.007).abs() < 1e-9);

    // Failed tracked turn: zero saved tokens & usd, actual prompt_tokens & tool_failures kept.
    assert_eq!(rows[1].event.prompt_tokens, 321);
    assert_eq!(rows[1].event.tool_failures, 2);
    assert_eq!(rows[1].event.estimated_frontier_tokens_saved, 0);
    assert_eq!(rows[1].event.estimated_cost_saved_usd, 0.0);

    // Succeeded tracked turn: final savings persisted.
    assert_eq!(rows[2].event.prompt_tokens, 654);
    assert_eq!(rows[2].event.tool_failures, 1);
    assert_eq!(rows[2].event.estimated_frontier_tokens_saved, 2_400);
    assert!((rows[2].event.estimated_cost_saved_usd - 0.024).abs() < 1e-9);

    // Untracked call: written immediately unchanged.
    assert_eq!(rows[3].event.prompt_tokens, 222);
    assert_eq!(rows[3].event.estimated_frontier_tokens_saved, 900);
    assert!((rows[3].event.estimated_cost_saved_usd - 0.009).abs() < 1e-9);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn telemetry_finalize_turn_zeroes_pending_even_when_flushed_between_call_and_end() {
    let dir = crate::harness::test_dir("route-telemetry-finalize-mid-flush");
    let db_path = dir.join(core::DB_FILE);
    let key = "chat-mid-flush";
    let turn_id = 42u64;
    let tk = turn_telemetry_key(key, turn_id);

    let ev = TelemetryEvent {
        timestamp: 5_000,
        hardware_tier: HardwareTier::Tier2,
        hardware_fingerprint: "fp-mid".to_string(),
        os_backend: "linux/cuda".to_string(),
        task_class: "code:edit".to_string(),
        route_target: RouteTarget::Local,
        route_stage: RouteStage::Stage3StickyWarm,
        route_reason_code: "cost:local_warm".to_string(),
        was_warm: true,
        prompt_tokens: 400,
        ttft_ms: None,
        tg_tps: None,
        tool_failures: 1,
        auto_escalated: false,
        user_override: None,
        contention_state: ContentionState::Idle,
        route_lane: RouteLane::Local,
        origin_lane: None,
        task_kind: "coding".to_string(),
        model_id: "local:std".to_string(),
        estimated_frontier_tokens_saved: 1_234,
        estimated_cost_saved_usd: 0.012,
        free_quota_band: None,
        detail: Default::default(),
    };

    assert!(ensure_writer(&dir, |w| w.enqueue_for_turn(ev, Some(tk))));
    assert!(flush());
    // Before finalize_turn, persisted row holds 0 (not premature provisional savings).
    let store = TelemetryStore::open(&db_path).unwrap();
    let mid = store.recent(1).unwrap();
    assert_eq!(mid[0].event.estimated_frontier_tokens_saved, 0);
    assert_eq!(mid[0].event.estimated_cost_saved_usd, 0.0);
    assert_eq!(mid[0].event.prompt_tokens, 400);
    drop(store);

    // Finalizing as succeeded writes the finalized savings onto the existing row.
    assert!(finalize_turn(&dir, key, turn_id, true));
    assert!(flush());
    let store = TelemetryStore::open(&db_path).unwrap();
    let done = store.recent(1).unwrap();
    assert_eq!(done[0].event.estimated_frontier_tokens_saved, 1_234);
    assert!((done[0].event.estimated_cost_saved_usd - 0.012).abs() < 1e-9);
    assert_eq!(done[0].event.prompt_tokens, 400);
    assert_eq!(done[0].event.tool_failures, 1);

    let _ = std::fs::remove_dir_all(dir);
}

const SMALL: &str = "gemma-4-e2b-it-abliterated-q4_k";
const CODER: &str = "qwen2.5-coder-7b-instruct-q4_k_m";
const CASUAL: &str = "for sure so hows your day going so far";
const HARD: &str = "Refactor the payment service and the ledger across every crate in the repo, \
    migrate the database schema without downtime, and fix the race condition in the worker pool";

/// One chat in a scratch config folder, with `models` installed.
struct Chat {
    dir: PathBuf,
    id: String,
    _guards: (crate::perm::ConfigGuard, HolderGuard),
}

impl Chat {
    fn new(name: &str, models: &[&str]) -> Self {
        let dir = setup_env(name, true, false, false, None);
        let mut reg = load_registry(&dir);
        let mut rows: Vec<ModelMeta> = crate::route::local::TIERS
            .iter()
            .map(|t| crate::route::local::tier_meta(t))
            .collect();
        rows.extend(models.iter().map(|id| ModelMeta {
            id: (*id).into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            ..ModelMeta::default()
        }));
        reg.apply_refresh(&[Listing::new(SourceKind::Local, rows)], &[], 2);
        save_registry(&dir, &reg).unwrap();
        crate::route::table::rebuild(&dir, None, true, 1_000_000);
        log::take_load_ms();
        Self {
            _guards: (crate::perm::ConfigGuard::set(&dir), HolderGuard::set(None)),
            id: non_holdout_session(name),
            dir,
        }
    }

    fn call<'a>(&'a self, turn: u64, text: &'a str) -> RouteCall<'a> {
        RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.3",
            session: &self.id,
            turn_id: Some(turn),
            text,
            ctx_tokens: 850,
            providers: true,
            ..RouteCall::default()
        }
    }

    /// A decision made by hand, captured the way the router captures one.
    fn decided(&self, call: &RouteCall<'_>, model: &str, rules: &[&str]) -> Decision {
        let local = catalog(model).is_some() || model.starts_with("local:");
        let mut d = dummy_decision(if local { PROVIDER_LOCAL } else { "xai" }, model);
        d.d = 40;
        d.route.rule_ids = rules.iter().map(|r| (*r).to_string()).collect();
        let loaded = local_sidecar::loaded();
        let installed: Vec<&str> = nyx_core::local_setup::local_models()
            .iter()
            .map(|m| m.id)
            .collect();
        d.capture = Some(Box::new(capture(
            call,
            Seen {
                ask: None,
                prior: &[],
                d: 0.4,
                rules: &d.route.rule_ids,
                installed: &installed,
                resident: loaded.as_ref().map(|l| l.model.as_path()),
                knn: None,
                looped: false,
                user_choice: false,
                local_window: None,
                routed: model.into(),
                routed_local: local,
            },
        )));
        d
    }

    fn log(&self, call: &RouteCall<'_>, d: &Decision, ok: bool) -> RouteRecord {
        let model = d.send_model(call.model);
        let sent = RouteCall {
            provider: &d.route.provider,
            model: &model,
            ..*call
        };
        let done = RouteDone {
            ok,
            latency_ms: 10_000,
            ..RouteDone::default()
        };
        live::route_log(&self.dir, &sent, d, &done)
    }

    fn run(&self, turn: u64, model: &str, rules: &[&str]) -> RouteRecord {
        let call = self.call(turn, "hello");
        self.log(&call, &self.decided(&call, model, rules), true)
    }

    /// Stored rows, oldest first.
    fn rows(&self) -> Vec<StoredTelemetryRow> {
        assert!(flush());
        let path = self.dir.join(core::DB_FILE);
        if !path.exists() {
            return Vec::new();
        }
        let mut rows = TelemetryStore::open(&path).unwrap().recent(100).unwrap();
        rows.reverse();
        rows
    }

    fn details(&self) -> Vec<TurnDetail> {
        self.rows().into_iter().map(|r| r.event.detail).collect()
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        flush();
        local_sidecar::stop_global();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn load(model: &str) {
    let file = catalog(model).expect("in the catalog").file;
    local_sidecar::plant_model_for_test(&Path::new("/home/user/models").join(file));
}

fn warm() -> ForceOn {
    ForceOn::with(Some(Arc::new(CountingLocalRt {
        calls: Arc::new(AtomicUsize::new(0)),
    })))
}

struct Cloud;

impl ModelClient for Cloud {
    fn stream(
        &self,
        _req: &ResponsesRequest,
        _cancel: &crate::CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        sink(StreamEvent::TextDelta("online reply".into()));
        Ok(TurnOutput {
            text: "online reply".into(),
            ..TurnOutput::default()
        })
    }
}

fn stream(id: &str, text: &str, turn: u64) -> String {
    let req = ResponsesRequest {
        model: "grok-4.3".into(),
        effort: None,
        input: vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText(text.into())],
        }],
        conversation_id: id.into(),
        tools: Vec::new(),
        hosted_search: false,
        call_timeout: None,
        text_format: None,
    };
    live::stream_routed_for_turn(
        &Cloud,
        &req,
        &crate::CancelToken::new(),
        &mut |_| {},
        "chat:default",
        Some(turn),
        None,
    )
    .unwrap()
    .text
}

#[test]
fn a_routed_turn_stores_its_outcome_and_no_swap() {
    let chat = Chat::new("tel-v3-ok", &[SMALL]);
    let _plan = PlanForTests::set(crate::route::stages_tests::plan(HardwareTier::Tier1));
    let _on = warm();
    load(SMALL);
    assert_eq!(
        stream(&chat.id, CASUAL, live::new_user_turn_id()),
        "local reply"
    );
    let rows = chat.details();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.turn_success, Some(true));
    assert_eq!(row.swapped, Some(false));
    assert_eq!(row.swap_cost_ms, Some(0));
    assert_eq!(row.resident_model_before.as_deref(), Some(SMALL));
    assert_eq!(row.served_model.as_deref(), Some(SMALL));
    assert_eq!(row.local_tried, [SMALL]);
    assert_eq!(row.fallback_reason, None);
    assert_eq!(row.task_level.as_deref(), Some("light"));
    assert_eq!(row.knn_confidence, None, "no embedding model");
    assert_eq!(row.knn_confidence_calibrated, None);
    assert_eq!(row.retry_count, Some(0));
    assert_eq!(row.user_correction, Some(false));
    assert_eq!(row.has_image, Some(false));
    assert_eq!(row.needs_tools, Some(false));
    assert_eq!(row.loop_detected, Some(false));
    assert_eq!(row.test_or_lint_passed, None);
    let (_, rec) = log::route_records(&chat.dir, 1).pop().unwrap();
    assert_eq!(row.difficulty_score, Some(rec.d));
    assert_eq!(rec.turn.as_ref(), Some(row));
}

#[test]
fn a_swap_stores_its_load_time_and_a_cold_start_is_no_swap() {
    let chat = Chat::new("tel-v3-swap", &[SMALL, CODER]);
    let call = chat.call(1, "hello");
    let d = chat.decided(&call, SMALL, &[]);
    load(SMALL);
    log::note_load_ms(2_500);
    chat.log(&call, &d, true);

    let call = chat.call(2, "hello");
    let d = chat.decided(&call, CODER, &[]);
    load(CODER);
    log::note_load_ms(6_000);
    chat.log(&call, &d, true);

    let call = chat.call(3, "hello");
    chat.log(&call, &chat.decided(&call, CODER, &[]), false);

    let rows = chat.details();
    let seen: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.resident_model_before.as_deref(),
                r.swapped,
                r.swap_cost_ms,
                r.turn_success,
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            (None, Some(false), Some(2_500), Some(true)),
            (Some(SMALL), Some(true), Some(6_000), Some(true)),
            (Some(CODER), Some(false), Some(0), Some(false)),
        ]
    );
    assert_eq!(rows[2].served_model, None);
    assert_eq!(rows[2].local_tried, [CODER]);
}

#[test]
fn calls_of_one_turn_share_its_index_and_hashed_chat() {
    let chat = Chat::new("tel-v3-index", &[]);
    chat.run(7, "grok-4.3", &[]);
    chat.run(7, "grok-4.3", &[]);
    chat.run(8, "grok-4.3", &[]);
    // The count outlives the process.
    turns().remove(&chat.id);
    chat.run(9, "grok-4.3", &[]);
    let rows = chat.details();
    let indexes: Vec<_> = rows.iter().map(|r| r.turn_index).collect();
    assert_eq!(indexes, [Some(0), Some(0), Some(1), Some(2)]);
    let hash = core::conversation_hash(&chat.id);
    assert_ne!(hash, chat.id);
    assert!(rows
        .iter()
        .all(|r| r.conversation_id.as_ref() == Some(&hash)));
}

#[test]
fn context_fill_needs_a_known_window() {
    let chat = Chat::new("tel-v3-ctx", &[SMALL]);
    let call = chat.call(1, "hello");
    let mut d = chat.decided(&call, SMALL, &[]);
    d.capture.as_mut().unwrap().local_window = Some(1_000);
    chat.log(&call, &d, true);
    chat.run(2, SMALL, &[]);
    chat.run(3, "unknown-model", &[]);
    let call = RouteCall {
        ctx_tokens: 64_000,
        ..chat.call(4, "hello")
    };
    chat.log(&call, &chat.decided(&call, "grok-4.3", &[]), true);
    // A server started without auto-config runs with the default window.
    load(SMALL);
    crate::route::local_perf::set_ctx_override(Some(8_000));
    let call = RouteCall {
        ctx_tokens: 2_000,
        ..chat.call(5, "hello")
    };
    chat.log(&call, &chat.decided(&call, SMALL, &[]), true);
    crate::route::local_perf::set_ctx_override(None);
    let fill: Vec<_> = chat.details().iter().map(|r| r.ctx_fill_pct).collect();
    assert_eq!(fill, [Some(85.0), None, None, Some(25.0), Some(25.0)]);
}

#[test]
fn cancelled_and_untracked_calls_write_no_turn() {
    let chat = Chat::new("tel-v3-skip", &[]);
    let call = chat.call(1, "hello");
    let d = chat.decided(&call, "grok-4.3", &[]);
    let cancelled = RouteDone {
        cancelled: true,
        ..RouteDone::default()
    };
    assert_eq!(live::route_log(&chat.dir, &call, &d, &cancelled).turn, None);
    assert!(chat.rows().is_empty());

    let legacy = RouteCall {
        turn_id: None,
        ..call
    };
    let background = RouteCall {
        class: "background:memory",
        ..call
    };
    for other in [legacy, background] {
        let d = live::decide(&chat.dir, &other, 1_000_000);
        assert_eq!(d.capture, None);
    }
    let d = live::decide(&chat.dir, &legacy, 1_000_000);
    chat.log(&legacy, &d, true);
    assert!(record_user_override(
        &chat.dir,
        &chat.id,
        TurnOverride::KeepLocal,
        1_000
    ));
    assert_eq!(
        chat.details(),
        [TurnDetail::default(), TurnDetail::default()]
    );
}

#[test]
fn retries_handoffs_and_strikes_count_within_the_turn() {
    let chat = Chat::new("tel-v3-retry", &[SMALL, CODER]);
    let _scope = escalate::TurnScope::begin(&chat.id);
    handoff::begin(&chat.id);
    load(SMALL);
    let call = chat.call(1, "hello");
    chat.log(&call, &chat.decided(&call, SMALL, &[]), true);

    // The run loop climbs to a stronger local model, which fails over online.
    escalate::hold(&chat.id, CODER);
    let mut d = chat.decided(&call, "grok-4.3", &[]);
    let cap = d.capture.as_mut().unwrap();
    cap.sent_to(CODER, true);
    load(CODER);
    cap.tried_local(CODER);
    cap.retries = 1;
    handoff::note_switch(
        &chat.id,
        CODER,
        "grok-4.3",
        &ClientError::Protocol("engine stopped".into()),
    );
    let rec = chat.log(&call, &d, true);
    assert_eq!(rec.handoffs.len(), 1);
    chat.run(1, "grok-4.3", &["stage3:loop_lock"]);
    chat.run(2, "grok-4.3", &["fallback:beyond_local"]);

    let rows = chat.rows();
    assert_eq!(
        rows[1].event.route_stage,
        RouteStage::Stage4RuntimeEscalation
    );
    let d: Vec<_> = rows.iter().map(|r| &r.event.detail).collect();
    let retries: Vec<_> = d.iter().map(|r| r.retry_count).collect();
    assert_eq!(retries, [Some(0), Some(2), Some(2), Some(0)]);
    assert_eq!(d[0].turn_success, Some(false), "the first model struck out");
    assert_eq!(d[1].turn_success, Some(true));
    assert_eq!(d[1].routed_model.as_deref(), Some(CODER));
    assert_eq!(d[1].served_model.as_deref(), Some("grok-4.3"));
    assert_eq!(d[1].resident_model_before.as_deref(), Some(SMALL));
    assert_eq!(d[2].local_tried, [SMALL, CODER]);
    let why = d[1].fallback_reason.clone().unwrap();
    assert!(why.starts_with("handoff:"), "{why}");
    assert_eq!(d[2].fallback_reason, Some(why));
    assert_eq!(d[3].fallback_reason.as_deref(), Some("beyond_local"));
    assert!(d[3].local_tried.is_empty());
}

#[test]
fn a_local_climb_fails_only_the_calls_before_it() {
    let chat = Chat::new("tel-v3-climb", &[SMALL, CODER]);
    let _scope = escalate::TurnScope::begin(&chat.id);
    load(SMALL);
    chat.run(1, SMALL, &[]);
    escalate::hold(&chat.id, CODER);
    let call = chat.call(1, "hello");
    let d = chat.decided(&call, CODER, &[]);
    load(CODER);
    chat.log(&call, &d, true);
    chat.run(1, CODER, &[]);
    assert!(finalize_turn(&chat.dir, &chat.id, 1, true));
    let seen: Vec<_> = chat
        .details()
        .iter()
        .map(|r| (r.turn_success, r.retry_count, r.swapped))
        .collect();
    assert_eq!(
        seen,
        [
            (Some(false), Some(0), Some(false)),
            (Some(true), Some(1), Some(true)),
            (Some(true), Some(1), Some(false)),
        ]
    );
}

#[test]
fn what_follows_a_call_lands_on_its_row() {
    let chat = Chat::new("tel-v3-settle", &[SMALL]);
    let _scope = escalate::TurnScope::begin(&chat.id);
    load(SMALL);
    let test = r#"{"command":"cargo test"}"#;
    chat.run(1, SMALL, &[]);
    ladder::note_tool_run("run_terminal_command", test, true);
    chat.run(1, SMALL, &[]);
    ladder::note_tool_run("run_terminal_command", test, false);
    escalate::strike_out_with(&chat.id, StrikeTrigger::RepeatLoop, None);
    assert!(finalize_turn(&chat.dir, &chat.id, 1, false));
    let _ = ladder::take_stage(true);

    let rows = chat.details();
    let seen: Vec<_> = rows
        .iter()
        .map(|r| (r.test_or_lint_passed, r.turn_success, r.loop_detected))
        .collect();
    assert_eq!(
        seen,
        [
            (Some(false), Some(false), Some(false)),
            (Some(true), Some(false), Some(true)),
        ]
    );
}

#[test]
fn a_correction_marks_the_chat_s_newest_row() {
    let chat = Chat::new("tel-v3-fix", &[]);
    chat.run(1, "grok-4.3", &[]);
    let other = RouteCall {
        session: "tel-v3-other",
        ..chat.call(2, "hello")
    };
    chat.log(&other, &chat.decided(&other, "grok-4.3", &[]), true);
    assert!(mark_correction(&chat.dir, &chat.id));
    let seen: Vec<_> = chat
        .details()
        .iter()
        .map(|r| (r.user_correction, r.turn_success))
        .collect();
    assert_eq!(seen, [(Some(true), Some(false)), (Some(false), Some(true))]);
}

#[test]
fn knn_confidence_is_the_top_lane_s_share() {
    let cx = AskContext::default();
    let text = "how does ray tracing work?";
    let entry = |kind: AskKind| knn::Entry {
        v: vec![1.0, 0.0],
        kind,
        lane: kind.lane(),
        effort: 2,
        ok: true,
        at: 0,
    };
    let bank = [
        entry(AskKind::Chat),
        entry(AskKind::Chat),
        entry(AskKind::Chat),
        entry(AskKind::Debug),
    ];
    knn::blend(crate::route::ask::read(text, &cx), &[1.0, 0.0], &bank, &cx);
    let got = knn::take_confidence();
    assert_eq!(
        got,
        Some(Confidence {
            raw: 750,
            calibrated: Some(1_000)
        })
    );
    knn::blend(crate::route::ask::read(text, &cx), &[1.0, 0.0], &[], &cx);
    assert_eq!(knn::take_confidence(), None);

    let chat = Chat::new("tel-v3-knn", &[]);
    crate::memory_embed::set_test_model(Some(crate::route::knn_tests::toy_model()));
    for _ in 0..2 {
        let call = chat.call(1, text);
        let d = live::decide(&chat.dir, &call, 1_000_000);
        chat.log(&call, &d, true);
    }
    crate::memory_embed::set_test_model(None);
    let rows = chat.details();
    let first = rows[0].knn_confidence.expect("neighbours voted");
    assert!(first > 0.0 && first <= 1.0, "{first}");
    assert_eq!(rows[1].knn_confidence, Some(first));
    let calibrated = rows[0].knn_confidence_calibrated.expect("calibrated");
    assert!(calibrated > 0.0 && calibrated <= 1.0, "{calibrated}");
    assert_eq!(rows[1].knn_confidence_calibrated, Some(calibrated));
}

#[test]
fn automatic_escalations_are_not_logged_as_user_picks() {
    let chat = Chat::new("tel-v3-switch", &[SMALL]);
    let _plan = PlanForTests::set(crate::route::stages_tests::plan(HardwareTier::Tier1));
    let _on = warm();
    load(SMALL);
    let route = |turn, text| live::decide(&chat.dir, &chat.call(turn, text), 1_000_000).route;
    assert_eq!(route(1, CASUAL).provider, PROVIDER_LOCAL);
    let auto = route(2, HARD);
    assert_eq!(auto.provider, "xai", "{:?}", auto.rule_ids);
    assert_eq!(
        auto.rule_ids[0], "sticky:switch:complex",
        "{:?}",
        auto.rule_ids
    );

    assert_eq!(route(3, CASUAL).provider, PROVIDER_LOCAL);
    escalate::retry_on_frontier(&chat.id);
    let _scope = escalate::TurnScope::begin(&chat.id);
    let picked = route(4, HARD);
    assert_eq!(
        picked.rule_ids[0], "sticky:switch:user_pick",
        "{:?}",
        picked.rule_ids
    );
    assert_eq!(switch_reason(Reason::StruckOut), SwitchReason::Failure);
    assert_eq!(switch_reason(Reason::Contended), SwitchReason::Hardware);
}

#[test]
fn a_replayed_session_reports_the_counted_rates() {
    let chat = Chat::new("tel-v3-report", &[]);
    assert_eq!(report(&chat.dir, nyx_core::now_ms()).unwrap(), None);
    let models = nyx_core::local_setup::local_models();
    let by_code = || models.iter().filter(|m| !m.file.is_empty());
    let weak = by_code().min_by_key(|m| Domain::Code.skill(m)).unwrap().id;
    let strong = by_code().max_by_key(|m| Domain::Code.skill(m)).unwrap().id;
    let heavy = ["level:heavy", "domain:code"];

    load(weak);
    chat.run(1, weak, &heavy); // under-powered
    chat.run(2, weak, &[]);
    // Routed to the weak model, then on to the strong one in the same turn.
    chat.run(3, weak, &heavy);
    let call = chat.call(3, "hello");
    let d = chat.decided(&call, strong, &heavy);
    load(strong);
    log::note_load_ms(4_000);
    chat.log(&call, &d, true); // switch
    load(weak);
    chat.run(4, weak, &[]); // switch and bounce
    chat.run(5, "grok-4.3", &["fallback:context_exceeded"]); // switch
    chat.run(6, "grok-4.3", &["stage2:difficulty"]);
    chat.run(7, "grok-4.3", &["stage0:retry_frontier"]);
    let call = chat.call(8, "hello");
    chat.log(&call, &chat.decided(&call, "grok-4.3", &[]), false);
    assert!(flush());

    let got = report(&chat.dir, nyx_core::now_ms()).unwrap().unwrap();
    let rate = |count, of| Rate { count, of };
    assert_eq!(
        got,
        core::RouteReport {
            conversations: 1,
            turns: 8,
            switch_rate: rate(3, 8),
            bounce_rate: rate(1, 8),
            fallback_rate: rate(2, 7),
            fallback_reasons: [
                ("context_exceeded".to_string(), 1),
                ("stage2:difficulty".to_string(), 1)
            ]
            .into(),
            coded_fallbacks: rate(1, 2),
            under_powered_rate: rate(1, 2),
            mismatch_rate: rate(1, 7),
            swap_time_share: rate(4_000, 90_000),
            success_rate: rate(7, 8),
        }
    );
}

#[test]
fn capturing_a_turn_costs_under_a_millisecond() {
    let chat = Chat::new("tel-v3-cost", &[]);
    let installed: Vec<&str> = nyx_core::local_setup::local_models()
        .iter()
        .map(|m| m.id)
        .collect();
    let ask = crate::route::ask::read(HARD, &AskContext::default());
    let file = Path::new("/home/user/models").join(catalog(SMALL).unwrap().file);
    let call = chat.call(1, HARD);
    let d = chat.decided(&call, SMALL, &[]);
    let rec = live::route_record(&chat.dir, &call, &d, &RouteDone::default());
    let done = RouteDone {
        ok: true,
        ..RouteDone::default()
    };
    let mut best = std::time::Duration::MAX;
    for round in 0..5 {
        let start = std::time::Instant::now();
        for i in 0..50 {
            let call = RouteCall {
                turn_id: Some(round * 100 + i),
                ..call
            };
            let mut d = d.clone();
            d.capture = Some(Box::new(capture(
                &call,
                Seen {
                    ask: Some(&ask),
                    prior: &[],
                    d: 0.7,
                    rules: &[],
                    installed: &installed,
                    resident: Some(&file),
                    knn: None,
                    looped: false,
                    user_choice: false,
                    local_window: Some(8_192),
                    routed: SMALL.into(),
                    routed_local: true,
                },
            )));
            assert!(opens_turn(&call, &d));
            assert!(turn_detail(&chat.dir, &call, &rec, &d, &done, 1).is_some());
        }
        best = best.min(start.elapsed() / 50);
    }
    println!("telemetry capture per turn: {best:?}");
    assert!(best < std::time::Duration::from_millis(1), "{best:?}");
}
