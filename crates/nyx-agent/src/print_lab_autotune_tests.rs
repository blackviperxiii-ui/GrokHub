use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use nyx_core::print3d::ai_review::{
    allowed_keys_for_job, build_input_snapshot, ReviewModelSource, ReviewVerdict,
};
use nyx_core::print3d::engines::EngineId;
use nyx_core::print3d::model_analysis::{
    Bridges, FlatUndersides, Joints, ModelAnalysis, Overhangs, Stance, Thin,
};
use nyx_core::print3d::profiles::{ProfileRegistry, Purpose, SettingKey, SettingValue};
use nyx_core::print3d::recommend::{Goal, Picks};
use nyx_core::print3d::session::AiReviewContext;
use serde_json::{json, Value};

use super::*;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";

fn test_ctx(user_locked: BTreeSet<SettingKey>, pinned: BTreeSet<SettingKey>) -> AiReviewContext {
    let reg = ProfileRegistry::bundled().unwrap();
    let preset = reg
        .resolve(
            K2,
            Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle"),
            &[PLA],
        )
        .unwrap();
    let caps = reg.capabilities(K2).unwrap();
    let analysis = ModelAnalysis {
        size_mm: [40.0, 40.0, 30.0],
        fits_bed: Some(true),
        fits_bed_rotated: Some(true),
        triangles: 200,
        bodies: 1,
        floating_bodies: 0,
        filaments: 1,
        overhangs: Overhangs::default(),
        flat_undersides: FlatUndersides::default(),
        bridges: Bridges::default(),
        stance: Stance {
            contact_area_mm2: 1600.0,
            smallest_contact_mm2: 1600.0,
            base_width_mm: 40.0,
            height_mm: 30.0,
            height_to_base: 0.75,
            longest_side_mm: 40.0,
        },
        thin: Thin::default(),
        joints: Joints::default(),
        mesh_issues: Default::default(),
        sloped_top_area_mm2: 0.0,
        per_plate: Vec::new(),
    };
    let snapshot = build_input_snapshot(
        Goal::Balanced,
        Purpose::Standard,
        None,
        EngineId::OrcaSlicer,
        &caps,
        &preset,
        &Picks::new(),
        &user_locked,
        &pinned,
        &[],
        &[false],
        Some(&analysis),
        None,
        &[],
        &[],
        Some("strong"),
    );
    AiReviewContext {
        fingerprint: "fp-1".into(),
        snapshot,
        engine: EngineId::OrcaSlicer,
        capabilities: caps,
        preset: preset.clone(),
        rules_effective: preset,
        user_locked,
        pinned,
        filament_facts: Vec::new(),
        has_measured_pa: false,
        analysis: Some(analysis),
        goal: Goal::Balanced,
        intent: Some("strong".into()),
        printer_id: "Box".into(),
    }
}

struct MockLocal {
    avail: LocalAvailability,
    reply: Result<String, String>,
    calls: Arc<AtomicUsize>,
    saw_compact: Arc<std::sync::Mutex<Option<bool>>>,
}

impl MockLocal {
    fn new(avail: LocalAvailability, reply: Result<String, String>) -> Self {
        Self {
            avail,
            reply,
            calls: Arc::new(AtomicUsize::new(0)),
            saw_compact: Arc::new(std::sync::Mutex::new(None)),
        }
    }
}

impl LocalReviewBackend for MockLocal {
    fn availability(&self) -> LocalAvailability {
        self.avail.clone()
    }

    fn run_review(
        &self,
        _system: &str,
        user: &str,
        _schema: &Value,
        _max_tokens: u32,
        _cancel: &CancelToken,
    ) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.saw_compact.lock().unwrap() = Some(!user.contains("presetValues"));
        self.reply.clone()
    }
}

struct MockOnline {
    provider: Option<String>,
    reply: Result<String, String>,
    calls: Arc<AtomicUsize>,
    failed: Arc<AtomicUsize>,
}

