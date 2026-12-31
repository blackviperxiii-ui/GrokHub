use std::collections::BTreeSet;

use serde_json::json;

use super::*;
use crate::print3d::model_analysis::{Bridges, FlatUndersides, Joints, Overhangs, Stance, Thin};
use crate::print3d::profiles::ProfileRegistry;
use crate::print3d::safety::material_family_limits;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";
const TPU: &str = "Generic TPU @K2 Plus-all";
const ABS: &str = "Hyper ABS @K2 Plus-all";

fn registry() -> std::sync::Arc<ProfileRegistry> {
    ProfileRegistry::bundled().unwrap()
}

fn resolved(filament: &str) -> ResolvedProfiles {
    registry()
        .resolve(
            K2,
            Some("0.20mm Standard @Creality K2 Plus 0.4 nozzle"),
            &[filament],
        )
        .unwrap()
}

fn plain_analysis() -> ModelAnalysis {
    ModelAnalysis {
        size_mm: [40.0, 40.0, 30.0],
        fits_bed: Some(true),
        fits_bed_rotated: Some(true),
        triangles: 120,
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
    }
}

fn pip_analysis() -> ModelAnalysis {
    let mut a = plain_analysis();
    a.bodies = 3;
    a.joints = Joints {
        print_in_place: true,
        tightest_gap_mm: Some(0.25),
        bed_islands: 3,
        smallest_layer1_gap_mm: Some(0.25),
        articulated: true,
    };
    a
}

fn make_ctx<'a>(
    engine: EngineId,
    caps: &'a Capabilities,
    preset: &'a ResolvedProfiles,
    user_locked: &'a BTreeSet<SettingKey>,
    pinned: &'a BTreeSet<SettingKey>,
    analysis: Option<&'a ModelAnalysis>,
) -> GuardContext<'a> {
    GuardContext {
        engine,
        capabilities: caps,
        preset,
        rules_effective: preset,
        user_locked,
        pinned,
        filament_facts: &[],
        has_measured_pa: false,
        analysis,
        model_source: "local",
    }
}

#[test]
fn schema_excludes_unsupported_engine_and_pinned_keys_and_returns_none_when_empty() {
    let caps = registry().capabilities(K2).unwrap();
    let user = BTreeSet::from([SettingKey::Walls]);
    let pinned = BTreeSet::from([SettingKey::Infill]);

    let prusa_keys = allowed_keys_for_job(EngineId::PrusaSlicer, &caps, &user, &pinned, 1);
    assert!(!prusa_keys.contains(&SettingKey::Walls));
    assert!(!prusa_keys.contains(&SettingKey::Infill));
    assert!(!prusa_keys.contains(&SettingKey::ColorChanges));
    // Beta's engine_keys map: PrusaSlicer still lacks these Orca/Bambu-family keys.
    assert!(!prusa_keys.contains(&SettingKey::PreciseOuterWall));
    assert!(!prusa_keys.contains(&SettingKey::SmallAreaFlow));

    let cura_keys = allowed_keys_for_job(EngineId::CuraEngine, &caps, &user, &pinned, 1);
    assert!(!cura_keys.contains(&SettingKey::ScarfSeam));
    assert!(!cura_keys.contains(&SettingKey::Ironing));

    let schema = build_review_json_schema(&prusa_keys, MAX_CHANGES_CAPABLE).unwrap();
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["changes"]["maxItems"], 8);
    assert_eq!(
        schema["properties"]["changes"]["items"]["additionalProperties"],
        false
    );
    let enum_vals: Vec<&str> = schema["properties"]["changes"]["items"]["properties"]["key"]
        ["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(!enum_vals.contains(&"walls"));
    assert!(!enum_vals.contains(&"infill"));
    assert!(!enum_vals.contains(&"preciseOuterWall"));
    assert!(!enum_vals.contains(&"smallAreaFlow"));

    let small_schema = build_review_json_schema(&prusa_keys, MAX_CHANGES_SMALL).unwrap();
    assert_eq!(small_schema["properties"]["changes"]["maxItems"], 4);

    assert!(build_review_json_schema(&[], MAX_CHANGES_CAPABLE).is_none());
}

