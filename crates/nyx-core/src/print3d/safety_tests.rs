use serde_json::json;

use super::super::profiles::{Overrides, ProfileRegistry, Tuning};
use super::*;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";
const PETG: &str = "Generic PETG @K2 Plus-all";
const ABS: &str = "Hyper ABS @K2 Plus-all";
const TPU: &str = "Generic TPU @K2 Plus-all";

fn job(filaments: &[&str], chosen: serde_json::Value) -> ResolvedProfiles {
    let registry = ProfileRegistry::bundled().unwrap();
    let mut profiles = registry.resolve(K2, None, filaments).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    correct_presets(&mut profiles);
    let chosen: Overrides = serde_json::from_value(chosen).unwrap();
    profiles.override_settings(&chosen).unwrap();
    profiles
}

fn check(
    profiles: &ResolvedProfiles,
    filaments: &[FilamentFacts],
    shape: Option<&ModelAnalysis>,
) -> Vec<Finding> {
    let capabilities = ProfileRegistry::bundled()
        .unwrap()
        .capabilities(K2)
        .unwrap();
    let summary = profiles.summary();
    let names: Vec<&str> = summary["filaments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    let preset = job(&names, json!({}));
    Job {
        preset: &preset,
        profiles,
        filaments,
        capabilities: &capabilities,
        analysis: shape,
    }
    .check()
}

/// A 40 mm cube that needs nothing.
fn cube() -> ModelAnalysis {
    use super::super::model_analysis::{Bridges, FlatUndersides, Joints, Overhangs, Stance, Thin};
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
        mesh_issues: Default::default(),
        sloped_top_area_mm2: 0.0,
        per_plate: Vec::new(),
    }
}

/// The only finding, as rule, severity, message and fix.
fn only(found: Vec<Finding>) -> (Rule, Severity, String, Option<Fix>) {
    assert_eq!(found.len(), 1, "{found:?}");
    let f = found.into_iter().next().unwrap();
    (f.rule, f.severity, f.message, f.fix)
}

fn settings(fix: Option<Fix>) -> serde_json::Value {
    json!(fix.unwrap().settings)
}

#[test]
fn tpu_never_feeds_from_the_cfs() {
    let profiles = job(&[TPU], json!({}));
    let in_slot = |slot: &str| FilamentFacts {
        slot: Some(slot.into()),
        ..FilamentFacts::default()
    };
    let (rule, severity, message, fix) = only(check(&profiles, &[in_slot("A2")], None));
    assert_eq!((rule, severity), (Rule::TpuInCfs, Severity::Block));
    assert_eq!(message, "TPU is mapped to CFS slot A2. It is too soft for the CFS and jams there, so it has to feed from the side spool.");
    assert_eq!(fix.unwrap().side_spool, [0]);
    assert_eq!(check(&profiles, &[in_slot(SIDE_SPOOL)], None), []);
    assert_eq!(check(&job(&[PLA], json!({})), &[in_slot("A2")], None), []);
}

#[test]
fn calibration_is_off_for_tpu_and_on_for_the_rest() {
    let calibrates = |p: &ResolvedProfiles| p.setting(SettingKey::Calibration);
    assert_eq!(calibrates(&job(&[PLA], json!({}))), Some(true.into()));
    assert_eq!(calibrates(&job(&[TPU], json!({}))), Some(false.into()));
    let (rule, severity, _, fix) =
        only(check(&job(&[TPU], json!({"calibration": true})), &[], None));
    assert_eq!((rule, severity), (Rule::TpuCalibration, Severity::Block));
    assert_eq!(settings(fix), json!({"calibration": false}));
}

#[test]
fn tpu_flow_stays_at_3() {
    let registry = ProfileRegistry::bundled().unwrap();
    let mut fastest: f64 = 0.0;
    for machine in registry.machines() {
        for name in registry.compatible_filaments(machine) {
            if registry.material(name).is_some_and(is_soft) {
                let process = registry.compatible_processes(machine).next();
                let mut p = registry.resolve(machine, process, &[name]).unwrap();
                correct_presets(&mut p);
                fastest = fastest.max(p.setting(SettingKey::MaxFlow).unwrap().number().unwrap());
            }
        }
    }
    assert_eq!(fastest, 3.0);
    let (rule, severity, message, fix) =
        only(check(&job(&[TPU], json!({"maxFlow": 8})), &[], None));
    assert_eq!((rule, severity), (Rule::TpuFlow, Severity::Block));
    assert_eq!(
        message,
        "A flow of 8 mm³/s is too fast for TPU, which buckles in the extruder above 3 mm³/s."
    );
    assert_eq!(settings(fix), json!({"maxFlow": 3.0}));
}

