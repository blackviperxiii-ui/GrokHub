//! Integration proof tests for the unified local adaptive-learning foundation.
//!
//! Separate test binary because `learn::hub` and `learn::events` hold
//! process-wide singletons.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use nyx_core::amr::AmrStore;
use nyx_core::ask_offers::{self, AskOfferLedger};
use nyx_core::autotune::settings::{Key as AutoKey, Value as AutoValue};
use nyx_core::autotune::store::{self as auto_store, AutoStore, Source as AutoSource};
use nyx_core::card_signals::{self, CardEvent};
use nyx_core::card_taste::{self, Reaction as TasteReaction, Taste};
use nyx_core::chat_signals::{self, ChatCue, CorrectionKind, UiAction};
use nyx_core::chip_store::{self, ChipClient};
use nyx_core::chips::{ChipHit, ChipKind, ChipMemory, QuickChip};
use nyx_core::creality::SelfTest;
use nyx_core::learn::calibration::{
    brier_score, ece_score, BlendState, LearnerCalibration, SettledPrediction,
};
use nyx_core::learn::context_log::{self, ContextField, ContextLogStore};
use nyx_core::learn::decide::{
    self, Area, Dial, Outcome as DecideOutcome, Proposal, Reason, Situation, Verdict,
};
use nyx_core::learn::events::{
    self, compute_ope_eligible, AsyncEventLog, AttributionComponent, DecisionRecord,
    DecisionSettlement, EligibilityFlags, EventContext, EventKind, EventOrigin, EventRecord,
    EventStore, LaneTag, OutcomeKind, PendingDecision, ShadowEntry, ShadowPick, Surface, MAX_ROWS,
    NOTIFY_EXPIRY_MS, RETENTION_MS,
};
use nyx_core::learn::hub;
use nyx_core::learn::invariants::{self, LearnerPhase, RouteInvariantInput};
use nyx_core::learn::now::{PrintPhase, SituationalContext, Tri};
use nyx_core::learn::sequence::{self, HABIT_HALF_LIFE_MS};
use nyx_core::learn::{store as learn_store, Kind, Signal, Standing, Subject, Undo};
use nyx_core::mesh_item_log;
use nyx_core::mesh_sync::{self, SyncCursor};
use nyx_core::organs::LocalClock;
use nyx_core::print3d::model_analysis::{
    Bridges, FlatUndersides, Joints, ModelAnalysis, Overhangs, Stance, Thin,
};
use nyx_core::print3d::profiles::{Overrides, ProfileRegistry, SettingKey, SettingValue, Tuning};
use nyx_core::print3d::safety::{FilamentFacts, Job as SafetyJob, Severity};
use nyx_core::reactions::{self, Outcome as ReactOutcome, Reactions};
use nyx_core::rhythm::{self, BriefOffer, Rhythm};
use nyx_core::route_telemetry::{self, TelemetryStore};
use nyx_core::update_feed::{UpdateCard, UpdateKind};

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nyx-learn-found-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn storage_migration_pii_sync_signals_replay_retention_forget_and_safety() {
    let dir = tmp_dir("main");
    let now = 200 * 86_400_000u64;

    // 1. Seed a legacy context_changes.sqlite before starting the unified log.
    {
        let mut legacy = ContextLogStore::open(&context_log::db_path(&dir)).unwrap();
        let ctx_game = SituationalContext {
            at_ms: now - 5_000,
            gaming: Tri::Yes,
            print: PrintPhase::Printing,
            ..Default::default()
        };
        let hash = ctx_game.context_hash();
        for f in ContextField::ALL {
            legacy
                .insert(
                    now - 5_000,
                    f,
                    None,
                    context_log::field_value(&ctx_game, f),
                    hash,
                    true,
                )
                .unwrap();
        }
    }

    // Start hub + unified event log (adopts legacy context_changes.sqlite once).
    hub::start(&dir);
    hub::set_utc_offset_min(0);
    assert!(events::started());

    // Set live situational context with active game and active print (no names).
    let live_ctx = SituationalContext {
        at_ms: now,
        gaming: Tri::Yes,
        print: PrintPhase::Printing,
        ..Default::default()
    };
    hub::set_context(live_ctx);
    let expected_hash = live_ctx.context_hash();

    // 2. Feed PII marker strings through producers; none may appear in DB or WAL bytes.
    let markers = [
        "SECRET_PROMPT_TEXT_9911",
        "/home/user/private/taxes.pdf",
        "SECRET_NOTIFICATION_BODY_4422",
        "person@example.com",
    ];
    let _ = chat_signals::record_cue(
        &dir,
        markers[0],
        markers[1],
        ChatCue::Correction(CorrectionKind::Content),
        now,
    );
    let _ = chat_signals::record_cue(&dir, markers[0], "reask-1", ChatCue::ReAsk, now + 10);
    let _ = chat_signals::record_ui_action(
        &dir,
        markers[0],
        "cancel-1",
        UiAction::StopAfterOutput,
        &["short"],
        None,
        now + 20,
    );
    chat_signals::record_nyx_prompt(markers[0], "nyx-gen-1", now + 25);

    let card: UpdateCard = serde_json::from_value(serde_json::json!({
        "id": format!("card-{}", markers[3]),
        "kind": UpdateKind::Suggestion,
        "title": markers[2],
        "createdAt": now + 30,
        "status": "unread"
    }))
    .unwrap();
    card_signals::append_signal(
        &dir,
        &card_signals::signal_for(&card, CardEvent::Opened, now + 30, None),
    );
    card_signals::append_signal(
        &dir,
        &card_signals::signal_for(&card, CardEvent::Dismissed, now + 40, Some(false)),
    );

    // Chip show & pick.
    let mut mem = ChipMemory::default();
    let chip = QuickChip {
        id: "chip-alpha".into(),
        label: markers[0].into(),
        value: markers[1].into(),
        kind: ChipKind::Chat,
        score: 1.0,
        hint: markers[2].into(),
        primary: false,
    };
    chip_store::log_chips_shown(
        &mut mem,
        "composer",
        ChipClient::App,
        std::slice::from_ref(&chip),
        now + 50,
    );
    chip_store::log_chip_outcome(&mut mem, "composer", ChipClient::App, &chip, true, now + 60);

    // Setting revert within 10 min (implicit negative) vs after 10 min (censored neutral).
    let mut auto = AutoStore::default();
    auto.record(
        AutoKey::ChatObjectives,
        Some(AutoValue::Bool(false)),
        AutoValue::Bool(true),
        AutoSource::Inferred {
            rule: "wide_screen".into(),
        },
        "wide",
        now,
    );
    let _ = auto.undo(AutoKey::ChatObjectives, now + 60_000); // within 10 min
    auto.record(
        AutoKey::CollapseThoughts,
        Some(AutoValue::Bool(false)),
        AutoValue::Bool(true),
        AutoSource::Inferred {
            rule: "think_rule".into(),
        },
        "think",
        now,
    );
    let _ = auto.undo(AutoKey::CollapseThoughts, now + 20 * 60_000); // after 10 min

    events::flush();

    // Check WAL, STRICT, user_version, adopted context log, and zero PII markers.
    let db_file = events::db_path(&dir);
    let mut store = EventStore::open(db_file.parent().unwrap().parent().unwrap()).unwrap();
    assert_eq!(store.schema_version().unwrap(), 1);
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    assert!(
        store.count_table("context_changes").unwrap() >= ContextField::ALL.len(),
        "legacy context_changes.sqlite should be adopted"
    );
    assert_eq!(
        store.context_hash_at(now).unwrap(),
        Some(expected_hash),
        "decision context hash must join to latest context_changes row"
    );

    // Raw byte scan of SQLite DB and WAL files.
    for suffix in ["", "-wal"] {
        let p = PathBuf::from(format!("{}{}", db_file.display(), suffix));
        if p.exists() {
            let bytes = fs::read(&p).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            for m in &markers {
                assert!(
                    !text.contains(m),
                    "PII marker `{m}` leaked into {}",
                    p.display()
                );
            }
        }
    }

    // Verify signals recorded properly, including active game & active print context bits.
    let all_events = store.events().unwrap();
    let has_kind = |k: &str| all_events.iter().any(|e| e.kind == k);
    assert!(has_kind("explicit_feedback"));
    assert!(has_kind("reask"));
    assert!(has_kind("run_cancel"));
    assert!(has_kind("notify_open"));
    assert!(has_kind("notify_dismiss"));
    assert!(has_kind("chip_shown"));
    assert!(has_kind("chip_pick"));
    assert!(has_kind("setting_revert"));
    assert!(all_events.iter().any(|e| e.origin == "nyx_generated"));
    assert!(
        all_events.iter().any(|e| e.context.contains("g1|p1")),
        "active game and print flags should be captured in event context"
    );

    // Verify setting revert within 10 min is negative implicit; after 10 min is censored.
    let reverts: Vec<_> = all_events
        .iter()
        .filter(|e| e.kind == "setting_revert")
        .collect();
    assert_eq!(reverts.len(), 2);
    assert_eq!(reverts[0].outcome, Some(false));
    assert_eq!(reverts[0].outcome_kind.as_deref(), Some("implicit"));
    assert_eq!(reverts[1].outcome, None);
    assert_eq!(reverts[1].outcome_kind.as_deref(), Some("censored"));

    // 3. Prove learning.sqlite and models/* are NEVER included in mesh sync payloads.
    let amr = AmrStore::at(dir.join("amr"));
    let models_dir = dir.join("models");
    fs::create_dir_all(&models_dir).unwrap();
    fs::write(
        models_dir.join("route_bandit.json"),
        r#"{"sentinel":"BANDIT_SECRET_77"}"#,
    )
    .unwrap();
    fs::write(
        models_dir.join("ask_bank.json"),
        r#"{"sentinel":"KNN_SECRET_88"}"#,
    )
    .unwrap();
    fs::write(
        models_dir.join("attention_feedback.json"),
        r#"{"sentinel":"FB_SECRET_99"}"#,
    )
    .unwrap();
    let page = mesh_sync::export_page(&amr, &dir, SyncCursor::default(), "dev-a", now, 1024 * 1024)
        .unwrap();
    let delta_json = serde_json::to_string(&page.delta).unwrap();
    for secret in [
        "BANDIT_SECRET_77",
        "KNN_SECRET_88",
        "FB_SECRET_99",
        "learning.sqlite",
        "device_salt",
    ] {
        assert!(!delta_json.contains(secret), "sync leaked {secret}");
    }
    let item_log = mesh_item_log::read_item_log(&dir).unwrap();
    assert!(item_log.items.is_empty());

    // 4. Table-driven replay / propensity / OPE eligibility test.
    let cases = [
        ("ok_stochastic", Some(0.4), false, true),
        ("det_one", Some(1.0), false, false),
        ("missing_none", None, false, false),
        ("invalid_zero", Some(0.0), false, false),
        ("invalid_nan", Some(f64::NAN), false, false),
        ("holdout", Some(0.4), true, false),
    ];
    for (did, p, holdout, want_ope) in cases {
        let rec = DecisionRecord::new(
            did,
            now,
            "route_bandit",
            1,
            "arm_a",
            vec!["arm_a".into(), "arm_b".into()],
            p,
            false,
            expected_hash,
            1,
            "{}",
            vec![ShadowPick {
                learner: "route_bandit".into(),
                action: "arm_a".into(),
                p: p.unwrap_or(0.0),
            }],
            EligibilityFlags {
                guard: false,
                holdout,
                privacy_stage: 0,
            },
            0,
            true,
            None,
        );
        assert_eq!(rec.ope_eligible, want_ope, "case {did}");
        assert_eq!(compute_ope_eligible(p, holdout), want_ope);
        store.record_decision(&rec).unwrap();
    }
    let legacy =
        DecisionRecord::from_legacy("legacy_row", now, "route_bandit", "arm_a", expected_hash);
    assert!(!legacy.ope_eligible);
    store.record_decision(&legacy).unwrap();

    // 5. Censoring, settle-once, late explicit correction (supersedes), and expiry.
    store
        .put_pending(&PendingDecision {
            decision_id: "shown_notify".into(),
            learner: "notifications".into(),
            scope_key: "n1".into(),
            created_at_ms: now,
            expires_at_ms: Some(now + NOTIFY_EXPIRY_MS),
            shown_or_delivered: true,
            recording_gen: 0,
            payload_json: "{}".into(),
        })
        .unwrap();
    store
        .put_pending(&PendingDecision {
            decision_id: "suppressed_notify".into(),
            learner: "notifications".into(),
            scope_key: "n2".into(),
            created_at_ms: now,
            expires_at_ms: Some(now + NOTIFY_EXPIRY_MS),
            shown_or_delivered: false,
            recording_gen: 0,
            payload_json: "{}".into(),
        })
        .unwrap();
    // Before expiry: both stay pending (censored on restart).
    assert_eq!(store.load_pending(Some("notifications")).unwrap().len(), 2);
    // After expiry: shown settles as weak implicit ignore (0.0); suppressed stays censored (NULL).
    assert_eq!(
        store.expire_pending(now + NOTIFY_EXPIRY_MS + 1, 0).unwrap(),
        2
    );
    let shown_out = store.outcomes_for("shown_notify").unwrap();
    assert_eq!(shown_out, vec![(Some(0.0), "implicit".into(), false)]);
    let supp_out = store.outcomes_for("suppressed_notify").unwrap();
    assert_eq!(supp_out, vec![(None, "censored".into(), false)]);

    // Settle-once & duplicate close & late explicit correction.
    store
        .record_decision(&DecisionRecord::new(
            "settle_once",
            now,
            "chip_rank",
            1,
            "c1",
            vec!["c1".into()],
            Some(0.5),
            false,
            expected_hash,
            1,
            "{}",
            vec![],
            EligibilityFlags::default(),
            0,
            true,
            None,
        ))
        .unwrap();
    store
        .insert_shadow(&ShadowEntry {
            at_ms: now,
            name: "chip_rank".into(),
            rule_choice: "c1".into(),
            model_choice: "c1".into(),
            model_p: 0.7,
            actual: None,
            correlation_id: "settle_once".into(),
            feature_schema_ver: 1,
            context_hash: expected_hash,
        })
        .unwrap();
    assert!(store
        .settle_decision(&DecisionSettlement {
            decision_id: "settle_once".into(),
            settled_at_ms: Some(now + 10),
            outcome: Some(0.0),
            outcome_kind: OutcomeKind::Implicit,
            component: AttributionComponent::Chips,
            supersedes: false,
            recording_gen: 0,
        })
        .unwrap());
    // Duplicate non-superseding close must return false (no double-count).
    assert!(!store
        .settle_decision(&DecisionSettlement {
            decision_id: "settle_once".into(),
            settled_at_ms: Some(now + 20),
            outcome: Some(1.0),
            outcome_kind: OutcomeKind::Implicit,
            component: AttributionComponent::Chips,
            supersedes: false,
            recording_gen: 0,
        })
        .unwrap());
    // Late explicit correction with supersedes = true appends a superseding row.
    assert!(store
        .settle_decision(&DecisionSettlement {
            decision_id: "settle_once".into(),
            settled_at_ms: Some(now + 30),
            outcome: Some(1.0),
            outcome_kind: OutcomeKind::Explicit,
            component: AttributionComponent::Chips,
            supersedes: true,
            recording_gen: 0,
        })
        .unwrap());
    let outs = store.outcomes_for("settle_once").unwrap();
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[0], (Some(0.0), "implicit".into(), false));
    assert_eq!(outs[1], (Some(1.0), "explicit".into(), true));

    // 6. Measure single-prediction + locked DB non-blocking failure path.
    let lock_conn = EventStore::raw_busy_lock(&db_file).unwrap();
    let t_start = Instant::now();
    let async_log = AsyncEventLog::open(&dir).unwrap();
    let ctx = EventContext::from_situation(Surface::Chat, LaneTag::Casual, &live_ctx, now);
    for i in 0..50u64 {
        let _ = async_log.enqueue_event(EventRecord {
            at_ms: now + i,
            kind: EventKind::Ask,
            subject: format!("s{i}"),
            context: ctx,
            origin: EventOrigin::UserTyped,
            correlation_id: None,
            value: 1.0,
            outcome: Some(true),
            outcome_kind: Some(OutcomeKind::Explicit),
            weight: 1.0,
            dedupe_key: None,
        });
    }
    let elapsed_ms = t_start.elapsed().as_millis();
    assert!(
        elapsed_ms < 2_000,
        "enqueue must not block caller on locked DB"
    );
    drop(lock_conn);
    drop(async_log);

    // 7. Calibration latency + exact math check + baseline vs learning-enabled timing.
    let t_open = Instant::now();
    let reopened = EventStore::open(&dir).unwrap();
    let open_us = t_open.elapsed().as_micros();
    drop(reopened);

    let preds: Vec<SettledPrediction> = (0..100)
        .map(|i| SettledPrediction {
            at_ms: now + i,
            model_p: if i % 2 == 0 { 0.8 } else { 0.2 },
            baseline_p: 0.5,
            actual: i % 2 == 0,
        })
        .collect();
    let t_cal = Instant::now();
    let b = brier_score(&preds).unwrap();
    let e = ece_score(&preds, 10).unwrap();
    let cal_us = t_cal.elapsed().as_micros();
    assert!((b - 0.04).abs() < 1e-12);
    assert!((e - 0.2).abs() < 1e-12);
    assert!(cal_us < 100_000, "calibration took {cal_us}us");

    let route_in = RouteInvariantInput {
        user_pinned_model: None,
        local_only: false,
        privacy_stage0: false,
        stakes_hold: false,
        proposed_model: "local-default".into(),
        proposed_is_cloud: false,
        proposed_lowers_effort: false,
    };
    let iters = 1_000u32;
    let t_base = Instant::now();
    for _ in 0..iters {
        std::hint::black_box(&route_in.proposed_model);
    }
    let base_ns = t_base.elapsed().as_nanos() / u128::from(iters);
    let t_guard = Instant::now();
    for _ in 0..iters {
        std::hint::black_box(invariants::enforce_route(&route_in, LearnerPhase::Active));
    }
    let guard_ns = t_guard.elapsed().as_nanos() / u128::from(iters);
    eprintln!(
        "[learn_foundation timings] db_open={open_us}us calibration_100={cal_us}us locked_enqueue_500={elapsed_ms}ms route_baseline={base_ns}ns/op route_with_guard={guard_ns}ns/op"
    );

    let lc = LearnerCalibration::new(10.0);
    assert_eq!(lc.state(), BlendState::ColdStart);
    assert_eq!(lc.state().weight(), 0.0);

    // 8. Unified Forget integration test (preserving user pins, dials, mutes, dismissals).
    let pinned_subj = Subject::new("habit", "pinned-rule/morning").unwrap();
    hub::pin(&pinned_subj);
    hub::set_dial(Area::Settings, Dial::Offer);
    let mut react = Reactions::default();
    react.record(ReactOutcome::Accepted, "digest", "c-1", now);
    reactions::save(&dir.join(reactions::FILE_NAME), &react).unwrap();

    let mut taste = Taste::default();
    taste.record(
        "card-1",
        vec!["topic:rust".into()],
        TasteReaction::Like,
        now,
    );
    card_taste::save(&dir, &taste).unwrap();

    let mut rh = Rhythm {
        on: true,
        brief_hour: Some(9),
        offer: BriefOffer::Accepted,
        ..Default::default()
    };
    rh.note_active(&LocalClock::at_offset(now, 0));
    rhythm::save(&dir.join(rhythm::FILE_NAME), &rh).unwrap();

    let mut ao = AskOfferLedger::default();
    ao.dismissed.insert("daily report".into(), now);
    ao.last_offered.insert("weekly sync".into(), now);
    fs::write(
        dir.join(ask_offers::LEDGER_FILE),
        serde_json::to_string(&ao).unwrap(),
    )
    .unwrap();

    let mut cm = ChipMemory::default();
    cm.hits.push(ChipHit {
        key: "dismissed-chip".into(),
        label: "Hidden".into(),
        value: "/hidden".into(),
        kind: ChipKind::Chat,
        uses: 5,
        typed_uses: 0,
        picks: 2,
        last_used_at: now,
        hour_hits: vec![1; 24],
        successes: 2,
        failures: 0,
        context_tags: vec![],
        dismisses: 1,
        dismiss_hours: vec![1; 24],
        last_dismissed_at: now,
    });
    cm.hits.push(ChipHit {
        key: "learned-chip".into(),
        label: "Learned".into(),
        value: "/learned".into(),
        kind: ChipKind::Chat,
        uses: 5,
        typed_uses: 0,
        picks: 5,
        last_used_at: now,
        hour_hits: vec![1; 24],
        successes: 5,
        failures: 0,
        context_tags: vec![],
        dismisses: 0,
        dismiss_hours: vec![],
        last_dismissed_at: 0,
    });
    chip_store::save_chip_memory(&dir, &cm).unwrap();
    auto_store::save(&dir, &auto).unwrap();
    let tel = TelemetryStore::open(&dir.join(route_telemetry::DB_FILE)).unwrap();
    drop(tel);

    // Run unified Forget.
    let report = hub::forget_learned_patterns_in(&dir, now + 100_000).unwrap();
    assert_eq!(report.cleared_stores.len(), 14);
    assert!(!dir.join("learn").join(hub::PENDING_RESET_FILE).exists());

    // Assert cleared.
    assert_eq!(store.count_table("events").unwrap(), 0);
    assert_eq!(store.count_table("decisions").unwrap(), 0);
    assert_eq!(store.count_table("decision_outcomes").unwrap(), 0);
    assert_eq!(store.count_table("pending_decisions").unwrap(), 0);
    assert!(!auto_store::path(&dir).exists());
    assert!(!card_taste::path(&dir).exists());
    assert!(!models_dir.join("route_bandit.json").exists());
    assert!(!models_dir.join("ask_bank.json").exists());
    assert!(!models_dir.join("attention_feedback.json").exists());
    assert!(reactions::load(&dir.join(reactions::FILE_NAME))
        .log
        .is_empty());
    let rh_after = rhythm::load(&dir.join(rhythm::FILE_NAME));
    assert!(rh_after.on);
    assert_eq!(rh_after.brief_hour, Some(9));
    assert_eq!(rh_after.offer, BriefOffer::Accepted);
    assert_eq!(rh_after.last_active_ms, 0);

    // Assert preserved.
    assert_eq!(decide::load(&dir).dial(Area::Settings), Dial::Offer);
    assert_eq!(
        learn_store::load_beliefs(&dir)
            .get(&pinned_subj)
            .map(|b| b.standing),
        Some(Standing::Pinned)
    );
    let ao_after: AskOfferLedger =
        serde_json::from_str(&fs::read_to_string(dir.join(ask_offers::LEDGER_FILE)).unwrap())
            .unwrap();
    assert!(ao_after.dismissed.contains_key("daily report"));
    assert!(ao_after.last_offered.is_empty());
    let cm_after = chip_store::load_chip_memory(&dir);
    assert_eq!(cm_after.hits.len(), 1);
    assert_eq!(cm_after.hits[0].key, "dismissed-chip");
    assert_eq!(cm_after.hits[0].picks, 0);

    // 9. Partial failure simulation: pending_reset.json persists and restart completes it.
    let marker_path = dir.join("learn").join(hub::PENDING_RESET_FILE);
    fs::write(
        &marker_path,
        r#"{"reset_at_ms":1,"generation":99,"remaining":["reactions"]}"#,
    )
    .unwrap();
    let mut react2 = Reactions::default();
    react2.record(ReactOutcome::Accepted, "digest", "c-2", now + 200_000);
    reactions::save(&dir.join(reactions::FILE_NAME), &react2).unwrap();
    let resumed = hub::resume_pending_reset(&dir, now + 200_001).unwrap();
    assert!(resumed.is_some());
    assert!(!marker_path.exists());
    assert!(reactions::load(&dir.join(reactions::FILE_NAME))
        .log
        .is_empty());

    // 10. Hard safety table test across all 5 LearnerPhases including print3d::safety.
    let registry = ProfileRegistry::bundled().unwrap();
    let machine = "Creality K2 Plus 0.4 nozzle";
    let filaments = ["Hyper PLA @K2 Plus-all"];
    let mut base_profiles = registry.resolve(machine, None, &filaments).unwrap();
    base_profiles.tune(Tuning::default(), &[]).unwrap();
    let mut unsafe_profiles = base_profiles.clone();
    let chosen: Overrides = serde_json::from_value(serde_json::json!({ "walls": 2 })).unwrap();
    unsafe_profiles.override_settings(&chosen).unwrap();
    let capabilities = registry.capabilities(machine).unwrap();
    let analysis = ModelAnalysis {
        size_mm: [40.0; 3],
        fits_bed: Some(true),
        fits_bed_rotated: Some(true),
        triangles: 12,
        bodies: 4,
        floating_bodies: 0,
        filaments: 1,
        overhangs: Overhangs::default(),
        flat_undersides: FlatUndersides::default(),
        bridges: Bridges::default(),
        stance: Stance {
            contact_area_mm2: 800.0,
            smallest_contact_mm2: 16.0,
            base_width_mm: 4.0,
            height_mm: 40.0,
            height_to_base: 10.0,
            longest_side_mm: 56.57,
        },
        thin: Thin::default(),
        joints: Joints {
            bed_islands: 4,
            smallest_layer1_gap_mm: Some(0.4),
            articulated: true,
            print_in_place: true,
            tightest_gap_mm: Some(0.4),
        },
        mesh_issues: Default::default(),
        sloped_top_area_mm2: 0.0,
        per_plate: Vec::new(),
    };
    for phase in LearnerPhase::ALL {
        assert_eq!(
            invariants::enforce_self_test(&["TPU 95A"], false, Some(SelfTest::On), phase).wire(),
            0
        );
        assert_eq!(
            invariants::enforce_self_test(&["PLA"], true, Some(SelfTest::On), phase).wire(),
            0
        );
        assert_eq!(
            invariants::enforce_self_test(&["PLA"], false, None, phase).wire(),
            1
        );
        let p_hard = Proposal {
            area: Area::Settings,
            rule: Subject::new("rule", "settings/danger").unwrap(),
            confidence: 1.0,
            evidence: 50.0,
            undo: Undo::OneClick,
            value: 1.0,
            hard: true,
            helps: None,
            hurts: None,
            tested: true,
        };
        assert_eq!(
            invariants::enforce_decision(&p_hard, Verdict::Act, Reason::Sure, phase),
            (Verdict::Offer, Reason::AlwaysAsks)
        );
        let mut learned = BTreeMap::new();
        learned.insert(SettingKey::BrimType, SettingValue::Choice("outer".into()));
        learned.insert(SettingKey::BrimWidth, SettingValue::Number(8.0));
        learned.insert(SettingKey::BedTemp, SettingValue::Number(f64::NAN));
        let user_set = BTreeSet::from([SettingKey::NozzleTemp]);
        learned.insert(SettingKey::NozzleTemp, SettingValue::Number(999.0));
        let job = SafetyJob {
            preset: &base_profiles,
            profiles: &unsafe_profiles,
            filaments: &[FilamentFacts::default()],
            capabilities: &capabilities,
            analysis: Some(&analysis),
        };
        let findings = invariants::enforce_print_settings(&job, &user_set, &mut learned, phase);
        assert!(!learned.contains_key(&SettingKey::BrimType));
        assert!(!learned.contains_key(&SettingKey::BrimWidth));
        assert!(!learned.contains_key(&SettingKey::BedTemp));
        assert!(!learned.contains_key(&SettingKey::NozzleTemp));
        assert!(findings.iter().all(|f| f.severity != Severity::Block
            || !f.settings.iter().any(|k| learned.contains_key(k))));
        let routed = invariants::enforce_route(
            &RouteInvariantInput {
                user_pinned_model: Some("pin".into()),
                local_only: true,
                privacy_stage0: true,
                stakes_hold: true,
                proposed_model: "cloud".into(),
                proposed_is_cloud: true,
                proposed_lowers_effort: true,
            },
            phase,
        );
        assert_eq!(routed.allowed_model, "pin");
        assert!(!routed.allowed_cloud);
        assert!(!routed.allowed_effort_drop);
        assert!(!invariants::enforce_quiet_hours(true, false, phase));
        assert!(invariants::enforce_quiet_hours(true, true, phase));
    }

    // Ensure sequence helper decay matches expectations.
    let w = sequence::decay_weight(4.0, HABIT_HALF_LIFE_MS, HABIT_HALF_LIFE_MS);
    assert!((w - 2.0).abs() < 1e-12);
    // Sanity check retention constant.
    assert_eq!(RETENTION_MS, 90 * 86_400_000);
    assert_eq!(MAX_ROWS, 50_000);

    // Silence unused warning if decide::Situation changes.
    let _ = Situation::default();
    let _ = DecideOutcome::Kept;
    let _ = Kind::Shown;
    let _ = Signal::new(now, Kind::Shown, Subject::new("chips", "composer").unwrap());
    let _ = fs::remove_dir_all(&dir);
}
