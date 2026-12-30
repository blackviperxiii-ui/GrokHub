use std::io::Cursor;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};
use serde_json::{json, Map, Value};
use tungstenite::Message;

use super::*;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "print-lab-send-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        fs::create_dir_all(dir.join("print-lab")).unwrap();
        Self(dir)
    }

    fn write_file(&self, name: &str, bytes: &[u8]) {
        fs::write(self.0.join("print-lab").join(name), bytes).unwrap();
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        out.start_file(*name, opts).unwrap();
        out.write_all(data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

fn painted_3mf(with_gcode: Option<&[u8]>) -> Vec<u8> {
    let model = br#"<model><object id="1"><mesh><triangles>
        <triangle v1="0" v2="1" v3="2" paint_color="4"/>
        <triangle v1="0" v2="2" v3="3" paint_color="8"/>
    </triangles></mesh></object></model>"#;
    let settings = br##"{"filament_colour":["#FF0000","#00FF00"],"filament_type":["PLA","PETG"]}"##;
    let slice_info = br##"<config><plate>
        <metadata key="index" value="1"/>
        <metadata key="prediction" value="1200"/>
        <filament id="1" type="PLA" color="#FF0000" used_g="10.0" used_m="3.3"/>
        <filament id="2" type="PETG" color="#00FF00" used_g="15.0" used_m="5.0"/>
    </plate></config>"##;
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("3D/Objects/object_1.model", model),
        ("Metadata/project_settings.config", settings),
        ("Metadata/slice_info.config", slice_info),
    ];
    if let Some(gcode) = with_gcode {
        entries.push(("Metadata/plate_1.gcode", gcode));
    }
    make_zip(&entries)
}

const SAMPLE_GCODE: &[u8] = b"\
; filament_type = PLA;PETG\n\
; filament_colour = #FF0000;#00FF00\n\
; filament used [g] = 10.0, 15.0\n\
T0\nG1 X10 Y10\nT1\nG1 X20 Y20\n";

/// Four filaments, of which only the second and fourth print.
const SPARSE_GCODE: &[u8] = b"\
; filament_type = PLA;PETG;PLA;PLA\n\
; filament_colour = #FF0000;#00FF00;#FFFFFF;#0000FF\n\
; filament used [g] = 0.0, 15.0, 0.0, 10.0\n\
T1\nG1 X10 Y10\nT3\nG1 X20 Y20\n";

struct MockK2 {
    ports: Ports,
    /// What the printer reports about itself on `:9999`.
    state: Arc<Mutex<Map<String, Value>>>,
    heard: Arc<Mutex<Vec<String>>>,
    uploads: Arc<Mutex<Vec<(String, usize)>>>,
}

impl MockK2 {
    fn start(box_map: Value) -> Self {
        Self::with_slot(box_map, 2)
    }

    /// `first` is the state the printer gives slot A1.
    fn with_slot(box_map: Value, first: i64) -> Self {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let uploads = Arc::new(Mutex::new(Vec::new()));

        let boxs = json!({"materialBoxs": [
            {"id": 1, "type": 0, "state": 1, "materials": [
                {"id": 0, "vendor": "Generic", "type": "PLA", "name": "PLA", "color": "#0ff0000", "state": first, "percent": 90, "selected": 0, "minTemp": 190, "maxTemp": 240},
                {"id": 1, "vendor": "Generic", "type": "PETG", "name": "PETG", "color": "#000ff00", "state": 2, "percent": 90, "selected": 0, "minTemp": 220, "maxTemp": 260},
                {"id": 2, "type": "", "state": 0},
                {"id": 3, "vendor": "Generic", "type": "PLA", "name": "PLA", "color": "#00000ff", "state": 2, "percent": 90, "selected": 0, "minTemp": 190, "maxTemp": 240},
            ]}
        ]});

        let Value::Object(mut base) = json!({
            "state": 0, "nozzleTemp": "27.510000", "targetNozzleTemp": 0,
            "bedTemp0": "25.1", "targetBedTemp0": 0, "maxNozzleTemp": 320,
            "maxBedTemp": 120, "printFileName": "", "printProgress": 0,
            "printLeftTime": 0, "deviceState": 0,
        }) else {
            unreachable!()
        };
        base.insert("boxsInfo".into(), boxs);
        let state = Arc::new(Mutex::new(base));

        // Web :80 (`/info`)
        let web_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let web_port = web_server.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            for req in web_server.incoming_requests() {
                let body = json!({"model": "F008", "mac": "AA:BB:CC:00:11:22", "version": "1"})
                    .to_string();
                let resp = tiny_http::Response::from_string(body).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
                let _ = req.respond(resp);
            }
        });

        // Stock :9999 WebSocket
        let ws_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ws_port = ws_listener.local_addr().unwrap().port();
        let ws_heard = Arc::clone(&heard);
        let ws_state = Arc::clone(&state);
        std::thread::spawn(move || {
            for incoming in ws_listener.incoming().flatten() {
                let heard = Arc::clone(&ws_heard);
                let state = Arc::clone(&ws_state);
                std::thread::spawn(move || {
                    let Ok(mut ws) = tungstenite::accept(incoming) else {
                        return;
                    };
                    let _ = ws.send(Message::text(r#"{"ModeCode":"heart_beat"}"#));
                    while let Ok(got) = ws.read() {
                        let Message::Text(text) = got else { continue };
                        let Ok(ask) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        let params = &ask["params"];
                        let mut now = state.lock().unwrap();
                        if ask["method"] == "set" {
                            heard.lock().unwrap().push(format!("set {params}"));
                            if params.get("multiColorPrint").is_some() {
                                now.insert("state".into(), json!(1));
                                now.insert(
                                    "printFileName".into(),
                                    json!("/mnt/UDISK/printer_data/gcodes/bird.gcode"),
                                );
                            }
                        }
                        let mut frame = now.clone();
                        for only_asked in ["boxsInfo", "retGcodeFileInfo2"] {
                            frame.remove(only_asked);
                        }
                        if params.get("boxsInfo").is_some() {
                            let mut only = Map::new();
                            if let Some(v) = now.get("boxsInfo") {
                                only.insert("boxsInfo".into(), v.clone());
                            }
                            frame = only;
                        }
                        drop(now);
                        let _ = ws.send(Message::text(Value::Object(frame).to_string()));
                    }
                });
            }
        });

        // Moonraker :7125
        let mr_server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let mr_port = mr_server.server_addr().to_ip().unwrap().port();
        let mr_uploads = Arc::clone(&uploads);
        let uploaded_size = Arc::new(Mutex::new(None::<usize>));
        std::thread::spawn(move || {
            for mut req in mr_server.incoming_requests() {
                let url = req.url().to_string();
                let method = req.method().as_str().to_string();
                let body = if method == "POST" && url.starts_with("/server/files/upload") {
                    let mut raw = Vec::new();
                    let _ = req.as_reader().read_to_end(&mut raw);
                    let text = String::from_utf8_lossy(&raw);
                    let name = text
                        .split("filename=\"")
                        .nth(1)
                        .and_then(|s| s.split('"').next())
                        .unwrap_or("bird.gcode")
                        .to_string();
                    let size = text
                        .split("filename=\"")
                        .nth(1)
                        .and_then(|s| s.split("\r\n\r\n").nth(1))
                        .and_then(|s| s.split("\r\n--").next())
                        .map_or(0, str::len);
                    mr_uploads.lock().unwrap().push((name.clone(), size));
                    *uploaded_size.lock().unwrap() = Some(size);
                    json!({"result": {"item": {"path": name, "size": size}}})
                } else if url == "/server/info" {
                    json!({"result": {"klippy_state": "ready"}})
                } else if url == "/server/files/roots" {
                    json!({"result": [{"name": "gcodes", "path": "/mnt/UDISK/printer_data/gcodes"}]})
                } else if url.starts_with("/server/files/metadata?filename=") {
                    let size = uploaded_size.lock().unwrap().unwrap_or(SAMPLE_GCODE.len());
                    json!({"result": {
                        "size": size,
                        "filament_type": "PLA;PETG",
                        "referenced_tools": [0, 1],
                        "filament_weights": [10.0, 15.0],
                        "filament_colors": ["#FF0000", "#00FF00"],
                        "first_layer_extr_temp": 220.0,
                    }})
                } else if url == "/printer/objects/query?box" {
                    json!({"result": {"status": {"box": {"map": box_map}}}})
                } else if url.starts_with("/printer/objects/query?") {
                    json!({"result": {"status": {
                        "webhooks": {"state": "ready"},
                        "print_stats": {"state": "standby", "filename": ""},
                        "display_status": {"progress": 0.0},
                        "extruder": {"temperature": 25.0, "target": 0.0},
                        "heater_bed": {"temperature": 25.0, "target": 0.0},
                    }}})
                } else {
                    json!({})
                };
                let resp = tiny_http::Response::from_string(body.to_string()).with_header(
                    tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                );
                let _ = req.respond(resp);
            }
        });

        Self {
            ports: Ports {
                web: web_port,
                moonraker: mr_port,
                stock: ws_port,
                halot: 1,
                octoprint: 1,
            },
            state,
            heard,
            uploads,
        }
    }

    fn count(&self, needle: &str) -> usize {
        self.heard
            .lock()
            .unwrap()
            .iter()
            .filter(|h| h.contains(needle))
            .count()
    }

    fn save_in_fleet(&self, dir: &Path) {
        let mut fleet = Fleet::load(dir).unwrap();
        fleet.put(FleetPrinter {
            name: "K2 Plus".into(),
            link: Link::Lan {
                ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                ports: self.ports,
            },
            key: None,
        });
        fleet.save(dir).unwrap();
    }
}

#[test]
fn inspect_painted_and_sliced_3mf_auto_maps_cfs_slots() {
    let dir = TempDir::new("inspect");
    let mock = MockK2::start(json!({"T0": "T1A", "T1": "T1B"}));
    mock.save_in_fleet(&dir.0);

    dir.write_file("raw.3mf", &painted_3mf(None));
    let raw_view = inspect(&dir.0, "raw.3mf", Some("K2 Plus")).unwrap();
    assert!(!raw_view.is_sliced);
    assert!(raw_view.has_paint_color);
    assert!(raw_view.has_slice_info);
    assert!(raw_view.has_cfs, "{raw_view:?}");
    assert_eq!(raw_view.upload_name, "raw.gcode");
    assert_eq!(raw_view.filaments.len(), 2);
    assert_eq!(raw_view.filaments[0].suggested_label.as_deref(), Some("A1"));
    assert_eq!(raw_view.filaments[1].suggested_label.as_deref(), Some("A2"));

    dir.write_file("bird.gcode.3mf", &painted_3mf(Some(SAMPLE_GCODE)));
    let sliced_view = inspect(&dir.0, "bird.gcode.3mf", Some("K2 Plus")).unwrap();
    assert!(sliced_view.is_sliced);
    assert_eq!(sliced_view.upload_name, "bird.gcode");
    let marks: Vec<(&str, &str)> = sliced_view
        .slots
        .iter()
        .map(|s| (s.label.as_str(), s.mark.as_str()))
        .collect();
    assert_eq!(marks, [("A1", ""), ("A2", ""), ("A3", "/"), ("A4", "")]);
}

#[test]
fn inspect_reads_a_file_once_until_it_changes_but_an_upload_always_reads_it() {
    let dir = TempDir::new("cached");
    let put = |bytes: &[u8], age: u64| {
        dir.write_file("bird.gcode.3mf", bytes);
        let path = dir.0.join("print-lab/bird.gcode.3mf");
        let file = fs::File::options().write(true).open(path).unwrap();
        let modified = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + age);
        file.set_modified(modified).unwrap();
    };
    let sliced = |dir: &TempDir| inspect(&dir.0, "bird.gcode.3mf", None).map(|v| v.is_sliced);
    let good = painted_3mf(Some(SAMPLE_GCODE));
    put(&good, 0);
    assert_eq!(sliced(&dir), Ok(true));

    // The same path, time and length: only a kept answer can still say true.
    let junk = vec![0; good.len()];
    put(&junk, 0);
    assert_eq!(sliced(&dir), Ok(true));
    let loaded = load_library_file(&dir.0, "bird.gcode.3mf");
    assert!(loaded.map_or(true, |file| file.gcode_bytes.is_none()));

    put(&junk, 1);
    assert_ne!(sliced(&dir), Ok(true));
    put(&painted_3mf(None), 1);
    assert_eq!(sliced(&dir), Ok(false));
}