#[test]
fn pla_and_petg_keep_a_cool_chamber() {
    for (filament, material) in [(PLA, "PLA"), (PETG, "PETG")] {
        assert_eq!(
            check(&job(&[filament], json!({"chamberTemp": 35})), &[], None),
            []
        );
        let (rule, severity, message, fix) = only(check(
            &job(&[filament], json!({"chamberTemp": 50})),
            &[],
            None,
        ));
        assert_eq!((rule, severity), (Rule::ChamberTemp, Severity::Block));
        assert_eq!(message, format!("A 50 °C chamber is too warm for {material}. It goes soft in the extruder and clogs above 35 °C."));
        assert_eq!(settings(fix), json!({"chamberTemp": 35.0}));
    }
    assert_eq!(
        check(&job(&[ABS], json!({"chamberTemp": 50})), &[], None),
        []
    );
}

#[test]
fn temperatures_fit_the_loaded_material() {
    let (rule, severity, message, fix) =
        only(check(&job(&[PLA], json!({"nozzleTemp": 280})), &[], None));
    assert_eq!((rule, severity), (Rule::NozzleTemp, Severity::Block));
    assert_eq!(
        message,
        "A 280 °C nozzle is too hot for PLA, which prints from 180 to 240 °C."
    );
    assert_eq!(settings(fix), json!({"nozzleTemp": null}));
    let (rule, _, message, _) = only(check(&job(&[ABS], json!({"bedTemp": 40})), &[], None));
    assert_eq!(rule, Rule::BedTemp);
    assert_eq!(
        message,
        "A 40 °C bed is too cold for ABS, which prints from 70 to 120 °C."
    );

    let loaded = FilamentFacts {
        slot: Some("A1".into()),
        loaded: Some("PETG".into()),
        ..FilamentFacts::default()
    };
    let found = check(&job(&[PLA], json!({"nozzleTemp": 200})), &[loaded], None);
    let rules: Vec<Rule> = found.iter().map(|f| f.rule).collect();
    assert_eq!(rules, [Rule::MaterialMismatch, Rule::NozzleTemp]);
    assert_eq!(found[0].message, "Filament 1 is set up for PLA, and slot A1 holds PETG. Pick a PETG filament or another slot.");
}

#[test]
fn a_filaments_own_temperature_is_never_too_hot() {
    // This one asks for a hotter bed than PETG usually gets.
    let own = "Generic PETG-GF @K2 Pro-all";
    let registry = ProfileRegistry::bundled().unwrap();
    let machine = "Creality K2 Pro 0.4 nozzle";
    let capabilities = registry.capabilities(machine).unwrap();
    let process = registry.starting_presets(machine).0;
    let mut preset = registry.resolve(machine, process, &[own]).unwrap();
    correct_presets(&mut preset);
    let with = |bed: f64| {
        let mut profiles = preset.clone();
        let hot = [(SettingKey::BedTemp, SettingValue::from(bed))];
        profiles
            .override_settings(&hot.into_iter().collect())
            .unwrap();
        Job {
            preset: &preset,
            profiles: &profiles,
            filaments: &[],
            capabilities: &capabilities,
            analysis: None,
        }
        .check()
    };
    assert_eq!(with(100.0), []);
    let found = with(101.0);
    assert_eq!(
        found[0].message,
        "A 101 °C bed is too hot for PETG-GF, which prints from 50 to 95 °C."
    );
    assert!(refuse(&with(100.0)).is_ok());
    assert_eq!(refuse(&found), Err(found[0].message.clone()));
}

