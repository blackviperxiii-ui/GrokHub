use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::fake::Fake;
use super::*;

const PACE: Pace = Pace {
    match_to_start: Duration::from_millis(1),
    confirm: Duration::from_millis(150),
    poll: Duration::from_millis(20),
    quiet: Duration::from_millis(100),
};

struct Printer {
    fake: Fake,
    mr: Arc<Mutex<Value>>,
    /// HTTP status for Moonraker writes; 0 drops the connection.
    answer: Arc<AtomicU16>,
    /// Whether the printer acts on what it receives.
    apply: Arc<AtomicBool>,
}

fn decode(s: &str) -> String {
    url::form_urlencoded::parse(s.as_bytes())
        .find(|(k, _)| k == "script")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

fn printer(creality: bool) -> Printer {
    let mut fake = Fake::new();
    *fake.state.lock().unwrap() = json!({
        "state": 1, "deviceState": 0,
        "nozzleTemp": 215, "targetNozzleTemp": 220,
        "bedTemp0": 50, "targetBedTemp0": 50,
        "boxTemp": 30, "targetBoxTemp": 35,
        "maxNozzleTemp": 320, "maxBedTemp": 120, "maxBoxTemp": 60,
        "printFileName": "/usr/data/printer_data/gcodes/two-parts.gcode",
        "printProgress": 20, "printLeftTime": 600, "layer": 10,
        "lightSw": 0,
        "boxsInfo": {"materialBoxs": []}
    })
    .as_object()
    .unwrap()
    .clone();
    let mr = Arc::new(Mutex::new(json!({
        "webhooks": {"state": "ready"},
        "print_stats": {"state": "printing", "filename": "two-parts.gcode",
                        "info": {"current_layer": 10, "total_layer": 50}},
        "virtual_sdcard": {"progress": 0.2},
        "extruder": {"temperature": 215, "target": 220},
        "heater_bed": {"temperature": 50, "target": 50},
        "heater_generic chamber_heater": {"temperature": 30, "target": 35},
        "exclude_object": {
            "objects": [{"name": "LEFT_CUBE"}, {"name": "RIGHT_CUBE"}],
            "excluded_objects": [],
            "current_object": "LEFT_CUBE"
        }
    })));
    let answer = Arc::new(AtomicU16::new(200));
    let apply = Arc::new(AtomicBool::new(true));

    if creality {
        let (m, a, ap) = (mr.clone(), answer.clone(), apply.clone());
        fake.ports.stock = fake.stock(move |set: &Value, state: &mut Map<String, Value>| {
            if !ap.load(Ordering::SeqCst) {
                return a.load(Ordering::SeqCst) != 0;
            }
            let mut m = m.lock().unwrap();
            if let Some(pause) = set.get("pause") {
                let paused = pause == 1;
                state.insert("state".into(), json!(if paused { 5 } else { 1 }));
                m["print_stats"]["state"] = json!(if paused { "paused" } else { "printing" });
            }
            if set.get("stop").is_some() {
                state.insert("state".into(), json!(4));
                m["print_stats"]["state"] = json!("cancelled");
            }
            for (from, to, heater) in [
                ("nozzleTempControl", "targetNozzleTemp", "extruder"),
                ("bedTempControl", "targetBedTemp0", "heater_bed"),
                (
                    "boxTempControl",
                    "targetBoxTemp",
                    "heater_generic chamber_heater",
                ),
            ] {
                if let Some(v) = set.get(from) {
                    let v = if from == "bedTempControl" {
                        &v["val"]
                    } else {
                        v
                    };
                    state.insert(to.into(), v.clone());
                    m[heater]["target"] = v.clone();
                }
            }
            if let Some(light) = set.get("lightSw") {
                state.insert("lightSw".into(), light.clone());
            }
            true
        });
    }

    let (m, a, ap) = (mr.clone(), answer.clone(), apply.clone());
    fake.ports.moonraker = fake.http(move |line, _| {
        if line == "GET /server/info" {
            return Some((200, json!({"result": {"klippy_state": "ready"}})));
        }
        if line.starts_with("GET /printer/objects/query?") {
            return Some((
                200,
                json!({"result": {"status": m.lock().unwrap().clone()}}),
            ));
        }
        if line == "GET /printer/info" {
            return Some((200, json!({"result": {"hostname": "my-printer"}})));
        }
        let path = line.strip_prefix("POST ")?;
        let code = a.load(Ordering::SeqCst);
        if code != 200 {
            return Some((code, json!({"error": "failed"})));
        }
        if ap.load(Ordering::SeqCst) {
            let mut m = m.lock().unwrap();
            match path {
                "/printer/print/pause" => m["print_stats"]["state"] = json!("paused"),
                "/printer/print/resume" => m["print_stats"]["state"] = json!("printing"),
                "/printer/print/cancel" => m["print_stats"]["state"] = json!("cancelled"),
                _ => {
                    let script = decode(path.split_once('?').map(|(_, q)| q).unwrap_or(""));
                    if let Some(name) = script.strip_prefix("EXCLUDE_OBJECT NAME=") {
                        m["exclude_object"]["excluded_objects"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!(name.trim_matches('"')));
                    }
                }
            }
        }
        Some((200, json!({"result": "ok"})))
    });
    Printer {
        fake,
        mr,
        answer,
        apply,
    }
}

impl Printer {
    fn set_state(&self, state: &str) {
        let stock = match state {
            "printing" => 1,
            "paused" => 5,
            "cancelled" => 4,
            _ => unreachable!(),
        };
        self.fake
            .state
            .lock()
            .unwrap()
            .insert("state".into(), json!(stock));
        self.mr.lock().unwrap()["print_stats"]["state"] = json!(state);
    }

    fn draft(&self, action: Action) -> Result<ControlDraft, ControlError> {
        let target = self.fake.target();
        let t = snapshot(&target).unwrap().telemetry;
        ControlDraft::prepare(target, action, t.state.label(), t.file.as_deref())
    }

    fn run(&self, action: Action) -> Result<Sent, ControlError> {
        act(self.draft(action)?.approve()?, PACE, &|| false)
    }

    fn writes(&self) -> Vec<String> {
        self.fake
            .heard()
            .into_iter()
            .filter(|h| h.starts_with("set ") || h.starts_with("POST "))
            .map(|h| h.trim_end().to_string())
            .collect()
    }
}

#[test]
fn creality_controls_send_each_approved_action_once() {
    let p = printer(true);
    let pause = p.draft(Action::Pause).unwrap();
    assert!(p.writes().is_empty());
    assert_eq!(
        act(pause.approve().unwrap(), PACE, &|| false),
        Ok(Sent { confirmed: true })
    );
    for action in [
        Action::Resume,
        Action::Temps {
            nozzle: Some(225.0),
            bed: Some(55.0),
            chamber: Some(40.0),
        },
        Action::Light(true),
        Action::Light(false),
    ] {
        assert_eq!(p.run(action), Ok(Sent { confirmed: true }));
    }
    assert_eq!(
        p.run(Action::ExcludeObject("RIGHT_CUBE".into())),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(p.run(Action::Cancel), Ok(Sent { confirmed: true }));
    assert_eq!(p.run(Action::Home(Axes::Xy)), Ok(Sent { confirmed: false }));

    let writes = p.writes();
    let parsed: Vec<Value> = writes
        .iter()
        .map(|w| match w.strip_prefix("set ") {
            Some(set) => serde_json::from_str(set).unwrap(),
            None => json!(w),
        })
        .collect();
    assert_eq!(
        parsed,
        vec![
            json!({"pause": 1}),
            json!({"pause": 0}),
            json!({"nozzleTempControl": 225}),
            json!({"bedTempControl": {"num": 0, "val": 55}}),
            json!({"boxTempControl": 40}),
            json!({"lightSw": 1}),
            json!({"lightSw": 0}),
            json!("POST /printer/gcode/script?script=EXCLUDE_OBJECT%20NAME%3DRIGHT_CUBE"),
            json!({"stop": 1}),
            json!({"autohome": "X Y"}),
        ]
    );
    let objects = snapshot(&p.fake.target())
        .unwrap()
        .telemetry
        .exclude_object
        .unwrap();
    assert_eq!(objects.excluded, vec!["RIGHT_CUBE".to_string()]);
}

#[test]
fn moonraker_controls_use_its_endpoints_and_klipper_commands() {
    let p = printer(false);
    for action in [
        Action::Pause,
        Action::Resume,
        Action::Temps {
            nozzle: Some(230.0),
            bed: None,
            chamber: Some(45.0),
        },
        Action::ExcludeObject("LEFT_CUBE".into()),
        Action::Cancel,
        Action::Home(Axes::All),
    ] {
        assert_eq!(p.run(action), Ok(Sent { confirmed: true }));
    }
    assert!(matches!(
        p.run(Action::Light(true)),
        Err(ControlError::Refused(_))
    ));
    assert_eq!(
        p.writes(),
        vec![
            "POST /printer/print/pause",
            "POST /printer/print/resume",
            "POST /printer/gcode/script?script=M104%20S230%0ASET_HEATER_TEMPERATURE%20HEATER%3Dchamber_heater%20TARGET%3D45",
            "POST /printer/gcode/script?script=EXCLUDE_OBJECT%20NAME%3DLEFT_CUBE",
            "POST /printer/print/cancel",
            "POST /printer/gcode/script?script=G28",
        ]
    );
}

#[test]
fn controls_refuse_invalid_actions_before_showing_a_card() {
    let p = printer(true);
    for action in [
        Action::Resume,
        Action::Home(Axes::All),
        Action::Temps {
            nozzle: Some(321.0),
            bed: None,
            chamber: None,
        },
        Action::Temps {
            nozzle: None,
            bed: None,
            chamber: Some(61.0),
        },
        Action::Temps {
            nozzle: Some(f32::NAN),
            bed: None,
            chamber: None,
        },
        Action::Light(false),
        Action::ExcludeObject(String::new()),
        Action::ExcludeObject("MISSING".into()),
        Action::ExcludeObject("LEFT_CUBE RESET=1".into()),
        Action::Gcode("G28".into()),
    ] {
        let result = p.draft(action.clone());
        assert!(
            matches!(result, Err(ControlError::Refused(_))),
            "{action:?}: {result:?}"
        );
    }
    let stale = ControlDraft::prepare(
        p.fake.target(),
        Action::Cancel,
        "printing",
        Some("another.gcode"),
    );
    assert!(matches!(stale, Err(ControlError::Refused(_))));
    assert!(p.writes().is_empty());

    p.run(Action::ExcludeObject("LEFT_CUBE".into())).unwrap();
    for name in ["LEFT_CUBE", "RIGHT_CUBE"] {
        assert!(matches!(
            p.draft(Action::ExcludeObject(name.into())),
            Err(ControlError::Refused(_))
        ));
    }
    assert_eq!(p.writes().len(), 1);

    p.set_state("cancelled");
    assert!(p.draft(Action::ExcludeObject("RIGHT_CUBE".into())).is_err());
    assert_eq!(p.writes().len(), 1);
}

#[test]
fn approved_controls_recheck_the_printer_and_the_job() {
    let p = printer(true);
    let home_or_cancel = p.draft(Action::Cancel).unwrap();
    p.set_state("paused");
    assert!(matches!(
        act(home_or_cancel.approve().unwrap(), PACE, &|| false),
        Err(ControlError::Refused(_))
    ));

    p.set_state("printing");
    let exclude = p.draft(Action::ExcludeObject("LEFT_CUBE".into())).unwrap();
    {
        let mut m = p.mr.lock().unwrap();
        m["print_stats"]["filename"] = json!("other.gcode");
    }
    assert!(matches!(
        act(exclude.approve().unwrap(), PACE, &|| false),
        Err(ControlError::Refused(_))
    ));
    p.mr.lock().unwrap()["print_stats"]["filename"] = json!("two-parts.gcode");

    let exclude = p.draft(Action::ExcludeObject("LEFT_CUBE".into())).unwrap();
    p.mr.lock().unwrap()["exclude_object"]["excluded_objects"] = json!(["LEFT_CUBE"]);
    assert!(matches!(
        act(exclude.approve().unwrap(), PACE, &|| false),
        Err(ControlError::Refused(_))
    ));

    let light = p.draft(Action::Light(true)).unwrap();
    p.fake
        .state
        .lock()
        .unwrap()
        .insert("lightSw".into(), json!(1));
    assert!(matches!(
        act(light.approve().unwrap(), PACE, &|| false),
        Err(ControlError::Refused(_))
    ));

    let pause = p.draft(Action::Pause).unwrap();
    p.fake
        .state
        .lock()
        .unwrap()
        .insert("printFileName".into(), json!("/usr/data/new.gcode"));
    assert!(matches!(
        act(pause.approve().unwrap(), PACE, &|| false),
        Err(ControlError::Refused(_))
    ));
    assert!(p.writes().is_empty());
}

#[test]
fn failed_or_unclear_controls_are_never_retried() {
    for code in [409, 500, 0] {
        let p = printer(false);
        p.answer.store(code, Ordering::SeqCst);
        let result = p.run(Action::ExcludeObject("LEFT_CUBE".into()));
        match code {
            409 => assert!(
                matches!(result, Err(ControlError::Refused(_))),
                "{result:?}"
            ),
            _ => assert!(
                matches!(result, Err(ControlError::Unknown(_))),
                "{result:?}"
            ),
        }
        assert_eq!(p.writes().len(), 1);
    }

    let p = printer(true);
    p.apply.store(false, Ordering::SeqCst);
    assert_eq!(p.run(Action::Light(true)), Ok(Sent { confirmed: false }));
    assert_eq!(
        p.run(Action::ExcludeObject("RIGHT_CUBE".into())),
        Ok(Sent { confirmed: false })
    );
    p.answer.store(0, Ordering::SeqCst);
    assert_eq!(p.run(Action::Pause), Ok(Sent { confirmed: false }));
    assert_eq!(p.writes().len(), 3);
}

#[test]
fn exclude_object_requests_carry_only_one_safe_name() {
    assert_eq!(
        moonraker::exclude_object_path("LEFT CUBE").unwrap(),
        "/printer/gcode/script?script=EXCLUDE_OBJECT%20NAME%3D%22LEFT%20CUBE%22"
    );
    for name in [
        "",
        " LEFT",
        "LEFT\nM104 S300",
        "LEFT;M112",
        "LEFT#",
        "LEFT\" RESET=1",
        "LEFT\\",
        "LEFT=1",
        "LEFT*12",
    ] {
        assert!(moonraker::exclude_object_path(name).is_err(), "{name:?}");
    }
}

#[test]
fn fan_percent_pwm_mapping_gcode_and_rounding_tolerance() {
    for (pct, pwm) in [
        (0, 0),
        (1, 3),
        (25, 64),
        (33, 84),
        (50, 128),
        (75, 191),
        (100, 255),
    ] {
        assert_eq!(fan_percent_to_pwm(pct), pwm, "pct={pct}");
    }
    assert_eq!(stock_fan_gcode(Fan::Part, 50), "M106 P0 S128");
    assert_eq!(stock_fan_gcode(Fan::Case, 75), "M106 P1 S191");
    assert_eq!(stock_fan_gcode(Fan::Aux, 100), "M106 P2 S255");
    assert_eq!(stock_fan_gcode(Fan::Part, 0), "M106 P0 S0");

    assert!(fan_percent_matches(0, 0));
    assert!(!fan_percent_matches(1, 0));
    assert!(fan_percent_matches(49, 50));
    assert!(fan_percent_matches(50, 50));
    assert!(fan_percent_matches(51, 50));
    assert!(!fan_percent_matches(52, 50));
}

#[test]
fn stock_k2_fan_speed_flow_use_gcode_and_accept_text_or_number_readback() {
    let mut fake = Fake::new();
    *fake.state.lock().unwrap() = json!({
        "state": 1, "deviceState": 0,
        "nozzleTemp": 215, "targetNozzleTemp": 220,
        "bedTemp0": 60, "targetBedTemp0": 60,
        "printFileName": "/usr/data/printer_data/gcodes/part.gcode",
        "printProgress": 35, "printLeftTime": 300, "layer": 5,
        "modelFanPct": "25",
        "caseFanPct": 40,
        "auxiliaryFanPct": "50%",
        "curFeedratePct": "100",
        "curFlowratePct": 100,
        "boxsInfo": {"materialBoxs": []}
    })
    .as_object()
    .unwrap()
    .clone();
    fake.ports.stock = fake.stock(|set: &Value, state: &mut Map<String, Value>| {
        if let Some(cmd) = set.get("gcodeCmd").and_then(Value::as_str) {
            if let Some(rest) = cmd.strip_prefix("M106 P") {
                if let Some((idx, s)) = rest.split_once(" S") {
                    if let Ok(pwm) = s.parse::<f64>() {
                        let pct = ((pwm * 100.0) / 255.0).round() as u64;
                        let key = match idx {
                            "0" => "modelFanPct",
                            "1" => "caseFanPct",
                            "2" => "auxiliaryFanPct",
                            _ => return true,
                        };
                        // Simulate firmware returning text for modelFanPct and rounding by 1%.
                        let reported = if idx == "0" && pct == 75 {
                            json!("74")
                        } else if idx == "2" {
                            json!(format!("{pct}%"))
                        } else {
                            json!(pct)
                        };
                        state.insert(key.into(), reported);
                    }
                }
            } else if let Some(s) = cmd.strip_prefix("M220 S") {
                if let Ok(pct) = s.parse::<u64>() {
                    state.insert("curFeedratePct".into(), json!(pct.to_string()));
                }
            } else if let Some(s) = cmd.strip_prefix("M221 S") {
                if let Ok(pct) = s.parse::<u64>() {
                    state.insert("curFlowratePct".into(), json!(pct));
                }
            }
        }
        true
    });

    let target = fake.target();
    let snap = snapshot(&target).unwrap();
    assert_eq!(
        snap.telemetry.fans,
        Fans {
            part: Some(25),
            aux: Some(50),
            case: Some(40)
        }
    );
    assert_eq!(snap.telemetry.speed_pct, Some(100));
    assert_eq!(snap.telemetry.flow_pct, Some(100));
    assert!(snap.telemetry.capabilities.fan_percent);
    assert!(snap.telemetry.capabilities.part_fan);
    assert!(snap.telemetry.capabilities.aux_fan);
    assert!(snap.telemetry.capabilities.case_fan);
    assert!(snap.telemetry.capabilities.speed);
    assert!(snap.telemetry.capabilities.flow);

    let run = |action: Action| {
        let t = snapshot(&target).unwrap().telemetry;
        let draft =
            ControlDraft::prepare(target.clone(), action, t.state.label(), t.file.as_deref())
                .unwrap();
        act(draft.approve().unwrap(), PACE, &|| false)
    };

    assert_eq!(
        run(Action::Fan {
            fan: Fan::Part,
            percent: 75
        }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Fan {
            fan: Fan::Case,
            percent: 60
        }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Fan {
            fan: Fan::Aux,
            percent: 25
        }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Speed { percent: 125 }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Flow { percent: 95 }),
        Ok(Sent { confirmed: true })
    );

    let writes: Vec<Value> = fake
        .heard()
        .into_iter()
        .filter_map(|h| {
            h.strip_prefix("set ")
                .map(|s| serde_json::from_str(s).unwrap())
        })
        .collect();
    assert_eq!(
        writes,
        vec![
            json!({"gcodeCmd": "M106 P0 S191"}),
            json!({"gcodeCmd": "M106 P1 S153"}),
            json!({"gcodeCmd": "M106 P2 S64"}),
            json!({"gcodeCmd": "M220 S125"}),
            json!({"gcodeCmd": "M221 S95"}),
        ]
    );
}

#[test]
fn stock_on_off_only_fans_reject_percent_and_hide_missing_fan() {
    let mut fake = Fake::new();
    *fake.state.lock().unwrap() = json!({
        "state": 1, "deviceState": 0,
        "nozzleTemp": 200, "targetNozzleTemp": 200,
        "bedTemp0": 55, "targetBedTemp0": 55,
        "printFileName": "/usr/data/printer_data/gcodes/test.gcode",
        "printProgress": 10, "printLeftTime": 100, "layer": 2,
        "fan": 0,
        "fanCase": 1,
        "boxsInfo": {"materialBoxs": []}
    })
    .as_object()
    .unwrap()
    .clone();
    fake.ports.stock = fake.stock(|set: &Value, state: &mut Map<String, Value>| {
        if let Some(v) = set.get("fan") {
            state.insert("fan".into(), v.clone());
        }
        if let Some(v) = set.get("fanCase") {
            state.insert("fanCase".into(), v.clone());
        }
        true
    });

    let target = fake.target();
    let snap = snapshot(&target).unwrap();
    assert!(!snap.telemetry.capabilities.fan_percent);
    assert!(snap.telemetry.capabilities.part_fan);
    assert!(snap.telemetry.capabilities.case_fan);
    assert!(!snap.telemetry.capabilities.aux_fan);
    assert!(!snap.telemetry.capabilities.speed);
    assert!(!snap.telemetry.capabilities.flow);

    let draft = |action: Action| {
        let t = snapshot(&target).unwrap().telemetry;
        ControlDraft::prepare(target.clone(), action, t.state.label(), t.file.as_deref())
    };
    assert!(matches!(
        draft(Action::Fan {
            fan: Fan::Part,
            percent: 50
        }),
        Err(ControlError::Refused(_))
    ));
    assert!(matches!(
        draft(Action::Fan {
            fan: Fan::Aux,
            percent: 100
        }),
        Err(ControlError::Refused(_))
    ));
    assert_eq!(
        act(
            draft(Action::Fan {
                fan: Fan::Part,
                percent: 100
            })
            .unwrap()
            .approve()
            .unwrap(),
            PACE,
            &|| false
        ),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        act(
            draft(Action::Fan {
                fan: Fan::Case,
                percent: 0
            })
            .unwrap()
            .approve()
            .unwrap(),
            PACE,
            &|| false
        ),
        Ok(Sent { confirmed: true })
    );
    let writes: Vec<Value> = fake
        .heard()
        .into_iter()
        .filter_map(|h| {
            h.strip_prefix("set ")
                .map(|s| serde_json::from_str(s).unwrap())
        })
        .collect();
    assert_eq!(writes, vec![json!({"fan": 1}), json!({"fanCase": 0})]);
}

#[test]
fn moonraker_parses_speed_flow_and_fans_and_sends_matching_scripts() {
    let body = json!({"result": {"status": {
        "webhooks": {"state": "ready"},
        "print_stats": {"state": "printing", "filename": "benchy.gcode"},
        "gcode_move": {"speed_factor": 1.25, "extrude_factor": 0.95},
        "output_pin fan0": {"value": 0.75},
        "fan_generic chamber": {"speed": 0.4},
        "fan_generic aux": {"speed": 0.5}
    }}});
    let (tel, targets) = moonraker::parse_with_fans(&body).unwrap();
    assert_eq!(tel.speed_pct, Some(125));
    assert_eq!(tel.flow_pct, Some(95));
    assert_eq!(
        tel.fans,
        Fans {
            part: Some(75),
            aux: Some(50),
            case: Some(40)
        }
    );
    assert!(tel.capabilities.fan_percent);
    assert_eq!(
        moonraker::fan_gcode_from_target(Fan::Part, targets.part.as_ref(), 75),
        "M106 P0 S191"
    );
    assert_eq!(
        moonraker::fan_gcode_from_target(Fan::Case, targets.case.as_ref(), 40),
        "SET_FAN_SPEED FAN=chamber SPEED=0.40"
    );
    assert_eq!(
        moonraker::fan_gcode_from_target(Fan::Aux, targets.aux.as_ref(), 50),
        "SET_FAN_SPEED FAN=aux SPEED=0.50"
    );
    assert_eq!(
        moonraker::fan_gcode_from_target(Fan::Part, Some(&moonraker::MoonrakerFan::Standard), 50),
        "M106 S128"
    );

    let fake = Fake::new();
    let mr = Arc::new(Mutex::new(json!({
        "webhooks": {"state": "ready"},
        "print_stats": {"state": "printing", "filename": "benchy.gcode"},
        "gcode_move": {"speed_factor": 1.0, "extrude_factor": 1.0},
        "fan": {"speed": 0.0},
        "fan_generic aux": {"speed": 0.0}
    })));
    let apply = Arc::new(AtomicBool::new(true));
    let (m, ap) = (mr.clone(), apply.clone());
    let mut fake = fake;
    fake.ports.moonraker = fake.http(move |line, _| {
        if line == "GET /server/info" {
            return Some((200, json!({"result": {"klippy_state": "ready"}})));
        }
        if line == "GET /printer/objects/list" {
            return Some((
                200,
                json!({"result": {"objects": ["gcode_move", "fan", "fan_generic aux"]}}),
            ));
        }
        if line.starts_with("GET /printer/objects/query?") {
            return Some((
                200,
                json!({"result": {"status": m.lock().unwrap().clone()}}),
            ));
        }
        let path = line.strip_prefix("POST ")?;
        if ap.load(Ordering::SeqCst) {
            let script = decode(path.split_once('?').map(|(_, q)| q).unwrap_or(""));
            let mut st = m.lock().unwrap();
            if let Some(s) = script.strip_prefix("M106 S") {
                if let Ok(pwm) = s.parse::<f64>() {
                    st["fan"]["speed"] = json!(pwm / 255.0);
                }
            } else if let Some(s) = script.strip_prefix("SET_FAN_SPEED FAN=aux SPEED=") {
                if let Ok(frac) = s.parse::<f64>() {
                    st["fan_generic aux"]["speed"] = json!(frac);
                }
            } else if let Some(s) = script.strip_prefix("M220 S") {
                if let Ok(pct) = s.parse::<f64>() {
                    st["gcode_move"]["speed_factor"] = json!(pct / 100.0);
                }
            } else if let Some(s) = script.strip_prefix("M221 S") {
                if let Ok(pct) = s.parse::<f64>() {
                    st["gcode_move"]["extrude_factor"] = json!(pct / 100.0);
                }
            }
        }
        Some((200, json!({"result": "ok"})))
    });

    let target = fake.target();
    let run = |action: Action| {
        let t = snapshot(&target).unwrap().telemetry;
        let draft =
            ControlDraft::prepare(target.clone(), action, t.state.label(), t.file.as_deref())
                .unwrap();
        act(draft.approve().unwrap(), PACE, &|| false)
    };
    assert_eq!(
        run(Action::Fan {
            fan: Fan::Part,
            percent: 50
        }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Fan {
            fan: Fan::Aux,
            percent: 80
        }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Speed { percent: 125 }),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(
        run(Action::Flow { percent: 50 }),
        Ok(Sent { confirmed: true })
    );

    apply.store(false, Ordering::SeqCst);
    assert_eq!(
        run(Action::Speed { percent: 100 }),
        Ok(Sent { confirmed: false })
    );

    let writes: Vec<String> = fake
        .heard()
        .into_iter()
        .filter(|h| h.starts_with("POST "))
        .map(|h| h.trim_end().to_string())
        .collect();
    assert_eq!(
        writes,
        vec![
            "POST /printer/gcode/script?script=M106%20S128",
            "POST /printer/gcode/script?script=SET_FAN_SPEED%20FAN%3Daux%20SPEED%3D0.80",
            "POST /printer/gcode/script?script=M220%20S125",
            "POST /printer/gcode/script?script=M221%20S50",
            "POST /printer/gcode/script?script=M220%20S100",
        ]
    );
}