#[test]
fn upload_only_uploads_gcode_and_never_starts_or_matches() {
    let dir = TempDir::new("upload");
    let mock = MockK2::start(json!({"T0": "T1A", "T1": "T1B"}));
    mock.save_in_fleet(&dir.0);
    dir.write_file("bird.gcode.3mf", &painted_3mf(Some(SAMPLE_GCODE)));

    let res = upload_only(&dir.0, "bird.gcode.3mf", "K2 Plus").unwrap();
    assert_eq!(res.uploaded_name, "bird.gcode");
    assert_eq!(res.bytes, SAMPLE_GCODE.len());
    assert_eq!(mock.uploads.lock().unwrap().len(), 1);
    assert_eq!(mock.count("colorMatch"), 0);
    assert_eq!(mock.count("multiColorPrint"), 0);
}

#[test]
fn prepare_and_approve_verifies_box_map_and_consumes_card_once() {
    let dir = TempDir::new("approve");
    let mock = MockK2::start(json!({"T0": "T1A", "T1": "T1B"}));
    mock.save_in_fleet(&dir.0);
    dir.write_file("bird.gcode.3mf", &painted_3mf(Some(SAMPLE_GCODE)));

    let card = prepare_print_with_pace(
        &dir.0,
        SendPrepareRequest {
            file: "bird.gcode.3mf".into(),
            printer: "K2 Plus".into(),
            mappings: vec![
                SlotMappingInput {
                    tool: 0,
                    slot: Some(SlotRefDto {
                        box_id: 1,
                        slot_id: 0,
                    }),
                },
                SlotMappingInput {
                    tool: 1,
                    slot: Some(SlotRefDto {
                        box_id: 1,
                        slot_id: 1,
                    }),
                },
            ],
            use_spool_holder: false,
            skip_self_test: false,
            waste: WasteReduction::default(),
        },
    )
    .unwrap();
    assert!(card.can_start, "{card:?}");
    let card_id = card.card_id.unwrap();
    assert_eq!(card.mappings.len(), 2);
    assert_eq!(card.mappings[0].slot_label, "A1");
    assert_eq!(card.mappings[1].slot_label, "A2");

    let pace = Pace {
        match_to_start: Duration::from_millis(10),
        confirm: Duration::from_millis(50),
        ..Pace::default()
    };
    let started = approve_print_with_pace(card_id, pace).unwrap();
    assert!(started.confirmed);
    assert_eq!(mock.count("colorMatch"), 1);
    assert_eq!(mock.count("multiColorPrint"), 1);

    // The panel says why another print can't start now.
    let view = inspect(&dir.0, "bird.gcode.3mf", Some("K2 Plus")).unwrap();
    assert_eq!(view.printer_busy.as_deref(), Some("printing"));

    // Second approve on same card must be rejected (one-shot Tier-2).
    let replay = approve_print_with_pace(card_id, pace);
    assert!(replay.is_err());
    assert_eq!(mock.count("multiColorPrint"), 1);
}

