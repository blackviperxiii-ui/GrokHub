use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::hardware_tier::{EngineSupport, KvQuant, MicroBench, Pool};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nyx-route-telemetry-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn plan(tier: HardwareTier, fp: &str, decode_tps: Option<f64>) -> HardwarePlan {
    let band = tier.band();
    HardwarePlan {
        version: crate::hardware_tier::CACHE_VERSION,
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
        bench: decode_tps.map(|d| MicroBench {
            model_id: "test-model".to_string(),
            prefill_tok_s: 1_000.0,
            decode_tok_s: d,
        }),
    }
}

fn sample_event(ts: i64, fp: &str, task_class: &str) -> TelemetryEvent {
    TelemetryEvent {
        timestamp: ts,
        hardware_tier: HardwareTier::Tier2,
        hardware_fingerprint: fp.to_string(),
        os_backend: format_os_backend("linux", "cuda"),
        task_class: task_class.to_string(),
        route_target: RouteTarget::Local,
        route_stage: RouteStage::Stage3StickyWarm,
        route_reason_code: "size:warm_local".to_string(),
        was_warm: true,
        prompt_tokens: 512,
        ttft_ms: Some(180),
        tg_tps: Some(42.5),
        tool_failures: 0,
        auto_escalated: false,
        user_override: None,
        contention_state: ContentionState::Idle,
        route_lane: RouteLane::Local,
        origin_lane: None,
        task_kind: "chat".to_string(),
        model_id: "test-model".to_string(),
        estimated_frontier_tokens_saved: 0,
        estimated_cost_saved_usd: 0.0,
        free_quota_band: None,
        detail: TurnDetail::default(),
    }
}

#[test]
fn schema_has_all_required_columns_and_rejects_future_versions() {
    let tmp = TempDir::new("schema");
    let db_path = tmp.0.join(DB_FILE);
    let store = TelemetryStore::open(&db_path).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);

    let mut stmt = store
        .conn
        .prepare("PRAGMA table_info(routing_telemetry)")
        .unwrap();
    let cols: BTreeSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for required in [
        "timestamp",
        "hardware_tier",
        "os_backend",
        "route_target",
        "route_stage",
        "route_reason_code",
        "was_warm",
        "prompt_tokens",
        "ttft_ms",
        "tg_tps",
        "tool_failures",
        "auto_escalated",
        "user_override",
        "contention_state",
    ] {
        assert!(cols.contains(required), "missing column {required}");
    }
    drop(stmt);
    drop(store);

    // Re-opening is idempotent.
    let reopened = TelemetryStore::open(&db_path).unwrap();
    assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
    reopened
        .conn
        .execute_batch("PRAGMA user_version = 99;")
        .unwrap();
    drop(reopened);

    let err = TelemetryStore::open(&db_path)
        .err()
        .expect("must reject v99");
    assert!(err.contains("newer than supported"));
}

#[test]
fn logs_and_roundtrips_all_fields_across_backends_and_states() {
    let store = TelemetryStore::open_in_memory().unwrap();
    let cases = [
        (
            "windows",
            "vulkan",
            HardwareTier::Tier1,
            RouteTarget::Local,
            RouteStage::Stage3StickyWarm,
            None,
            ContentionState::Idle,
        ),
        (
            "macos",
            "metal",
            HardwareTier::Tier3,
            RouteTarget::Frontier,
            RouteStage::Stage1ResourceGate,
            Some(UserOverride::RetryFrontier),
            ContentionState::ContendedGame,
        ),
        (
            "linux",
            "rocm",
            HardwareTier::Tier2,
            RouteTarget::Local,
            RouteStage::Stage0PinPrivacy,
            Some(UserOverride::KeepLocal),
            ContentionState::ContendedThermal,
        ),
        (
            "linux",
            "sycl",
            HardwareTier::Tier1,
            RouteTarget::Frontier,
            RouteStage::Stage4RuntimeEscalation,
            None,
            ContentionState::ContendedGpu,
        ),
        (
            "windows",
            "cpu",
            HardwareTier::Tier0,
            RouteTarget::Local,
            RouteStage::Stage2ComplexityContext,
            None,
            ContentionState::ContendedBattery,
        ),
    ];

    for (i, (os, backend, tier, target, stage, ov, contention)) in cases.into_iter().enumerate() {
        let mut ev = sample_event(1_000 + i as i64, "fp-multi", "chat:default");
        ev.os_backend = format_os_backend(os, backend);
        ev.hardware_tier = tier;
        ev.route_target = target;
        ev.route_stage = stage;
        ev.user_override = ov;
        ev.contention_state = contention;
        ev.route_reason_code = "reason with spaces!!".to_string();
        ev.tool_failures = i as u32;
        ev.auto_escalated = i % 2 == 1;
        store.insert(&ev).unwrap();
    }

    assert_eq!(store.count().unwrap(), cases.len());
    let rows = store.recent(10).unwrap();
    assert_eq!(rows.len(), cases.len());
    assert_eq!(rows[0].event.os_backend, "windows/cpu");
    assert_eq!(rows[0].event.hardware_tier, HardwareTier::Tier0);
    assert_eq!(
        rows[0].event.contention_state,
        ContentionState::ContendedBattery
    );
    assert_eq!(rows[0].event.route_reason_code, "reasonwithspaces");
    assert_eq!(rows[2].event.user_override, Some(UserOverride::KeepLocal));
    assert_eq!(
        rows[3].event.user_override,
        Some(UserOverride::RetryFrontier)
    );
}