#[test]
fn no_shipped_preset_breaks_a_rule() {
    let registry = ProfileRegistry::bundled().unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for machine in registry.machines() {
        let capabilities = registry.capabilities(machine).unwrap();
        let process = registry.compatible_processes(machine).next();
        for name in registry.compatible_filaments(machine) {
            if !seen.insert(name) {
                continue;
            }
            let mut profiles = registry.resolve(machine, process, &[name]).unwrap();
            correct_presets(&mut profiles);
            let found = Job {
                preset: &profiles,
                profiles: &profiles,
                filaments: &[],
                capabilities: &capabilities,
                analysis: None,
            }
            .check();
            assert_eq!(found, [], "{name}");
        }
    }
    assert!(seen.len() > 500, "{}", seen.len());
}

#[test]
fn dark_filament_does_not_bleed_into_light_infill() {
    let flush = json!({"flushIntoInfill": true});
    let two = job(&[PLA, PLA], flush.clone());
    let color = |c: &str| FilamentFacts {
        color: Some(c.into()),
        ..FilamentFacts::default()
    };
    let (rule, severity, _, fix) = only(check(&two, &[color("#FFFFFF"), color("#101010")], None));
    assert_eq!((rule, severity), (Rule::ColorBleed, Severity::Warn));
    assert_eq!(settings(fix), json!({"flushIntoInfill": false}));
    assert_eq!(check(&two, &[color("#202020"), color("#101010")], None), []);
    let off = job(&[PLA, PLA], json!({"flushIntoInfill": false}));
    assert_eq!(check(&off, &[color("#FFFFFF"), color("#101010")], None), []);
}

#[test]
fn overhangs_ask_for_supports_that_peel_off() {
    let plain = job(&[PLA], json!({}));
    assert_eq!(check(&plain, &[], Some(&cube())), []);
    let mut arm = cube();
    arm.overhangs.steepest_deg = 90.0;
    arm.overhangs.unsupported_area_mm2 = 200.0;
    arm.flat_undersides.area_mm2 = 180.0;
    let (rule, severity, message, fix) = only(check(&plain, &[], Some(&arm)));
    assert_eq!((rule, severity), (Rule::Supports, Severity::Warn));
    assert_eq!(
        message,
        "200 mm² of the model hangs in the air at up to 90°, with nothing under it."
    );
    assert_eq!(
        settings(fix),
        json!({"supports": true, "supportInterfaceLayers": 3.0, "supportInterfaceSpacing": 0.2})
    );
    let supported = job(&[PLA], json!({"supports": true}));
    let (rule, _, _, fix) = only(check(&supported, &[], Some(&arm)));
    assert_eq!(rule, Rule::SupportInterface);
    assert_eq!(
        settings(fix),
        json!({"supportInterfaceLayers": 3.0, "supportInterfaceSpacing": 0.2})
    );
    // Supports inside a joint can't come out.
    arm.joints.print_in_place = true;
    let (rule, _, _, fix) = only(check(&plain, &[], Some(&arm)));
    assert_eq!((rule, fix), (Rule::PrintInPlaceSupports, None));
}

#[test]
fn pip_turns_supports_off_with_a_warning_and_flags_tight_gaps() {
    let mut fidget = cube();
    fidget.bodies = 4;
    fidget.joints.bed_islands = 4;
    fidget.joints.smallest_layer1_gap_mm = Some(0.2);
    fidget.joints.articulated = true;
    let preset = job(
        &[PLA],
        json!({"supports": true, "layerHeight": 0.24}),
    );
    // Effective profiles after the PIP profile cleared supports.
    let mut profiles = preset.clone();
    profiles.apply_pip_profile(
        false,
        false,
        crate::print3d::profiles::EngineTarget::pinned(crate::print3d::engines::EngineId::CrealityPrint),
    );
    let capabilities = ProfileRegistry::bundled()
        .unwrap()
        .capabilities(K2)
        .unwrap();
    let found = Job {
        preset: &preset,
        profiles: &profiles,
        filaments: &[],
        capabilities: &capabilities,
        analysis: Some(&fidget),
    }
    .check();
    assert!(
        found.iter().any(|f| f.rule == Rule::PipSupports),
        "{found:?}"
    );
    assert!(
        found.iter().any(|f| {
            f.rule == Rule::PipTightGap && f.message.contains("0.2 mm")
        }),
        "{found:?}"
    );
    assert_eq!(profiles.raw_process_str("enable_support"), Some("0"));
}