#[test]
fn prepare_and_approve_refuses_when_box_map_mismatches() {
    let dir = TempDir::new("mismatch");
    let mock = MockK2::start(json!({"T0": "T1D", "T1": "T1B"}));
    mock.save_in_fleet(&dir.0);
    dir.write_file("bird.gcode.3mf", &painted_3mf(Some(SAMPLE_GCODE)));

    let card = prepare_print_with_pace(
        &dir.0,
        SendPrepareRequest {
            file: "bird.gcode.3mf".into(),
            printer: "K2 Plus".into(),
            mappings: vec![
                SlotMappingInput {
                    tool: 0,
                    slot: Some(SlotRefDto {
                        box_id: 1,
                        slot_id: 0,
                    }),
                },
                SlotMappingInput {
                    tool: 1,
                    slot: Some(SlotRefDto {
                        box_id: 1,
                        slot_id: 1,
                    }),
                },
            ],
            use_spool_holder: false,
            skip_self_test: false,
            waste: WasteReduction::default(),
        },
    )
    .unwrap();
    let pace = Pace {
        match_to_start: Duration::from_millis(10),
        confirm: Duration::from_millis(50),
        ..Pace::default()
    };
    let err = approve_print_with_pace(card.card_id.unwrap(), pace).unwrap_err();
    assert!(err.contains("box.map"), "{err}");
    assert_eq!(mock.count("colorMatch"), 1);
    assert_eq!(mock.count("multiColorPrint"), 0);
}