#[test]
fn non_finite_or_zero_tps_stored_as_null() {
    let store = TelemetryStore::open_in_memory().unwrap();
    for bad in [f64::NAN, f64::INFINITY, 0.0, -5.0] {
        let mut ev = sample_event(1_000, "fp-1", "chat:default");
        ev.tg_tps = Some(bad);
        store.insert(&ev).unwrap();
    }
    for row in store.recent(10).unwrap() {
        assert_eq!(row.event.tg_tps, None);
    }
}

#[test]
fn async_writer_persists_events_off_hot_path() {
    let tmp = TempDir::new("async");
    let db_path = tmp.0.join(DB_FILE);
    let writer = AsyncTelemetryWriter::open(&db_path, None).unwrap();
    for i in 0..25 {
        assert!(writer.enqueue(sample_event(5_000 + i, "fp-async", "chat:default")));
    }
    assert!(writer.flush());
    assert_eq!(writer.dropped(), 0);
    drop(writer);

    let store = TelemetryStore::open(&db_path).unwrap();
    assert_eq!(store.count().unwrap(), 25);
}

#[test]
fn retention_prunes_by_age_and_max_rows() {
    assert_eq!(RETENTION_DAYS, 90);
    assert_eq!(MAX_ROWS, 50_000);

    let store = TelemetryStore::open_in_memory().unwrap();
    let now_ms: u64 = 200 * 86_400_000;
    let old_ts = (now_ms - 95 * 86_400_000) as i64;
    let fresh_base = (now_ms - 5 * 86_400_000) as i64;

    for i in 0..4 {
        store
            .insert(&sample_event(old_ts + i, "fp-p", "chat:default"))
            .unwrap();
    }
    for i in 0..10 {
        store
            .insert(&sample_event(fresh_base + i, "fp-p", "chat:default"))
            .unwrap();
    }

    let report = store.prune(now_ms, RETENTION_MS, 6).unwrap();
    assert_eq!(report.expired_deleted, 4);
    assert_eq!(report.overflow_deleted, 4);
    assert_eq!(store.count().unwrap(), 6);
    let rows = store.recent(10).unwrap();
    assert_eq!(rows.first().unwrap().event.timestamp, fresh_base + 9);
    assert_eq!(rows.last().unwrap().event.timestamp, fresh_base + 4);
}

#[test]
fn threshold_math_lowers_only_above_20_pct_without_double_counting() {
    let p = plan(HardwareTier::Tier2, "fp-t2", Some(50.0));
    let current = TunedThresholds::for_plan(&p);
    let cfg = TunerConfig::default();

    let store = TelemetryStore::open_in_memory().unwrap();
    // Class A: exactly 20% (2/10) -> no change.
    for i in 0..10 {
        let mut ev = sample_event(1_000 + i, "fp-t2", "chat:exact");
        if i < 2 {
            ev.auto_escalated = true;
            ev.user_override = Some(UserOverride::RetryFrontier);
        }
        store.insert(&ev).unwrap();
    }
    // Class B: 30% (3/10, mixing auto_escalated and retry_frontier) -> -5 pts.
    for i in 0..10 {
        let mut ev = sample_event(2_000 + i, "fp-t2", "code:edit-small");
        if i == 0 {
            ev.auto_escalated = true;
        } else if i == 1 {
            ev.user_override = Some(UserOverride::RetryFrontier);
        } else if i == 2 {
            ev.auto_escalated = true;
            ev.user_override = Some(UserOverride::RetryFrontier);
        }
        store.insert(&ev).unwrap();
    }
    // Class C: below min_class_samples -> ignored.
    for i in 0..5 {
        let mut ev = sample_event(3_000 + i, "fp-t2", "tiny:sample");
        ev.auto_escalated = true;
        store.insert(&ev).unwrap();
    }
    // Class D: >20% keep_local -> +5 pts.
    for i in 0..10 {
        let mut ev = sample_event(4_000 + i, "fp-t2", "chat:keep");
        if i < 3 {
            ev.user_override = Some(UserOverride::KeepLocal);
        }
        store.insert(&ev).unwrap();
    }

    let window = store.window_summary(0, "fp-t2").unwrap();
    assert_eq!(
        window.by_class["chat:exact"].escalated_or_retry_frontier, 2,
        "row with both flags must count once"
    );
    let outcome = evaluate_tuning(&current, &p, &window, &cfg, None, 100_000);
    assert_eq!(outcome.thresholds.effective("chat:exact"), 75);
    assert_eq!(outcome.thresholds.effective("code:edit-small"), 70);
    assert_eq!(outcome.thresholds.effective("tiny:sample"), 75);
    assert_eq!(outcome.thresholds.effective("chat:keep"), 80);
    assert_eq!(outcome.adjustments.len(), 2);
}

