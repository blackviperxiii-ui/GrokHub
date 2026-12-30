use std::collections::BTreeMap;

use serde_json::json;

use super::super::model_analysis::{Joints, ModelAnalysis, Stance};
use super::super::profiles::{Overrides, ProfileRegistry, ResolvedProfiles, Tuning};
use super::super::recommend::{recommend, Goal, Picks};
use super::super::safety::{correct_presets, FilamentFacts, Job};
use super::*;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const ENDER: &str = "Creality Ender-3 V2 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";
const PETG: &str = "Generic PETG @K2 Plus-all";
const ABS: &str = "Hyper ABS @K2 Plus-all";

/// A printer's presets with `chosen` over them. No filament takes its first.
fn presets(machine: &str, filament: Option<&str>, chosen: serde_json::Value) -> ResolvedProfiles {
    let registry = ProfileRegistry::bundled().unwrap();
    let names: Vec<&str> = filament.into_iter().collect();
    let mut profiles = registry.resolve(machine, None, &names).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    correct_presets(&mut profiles);
    let chosen: Overrides = serde_json::from_value(chosen).unwrap();
    profiles.override_settings(&chosen).unwrap();
    profiles
}

/// A spool named Stardust whose recent prints went like `seen`.
fn past(seen: &[(Outcome, usize)]) -> PastPrints {
    PastPrints {
        filament: "Stardust".into(),
        seen: seen.iter().copied().collect(),
        warped_here: seen
            .iter()
            .find(|(outcome, _)| *outcome == Outcome::Warping)
            .map_or(0, |(_, times)| *times),
        ..PastPrints::default()
    }
}

/// A 40 mm cube that needs nothing.
fn cube() -> ModelAnalysis {
    ModelAnalysis {
        size_mm: [40.0; 3],
        fits_bed: Some(true),
        triangles: 12,
        bodies: 1,
        filaments: 1,
        overhangs: Default::default(),
        flat_undersides: Default::default(),
        bridges: Default::default(),
        stance: Stance {
            contact_area_mm2: 1600.0,
            smallest_contact_mm2: 1600.0,
            base_width_mm: 40.0,
            height_mm: 40.0,
            height_to_base: 1.0,
            longest_side_mm: 56.57,
        },
        thin: Default::default(),
        joints: Joints::default(),
        sloped_top_area_mm2: 0.0,
    }
}

/// A hinge that prints in one piece, its halves `gap` mm apart on the bed.
fn hinge(gap: f64) -> ModelAnalysis {
    ModelAnalysis {
        bodies: 2,
        joints: Joints {
            print_in_place: true,
            tightest_gap_mm: Some(gap),
            bed_islands: 2,
            smallest_layer1_gap_mm: Some(gap),
            articulated: true,
        },
        ..cube()
    }
}

/// Two bodies joined above the bed, where no first-layer gap was measured.
fn joined() -> ModelAnalysis {
    ModelAnalysis {
        bodies: 2,
        joints: Joints {
            print_in_place: true,
            tightest_gap_mm: Some(0.3),
            ..Joints::default()
        },
        ..cube()
    }
}

/// What a tune picks for one filament with this past, as JSON values by name.
fn tuned(
    goal: Goal,
    profiles: &ResolvedProfiles,
    past: &PastPrints,
    shape: Option<&ModelAnalysis>,
) -> BTreeMap<String, serde_json::Value> {
    let registry = ProfileRegistry::bundled().unwrap();
    let facts = [FilamentFacts {
        past: past.clone(),
        ..FilamentFacts::default()
    }];
    let job = Job {
        preset: profiles,
        profiles,
        filaments: &facts,
        capabilities: &registry.capabilities(K2).unwrap(),
        analysis: shape,
    };
    let picks: Picks = recommend(goal, &job);
    picks
        .into_iter()
        .map(|(key, pick)| (key.name(), json!(pick.value)))
        .collect()
}

/// What past prints add to a balanced tune of a model.
fn learned(
    profiles: &ResolvedProfiles,
    seen: &[(Outcome, usize)],
    shape: Option<&ModelAnalysis>,
) -> BTreeMap<String, serde_json::Value> {
    let clean = tuned(Goal::Balanced, profiles, &PastPrints::default(), shape);
    let mut with = tuned(Goal::Balanced, profiles, &past(seen), shape);
    with.retain(|key, value| clean.get(key) != Some(value));
    with
}

