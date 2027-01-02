use serde_json::{json, Value};

use super::*;
use crate::print3d::plate::Scratch;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PLA: &str = "Hyper PLA @K2 Plus-all";
const TPU: &str = "Generic TPU @K2 Plus-all";
const ENDER: &str = "Creality Ender-3 V2 0.4 nozzle";

fn registry() -> std::sync::Arc<ProfileRegistry> {
    ProfileRegistry::bundled().unwrap()
}

fn tune(session: &mut Session, request: Value) -> TuneReply {
    session
        .tune(&registry(), serde_json::from_value(request).unwrap())
        .unwrap()
}

fn edit(session: &mut Session, edits: Value) -> Vec<Finding> {
    session
        .edit(&registry(), serde_json::from_value(edits).unwrap())
        .unwrap()
}

/// A setting as value, source and reason.
fn setting(session: &Session, key: &str) -> Value {
    let state = session.state(&registry()).unwrap();
    let found = state.settings.iter().find(|s| s.key.name() == key).unwrap();
    json!([found.value, found.source, found.why])
}

/// Two steps up and an arm out, as an STL with 10 mm cubes.
fn arm(dir: &Path, name: &str) -> PathBuf {
    let cubes = [
        [0, 0, 0],
        [0, 0, 1],
        [0, 0, 2],
        [1, 0, 2],
        [2, 0, 2],
        [3, 0, 2],
    ];
    let mut text = String::from("solid arm\n");
    for cell in cubes {
        for axis in 0..3 {
            for up in [0, 1] {
                let mut next = cell;
                next[axis] += 2 * up - 1;
                if cubes.contains(&next) {
                    continue;
                }
                let corner = |a: i32, b: i32| {
                    let mut p = cell;
                    p[axis] += up;
                    p[(axis + 1) % 3] += a;
                    p[(axis + 2) % 3] += b;
                    p.map(|v| v * 10)
                };
                let quad = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
                for [a, b, c] in [[0, 1, 2], [0, 2, 3]] {
                    let order = if up == 1 { [a, b, c] } else { [a, c, b] };
                    text.push_str("facet normal 0 0 0\nouter loop\n");
                    for n in order {
                        let [x, y, z] = quad[n];
                        text.push_str(&format!("vertex {x} {y} {z}\n"));
                    }
                    text.push_str("endloop\nendfacet\n");
                }
            }
        }
    }
    text.push_str("endsolid arm\n");
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn the_ai_fills_preset_values_and_never_the_persons() {
    let mut s = Session::new(&registry(), K2);
    assert_eq!(setting(&s, "walls"), json!([2.0, "preset", null]));
    assert_eq!(edit(&mut s, json!({"walls": 6})), []);

    let reply = tune(
        &mut s,
        json!({"settings": [
            {"key": "walls", "value": 3, "why": "Fewer walls print faster."},
            {"key": "infill", "value": 10, "why": "Less infill prints faster."},
        ]}),
    );
    assert_eq!(
        json!(reply.applied),
        json!([
            {"key": "infill", "label": "Infill", "from": 15.0, "to": 10.0, "why": "Less infill prints faster."},
        ])
    );
    assert_eq!(
        json!(reply.kept_user),
        json!([
            {"key": "walls", "label": "Walls", "value": 6.0, "suggested": 3.0, "why": "Fewer walls print faster."},
        ])
    );
    assert_eq!(setting(&s, "walls"), json!([6.0, "user", null]));
    assert_eq!(
        setting(&s, "infill"),
        json!([10.0, "ai", "Less infill prints faster."])
    );

    // A second look changes the AI's own value.
    tune(
        &mut s,
        json!({"settings": [{"key": "infill", "value": 20, "why": "The lid needs more under it."}]}),
    );
    assert_eq!(
        setting(&s, "infill"),
        json!([20.0, "ai", "The lid needs more under it."])
    );

    // Asked to, it changes the person's.
    tune(
        &mut s,
        json!({
            "settings": [{"key": "walls", "value": 4, "why": "You asked for fewer walls."}],
            "changePinned": ["walls"],
        }),
    );
    assert_eq!(
        setting(&s, "walls"),
        json!([4.0, "ai", "You asked for fewer walls."])
    );
}

#[test]
fn faster_with_my_six_walls_keeps_the_walls() {
    let mut s = Session::new(&registry(), K2);
    edit(&mut s, json!({"walls": 6, "infill": 40}));
    let reply = tune(&mut s, json!({"goal": "speed"}));
    assert_eq!(setting(&s, "layerHeight")[0], 0.24);
    assert_eq!(setting(&s, "infill"), json!([40.0, "user", null]));
    assert_eq!(setting(&s, "walls"), json!([6.0, "user", null]));
    assert_eq!(reply.kept_user.len(), 1);
    assert_eq!(reply.kept_user[0].suggested, 10.0.into());
    assert!(reply
        .applied
        .iter()
        .all(|c| c.why.ends_with('.') && c.why.len() > 20));
}

#[test]
fn undo_uncovers_the_ai_and_then_the_preset() {
    let mut s = Session::new(&registry(), K2);
    tune(
        &mut s,
        json!({"settings": [
            {"key": "walls", "value": 3, "why": "Enough for a box."},
            {"key": "infill", "value": 20, "why": "Holds the lid up."},
        ]}),
    );
    edit(&mut s, json!({"walls": 6, "infill": 40}));
    s.revert(Some(&[SettingKey::Walls]), RevertTo::Ai);
    assert_eq!(
        setting(&s, "walls"),
        json!([3.0, "ai", "Enough for a box."])
    );
    assert_eq!(setting(&s, "infill"), json!([40.0, "user", null]));
    s.revert(Some(&[SettingKey::Walls]), RevertTo::Preset);
    assert_eq!(setting(&s, "walls"), json!([2.0, "preset", null]));
    s.revert(None, RevertTo::Ai);
    assert_eq!(
        setting(&s, "infill"),
        json!([20.0, "ai", "Holds the lid up."])
    );
    s.revert(None, RevertTo::Preset);
    let state = s.state(&registry()).unwrap();
    assert!(state.settings.iter().all(|s| s.source == Source::Preset));
}

#[test]
fn an_unsafe_edit_stays_and_comes_back_with_a_fix() {
    let mut s = Session::new(&registry(), K2);
    let found = edit(&mut s, json!({"chamberTemp": 50}));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rule, Rule::ChamberTemp);
    assert_eq!(setting(&s, "chamberTemp"), json!([50.0, "user", null]));
    // The AI leaves it too, and says the same.
    let reply = tune(&mut s, json!({"goal": "balanced"}));
    assert_eq!(reply.warnings, found);
    assert_eq!(setting(&s, "chamberTemp")[0], 50.0);
    s.fix(&registry(), Rule::ChamberTemp).unwrap();
    assert_eq!(
        setting(&s, "chamberTemp"),
        json!([35.0, "ai", found[0].message])
    );
    assert_eq!(s.state(&registry()).unwrap().warnings, []);
    // A second click finds nothing to do.
    s.fix(&registry(), Rule::ChamberTemp).unwrap();
    assert_eq!(setting(&s, "chamberTemp")[0], 35.0);
}

#[test]
fn unsafe_ai_values_are_put_right_before_they_land() {
    let mut s = Session::new(&registry(), K2);
    let reply = tune(
        &mut s,
        json!({"settings": [
            {"key": "nozzleTemp", "value": 300, "why": "Melts faster."},
            {"key": "chamberTemp", "value": 60, "why": "Less warping."},
            {"key": "infill", "value": 20, "why": "Stiffer."},
        ]}),
    );
    assert_eq!(reply.adjusted, [
        "A 300 °C nozzle is too hot for PLA, which prints from 180 to 240 °C.",
        "A 60 °C chamber is too warm for PLA. It goes soft in the extruder and clogs above 35 °C.",
    ].map(String::from).into_iter().rev().collect::<Vec<_>>());
    assert_eq!(setting(&s, "nozzleTemp"), json!([220.0, "preset", null]));
    assert_eq!(setting(&s, "chamberTemp")[0], 35.0);
    assert_eq!(reply.warnings, []);
}