#[test]
fn a_print_without_a_readable_slot_for_every_filament_sends_nothing() {
    let slot = |slot_id| Some(SlotRefDto { box_id: 1, slot_id });
    let refused = |first_state, slots: [Option<SlotRefDto>; 2]| {
        let dir = TempDir::new("blocked");
        let mock = MockK2::with_slot(json!({"T0": "T1A", "T1": "T1B"}), first_state);
        mock.save_in_fleet(&dir.0);
        dir.write_file("bird.gcode.3mf", &painted_3mf(Some(SAMPLE_GCODE)));
        let mappings = slots
            .into_iter()
            .zip(0..)
            .map(|(slot, tool)| SlotMappingInput { tool, slot })
            .collect();
        let why = prepare_print_with_pace(
            &dir.0,
            SendPrepareRequest {
                file: "bird.gcode.3mf".into(),
                printer: "K2 Plus".into(),
                mappings,
                use_spool_holder: false,
                skip_self_test: false,
                waste: WasteReduction::default(),
            },
        )
        .unwrap_err();
        assert_eq!(mock.uploads.lock().unwrap().len(), 0);
        assert_eq!(mock.count("set "), 0);
        why
    };
    assert_eq!(
        refused(2, [slot(0), None]),
        "Filament 2 has no CFS slot (--). Choose one, then print."
    );
    assert_eq!(
        refused(2, [None, None]),
        "Filament 1 has no CFS slot (--). Choose one, then print."
    );
    assert_eq!(
        refused(2, [slot(0), slot(2)]),
        "Slot A3 is empty (/). Load it or choose another."
    );
    // State 9 is one the printer never explained. The slot still lists PLA.
    let unread = refused(9, [slot(0), slot(1)]);
    assert!(unread.starts_with("Slot A1 shows ?"), "{unread}");
    assert!(
        unread.contains("left over from the spool before"),
        "{unread}"
    );
}