#[test]
fn anti_collapse_clamps_hold_under_100_pct_override_pressure() {
    let cfg = TunerConfig::default();
    let expected = [
        (HardwareTier::Tier0, 20, 50),
        (HardwareTier::Tier1, 35, 70),
        (HardwareTier::Tier2, 55, 90),
        (HardwareTier::Tier3, 65, 95),
    ];

    for (tier, floor, ceiling) in expected {
        let p = plan(tier, "fp-clamp", Some(40.0));
        let mut down_state = TunedThresholds::for_plan(&p);
        let mut up_state = TunedThresholds::for_plan(&p);
        let mut down_window = TuneWindow::default();
        down_window.by_class.insert(
            "chat:default".to_string(),
            ClassStats {
                total: 100,
                escalated_or_retry_frontier: 100,
                keep_local: 0,
            },
        );
        let mut up_window = TuneWindow::default();
        up_window.by_class.insert(
            "chat:default".to_string(),
            ClassStats {
                total: 100,
                escalated_or_retry_frontier: 0,
                keep_local: 100,
            },
        );
        for round in 0..20 {
            down_state =
                evaluate_tuning(&down_state, &p, &down_window, &cfg, None, round * 1000).thresholds;
            up_state =
                evaluate_tuning(&up_state, &p, &up_window, &cfg, None, round * 1000).thresholds;
            assert!(down_state.effective("chat:default") >= floor);
            assert!(up_state.effective("chat:default") <= ceiling);
        }
        assert_eq!(down_state.effective("chat:default"), floor);
        assert_eq!(up_state.effective("chat:default"), ceiling);
    }
}

#[test]
fn reprobe_triggers_only_when_live_tps_drops_over_30_pct_and_respects_cooldown() {
    let p = plan(HardwareTier::Tier2, "fp-tps", Some(100.0));
    let current = TunedThresholds::for_plan(&p);
    let cfg = TunerConfig::default();

    // Exactly 30% drop (70.0 vs 100.0) -> no re-probe.
    let exact = TuneWindow {
        local_idle_tg_tps: vec![70.0; 5],
        ..TuneWindow::default()
    };
    let r_exact = evaluate_tuning(&current, &p, &exact, &cfg, None, 10_000);
    assert!(!r_exact.reprobe_required);

    // 31% drop (69.0 vs 100.0) -> triggers re-probe.
    let drop_win = TuneWindow {
        local_idle_tg_tps: vec![69.0; 5],
        ..TuneWindow::default()
    };
    let r_drop = evaluate_tuning(&current, &p, &drop_win, &cfg, None, 10_000);
    assert!(r_drop.reprobe_required);

    // Within cooldown -> suppressed.
    let r_cool = evaluate_tuning(&current, &p, &drop_win, &cfg, Some(5_000), 10_000);
    assert!(!r_cool.reprobe_required);

    // After cooldown -> triggers again.
    let r_after = evaluate_tuning(
        &current,
        &p,
        &drop_win,
        &cfg,
        Some(10_000),
        10_000 + REPROBE_COOLDOWN_MS,
    );
    assert!(r_after.reprobe_required);

    // Contended local turns are excluded by window_summary.
    let store = TelemetryStore::open_in_memory().unwrap();
    for i in 0..6 {
        let mut ev = sample_event(1_000 + i, "fp-tps", "chat:default");
        ev.tg_tps = Some(20.0);
        ev.contention_state = ContentionState::ContendedGame;
        store.insert(&ev).unwrap();
    }
    let contended_win = store.window_summary(0, "fp-tps").unwrap();
    assert!(contended_win.local_idle_tg_tps.is_empty());

    // No baseline -> never triggers.
    let no_bench = plan(HardwareTier::Tier2, "fp-tps", None);
    assert!(!evaluate_tuning(&current, &no_bench, &drop_win, &cfg, None, 10_000).reprobe_required);
}

