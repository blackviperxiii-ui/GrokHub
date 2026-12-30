use serde_json::json;

use super::super::model_analysis::{
    Bridges, FlatUndersides, Joints, MeshIssues, ModelAnalysis, Overhangs, Stance, Thin,
};
use super::super::profiles::{Overrides, ProfileRegistry, SettingKey, Tuning};
use super::super::safety::{FilamentFacts, Job};
use super::{recommend, Goal, Picks};
use crate::print_ledger::PastPrints;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";
const PETG: &str = "Generic PETG @K2 Plus-all";

fn tune(
    goal: Goal,
    filament: &str,
    machine: &str,
    preset: serde_json::Value,
    shape: Option<&ModelAnalysis>,
) -> Picks {
    let registry = ProfileRegistry::bundled().unwrap();
    let mut profiles = registry.resolve(machine, None, &[filament]).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    let preset: Overrides = serde_json::from_value(preset).unwrap();
    profiles.override_settings(&preset).unwrap();
    recommend(
        goal,
        &Job {
            preset: &profiles,
            profiles: &profiles,
            filaments: &[FilamentFacts {
                past: PastPrints::default(),
                ..FilamentFacts::default()
            }],
            capabilities: &registry.capabilities(machine).unwrap(),
            analysis: shape,
        },
    )
}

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

fn number(picks: &Picks, key: SettingKey) -> Option<f64> {
    picks.get(&key).and_then(|pick| pick.value.number())
}

fn choice(picks: &Picks, key: SettingKey) -> Option<&str> {
    picks.get(&key).and_then(|pick| pick.value.choice())
}

fn on(picks: &Picks, key: SettingKey) -> Option<bool> {
    picks.get(&key).map(|pick| pick.value.is_on())
}

#[test]
fn thin_pins_slow_the_outer_wall() {
    let mut shape = cube();
    shape.thin.thinnest_pin_mm = Some(1.0);
    let picks = tune(
        Goal::Balanced,
        PLA,
        K2,
        json!({"outerWallSpeed": 200, "overhangSlowdown": false}),
        Some(&shape),
    );
    assert_eq!(number(&picks, SettingKey::OuterWallSpeed), Some(40.0));
    assert_eq!(on(&picks, SettingKey::OverhangSlowdown), Some(true));
}

#[test]
fn long_bridges_enable_overhang_slowdown_and_bridge_fan() {
    let mut shape = cube();
    shape.bridges = Bridges {
        count: 1,
        longest_mm: 25.0,
    };
    let picks = tune(
        Goal::Balanced,
        PLA,
        K2,
        json!({"overhangSlowdown": false, "bridgeFan": 20, "bridgeSpeed": 50}),
        Some(&shape),
    );
    assert_eq!(on(&picks, SettingKey::OverhangSlowdown), Some(true));
    assert!(number(&picks, SettingKey::BridgeFan).is_some_and(|f| f >= 80.0));
    assert!(number(&picks, SettingKey::BridgeSpeed).is_some_and(|s| (1.0..=25.0).contains(&s)));
}

#[test]
fn print_in_place_caps_layer_height_under_speed() {
    let mut shape = cube();
    shape.joints.print_in_place = true;
    shape.joints.tightest_gap_mm = Some(0.35);
    let picks = tune(
        Goal::Speed,
        PLA,
        K2,
        json!({"layerHeight": 0.08, "walls": 2, "wallOrder": "outerInner"}),
        Some(&shape),
    );
    // 50% of 0.4 mm nozzle even under Goal::Speed.
    assert_eq!(number(&picks, SettingKey::LayerHeight), Some(0.2));
}

#[test]
fn print_in_place_with_three_walls_uses_inner_outer_inner() {
    let mut shape = cube();
    shape.joints.print_in_place = true;
    shape.joints.tightest_gap_mm = Some(0.35);
    let picks = tune(
        Goal::Balanced,
        PLA,
        K2,
        json!({"walls": 3, "wallOrder": "outerInner"}),
        Some(&shape),
    );
    assert_eq!(choice(&picks, SettingKey::WallOrder), Some("innerOuterInner"));
}

#[test]
fn print_in_place_with_two_walls_uses_precise_outer() {
    let mut shape = cube();
    shape.joints.print_in_place = true;
    shape.joints.tightest_gap_mm = Some(0.35);
    let picks = tune(
        Goal::Balanced,
        PLA,
        K2,
        json!({"walls": 2, "wallOrder": "outerInner", "preciseOuterWall": false}),
        Some(&shape),
    );
    assert_eq!(choice(&picks, SettingKey::WallOrder), Some("innerOuter"));
    assert_eq!(on(&picks, SettingKey::PreciseOuterWall), Some(true));
    assert!(!picks.contains_key(&SettingKey::XyContour));
    assert!(!picks.contains_key(&SettingKey::XyHole));
}