#[test]
fn strict_parser_rejects_malformed_prose_contradictions_and_bad_reasons() {
    assert_eq!(
        parse_review_response("", 8),
        Err(ReviewParseError::EmptyOutput)
    );
    assert_eq!(
        parse_review_response("Sure! {\"verdict\":\"looks_good\",\"changes\":[]}", 8),
        Err(ReviewParseError::NotPureJson)
    );
    assert_eq!(
        parse_review_response("{\"verdict\":\"looks_good\",\"changes\":[", 8),
        Err(ReviewParseError::InvalidJson)
    );
    assert_eq!(
        parse_review_response(
            &json!({"verdict": "looks_good", "changes": [], "extra": 1}).to_string(),
            8
        ),
        Err(ReviewParseError::InvalidJson)
    );
    // Contradictory verdicts
    assert_eq!(
        parse_review_response(&json!({"verdict": "changes", "changes": []}).to_string(), 8),
        Err(ReviewParseError::ContradictoryVerdict)
    );
    assert_eq!(
        parse_review_response(
            &json!({
                "verdict": "looks_good",
                "changes": [{"key": "walls", "from": 2, "value": 4, "reason": "Stronger part.", "confidence": "high"}]
            })
            .to_string(),
            8
        ),
        Err(ReviewParseError::ContradictoryVerdict)
    );
    // Numeric confidence rejected in live output
    assert_eq!(
        parse_review_response(
            &json!({
                "verdict": "changes",
                "changes": [{"key": "walls", "from": 2, "value": 4, "reason": "Stronger part.", "confidence": 0.9}]
            })
            .to_string(),
            8
        ),
        Err(ReviewParseError::InvalidJson)
    );
    // Reason too short
    assert_eq!(
        parse_review_response(
            &json!({
                "verdict": "changes",
                "changes": [{"key": "walls", "from": 2, "value": 4, "reason": "ok", "confidence": "high"}]
            })
            .to_string(),
            8
        ),
        Err(ReviewParseError::InvalidReason)
    );
    // Valid oversized response (> 16 KB)
    let huge = "a".repeat(MAX_RESPONSE_BYTES + 10);
    assert_eq!(
        parse_review_response(&huge, 8),
        Err(ReviewParseError::TooLarge)
    );
    // Valid looks_good passes
    let ok = parse_review_response(r#"{"verdict":"looks_good","changes":[]}"#, 8).unwrap();
    assert_eq!(ok.verdict, ReviewVerdict::LooksGood);
}

#[test]
fn branded_pla_drops_300c_nozzle_and_keeps_safe_bounds() {
    assert_eq!(material_family_limits("Hyper PLA").unwrap().name, "PLA");
    assert_eq!(material_family_limits("Matte PLA+").unwrap().name, "PLA");
    assert_eq!(
        material_family_limits("High Speed PETG").unwrap().name,
        "PETG"
    );

    let caps = registry().capabilities(K2).unwrap();
    let preset = resolved(PLA);
    let current_nozzle = preset.setting(SettingKey::NozzleTemp).unwrap();
    let raw = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [{
                "key": "nozzleTemp",
                "from": current_nozzle,
                "value": 300,
                "reason": "Too hot test for PLA.",
                "confidence": "high"
            }]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let empty = BTreeSet::new();
    let analysis = plain_analysis();
    let res = validate_proposals(
        &raw,
        &make_ctx(
            EngineId::OrcaSlicer,
            &caps,
            &preset,
            &empty,
            &empty,
            Some(&analysis),
        ),
    );
    assert!(res.proposals.is_empty());
    assert_eq!(res.dropped.len(), 1);
    assert!(
        res.dropped[0].reason.contains("safe range"),
        "{:?}",
        res.dropped
    );
}

#[test]
fn speed_clamps_within_10pct_and_drops_excessive_overshoot() {
    let caps = registry().capabilities(K2).unwrap();
    let mut preset = resolved(PLA);
    // Force a deterministic machine max XY speed of 300 mm/s for this test.
    preset
        .machine
        .insert("machine_max_speed_x".into(), json!(["300"]));
    preset
        .machine
        .insert("machine_max_speed_y".into(), json!(["300"]));
    let current_speed = preset.setting(SettingKey::OuterWallSpeed).unwrap();
    let raw = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [{
                "key": "outerWallSpeed",
                "from": current_speed,
                "value": 320,
                "reason": "Slightly faster outer wall.",
                "confidence": "medium"
            }]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let empty = BTreeSet::new();
    let analysis = plain_analysis();
    let res = validate_proposals(
        &raw,
        &make_ctx(
            EngineId::OrcaSlicer,
            &caps,
            &preset,
            &empty,
            &empty,
            Some(&analysis),
        ),
    );
    assert_eq!(res.proposals.len(), 1);
    assert!(res.proposals[0].clamped);
    assert_eq!(res.proposals[0].value, SettingValue::Number(300.0));
    assert_eq!(
        res.proposals[0].original_value,
        Some(SettingValue::Number(320.0))
    );
    assert!(!res.adjusted_notes.is_empty());

    // >10% overshoot (400 vs 300 max) is dropped.
    let too_fast = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [{
                "key": "outerWallSpeed",
                "from": current_speed,
                "value": 400,
                "reason": "Way too fast outer wall.",
                "confidence": "low"
            }]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let dropped = validate_proposals(
        &too_fast,
        &make_ctx(
            EngineId::OrcaSlicer,
            &caps,
            &preset,
            &empty,
            &empty,
            Some(&analysis),
        ),
    );
    assert!(dropped.proposals.is_empty());
    assert_eq!(dropped.dropped.len(), 1);
}

#[test]
fn tpu_calibration_on_and_pip_brim_are_dropped() {
    let caps = registry().capabilities(K2).unwrap();
    let tpu_preset = resolved(TPU);
    let empty = BTreeSet::new();
    let analysis = plain_analysis();
    let cal_curr = tpu_preset.setting(SettingKey::Calibration).unwrap();
    let raw_cal = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [{
                "key": "calibration",
                "from": cal_curr,
                "value": true,
                "reason": "Try turning calibration on.",
                "confidence": "medium"
            }]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let res = validate_proposals(
        &raw_cal,
        &make_ctx(
            EngineId::OrcaSlicer,
            &caps,
            &tpu_preset,
            &empty,
            &empty,
            Some(&analysis),
        ),
    );
    assert!(res.proposals.is_empty());
    assert_eq!(res.dropped.len(), 1);

    let pla_preset = resolved(PLA);
    let pip = pip_analysis();
    let brim_curr = pla_preset.setting(SettingKey::BrimType).unwrap();
    let raw_brim = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [
                {
                    "key": "brimType",
                    "from": brim_curr,
                    "value": "outer",
                    "reason": "Add outer brim for grip.",
                    "confidence": "high"
                },
                {
                    "key": "elephantFoot",
                    "from": pla_preset.setting(SettingKey::ElephantFoot).unwrap(),
                    "value": 0.2,
                    "reason": "Keep first-layer gaps open.",
                    "confidence": "high"
                }
            ]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let res = validate_proposals(
        &raw_brim,
        &make_ctx(
            EngineId::OrcaSlicer,
            &caps,
            &pla_preset,
            &empty,
            &empty,
            Some(&pip),
        ),
    );
    assert_eq!(res.proposals.len(), 1);
    assert_eq!(res.proposals[0].key, SettingKey::ElephantFoot);
    assert_eq!(res.dropped.len(), 1);
    assert_eq!(res.dropped[0].key, "brimType");
}

#[test]
fn duplicates_stale_from_and_abs_fan_raise_are_dropped() {
    let caps = registry().capabilities(K2).unwrap();
    let abs_preset = resolved(ABS);
    let empty = BTreeSet::new();
    let analysis = plain_analysis();
    let walls_curr = abs_preset.setting(SettingKey::Walls).unwrap();
    let fan_curr = abs_preset.setting(SettingKey::PartFan).unwrap();
    let raw = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [
                {"key": "walls", "from": walls_curr, "value": 4, "reason": "First walls pick.", "confidence": "high"},
                {"key": "walls", "from": walls_curr, "value": 5, "reason": "Conflicting walls pick.", "confidence": "medium"},
                {"key": "infill", "from": 99, "value": 25, "reason": "Stale from value.", "confidence": "low"},
                {"key": "partFan", "from": fan_curr, "value": 80, "reason": "High fan for ABS.", "confidence": "medium"}
            ]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let res = validate_proposals(
        &raw,
        &make_ctx(
            EngineId::OrcaSlicer,
            &caps,
            &abs_preset,
            &empty,
            &empty,
            Some(&analysis),
        ),
    );
    assert!(res.proposals.is_empty(), "{:?}", res.proposals);
    assert!(res.dropped.len() >= 3, "{:?}", res.dropped);
}

#[test]
fn adaptive_layers_plus_tree_supports_conflict_is_blocked_in_subset() {
    let caps = registry().capabilities(K2).unwrap();
    let mut preset = resolved(PLA);
    apply(
        &mut preset,
        &Overrides::from_iter([(SettingKey::Supports, SettingValue::Toggle(true))]),
    )
    .unwrap();
    let empty = BTreeSet::new();
    let analysis = plain_analysis();
    let ctx = make_ctx(
        EngineId::OrcaSlicer,
        &caps,
        &preset,
        &empty,
        &empty,
        Some(&analysis),
    );
    let selected = vec![
        ValidatedProposal {
            key: SettingKey::AdaptiveLayers,
            label: "Variable layer height".into(),
            unit: "".into(),
            from: Some(SettingValue::Toggle(false)),
            value: SettingValue::Toggle(true),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Smooth curved top.".into(),
            confidence: ConfidenceLevel::High,
            source: "local".into(),
        },
        ValidatedProposal {
            key: SettingKey::SupportStyle,
            label: "Support style".into(),
            unit: "".into(),
            from: Some(SettingValue::Choice("normal".into())),
            value: SettingValue::Choice("tree".into()),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Easy-peel tree supports.".into(),
            confidence: ConfidenceLevel::Medium,
            source: "local".into(),
        },
    ];
    let (kept, conflicts) = validate_subset(&selected, &ctx);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].key, SettingKey::AdaptiveLayers);
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts[0].contains("Support style"), "{conflicts:?}");
}

#[test]
fn geometry_unavailable_drops_brim_and_supports_but_allows_walls() {
    let caps = registry().capabilities(K2).unwrap();
    let preset = resolved(PLA);
    let empty = BTreeSet::new();
    let raw = parse_review_response(
        &json!({
            "verdict": "changes",
            "changes": [
                {"key": "brimType", "from": preset.setting(SettingKey::BrimType).unwrap(), "value": "outer", "reason": "Better bed grip.", "confidence": "medium"},
                {"key": "supports", "from": preset.setting(SettingKey::Supports).unwrap(), "value": true, "reason": "Maybe overhang.", "confidence": "low"},
                {"key": "walls", "from": preset.setting(SettingKey::Walls).unwrap(), "value": 4, "reason": "Stronger part.", "confidence": "high"}
            ]
        })
        .to_string(),
        8,
    )
    .unwrap();
    let res = validate_proposals(
        &raw,
        &make_ctx(EngineId::OrcaSlicer, &caps, &preset, &empty, &empty, None),
    );
    assert_eq!(res.proposals.len(), 1);
    assert_eq!(res.proposals[0].key, SettingKey::Walls);
    assert_eq!(res.dropped.len(), 2);
}