fn picks(pairs: serde_json::Value) -> BTreeMap<String, serde_json::Value> {
    serde_json::from_value(pairs).unwrap()
}

#[test]
fn fused_joints_pull_the_first_layer_in_a_step_at_a_time_and_never_past_the_most() {
    let pla = presets(K2, Some(PLA), json!({}));
    assert_eq!(pla.setting(K::ElephantFoot), Some(0.15.into()));
    let fused = |gap, times| learned(&pla, &[(Outcome::FusedJoints, times)], Some(&hinge(gap)));
    assert_eq!(fused(0.5, 1), picks(json!({"elephantFoot": 0.2})));
    assert_eq!(fused(0.5, 2), picks(json!({"elephantFoot": 0.25})));
    assert_eq!(fused(0.5, 3), picks(json!({"elephantFoot": 0.3})));
    // More of it takes no more steps.
    assert_eq!(fused(0.5, 9), picks(json!({"elephantFoot": 0.3})));
    // Gaps under 0.4 mm start from 0.2 mm, so the steps go on from there.
    let tight = tuned(
        Goal::Balanced,
        &pla,
        &PastPrints::default(),
        Some(&hinge(0.3)),
    );
    assert_eq!(tight["elephantFoot"], json!(0.2));
    assert_eq!(fused(0.3, 1), picks(json!({"elephantFoot": 0.25})));
    assert_eq!(fused(0.3, 2), picks(json!({"elephantFoot": 0.3})));
    assert_eq!(fused(0.3, 3), picks(json!({"elephantFoot": 0.3})));

    // 0.28 mm has 0.02 mm left to the most, and above it nothing moves.
    let near = presets(K2, Some(PLA), json!({"elephantFoot": 0.28}));
    assert_eq!(
        learned(&near, &[(Outcome::FusedJoints, 1)], Some(&hinge(0.3))),
        picks(json!({"elephantFoot": 0.3}))
    );
    let over = presets(K2, Some(PLA), json!({"elephantFoot": 0.4}));
    assert_eq!(
        learned(&over, &[(Outcome::FusedJoints, 3)], Some(&hinge(0.3))),
        picks(json!({}))
    );

    // A model with no joints has none to fuse.
    assert_eq!(
        learned(&pla, &[(Outcome::FusedJoints, 3)], Some(&cube())),
        picks(json!({}))
    );
    assert_eq!(
        learned(&pla, &[(Outcome::FusedJoints, 3)], None),
        picks(json!({}))
    );
}

#[test]
fn a_model_that_prints_in_place_never_gets_a_brim_from_what_was_learned() {
    let every = [
        (Outcome::Adhesion, 3),
        (Outcome::Warping, 3),
        (Outcome::Spaghetti, 3),
        (Outcome::FusedJoints, 1),
        (Outcome::PoorOverhangs, 1),
        (Outcome::LayerShift, 1),
    ];
    let pla = presets(K2, Some(PLA), json!({}));
    assert_eq!(pla.setting(K::BrimType), Some("none".into()));
    for shape in [hinge(0.3), hinge(0.5), joined()] {
        let on_joints = learned(&pla, &every, Some(&shape));
        assert_eq!(on_joints.get("brimType"), None, "{:?}", shape.joints);
        assert_eq!(on_joints.get("brimWidth"), None, "{:?}", shape.joints);
    }
    // The same past puts one on a cube.
    let on_cube = learned(&pla, &every, Some(&cube()));
    assert_eq!(on_cube["brimType"], json!("outer"));
    assert_eq!(on_cube["brimWidth"], json!(8.0));

    // A brim the preset had stays off moving parts, whatever went wrong.
    let brimmed = presets(K2, Some(PLA), json!({"brimType": "outer"}));
    for seen in [&every[..], &[(Outcome::Adhesion, 3)]] {
        let whole = tuned(Goal::Balanced, &brimmed, &past(seen), Some(&hinge(0.3)));
        assert_eq!(whole["brimType"], json!("none"), "{seen:?}");
        assert_eq!(whole.get("brimWidth"), None, "{seen:?}");
    }
    // Where no first-layer gap was measured, it comes off once joints fused.
    for seen in [&every[..], &[(Outcome::FusedJoints, 1)]] {
        let picked = learned(&brimmed, seen, Some(&joined()));
        assert_eq!(picked["brimType"], json!("none"), "{seen:?}");
        assert_eq!(picked.get("brimWidth"), None, "{seen:?}");
    }
    // Other trouble leaves that brim alone.
    assert_eq!(
        learned(&brimmed, &[(Outcome::Spaghetti, 2)], Some(&joined())),
        picks(json!({}))
    );
}