#[test]
fn a_bad_request_changes_nothing() {
    let mut s = Session::new(&registry(), K2);
    let before = s.state(&registry()).unwrap();
    for (request, why) in [
        (
            json!([{"key": "infill", "value": 20, "why": "Stiffer."}, {"key": "walls", "value": 99, "why": "Solid."}]),
            "Walls must be from 1 to 20.",
        ),
        (
            json!([{"key": "infill", "value": 20, "why": " "}]),
            "Say why Infill should change.",
        ),
    ] {
        let request = serde_json::from_value(json!({"settings": request})).unwrap();
        assert_eq!(s.tune(&registry(), request).unwrap_err(), why);
    }
    let edits = BTreeMap::from([(SettingKey::Seam, Some("left".into()))]);
    assert!(s.edit(&registry(), edits).is_err());
    assert_eq!(s.state(&registry()).unwrap(), before);
}

#[test]
fn tpu_moves_to_the_side_spool_and_skips_calibration() {
    let mut s = Session::new(&registry(), K2);
    let tpu = |keep_slots| {
        let mut next = Session::new(&registry(), K2).selection;
        next.filaments[0].name = TPU.into();
        next.filaments[0].slot = Some("A1".into());
        next.keep_slots = keep_slots;
        next
    };
    s.select(&registry(), tpu(false)).unwrap();
    assert_eq!(s.selection.filaments[0].slot.as_deref(), Some("Side spool"));
    assert_eq!(setting(&s, "calibration")[0], false);
    // The person's own slot stays and is a warning with a fix.
    s.select(&registry(), tpu(true)).unwrap();
    let rules = |s: &Session| -> Vec<Rule> {
        s.state(&registry())
            .unwrap()
            .warnings
            .iter()
            .map(|w| w.rule)
            .collect()
    };
    assert_eq!(rules(&s), [Rule::TpuInCfs]);
    s.fix(&registry(), Rule::TpuInCfs).unwrap();
    assert_eq!(s.selection.filaments[0].slot.as_deref(), Some("Side spool"));
    assert_eq!(rules(&s), []);
    // The flow meant for PLA never reaches the TPU beside it.
    let mut both = tpu(false);
    both.filaments.insert(
        0,
        SessionFilament {
            name: PLA.into(),
            ..SessionFilament::default()
        },
    );
    s.select(&registry(), both).unwrap();
    edit(&mut s, json!({"maxFlow": 18}));
    let base = s.base(&registry()).unwrap();
    let job = s.effective(&base).unwrap();
    assert_eq!(
        job.filament_setting(SettingKey::MaxFlow, 0),
        Some(18.0.into())
    );
    assert_eq!(
        job.filament_setting(SettingKey::MaxFlow, 1),
        Some(3.0.into())
    );
}

#[test]
fn a_new_printer_keeps_the_persons_settings_it_can_take() {
    let mut s = Session::new(&registry(), K2);
    edit(&mut s, json!({"walls": 6, "chamberTemp": 30}));
    tune(
        &mut s,
        json!({"settings": [{"key": "infill", "value": 20, "why": "Stiffer."}]}),
    );
    let mut same = s.selection.clone();
    same.supports = true;
    assert_eq!(s.select(&registry(), same).unwrap(), Vec::<String>::new());
    assert_eq!(setting(&s, "infill")[1], "ai");
    let ender = Session::new(&registry(), ENDER).selection;
    assert_eq!(
        s.select(&registry(), ender).unwrap(),
        ["Chamber temperature went back to the preset. This printer doesn't control its chamber temperature."]
    );
    assert_eq!(setting(&s, "walls"), json!([6.0, "user", null]));
    assert_eq!(setting(&s, "infill")[1], "preset");
}

#[test]
fn a_printer_that_is_no_k2_works_from_the_model_to_the_slice() {
    let dir = Scratch::new().unwrap();
    let config = &dir.0;
    let path = arm(config, "arm.stl");
    let find = |_: &str| Ok(path.clone());
    with(config, |session, registry| {
        let mut next = Session::new(registry, ENDER).selection;
        next.model = Some("arm.stl".into());
        session.select(registry, next)
    })
    .unwrap();
    let state = measure(config, &find).unwrap();
    assert_eq!(state.capabilities.bed_size_mm, Some([220.0, 220.0, 250.0]));
    assert!(!state.capabilities.has_cfs);
    let shape = state.analysis.as_ref().unwrap();
    assert_eq!(shape.size_mm, [40.0, 10.0, 30.0]);
    assert_eq!(shape.overhangs.unsupported_area_mm2, 300.0);
    assert_eq!(state.warnings[0].rule, Rule::Supports);

    let (reply, state) = with(config, |session, registry| {
        session.tune(
            registry,
            TuneRequest {
                goal: Some(Goal::Strength),
                ..TuneRequest::default()
            },
        )
    })
    .unwrap();
    let applied: Vec<String> = reply.applied.iter().map(|c| c.key.name()).collect();
    for key in [
        "walls",
        "infill",
        "infillPattern",
        "supports",
        "supportInterfaceLayers",
    ] {
        assert!(applied.contains(&key.to_string()), "{key}: {applied:?}");
    }
    assert_eq!(reply.warnings, []);
    let state_json = json!(state).to_string();
    assert!(!state_json.contains("K2"), "{state_json}");

    // What the page then slices with.
    let mut profiles = registry()
        .resolve(
            ENDER,
            Some(&state.selection.process),
            &[&state.selection.filaments[0].name],
        )
        .unwrap();
    profiles.tune(Tuning::default(), &[]).unwrap();
    let changed: Overrides = state
        .settings
        .iter()
        .filter(|s| s.source != Source::Preset)
        .filter_map(|s| Some((s.key, s.value.clone()?)))
        .collect();
    apply(&mut profiles, &changed).unwrap();
    assert_eq!(profiles.setting(SettingKey::Supports), Some(true.into()));
    assert_eq!(profiles.setting(SettingKey::Walls), Some(5.0.into()));
    assert_eq!(build_volume(config).unwrap(), [220.0, 220.0, 250.0]);
    assert_eq!(printer_in_use(config).unwrap().name, "Ender-3 V2");
}

#[test]
fn only_real_changes_move_the_revision() {
    let dir = Scratch::new().unwrap();
    let look = || with(&dir.0, |_, _| Ok(())).unwrap().1.revision;
    assert_eq!((look(), look()), (1, 1));
    let edits = || BTreeMap::from([(SettingKey::Walls, Some(4.0.into()))]);
    let set = || with(&dir.0, |s, r| s.edit(r, edits())).unwrap().1.revision;
    assert_eq!((set(), set()), (2, 2));
    assert!(with(&dir.0, |_, _| Err::<(), _>("no".into())).is_err());
    assert_eq!(look(), 2);
}

#[test]
fn a_print_lab_preset_is_the_base_everything_else_goes_over() {
    let mut s = Session::new(&registry(), K2);
    let mut picked = s.selection().clone();
    picked.preset = Some("speed".into());
    picked.preset_settings = serde_json::from_value(json!({"walls": 3, "infill": 10})).unwrap();
    s.select(&registry(), picked).unwrap();
    assert_eq!(setting(&s, "walls"), json!([3.0, "preset", null]));
    tune(
        &mut s,
        json!({"settings": [{"key": "walls", "value": 4, "why": "The clip needs more."}]}),
    );
    assert_eq!(
        setting(&s, "walls"),
        json!([4.0, "ai", "The clip needs more."])
    );
    s.revert(None, RevertTo::Preset);
    assert_eq!(setting(&s, "walls"), json!([3.0, "preset", null]));
}

#[test]
fn the_ai_undoes_and_fixes_only_what_is_its_own() {
    let mut s = Session::new(&registry(), K2);
    tune(
        &mut s,
        json!({"settings": [
            {"key": "walls", "value": 4, "why": "Stiffer."},
            {"key": "infill", "value": 20, "why": "Stiffer."},
        ]}),
    );
    edit(&mut s, json!({"walls": 6, "chamberTemp": 50}));
    let kept = s.revert_own(None, RevertTo::Preset, &[]);
    assert_eq!(kept, [SettingKey::Walls, SettingKey::ChamberTemp]);
    assert_eq!(setting(&s, "walls"), json!([6.0, "user", null]));
    assert_eq!(setting(&s, "infill"), json!([15.0, "preset", null]));
    assert_eq!(
        s.fix_own(&registry(), Rule::ChamberTemp, &[]).unwrap_err(),
        format!(
            "The person set {} themselves. Ask them first, then name it in change_pinned.",
            SettingKey::ChamberTemp.label()
        )
    );
    assert_eq!(setting(&s, "chamberTemp")[0], 50.0);
    // Once the person asked for it, both go.
    s.fix_own(&registry(), Rule::ChamberTemp, &[SettingKey::ChamberTemp])
        .unwrap();
    assert_eq!(setting(&s, "chamberTemp")[0], 35.0);
    let walls = [SettingKey::Walls];
    assert_eq!(s.revert_own(Some(&walls), RevertTo::Ai, &walls), []);
    assert_eq!(setting(&s, "walls"), json!([2.0, "preset", null]));

    let mut tpu = s.selection.clone();
    tpu.filaments[0].name = TPU.into();
    tpu.filaments[0].slot = Some("Extruder 1".into());
    tpu.keep_slots = true;
    s.select(&registry(), tpu.clone()).unwrap();
    let said = s.fix_own(&registry(), Rule::TpuInCfs, &[]).unwrap_err();
    assert_eq!(
        said,
        "The person picked the slots themselves. Tell them about \"Use the side spool\" on the Slicer tab."
    );
    tpu.keep_slots = false;
    s.select(&registry(), tpu).unwrap();
    assert_eq!(s.selection.filaments[0].slot.as_deref(), Some("Side spool"));
}

