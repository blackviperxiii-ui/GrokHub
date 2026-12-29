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
