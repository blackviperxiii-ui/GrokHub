//! Edits of non-RFID CFS spools. Saving the form in the tray is the one tap:
//! it checks the slot still matches what was shown, then sends the edit once.

use std::path::Path;

use nyx_core::creality::{
    modify_material, Fleet, Link, MaterialDraft, MaterialEdit, Pace, SlotRef,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{capabilities, ShellState};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EditRequest {
    printer: String,
    box_id: i64,
    slot_id: i64,
    edit: MaterialEdit,
    /// What the tray showed when the user opened the editor.
    expected: ExpectedSlot,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpectedSlot {
    state: String,
    material: String,
    name: String,
    color: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditResult {
    confirmed: bool,
}

fn target(config_dir: &Path, printer: &str) -> Result<nyx_core::creality::Target, String> {
    let fleet = Fleet::load(config_dir)?;
    let (_, target) = fleet
        .known(config_dir)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(printer))
        .ok_or_else(|| "That printer isn't in the saved fleet.".to_string())?;
    if matches!(target.link, Link::Usb { .. }) {
        return Err("CFS spools are edited over the printer's network connection.".into());
    }
    Ok(target)
}

fn require() -> Result<(), String> {
    capabilities::needs(capabilities::current().print_lab, "Print Lab")
}

fn edit(config_dir: &Path, request: EditRequest, pace: Pace) -> Result<EditResult, String> {
    let target = target(config_dir, &request.printer)?;
    let at = SlotRef {
        box_id: request.box_id,
        slot_id: request.slot_id,
    };
    let draft = MaterialDraft::prepare(target, at, request.edit).map_err(|e| e.to_string())?;
    let before = draft.before();
    let expected = &request.expected;
    if format!("{:?}", before.state).to_ascii_lowercase() != expected.state
        || before.material != expected.material
        || before.name != expected.name
        || before.color != expected.color
    {
        return Err(
            "The spool changed since the tray was shown. Check the tray and edit it again.".into(),
        );
    }
    let permit = draft.approve().map_err(|e| e.to_string())?;
    let sent = modify_material(permit, pace.confirm).map_err(|e| e.to_string())?;
    Ok(EditResult {
        confirmed: sent.confirmed,
    })
}

#[tauri::command]
pub(crate) async fn cfs_tray_edit(
    state: State<'_, ShellState>,
    request: EditRequest,
) -> Result<EditResult, String> {
    require()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || edit(&dir, request, Pace::default()))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use nyx_core::creality::{FleetPrinter, Ports};
    use serde_json::{json, Value};

    /// A Creality status socket that applies spool edits to slot 1 of box 1.
    fn stock(sets: Arc<Mutex<Vec<Value>>>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let slot = Arc::new(Mutex::new(json!({
            "id": 1, "state": 1, "type": "PLA", "name": "Gray PLA", "vendor": "Generic",
            "rfid": "00001", "color": "#0808080", "percent": 60, "editStatus": 0,
            "minTemp": 190, "maxTemp": 240, "pressure": 0.03
        })));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (sets, slot) = (Arc::clone(&sets), Arc::clone(&slot));
                std::thread::spawn(move || {
                    let Ok(mut ws) = tungstenite::accept(stream) else {
                        return;
                    };
                    while let Ok(message) = ws.read() {
                        let tungstenite::Message::Text(text) = message else {
                            continue;
                        };
                        let ask: Value = serde_json::from_str(text.as_str()).unwrap();
                        let mut reply = json!({
                            "state": 0, "deviceState": 0, "feedState": 0,
                            "nozzleTemp": 25, "targetNozzleTemp": 0,
                            "bedTemp0": 25, "targetBedTemp0": 0, "maxNozzleTemp": 320,
                            "printFileName": "", "printProgress": 0, "printLeftTime": 0,
                        });
                        if ask["method"] == "set" {
                            let edit = ask["params"]["modifyMaterial"].clone();
                            let mut slot = slot.lock().unwrap();
                            for (key, value) in edit.as_object().unwrap() {
                                if key != "boxId" && key != "id" {
                                    slot[key] = value.clone();
                                }
                            }
                            sets.lock().unwrap().push(edit);
                            reply["modifyMaterial"] = json!(0);
                        }
                        reply["boxsInfo"] = json!({"materialBoxs": [
                            {"id": 1, "type": 0, "materials": [*slot.lock().unwrap()]}
                        ]});
                        if ws
                            .send(tungstenite::Message::text(reply.to_string()))
                            .is_err()
                        {
                            return;
                        }
                    }
                });
            }
        });
        port
    }

    fn info() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    line.clear();
                }
                let body = json!({"model": "F008", "mac": "AA:BB:CC:00:11:22", "version": "1"})
                    .to_string();
                let _ = write!(
                    &stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        port
    }

    #[test]
    fn one_save_writes_once_and_a_changed_slot_writes_nothing() {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let dir = std::env::temp_dir().join(format!("cfs-tray-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "my-printer".into(),
            link: Link::Lan {
                ip: "127.0.0.1".parse().unwrap(),
                ports: Ports {
                    web: info(),
                    moonraker: 1,
                    stock: stock(Arc::clone(&sets)),
                    halot: 1,
                    octoprint: 1,
                },
            },
            key: None,
        });
        fleet.save(&dir).unwrap();
        let pace = Pace {
            confirm: Duration::from_secs(1),
            ..Pace::default()
        };
        let request = || -> EditRequest {
            serde_json::from_value(json!({
                "printer": "my-printer",
                "boxId": 1,
                "slotId": 1,
                "edit": {
                    "material": "PETG", "vendor": "Generic", "name": "Black PETG",
                    "color": "#000000", "minTemp": 220, "maxTemp": 250
                },
                "expected": {
                    "state": "manual", "material": "PLA", "name": "Gray PLA", "color": "#808080"
                }
            }))
            .unwrap()
        };

        assert!(edit(&dir, request(), pace).unwrap().confirmed);
        {
            let sets = sets.lock().unwrap();
            assert_eq!(sets.len(), 1);
            assert_eq!(sets[0]["type"], "PETG");
            assert_eq!(sets[0]["color"], "#0000000");
        }

        // The tray still shows the gray PLA, so the same save again is refused.
        let stale = edit(&dir, request(), pace).unwrap_err();
        assert!(stale.contains("The spool changed"), "{stale}");
        assert_eq!(sets.lock().unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