#[test]
fn a_measured_pressure_advance_leaves_calibration_off() {
    let mut s = Session::new(&registry(), K2);
    edit(&mut s, json!({"calibration": true}));
    let mut next = s.selection.clone();
    next.filaments[0].pressure_advance = Some(0.036);
    s.select(&registry(), next).unwrap();
    assert_eq!(
        s.ready(&registry())
            .unwrap()
            .setting(SettingKey::Calibration),
        Some(false.into())
    );
}

#[test]
fn an_untouched_session_follows_the_first_printer_the_person_saves() {
    let dir = Scratch::new().unwrap();
    let show = |session: &mut Session, _: &ProfileRegistry| {
        session.show_tab("viewport".into());
        Ok(())
    };
    let (_, opened) = with(&dir.0, show).unwrap();
    assert_eq!(opened.selection.machine, K2);
    let mut fleet = crate::creality::Fleet::default();
    fleet.put(
        serde_json::from_value(json!({"name": "Ender-3 V2", "link": {"lan": {"ip": "192.0.2.7"}}}))
            .unwrap(),
    );
    fleet.save(&dir.0).unwrap();
    assert_eq!(machine_in_use(&dir.0, &registry()), ENDER);
    assert_eq!(build_volume(&dir.0).unwrap(), [220.0, 220.0, 250.0]);
    let (_, now) = with(&dir.0, |_, _| Ok(())).unwrap();
    assert_eq!(now.selection.machine, ENDER);
    assert_eq!(now.active_tab.as_deref(), Some("viewport"));
    // What the person picks on the page stays.
    let pick = |session: &mut Session, registry: &ProfileRegistry| {
        session.select(registry, Session::new(registry, K2).selection)
    };
    with(&dir.0, pick).unwrap();
    assert_eq!(machine_in_use(&dir.0, &registry()), K2);
}

#[test]
fn the_model_a_printer_reports_and_the_persons_choice_outlive_a_restart() {
    const K2_PRO: &str = "Creality K2 Pro 0.4 nozzle";
    let dir = Scratch::new().unwrap();
    let restart = || {
        sessions().as_mut().unwrap().remove(&dir.0);
    };
    let mut fleet = crate::creality::Fleet::default();
    fleet.put(
        serde_json::from_value(
            json!({"name": "Shop printer", "link": {"lan": {"ip": "192.0.2.7"}}}),
        )
        .unwrap(),
    );
    fleet.save(&dir.0).unwrap();
    let link = &fleet.printers[0].link;
    assert_eq!(machine_in_use(&dir.0, &registry()), K2);
    // Opening the page sends back the printer it was given.
    let open = |session: &mut Session, registry: &ProfileRegistry| {
        session.select(registry, session.selection.clone())
    };
    with(&dir.0, open).unwrap();
    restart();

    crate::print3d::profiles::remember_model(&dir.0, link, "F012").unwrap();
    assert_eq!(machine_in_use(&dir.0, &registry()), K2_PRO);
    let (_, opened) = with(&dir.0, open).unwrap();
    assert_eq!(opened.selection.machine, K2_PRO);

    with(&dir.0, |session, registry| {
        session.select(registry, Session::new(registry, ENDER).selection)
    })
    .unwrap();
    restart();
    assert_eq!(machine_in_use(&dir.0, &registry()), ENDER);
    let (_, reopened) = with(&dir.0, |_, _| Ok(())).unwrap();
    assert_eq!(reopened.selection.machine, ENDER);
}

#[test]
fn a_cold_bed_is_a_value_and_not_a_gap() {
    let mut session = Session::new(&registry(), K2);
    let reply = tune(
        &mut session,
        json!({"settings": [{"key": "bedTemp", "value": 0, "why": "This plate grips cold."}]}),
    );
    assert_eq!(reply.applied[0].to, Some(0.0.into()));
    assert_eq!(
        setting(&session, "bedTemp"),
        json!([0.0, "ai", "This plate grips cold."])
    );
}

#[test]
fn another_slicer_drops_only_the_ai_values_it_cannot_take() {
    let dir = Scratch::new().unwrap();
    engines::set_default(&dir.0, EngineId::OrcaSlicer).unwrap();
    let request = json!({"settings": [
        {"key": "ironing", "value": "top", "why": "The lid shows."},
        {"key": "infill", "value": 25, "why": "It carries a load."},
    ]});
    with(&dir.0, |s, r| {
        s.tune(r, serde_json::from_value(request).unwrap())
    })
    .unwrap();
    engines::set_default(&dir.0, EngineId::PrusaSlicer).unwrap();
    let (profiles, state) = with(&dir.0, |s, r| s.ready(r)).unwrap();
    let from_ai: Vec<String> = state
        .settings
        .iter()
        .filter(|s| s.source == Source::Ai)
        .map(|s| s.key.name())
        .collect();
    assert_eq!(from_ai, ["infill"]);
    let prusa = EngineTarget::pinned(EngineId::PrusaSlicer);
    assert_eq!(
        profiles.setting_for(prusa, SettingKey::Infill),
        Some(25.0.into())
    );
    assert_eq!(
        profiles
            .process
            .get("fill_density")
            .and_then(|v| v.as_str()),
        Some("25%")
    );
    assert_eq!(
        profiles.setting(SettingKey::Ironing),
        Some("none".into()),
        "the preset's"
    );
}

#[test]
fn values_tuned_before_the_slicer_tab_opens_are_there_when_it_does() {
    let dir = Scratch::new().unwrap();
    let show = |model: &str| {
        let model = model.to_string();
        with(&dir.0, |s, r| s.show_model(r, model)).unwrap().1
    };
    assert_eq!(
        show("part.stl").selection.model.as_deref(),
        Some("part.stl")
    );
    let request = json!({"settings": [{"key": "walls", "value": 4, "why": "It carries a load."}]});
    let (_, tuned) = with(&dir.0, |s, r| {
        s.tune(r, serde_json::from_value(request).unwrap())
    })
    .unwrap();
    let walls = |state: &SlicerSessionState| {
        let walls = state.settings.iter().find(|s| s.key == SettingKey::Walls);
        walls.unwrap().source
    };

    let opened = tuned.selection.clone();
    let (_, state) = with(&dir.0, |s, r| s.select(r, opened)).unwrap();
    assert_eq!(walls(&state), Source::Ai);
    assert_eq!(walls(&show("part.stl")), Source::Ai);
    // They were for that model.
    let other = show("other.stl");
    assert_eq!(other.selection.model.as_deref(), Some("other.stl"));
    assert_eq!(walls(&other), Source::Preset);
}

/// A folder whose ledger has one spool in A1 of the printer Shop, with a print
/// off it that turned out like each of `outcomes`.
fn rated(material: &str, outcomes: &[&str]) -> Scratch {
    let dir = Scratch::new().unwrap();
    let jobs: Vec<Value> = (0..outcomes.len())
        .map(|n| {
            json!({
                "printer": "Shop", "key": format!("moonraker:{n}:{n}"), "file": "a.gcode",
                "name": "a.gcode", "end": "finished", "cause": null, "started": n, "ended": n + 9,
                "printSecs": 9, "uses": [], "fileKept": false, "bytes": null,
                "spent": [{"tool": 0, "material": material, "color": "#112233", "grams": 9.0,
                    "from": "slicer", "taken": {"spool": "s", "grams": 9.0, "atMs": 1}}],
            })
        })
        .collect();
    let ledger = json!({
        "spools": [{"id": "s", "name": "Stardust", "material": material, "color": "#112233",
            "grams": 500.0, "printer": "Shop", "slot": {"boxId": 1, "slotId": 0}}],
        "jobs": jobs,
    });
    std::fs::write(dir.0.join(print_ledger::LEDGER_FILE), ledger.to_string()).unwrap();
    for (n, outcome) in outcomes.iter().enumerate() {
        let outcome = serde_json::from_value(json!(outcome)).unwrap();
        let key = format!("moonraker:{n}:{n}");
        print_ledger::rate(&dir.0, "Shop", &key, Some(outcome), n as u64 + 1).unwrap();
    }
    dir
}

