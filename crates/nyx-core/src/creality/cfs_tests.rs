use std::time::Duration;

use serde_json::{json, Map, Value};

use super::fake::Fake;
use super::*;

const A2: SlotRef = SlotRef {
    box_id: 1,
    slot_id: 1,
};

fn apply(set: &Value, state: &mut Map<String, Value>) -> bool {
    if let Some(edit) = set.get("modifyMaterial").and_then(Value::as_object) {
        let boxes = state.get_mut("boxsInfo").unwrap()["materialBoxs"]
            .as_array_mut()
            .unwrap();
        for unit in boxes {
            if unit["id"] == edit["boxId"] {
                for slot in unit["materials"].as_array_mut().unwrap() {
                    if slot["id"] == edit["id"] {
                        for (key, value) in edit {
                            if key != "boxId" {
                                slot[key] = value.clone();
                            }
                        }
                    }
                }
            }
        }
        state.insert("modifyMaterial".into(), json!(0));
    }
    true
}

fn printer(
    react: impl Fn(&Value, &mut Map<String, Value>) -> bool + Send + Sync + 'static,
) -> Fake {
    let mut fake = Fake::new();
    *fake.state.lock().unwrap() = json!({
        "state": 0, "deviceState": 0, "feedState": 0,
        "nozzleTemp": 25, "targetNozzleTemp": 0, "bedTemp0": 25, "targetBedTemp0": 0,
        "maxNozzleTemp": 320, "printFileName": "", "printProgress": 0, "printLeftTime": 0,
        "boxsInfo": {"materialBoxs": [
            {"id": 0, "type": 1, "materials": [
                {"id": 0, "state": 1, "type": "TPU", "color": "#0111111", "selected": 1}]},
            {"id": 1, "type": 0, "materials": [
                {"id": 0, "state": 2, "type": "PLA", "name": "Hyper PLA", "vendor": "Creality",
                 "color": "#0ff0000", "percent": 80, "editStatus": 1},
                {"id": 1, "state": 1, "type": "PLA", "name": "Gray PLA", "vendor": "Generic",
                 "rfid": "00001", "color": "#0808080", "percent": 60, "editStatus": 0,
                 "minTemp": 190, "maxTemp": 240, "pressure": 0.03},
                {"id": 2, "state": 0, "type": "", "editStatus": 0},
                {"id": 3, "state": 1, "type": "", "editStatus": 0}
            ]}
        ]}
    })
    .as_object()
    .unwrap()
    .clone();
    fake.ports.web = fake.http(|line, _| {
        (line == "GET /info").then(|| {
            (
                200,
                json!({"model": "F008", "mac": "AA:BB:CC:00:11:22", "version": "1"}),
            )
        })
    });
    fake.ports.stock = fake.stock(react);
    fake
}

fn edit() -> MaterialEdit {
    MaterialEdit {
        material: "petg".into(),
        vendor: "Generic".into(),
        name: "Black PETG".into(),
        color: "#000000".into(),
        min_temp: 220.0,
        max_temp: 250.0,
    }
}

fn at(slot_id: i64) -> SlotRef {
    SlotRef { box_id: 1, slot_id }
}

fn writes(fake: &Fake) -> Vec<Value> {
    fake.heard()
        .iter()
        .filter_map(|h| h.strip_prefix("set "))
        .map(|h| serde_json::from_str(h).unwrap())
        .collect()
}