#[test]
fn tune_cadence_and_cursor_advance_properly() {
    let cfg = TunerConfig::default();
    assert_eq!(should_tune(0, None, Some(0), TUNE_EVERY_MS, &cfg), None);
    assert_eq!(
        should_tune(100, Some(1000), None, 2000, &cfg),
        Some(TuneTrigger::TurnCadence)
    );
    assert_eq!(
        should_tune(5, Some(1000), None, 1000 + TUNE_EVERY_MS - 1, &cfg),
        None
    );
    assert_eq!(
        should_tune(5, Some(1000), None, 1000 + TUNE_EVERY_MS, &cfg),
        Some(TuneTrigger::WeeklyCadence)
    );

    let tmp = TempDir::new("cursor");
    let store = TelemetryStore::open(&tmp.0.join(DB_FILE)).unwrap();
    let th_path = tmp.0.join(THRESHOLDS_FILE);
    let p = plan(HardwareTier::Tier2, "fp-cur", Some(50.0));
    for i in 0..100 {
        let mut ev = sample_event(1_000 + i, "fp-cur", "chat:default");
        ev.auto_escalated = true;
        store.insert(&ev).unwrap();
    }
    let first = run_tuner_if_due(&store, &th_path, &p, &cfg, 50_000, false)
        .unwrap()
        .expect("should tune at 100 turns");
    assert_eq!(first.thresholds.effective("chat:default"), 70);
    // No new rows -> second call skips without re-counting old rows.
    assert!(run_tuner_if_due(&store, &th_path, &p, &cfg, 51_000, false)
        .unwrap()
        .is_none());
}

#[test]
fn thresholds_persist_clamp_and_reset_on_hardware_change() {
    let tmp = TempDir::new("persist");
    let path = tmp.0.join(THRESHOLDS_FILE);
    let p1 = plan(HardwareTier::Tier2, "fp-gpu-a", Some(50.0));
    let mut t = TunedThresholds::for_plan(&p1);
    t.by_class.insert("chat:default".to_string(), 65);
    t.by_class.insert("too:low".to_string(), 5);
    t.by_class.insert("too:high".to_string(), 99);
    save_thresholds(&path, &t).unwrap();

    let loaded = load_thresholds(&path, &p1);
    assert_eq!(loaded.effective("chat:default"), 65);
    assert_eq!(loaded.effective("too:low"), 55);
    assert_eq!(loaded.effective("too:high"), 90);

    // Hardware change resets persisted file cleanly.
    let p2 = plan(HardwareTier::Tier1, "fp-gpu-b", Some(30.0));
    let (synced, reset) = sync_thresholds_for_hardware(&path, &p2).unwrap();
    assert!(reset);
    assert_eq!(synced.tier, HardwareTier::Tier1);
    assert_eq!(synced.hardware_fingerprint, "fp-gpu-b");
    assert!(synced.by_class.is_empty());
    assert_eq!(synced.effective("chat:default"), 55);
}

/// A free cloud answer, or with `weak` one a frontier model had to redo.
fn free_event(kind: &str, weak: bool) -> TelemetryEvent {
    let mut e = sample_event(1_000, "fp", "chat:default");
    e.route_target = RouteTarget::Frontier;
    e.route_lane = if weak {
        RouteLane::Frontier
    } else {
        RouteLane::FreeCloud
    };
    e.origin_lane = weak.then_some(RouteLane::FreeCloud);
    e.auto_escalated = weak;
    e.task_kind = kind.to_string();
    e.free_quota_band = Some(QuotaBand::Plenty);
    e
}

#[test]
fn a_v1_database_gains_the_cost_columns_and_keeps_its_rows() {
    let tmp = TempDir::new("v2");
    let path = tmp.0.join("old.sqlite");
    let old = Connection::open(&path).unwrap();
    old.execute_batch(SCHEMA_V1).unwrap();
    old.execute_batch(
        "INSERT INTO routing_telemetry (timestamp, hardware_tier, os_backend, task_class,
             route_target, route_stage, route_reason_code, was_warm, prompt_tokens, contention_state)
         VALUES (1, 2, 'linux/cuda', 'debug', 'local', 3, 'stage3:fits', 1, 700, 'idle'),
                (2, 2, 'linux/cuda', 'plan', 'frontier', 2, 'stage2:difficulty', 0, 900, 'idle');",
    )
    .unwrap();
    drop(old);

    let store = TelemetryStore::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 3);
    let rows = store.recent(10).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].event.task_class, "plan");
    assert_eq!(rows[0].event.route_lane, RouteLane::Frontier);
    assert_eq!(rows[1].event.task_class, "debug");
    assert_eq!(rows[1].event.prompt_tokens, 700);
    assert_eq!(rows[1].event.route_lane, RouteLane::Local);
    assert_eq!(rows[1].event.origin_lane, None);
    assert_eq!(rows[1].event.estimated_frontier_tokens_saved, 0);
    assert_eq!(rows[1].event.free_quota_band, None);
}

#[test]
fn the_cost_columns_round_trip_and_a_saving_is_never_negative() {
    let store = TelemetryStore::open_in_memory().unwrap();
    let mut e = free_event("coding", false);
    e.model_id = "openrouter/z-ai/glm-5.3:free".into();
    e.estimated_frontier_tokens_saved = 2_400;
    e.estimated_cost_saved_usd = 0.012;
    store.insert(&e).unwrap();
    assert_eq!(store.recent(1).unwrap()[0].event, e);

    e.estimated_cost_saved_usd = -3.0;
    e.timestamp = 2_000;
    store.insert(&e).unwrap();
    assert_eq!(
        store.recent(1).unwrap()[0].event.estimated_cost_saved_usd,
        0.0
    );
}