#[test]
fn rough_overhangs_slow_the_outer_wall_and_cool_only_what_takes_cooling() {
    let pla = presets(K2, Some(PLA), json!({}));
    assert_eq!(pla.setting(K::OuterWallSpeed), Some(200.0.into()));
    // This preset slows overhangs and runs the fan flat out already.
    assert_eq!(pla.setting(K::OverhangSlowdown), Some(true.into()));
    assert_eq!(pla.setting(K::PartFan), Some(100.0.into()));
    let rough = |profiles, times| learned(profiles, &[(Outcome::PoorOverhangs, times)], None);
    assert_eq!(rough(&pla, 1), picks(json!({"outerWallSpeed": 100.0})));
    assert_eq!(rough(&pla, 2), picks(json!({"outerWallSpeed": 80.0})));
    assert_eq!(rough(&pla, 3), picks(json!({"outerWallSpeed": 60.0})));
    assert_eq!(rough(&pla, 7), picks(json!({"outerWallSpeed": 60.0})));

    // A fan that was turned down goes up 10 points a step, to 100 at most.
    let quiet = presets(
        K2,
        Some(PETG),
        json!({"partFan": 40, "overhangSlowdown": false}),
    );
    assert_eq!(
        rough(&quiet, 2),
        picks(json!({"overhangSlowdown": true, "partFan": 60.0, "outerWallSpeed": 80.0}))
    );
    let loud = presets(K2, Some(PETG), json!({"partFan": 85}));
    assert_eq!(rough(&loud, 3)["partFan"], json!(100.0));

    // ABS splits when it cools fast, so its fan stays as low as the tune of a
    // measured model puts it.
    let abs = presets(K2, Some(ABS), json!({}));
    assert_eq!(abs.setting(K::PartFan), Some(60.0.into()));
    assert_eq!(rough(&abs, 3), picks(json!({"outerWallSpeed": 60.0})));
    let rough_abs = past(&[(Outcome::PoorOverhangs, 3)]);
    let on_cube = tuned(Goal::Balanced, &abs, &rough_abs, Some(&cube()));
    assert_eq!(on_cube["partFan"], json!(30.0));

    // A printer already slower than the cap keeps its speed.
    let ender = presets(ENDER, None, json!({}));
    assert_eq!(ender.setting(K::OuterWallSpeed), Some(25.0.into()));
    assert_eq!(rough(&ender, 3), picks(json!({"overhangSlowdown": true})));
}

#[test]
fn a_layer_shift_slows_the_walls_and_lifts_the_nozzle() {
    let pla = presets(K2, Some(PLA), json!({}));
    assert_eq!(pla.setting(K::InnerWallSpeed), Some(300.0.into()));
    assert_eq!(pla.setting(K::ZHop), None);
    let shifted = |profiles, times| learned(profiles, &[(Outcome::LayerShift, times)], None);
    assert_eq!(
        shifted(&pla, 1),
        picks(json!({"outerWallSpeed": 120.0, "innerWallSpeed": 160.0, "zHop": 0.4}))
    );
    assert_eq!(
        shifted(&pla, 2),
        picks(json!({"outerWallSpeed": 90.0, "innerWallSpeed": 120.0, "zHop": 0.4}))
    );
    assert_eq!(
        shifted(&pla, 3),
        picks(json!({"outerWallSpeed": 60.0, "innerWallSpeed": 80.0, "zHop": 0.4}))
    );
    assert_eq!(shifted(&pla, 8), shifted(&pla, 3));

    // A higher hop stays, and so does a printer slower than the caps.
    let hopping = presets(K2, Some(PLA), json!({"zHop": 0.8}));
    assert_eq!(shifted(&hopping, 1).get("zHop"), None);
    let ender = presets(ENDER, None, json!({}));
    assert_eq!(shifted(&ender, 3), picks(json!({"zHop": 0.4})));

    // The cap never speeds up a wall another pick slowed further.
    let fine = tuned(
        Goal::Quality,
        &pla,
        &past(&[(Outcome::LayerShift, 1)]),
        None,
    );
    assert_eq!(fine["outerWallSpeed"], json!(80.0));
    assert_eq!(fine["innerWallSpeed"], json!(160.0));
}