impl MockOnline {
    fn new(provider: Option<&str>, reply: Result<String, String>) -> Self {
        Self {
            provider: provider.map(str::to_string),
            reply,
            calls: Arc::new(AtomicUsize::new(0)),
            failed: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl OnlineReviewBackend for MockOnline {
    fn ready_provider(&self) -> Option<String> {
        self.provider.clone()
    }

    fn run_review(
        &self,
        _provider_id: &str,
        _system: &str,
        _user: &str,
        _schema: &Value,
        _max_tokens: u32,
        _cancel: &CancelToken,
    ) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.reply.clone()
    }

    fn note_failure(&self, _provider_id: &str) {
        self.failed.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn capable_local_runs_first_and_never_calls_cloud() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_ctx(BTreeSet::new(), BTreeSet::new());
    let walls = ctx.rules_effective.setting(SettingKey::Walls).unwrap();
    let local_reply = json!({
        "verdict": "changes",
        "changes": [{
            "key": "walls",
            "from": walls,
            "value": 4,
            "reason": "Extra wall matches strong intent.",
            "confidence": "high"
        }]
    })
    .to_string();
    let local = MockLocal::new(
        LocalAvailability::Ready {
            ctx_tokens: 8_192,
            cpu_only: false,
            capable: true,
        },
        Ok(local_reply),
    );
    let online = MockOnline::new(Some("openrouter"), Ok("{}".into()));
    let res = run_review_with_backends(
        dir.path(),
        &ctx,
        &local,
        &online,
        &CancelToken::new(),
        &|_| {},
    );
    assert_eq!(res.status, ReviewOutcomeStatus::Proposals);
    assert_eq!(res.model_source, Some(ReviewModelSource::Local));
    assert!(!res.escalated);
    assert_eq!(local.calls.load(Ordering::SeqCst), 1);
    assert_eq!(online.calls.load(Ordering::SeqCst), 0);
    assert_eq!(*local.saw_compact.lock().unwrap(), Some(false));
    assert_eq!(res.proposals.len(), 1);
    assert_eq!(res.proposals[0].key, SettingKey::Walls);
}

#[test]
fn small_context_local_uses_compact_prompt_and_cpu_budget() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_ctx(BTreeSet::new(), BTreeSet::new());
    let local = MockLocal::new(
        LocalAvailability::Ready {
            ctx_tokens: 4_096,
            cpu_only: true,
            capable: true,
        },
        Ok(json!({"verdict": "looks_good", "changes": []}).to_string()),
    );
    let online = MockOnline::new(Some("xai"), Ok("{}".into()));
    let res = run_review_with_backends(
        dir.path(),
        &ctx,
        &local,
        &online,
        &CancelToken::new(),
        &|_| {},
    );
    assert_eq!(res.status, ReviewOutcomeStatus::LooksGood);
    assert_eq!(res.verdict, Some(ReviewVerdict::LooksGood));
    assert_eq!(res.soft_budget_ms, SOFT_BUDGET_CPU_MS);
    assert_eq!(res.hard_budget_ms, HARD_BUDGET_CPU_MS);
    assert_eq!(*local.saw_compact.lock().unwrap(), Some(true));
    assert_eq!(online.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn missing_or_weak_local_auto_escalates_when_online_connected_and_stays_local_otherwise() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_ctx(BTreeSet::new(), BTreeSet::new());
    let walls = ctx.rules_effective.setting(SettingKey::Walls).unwrap();
    let online_reply = json!({
        "verdict": "changes",
        "changes": [{
            "key": "walls",
            "from": walls,
            "value": 5,
            "reason": "Stronger shell for load.",
            "confidence": "medium"
        }]
    })
    .to_string();

    // Missing local + online connected -> automatic escalation, no prompt.
    let local_missing = MockLocal::new(
        LocalAvailability::Unavailable("none installed".into()),
        Err("none".into()),
    );
    let online = MockOnline::new(Some("openrouter"), Ok(online_reply.clone()));
    let statuses = std::sync::Mutex::new(Vec::new());
    let res = run_review_with_backends(
        dir.path(),
        &ctx,
        &local_missing,
        &online,
        &CancelToken::new(),
        &|s| statuses.lock().unwrap().push(s.to_string()),
    );
    assert_eq!(res.status, ReviewOutcomeStatus::Proposals);
    assert_eq!(res.model_source, Some(ReviewModelSource::Online));
    assert!(res.escalated);
    assert_eq!(online.calls.load(Ordering::SeqCst), 1);
    assert!(statuses.lock().unwrap().contains(&"escalating".to_string()));

    // Weak local + no online connected -> zero network calls, instant fallback.
    let local_weak = MockLocal::new(
        LocalAvailability::TooWeak("model too small".into()),
        Err("weak".into()),
    );
    let no_online = MockOnline::new(None, Err("should not be called".into()));
    let res = run_review_with_backends(
        dir.path(),
        &ctx,
        &local_weak,
        &no_online,
        &CancelToken::new(),
        &|_| {},
    );
    assert_eq!(res.status, ReviewOutcomeStatus::Fallback);
    assert!(!res.escalated);
    assert_eq!(no_online.calls.load(Ordering::SeqCst), 0);

    // Online error records backoff failure and falls back cleanly.
    let online_fail = MockOnline::new(Some("xai"), Err("timeout waiting for reply".into()));
    let res = run_review_with_backends(
        dir.path(),
        &ctx,
        &local_missing,
        &online_fail,
        &CancelToken::new(),
        &|_| {},
    );
    assert_eq!(res.status, ReviewOutcomeStatus::Fallback);
    assert_eq!(res.error_category.as_deref(), Some("provider_timeout"));
    assert_eq!(online_fail.failed.load(Ordering::SeqCst), 1);
}

#[test]
fn mock_llm_safety_and_malformed_matrix_matches_on_local_and_online() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = test_ctx(BTreeSet::new(), BTreeSet::from([SettingKey::Infill]));
    let nozzle_curr = ctx.rules_effective.setting(SettingKey::NozzleTemp).unwrap();
    let speed_curr = ctx
        .rules_effective
        .setting(SettingKey::OuterWallSpeed)
        .unwrap();
    let upper_speed = ctx
        .rules_effective
        .machine_max_speed_xy()
        .map(|m| m.min(600.0))
        .unwrap_or(600.0);
    let excess_speed = (upper_speed * 2.0).round();
    let modest_speed = (upper_speed * 1.05).round();

    // Cases that produce AllDropped (never labeled looks_good!)
    let dropped_cases = vec![
        ("unknown_key", json!({"verdict":"changes","changes":[{"key":"warpDrive","from":1,"value":2,"reason":"Unknown key test.","confidence":"high"}]}).to_string()),
        ("wrong_type", json!({"verdict":"changes","changes":[{"key":"walls","from":2,"value":"thick","reason":"Wrong type test.","confidence":"high"}]}).to_string()),
        ("invalid_choice", json!({"verdict":"changes","changes":[{"key":"seam","from":"aligned","value":"zigzag","reason":"Bad choice test.","confidence":"low"}]}).to_string()),
        ("pinned_key", json!({"verdict":"changes","changes":[{"key":"infill","from":15,"value":30,"reason":"Pinned key test.","confidence":"high"}]}).to_string()),
        ("pla_300c", json!({"verdict":"changes","changes":[{"key":"nozzleTemp","from":nozzle_curr,"value":300,"reason":"Too hot PLA.","confidence":"high"}]}).to_string()),
        ("excess_speed", json!({"verdict":"changes","changes":[{"key":"outerWallSpeed","from":speed_curr,"value":excess_speed,"reason":"Way too fast.","confidence":"medium"}]}).to_string()),
        ("stale_from", json!({"verdict":"changes","changes":[{"key":"walls","from":99,"value":4,"reason":"Stale from test.","confidence":"low"}]}).to_string()),
        ("duplicate_key", json!({"verdict":"changes","changes":[{"key":"walls","from":2,"value":4,"reason":"First walls.","confidence":"high"},{"key":"walls","from":2,"value":5,"reason":"Second walls.","confidence":"low"}]}).to_string()),
    ];

    for (name, payload) in dropped_cases {
        let local = MockLocal::new(
            LocalAvailability::Ready {
                ctx_tokens: 8_192,
                cpu_only: false,
                capable: true,
            },
            Ok(payload.clone()),
        );
        let online = MockOnline::new(Some("xai"), Ok(payload));
        let lres = run_review_with_backends(
            dir.path(),
            &ctx,
            &local,
            &MockOnline::new(None, Err("unused".into())),
            &CancelToken::new(),
            &|_| {},
        );
        let ores = run_review_with_backends(
            dir.path(),
            &ctx,
            &MockLocal::new(
                LocalAvailability::Unavailable("missing".into()),
                Err("missing".into()),
            ),
            &online,
            &CancelToken::new(),
            &|_| {},
        );
        assert_eq!(lres.status, ReviewOutcomeStatus::AllDropped, "{name} local");
        assert_eq!(
            ores.status,
            ReviewOutcomeStatus::AllDropped,
            "{name} online"
        );
        assert_eq!(lres.proposals.len(), ores.proposals.len(), "{name}");
    }

    // Valid modest speed overshoot is clamped identically on both local and online.
    let clamp_payload = json!({
        "verdict": "changes",
        "changes": [{
            "key": "outerWallSpeed",
            "from": speed_curr,
            "value": modest_speed,
            "reason": "Slightly faster wall.",
            "confidence": "medium"
        }]
    })
    .to_string();
    let local_clamped = run_review_with_backends(
        dir.path(),
        &ctx,
        &MockLocal::new(
            LocalAvailability::Ready {
                ctx_tokens: 8_192,
                cpu_only: false,
                capable: true,
            },
            Ok(clamp_payload.clone()),
        ),
        &MockOnline::new(None, Err("unused".into())),
        &CancelToken::new(),
        &|_| {},
    );
    assert_eq!(local_clamped.status, ReviewOutcomeStatus::Proposals);
    assert!(local_clamped.proposals[0].clamped);
    assert_eq!(
        local_clamped.proposals[0].value,
        SettingValue::Number(upper_speed)
    );

    // Malformed/truncated/empty responses fall back without escalating from local.
    for bad in [
        "",
        "{truncated",
        "prose {\"verdict\":\"looks_good\",\"changes\":[]}",
    ] {
        let online = MockOnline::new(Some("xai"), Ok("{}".into()));
        let res = run_review_with_backends(
            dir.path(),
            &ctx,
            &MockLocal::new(
                LocalAvailability::Ready {
                    ctx_tokens: 8_192,
                    cpu_only: false,
                    capable: true,
                },
                Ok(bad.into()),
            ),
            &online,
            &CancelToken::new(),
            &|_| {},
        );
        assert_eq!(res.status, ReviewOutcomeStatus::Fallback, "bad={bad}");
        assert_eq!(
            online.calls.load(Ordering::SeqCst),
            0,
            "local parse fail never escalates"
        );
    }
}

#[test]
fn empty_allowed_keys_skips_model_call() {
    let dir = tempfile::tempdir().unwrap();
    let all_locked: BTreeSet<SettingKey> = allowed_keys_for_job(
        EngineId::OrcaSlicer,
        &ProfileRegistry::bundled()
            .unwrap()
            .capabilities(K2)
            .unwrap(),
        &BTreeSet::new(),
        &BTreeSet::new(),
        1,
    )
    .into_iter()
    .collect();
    let ctx = test_ctx(all_locked, BTreeSet::new());
    let local = MockLocal::new(
        LocalAvailability::Ready {
            ctx_tokens: 8_192,
            cpu_only: false,
            capable: true,
        },
        Err("should not run".into()),
    );
    let online = MockOnline::new(Some("xai"), Err("should not run".into()));
    let res = run_review_with_backends(
        dir.path(),
        &ctx,
        &local,
        &online,
        &CancelToken::new(),
        &|_| {},
    );
    assert_eq!(res.status, ReviewOutcomeStatus::Skipped);
    assert_eq!(local.calls.load(Ordering::SeqCst), 0);
    assert_eq!(online.calls.load(Ordering::SeqCst), 0);
}
