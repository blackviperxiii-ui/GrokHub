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
        let Some(path) = line.strip_prefix("POST ") else {
            return None;
        };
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