#[test]
fn weak_free_answers_lower_only_their_own_class_and_never_the_local_bar() {
    let mut store = TelemetryStore::open_in_memory().unwrap();
    let mut rows = Vec::new();
    for i in 0..20 {
        rows.push(free_event("coding", i < 5));
        rows.push(free_event("chat", false));
    }
    store.insert_batch(&rows).unwrap();
    let window = store.window_summary(0, "fp").unwrap();
    assert_eq!(window.free_by_kind["coding"].total, 20);
    assert_eq!(window.free_by_kind["coding"].escalated_or_retry_frontier, 5);
    assert!(window.by_class.is_empty(), "{:?}", window.by_class);

    let p = plan(HardwareTier::Tier2, "fp", None);
    let before = TunedThresholds::for_plan(&p);
    let out = evaluate_tuning(&before, &p, &window, &TunerConfig::default(), None, 1);
    assert_eq!(out.thresholds.free_shift("coding"), -5);
    assert_eq!(out.thresholds.free_shift("chat"), 1);
    assert_eq!(out.thresholds.free_shift("vision"), 0);
    assert_eq!(
        out.thresholds.effective("chat:default"),
        before.effective("chat:default")
    );
}

#[test]
fn a_retry_on_frontier_counts_against_the_lane_that_answered() {
    let mut store = TelemetryStore::open_in_memory().unwrap();
    let retried = |origin| {
        let mut e = free_event("chat", false);
        e.route_lane = RouteLane::Frontier;
        e.origin_lane = Some(origin);
        e.user_override = Some(UserOverride::RetryFrontier);
        e
    };
    store
        .insert_batch(&[
            free_event("chat", false),
            retried(RouteLane::FreeCloud),
            retried(RouteLane::Local),
        ])
        .unwrap();
    let window = store.window_summary(0, "fp").unwrap();
    assert_eq!(
        window.free_by_kind["chat"],
        ClassStats {
            total: 2,
            escalated_or_retry_frontier: 1,
            keep_local: 0
        }
    );
    assert_eq!(
        window.by_class["chat:default"],
        ClassStats {
            total: 1,
            escalated_or_retry_frontier: 1,
            keep_local: 0
        }
    );
}

#[test]
fn a_free_limit_or_outage_says_nothing_about_the_model() {
    let mut store = TelemetryStore::open_in_memory().unwrap();
    let mut limited = free_event("chat", true);
    limited.auto_escalated = false;
    limited.route_reason_code = "cost:escalate_free_rate_limit".into();
    store.insert_batch(&vec![limited; 30]).unwrap();
    let window = store.window_summary(0, "fp").unwrap();
    assert!(window.free_by_kind.is_empty());
    assert!(window.by_class.is_empty());
}

#[test]
fn a_device_that_struck_out_into_the_free_lane_counts_for_the_device() {
    let store = TelemetryStore::open_in_memory().unwrap();
    let mut e = free_event("coding", false);
    e.origin_lane = Some(RouteLane::Local);
    e.auto_escalated = true;
    store.insert(&e).unwrap();
    let window = store.window_summary(0, "fp").unwrap();
    assert_eq!(
        window.by_class["chat:default"].escalated_or_retry_frontier,
        1
    );
    assert_eq!(window.free_by_kind["coding"].escalated_or_retry_frontier, 0);
}

#[test]
fn the_free_bar_stays_in_bounds_however_often_it_is_tuned() {
    let p = plan(HardwareTier::Tier2, "fp", None);
    let window = |weak| TuneWindow {
        free_by_kind: [(
            "coding".to_string(),
            ClassStats {
                total: 100,
                escalated_or_retry_frontier: weak,
                keep_local: 0,
            },
        )]
        .into(),
        ..TuneWindow::default()
    };
    let run = |weak| {
        let mut t = TunedThresholds::for_plan(&p);
        for i in 0..200 {
            t = evaluate_tuning(&t, &p, &window(weak), &TunerConfig::default(), None, i).thresholds;
        }
        t.free_shift("coding")
    };
    assert_eq!(run(100), -40);
    assert_eq!(run(0), 10);
    assert_eq!(free_bar(68, -40), 28);
    assert_eq!(free_bar(30, -40), 20);
    assert_eq!(free_bar(78, 10), 80);
}