fn balanced(dir: &Path, filament: &str) -> (TuneReply, SlicerSessionState) {
    with(dir, |s, r| {
        let mut next = s.selection().clone();
        next.machine = K2.into();
        next.process = "0.20mm Standard @Creality K2 Plus 0.4 nozzle".into();
        next.printer = Some("Shop".into());
        next.filaments = vec![SessionFilament {
            name: filament.into(),
            slot: Some("A1".into()),
            ..SessionFilament::default()
        }];
        s.select(r, next)
    })
    .unwrap();
    let request = json!({"goal": "balanced"});
    super::tune(dir, serde_json::from_value(request).unwrap()).unwrap()
}

fn of(state: &SlicerSessionState, key: SettingKey) -> (Option<f64>, Source, Option<String>) {
    let s = state.settings.iter().find(|s| s.key == key).unwrap();
    let number = s.value.as_ref().and_then(SettingValue::number);
    (number, s.source, s.why.clone())
}

#[test]
fn a_stringy_spool_pulls_back_further_the_next_time_it_is_tuned() {
    let (clean, before) = balanced(&rated("PLA", &["great"]).0, PLA);
    assert_eq!(clean.learned, Vec::<String>::new());
    assert_eq!(
        of(&before, SettingKey::Retraction),
        (None, Source::Preset, None)
    );

    let stringy = rated("PLA", &["stringing", "stringing"]);
    let (reply, after) = balanced(&stringy.0, PLA);
    assert_eq!(
        reply.learned,
        ["Stardust had stringing on 2 recent prints, so this tune allows for it."]
    );
    let why = "Stardust had stringing on 2 recent prints. Pulling back further before a move leaves less to ooze.";
    assert_eq!(
        of(&after, SettingKey::Retraction),
        (Some(1.1), Source::Ai, Some(why.into()))
    );

    // Set by hand, it stays, and the lesson waits below it.
    let pin = [(SettingKey::Retraction, Some(0.5.into()))];
    with(&stringy.0, |s, r| s.edit(r, pin.into_iter().collect())).unwrap();
    let (reply, pinned) = balanced(&stringy.0, PLA);
    assert_eq!(of(&pinned, SettingKey::Retraction).0, Some(0.5));
    assert_eq!(of(&pinned, SettingKey::Retraction).1, Source::User);
    let kept: Vec<_> = reply
        .kept_user
        .iter()
        .map(|k| (k.key, &k.suggested))
        .collect();
    assert_eq!(kept, [(SettingKey::Retraction, &SettingValue::Number(1.1))]);
}

#[test]
fn a_material_that_warped_keeps_a_brim_and_a_bed_within_what_it_takes() {
    let (_, state) = balanced(&rated("PLA", &["warping"]).0, PLA);
    assert_eq!(of(&state, SettingKey::BrimWidth).0, Some(8.0));
    let brim = state
        .settings
        .iter()
        .find(|s| s.key == SettingKey::BrimType);
    assert_eq!(brim.unwrap().value, Some("outer".into()));

    // Three poor starts ask for ten degrees more, and the checks still hold.
    let (reply, state) = balanced(&rated("PLA", &["adhesion"; 3]).0, PLA);
    let bed = of(&state, SettingKey::BedTemp).0.unwrap();
    assert!((50.0..=70.0).contains(&bed), "{bed}");
    assert!(!reply.warnings.iter().any(|w| w.severity == Severity::Block));
}

#[test]
fn a_ledger_that_cannot_be_read_does_not_stop_a_tune() {
    let dir = Scratch::new().unwrap();
    std::fs::write(dir.0.join(print_ledger::LEDGER_FILE), "not json").unwrap();
    let (reply, _) = balanced(&dir.0, PLA);
    assert_eq!(
        reply.adjusted,
        ["The filament ledger can't be read. Past prints weren't considered."]
    );
}

#[test]
fn four_color_bands_from_the_ai_bring_their_filaments_and_survive_a_goal() {
    let mut s = Session::new(&registry(), K2);
    let bands =
        json!([{"z": 5.0, "filament": 2}, {"z": 10.0, "filament": 3}, {"z": 15.0, "filament": 4}]);
    tune(
        &mut s,
        json!({"settings": [{"key": "colorChanges", "value": bands, "why": "Four stripes."}]}),
    );
    let names: Vec<&str> = s
        .selection()
        .filaments
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, [s.selection().filaments[0].name.as_str(); 4]);

    // The Slicer tab opens with one filament and finds all four.
    let mut opened = s.selection().clone();
    opened.filaments.truncate(1);
    s.select(&registry(), opened).unwrap();
    assert_eq!(s.selection().filaments.len(), 4);
    tune(&mut s, json!({"goal": "balanced"}));
    assert_eq!(
        setting(&s, "colorChanges"),
        json!([bands, "ai", "Four stripes."])
    );

    // Taking a filament away takes the bands that need it.
    let mut fewer = s.selection().clone();
    fewer.filaments.truncate(3);
    s.select(&registry(), fewer).unwrap();
    assert_eq!(setting(&s, "colorChanges"), json!([[], "preset", null]));
}

#[test]
fn cfs_slot_and_color_sync_keeps_ai_color_bands() {
    let mut s = Session::new(&registry(), K2);
    let bands =
        json!([{"z": 5.0, "filament": 2}, {"z": 10.0, "filament": 3}, {"z": 15.0, "filament": 4}]);
    tune(
        &mut s,
        json!({"settings": [{"key": "colorChanges", "value": bands, "why": "Four stripes."}]}),
    );
    assert_eq!(s.selection().filaments.len(), 4);

    // The UI assigns CFS slots, loaded materials, and colors after Auto-Tune
    // adds the band filaments. That routing must not wipe ColorChanges.
    let mut routed = s.selection().clone();
    for (i, filament) in routed.filaments.iter_mut().enumerate() {
        filament.slot = Some(format!("A{}", i + 1));
        filament.loaded = Some("PLA".into());
        filament.color = Some(format!("#{:02x}{:02x}{:02x}", i * 40, 80, 120));
    }
    routed.keep_slots = true;
    s.select(&registry(), routed).unwrap();
    assert_eq!(
        setting(&s, "colorChanges"),
        json!([bands, "ai", "Four stripes."])
    );
    assert_eq!(
        s.selection().filaments[0].slot.as_deref(),
        Some("A1"),
        "slot sync must stick"
    );
}

fn nested_star(gap: f64) -> ModelAnalysis {
    use crate::print3d::model_analysis::{
        Bridges, FlatUndersides, Joints, Overhangs, Stance, Thin,
    };
    ModelAnalysis {
        size_mm: [28.0, 28.0, 40.0],
        fits_bed: Some(true),
        fits_bed_rotated: Some(true),
        triangles: 96,
        bodies: 4,
        floating_bodies: 0,
        filaments: 1,
        overhangs: Overhangs::default(),
        flat_undersides: FlatUndersides::default(),
        bridges: Bridges::default(),
        stance: Stance {
            contact_area_mm2: 400.0,
            smallest_contact_mm2: 16.0,
            base_width_mm: 4.0,
            height_mm: 40.0,
            height_to_base: 10.0,
            longest_side_mm: 28.0,
        },
        thin: Thin::default(),
        joints: Joints {
            print_in_place: gap < 0.6,
            tightest_gap_mm: (gap < 0.6).then_some(gap),
            bed_islands: 4,
            smallest_layer1_gap_mm: Some(gap),
            articulated: true,
        },
        mesh_issues: Default::default(),
        sloped_top_area_mm2: 0.0,
        per_plate: Vec::new(),
    }
}

