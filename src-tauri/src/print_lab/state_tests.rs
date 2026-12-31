use std::fs;

use nyx_core::print3d::plate::Scratch;
use serde_json::{json, Value};

use super::super::context::{for_chat, ContextRequest};
use super::*;

const TETRA: &str = "solid t
facet normal 0 0 0\nouter loop\nvertex 0 0 0\nvertex 0 9 0\nvertex 9 0 0\nendloop\nendfacet
facet normal 0 0 0\nouter loop\nvertex 0 0 0\nvertex 9 0 0\nvertex 0 0 9\nendloop\nendfacet
facet normal 0 0 0\nouter loop\nvertex 0 0 0\nvertex 0 0 9\nvertex 0 9 0\nendloop\nendfacet
facet normal 0 0 0\nouter loop\nvertex 9 0 0\nvertex 0 9 0\nvertex 0 0 9\nendloop\nendfacet
endsolid t\n";

fn lab() -> Scratch {
    let dir = Scratch::new().unwrap();
    fs::create_dir_all(dir.0.join("print-lab")).unwrap();
    fs::write(dir.0.join("print-lab/part.stl"), TETRA).unwrap();
    dir
}

fn pick(change: Value) -> Selection {
    let mut picked = json!({
        "model": "part.stl",
        "machine": "Creality K2 Plus 0.4 nozzle",
        "process": "0.20mm Standard @Creality K2 Plus 0.4 nozzle",
        "filaments": [{"name": "Hyper PLA @K2 Plus-all", "slot": "A1", "loaded": "PLA"}],
    });
    for (key, value) in change.as_object().unwrap() {
        picked[key] = value.clone();
    }
    serde_json::from_value(picked).unwrap()
}

#[test]
fn the_tab_and_the_chat_see_one_setup() {
    let lab = lab();
    let chat = || serde_json::to_value(for_chat(&lab.0, &ContextRequest::default())).unwrap();
    assert_eq!(chat()["print_lab_context"]["slicer"], Value::Null);

    let synced = sync(&lab.0, pick(json!({}))).unwrap();
    let shape = synced.state.analysis.unwrap();
    assert_eq!(shape.size_mm, [9.0; 3]);
    assert_eq!(shape.stance.contact_area_mm2, 40.5);
    let edits = [(SettingKey::Walls, Some(6.0.into()))];
    edit(&lab.0, edits.into_iter().collect()).unwrap();

    let seen = &chat()["print_lab_context"]["slicer"];
    assert_eq!(seen["model"], "part.stl");
    assert_eq!(seen["filaments"][0]["slot"], "A1");
    assert_eq!(seen["analysis"]["bodies"], 1);
    assert_eq!(
        seen["changedSettings"],
        json!([{
            "key": "walls", "label": "Walls", "group": "strength",
            "value": 6.0, "source": "user", "preset": 2.0,
        }])
    );
    assert_eq!(seen["unchangedSettings"]["infill"], 15.0);
    assert_eq!(seen["unchangedSettings"].get("walls"), None);
    assert_eq!(seen["settings"], Value::Null);
}

#[test]
fn an_unsafe_edit_answers_with_a_fix() {
    let lab = lab();
    let tpu = json!([{"name": "Generic TPU @K2 Plus-all", "slot": "A1"}]);
    let synced = sync(&lab.0, pick(json!({"filaments": tpu, "keepSlots": true}))).unwrap();
    let rules = |found: &[Finding]| -> Vec<Rule> { found.iter().map(|f| f.rule).collect() };
    assert!(rules(&synced.state.warnings).contains(&Rule::TpuInCfs));
    let edits = [(SettingKey::Calibration, Some(true.into()))];
    let edited = edit(&lab.0, edits.into_iter().collect()).unwrap();
    assert!(rules(&edited.warnings).contains(&Rule::TpuCalibration));
    let sent = serde_json::to_value(&edited).unwrap();
    let fix = &sent["warnings"][0]["fix"];
    assert_eq!(fix["label"], "Turn calibration off");
    assert_eq!(fix["settings"], json!({"calibration": false}));
}

#[test]
fn a_missing_model_is_an_error() {
    let lab = lab();
    let gone = sync(&lab.0, pick(json!({"model": "gone.stl"})));
    assert!(gone.unwrap_err().contains("isn't in the Print Lab"));
}

#[test]
fn auto_tune_fills_in_settings_and_leaves_the_persons_own() {
    let lab = lab();
    sync(&lab.0, pick(json!({}))).unwrap();
    let edits = [(SettingKey::Walls, Some(3.0.into()))];
    edit(&lab.0, edits.into_iter().collect()).unwrap();

    let sent = serde_json::to_value(tune(&lab.0, Goal::Strength).unwrap()).unwrap();
    let setting = |key: &str| {
        let all = sent["state"]["settings"].as_array().unwrap();
        all.iter().find(|s| s["key"] == key).unwrap().clone()
    };
    assert_eq!(setting("walls")["source"], "user");
    assert_eq!(setting("walls")["value"], 3.0);
    assert_eq!(sent["tuned"]["keptUser"][0]["key"], "walls");
    let applied = sent["tuned"]["applied"].as_array().unwrap();
    assert!(!applied.is_empty());
    for change in applied {
        let now = setting(change["key"].as_str().unwrap());
        assert_eq!(now["source"], "ai", "{change}");
        assert_eq!(now["value"], change["to"]);
        assert_ne!(change["why"], "");
    }
    assert_eq!(sent["state"]["analysis"]["sizeMm"], json!([9.0, 9.0, 9.0]));
}