fn full_detail() -> TurnDetail {
    TurnDetail {
        conversation_id: Some(conversation_hash("chat-1")),
        turn_index: Some(4),
        turn_success: Some(true),
        resident_model_before: Some("model-a".into()),
        swapped: Some(true),
        swap_cost_ms: Some(6_000),
        difficulty_score: Some(0.65),
        knn_confidence: Some(0.75),
        knn_confidence_calibrated: Some(0.5),
        ctx_fill_pct: Some(85.0),
        retry_count: Some(2),
        user_correction: Some(false),
        has_image: Some(true),
        needs_tools: Some(false),
        loop_detected: Some(true),
        test_or_lint_passed: Some(false),
        served_model: Some("model-b".into()),
        routed_model: Some("model-c".into()),
        fallback_reason: Some("context_exceeded".into()),
        local_tried: vec!["model-a".into(), "model-b".into()],
        task_level: Some("heavy".into()),
        under_powered: Some(true),
        active_ms: Some(30_000),
    }
}

fn turn_event(ts: i64, chat: &str, index: u32, model: &str) -> TelemetryEvent {
    let mut e = sample_event(ts, "fp", "chat:default");
    e.detail = TurnDetail {
        conversation_id: Some(conversation_hash(chat)),
        turn_index: Some(index),
        turn_success: Some(true),
        user_correction: Some(false),
        served_model: Some(model.into()),
        routed_model: Some(model.into()),
        swap_cost_ms: Some(0),
        active_ms: Some(1_000),
        ..TurnDetail::default()
    };
    e
}

fn v2_database(path: &Path) -> Connection {
    let old = Connection::open(path).unwrap();
    old.execute_batch(SCHEMA_V1).unwrap();
    old.execute_batch(SCHEMA_V2).unwrap();
    old.execute_batch(
        "INSERT INTO routing_telemetry (timestamp, hardware_tier, hardware_fingerprint, os_backend,
             task_class, route_target, route_stage, route_reason_code, was_warm, prompt_tokens,
             ttft_ms, tg_tps, tool_failures, auto_escalated, user_override, contention_state,
             route_lane, origin_lane, task_kind, model_id, estimated_frontier_tokens_saved,
             estimated_cost_saved_usd, free_quota_band)
         VALUES (10, 2, 'fp', 'linux/cuda', 'debug', 'local', 3, 'stage3:fits', 1, 700,
             120, 33.5, 1, 0, NULL, 'idle', 'local', NULL, 'short_edit', 'model-a', 900, 0.25, NULL),
                (20, 1, 'fp', 'windows/vulkan', 'plan', 'frontier', 4, 'stage4:tool_errors', 0, 800,
             NULL, NULL, 3, 1, 'retry_frontier', 'contended_game', 'free_cloud', 'local',
             'plan', 'vendor/m:free', 0, 0.0, 'limited');",
    )
    .unwrap();
    old
}

#[test]
fn a_v2_database_keeps_every_value_and_reads_new_columns_as_null() {
    let tmp = TempDir::new("v3");
    let path = tmp.0.join("old.sqlite");
    drop(v2_database(&path));

    let store = TelemetryStore::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), 3);
    let rows = store.recent(10).unwrap();
    assert_eq!(
        rows,
        vec![
            StoredTelemetryRow {
                id: 2,
                event: TelemetryEvent {
                    timestamp: 20,
                    hardware_tier: HardwareTier::Tier1,
                    hardware_fingerprint: "fp".into(),
                    os_backend: "windows/vulkan".into(),
                    task_class: "plan".into(),
                    route_target: RouteTarget::Frontier,
                    route_stage: RouteStage::Stage4RuntimeEscalation,
                    route_reason_code: "stage4:tool_errors".into(),
                    was_warm: false,
                    prompt_tokens: 800,
                    ttft_ms: None,
                    tg_tps: None,
                    tool_failures: 3,
                    auto_escalated: true,
                    user_override: Some(UserOverride::RetryFrontier),
                    contention_state: ContentionState::ContendedGame,
                    route_lane: RouteLane::FreeCloud,
                    origin_lane: Some(RouteLane::Local),
                    task_kind: "plan".into(),
                    model_id: "vendor/m:free".into(),
                    estimated_frontier_tokens_saved: 0,
                    estimated_cost_saved_usd: 0.0,
                    free_quota_band: Some(QuotaBand::Limited),
                    detail: TurnDetail::default(),
                },
            },
            StoredTelemetryRow {
                id: 1,
                event: TelemetryEvent {
                    timestamp: 10,
                    hardware_tier: HardwareTier::Tier2,
                    hardware_fingerprint: "fp".into(),
                    os_backend: "linux/cuda".into(),
                    task_class: "debug".into(),
                    route_target: RouteTarget::Local,
                    route_stage: RouteStage::Stage3StickyWarm,
                    route_reason_code: "stage3:fits".into(),
                    was_warm: true,
                    prompt_tokens: 700,
                    ttft_ms: Some(120),
                    tg_tps: Some(33.5),
                    tool_failures: 1,
                    auto_escalated: false,
                    user_override: None,
                    contention_state: ContentionState::Idle,
                    route_lane: RouteLane::Local,
                    origin_lane: None,
                    task_kind: "short_edit".into(),
                    model_id: "model-a".into(),
                    estimated_frontier_tokens_saved: 900,
                    estimated_cost_saved_usd: 0.25,
                    free_quota_band: None,
                    detail: TurnDetail::default(),
                },
            },
        ]
    );
    let columns: Vec<String> = COLUMNS
        .split(',')
        .skip(24)
        .map(|c| format!("{} IS NULL", c.trim()))
        .collect();
    assert_eq!(columns.len(), 23);
    let empty: i64 = store
        .conn
        .query_row(
            &format!(
                "SELECT COUNT(*) FROM routing_telemetry WHERE {}",
                columns.join(" AND ")
            ),
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(empty, 2);
}