#[test]
fn quality_auto_keeps_nested_ring_gaps_open() {
    let mut s = Session::new(&registry(), K2);
    s.see_shape(nested_star(1.5));
    let reply = tune(&mut s, json!({"goal": "quality"}));
    assert_eq!(setting(&s, "brimType")[0], json!("none"));
    assert!(
        of(&s.state(&registry()).unwrap(), SettingKey::ElephantFoot)
            .0
            .unwrap()
            >= 0.15
    );
    assert_eq!(setting(&s, "calibration")[0], json!(true));
    let brim = setting(&s, "brimType");
    let why = brim[2].as_str().unwrap_or("");
    assert!(
        why.contains("need to move")
            || s.state(&registry())
                .unwrap()
                .analysis
                .unwrap()
                .joints
                .articulated,
        "{why} {:?}",
        reply.applied
    );
    assert!(!reply.warnings.iter().any(|w| w.severity == Severity::Block));
    let ready = s.ready(&registry()).unwrap();
    assert_eq!(ready.setting(SettingKey::BrimType), Some("none".into()));
    assert!(ready.first_layer_line_width() > 0.0);
}

#[test]
fn a_learned_brim_does_not_fill_articulated_gaps() {
    let dir = rated("PLA", &["warping"]);
    with(&dir.0, |s, r| {
        let mut next = s.selection().clone();
        next.machine = K2.into();
        next.process = "0.20mm Standard @Creality K2 Plus 0.4 nozzle".into();
        next.printer = Some("Shop".into());
        next.filaments = vec![SessionFilament {
            name: PLA.into(),
            slot: Some("A1".into()),
            ..SessionFilament::default()
        }];
        s.select(r, next)?;
        s.see_shape(nested_star(1.5));
        Ok(())
    })
    .unwrap();
    let (_, state) = super::tune(
        &dir.0,
        serde_json::from_value(json!({"goal": "quality"})).unwrap(),
    )
    .unwrap();
    let brim = state
        .settings
        .iter()
        .find(|s| s.key == SettingKey::BrimType)
        .unwrap();
    assert_eq!(brim.value, Some("none".into()));
}

#[test]
fn a_pinned_brim_on_nested_rings_stays_with_a_note() {
    let mut s = Session::new(&registry(), K2);
    s.see_shape(nested_star(1.5));
    edit(&mut s, json!({"brimType": "outer"}));
    let reply = tune(&mut s, json!({"goal": "quality"}));
    assert_eq!(setting(&s, "brimType")[0], json!("outer"));
    assert_eq!(setting(&s, "brimType")[1], json!("user"));
    assert!(reply
        .warnings
        .iter()
        .any(|w| w.rule == Rule::ArticulatedBrim && w.fix.is_none()));
    let ready = s.ready(&registry()).unwrap();
    assert_eq!(ready.setting(SettingKey::BrimType), Some("outer".into()));
}

#[test]
fn a_tight_nested_gap_warns_and_still_slices() {
    let mut s = Session::new(&registry(), K2);
    s.see_shape(nested_star(0.2));
    let reply = tune(&mut s, json!({"goal": "quality"}));
    assert!(reply.warnings.iter().any(|w| w.rule == Rule::Layer1Gaps));
    assert!(s.ready(&registry()).is_ok());
    // Auto-Tune raises elephant foot for a tight joint, and the gap warning
    // stays a reviewable fix rather than a silent extra change.
    assert_eq!(
        of(&s.state(&registry()).unwrap(), SettingKey::ElephantFoot).0,
        Some(0.2)
    );
    let warning = reply
        .warnings
        .iter()
        .find(|w| w.rule == Rule::Layer1Gaps)
        .unwrap();
    assert!(warning.message.contains("0.2 mm"));
    assert!(warning.message.contains("first-layer line width"));
    assert!(!warning.message.to_lowercase().contains("minimum"));
    assert!(warning.fix.is_none());
}

#[test]
fn a_filament_default_brim_stays_off_articulated_parts() {
    let mut s = Session::new(&registry(), K2);
    let mut next = s.selection().clone();
    next.brim = true;
    s.select(&registry(), next).unwrap();
    s.see_shape(nested_star(1.5));
    assert_eq!(
        s.ready(&registry()).unwrap().setting(SettingKey::BrimType),
        Some("none".into())
    );
}

#[test]
fn speed_preset_with_supports_turns_off_for_multi_island_pip() {
    let mut s = Session::new(&registry(), K2);
    let mut next = s.selection().clone();
    next.process = "0.24mm Draft @Creality K2 Plus 0.4 nozzle".into();
    next.supports = true;
    s.select(&registry(), next).unwrap();
    // Multi-island geometry alone (no keyword) must trip PIP detection.
    let mut islands = nested_star(0.75);
    islands.joints.articulated = false;
    islands.joints.print_in_place = false;
    islands.joints.bed_islands = 4;
    islands.bodies = 4;
    s.see_shape(islands);
    let ready = s.ready(&registry()).unwrap();
    assert_eq!(ready.raw_process_str("enable_support"), Some("0"));
    assert_eq!(ready.setting(SettingKey::Supports), Some(false.into()));
}

fn two_boxes(dir: &Path, gap: f64) -> PathBuf {
    let boxes = [
        slab_tris([10.0, 10.0, 8.0], [0.0; 3]),
        slab_tris([10.0, 10.0, 8.0], [10.0 + gap, 0.0, 0.0]),
    ];
    let mut text = String::from("solid boxes\n");
    for triangle in boxes.into_iter().flatten() {
        text.push_str("facet normal 0 0 0\nouter loop\n");
        for point in triangle {
            text.push_str(&format!("vertex {} {} {}\n", point[0], point[1], point[2]));
        }
        text.push_str("endloop\nendfacet\n");
    }
    text.push_str("endsolid boxes\n");
    let path = dir.join("boxes.stl");
    std::fs::write(&path, text).unwrap();
    path
}

fn slab_tris(size: [f64; 3], at: [f64; 3]) -> Vec<[[f64; 3]; 3]> {
    let mut out = Vec::new();
    for axis in 0..3 {
        for up in [false, true] {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let corner = |a: f64, b: f64| {
                let mut point = at;
                point[axis] += if up { size[axis] } else { 0.0 };
                point[u] += a * size[u];
                point[v] += b * size[v];
                point
            };
            let [a, b, c, d] = [
                corner(0.0, 0.0),
                corner(1.0, 0.0),
                corner(1.0, 1.0),
                corner(0.0, 1.0),
            ];
            out.extend(if up {
                [[a, b, c], [a, c, d]]
            } else {
                [[a, c, b], [a, d, c]]
            });
        }
    }
    out
}

#[test]
fn a_wider_brim_remeasures_whether_the_gaps_are_articulated() {
    let dir = Scratch::new().unwrap();
    let config = &dir.0;
    let path = two_boxes(config, 2.0);
    let find = |_: &str| Ok(path.clone());
    with(config, |session, registry| {
        let mut next = Session::new(registry, K2).selection;
        next.model = Some("boxes.stl".into());
        session.select(registry, next)?;
        session.edit(registry, [(SettingKey::BrimWidth, Some(1.0.into()))].into())?;
        Ok::<_, String>(())
    })
    .unwrap();
    let narrow = measure(config, &find).unwrap();
    let narrow = narrow.analysis.expect("measured");
    assert_eq!(narrow.joints.smallest_layer1_gap_mm, Some(2.0));
    assert!(!narrow.joints.articulated);

    with(config, |session, registry| {
        session.edit(registry, [(SettingKey::BrimWidth, Some(5.0.into()))].into())?;
        Ok::<_, String>(())
    })
    .unwrap();
    let wide = measure(config, &find).unwrap();
    let wide = wide.analysis.expect("remeasured");
    assert_eq!(wide.joints.smallest_layer1_gap_mm, Some(2.0));
    assert!(wide.joints.articulated);
}

#[test]
fn articulated_tpu_still_skips_calibration() {
    let mut s = Session::new(&registry(), K2);
    let mut next = s.selection().clone();
    next.filaments = vec![SessionFilament {
        name: TPU.into(),
        ..SessionFilament::default()
    }];
    s.select(&registry(), next).unwrap();
    s.see_shape(nested_star(1.5));
    tune(&mut s, json!({"goal": "quality"}));
    assert_eq!(setting(&s, "calibration")[0], json!(false));
}