#[test]
fn parts_that_come_loose_get_a_brim() {
    let mut tall = cube();
    tall.stance.base_width_mm = 8.0;
    tall.stance.height_to_base = 5.0;
    let plain = job(&[PLA], json!({}));
    let (rule, severity, _, fix) = only(check(&plain, &[], Some(&tall)));
    assert_eq!((rule, severity), (Rule::BedGrip, Severity::Warn));
    assert_eq!(settings(fix), json!({"brimType": "outer"}));
    let mut small = cube();
    small.stance.smallest_contact_mm2 = 60.0;
    assert_eq!(only(check(&plain, &[], Some(&small))).0, Rule::BedGrip);
    assert_eq!(
        check(&job(&[PLA], json!({"brimType": "ears"})), &[], Some(&tall)),
        []
    );

    let mut wide = cube();
    wide.stance.longest_side_mm = 200.0;
    assert_eq!(check(&plain, &[], Some(&wide)), []);
    let (rule, _, _, fix) = only(check(&job(&[ABS], json!({})), &[], Some(&wide)));
    assert_eq!(rule, Rule::WarpingCorners);
    assert_eq!(settings(fix), json!({"brimType": "ears"}));

    let mut huge = cube();
    huge.size_mm = [400.0, 40.0, 40.0];
    huge.fits_bed = Some(false);
    huge.fits_bed_rotated = Some(true);
    let (rule, severity, message, _) = only(check(&plain, &[], Some(&huge)));
    assert_eq!((rule, severity), (Rule::TooBig, Severity::Warn));
    assert!(message.contains("Rotate to fit"), "{message}");

    // Cannot fit even rotated (400 x 200 on 350 x 350 -> diag 424 > 350).
    let mut impossible = cube();
    impossible.size_mm = [400.0, 200.0, 40.0];
    impossible.fits_bed = Some(false);
    impossible.fits_bed_rotated = Some(false);
    let (rule, severity, _, _) = only(check(&plain, &[], Some(&impossible)));
    assert_eq!((rule, severity), (Rule::TooBig, Severity::Block));

    // Too tall never fits rotated either.
    let mut too_tall = cube();
    too_tall.size_mm = [40.0, 40.0, 400.0];
    too_tall.fits_bed = Some(false);
    too_tall.fits_bed_rotated = Some(false);
    let (rule, severity, _, _) = only(check(&plain, &[], Some(&too_tall)));
    assert_eq!((rule, severity), (Rule::TooBig, Severity::Block));
}

#[test]
fn branded_families_and_soft_filaments_match_tokens() {
    assert_eq!(family_name("Hyper PLA"), Some("PLA"));
    assert_eq!(family_name("Generic PETG"), Some("PETG"));
    assert_eq!(family_name("Bambu PLA Basic"), Some("PLA"));
    assert_eq!(family_name("Polymaker ABS"), Some("ABS"));
    assert_eq!(family_name("Polymaker Nylon PA12"), Some("PA"));
    assert_eq!(family_name("Nylon"), Some("PA"));
    assert_eq!(family_name("PCTG-CF"), Some("PCTG"));
    assert_eq!(family_name("PET-CF"), Some("PET"));
    assert_eq!(family_name("PPS-CF"), Some("PPS"));
    assert_eq!(family_name("PP-GF"), Some("PP"));
    assert_eq!(family_name("PLA"), Some("PLA"));

    assert!(is_soft("NinjaFlex TPE 85A"));
    assert!(is_soft("TPU 95A"));
    assert!(is_soft("Generic TPE"));
    assert!(is_soft("PolyFlex 90A"));
    assert!(is_soft("70A"));
    assert!(is_soft("98A"));
    assert!(!is_soft("PLA"));
    assert!(!is_soft("PETG"));
    assert!(!is_soft("ABS"));
}

#[test]
fn auto_brim_still_triggers_bed_grip_and_warping_corners() {
    let mut tall = cube();
    tall.stance.base_width_mm = 8.0;
    tall.stance.height_to_base = 5.0;
    let auto_pla = job(&[PLA], json!({"brimType": "auto"}));
    assert_eq!(only(check(&auto_pla, &[], Some(&tall))).0, Rule::BedGrip);

    let mut wide = cube();
    wide.stance.longest_side_mm = 200.0;
    let auto_abs = job(&[ABS], json!({"brimType": "auto"}));
    assert_eq!(
        only(check(&auto_abs, &[], Some(&wide))).0,
        Rule::WarpingCorners
    );
}