#[test]
fn fresh_and_v1_databases_reach_v3_and_reopening_changes_nothing() {
    let tmp = TempDir::new("v3-paths");
    let v1 = tmp.0.join("v1.sqlite");
    Connection::open(&v1)
        .unwrap()
        .execute_batch(SCHEMA_V1)
        .unwrap();
    for path in [tmp.0.join("fresh.sqlite"), v1] {
        let store = TelemetryStore::open(&path).unwrap();
        assert_eq!(store.schema_version().unwrap(), 3);
        let mut e = sample_event(5, "fp", "debug");
        e.detail = full_detail();
        store.insert(&e).unwrap();
        let schema = |s: &TelemetryStore| -> i64 {
            s.conn
                .query_row("PRAGMA schema_version", [], |r| r.get(0))
                .unwrap()
        };
        let before = schema(&store);
        drop(store);

        let again = TelemetryStore::open(&path).unwrap();
        assert_eq!(again.schema_version().unwrap(), 3);
        assert_eq!(schema(&again), before);
        assert_eq!(again.recent(5).unwrap()[0].event, e);

        again
            .conn
            .execute_batch("PRAGMA user_version = 4;")
            .unwrap();
        drop(again);
        let err = TelemetryStore::open(&path).err().unwrap();
        assert!(
            err.contains("telemetry database schema v4 is newer than supported v3"),
            "{err}"
        );
    }
}

#[test]
fn a_failed_v3_migration_rolls_back() {
    let tmp = TempDir::new("v3-rollback");
    let path = tmp.0.join("old.sqlite");
    let old = v2_database(&path);
    old.execute_batch("ALTER TABLE routing_telemetry ADD COLUMN active_ms INTEGER;")
        .unwrap();
    drop(old);

    assert!(TelemetryStore::open(&path).is_err());
    let conn = Connection::open(&path).unwrap();
    let version: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 2);
    let added: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('routing_telemetry')
             WHERE name = 'conversation_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(added, 0);
}

#[test]
fn conversation_ids_are_hashed_and_old_json_still_reads() {
    assert_eq!(
        conversation_hash("chat-1"),
        "094cca951685f288442db705e8dfc246c029a4de62267d3c00ff2ffc38c8a878"
    );
    assert_eq!(ctx_fill_pct(850, Some(1_000)), Some(85.0));
    assert_eq!(ctx_fill_pct(850, None), None);
    assert_eq!(ctx_fill_pct(850, Some(0)), None);

    let e = sample_event(5, "fp", "debug");
    let mut json = serde_json::to_value(&e).unwrap();
    json.as_object_mut().unwrap().remove("detail");
    assert_eq!(serde_json::from_value::<TelemetryEvent>(json).unwrap(), e);
}

#[test]
fn a_correction_queued_right_after_an_insert_marks_only_that_row() {
    let tmp = TempDir::new("v3-correct");
    let path = tmp.0.join(DB_FILE);
    let writer = AsyncTelemetryWriter::open(&path, None).unwrap();
    assert!(writer.enqueue(turn_event(1, "a", 0, "m")));
    assert!(writer.enqueue(turn_event(2, "a", 1, "m")));
    assert!(writer.enqueue(turn_event(3, "b", 0, "m")));
    assert!(writer.mark_correction(conversation_hash("a")));
    assert!(writer.enqueue(turn_event(4, "a", 2, "m")));
    assert!(writer.flush());

    let rows = TelemetryStore::open(&path).unwrap().turns_since(0).unwrap();
    let marks: Vec<_> = rows
        .iter()
        .map(|r| (r.event.detail.user_correction, r.event.detail.turn_success))
        .collect();
    let fine = (Some(false), Some(true));
    assert_eq!(marks, vec![fine, (Some(true), Some(false)), fine, fine]);
}

#[test]
fn a_full_queue_drops_a_correction_without_blocking() {
    let (tx, rx) = mpsc::sync_channel(1);
    let writer = AsyncTelemetryWriter {
        tx,
        dropped: Arc::new(AtomicU64::new(0)),
        worker: None,
    };
    assert!(writer.enqueue(turn_event(1, "a", 0, "m")));
    assert!(!writer.mark_correction(conversation_hash("a")));
    assert!(!writer.enqueue(turn_event(2, "a", 1, "m")));
    assert_eq!(writer.dropped(), 2);
    drop(rx);
}