#[test]
fn ai_review_subset_apply_revert_pin_undo_and_stale_discard() {
    use crate::print_ledger::{
        record_ai_review_decisions, ConfidenceLevel, Outcome, RESOLVED_GREAT_STREAK,
    };

    let reg = registry();
    let mut s = Session::new(&reg, K2);
    let mut sel = s.selection().clone();
    sel.model = Some("widget.stl".into());
    sel.printer = Some("Box".into());
    sel.filaments = vec![SessionFilament {
        name: PLA.into(),
        ..SessionFilament::default()
    }];
    s.select(&reg, sel).unwrap();
    tune(&mut s, json!({"goal": "balanced"}));

    let ctx = s
        .build_ai_review_context(&reg, Goal::Balanced, Some("strong"))
        .unwrap();
    let walls_curr = ctx.rules_effective.setting(SettingKey::Walls).unwrap();
    let infill_curr = ctx.rules_effective.setting(SettingKey::Infill).unwrap();
    let proposals = vec![
        ValidatedProposal {
            key: SettingKey::Walls,
            label: "Walls".into(),
            unit: "".into(),
            from: Some(walls_curr.clone()),
            value: SettingValue::Number(4.0),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Extra wall for strength.".into(),
            confidence: ConfidenceLevel::High,
            source: "local".into(),
        },
        ValidatedProposal {
            key: SettingKey::Infill,
            label: "Infill".into(),
            unit: "%".into(),
            from: Some(infill_curr),
            value: SettingValue::Number(25.0),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Denser infill supports load.".into(),
            confidence: ConfidenceLevel::Medium,
            source: "local".into(),
        },
    ];

    // Stale fingerprint is ignored.
    assert!(!s.stage_ai_review(
        "rev-stale".into(),
        "deadbeef",
        ReviewModelSource::Local,
        ReviewVerdict::Changes,
        proposals.clone(),
        vec![],
        vec![],
        Goal::Balanced,
        Some("strong".into()),
    ));
    assert!(s.staged_review().is_none());

    // Matching fingerprint stages proposals without changing settings yet.
    assert!(s.stage_ai_review(
        "rev-1".into(),
        &ctx.fingerprint,
        ReviewModelSource::Local,
        ReviewVerdict::Changes,
        proposals,
        vec![],
        vec![],
        Goal::Balanced,
        Some("strong".into()),
    ));
    assert_eq!(setting(&s, "walls")[0], json!(walls_curr));

    // Accept Walls + Pin Walls, reject Infill.
    let (reply, decisions, saved_pins, removed_pins, conflicts) = s
        .apply_ai_review_decisions(
            &reg,
            "rev-1",
            &[SettingKey::Walls],
            &[SettingKey::Infill],
            &[SettingKey::Walls],
            &[],
            1_000,
        )
        .unwrap();
    assert!(conflicts.is_empty());
    assert_eq!(reply.applied.len(), 1);
    assert_eq!(setting(&s, "walls")[0], json!(4.0));
    assert_eq!(saved_pins.len(), 1);
    assert!(removed_pins.is_empty());
    assert_eq!(decisions.len(), 2);
    assert!(
        decisions
            .iter()
            .find(|d| d.setting == SettingKey::Walls)
            .unwrap()
            .accepted
    );
    assert!(
        !decisions
            .iter()
            .find(|d| d.setting == SettingKey::Infill)
            .unwrap()
            .accepted
    );

    // Undo restores accepted_review AND removes pin created by rev-1.
    assert_eq!(s.undo_ai_review(), Some("rev-1".into()));
    assert_eq!(setting(&s, "walls")[0], json!(walls_curr));
    assert!(
        !s.state(&reg)
            .unwrap()
            .settings
            .iter()
            .find(|x| x.key == SettingKey::Walls)
            .unwrap()
            .pinned
    );

    // Re-stage & apply Walls without pin, then revert just Walls.
    assert!(s.stage_ai_review(
        "rev-2".into(),
        &ctx.fingerprint,
        ReviewModelSource::Local,
        ReviewVerdict::Changes,
        vec![ValidatedProposal {
            key: SettingKey::Walls,
            label: "Walls".into(),
            unit: "".into(),
            from: Some(walls_curr.clone()),
            value: SettingValue::Number(5.0),
            original_value: None,
            clamped: false,
            clamp_note: None,
            reason: "Extra wall.".into(),
            confidence: ConfidenceLevel::High,
            source: "local".into(),
        }],
        vec![],
        vec![],
        Goal::Balanced,
        Some("strong".into()),
    ));
    s.apply_ai_review_decisions(&reg, "rev-2", &[SettingKey::Walls], &[], &[], &[], 2_000)
        .unwrap();
    assert_eq!(setting(&s, "walls")[0], json!(5.0));
    assert!(s.revert_review_setting(SettingKey::Walls));
    assert_eq!(setting(&s, "walls")[0], json!(walls_curr));

    // Persistence + legacy numeric confidence + printer/filament isolation + 3-Great resolution.
    let dir = Scratch::new().unwrap();
    let legacy_json = json!({
        "spools": [],
        "resins": [],
        "jobs": [],
        "rated": []
    });
    std::fs::write(
        dir.0.join(print_ledger::LEDGER_FILE),
        legacy_json.to_string(),
    )
    .unwrap();
    assert!(print_ledger::load(&dir.0).unwrap().ai_reviews.is_empty());

    record_ai_review_decisions(&dir.0, &decisions).unwrap();
    // Idempotent retry does not duplicate.
    record_ai_review_decisions(&dir.0, &decisions).unwrap();
    let loaded = print_ledger::load(&dir.0).unwrap();
    assert_eq!(loaded.ai_reviews.len(), 2);

    // Legacy numeric confidence deserializes to Low/Medium/High.
    let low: ConfidenceLevel = serde_json::from_value(json!(0.2)).unwrap();
    let med: ConfidenceLevel = serde_json::from_value(json!(0.6)).unwrap();
    let high: ConfidenceLevel = serde_json::from_value(json!(0.9)).unwrap();
    assert_eq!(
        (low, med, high),
        (
            ConfidenceLevel::Low,
            ConfidenceLevel::Medium,
            ConfidenceLevel::High
        )
    );

    // Scoped strictly to printer + filament.
    let same_prefs = loaded.ai_review_preferences("Box", PLA, "PLA", None);
    assert_eq!(same_prefs.len(), 2);
    assert!(loaded
        .ai_review_preferences("OtherPrinter", PLA, "PLA", None)
        .is_empty());
    assert!(loaded
        .ai_review_preferences("Box", TPU, "TPU", None)
        .is_empty());

    // 2 skips in same direction suppress repetition.
    let mut skip2 = decisions
        .iter()
        .find(|d| d.setting == SettingKey::Infill)
        .unwrap()
        .clone();
    skip2.review_id = "rev-skip-2".into();
    skip2.at_ms = 2_000;
    record_ai_review_decisions(&dir.0, &[skip2]).unwrap();
    let prefs_after_2 = print_ledger::load(&dir.0)
        .unwrap()
        .ai_review_preferences("Box", PLA, "PLA", None);
    let infill_pref = prefs_after_2
        .iter()
        .find(|p| p.setting == SettingKey::Infill)
        .unwrap();
    assert!(!infill_pref.suppress_directions.is_empty());

    // 3 consecutive Great prints clear the older negative preference.
    let mut ledger = print_ledger::load(&dir.0).unwrap();
    for i in 0..RESOLVED_GREAT_STREAK {
        ledger.jobs.push(print_ledger::Job {
            printer: "Box".into(),
            job: crate::creality::PastJob {
                key: format!("job-{i}"),
                file: format!("job-{i}.gcode.3mf"),
                name: format!("job-{i}.gcode.3mf"),
                end: crate::creality::JobEnd::Finished,
                cause: None,
                started: 2900 + i as u64,
                ended: Some(3000 + i as u64),
                print_secs: None,
                file_kept: false,
                bytes: None,
                uses: vec![],
            },
            spent: vec![print_ledger::Use {
                need: crate::creality::ToolUse {
                    tool: 0,
                    material: Some("PLA".into()),
                    color: None,
                    grams: Some(10.0),
                    from: crate::creality::GramsFrom::Slicer,
                },
                taken: None,
                by_hand: false,
            }],
            ran_ms: None,
            over_ms: None,
            rating: Some(print_ledger::Rating {
                outcome: Outcome::Great,
                at_ms: 3_000 + i as u64 * 100,
                source: print_ledger::RatingSource::User,
            }),
        });
    }
    let resolved = ledger.ai_review_preferences("Box", PLA, "PLA", None);
    let infill_resolved = resolved
        .iter()
        .find(|p| p.setting == SettingKey::Infill)
        .unwrap();
    assert!(infill_resolved.resolved_by_great);
    assert!(infill_resolved.suppress_directions.is_empty());
}