#[test]
fn cfs_tray_reads_edit_state_unread_spools_and_external_holder() {
    let fake = printer(apply);
    let cfs = snapshot(&fake.target()).unwrap().cfs.unwrap();

    let rfid = cfs.slot(at(0)).unwrap();
    assert_eq!(rfid.state, SlotState::Rfid);
    assert!(!rfid.needs_edit());
    assert!(!rfid.unread());

    let manual = cfs.slot(at(1)).unwrap();
    assert_eq!(manual.state, SlotState::Manual);
    assert_eq!(manual.edit_status, Some(0));
    assert!(manual.needs_edit());
    assert!(!manual.unread());

    let empty = cfs.slot(at(2)).unwrap();
    assert_eq!(empty.state, SlotState::Empty);
    assert!(!empty.needs_edit());
    assert!(!empty.unread());

    let unread = cfs.slot(at(3)).unwrap();
    assert_eq!(unread.state, SlotState::Manual);
    assert!(unread.unread());
    assert!(unread.needs_edit());

    let holder = cfs.spool_holder().unwrap();
    assert_eq!(holder.state, SlotState::Empty);
    assert_eq!(holder.material, "");
    assert_eq!(holder.color, None);
    assert!(!holder.selected);
    assert!(cfs.selected().is_none());

    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][3] =
        json!({"id": 3, "state": 3});
    let cfs = snapshot(&fake.target()).unwrap().cfs.unwrap();
    let unknown = cfs.slot(at(3)).unwrap();
    assert_eq!(unknown.state, SlotState::Unread);
    assert!(unknown.unread());
    assert_eq!(cfs.feed_slots().count(), 3);

    // A printer with no CFS still reports the spool on its own holder.
    {
        let mut state = fake.state.lock().unwrap();
        state["boxsInfo"]["materialBoxs"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
    }
    let cfs = snapshot(&fake.target()).unwrap().cfs.unwrap();
    assert_eq!(cfs.spool_holder().unwrap().state, SlotState::Manual);
    assert_eq!(cfs.spool_holder().unwrap().material, "TPU");
    assert!(writes(&fake).is_empty());
}

#[test]
fn cfs_edit_writes_only_after_approval_with_leading_zero_color() {
    let fake = printer(apply);
    let draft = MaterialDraft::prepare(fake.target(), A2, edit()).unwrap();
    assert!(writes(&fake).is_empty());
    assert_eq!(draft.edit().material, "PETG");

    let sent = modify_material(draft.approve().unwrap(), Duration::from_secs(2)).unwrap();
    assert_eq!(sent, Sent { confirmed: true });
    let sent_writes = writes(&fake);
    assert_eq!(sent_writes.len(), 1);
    let payload = &sent_writes[0]["modifyMaterial"];
    assert_eq!(payload["boxId"], 1);
    assert_eq!(payload["id"], 1);
    assert_eq!(payload["type"], "PETG");
    assert_eq!(payload["name"], "Black PETG");
    assert_eq!(payload["vendor"], "Generic");
    assert_eq!(payload["color"], "#0000000");
    assert_eq!(payload["editStatus"], 1);
    assert!(payload.get("selected").is_none());
    assert!(payload.get("state").is_none());

    let raw = fake
        .heard()
        .into_iter()
        .find(|h| h.starts_with("set "))
        .unwrap();
    assert!(raw.contains("\"minTemp\":220.00000001"), "{raw}");

    let cfs = snapshot(&fake.target()).unwrap().cfs.unwrap();
    let slot = cfs.slot(A2).unwrap();
    assert_eq!(slot.color.as_deref(), Some("#000000"));
    assert!(!slot.needs_edit());

    // Changing only the color keeps the printer's material library entry.
    let mut recolor = edit();
    recolor.material = "PETG".into();
    recolor.color = "#A1B2C3".into();
    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][1]["rfid"] =
        json!("00003");
    let draft = MaterialDraft::prepare(fake.target(), A2, recolor).unwrap();
    modify_material(draft.approve().unwrap(), Duration::from_secs(2)).unwrap();
    let second = &writes(&fake)[1]["modifyMaterial"];
    assert_eq!(second["color"], "#0a1b2c3");
    assert_eq!(second["rfid"], "00003");
    assert_eq!(fake.count("refreshBox"), 0);
}