#[test]
fn auto_tune_measures_a_model_the_tab_has_not_measured() {
    let lab = lab();
    session::with(&lab.0, |session, registry| {
        session.select(registry, pick(json!({})))
    })
    .unwrap();
    let tuned = tune(&lab.0, Goal::Balanced).unwrap();
    assert_eq!(tuned.state.analysis.unwrap().bodies, 1);
}

#[test]
fn ai_review_decide_persists_choices_pins_reverts_and_undoes_review_pins() {
    use nyx_core::print3d::ai_review::{ReviewModelSource, ReviewVerdict, ValidatedProposal};
    use nyx_core::print_ledger::ConfidenceLevel;

    let lab = lab();
    sync(&lab.0, pick(json!({}))).unwrap();
    tune(&lab.0, Goal::Strength).unwrap();

    let ((fp, walls_from, infill_from), _) = session::with(&lab.0, |session, registry| {
        let ctx = session.build_ai_review_context(registry, Goal::Strength, Some("strong"))?;
        let walls_from = ctx
            .rules_effective
            .setting(SettingKey::Walls)
            .unwrap_or_else(|| 2.0.into());
        let infill_from = ctx
            .rules_effective
            .setting(SettingKey::Infill)
            .unwrap_or_else(|| 15.0.into());
        Ok((ctx.fingerprint, walls_from, infill_from))
    })
    .unwrap();

    let proposals = vec![
        ValidatedProposal {
            key: SettingKey::Walls,
            label: "Walls".into(),
            unit: String::new(),
            from: Some(walls_from.clone()),
            value: 5.0.into(),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Extra shell strength for the part.".into(),
            confidence: ConfidenceLevel::High,
            source: "local".into(),
        },
        ValidatedProposal {
            key: SettingKey::Infill,
            label: "Infill".into(),
            unit: "%".into(),
            from: Some(infill_from),
            value: 40.0.into(),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Higher density requested.".into(),
            confidence: ConfidenceLevel::Medium,
            source: "local".into(),
        },
    ];

    session::with(&lab.0, |session, _| {
        assert!(session.stage_ai_review(
            "rev-state-1".into(),
            &fp,
            ReviewModelSource::Local,
            ReviewVerdict::Changes,
            proposals,
            Vec::new(),
            Vec::new(),
            Goal::Strength,
            Some("strong".into()),
        ));
        Ok(())
    })
    .unwrap();

    let applied = decide_ai_review(
        &lab.0,
        AiReviewDecideRequest::Apply {
            review_id: "rev-state-1".into(),
            accepted_keys: vec![SettingKey::Walls],
            rejected_keys: vec![SettingKey::Infill],
            pin_keys: vec![SettingKey::Walls],
            unpin_keys: Vec::new(),
        },
    )
    .unwrap();
    let walls = applied
        .state
        .settings
        .iter()
        .find(|s| s.key == SettingKey::Walls)
        .unwrap();
    assert_eq!(walls.value, Some(5.0.into()));
    assert!(walls.pinned);

    let ledger = print_ledger::load(&lab.0).unwrap();
    assert_eq!(ledger.ai_reviews.len(), 2);
    assert_eq!(ledger.setting_pins.len(), 1);

    // Undo restores the pre-review value and removes pins created by that review.
    let undone = decide_ai_review(&lab.0, AiReviewDecideRequest::Undo {}).unwrap();
    let walls_after = undone
        .state
        .settings
        .iter()
        .find(|s| s.key == SettingKey::Walls)
        .unwrap();
    assert_eq!(walls_after.value, Some(walls_from));
    assert!(!walls_after.pinned);
    let ledger_after = print_ledger::load(&lab.0).unwrap();
    assert!(ledger_after.setting_pins.is_empty());

    // Direct pin & unpin persist and clear cleanly.
    let pinned = decide_ai_review(
        &lab.0,
        AiReviewDecideRequest::Pin {
            key: SettingKey::Walls,
            value: 6.0.into(),
            review_id: None,
        },
    )
    .unwrap();
    assert!(
        pinned
            .state
            .settings
            .iter()
            .find(|s| s.key == SettingKey::Walls)
            .unwrap()
            .pinned
    );
    assert_eq!(print_ledger::load(&lab.0).unwrap().setting_pins.len(), 1);

    let unpinned = decide_ai_review(
        &lab.0,
        AiReviewDecideRequest::Unpin {
            key: SettingKey::Walls,
        },
    )
    .unwrap();
    assert!(
        !unpinned
            .state
            .settings
            .iter()
            .find(|s| s.key == SettingKey::Walls)
            .unwrap()
            .pinned
    );
    assert!(print_ledger::load(&lab.0).unwrap().setting_pins.is_empty());

    // RevertOne restores a single setting.
    let _ = decide_ai_review(
        &lab.0,
        AiReviewDecideRequest::RevertOne {
            key: SettingKey::Walls,
        },
    )
    .unwrap();
}
