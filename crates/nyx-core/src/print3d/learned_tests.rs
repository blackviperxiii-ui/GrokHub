use serde_json::json;

use super::super::engines::EngineId;
use super::super::model_analysis::{
    Bridges, FlatUndersides, Joints, MeshIssues, ModelAnalysis, Overhangs, Stance, Thin,
};
use super::super::profiles::{EngineTarget, Overrides, ProfileRegistry, SettingKey, Tuning};
use super::super::recommend::{recommend_with_notes, Goal, Recommendation};
use super::super::safety::{FilamentFacts, Job};
use super::super::session::{Selection, Session, SessionFilament, Source, TuneRequest};
use super::notes;
use crate::print_ledger::{Outcome, PastPrints};

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";
const PETG: &str = "Generic PETG @K2 Plus-all";
const ABS: &str = "Hyper ABS @K2 Plus-all";

fn cube() -> ModelAnalysis {
    ModelAnalysis {
        size_mm: [40.0; 3],
        fits_bed: Some(true),
        fits_bed_rotated: Some(true),
        triangles: 12,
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
            height_mm: 40.0,
            height_to_base: 1.0,
            longest_side_mm: 56.57,
        },
        thin: Thin::default(),
        joints: Joints::default(),
        mesh_issues: MeshIssues::default(),
        sloped_top_area_mm2: 0.0,
        per_plate: Vec::new(),
    }
}

fn past_with(entries: &[(Outcome, usize)]) -> PastPrints {
    PastPrints {
        filament: "Test Spool".into(),
        seen: entries.iter().copied().collect(),
        ..PastPrints::default()
    }
}

fn run_tune(
    goal: Goal,
    filament: &str,
    preset_override: serde_json::Value,
    profile_fan_cap: Option<f64>,
    raft_layers: Option<u32>,
    shape: Option<&ModelAnalysis>,
    past: PastPrints,
) -> Recommendation {
    let registry = ProfileRegistry::bundled().unwrap();
    let mut base_preset = registry.resolve(K2, None, &[filament]).unwrap();
    base_preset.tune(Tuning::default(), &[]).unwrap();
    if let Some(cap) = profile_fan_cap {
        let cap_override: Overrides = serde_json::from_value(json!({"partFan": cap})).unwrap();
        base_preset.override_settings(&cap_override).unwrap();
    }
    let mut profiles = base_preset.clone();
    let preset: Overrides = serde_json::from_value(preset_override).unwrap();
    profiles.override_settings(&preset).unwrap();
    if let Some(layers) = raft_layers {
        profiles.set_process_raw("raft_layers", json!(layers.to_string()));
    }
    let facts = FilamentFacts {
        past,
        ..FilamentFacts::default()
    };
    recommend_with_notes(
        goal,
        &Job {
            preset: &base_preset,
            profiles: &profiles,
            filaments: &[facts],
            capabilities: &registry.capabilities(K2).unwrap(),
            analysis: shape,
        },
    )
}

fn num(rec: &Recommendation, key: SettingKey) -> Option<f64> {
    rec.picks.get(&key).and_then(|p| p.value.number())
}

fn choice(rec: &Recommendation, key: SettingKey) -> Option<&str> {
    rec.picks.get(&key).and_then(|p| p.value.choice())
}

fn on(rec: &Recommendation, key: SettingKey) -> Option<bool> {
    rec.picks.get(&key).map(|p| p.value.is_on())
}

#[test]
fn fused_joints_with_geometry_offers_bounded_elephant_foot_and_reports_gap() {
    let mut shape = cube();
    shape.joints.print_in_place = true;
    shape.joints.tightest_gap_mm = Some(0.25);

    let one = run_tune(
        Goal::Balanced,
        PLA,
        json!({"elephantFoot": 0.1, "brimType": "outer"}),
        None,
        None,
        Some(&shape),
        past_with(&[(Outcome::FusedJoints, 1)]),
    );
    // print_in_place raises ElephantFoot to 0.20 first, then learned adds +0.05 -> 0.25.
    assert_eq!(num(&one, SettingKey::ElephantFoot), Some(0.25));
    assert_eq!(choice(&one, SettingKey::BrimType), Some("none"));
    assert!(
        one.picks[&SettingKey::ElephantFoot].why.contains("0.25 mm"),
        "{}",
        one.picks[&SettingKey::ElephantFoot].why
    );

    // Many failures still cap learned ElephantFoot at 0.30 mm.
    let capped = run_tune(
        Goal::Balanced,
        PLA,
        json!({"elephantFoot": 0.1, "brimType": "outer"}),
        None,
        None,
        Some(&shape),
        past_with(&[(Outcome::FusedJoints, 5)]),
    );
    assert_eq!(num(&capped, SettingKey::ElephantFoot), Some(0.30));
    assert_eq!(choice(&capped, SettingKey::BrimType), Some("none"));
}