#[test]
fn cfs_edit_refuses_rfid_empty_external_and_invalid_values() {
    let fake = printer(apply);
    for place in [
        at(0),
        at(2),
        SlotRef {
            box_id: 0,
            slot_id: 0,
        },
        at(9),
    ] {
        let err = MaterialDraft::prepare(fake.target(), place, edit()).unwrap_err();
        assert!(matches!(err, ControlError::Refused(_)), "{place}: {err:?}");
    }
    let mut bad = edit();
    bad.color = "#12345".into();
    assert!(MaterialDraft::prepare(fake.target(), A2, bad).is_err());
    let mut bad = edit();
    bad.material = "TPU".into();
    assert!(MaterialDraft::prepare(fake.target(), A2, bad).is_err());
    let mut bad = edit();
    bad.max_temp = 340.0;
    assert!(MaterialDraft::prepare(fake.target(), A2, bad).is_err());
    assert!(writes(&fake).is_empty());
}

#[test]
fn cfs_edit_rechecks_the_printer_after_approval() {
    let fake = printer(apply);

    let draft = MaterialDraft::prepare(fake.target(), A2, edit()).unwrap();
    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][1]["state"] = json!(2);
    let err = modify_material(draft.approve().unwrap(), Duration::from_millis(200)).unwrap_err();
    assert!(matches!(err, ControlError::Refused(_)), "{err:?}");
    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][1]["state"] = json!(1);

    let draft = MaterialDraft::prepare(fake.target(), A2, edit()).unwrap();
    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][1]["name"] =
        json!("Another spool");
    let err = modify_material(draft.approve().unwrap(), Duration::from_millis(200)).unwrap_err();
    assert!(err.to_string().contains("spool changed"), "{err:?}");

    let draft = MaterialDraft::prepare(fake.target(), A2, edit()).unwrap();
    fake.state
        .lock()
        .unwrap()
        .insert("feedState".into(), json!(5));
    let err = modify_material(draft.approve().unwrap(), Duration::from_millis(200)).unwrap_err();
    assert!(err.to_string().contains("filament is moving"), "{err:?}");
    fake.state
        .lock()
        .unwrap()
        .insert("feedState".into(), json!(0));

    let draft = MaterialDraft::prepare(fake.target(), A2, edit()).unwrap();
    fake.state.lock().unwrap().insert("state".into(), json!(1));
    let err = modify_material(draft.approve().unwrap(), Duration::from_millis(200)).unwrap_err();
    assert!(matches!(err, ControlError::Refused(_)), "{err:?}");
    assert!(writes(&fake).is_empty());
}

#[test]
fn cfs_edit_reports_rejection_and_lost_connection_without_retrying() {
    let rejecting = printer(|set, state| {
        if set.get("modifyMaterial").is_some() {
            state.insert("modifyMaterial".into(), json!(3));
        }
        true
    });
    let draft = MaterialDraft::prepare(rejecting.target(), A2, edit()).unwrap();
    let err = modify_material(draft.approve().unwrap(), Duration::from_millis(500)).unwrap_err();
    assert!(matches!(err, ControlError::Refused(_)), "{err:?}");
    assert_eq!(writes(&rejecting).len(), 1);

    let dropping = printer(|set, _| set.get("modifyMaterial").is_none());
    let draft = MaterialDraft::prepare(dropping.target(), A2, edit()).unwrap();
    let err = modify_material(draft.approve().unwrap(), Duration::from_millis(500)).unwrap_err();
    assert!(matches!(err, ControlError::Unknown(_)), "{err:?}");
    assert_eq!(writes(&dropping).len(), 1);

    let ignoring = printer(|_, _| true);
    let draft = MaterialDraft::prepare(ignoring.target(), A2, edit()).unwrap();
    let sent = modify_material(draft.approve().unwrap(), Duration::from_millis(200)).unwrap();
    assert_eq!(sent, Sent { confirmed: false });
    assert_eq!(writes(&ignoring).len(), 1);
}