#[test]
fn supports_fix_clears_adaptive_layers_when_trees_are_active() {
    let mut arm = cube();
    arm.overhangs.steepest_deg = 70.0;
    arm.overhangs.unsupported_area_mm2 = 200.0;
    let varied_tree = job(
        &[PLA],
        json!({"adaptiveLayers": true, "supports": false, "supportStyle": "tree"}),
    );
    let (rule, _, _, fix) = only(check(&varied_tree, &[], Some(&arm)));
    assert_eq!(rule, Rule::Supports);
    let fix = fix.unwrap();
    assert_eq!(
        fix.settings.get(&SettingKey::AdaptiveLayers),
        Some(&Some(false.into()))
    );
    let mut fixed = varied_tree.clone();
    let applied: Overrides = fix
        .settings
        .into_iter()
        .filter_map(|(k, v)| Some((k, v?)))
        .collect();
    fixed.override_settings(&applied).unwrap();
    assert!(!check(&fixed, &[], Some(&arm))
        .iter()
        .any(|f| f.rule == Rule::TreesUnderVariedLayers));
}

fn articulated(gap: f64) -> ModelAnalysis {
    let mut shape = cube();
    shape.bodies = 4;
    shape.stance.contact_area_mm2 = 800.0;
    shape.stance.smallest_contact_mm2 = 16.0;
    shape.stance.height_mm = 40.0;
    shape.stance.height_to_base = 10.0;
    shape.stance.base_width_mm = 4.0;
    shape.joints.bed_islands = 4;
    shape.joints.smallest_layer1_gap_mm = Some(gap);
    shape.joints.articulated = true;
    shape.joints.print_in_place = gap < 0.6;
    if shape.joints.print_in_place {
        shape.joints.tightest_gap_mm = Some(gap);
    }
    shape
}

#[test]
fn articulated_parts_keep_the_first_layer_gaps_open() {
    let plain = job(&[PLA], json!({}));
    assert_eq!(check(&plain, &[], Some(&articulated(1.5))), []);
    let tall = {
        let mut shape = cube();
        shape.stance.base_width_mm = 8.0;
        shape.stance.height_to_base = 5.0;
        shape
    };
    assert_eq!(only(check(&plain, &[], Some(&tall))).0, Rule::BedGrip);

    let tight = check(&plain, &[], Some(&articulated(0.2)));
    let line = plain.first_layer_line_width();
    assert!(
        tight.iter().any(|f| {
            f.rule == Rule::PipTightGap
                && f.message.contains("0.2 mm")
                && f.message.contains(&format!("{line} mm"))
        }),
        "{tight:?}"
    );
    let layer1 = tight
        .iter()
        .find(|f| f.rule == Rule::Layer1Gaps)
        .expect("Layer1Gaps warning");
    assert_eq!(layer1.severity, Severity::Warn);
    assert_eq!(
        layer1.fix.as_ref().map(|f| f.label.as_str()),
        Some("Set elephant-foot compensation to 0.2 mm")
    );
    assert_eq!(
        layer1.message,
        format!(
            "The smallest first-layer gap is 0.2 mm. The first-layer line width is {line} mm. Grown by half that width, the moving parts may fuse. Elephant-foot compensation of 0.2 mm can help, and extra elephant-foot layers are optional. Review the change before applying it."
        )
    );
    assert!(!layer1.message.contains("minimum"));

    let raised = job(&[PLA], json!({"elephantFoot": 0.3}));
    let raised_findings = check(&raised, &[], Some(&articulated(0.2)));
    assert!(
        raised_findings.iter().any(|f| f.rule == Rule::PipTightGap),
        "{raised_findings:?}"
    );
    let layer1 = raised_findings
        .iter()
        .find(|f| f.rule == Rule::Layer1Gaps)
        .expect("Layer1Gaps warning");
    assert_eq!(layer1.severity, Severity::Warn);
    assert_eq!(layer1.fix, None);
    assert!(layer1.message.contains("already 0.3 mm"));
    assert!(!layer1.message.contains("Set elephant-foot"));

    let pinned = job(&[PLA], json!({"brimType": "outer"}));
    let (rule, _, message, fix) = only(check(&pinned, &[], Some(&articulated(1.5))));
    assert_eq!((rule, fix), (Rule::ArticulatedBrim, None));
    assert_eq!(
        message,
        "A brim can fuse the moving parts of this model. The gaps stay open without it."
    );
}