#[test]
fn fused_joints_with_raft_writes_no_elephant_foot_and_explains_why() {
    let mut shape = cube();
    shape.joints.tightest_gap_mm = Some(0.28);

    let rec = run_tune(
        Goal::Balanced,
        PLA,
        json!({"elephantFoot": 0.05}),
        None,
        Some(3),
        Some(&shape),
        past_with(&[(Outcome::FusedJoints, 2)]),
    );
    assert!(!rec.picks.contains_key(&SettingKey::ElephantFoot));
    assert!(
        rec.adjusted.iter().any(|m| m.contains("raft")),
        "{:?}",
        rec.adjusted
    );
    assert!(
        rec.learned_notes.iter().any(|m| m.contains("raft")),
        "{:?}",
        rec.learned_notes
    );
}

#[test]
fn fused_joints_without_analysis_writes_no_elephant_foot_and_shows_note() {
    let rec = run_tune(
        Goal::Balanced,
        PLA,
        json!({"elephantFoot": 0.05}),
        None,
        None,
        None,
        past_with(&[(Outcome::FusedJoints, 2)]),
    );
    assert!(!rec.picks.contains_key(&SettingKey::ElephantFoot));
    assert!(
        rec.learned_notes
            .iter()
            .any(|m| m.contains("geometry") && m.contains("unchanged")),
        "{:?}",
        rec.learned_notes
    );
    assert!(
        rec.adjusted.iter().any(|m| m.contains("geometry analysis")),
        "{:?}",
        rec.adjusted
    );
}

#[test]
fn poor_overhangs_on_petg_capped_at_40_never_exceeds_40_percent() {
    let rec = run_tune(
        Goal::Balanced,
        PETG,
        json!({"overhangSlowdown": false, "outerWallSpeed": 200, "partFan": 40}),
        Some(40.0),
        None,
        None,
        past_with(&[(Outcome::PoorOverhangs, 3)]),
    );
    assert_eq!(on(&rec, SettingKey::OverhangSlowdown), Some(true));
    assert_eq!(num(&rec, SettingKey::OuterWallSpeed), Some(60.0));
    // Never raises PartFan above active profile cap (40%).
    assert!(num(&rec, SettingKey::PartFan).is_none_or(|f| f <= 40.0));
    assert!(
        rec.adjusted.iter().any(|m| m.contains("40%")),
        "{:?}",
        rec.adjusted
    );
}

#[test]
fn poor_overhangs_on_pla_raises_fan_within_profile_cap_and_skips_fan_on_abs() {
    let pla = run_tune(
        Goal::Balanced,
        PLA,
        json!({"overhangSlowdown": false, "outerWallSpeed": 200, "partFan": 50}),
        None,
        None,
        None,
        past_with(&[(Outcome::PoorOverhangs, 1)]),
    );
    assert_eq!(on(&pla, SettingKey::OverhangSlowdown), Some(true));
    assert_eq!(num(&pla, SettingKey::OuterWallSpeed), Some(100.0));
    assert_eq!(num(&pla, SettingKey::PartFan), Some(60.0));

    let abs = run_tune(
        Goal::Balanced,
        ABS,
        json!({"overhangSlowdown": false, "outerWallSpeed": 200, "partFan": 20}),
        None,
        None,
        None,
        past_with(&[(Outcome::PoorOverhangs, 2)]),
    );
    assert_eq!(on(&abs, SettingKey::OverhangSlowdown), Some(true));
    assert!(num(&abs, SettingKey::PartFan).is_none_or(|f| f <= 30.0));
    assert!(
        abs.adjusted
            .iter()
            .any(|m| m.contains("warping-prone material")),
        "{:?}",
        abs.adjusted
    );
}

#[test]
fn layer_shift_caps_wall_speeds_and_enables_0_4mm_zhop() {
    let rec = run_tune(
        Goal::Balanced,
        PLA,
        json!({"outerWallSpeed": 250, "innerWallSpeed": 300, "zHop": 0.0}),
        None,
        None,
        None,
        past_with(&[(Outcome::LayerShift, 2)]),
    );
    assert_eq!(num(&rec, SettingKey::OuterWallSpeed), Some(90.0));
    assert_eq!(num(&rec, SettingKey::InnerWallSpeed), Some(120.0));
    assert_eq!(num(&rec, SettingKey::ZHop), Some(0.4));
}