#[test]
fn saved_pins_restore_only_for_the_same_library_model_and_printer() {
    let dir = Scratch::new().unwrap();
    let config = &dir.0;
    let open = |model: &str, printer: &str| {
        with(config, |s, r| {
            let mut next = Session::new(r, K2).selection;
            next.model = Some(model.into());
            next.printer = Some(printer.into());
            s.select(r, next)
        })
        .unwrap()
        .1
    };
    let pin = |value| with(config, |s, r| s.pin(config, r, SettingKey::Walls, value)).unwrap();
    let restart = || {
        sessions().as_mut().unwrap().remove(config);
    };
    open("arm.stl", "Shop");
    pin(Some(6.0.into()));
    for _ in 0..2 {
        let (job, _) = with(config, |s, r| {
            s.tune(r, TuneRequest::default())?;
            s.ready(r)
        })
        .unwrap();
        assert_eq!(job.setting(SettingKey::Walls), Some(6.0.into()));
    }
    restart();
    assert!(open("leg.stl", "Shop").pins.is_empty());
    assert!(open("arm.stl", "Second").pins.is_empty());
    assert_eq!(open("arm.stl", "Shop").pins, vec![SettingKey::Walls]);
    pin(None);
    restart();
    assert!(open("arm.stl", "Shop").pins.is_empty());
    print_ledger::set_pin(
        config,
        "arm.stl",
        "Shop",
        SettingKey::Walls,
        Some(999.0.into()),
    )
    .unwrap();
    restart();
    let state = open("arm.stl", "Shop");
    assert!(state.invalid_pins.contains_key(&SettingKey::Walls));
    assert!(!state.settings.iter().any(|s| s.source == Source::User));
    pin(None);
}

#[test]
fn measured_spool_applies_only_to_its_own_slot_and_clears_on_reload() {
    use print_ledger::{Calibration, PaSource, SizeUnit, Spool};
    let mut session = Session::new(&registry(), K2);
    let mut next = session.selection.clone();
    next.printer = Some("Shop".into());
    next.filaments = ["first", "second"]
        .map(|id| SessionFilament {
            name: PLA.into(),
            spool_id: Some(id.into()),
            ..Default::default()
        })
        .to_vec();
    session.select(&registry(), next).unwrap();
    let entry = Calibration {
        printer: "Shop".into(),
        nozzle: 0.4,
        material: "PLA".into(),
        pressure_advance: Some(0.036),
        pa_source: Some(PaSource::UserMeasured),
        flow_ratio: Some(0.98),
        max_volumetric_speed: Some(14.0),
        shrinkage_pct: Some(94.0),
        size_unit: Some(SizeUnit::MeasuredPercent),
        ..Default::default()
    };
    let ledger = Ledger {
        spools: vec![Spool {
            id: "second".into(),
            material: "PLA".into(),
            calibrations: vec![entry],
            ..Default::default()
        }],
        ..Default::default()
    };
    session.remember(&registry(), &ledger);
    tune(&mut session, json!({}));
    let job = session.ready(&registry()).unwrap();
    assert!(!job.measured_pa(0));
    assert!(job.measured_pa(1));
    assert_eq!(job.self_test(), crate::creality::SelfTest::Off);
    assert_eq!(
        job.filament_setting(SettingKey::FilamentFlowRatio, 1),
        Some(0.98.into())
    );
    assert_eq!(
        job.filament_setting(SettingKey::FilamentShrink, 1),
        Some(94.0.into())
    );
    assert_eq!(
        job.filament_setting(SettingKey::MaxFlow, 1),
        Some(14.0.into())
    );
    session.remember(&registry(), &Ledger::default());
    let cleared = session.ready(&registry()).unwrap();
    assert!(!cleared.measured_pa(1));
    assert_eq!(cleared.self_test(), crate::creality::SelfTest::On);
}

#[test]
fn failed_pin_save_keeps_this_sessions_value() {
    let dir = Scratch::new().unwrap();
    let file = dir.0.join("not-a-directory");
    std::fs::write(&file, b"existing").unwrap();
    let mut session = Session::new(&registry(), K2);
    session.selection.model = Some("arm.stl".into());
    session
        .pin(&file, &registry(), SettingKey::Walls, Some(6.0.into()))
        .unwrap();
    let state = session.state(&registry()).unwrap();
    assert!(state.save_error.is_some());
    assert_eq!(setting(&session, "walls")[0], json!(6.0));
}

#[test]
fn ai_cannot_supply_a_measurement_or_opt_out_of_printer_calibration() {
    let mut session = Session::new(&registry(), K2);
    assert!(serde_json::from_value::<TuneRequest>(
        json!({"settings":[{"key":"pressureAdvance","value":0.036,"why":"Guess"}]})
    )
    .is_err());
    let reply = tune(
        &mut session,
        json!({"settings":[{"key":"calibration","value":false,"why":"Guess"}]}),
    );
    assert!(!reply.adjusted.is_empty());
    let job = session.ready(&registry()).unwrap();
    assert!(!job.measured_pa(0));
    assert_eq!(job.self_test(), crate::creality::SelfTest::On);
}

#[test]
fn print_in_place_model_skips_learned_brim_and_emits_note() {
    let dir = rated("PLA", &["adhesion", "warping"]);
    with(&dir.0, |s, r| {
        let mut next = s.selection().clone();
        next.machine = K2.into();
        next.process = "0.20mm Standard @Creality K2 Plus 0.4 nozzle".into();
        next.printer = Some("Shop".into());
        next.filaments = vec![SessionFilament {
            name: PLA.into(),
            slot: Some("A1".into()),
            ..SessionFilament::default()
        }];
        s.select(r, next)?;
        let mut pip = nested_star(0.2);
        pip.joints.articulated = false;
        pip.joints.print_in_place = true;
        s.see_shape(pip);
        Ok(())
    })
    .unwrap();
    let (reply, state) = super::tune(
        &dir.0,
        serde_json::from_value(json!({"goal": "balanced"})).unwrap(),
    )
    .unwrap();
    let brim = state
        .settings
        .iter()
        .find(|s| s.key == SettingKey::BrimType)
        .unwrap();
    assert_ne!(brim.value, Some("outer".into()));
    assert_eq!(brim.source, Source::Preset);
    assert!(
        reply
            .learned
            .iter()
            .any(|n| n.contains("print-in-place") && n.contains("Clean the bed")),
        "{:?}",
        reply.learned
    );
}