#[test]
fn a_quality_tune_leaves_the_brim_off_articulated_parts() {
    use super::super::recommend::{recommend, Goal};
    let capabilities = ProfileRegistry::bundled()
        .unwrap()
        .capabilities(K2)
        .unwrap();
    let profiles = job(&[PLA], json!({"elephantFoot": 0}));
    let shape = articulated(1.5);
    let picks = recommend(
        Goal::Quality,
        &Job {
            preset: &profiles,
            profiles: &profiles,
            filaments: &[],
            capabilities: &capabilities,
            analysis: Some(&shape),
        },
    );
    assert_eq!(
        picks
            .get(&SettingKey::ElephantFoot)
            .map(|p| p.value.clone()),
        Some(0.15.into())
    );
    let brimmed = job(&[PLA], json!({"brimType": "outer", "elephantFoot": 0}));
    let picks = recommend(
        Goal::Quality,
        &Job {
            preset: &brimmed,
            profiles: &brimmed,
            filaments: &[],
            capabilities: &capabilities,
            analysis: Some(&shape),
        },
    );
    assert_eq!(
        picks.get(&SettingKey::BrimType).map(|p| p.value.clone()),
        Some("none".into())
    );
    assert_eq!(
        picks.get(&SettingKey::BrimType).map(|p| p.why.as_str()),
        Some("This model has 4 parts that need to move, so I left the brim off. A brim would fill the 1.5 mm gaps and glue them together.")
    );
    let tight = articulated(0.2);
    let picks = recommend(
        Goal::Quality,
        &Job {
            preset: &profiles,
            profiles: &profiles,
            filaments: &[],
            capabilities: &capabilities,
            analysis: Some(&tight),
        },
    );
    assert_eq!(
        picks
            .get(&SettingKey::ElephantFoot)
            .map(|p| p.value.clone()),
        Some(0.2.into())
    );
}

#[test]
fn filaments_of_one_job_stand_the_same_heat() {
    let (rule, severity, message, fix) = only(check(&job(&[PLA, ABS], json!({})), &[], None));
    assert_eq!((rule, severity), (Rule::MixedMaterials, Severity::Block));
    assert_eq!(
        message,
        "PLA and ABS can't share a bed. ABS needs it at 70 °C or more and PLA takes 70 °C at most. Print them as separate jobs."
    );
    assert_eq!(fix, None);
    // The beds agree here, and the chamber doesn't.
    let (rule, _, message, _) = only(check(
        &job(&[PETG, "Generic ABS @K2 Plus-all"], json!({})),
        &[],
        None,
    ));
    assert_eq!(rule, Rule::MixedMaterials);
    assert_eq!(
        message,
        "ABS warms the chamber to 50 °C, and PETG clogs above 35 °C. Print them as separate jobs."
    );
    for pair in [[PLA, PETG], [PLA, TPU], [PETG, TPU], [PLA, PLA]] {
        assert_eq!(check(&job(&pair, json!({})), &[], None), []);
    }
}

#[test]
fn an_extruder_number_on_a_cfs_printer_is_a_cfs_slot() {
    assert_eq!(cfs_slot("a3", false).as_deref(), Some("A3"));
    assert_eq!(cfs_slot("Extruder 1", true).as_deref(), Some("A1"));
    assert_eq!(cfs_slot("Extruder 6", true).as_deref(), Some("B2"));
    assert_eq!(cfs_slot("Extruder 1", false), None);
    assert_eq!(cfs_slot("Extruder 0", true), None);
    assert_eq!(cfs_slot("Side spool", true), None);
    let facts = FilamentFacts {
        slot: Some("Extruder 1".into()),
        ..FilamentFacts::default()
    };
    let found = check(&job(&[TPU], json!({})), &[facts], None);
    assert_eq!(only(found).0, Rule::TpuInCfs);
}