#[test]
fn settling_a_turn_touches_only_its_rows() {
    let mut store = TelemetryStore::open_in_memory().unwrap();
    let mut online = turn_event(4, "a", 1, "cloud");
    online.route_target = RouteTarget::Frontier;
    for e in [
        turn_event(1, "a", 0, "m"),
        turn_event(2, "a", 1, "m"),
        turn_event(3, "a", 1, "m"),
        online,
    ] {
        store.insert(&e).unwrap();
    }
    store
        .settle_turn(&TurnSettle {
            conversation_id: conversation_hash("a"),
            turn_index: 1,
            struck_out: true,
            test_or_lint_passed: Some(false),
            loop_detected: true,
        })
        .unwrap();
    let seen: Vec<_> = store
        .turns_since(0)
        .unwrap()
        .into_iter()
        .map(|r| {
            let d = r.event.detail;
            (d.turn_success, d.test_or_lint_passed, d.loop_detected)
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            (Some(true), None, None),
            (Some(false), None, None),
            (Some(false), None, None),
            (Some(true), Some(false), Some(true)),
        ]
    );
}

#[test]
fn v3_rows_are_pruned_forgotten_and_tuned_beside_old_ones() {
    let tmp = TempDir::new("v3-keep");
    let path = tmp.0.join(DB_FILE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let old = v2_database(&path);
    old.execute_batch(
        "UPDATE routing_telemetry SET task_class = 'chat:default', auto_escalated = 1;",
    )
    .unwrap();
    drop(old);
    let store = TelemetryStore::open(&path).unwrap();
    for i in 0..8 {
        let mut e = turn_event(100 + i, "a", i as u32, "m");
        e.auto_escalated = true;
        store.insert(&e).unwrap();
    }
    let p = plan(HardwareTier::Tier2, "fp", Some(50.0));
    let outcome = run_tuner_if_due(
        &store,
        &tmp.0.join(THRESHOLDS_FILE),
        &p,
        &TunerConfig::default(),
        50_000,
        true,
    )
    .unwrap()
    .expect("two old and eight new rows are enough to tune");
    assert_eq!(outcome.thresholds.effective("chat:default"), 70);

    assert_eq!(store.prune(1_000, 895, 100).unwrap().expired_deleted, 7);
    assert_eq!(store.turns_since(0).unwrap().len(), 3);
    drop(store);
    forget_learned(&tmp.0).unwrap();
    assert_eq!(TelemetryStore::open(&path).unwrap().count().unwrap(), 0);
}

#[test]
fn the_report_counts_turns_per_conversation_inside_its_window() {
    let store = TelemetryStore::open_in_memory().unwrap();
    let day = 86_400_000;
    let now = 30 * day;
    let at = (now - day) as i64;
    store
        .insert(&turn_event((now - 8 * day) as i64, "a", 0, "x"))
        .unwrap();
    store.insert(&sample_event(at, "fp", "debug")).unwrap();
    let online = |index, reason: &str| {
        let mut e = turn_event(at, "a", index, "cloud");
        e.route_target = RouteTarget::Frontier;
        e.detail.fallback_reason = Some(reason.into());
        e
    };
    let mut first = turn_event(at, "a", 1, "x");
    first.detail.routed_model = Some("local:small".into());
    first.detail.swap_cost_ms = Some(500);
    let mut heavy = turn_event(at, "a", 3, "x");
    heavy.detail.routed_model = Some("y".into());
    heavy.detail.under_powered = Some(true);
    let mut held = turn_event(at, "a", 5, "x");
    held.detail.served_model = None;
    held.detail.turn_success = Some(false);
    let mut other = turn_event(at, "b", 0, "y");
    other.detail.under_powered = Some(false);
    for e in [
        first,
        turn_event(at, "a", 1, "x"),
        other,
        online(2, "beyond_local"),
        heavy,
        online(4, USER_CHOICE),
        held,
        online(6, "stage2:difficulty"),
    ] {
        store.insert(&e).unwrap();
    }
    let rate = |count, of| Rate { count, of };
    assert_eq!(
        store.report(now, REPORT_DAYS).unwrap(),
        RouteReport {
            conversations: 2,
            turns: 7,
            switch_rate: rate(3, 7),
            bounce_rate: rate(2, 7),
            fallback_rate: rate(2, 6),
            fallback_reasons: BTreeMap::from([
                ("beyond_local".to_string(), 1),
                ("stage2:difficulty".to_string(), 1),
            ]),
            coded_fallbacks: rate(1, 2),
            under_powered_rate: rate(1, 2),
            mismatch_rate: rate(1, 6),
            swap_time_share: rate(500, 8_000),
            success_rate: rate(6, 7),
        }
    );
    assert_eq!(
        fallback_code(["ask:debug", "fallback:hardware_busy"]),
        Some("hardware_busy")
    );
    assert_eq!(fallback_code(["stage2:context"]), None);
}