#[test]
fn selected_plate_is_what_measure_analyzes() {
    use std::io::Write;
    let dir = Scratch::new().unwrap();
    let config = &dir.0;
    let path = config.join("plates.3mf");
    let solid = |id: u32, size: [f64; 3]| {
        let [sx, sy, sz] = size;
        let faces = [
            [[0.0, 0.0, 0.0], [sx, 0.0, 0.0], [sx, sy, 0.0]],
            [[0.0, 0.0, 0.0], [sx, sy, 0.0], [0.0, sy, 0.0]],
            [[0.0, 0.0, sz], [sx, sy, sz], [sx, 0.0, sz]],
            [[0.0, 0.0, sz], [0.0, sy, sz], [sx, sy, sz]],
            [[0.0, 0.0, 0.0], [0.0, 0.0, sz], [sx, 0.0, sz]],
            [[0.0, 0.0, 0.0], [sx, 0.0, sz], [sx, 0.0, 0.0]],
            [[sx, 0.0, 0.0], [sx, 0.0, sz], [sx, sy, sz]],
            [[sx, 0.0, 0.0], [sx, sy, sz], [sx, sy, 0.0]],
            [[0.0, sy, 0.0], [sx, sy, 0.0], [sx, sy, sz]],
            [[0.0, sy, 0.0], [sx, sy, sz], [0.0, sy, sz]],
            [[0.0, 0.0, 0.0], [0.0, sy, 0.0], [0.0, sy, sz]],
            [[0.0, 0.0, 0.0], [0.0, sy, sz], [0.0, 0.0, sz]],
        ];
        let mut xml = format!(r#"<object id="{id}" type="model"><mesh><vertices>"#);
        for [x, y, z] in faces.iter().flatten() {
            xml.push_str(&format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#));
        }
        xml.push_str("</vertices><triangles>");
        for n in (0..faces.len()).map(|n| n * 3) {
            xml.push_str(&format!(
                r#"<triangle v1="{n}" v2="{}" v3="{}"/>"#,
                n + 1,
                n + 2
            ));
        }
        xml + "</triangles></mesh></object>"
    };
    let model = format!(
        r#"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>{}{}</resources><build><item objectid="1"/><item objectid="2"/></build></model>"#,
        solid(1, [20.0; 3]),
        solid(2, [360.0, 30.0, 10.0]),
    );
    let plate = |id: u32| {
        format!(
            r#"<plate><model_instance><metadata key="object_id" value="{id}"/><metadata key="instance_id" value="0"/></model_instance></plate>"#
        )
    };
    let settings = format!(
        r#"<config><object id="1"><part id="1" subtype="normal_part"/></object><object id="2"><part id="2" subtype="normal_part"/></object>{}{}</config>"#,
        plate(1),
        plate(2),
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        ("3D/3dmodel.model", &model),
        ("Metadata/model_settings.config", &settings),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let find = |_: &str| Ok(path.clone());
    with(config, |session, registry| {
        let mut next = Session::new(registry, K2).selection;
        next.model = Some("plates.3mf".into());
        next.selected_plate = Some(1);
        session.select(registry, next)
    })
    .unwrap();
    let state = measure(config, &find).unwrap();
    let shape = state.analysis.as_ref().expect("analysis");
    assert_eq!(shape.per_plate.len(), 2);
    assert_eq!(shape.size_mm, shape.per_plate[1].size_mm);
    assert_eq!(shape.size_mm, [360.0, 30.0, 10.0]);
    assert_eq!(shape.fits_bed, Some(false));
    assert_eq!(state.selection.selected_plate, Some(1));
}

#[test]
fn rotating_or_scaling_plate_clears_stale_ai_picks_and_analysis() {
    let mut s = Session::new(&registry(), K2);
    let mut initial = s.selection().clone();
    let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
    initial.plate = vec![PlacedModel {
        model: "part.stl".into(),
        matrix: identity,
        filament: None,
    }];
    s.select(&registry(), initial.clone()).unwrap();
    s.see_shape(nested_star(1.5));
    tune(
        &mut s,
        json!({"settings": [{"key": "walls", "value": 4, "why": "Test pick."}]}),
    );
    assert_eq!(setting(&s, "walls")[1], "ai");
    assert!(s.analysis().is_some());

    // Rotate 90° around Z.
    let mut rotated = initial;
    rotated.plate[0].matrix = [0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
    s.select(&registry(), rotated).unwrap();
    assert_eq!(setting(&s, "walls")[1], "preset");
    assert!(s.analysis().is_none());
}

#[test]
fn cover_removal_during_tune_is_recorded_in_reply_applied() {
    let mut s = Session::new(&registry(), K2);
    // Start with an AI nozzleTemp that is out of range for PLA (fix sets value to None -> removes AI pick).
    s.ai.insert(
        SettingKey::NozzleTemp,
        Pick {
            value: 300.0.into(),
            why: "Too hot.".into(),
        },
    );
    let reply = tune(
        &mut s,
        json!({"settings": [{"key": "infill", "value": 20, "why": "Stiffer."}]}),
    );
    assert!(
        reply.applied.iter().any(|c| c.key == SettingKey::NozzleTemp
            && c.from == Some(300.0.into())
            && c.to == Some(220.0.into())),
        "{:?}",
        reply.applied
    );
}

#[test]
fn bambu_session_state_shows_effective_filament_scarf_setting() {
    let mut s = Session::new(&registry(), K2);
    let mut next = s.selection().clone();
    next.filaments.push(SessionFilament {
        name: PLA.into(),
        ..SessionFilament::default()
    });
    s.select(&registry(), next).unwrap();
    s.set_engine_target(EngineTarget::new(
        EngineId::BambuStudio,
        super::super::profiles::EngineVersion::new(2, 9, 2),
    ));
    let mut base = s.base(&registry()).unwrap();
    base.process
        .insert("override_filament_scarf_seam_setting".into(), json!("0"));
    base.process.insert("seam_slope_type".into(), json!("none"));
    base.filaments[0].insert("filament_scarf_seam_type".into(), json!(["contour"]));
    base.filaments[1].insert("filament_scarf_seam_type".into(), json!(["none"]));
    let target = s.target();
    assert_eq!(
        base.filament_setting_for(target, SettingKey::ScarfSeam, 0),
        Some("external".into())
    );
    assert_eq!(
        base.filament_setting_for(target, SettingKey::ScarfSeam, 1),
        Some("none".into())
    );
}

#[test]
fn picker_records_diagnostic_when_skipping_out_of_range_value() {
    let registry = registry();
    let profiles = registry.resolve(K2, None, &[PLA]).unwrap();
    let capabilities = registry.capabilities(K2).unwrap();
    let job = Job {
        preset: &profiles,
        profiles: &profiles,
        filaments: &[],
        capabilities: &capabilities,
        analysis: None,
    };
    let mut p = crate::print3d::recommend::Picker {
        job: &job,
        picks: Picks::new(),
        learned_notes: Vec::new(),
        adjusted: Vec::new(),
    };
    // 0.8 mm layer height exceeds 0.4 mm nozzle.
    p.set(SettingKey::LayerHeight, 0.8, "Too thick.");
    assert!(p.picks.is_empty());
    assert_eq!(p.adjusted.len(), 1);
    assert!(
        p.adjusted[0].contains("Skipped Layer height"),
        "{:?}",
        p.adjusted
    );
}

#[test]
fn quality_speed_cap_preserves_slow_printer_and_caps_fast_printer_across_purposes() {
    let reg = registry();

    // AC-1 & AC-3: Ender-3 V2 (25 mm/s) stays at 25 with quality_speed_cap under all Purposes.
    let ender = "Creality Ender-3 V2 0.4 nozzle";
    let ender_process = "0.20mm Standard @Creality Ender3V2";
    for purpose in [
        Purpose::Standard,
        Purpose::Decorative,
        Purpose::Functional,
        Purpose::Articulated,
    ] {
        let mut s = Session::new(&reg, ender);
        let mut sel = s.selection().clone();
        sel.process = ender_process.into();
        sel.preset = Some("quality".into());
        sel.quality_speed_cap = true;
        sel.purpose = purpose;
        s.select(&reg, sel).unwrap();
        assert_eq!(
            setting(&s, "outerWallSpeed"),
            json!([25.0, "preset", null]),
            "{purpose:?}"
        );
    }

    // AC-2 & AC-3: K2 Plus (200 mm/s) drops to 80 with quality_speed_cap under all Purposes.
    for purpose in [
        Purpose::Standard,
        Purpose::Decorative,
        Purpose::Functional,
        Purpose::Articulated,
    ] {
        let mut s = Session::new(&reg, K2);
        let mut sel = s.selection().clone();
        sel.preset = Some("quality".into());
        sel.quality_speed_cap = true;
        sel.purpose = purpose;
        s.select(&reg, sel).unwrap();
        assert_eq!(
            setting(&s, "outerWallSpeed"),
            json!([80.0, "preset", null]),
            "{purpose:?}"
        );
    }

    // AC-3: Explicit user edits override the cap exactly (150 on K2 Plus, 80 on Ender-3 V2).
    let mut fast_user = Session::new(&reg, K2);
    let mut sel = fast_user.selection().clone();
    sel.preset = Some("quality".into());
    sel.quality_speed_cap = true;
    sel.purpose = Purpose::Decorative;
    fast_user.select(&reg, sel).unwrap();
    edit(&mut fast_user, json!({"outerWallSpeed": 150}));
    assert_eq!(
        setting(&fast_user, "outerWallSpeed"),
        json!([150.0, "user", null])
    );

    let mut slow_user = Session::new(&reg, ender);
    let mut sel = slow_user.selection().clone();
    sel.process = ender_process.into();
    sel.preset = Some("quality".into());
    sel.quality_speed_cap = true;
    slow_user.select(&reg, sel).unwrap();
    edit(&mut slow_user, json!({"outerWallSpeed": 80}));
    assert_eq!(
        setting(&slow_user, "outerWallSpeed"),
        json!([80.0, "user", null])
    );
}

#[test]
fn selection_without_quality_speed_cap_defaults_false_and_keeps_exact_overrides() {
    let reg = registry();
    let parsed: Selection = serde_json::from_value(json!({
        "machine": K2,
        "process": "0.20mm Standard @Creality K2 Plus 0.4 nozzle",
        "preset": "quality",
        "presetSettings": {"outerWallSpeed": 150},
        "purpose": "standard",
        "supports": true,
        "brim": false,
        "filaments": [{"name": PLA}],
    }))
    .unwrap();
    assert!(!parsed.quality_speed_cap);

    let mut s = Session::new(&reg, K2);
    s.select(&reg, parsed).unwrap();
    assert_eq!(
        setting(&s, "outerWallSpeed"),
        json!([150.0, "preset", null])
    );
}