#[test]
fn spaghetti_gets_a_brim_and_warping_a_wider_one_where_it_happened() {
    let pla = presets(K2, Some(PLA), json!({}));
    assert_eq!(pla.setting(K::BrimWidth), Some(5.0.into()));
    // The preset's 5 mm is the width a plain brim takes.
    assert_eq!(
        learned(&pla, &[(Outcome::Spaghetti, 1)], Some(&cube())),
        picks(json!({"brimType": "outer"}))
    );
    assert_eq!(
        learned(&pla, &[(Outcome::Warping, 1)], Some(&cube())),
        picks(json!({"brimType": "outer", "brimWidth": 8.0}))
    );

    // Warping on another printer only.
    let elsewhere = PastPrints {
        warped_here: 0,
        ..past(&[(Outcome::Warping, 2)])
    };
    let facts = [FilamentFacts {
        past: elsewhere,
        ..FilamentFacts::default()
    }];
    let registry = ProfileRegistry::bundled().unwrap();
    let job = Job {
        preset: &pla,
        profiles: &pla,
        filaments: &facts,
        capabilities: &registry.capabilities(K2).unwrap(),
        analysis: None,
    };
    let picked = recommend(Goal::Balanced, &job);
    assert_eq!(picked.get(&K::BrimWidth), None);
    let brim = &picked[&K::BrimType];
    assert_eq!(brim.value, "outer".into());
    assert_eq!(
        brim.why,
        "Stardust had warping on 2 recent prints on another printer. A brim holds the corners down."
    );
}

#[test]
fn under_extrusion_lowers_the_flow_a_tenth_a_step() {
    let pla = presets(K2, Some(PLA), json!({}));
    assert_eq!(pla.setting(K::MaxFlow), Some(23.0.into()));
    let starved = |times| learned(&pla, &[(Outcome::UnderExtrusion, times)], None);
    assert_eq!(starved(1), picks(json!({"maxFlow": 20.7})));
    assert_eq!(starved(2), picks(json!({"maxFlow": 18.4})));
    assert_eq!(starved(3), picks(json!({"maxFlow": 16.1})));
    assert_eq!(starved(6), picks(json!({"maxFlow": 16.1})));
    // Nothing here changes how much plastic a move asks for.
    assert_eq!(
        learned(&pla, &[(Outcome::OverExtrusion, 3)], None),
        picks(json!({}))
    );
}

#[test]
fn each_filament_gets_one_line_that_says_what_vision_guard_saw() {
    let texts = |past: &[PastPrints]| -> Vec<(String, bool)> {
        let notes = notes(past.iter());
        notes.into_iter().map(|n| (n.text, n.by_vision)).collect()
    };
    let great = past(&[(Outcome::Great, 4)]);
    assert_eq!(texts(&[great]), []);

    let mut seen = past(&[
        (Outcome::Great, 2),
        (Outcome::Stringing, 2),
        (Outcome::LayerShift, 1),
        (Outcome::Spaghetti, 1),
    ]);
    let by_hand = "Stardust had stringing on 2 recent prints, layer shifts on a recent print and spaghetti on a recent print, so this tune allows for it.";
    // The same filament in two slots says it once.
    assert_eq!(
        texts(&[seen.clone(), seen.clone()]),
        [(by_hand.to_string(), false)]
    );
    seen.by_vision.insert(Outcome::Spaghetti);
    assert_eq!(
        texts(&[seen]),
        [(
            "Stardust had stringing on 2 recent prints, layer shifts on a recent print and spaghetti on a recent print (seen by Vision Guard), so this tune allows for it.".to_string(),
            true
        )]
    );

    // Over-extrusion is on record, and the line doesn't claim a fix.
    assert_eq!(
        texts(&[past(&[(Outcome::OverExtrusion, 2)])]),
        [(
            "Stardust had over-extrusion on 2 recent prints, which no setting here corrects: calibrate its flow.".to_string(),
            false
        )]
    );
    assert_eq!(
        texts(&[past(&[(Outcome::FusedJoints, 1), (Outcome::OverExtrusion, 1)])]),
        [(
            "Stardust had fused joints on a recent print, so this tune allows for it. It also had over-extrusion on a recent print, which no setting here corrects: calibrate its flow.".to_string(),
            false
        )]
    );
}