#[test]
fn one_problem_with_two_filaments_is_said_once() {
    let hot = job(&[PLA, PLA], json!({"nozzleTemp": 290, "bedTemp": 110}));
    let rules: Vec<Rule> = check(&hot, &[], None).iter().map(|f| f.rule).collect();
    assert_eq!(rules, [Rule::NozzleTemp, Rule::BedTemp]);
}

#[test]
fn layers_of_changing_height_never_meet_tree_supports() {
    let varied = |supports: bool, style: &str| {
        job(
            &[PLA],
            json!({"adaptiveLayers": true, "supports": supports, "supportStyle": style}),
        )
    };
    for style in ["tree", "organic"] {
        let (rule, severity, _, fix) = only(check(&varied(true, style), &[], None));
        assert_eq!(
            (rule, severity),
            (Rule::TreesUnderVariedLayers, Severity::Block)
        );
        assert_eq!(settings(fix), json!({"adaptiveLayers": false}));
        assert_eq!(check(&varied(false, style), &[], None), []);
    }
    assert_eq!(check(&varied(true, "normal"), &[], None), []);
}

#[test]
fn a_quality_plan_picks_even_layers_or_normal_supports() {
    use super::super::recommend::{recommend, Goal};
    let capabilities = ProfileRegistry::bundled()
        .unwrap()
        .capabilities(K2)
        .unwrap();
    let plan = |overhang: f64, flat: f64| {
        let mut shape = cube();
        shape.sloped_top_area_mm2 = 500.0;
        shape.overhangs.unsupported_area_mm2 = overhang;
        shape.flat_undersides.area_mm2 = flat;
        let profiles = job(&[PLA], json!({"supports": false, "supportStyle": "normal"}));
        let picks = recommend(
            Goal::Quality,
            &Job {
                preset: &profiles,
                profiles: &profiles,
                filaments: &[],
                capabilities: &capabilities,
                analysis: Some(&shape),
            },
        );
        let value = |key| picks.get(&key).map(|p| json!(p.value));
        [
            value(SettingKey::AdaptiveLayers),
            value(SettingKey::SupportStyle),
        ]
    };
    assert_eq!(plan(0.0, 0.0), [Some(json!(true)), None]);
    assert_eq!(plan(400.0, 0.0), [None, Some(json!("organic"))]);
    assert_eq!(plan(400.0, 390.0), [Some(json!(true)), None]);
}

#[test]
fn floating_bodies_warn() {
    let mut shape = cube();
    shape.floating_bodies = 2;
    let (rule, severity, message, _) = only(check(&job(&[PLA], json!({})), &[], Some(&shape)));
    assert_eq!((rule, severity), (Rule::FloatingBody, Severity::Warn));
    assert!(message.contains("2 pieces"), "{message}");
}

#[test]
fn mesh_health_warns_for_open_edges() {
    let mut shape = cube();
    shape.mesh_issues.open_edges = 4;
    shape.mesh_issues.non_manifold_edges = 1;
    let (rule, severity, message, _) = only(check(&job(&[PLA], json!({})), &[], Some(&shape)));
    assert_eq!((rule, severity), (Rule::MeshHealth, Severity::Warn));
    assert!(message.contains("repair"), "{message}");
}

#[test]
fn abrasive_on_small_nozzle_blocks() {
    let registry = ProfileRegistry::bundled().unwrap();
    let machine = "Creality K2 Plus 0.2 nozzle";
    let Ok(caps) = registry.capabilities(machine) else {
        return;
    };
    let cf = registry
        .compatible_filaments(machine)
        .find(|f| f.to_ascii_uppercase().contains("PLA-CF") || f.to_ascii_uppercase().contains("CF"))
        .unwrap_or(PLA);
    let mut profiles = registry.resolve(machine, None, &[cf]).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    correct_presets(&mut profiles);
    let found = Job {
        preset: &profiles,
        profiles: &profiles,
        filaments: &[],
        capabilities: &caps,
        analysis: Some(&cube()),
    }
    .check();
    if needs_hardened_nozzle(cf, None, None) || cf.to_ascii_uppercase().contains("CF") {
        assert!(
            found.iter().any(|f| f.rule == Rule::AbrasiveNozzle && f.severity == Severity::Block),
            "{found:?}"
        );
    }
}