/// Ask for a print with no slots chosen, so preflight picks them.
fn prepare_auto(
    dir: &TempDir,
    file: &str,
    printer: &str,
    use_spool_holder: bool,
) -> Result<SendApprovalCard, String> {
    prepare_print_with_pace(
        &dir.0,
        SendPrepareRequest {
            file: file.into(),
            printer: printer.into(),
            mappings: Vec::new(),
            use_spool_holder,
            skip_self_test: false,
            waste: WasteReduction::default(),
        },
    )
}

#[test]
fn a_printer_that_is_not_ready_is_refused_before_anything_is_uploaded() {
    let refused = |report: Value, use_spool_holder| {
        let dir = TempDir::new("not-ready");
        let mock = MockK2::start(json!({"T0": "T1A", "T1": "T1B"}));
        mock.save_in_fleet(&dir.0);
        dir.write_file("bird.gcode", SAMPLE_GCODE);
        let Value::Object(report) = report else {
            unreachable!()
        };
        mock.state.lock().unwrap().extend(report);
        let why = prepare_auto(&dir, "bird.gcode", "K2 Plus", use_spool_holder).unwrap_err();
        assert_eq!(mock.uploads.lock().unwrap().len(), 0);
        assert_eq!(mock.count("set "), 0);
        why
    };
    for use_spool_holder in [false, true] {
        assert_eq!(
            refused(json!({"state": 1}), use_spool_holder),
            "K2 Plus is printing, so nothing was uploaded."
        );
        assert_eq!(
            refused(json!({"state": 5}), use_spool_holder),
            "K2 Plus is paused, so nothing was uploaded."
        );
        assert_eq!(
            refused(json!({"withSelfTest": 50}), use_spool_holder),
            "K2 Plus is getting ready, so nothing was uploaded."
        );
        let fault = refused(
            json!({"err": {"errcode": 2835, "key": 2835}}),
            use_spool_holder,
        );
        assert!(
            fault.starts_with("K2 Plus is reporting a fault, so nothing was uploaded."),
            "{fault}"
        );
        assert!(fault.contains("CFS filament cutter fault"), "{fault}");
    }
}

#[test]
fn an_auto_mapped_job_keeps_the_tool_numbers_the_file_uses() {
    let dir = TempDir::new("sparse");
    let mock = MockK2::start(json!({"T1": "T1B", "T3": "T1D"}));
    mock.save_in_fleet(&dir.0);
    dir.write_file("sparse.gcode", SPARSE_GCODE);

    let card = prepare_auto(&dir, "sparse.gcode", "K2 Plus", false).unwrap();
    assert!(card.can_start, "{card:?}");
    let mappings: Vec<(u8, &str, &str)> = card
        .mappings
        .iter()
        .map(|m| (m.tool, m.tool_id.as_str(), m.slot_label.as_str()))
        .collect();
    assert_eq!(mappings, [(1, "T1B", "A2"), (3, "T1D", "A4")]);
    assert_eq!(mock.uploads.lock().unwrap().len(), 1);
}

#[test]
fn a_printer_is_found_by_name_in_any_case() {
    let dir = TempDir::new("name-case");
    let mock = MockK2::start(json!({"T0": "T1A", "T1": "T1B"}));
    mock.save_in_fleet(&dir.0);

    let (name, target) = target_for(&dir.0, "k2 pLUS").unwrap();
    assert_eq!(name, "K2 Plus");
    let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    assert_eq!(
        target.link,
        Link::Lan {
            ip,
            ports: mock.ports
        }
    );
    assert_eq!(
        target_for(&dir.0, "K2 Plu").unwrap_err(),
        "Unknown printer: K2 Plu"
    );
}