#[test]
fn spaghetti_adds_brim_on_normal_part_and_never_on_print_in_place() {
    let normal = run_tune(
        Goal::Balanced,
        PLA,
        json!({"brimType": "none", "brimWidth": 0}),
        None,
        None,
        Some(&cube()),
        past_with(&[(Outcome::Spaghetti, 1)]),
    );
    assert_eq!(choice(&normal, SettingKey::BrimType), Some("outer"));
    assert_eq!(num(&normal, SettingKey::BrimWidth), Some(5.0));

    let mut pip = cube();
    pip.joints.print_in_place = true;
    pip.joints.tightest_gap_mm = Some(0.35);
    let skipped = run_tune(
        Goal::Balanced,
        PLA,
        json!({"brimType": "none", "brimWidth": 0}),
        None,
        None,
        Some(&pip),
        past_with(&[(Outcome::Spaghetti, 2)]),
    );
    assert_ne!(choice(&skipped, SettingKey::BrimType), Some("outer"));
    assert_ne!(choice(&skipped, SettingKey::BrimType), Some("ears"));
    assert!(
        skipped
            .learned_notes
            .iter()
            .any(|m| m.contains("print-in-place")),
        "{:?}",
        skipped.learned_notes
    );
    assert!(
        skipped
            .adjusted
            .iter()
            .any(|m| m.contains("print-in-place")),
        "{:?}",
        skipped.adjusted
    );

    let mut vision_past = past_with(&[(Outcome::Spaghetti, 1)]);
    vision_past.vision_outcomes.insert(Outcome::Spaghetti);
    let line = notes(std::iter::once(&vision_past));
    assert_eq!(
        line,
        vec!["Test Spool had spaghetti (detected by Vision Guard) on a recent print, so this tune allows for it."]
    );
}

#[test]
fn learned_feedback_never_writes_xy_comp_pressure_advance_or_overwrites_pinned_user_settings() {
    let registry = ProfileRegistry::bundled().unwrap();
    let mut session = Session::new(&registry, K2);
    session
        .select(
            &registry,
            Selection {
                machine: K2.into(),
                printer: Some("Shop".into()),
                process: "0.20mm Standard @Creality K2 Plus 0.4 nozzle".into(),
                filaments: vec![SessionFilament {
                    name: PLA.into(),
                    pressure_advance: None,
                    ..SessionFilament::default()
                }],
                ..Selection::default()
            },
        )
        .unwrap();

    // User pins OuterWallSpeed and PartFan.
    session
        .edit(
            &registry,
            [
                (SettingKey::OuterWallSpeed, Some(150.0.into())),
                (SettingKey::PartFan, Some(55.0.into())),
            ]
            .into_iter()
            .collect(),
        )
        .unwrap();

    // Seed ledger with all failure outcomes on Shop + PLA.
    let mut ledger = crate::print_ledger::Ledger::default();
    let now = 1_760_000_000_000u64;
    ledger.spools.push(crate::print_ledger::Spool {
        id: "s1".into(),
        name: "Test PLA".into(),
        material: "PLA".into(),
        color: "#ff0000".into(),
        grams: 500.0,
        printer: "Shop".into(),
        since: 1,
        placed: 1,
        ..crate::print_ledger::Spool::default()
    });
    for (idx, outcome) in [
        Outcome::FusedJoints,
        Outcome::PoorOverhangs,
        Outcome::LayerShift,
        Outcome::Spaghetti,
        Outcome::UnderExtrusion,
        Outcome::OverExtrusion,
        Outcome::Stringing,
    ]
    .iter()
    .enumerate()
    {
        ledger.rated.push(crate::print_ledger::Rated {
            rating: crate::print_ledger::Rating {
                outcome: *outcome,
                at_ms: now + idx as u64,
                source: crate::print_ledger::RatingSource::Vision,
            },
            printer: Some("Shop".into()),
            filaments: vec![crate::print_ledger::RatedFilament {
                spool: Some("s1".into()),
                material: "PLA".into(),
                color: "#ff0000".into(),
            }],
        });
    }

    session.remember(&registry, &ledger);
    session.set_engine_target(EngineTarget::pinned(EngineId::OrcaSlicer));
    let reply = session.tune(&registry, TuneRequest::default()).unwrap();
    let state = session.state(&registry).unwrap();
    let find = |k: SettingKey| state.settings.iter().find(|s| s.key == k).unwrap();

    // Pinned user settings stay untouched and appear in kept_user when AI suggests otherwise.
    assert_eq!(find(SettingKey::OuterWallSpeed).source, Source::User);
    assert_eq!(find(SettingKey::OuterWallSpeed).value, Some(150.0.into()));
    assert!(reply
        .kept_user
        .iter()
        .any(|k| k.key == SettingKey::OuterWallSpeed));
    assert_eq!(find(SettingKey::PartFan).source, Source::User);
    assert_eq!(find(SettingKey::PartFan).value, Some(55.0.into()));

    // Hard bans: XY compensation never written, pressure advance never written, calibration stays preset/on.
    assert_ne!(find(SettingKey::XyContour).source, Source::Ai);
    assert_ne!(find(SettingKey::XyHole).source, Source::Ai);
    assert_eq!(state.selection.filaments[0].pressure_advance, None);
    assert_eq!(find(SettingKey::Calibration).value, Some(true.into()));

    // Vision Guard tag surfaces in learned notes.
    assert!(
        reply
            .learned
            .iter()
            .any(|n| n.contains("detected by Vision Guard")),
        "{:?}",
        reply.learned
    );
}