#[test]
fn soft_tpu_warns_when_profile_defines_a_limit() {
    let registry = ProfileRegistry::bundled().unwrap();
    let k2_caps = registry.capabilities(K2).unwrap();
    assert_eq!(k2_caps.soft_tpu_min_shore_a, Some(90));

    let profiles = job(&[TPU], json!({}));
    let warn_90 = check(
        &profiles,
        &[FilamentFacts {
            loaded: Some("TPU 90A".into()),
            ..FilamentFacts::default()
        }],
        None,
    );
    assert!(
        warn_90.iter().any(|f| f.rule == Rule::SoftTpuPrinter && f.severity == Severity::Warn),
        "{warn_90:?}"
    );
    let warn_85 = check(
        &profiles,
        &[FilamentFacts {
            loaded: Some("TPU 85A".into()),
            ..FilamentFacts::default()
        }],
        None,
    );
    assert!(warn_85.iter().any(|f| f.rule == Rule::SoftTpuPrinter), "{warn_85:?}");
    let ok_95 = check(
        &profiles,
        &[FilamentFacts {
            loaded: Some("TPU 95A".into()),
            ..FilamentFacts::default()
        }],
        None,
    );
    assert!(!ok_95.iter().any(|f| f.rule == Rule::SoftTpuPrinter), "{ok_95:?}");

    // Printers whose profile does not define a soft-TPU Shore A limit must not warn.
    let other = registry.machines().find(|p| {
        registry
            .capabilities(p)
            .ok()
            .is_some_and(|c| c.soft_tpu_min_shore_a.is_none())
            && registry.compatible_filaments(p).any(|f| family_name(f) == Some("TPU"))
    });
    if let Some(other) = other {
        let filament = registry
            .compatible_filaments(other)
            .find(|f| family_name(f) == Some("TPU"))
            .expect("TPU filament");
        let caps = registry.capabilities(other).unwrap();
        assert!(caps.soft_tpu_min_shore_a.is_none());
        let mut resolved = registry.resolve(other, None, &[filament]).unwrap();
        resolved.tune(Tuning::default(), &[]).unwrap();
        correct_presets(&mut resolved);
        let found = Job {
            preset: &resolved,
            profiles: &resolved,
            filaments: &[FilamentFacts {
                loaded: Some("TPU 90A".into()),
                ..FilamentFacts::default()
            }],
            capabilities: &caps,
            analysis: None,
        }
        .check();
        assert!(
            !found.iter().any(|f| f.rule == Rule::SoftTpuPrinter),
            "unexpected SoftTpuPrinter on {other}: {found:?}"
        );
    }
}

#[test]
fn abrasive_on_0_6_nozzle_is_not_blocked() {
    let registry = ProfileRegistry::bundled().unwrap();
    let machine = "Creality K2 Plus 0.6 nozzle";
    let Ok(caps) = registry.capabilities(machine) else {
        return;
    };
    let cf = registry
        .compatible_filaments(machine)
        .find(|f| f.to_ascii_uppercase().contains("CF"))
        .unwrap_or(PLA);
    let mut profiles = registry.resolve(machine, None, &[cf]).unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    correct_presets(&mut profiles);
    let found = Job {
        preset: &profiles,
        profiles: &profiles,
        filaments: &[],
        capabilities: &caps,
        analysis: Some(&cube()),
    }
    .check();
    assert!(
        !found.iter().any(|f| f.rule == Rule::AbrasiveNozzle && f.severity == Severity::Block),
        "{found:?}"
    );
}


#[test]
fn shore_and_abrasive_helpers() {
    assert_eq!(shore_a("Generic TPU 90A"), Some(90));
    assert_eq!(shore_a("TPU 85A @K2"), Some(85));
    assert_eq!(shore_a("TPU 95A"), Some(95));
    assert_eq!(shore_a("Hyper PLA"), None);
    assert!(abrasive_by_name("PLA-CF"));
    assert!(abrasive_by_name("PETG-GF"));
    assert!(abrasive_by_name("Carbon Fiber Nylon"));
    assert!(abrasive_by_name("Glow PLA"));
    assert!(!abrasive_by_name("Hyper PLA"));
    assert!(needs_hardened_nozzle("PLA", Some(40.0), None));
    assert!(needs_hardened_nozzle("Mystery", None, Some(true)));
    assert!(!needs_hardened_nozzle("Hyper PLA", Some(0.0), Some(false)));
}