#[test]
fn print_in_place_reuses_measured_xy_compensation() {
    let mut shape = cube();
    shape.joints.print_in_place = true;
    shape.joints.tightest_gap_mm = Some(0.35);
    let picks = tune(
        Goal::Balanced,
        PLA,
        K2,
        json!({"walls": 3, "xyContour": -0.05, "xyHole": 0.02, "wallOrder": "outerInner"}),
        Some(&shape),
    );
    // When set() matches the preset the pick is cleared; the measured value still stands.
    let registry = ProfileRegistry::bundled().unwrap();
    let mut profiles = registry.resolve(K2, None, &[PLA]).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    let preset: Overrides = serde_json::from_value(json!({
        "walls": 3, "xyContour": -0.05, "xyHole": 0.02, "wallOrder": "outerInner"
    }))
    .unwrap();
    profiles.override_settings(&preset).unwrap();
    let contour = number(&picks, SettingKey::XyContour)
        .or_else(|| profiles.setting(SettingKey::XyContour).and_then(|v| v.number()));
    let hole = number(&picks, SettingKey::XyHole)
        .or_else(|| profiles.setting(SettingKey::XyHole).and_then(|v| v.number()));
    assert_eq!(contour, Some(-0.05));
    assert_eq!(hole, Some(0.02));
    // And Auto-Tune must not invent compensation when the preset is zero.
    let blank = tune(
        Goal::Balanced,
        PLA,
        K2,
        json!({"walls": 3, "xyContour": 0.0, "xyHole": 0.0, "wallOrder": "outerInner"}),
        Some(&shape),
    );
    assert!(!blank.contains_key(&SettingKey::XyContour));
    assert!(!blank.contains_key(&SettingKey::XyHole));
}

#[test]
fn print_in_place_gap_under_0_30_warns() {
    let mut shape = cube();
    shape.joints.print_in_place = true;
    shape.joints.tightest_gap_mm = Some(0.29);
    let registry = ProfileRegistry::bundled().unwrap();
    let mut profiles = registry.resolve(K2, None, &[PLA]).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    let rec = super::recommend_with_notes(
        Goal::Balanced,
        &Job {
            preset: &profiles,
            profiles: &profiles,
            filaments: &[FilamentFacts::default()],
            capabilities: &registry.capabilities(K2).unwrap(),
            analysis: Some(&shape),
        },
    );
    assert!(
        rec.adjusted
            .iter()
            .any(|n| n.contains("0.29") && n.contains("0.30")),
        "{:?}",
        rec.adjusted
    );
    shape.joints.tightest_gap_mm = Some(0.30);
    let ok = super::recommend_with_notes(
        Goal::Balanced,
        &Job {
            preset: &profiles,
            profiles: &profiles,
            filaments: &[FilamentFacts::default()],
            capabilities: &registry.capabilities(K2).unwrap(),
            analysis: Some(&shape),
        },
    );
    assert!(!ok.adjusted.iter().any(|n| n.contains("0.30 mm (under")));
}

#[test]
fn petg_enables_wipe_and_caps_fan() {
    let picks = tune(
        Goal::Balanced,
        PETG,
        K2,
        json!({"wipe": false, "partFan": 100}),
        None,
    );
    assert_eq!(on(&picks, SettingKey::Wipe), Some(true));
    assert!(number(&picks, SettingKey::PartFan).is_some_and(|f| f <= 90.0));
}

#[test]
fn layer_height_caps_for_common_nozzles() {
    for (machine, nozzle, cap) in [
        ("Creality K2 Plus 0.2 nozzle", 0.2, 0.14),
        ("Creality K2 Plus 0.4 nozzle", 0.4, 0.28),
        ("Creality K2 Plus 0.6 nozzle", 0.6, 0.42),
    ] {
        let Ok(_) = ProfileRegistry::bundled().unwrap().capabilities(machine) else {
            continue;
        };
        let picks = tune(
            Goal::Speed,
            PLA,
            machine,
            json!({"layerHeight": 0.08}),
            None,
        );
        let height = number(&picks, SettingKey::LayerHeight).unwrap_or(cap);
        assert!(
            height <= cap + 1e-9,
            "{machine}: layer {height} should be ≤ {cap} (70% of {nozzle})"
        );
    }
}

#[test]
fn abrasive_name_raises_walls() {
    let registry = ProfileRegistry::bundled().unwrap();
    let cf = registry
        .compatible_filaments(K2)
        .find(|f| f.to_ascii_uppercase().contains("CF"));
    let Some(cf) = cf else {
        return;
    };
    let picks = tune(Goal::Speed, cf, K2, json!({"walls": 2}), None);
    assert_eq!(number(&picks, SettingKey::Walls), Some(3.0));
}
