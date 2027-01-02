use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::fake::{Fake, Script};
use super::*;

const PACE: Pace = Pace {
    match_to_start: Duration::from_millis(1500),
    confirm: Duration::from_secs(2),
    poll: Duration::from_millis(20),
    quiet: Duration::from_millis(400),
};
/// Nobody pressed Stop.
const GO: fn() -> bool = || false;
const V3_SE: &str = "FIRMWARE_NAME:Marlin 2.1.2 (Apr 13 2023) SOURCE_CODE_URL:github.com/MarlinFirmware/Marlin PROTOCOL_VERSION:1.0 MACHINE_TYPE:Ender-3 V3 KE EXTRUDER_COUNT:1\nCap:AUTOLEVEL:1\nok\n";

fn web(fake: &Fake, model: &'static str, mac: &'static str) -> u16 {
    fake.http(move |line, _| {
        (line == "GET /info").then(|| (200, json!({"model": model, "mac": mac, "version": "1"})))
    })
}

fn idle() -> Map<String, Value> {
    let Value::Object(state) = json!({
        "state": 0, "nozzleTemp": "27.510000", "targetNozzleTemp": 0,
        "bedTemp0": "25.1", "targetBedTemp0": 0, "maxNozzleTemp": 320,
        "maxBedTemp": 120, "printFileName": "", "printProgress": 0,
        "printLeftTime": 0, "deviceState": 0,
    }) else {
        unreachable!()
    };
    state
}

fn slot(id: i64, material: &str, color: &str, percent: i64, selected: i64) -> Value {
    json!({
        "id": id, "vendor": "Generic", "type": material, "name": material,
        "color": color, "minTemp": 190, "maxTemp": 240, "percent": percent,
        "state": 2, "selected": selected,
    })
}

/// A K2 Plus: Moonraker for files, the Creality WebSocket for the CFS.
/// `react` is what a command does to it.
fn k2(
    materials: &'static str,
    react: impl Fn(&Value, &mut Map<String, Value>) -> bool + Send + Sync + 'static,
) -> Fake {
    let mut fake = Fake::new();
    *fake.state.lock().unwrap() = idle();
    fake.state.lock().unwrap().insert(
        "boxsInfo".into(),
        json!({"materialBoxs": [
            {"id": 0, "type": 1, "state": 1, "materials": [
                {"id": 0, "type": "TPU", "color": "#0111111", "state": 1, "minTemp": 190, "maxTemp": 240}]},
            {"id": 1, "type": 0, "state": 1, "materials": [
                slot(0, "PLA", "#0ff0000", 90, 0), slot(1, "PETG", "#000ff00", 90, 0),
                {"id": 2, "type": "", "state": 0}, slot(3, "PLA", "#00000ff", 1, 0)]},
        ]}),
    );
    fake.ports.web = web(&fake, "F008", "AA:BB:CC:00:11:22");
    // What the printer made of the last spool match.
    let matched = std::sync::Arc::new(std::sync::Mutex::new(Map::new()));
    let seen = matched.clone();
    fake.ports.stock = fake.stock(move |set, state| {
        if let Some(list) = set.pointer("/colorMatch/list").and_then(Value::as_array) {
            *seen.lock().unwrap() = list
                .iter()
                .map(|row| {
                    let letter = (b'A' + row["materialId"].as_u64().unwrap() as u8) as char;
                    let slot = format!("T{}{letter}", row["boxId"]);
                    (row["id"].as_str().unwrap().to_string(), json!(slot))
                })
                .collect();
        }
        react(set, state)
    });
    fake.ports.moonraker = fake.http(move |line, _| match line {
        "GET /printer/objects/query?box" => {
            let map = matched.lock().unwrap().clone();
            Some((200, json!({"result": {"status": {"box": {"map": map}}}})))
        }
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        "GET /server/files/roots" => Some((
            200,
            json!({"result": [{"name": "gcodes", "path": "/mnt/UDISK/printer_data/gcodes"}]}),
        )),
        "GET /server/files/metadata?filename=cube.gcode" => Some((
            200,
            json!({"result": {
                "size": 1000, "filament_type": materials, "referenced_tools": [0],
                "filament_weights": [100.0], "filament_colors": ["#FE0000"],
                "first_layer_extr_temp": 220.0,
            }}),
        )),
        _ => None,
    });
    fake
}

/// A `react` that starts printing when told to.
fn prints(set: &Value, state: &mut Map<String, Value>) -> bool {
    if set.get("multiColorPrint").is_some() || set.get("opGcodeFile").is_some() {
        state.insert("state".into(), json!(1));
        state.insert(
            "printFileName".into(),
            json!("/mnt/UDISK/printer_data/gcodes/cube.gcode"),
        );
    }
    if set.get("pause") == Some(&json!(1)) {
        state.insert("state".into(), json!(5));
    }
    true
}

/// Every `set` the printer was sent, in order.
fn sets(fake: &Fake) -> Vec<Value> {
    fake.heard()
        .iter()
        .filter_map(|h| serde_json::from_str(h.strip_prefix("set ")?).ok())
        .collect()
}

fn ask() -> PreflightAsk {
    PreflightAsk {
        file: "cube.gcode".into(),
        ..PreflightAsk::default()
    }
}

fn receipt(fake: &Fake, ask: PreflightAsk) -> Receipt {
    let done = preflight(&fake.target(), ask).unwrap();
    done.receipt
        .unwrap_or_else(|| panic!("no receipt: {:?}", done.checks))
}

fn failed(fake: &Fake, ask: PreflightAsk) -> String {
    let done = preflight(&fake.target(), ask).unwrap();
    assert!(done.receipt.is_none());
    done.checks
        .iter()
        .filter(|c| c.verdict == Verdict::Fail)
        .map(|c| c.detail.clone())
        .collect::<Vec<_>>()
        .join(" ")
}

fn tapped() -> UserTap {
    UserTap::on_card(Instant::now())
}

fn run(fake: &Fake, action: Action) -> Result<Sent, ControlError> {
    let target = fake.target();
    let seen = snapshot(&target).unwrap();
    act(
        ActionPermit::new(target, seen, action, tapped()).unwrap(),
        PACE,
        &GO,
    )
}

// --- Fingerprints ---

#[test]
fn a_k2_plus_is_moonraker_with_the_creality_socket_beside_it() {
    let fake = k2("PLA", |_, _| true);
    let print = probe(&fake.target()).unwrap();
    assert_eq!(print.bucket, Bucket::Moonraker);
    assert!(print.creality_ws);
    assert_eq!(print.mac.as_deref(), Some("aa:bb:cc:00:11:22"));
    assert_eq!(print.model.as_deref(), Some("F008"));
    // Realistic K2 Plus /info board code, not the user-set hostname.
    assert!(
        is_k2_plus(print.model.as_deref(), "ViperK2Plus"),
        "F008 from GET /info must mark K2 Plus"
    );
    assert!(is_k2_plus(print.model.as_deref(), "shop"));
}

#[test]
fn the_code_a_printer_reports_names_its_catalog_model() {
    let catalog = crate::print3d::ProfileRegistry::bundled().unwrap();
    let fake = k2("PLA", |_, _| true);
    let print = probe(&fake.target()).unwrap();
    assert_eq!(
        catalog.model_of(print.model.as_deref().unwrap()),
        Some("Creality K2 Plus")
    );
    for (reported, model) in [
        ("F012", Some("Creality K2 Pro")),
        ("f021", Some("Creality K2")),
        ("F005", Some("Creality Ender-3 V3 KE")),
        ("F018", Some("Creality Hi")),
        ("CR-K1", Some("Creality K1")),
        ("CR-K1 Max", Some("Creality K1 Max")),
        ("K2Plus", Some("Creality K2 Plus")),
        ("K1C-5C3A", Some("Creality K1C")),
        ("SPARKX i7", Some("Creality SPARKX i7")),
        ("F999", None),
        ("K1 Max in the garage", None),
        ("", None),
    ] {
        assert_eq!(catalog.model_of(reported), model, "{reported}");
    }
    for (code, model) in router::MODEL_CODES {
        assert_eq!(catalog.model_of(code), Some(*model), "{code}");
    }
}

#[test]
fn a_rooted_k1_without_the_socket_is_moonraker_alone() {
    let mut fake = Fake::new();
    fake.ports.moonraker =
        fake.http(|_, _| Some((200, json!({"result": {"klippy_state": "shutdown"}}))));
    let print = probe(&fake.target()).unwrap();
    assert_eq!(print.bucket, Bucket::Moonraker);
    assert!(!print.creality_ws);
}

/// The two differ by one letter and share no protocol, and each one here
/// claims the other's name.
#[test]
fn an_ender_3_v3_ke_is_creality_os_and_a_v3_se_is_marlin_whatever_they_are_called() {
    let mut ke = Fake::new();
    *ke.state.lock().unwrap() = idle();
    ke.ports.web = web(&ke, "Ender-3 V3 SE", "aa:bb:cc:00:00:01");
    ke.ports.stock = ke.stock(|_, _| true);
    let print = probe(&ke.target()).unwrap();
    assert_eq!(print.bucket, Bucket::CrealityOs);
    assert_eq!(print.model.as_deref(), Some("Ender-3 V3 SE"));

    let mut se = Script::new(|_| V3_SE);
    let print = marlin::fingerprint_on(&mut se).unwrap();
    assert_eq!(print.bucket, Bucket::Marlin);
    assert_eq!(print.model.as_deref(), Some("Ender-3 V3 KE"));
    assert_eq!(se.heard, ["M115"]);
}

#[test]
fn a_halot_answers_on_its_own_port_even_without_its_token() {
    let mut fake = Fake::new();
    fake.state
        .lock()
        .unwrap()
        .insert("status".into(), json!("TOKEN_ERROR"));
    fake.ports.halot = fake.halot();
    assert_eq!(probe(&fake.target()).unwrap().bucket, Bucket::Halot);
    assert!(snapshot(&fake.target()).unwrap_err().contains("token"));
}

#[test]
fn octoprint_is_found_by_its_version_answer() {
    let mut fake = Fake::new();
    fake.ports.octoprint = fake.http(|line, _| {
        (line == "GET /api/version")
            .then(|| (200, json!({"api": "0.1", "text": "OctoPrint 1.11.0"})))
    });
    assert_eq!(probe(&fake.target()).unwrap().bucket, Bucket::OctoPrint);
}

#[test]
fn open_ports_that_do_not_speak_a_printer_s_protocol_are_no_printer() {
    let mut fake = Fake::new();
    fake.ports.web = web(&fake, "K2 Plus", "aa:bb:cc:00:00:02");
    fake.ports.moonraker = fake.http(|_, _| Some((200, json!({"hello": "world"}))));
    fake.ports.stock = fake.stranger();
    fake.ports.halot = fake.stranger();
    fake.ports.octoprint = fake.http(|_, _| Some((200, json!({"text": "Router"}))));
    assert_eq!(probe(&fake.target()), Err(ProbeError::Unrecognized));

    let mut reprap = Script::new(|_| "FIRMWARE_NAME:RepRapFirmware MACHINE_TYPE:Ender-3\nok\n");
    assert!(marlin::fingerprint_on(&mut reprap).is_err());

    let mut away = fake.target();
    away.link = Link::Lan {
        ip: "8.8.8.8".parse().unwrap(),
        ports: fake.ports,
    };
    assert_eq!(probe(&away), Err(ProbeError::NotLan));
}

/// Rooting a K1 or an update moves it between protocols while the saved
/// printer stays the same.
#[test]
fn every_connect_probes_again() {
    let mut fake = Fake::new();
    *fake.state.lock().unwrap() = idle();
    fake.ports.stock = fake.stock(|_, _| true);
    let rooted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let is_rooted = std::sync::Arc::clone(&rooted);
    fake.ports.moonraker = fake.http(move |_, _| {
        is_rooted
            .load(std::sync::atomic::Ordering::SeqCst)
            .then(|| (200, json!({"result": {"klippy_state": "ready"}})))
    });
    let target = fake.target();
    let stock = snapshot(&target).unwrap();
    assert_eq!(stock.fingerprint.bucket, Bucket::CrealityOs);

    rooted.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(probe(&target).unwrap().bucket, Bucket::Moonraker);
    // A command approved for the printer as it was does not go out.
    let permit = ActionPermit::new(target, stock, Action::Home(Axes::All), tapped()).unwrap();
    assert!(matches!(
        act(permit, PACE, &GO),
        Err(ControlError::Refused(_))
    ));
    assert_eq!(fake.count("set "), 0);
}

// --- Status ---

#[test]
fn stock_status_reads_the_firmware_s_own_spellings() {
    let mut fake = Fake::new();
    {
        let mut state = fake.state.lock().unwrap();
        *state = idle();
        for (key, value) in [
            ("state", json!(1)),
            (
                "printFileName",
                json!("/usr/data/printer_data/gcodes/cube.gcode"),
            ),
            ("printProgress", json!(50)),
            ("printLeftTime", json!(754)),
            ("printJobTime", json!(3600)),
            ("led", json!(0)),
            ("lightSw", json!(1)),
            ("humbnail", json!("/usr/data/creality/thumb.png")),
            ("nozzleMaterailStatus", json!(1)),
            ("layer", json!(12)),
            ("TotalLayer", json!(200)),
        ] {
            state.insert(key.into(), value);
        }
        state.insert(
            "boxsInfo".into(),
            json!({"materialBoxs": [
                {"id": 0, "type": 1, "materials": [{"id": 0, "type": "PLA", "state": 1}]},
                {"id": 1, "type": 0, "materials": [slot(0, "PLA", "#0Ff0000", 50, 1), slot(1, "PLA", "#0", 50, 0)]},
                {"id": 2, "type": 2, "materials": [slot(0, "ASA", "#0ffffff", 50, 0)]},
                {"id": 3, "type": 7, "materials": [slot(0, "PLA", "#0ffffff", 50, 0)]},
            ]}),
        );
    }
    fake.ports.stock = fake.stock(|_, _| true);
    let snap = snapshot(&fake.target()).unwrap();
    let t = &snap.telemetry;
    assert_eq!(t.state, JobState::Printing);
    assert_eq!(t.file.as_deref(), Some("cube.gcode"));
    assert_eq!(t.eta_secs, Some(754));
    assert_eq!(t.light, Some(true));
    assert_eq!(t.thumbnail.as_deref(), Some("/usr/data/creality/thumb.png"));
    assert_eq!(t.nozzle_material_status, Some(1));
    assert_eq!((t.layer, t.layers), (Some(12), Some(200)));
    assert_eq!(t.nozzle.unwrap().now, 27.51);
    let cfs = snap.cfs.unwrap();
    let kinds: Vec<BoxKind> = cfs.boxes.iter().map(|b| b.kind).collect();
    assert_eq!(
        kinds,
        [
            BoxKind::SpoolHolder,
            BoxKind::Cfs,
            BoxKind::Cfs,
            BoxKind::Unknown
        ]
    );
    // Two slots in one unit and one in the other; the unknown box feeds nothing.
    let feeds: Vec<String> = cfs.feed_slots().map(|s| s.at.to_string()).collect();
    assert_eq!(feeds, ["box 1 slot 1", "box 1 slot 2", "box 2 slot 1"]);
    assert_eq!(cfs.selected().unwrap().color.as_deref(), Some("#ff0000"));
    // The heartbeat got its answer, and reading sent no command.
    assert!(fake.heard().contains(&"said ok".to_string()));
    assert_eq!(fake.count("set "), 0);
}

#[test]
fn marlin_status_never_reads_a_paused_print_as_idle() {
    let mut printing = Script::new(|line| match line {
        "M105" => "ok T:201.3 /210.0 B:59.8 /60.0 @:0 B@:0\n",
        _ => "SD printing byte 250/1000\nok\n",
    });
    let t = marlin::status_on(&mut printing).unwrap();
    assert_eq!(t.state, JobState::Printing);
    assert_eq!(t.progress_pct, Some(25.0));
    assert_eq!(
        t.nozzle,
        Some(Temp {
            now: 201.3,
            target: 210.0
        })
    );

    let mut paused = Script::new(|line| match line {
        "M105" => "ok T:201.3 /210.0 B:59.8 /60.0\n",
        _ => "Not SD printing\nok\n",
    });
    assert_eq!(
        marlin::status_on(&mut paused).unwrap().state,
        JobState::Unknown
    );
}

// --- Checks before a print ---

#[test]
fn a_clean_set_of_checks_leaves_a_receipt_and_asks_for_the_plate() {
    let fake = k2("PLA", |_, _| true);
    let done = preflight(&fake.target(), ask()).unwrap();
    let plate = done
        .checks
        .iter()
        .find(|c| c.what == "Build plate")
        .unwrap();
    assert_eq!(plate.verdict, Verdict::Confirm);
    let receipt = done.receipt.unwrap();
    // The nearest color wins: red wants slot 1, not the blue PLA in slot 4.
    assert_eq!(
        receipt.slot_plan().unwrap().slots[0].at,
        SlotRef {
            box_id: 1,
            slot_id: 0
        }
    );
    assert_eq!(fake.count("set "), 0);
}

#[test]
fn checks_that_fail_leave_no_receipt() {
    let fake = k2("PLA", |_, _| true);
    let slots = |box_id, slot_id| PreflightAsk {
        feed: Feed::Slots(vec![(0, SlotRef { box_id, slot_id })]),
        ..ask()
    };
    assert!(failed(&fake, slots(1, 1)).contains("materials don't match"));
    assert!(failed(&fake, slots(1, 2)).contains("No loaded CFS slot"));
    assert!(failed(&fake, slots(9, 0)).contains("No loaded CFS slot"));
    // 1 % of a spool is about 10 g, and 100 g and its purging is 110.
    assert_eq!(
        failed(&fake, slots(1, 3)),
        "box 1 slot 4 has about 10 g and the print needs about 110 g with purging."
    );
    let missing = PreflightAsk {
        file: "other.gcode".into(),
        ..ask()
    };
    assert!(failed(&fake, missing).contains("not on the printer"));
    // A tool the mapping leaves out.
    let gap = PreflightAsk {
        feed: Feed::Slots(vec![]),
        ..ask()
    };
    assert!(failed(&fake, gap).contains("filament 1"));

    fake.state.lock().unwrap().insert("state".into(), json!(1));
    assert!(failed(&fake, ask()).contains("It is printing."));
    fake.state.lock().unwrap().insert("state".into(), json!(42));
    assert!(failed(&fake, ask()).contains("a state it didn't explain"));
}

#[test]
fn a_file_that_is_not_the_one_uploaded_fails() {
    let fake = k2("PLA", |_, _| true);
    let mut job = JobFacts::from_gcode(&b"T0\n; filament_type = PLA\n"[..])
        .unwrap()
        .unwrap();
    assert_eq!(job.bytes, Some(25));
    let ours = PreflightAsk {
        job: Some(job.clone()),
        ..ask()
    };
    assert!(failed(&fake, ours).contains("not the one that was uploaded"));
    job.bytes = Some(1000);
    receipt(
        &fake,
        PreflightAsk {
            job: Some(job),
            ..ask()
        },
    );
}

#[test]
fn a_sliced_file_says_what_each_used_filament_needs() {
    let gcode = "\
M104 S220
T0
G1 X1 E1
T2 ; blue
G1 X1 E1
; filament used [g] = 12.50, 0.00, 3.25
; filament_colour = #FF0000;#00FF00;#0000FF
; filament_type = PLA;PETG;PLA
; nozzle_temperature = 220,240,215
";
    let job = JobFacts::from_gcode(gcode.as_bytes()).unwrap().unwrap();
    let need = |tool, color: &str, grams, temp| ToolNeed {
        tool,
        material: Some("PLA".into()),
        color: Some(color.into()),
        grams: Some(grams),
        nozzle_temp: Some(temp),
    };
    assert_eq!(
        job.tools,
        [
            need(0, "#ff0000", 12.5, 220.0),
            need(2, "#0000ff", 3.25, 215.0)
        ]
    );
    assert_eq!(JobFacts::from_gcode(&b"G28\n"[..]).unwrap(), None);
}

// --- Starting ---

#[test]
fn a_cfs_print_sends_the_match_waits_and_then_starts_once_with_the_self_test_on() {
    let fake = k2("PLA", prints);
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    assert_eq!(start(permit, PACE, &GO), Ok(Sent { confirmed: true }));
    let path = "/mnt/UDISK/printer_data/gcodes/cube.gcode";
    let sets = sets(&fake);
    assert_eq!(
        sets,
        [
            json!({"colorMatch": {"path": path, "list": [
                {"id": "T1A", "type": "PLA", "color": "#ff0000", "boxId": 1, "materialId": 0}]}}),
            json!({"multiColorPrint": {"gcode": path, "enableSelfTest": 1}}),
        ]
    );
    let gap = fake.when("multiColorPrint") - fake.when("colorMatch");
    assert!(
        (1450..3000).contains(&gap.as_millis()),
        "{gap:?} between the match and the start"
    );
}

#[test]
fn the_self_test_is_off_only_for_tpu_or_when_asked() {
    assert_eq!(SelfTest::for_job(&["PLA"], false).wire(), 1);
    assert_eq!(SelfTest::for_job(&["PETG", "PLA"], false).wire(), 1);
    assert_eq!(SelfTest::for_job(&["TPU 95A"], false).wire(), 0);
    assert_eq!(SelfTest::for_job(&["PLA"], true).wire(), 0);

    for name in [
        "eSUN TPU-95A",
        "tpe",
        "Generic FLEX",
        "PEBA",
        "Soft 85A",
        "Soft 95A",
    ] {
        assert_eq!(SelfTest::for_job(&[name], false), SelfTest::Off);
    }
    for name in ["ABS", "Reflex", "Output", "PETG"] {
        assert_eq!(SelfTest::for_job(&[name], false), SelfTest::On);
    }
    // On the wire too: TPU from the spool holder, which takes no match.
    let fake = k2("TPU", prints);
    let holder = PreflightAsk {
        feed: Feed::SpoolHolder,
        ..ask()
    };
    let permit = StartPermit::new(receipt(&fake, holder), tapped()).unwrap();
    start(permit, PACE, &GO).unwrap();
    // The printer keeps the choice, so it is set first and then the print starts.
    assert_eq!(
        sets(&fake),
        [
            json!({"enableSelfTest": 0}),
            json!({"opGcodeFile": "printprt:/mnt/UDISK/printer_data/gcodes/cube.gcode", "enableSelfTest": 0}),
        ]
    );
    assert_eq!(fake.count("colorMatch"), 0);
}

#[test]
fn gcode_sliced_for_another_model_warns_and_still_starts() {
    let mut fake = k2("PLA", prints);
    fake.ports.web = web(&fake, "F012", "AA:BB:CC:00:11:22");
    let check = |model: &str| {
        let gcode = format!("T0\n; filament_type = PLA\n; printer_model = {model}\n");
        let mut job = JobFacts::from_gcode(gcode.as_bytes()).unwrap().unwrap();
        // The fake printer holds a file of another size.
        job.bytes = None;
        let ask = PreflightAsk {
            job: Some(job),
            ..ask()
        };
        let done = preflight(&fake.target(), ask).unwrap();
        let warned: Vec<_> = done
            .checks
            .into_iter()
            .filter(|c| c.what == "Printer model")
            .map(|c| (c.verdict, c.detail))
            .collect();
        (warned, done.receipt.expect("the print can still start"))
    };
    assert_eq!(check("Creality K2 Pro").0, []);
    assert_eq!(check("Some Custom Printer").0, []);
    let (warned, receipt) = check("Creality K2 Plus");
    assert_eq!(
        warned,
        [(
            Verdict::Confirm,
            "This file was sliced for a Creality K2 Plus, but this printer is a Creality K2 Pro. It may not print correctly."
                .to_string()
        )]
    );
    let permit = StartPermit::new(receipt, tapped()).unwrap();
    assert_eq!(start(permit, PACE, &GO), Ok(Sent { confirmed: true }));
}

#[test]
fn a_file_sliced_with_a_measured_pressure_advance_skips_the_self_test() {
    let sent = |notes: &str| {
        let fake = k2("PLA", prints);
        let gcode = format!("T0\n; filament_type = PLA;PLA\n; filament_notes = {notes}\n");
        let mut job = JobFacts::from_gcode(gcode.as_bytes()).unwrap().unwrap();
        // The fake printer holds a file of another size.
        job.bytes = None;
        let ask = PreflightAsk {
            job: Some(job),
            ..ask()
        };
        let permit = StartPermit::new(receipt(&fake, ask), tapped()).unwrap();
        start(permit, PACE, &GO).unwrap();
        let start: Value =
            serde_json::from_str(fake.heard().last().unwrap().strip_prefix("set ").unwrap())
                .unwrap();
        start["multiColorPrint"]["enableSelfTest"].clone()
    };
    assert_eq!(sent("\"manual pressure advance\";\"\""), json!(0));
    // Only the second filament was measured, and this file never uses it.
    assert_eq!(sent("\"\";\"manual pressure advance\""), json!(1));
    // Bambu Studio writes them with commas and no quotes.
    assert_eq!(sent("manual pressure advance,\\\"\\\""), json!(0));
    assert_eq!(sent("\\\"\\\",manual pressure advance"), json!(1));
    // Commas inside a note don't tell whose it is.
    assert_eq!(sent("manual pressure advance,dry, 8 h"), json!(1));
    assert_eq!(sent("\"\";\"dry before use\""), json!(1));
}

#[test]
fn a_refused_match_never_reaches_the_start() {
    let fake = k2("PLA", |set, state| {
        if set.get("colorMatch").is_some() {
            state.insert("err".into(), json!({"errcode": 2843, "key": 843}));
        }
        true
    });
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    let why = start(permit, PACE, &GO).unwrap_err();
    assert!(matches!(why, ControlError::Refused(_)), "{why:?}");
    assert_eq!(fake.count("multiColorPrint"), 0);
}

#[test]
fn a_start_that_gets_no_answer_is_never_sent_again() {
    let fake = k2("PLA", |set, _| set.get("multiColorPrint").is_none());
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    assert_eq!(start(permit, PACE, &GO), Ok(Sent { confirmed: false }));
    assert_eq!(fake.count("multiColorPrint"), 1);

    // Over HTTP a hang-up is "may have run", and it is one request too.
    let mut fake = Fake::new();
    fake.ports.moonraker = fake.http(|line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        "GET /server/files/roots" => Some((
            200,
            json!({"result": [{"name": "gcodes", "path": "/data/gcodes"}]}),
        )),
        l if l.starts_with("GET /server/files/metadata") => {
            Some((200, json!({"result": {"size": 1, "filament_type": "PLA"}})))
        }
        l if l.starts_with("GET /printer/objects/query") => Some((
            200,
            json!({"result": {"status": {
                "webhooks": {"state": "ready"}, "print_stats": {"state": "standby"}}}}),
        )),
        _ => Some((0, json!({}))),
    });
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    assert!(matches!(
        start(permit, PACE, &GO),
        Err(ControlError::Unknown(_))
    ));
    assert_eq!(
        fake.heard(),
        ["POST /printer/print/start?filename=cube.gcode "]
    );
}

#[test]
fn a_start_needs_a_tap_that_came_after_the_checks_and_is_still_fresh() {
    let fake = k2("PLA", prints);
    let before = Instant::now();
    let checks = receipt(&fake, ask());
    let early = StartPermit::new(checks, UserTap::on_card(before)).unwrap_err();
    assert!(early.to_string().contains("out of date"), "{early}");

    let old = Instant::now().checked_sub(TAP_TTL + Duration::from_secs(1));
    let stale = UserTap::on_card(old.expect("the machine has been up for a while"));
    let late = StartPermit::new(receipt(&fake, ask()), stale).unwrap_err();
    assert!(late.to_string().contains("too old"), "{late}");

    let mut checks = receipt(&fake, ask());
    checks.issued -= RECEIPT_TTL + Duration::from_secs(1);
    assert!(StartPermit::new(checks, tapped()).is_err());
    assert_eq!(fake.count("set "), 0);
}

#[test]
fn a_start_is_refused_when_the_printer_changed_since_the_checks() {
    let fake = k2("PLA", prints);
    let go = |fake: &Fake, change: &dyn Fn(&mut Map<String, Value>)| {
        *fake.state.lock().unwrap() = {
            let mut state = idle();
            state.insert(
                "boxsInfo".into(),
                json!({"materialBoxs": [{"id": 1, "type": 0, "materials": [
                    slot(0, "PLA", "#0ff0000", 90, 0)]}]}),
            );
            state
        };
        let permit = StartPermit::new(receipt(fake, ask()), tapped()).unwrap();
        change(&mut fake.state.lock().unwrap());
        start(permit, PACE, &GO).unwrap_err().to_string()
    };
    let busy = go(&fake, &|s| {
        s.insert("state".into(), json!(1));
    });
    assert!(busy.contains("the printer is printing"), "{busy}");
    let swapped = go(&fake, &|s| {
        s.insert(
            "boxsInfo".into(),
            json!({"materialBoxs": [{"id": 1, "type": 0, "materials": [
                slot(0, "ABS", "#0ff0000", 90, 0)]}]}),
        );
    });
    assert!(swapped.contains("a spool in the CFS changed"), "{swapped}");
    assert_eq!(fake.count("set "), 0);
}

// --- While it prints ---

#[test]
fn a_wrong_slot_pauses_the_print_once_and_never_cancels_it() {
    let fake = k2("PLA", prints);
    let checks = receipt(&fake, ask());
    let (target, seen) = (checks.printer().0.clone(), checks.printer().1.clone());
    let plan = checks.slot_plan().unwrap();
    start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO).unwrap();
    let show = |layer: i64, from_wrong: i64| {
        let mut state = fake.state.lock().unwrap();
        state.insert("layer".into(), json!(layer));
        state["boxsInfo"]["materialBoxs"][1]["materials"][1]["selected"] = json!(from_wrong);
    };
    // The last print's layer is still on show while this one purges.
    show(200, 1);
    let wrong = SlotRef {
        box_id: 1,
        slot_id: 1,
    };
    let end = std::thread::scope(|s| {
        let watch = s.spawn(|| watch_slots(&target, &seen, &plan, PACE, &GO));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(fake.count("pause"), 0);
        show(0, 0);
        std::thread::sleep(Duration::from_millis(500));
        show(1, 1);
        watch.join().unwrap()
    });
    let paused = SlotWatch::Wrong {
        at: wrong,
        paused: true,
    };
    assert_eq!(end, paused);
    assert_eq!(fake.count(r#"set {"pause":1}"#), 1);
    assert_eq!(fake.count("stop"), 0);
}

#[test]
fn the_right_slot_and_another_file_are_left_alone() {
    let fake = k2("PLA", prints);
    let plan = receipt(&fake, ask()).slot_plan().unwrap();
    let show = |file: &str, layer: i64, slot: usize| {
        let mut state = fake.state.lock().unwrap();
        state.insert("state".into(), json!(1));
        state.insert("printFileName".into(), json!(format!("/x/{file}")));
        state.insert("layer".into(), json!(layer));
        for (at, material) in state["boxsInfo"]["materialBoxs"][1]["materials"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            material["selected"] = json!(i64::from(at == slot));
        }
        drop(state);
        slot_fault(&snapshot(&fake.target()).unwrap(), &plan)
    };
    assert_eq!(show("cube.gcode", 1, 0), None);
    // Loading before the first layer, and a print someone else started.
    assert_eq!(show("cube.gcode", 0, 1), None);
    assert_eq!(show("vase.gcode", 1, 1), None);
    assert_eq!(
        show("cube.gcode", 1, 1),
        Some(SlotRef {
            box_id: 1,
            slot_id: 1
        })
    );
}

/// The printer moves to a slot with the same filament when one runs out.
#[test]
fn a_refill_from_the_same_filament_is_not_a_wrong_slot() {
    let fake = k2("PLA", prints);
    let plan = receipt(&fake, ask()).slot_plan().unwrap();
    let mut state = fake.state.lock().unwrap();
    state.insert("state".into(), json!(1));
    state.insert("printFileName".into(), json!("/x/cube.gcode"));
    state.insert("layer".into(), json!(9));
    let slots = &mut state["boxsInfo"]["materialBoxs"][1]["materials"];
    slots[3]["selected"] = json!(1);
    slots[3]["color"] = json!("#0ff0000");
    drop(state);
    let look = || slot_fault(&snapshot(&fake.target()).unwrap(), &plan);
    assert_eq!(look(), None);
    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][3]["color"] =
        json!("#00000ff");
    assert_eq!(
        look(),
        Some(SlotRef {
            box_id: 1,
            slot_id: 3
        })
    );
}

/// The next print was not approved with this one's spools, whoever started it.
#[test]
fn the_watch_ends_with_its_own_print() {
    let fake = k2("PLA", prints);
    let checks = receipt(&fake, ask());
    let (target, seen) = (checks.printer().0.clone(), checks.printer().1.clone());
    let plan = checks.slot_plan().unwrap();
    let set = |fields: &[(&str, i64)], slot: usize| {
        let mut state = fake.state.lock().unwrap();
        state.insert("printFileName".into(), json!("/x/cube.gcode"));
        for (key, value) in fields {
            state.insert((*key).into(), json!(value));
        }
        for at in 0..2 {
            state["boxsInfo"]["materialBoxs"][1]["materials"][at]["selected"] =
                json!(i64::from(at == slot));
        }
    };
    let slow = Pace {
        quiet: Duration::from_secs(20),
        ..PACE
    };
    for next in [
        // Stopped, and then the same file again from another slot.
        &[("state", 4), ("layer", 7)][..],
        // The same without the stop being seen: it is back on layer 1.
        &[("state", 1), ("layer", 1)][..],
    ] {
        set(&[("state", 1), ("layer", 6)], 0);
        let end = std::thread::scope(|s| {
            let watch = s.spawn(|| watch_slots(&target, &seen, &plan, slow, &GO));
            std::thread::sleep(Duration::from_millis(500));
            set(&[("state", 1), ("layer", 7)], 0);
            std::thread::sleep(Duration::from_millis(500));
            set(next, 1);
            watch.join().unwrap()
        });
        assert_eq!(end, SlotWatch::Over, "{next:?}");
    }
    // A newer print ends it from outside, wrong slot or not.
    set(&[("state", 1), ("layer", 7)], 1);
    assert_eq!(
        watch_slots(&target, &seen, &plan, slow, &|| true),
        SlotWatch::Over
    );
    assert_eq!(fake.count("set "), 0);
}

// --- Between the tap and the command ---

#[test]
fn stop_calls_off_a_start_until_it_is_sent() {
    let fake = k2("PLA", prints);
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    let off = start(permit, PACE, &|| true);
    assert!(matches!(off, Err(ControlError::NotSent(_))), "{off:?}");
    assert_eq!(fake.count("set "), 0);

    // Pressed while the printer takes the match in.
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    let off = start(permit, PACE, &|| fake.count("colorMatch") > 0);
    assert!(matches!(off, Err(ControlError::NotSent(_))), "{off:?}");
    assert_eq!(fake.count("multiColorPrint"), 0);
}

#[test]
fn a_print_someone_else_just_started_is_left_alone() {
    // It may be printing already, or still heating and leveling (7).
    for (state, label) in [(1, "printing"), (7, "getting ready")] {
        let fake = k2("PLA", move |set, now| {
            if set.get("colorMatch").is_some() {
                now.insert("state".into(), json!(state));
            }
            true
        });
        let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
        let why = start(permit, PACE, &GO).unwrap_err();
        assert_eq!(
            why,
            ControlError::Refused(format!("the printer is {label}"))
        );
        assert_eq!(fake.count("multiColorPrint"), 0);
    }
}

/// The card said `a.gcode` on layer 40. Only that print may be stopped.
#[test]
fn a_stop_approved_for_one_print_never_reaches_another() {
    let fake = k2("PLA", |set, now| {
        if set.get("stop").is_some() {
            now.insert("state".into(), json!(4));
        }
        true
    });
    let show = |state: i64, file: &str, layer: i64| {
        let mut now = fake.state.lock().unwrap();
        now.insert("state".into(), json!(state));
        now.insert("printFileName".into(), json!(file));
        now.insert("layer".into(), json!(layer));
    };
    let go = |change: &dyn Fn()| {
        show(1, "/x/a.gcode", 40);
        let target = fake.target();
        let seen = snapshot(&target).unwrap();
        let permit = ActionPermit::new(target, seen, Action::Cancel, tapped()).unwrap();
        change();
        act(permit, PACE, &GO)
    };
    for (file, layer) in [("/x/b.gcode", 40), ("/x/a.gcode", 2)] {
        assert_eq!(
            go(&|| show(1, file, layer)),
            Err(ControlError::Refused(
                "another print started since the card was up".into()
            )),
            "{file} {layer}"
        );
    }
    assert_eq!(fake.count("set "), 0);
    assert_eq!(
        go(&|| show(1, "/x/a.gcode", 41)),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(fake.count("set "), 1);

    // The card came up while the printer got ready (7), with the last
    // print's layer still on show.
    let target = fake.target();
    show(7, "/x/a.gcode", 80);
    let seen = snapshot(&target).unwrap();
    let permit = ActionPermit::new(target, seen, Action::Cancel, tapped()).unwrap();
    show(1, "/x/a.gcode", 2);
    assert_eq!(act(permit, PACE, &GO), Ok(Sent { confirmed: true }));

    // The card came up during a fault, which cleared before the tap.
    fake.state
        .lock()
        .unwrap()
        .insert("err".into(), json!({"errcode": 2001, "key": 1}));
    show(1, "/x/a.gcode", 40);
    let target = fake.target();
    let seen = snapshot(&target).unwrap();
    assert_eq!(seen.telemetry.state, JobState::Error);
    let permit = ActionPermit::new(target, seen, Action::Cancel, tapped()).unwrap();
    fake.state
        .lock()
        .unwrap()
        .insert("err".into(), json!({"errcode": 0, "key": 0}));
    assert_eq!(act(permit, PACE, &GO), Ok(Sent { confirmed: true }));
}

/// A stock printer with `cube.gcode` in its own listing.
fn stock_one(mac: &'static std::sync::Mutex<&'static str>) -> Fake {
    let mut fake = Fake::new();
    let mut state = idle();
    state.insert(
        "retGcodeFileInfo2".into(),
        json!([{"path": "/usr/data/printer_data/gcodes/cube.gcode", "timeCost": 600,
                "material": "PLA", "filamentWeight": "10.0"}]),
    );
    *fake.state.lock().unwrap() = state;
    fake.ports.stock = fake.stock(prints);
    fake.ports.web =
        fake.http(move |_, _| Some((200, json!({"model": "F001", "mac": *mac.lock().unwrap()}))));
    fake
}

/// The listing names one material and one weight, whatever the file holds.
#[test]
fn a_job_of_two_filaments_is_never_cut_down_to_what_the_listing_says() {
    static MAC: std::sync::Mutex<&str> = std::sync::Mutex::new("aa:bb:cc:00:00:03");
    let fake = stock_one(&MAC);
    let two = |second: &str, grams: &str| PreflightAsk {
        job: JobFacts::from_gcode(
            format!("T0\nT1\n; filament_type = PLA;{second}\n; filament used [g] = {grams}\n")
                .as_bytes(),
        )
        .unwrap(),
        ..ask()
    };
    for (second, grams) in [("PETG", "6.0, 4.0"), ("PLA", "60.0, 4.0")] {
        let why = failed(&fake, two(second, grams));
        assert!(why.contains("another filament list"), "{why}");
    }
    // Two spools of PLA that add up to the listed 10 g are that file.
    let why = failed(&fake, two("PLA", "6.0, 4.0"));
    assert!(!why.contains("another filament list"), "{why}");
}

#[test]
fn a_moonraker_behind_a_key_gets_it_with_every_request() {
    let mut fake = Fake::new();
    fake.ports.web = web(&fake, "K2 Plus", "aa:bb:cc:00:00:02");
    fake.ports.moonraker = fake.http_for(Some("abc123"), |line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        "GET /server/files/roots" => Some((
            200,
            json!({"result": [{"name": "gcodes", "path": "/home/user/gcodes"}]}),
        )),
        "GET /server/files/metadata?filename=cube.gcode" => {
            Some((200, json!({"result": {"size": 5, "filament_type": "PLA"}})))
        }
        l if l.starts_with("GET /printer/objects") => Some((
            200,
            json!({"result": {"status": {
                "webhooks": {"state": "ready"}, "print_stats": {"state": "standby"}}}}),
        )),
        l if l.starts_with("POST") => Some((200, json!({}))),
        _ => None,
    });
    assert!(probe(&fake.target()).is_err());
    let target = Target {
        key: Some("abc123".into()),
        ..fake.target()
    };
    assert_eq!(probe(&target).unwrap().bucket, Bucket::Moonraker);
    upload(&target, "cube.gcode", b"G28\n;").unwrap();
    let checks = preflight(&target, ask()).unwrap();
    assert!(checks
        .checks
        .iter()
        .any(|check| check.detail.contains("Moonraker/Fluidd")));
    assert_eq!(checks.receipt.as_ref().unwrap().self_test(), None);
    let permit = StartPermit::new(checks.receipt.unwrap(), tapped()).unwrap();
    assert_eq!(start(permit, PACE, &GO), Ok(Sent { confirmed: true }));
    let seen = snapshot(&target).unwrap();
    let home = Action::Home(Axes::All);
    let permit = ActionPermit::new(target, seen, home, tapped()).unwrap();
    assert_eq!(act(permit, PACE, &GO), Ok(Sent { confirmed: true }));
    assert_eq!(fake.count("POST /printer/"), 2);
}

#[test]
fn another_file_or_printer_since_the_checks_starts_nothing() {
    static MAC: std::sync::Mutex<&str> = std::sync::Mutex::new("aa:bb:cc:00:00:01");
    let fake = stock_one(&MAC);
    let go = |change: &dyn Fn()| {
        let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
        change();
        start(permit, PACE, &GO).unwrap_err().to_string()
    };
    let swapped = go(&|| {
        fake.state.lock().unwrap()["retGcodeFileInfo2"][0]["timeCost"] = json!(9000);
    });
    assert!(
        swapped.contains("the file on the printer changed"),
        "{swapped}"
    );

    // OctoPrint tells files of one name apart by their hash.
    let mut octo = Fake::new();
    let hash = std::sync::Arc::new(std::sync::Mutex::new("one"));
    let now = std::sync::Arc::clone(&hash);
    octo.ports.octoprint = octo.http(move |line, _| match line {
        "GET /api/version" => Some((200, json!({"text": "OctoPrint 1.11.0"}))),
        "GET /api/printer?exclude=sd" => Some((
            200,
            json!({"state": {"flags": {"operational": true, "ready": true}}}),
        )),
        "GET /api/files/local/cube.gcode" => Some((
            200,
            json!({"name": "cube.gcode", "hash": *now.lock().unwrap()}),
        )),
        l if l.starts_with("POST") => Some((204, json!({}))),
        _ => None,
    });
    let permit = StartPermit::new(receipt(&octo, ask()), tapped()).unwrap();
    *hash.lock().unwrap() = "two";
    assert!(matches!(
        start(permit, PACE, &GO),
        Err(ControlError::Refused(_))
    ));
    assert_eq!(octo.heard(), [""; 0]);
    let permit = StartPermit::new(receipt(&octo, ask()), tapped()).unwrap();
    // It answers before the print has begun, so that is not a sign it did.
    assert_eq!(start(permit, PACE, &GO), Ok(Sent { confirmed: false }));
    assert_eq!(octo.count("POST /api/files/local/cube.gcode"), 1);

    let moved = go(&|| *MAC.lock().unwrap() = "aa:bb:cc:00:00:02");
    assert!(moved.contains("not the one that was approved"), "{moved}");
    assert_eq!(fake.count("set "), 0);
}

#[test]
fn a_file_name_can_t_carry_a_command_or_hide_on_the_card() {
    let fake = k2("PLA", prints);
    let long = format!("{}.gcode", "a".repeat(100));
    for bad in [
        "cube.gcode\nM104 S300",
        "cube\r.gcode",
        "a\u{202e}edocg.gcode",
        "a\";b.gcode",
        "../cube.gcode",
        &long,
        "",
    ] {
        let ask = PreflightAsk {
            file: bad.into(),
            ..PreflightAsk::default()
        };
        assert!(preflight(&fake.target(), ask).is_err(), "{bad:?}");
    }
    // And the last place before the wire, whatever got past the first.
    let mut port = Script::new(|_| V3_SE);
    let went = marlin::run_on(&mut port, &["M23 a\nM24"], Duration::from_millis(100), &GO);
    assert!(matches!(went, Err(ControlError::NotSent(_))), "{went:?}");
    assert_eq!(port.heard, ["M115"]);
}

#[test]
fn a_usb_print_starts_only_when_its_file_opened() {
    let wait = Duration::from_millis(100);
    let mut gone = Script::new(|line| match line {
        "M115" => V3_SE,
        _ => "open failed, File: cube.gco.\nok\n",
    });
    let went = marlin::start_on(&mut gone, "cube.gco", wait, &GO);
    assert!(matches!(went, Err(ControlError::Refused(_))), "{went:?}");
    assert_eq!(gone.heard, ["M115", "M23 cube.gco"]);

    let mut there = Script::new(|line| match line {
        "M115" => V3_SE,
        "M24" => "ok\n",
        _ => "File opened: cube.gco Size: 9\nFile selected\nok\n",
    });
    assert_eq!(marlin::start_on(&mut there, "cube.gco", wait, &GO), Ok(()));
    assert_eq!(there.heard, ["M115", "M23 cube.gco", "M24"]);

    // Stop pressed while the file opened.
    there.heard.clear();
    let went = marlin::start_on(&mut there, "cube.gco", wait, &|| true);
    assert!(matches!(went, Err(ControlError::NotSent(_))), "{went:?}");
    assert_eq!(there.heard, ["M115", "M23 cube.gco"]);
}

// --- Other commands ---

#[test]
fn a_command_needs_a_fresh_tap() {
    let fake = k2("PLA", |_, _| true);
    let target = fake.target();
    let seen = snapshot(&target).unwrap();
    let old = Instant::now().checked_sub(TAP_TTL + Duration::from_secs(1));
    let stale = UserTap::on_card(old.expect("the machine has been up for a while"));
    assert!(ActionPermit::new(target, seen, Action::Home(Axes::All), stale).is_err());
}

/// Klipper runs the lines before a bad one and then answers with an error.
#[test]
fn an_error_after_a_command_went_out_is_never_called_not_run() {
    let mut fake = Fake::new();
    fake.ports.moonraker = fake.http(|line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        l if l.starts_with("GET /printer/objects") => Some((
            200,
            json!({"result": {"status": {
                "webhooks": {"state": "ready"}, "print_stats": {"state": "standby"}}}}),
        )),
        l if l.starts_with("POST") => Some((400, json!({"error": "Must home axis first"}))),
        _ => None,
    });
    let went = run(&fake, Action::Gcode("M104 S200\nG1 X10".into()));
    assert!(matches!(went, Err(ControlError::Unknown(_))), "{went:?}");
    // A move that failed half way does not leave the printer in relative mode.
    let jog = Action::Jog {
        x: 5.0,
        y: 0.0,
        z: 0.0,
    };
    assert!(matches!(run(&fake, jog), Err(ControlError::Unknown(_))));
    assert_eq!(
        fake.heard(),
        [
            "POST /printer/gcode/script?script=M104%20S200%0AG1%20X10 ",
            "POST /printer/gcode/script?script=G91%0AG1%20X5.00%20F3000%0AG90 ",
            "POST /printer/gcode/script?script=G90 ",
        ]
    );
}

#[test]
fn moving_heating_and_g_code_wait_for_the_running_print() {
    let fake = k2("PLA", |_, _| true);
    fake.state.lock().unwrap().insert("state".into(), json!(1));
    let jog = Action::Jog {
        x: 10.0,
        y: 0.0,
        z: 0.0,
    };
    for action in [
        Action::Home(Axes::All),
        jog.clone(),
        Action::Gcode("G28".into()),
        Action::Resume,
    ] {
        let why = run(&fake, action).unwrap_err().to_string();
        assert!(why.contains("the printer is printing"), "{why}");
    }
    assert_eq!(fake.count("set "), 0);

    fake.state.lock().unwrap().insert("state".into(), json!(0));
    run(&fake, Action::Home(Axes::All)).unwrap();
    run(&fake, jog).unwrap();
    assert_eq!(
        fake.heard()
            .iter()
            .filter(|h| h.starts_with("set"))
            .collect::<Vec<_>>(),
        [
            r#"set {"autohome":"X Y"}"#,
            r#"set {"autohome":"Z"}"#,
            r#"set {"gcodeCmd":"G91"}"#,
            r#"set {"gcodeCmd":"G1 X10.00 F3000"}"#,
            r#"set {"gcodeCmd":"G90"}"#,
        ]
    );
}

#[test]
fn temperatures_stay_under_what_the_printer_allows() {
    let fake = k2("PLA", |_, _| true);
    let temps = |nozzle, bed, chamber| Action::Temps {
        nozzle,
        bed,
        chamber,
    };
    for too_hot in [
        temps(Some(321.0), None, None),
        temps(None, Some(121.0), None),
        temps(None, None, Some(81.0)),
        temps(Some(-1.0), None, None),
        temps(Some(f32::NAN), None, None),
        temps(None, None, None),
    ] {
        assert!(matches!(run(&fake, too_hot), Err(ControlError::Refused(_))));
    }
    assert_eq!(fake.count("set "), 0);
    run(&fake, temps(Some(220.0), Some(60.0), None)).unwrap();
    assert_eq!(fake.count(r#"set {"nozzleTempControl":220}"#), 1);
    assert_eq!(
        fake.count(r#"set {"bedTempControl":{"num":0,"val":60}}"#),
        1
    );
}

#[test]
fn raw_g_code_can_t_start_a_print_past_its_checks() {
    let fake = k2("PLA", |_, _| true);
    for code in [
        "M23 cube.gcode\nM24",
        "M024",
        "M24.0",
        "M 24",
        "m24",
        "M32 cube.gcode",
        "M997",
        "M1000",
        "M28 auto0.g",
        "M810 M24",
        "M65559 cube.gcode",
        "M30 cube.gcode",
        "M42 P1 S255",
        "M118 //action:start",
        "G26 H240",
        "M104 S400.0.0",
        "M140 S9e9",
        "M104 S321",
        "M109 R900",
        "M140 S121",
        "SDCARD_PRINT_FILE FILENAME=cube.gcode",
        "RESUME",
        "N1 M24*5",
        "G28\r\u{7}",
        "",
        "; only a note",
    ] {
        assert!(
            matches!(
                run(&fake, Action::Gcode(code.into())),
                Err(ControlError::Refused(_))
            ),
            "{code:?} went out"
        );
    }
    assert_eq!(fake.count("set "), 0);
    run(&fake, Action::Gcode("G28 ; home\n\nM106 S255".into())).unwrap();
    assert_eq!(fake.count("gcodeCmd"), 2);
}

#[test]
fn a_halot_takes_pause_and_stop_and_nothing_else() {
    let mut fake = Fake::new();
    fake.state
        .lock()
        .unwrap()
        .insert("printStatus".into(), json!("PRINT_PROCESSING"));
    fake.ports.halot = fake.halot();
    assert!(run(&fake, Action::Home(Axes::All)).is_err());
    assert!(failed(&fake, ask()).contains("printing"));
    run(&fake, Action::Pause).unwrap();
    run(&fake, Action::Cancel).unwrap();
    // Its pause also resumes, so a paused one is not sent another.
    fake.state
        .lock()
        .unwrap()
        .insert("printStatus".into(), json!("PRINT_PAUSE"));
    assert!(run(&fake, Action::Pause).is_err());
    assert_eq!(fake.heard(), ["cmd PRINT_PAUSE", "cmd PRINT_STOP"]);
}

#[test]
fn a_usb_line_with_no_ok_is_not_sent_again() {
    let mut port = Script::new(|line| match line {
        "M115" => V3_SE,
        "M23 cube.gcode" => "echo:busy: processing\n",
        _ => "ok\n",
    });
    let wait = Duration::from_millis(100);
    let went = marlin::run_on(&mut port, &["M23 cube.gcode", "M24"], wait, &GO);
    assert!(matches!(went, Err(ControlError::Unknown(_))), "{went:?}");
    assert_eq!(port.heard, ["M115", "M23 cube.gcode"]);

    let mut port = Script::new(|line| match line {
        "M115" => V3_SE,
        _ => "Error:Unknown command\nok\n",
    });
    // The head may have moved before the error.
    let went = marlin::run_on(&mut port, &["G29"], wait, &GO);
    assert!(matches!(went, Err(ControlError::Unknown(_))), "{went:?}");
}

// --- Uploads ---

#[test]
fn an_upload_goes_to_the_place_each_printer_takes_it_and_starts_nothing() {
    let mut fake = Fake::new();
    fake.ports.moonraker = fake.http(|line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        "GET /server/files/metadata?filename=a%20b.gcode" => {
            Some((200, json!({"result": {"size": 4}})))
        }
        l if l.starts_with("GET /printer") => Some((
            200,
            json!({"result": {"status": {
                "webhooks": {"state": "ready"}, "print_stats": {"state": "standby"}}}}),
        )),
        "POST /server/files/upload" => Some((201, json!({}))),
        _ => None,
    });
    upload(&fake.target(), "a b.gcode", b"G28\n").unwrap();
    let sent = &fake.heard()[0];
    assert!(sent.contains("name=\"root\"\r\n\r\ngcodes"), "{sent}");
    assert!(sent.contains("filename=\"a b.gcode\""), "{sent}");
    assert!(!sent.contains("print\""), "{sent}");
    // The printer holds 4 bytes, so a longer file did not arrive whole.
    assert!(upload(&fake.target(), "a b.gcode", b"G28\nG28\n").is_err());

    let mut stock = Fake::new();
    *stock.state.lock().unwrap() = idle();
    stock.ports.stock = stock.stock(|_, _| true);
    stock.ports.web = stock.http(|_, _| Some((200, json!({}))));
    upload(&stock.target(), "a b.gcode", b"G28\n").unwrap();
    assert!(stock
        .heard()
        .iter()
        .any(|h| h.starts_with("POST /upload/a%20b.gcode ")));
    assert_eq!(stock.count("set "), 0);

    for bad in ["../a.gcode", "a\".gcode", "a.sh", ".gcode", "a\r\n.gcode"] {
        assert!(upload(&stock.target(), bad, b"").is_err(), "{bad:?}");
    }
    // Not over the file being printed.
    let mut state = stock.state.lock().unwrap();
    state.insert("state".into(), json!(1));
    state.insert("printFileName".into(), json!("/x/a b.gcode"));
    drop(state);
    assert!(upload(&stock.target(), "a b.gcode", b"").is_err());
}

/// The real port code against a pseudo-terminal.
#[cfg(target_os = "linux")]
#[test]
fn a_serial_port_opens_and_answers_like_a_printer() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::fd::FromRawFd;

    let mut name = [0 as libc::c_char; 64];
    // SAFETY: plain libc calls on a descriptor this test owns, and a buffer
    // whose length is passed along.
    let master = unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(fd >= 0 && libc::grantpt(fd) == 0 && libc::unlockpt(fd) == 0);
        assert_eq!(libc::ptsname_r(fd, name.as_mut_ptr(), name.len()), 0);
        std::fs::File::from_raw_fd(fd)
    };
    let path = name
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8 as char)
        .collect::<String>();
    let mut out = master.try_clone().unwrap();
    let reprobes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = std::sync::Arc::clone(&reprobes);
    std::thread::spawn(move || {
        for line in BufReader::new(master).lines().map_while(Result::ok) {
            let reply = match line.as_str() {
                "M115" => {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    V3_SE
                }
                "M105" => "ok T:20.0 /0.0 B:20.0 /0.0\n",
                "M27" => "Not SD printing\nok\n",
                _ => "ok\n",
            };
            let _ = out.write_all(reply.as_bytes());
        }
    });
    // Held open so the terminal outlives each open and close.
    let _held = std::fs::OpenOptions::new().read(true).open(&path).unwrap();
    let target = Target {
        link: Link::Usb { path: path.into() },
        key: None,
    };
    let snap = snapshot(&target).unwrap();
    assert_eq!(snap.fingerprint.bucket, Bucket::Marlin);
    assert_eq!(snap.telemetry.state, JobState::Idle);
    let first = reprobes.load(std::sync::atomic::Ordering::SeqCst);
    assert!(first >= 1);
    assert_eq!(probe(&target).unwrap(), snap.fingerprint);
    let second = reprobes.load(std::sync::atomic::Ordering::SeqCst);
    assert!(second > first, "reconnect did not re-read Marlin firmware");
    let permit = ActionPermit::new(target, snap, Action::Home(Axes::Xy), tapped()).unwrap();
    assert_eq!(act(permit, PACE, &GO), Ok(Sent { confirmed: true }));
    assert!(reprobes.load(std::sync::atomic::Ordering::SeqCst) > second);
}

/// A saved endpoint can change protocols without changing its address. A
/// newly recognized Halot must outrank OctoPrint; while it is disconnected,
/// OctoPrint must still be recognized and must not inherit Halot's state.
#[test]
fn reconnect_between_resin_and_octoprint_reprobes_status_and_refuses_stale_tap() {
    let mut fake = Fake::new();
    let state = std::sync::Arc::clone(&fake.state);
    *state.lock().unwrap() = Map::from_iter([
        ("printStatus".into(), json!("PRINT_PROCESSING")),
        ("filename".into(), json!("cube.cxdlp")),
        ("curSliceLayer".into(), json!(12)),
        ("sliceLayerCount".into(), json!(120)),
        ("printRemainTime".into(), json!(360)),
    ]);
    fake.ports.halot = fake.halot();
    fake.ports.octoprint = fake.http(|line, _| match line {
        "GET /api/version" => Some((200, json!({"text": "OctoPrint 1.11.0"}))),
        "GET /api/printer?exclude=sd" => Some((
            200,
            json!({
                "state": {"flags": {"printing": true}},
                "temperature": {"tool0": {"actual": 210, "target": 210}}
            }),
        )),
        "GET /api/job" => Some((
            200,
            json!({
                "job": {"file": {"name": "cube.gcode"}},
                "progress": {"completion": 25.0, "printTimeLeft": 720}
            }),
        )),
        _ => Some((200, json!({}))),
    });
    let target = fake.target();
    let before = snapshot(&target).unwrap();
    assert_eq!(before.fingerprint.bucket, Bucket::Halot);
    assert_eq!(before.telemetry.file.as_deref(), Some("cube.cxdlp"));
    assert_eq!(before.telemetry.progress_pct, Some(10.0));
    assert_eq!(before.telemetry.eta_secs, Some(360));
    assert!(before.cfs.is_none());

    state.lock().unwrap().clear();
    let after = snapshot(&target).unwrap();
    assert_eq!(after.fingerprint.bucket, Bucket::OctoPrint);
    assert_eq!(after.telemetry.file.as_deref(), Some("cube.gcode"));
    assert_eq!(after.telemetry.progress_pct, Some(25.0));
    assert_eq!(after.telemetry.eta_secs, Some(720));
    let permit = ActionPermit::new(target, before, Action::Pause, tapped()).unwrap();
    assert!(matches!(
        act(permit, PACE, &GO),
        Err(ControlError::Refused(_))
    ));
    assert!(fake.heard().is_empty(), "{:?}", fake.heard());
}

/// Firmware uses numeric strings as well as JSON numbers. An undocumented
/// box_type label must never take precedence over the actual wire type or
/// make an unknown box eligible to feed a print.
#[test]
fn stock_quirks_preserve_remaining_time_and_fail_closed_on_unknown_box_type() {
    let mut fake = Fake::new();
    let mut state = idle();
    for (key, value) in [
        ("state", json!("1")),
        ("printProgress", json!("100")),
        ("printLeftTime", json!("45")),
        ("printFileName", json!("/prints/cube.gcode")),
        ("humbnail", json!("/thumb/cube.png")),
        ("nozzleMaterailStatus", json!("0")),
        (
            "boxsInfo",
            json!({"materialBoxs": [
                {"id": "0", "type": "1", "materials": [slot(0, "PLA", "#ff0000", 50, 0)]},
                {"id": "1", "type": "0", "box_type": 1, "materials": [slot(0, "PLA", "#ff0000", 50, 0)]},
                {"id": "2", "type": "2", "materials": [slot(0, "PLA", "#ff0000", 50, 0)]},
                {"id": "3", "box_type": 0, "materials": [slot(0, "PLA", "#ff0000", 50, 0)]},
                {"id": "4", "type": 7, "materials": [slot(0, "PLA", "#ff0000", 50, 0)]}
            ]}),
        ),
    ] {
        state.insert(key.into(), value);
    }
    *fake.state.lock().unwrap() = state;
    fake.ports.stock = fake.stock(|_, _| true);
    let current = snapshot(&fake.target()).unwrap();
    assert_eq!(current.telemetry.state, JobState::Printing);
    assert_eq!(current.telemetry.eta_secs, Some(45));
    assert_eq!(
        current.telemetry.thumbnail.as_deref(),
        Some("/thumb/cube.png")
    );
    assert_eq!(current.telemetry.nozzle_material_status, Some(0));
    let cfs = current.cfs.unwrap();
    assert_eq!(
        cfs.boxes.iter().map(|b| b.kind).collect::<Vec<_>>(),
        [
            BoxKind::SpoolHolder,
            BoxKind::Cfs,
            BoxKind::Cfs,
            BoxKind::Unknown,
            BoxKind::Unknown
        ]
    );
    assert_eq!(
        cfs.feed_slots().map(|s| s.at.box_id).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(cfs.spool_holder().unwrap().at.box_id, 0);

    {
        let mut state = fake.state.lock().unwrap();
        state.insert("printLeftTime".into(), json!("0"));
        state.insert("humbnail".into(), json!(""));
        state.remove("nozzleMaterailStatus");
    }
    let complete = snapshot(&fake.target()).unwrap();
    assert_eq!(complete.telemetry.state, JobState::Complete);
    assert_eq!(complete.telemetry.eta_secs, None);
    assert_eq!(complete.telemetry.thumbnail, None);
    assert_eq!(complete.telemetry.nozzle_material_status, None);
    assert_eq!(fake.count("set "), 0);
}

#[test]
fn a_wrong_slot_with_an_unconfirmed_pause_never_retries_or_cancels() {
    let fake = k2("PLA", |set, state| {
        if set.get("pause").is_some() {
            return false; // accepted by the socket, no confirmation
        }
        prints(set, state)
    });
    let checks = receipt(&fake, ask());
    let (target, seen) = (checks.printer().0.clone(), checks.printer().1.clone());
    let plan = checks.slot_plan().unwrap();
    start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO).unwrap();

    // Start at layer zero and then change to a wrong material on layer one.
    fake.state.lock().unwrap().insert("layer".into(), json!(0));
    let until = Instant::now() + Duration::from_secs(10);
    let iterations = std::cell::Cell::new(0);
    let end = watch_slots(&target, &seen, &plan, PACE, &|| {
        // The next loop begins only after the layer-zero snapshot was read.
        if iterations.get() == 1 {
            let mut state = fake.state.lock().unwrap();
            state.insert("layer".into(), json!(1));
            state["boxsInfo"]["materialBoxs"][1]["materials"][1]["selected"] = json!(1);
        }
        iterations.set(iterations.get() + 1);
        Instant::now() >= until
    });
    assert_eq!(
        end,
        SlotWatch::Wrong {
            at: SlotRef {
                box_id: 1,
                slot_id: 1
            },
            paused: false,
        }
    );
    assert_eq!(fake.count(r#"set {"pause":1}"#), 1);
    assert_eq!(fake.count("stop"), 0);
}

#[test]
fn a_lost_color_match_is_not_retried_and_never_starts_the_print() {
    let fake = k2("PLA", |set, _| set.get("colorMatch").is_none());
    let permit = StartPermit::new(receipt(&fake, ask()), tapped()).unwrap();
    assert!(matches!(
        start(permit, PACE, &GO),
        Err(ControlError::Refused(_))
    ));
    assert_eq!(fake.count("colorMatch"), 1);
    assert_eq!(fake.count("multiColorPrint"), 0);
}

#[test]
fn two_materials_are_matched_together_before_one_start() {
    let fake = k2_with_box_map(json!({"T0": "T1A", "T1": "T1B"}));
    let checks = receipt(&fake, ask());
    let tools: Vec<(u8, i64)> = checks
        .tool_slots()
        .iter()
        .map(|(tool, slot)| (*tool, slot.at.slot_id))
        .collect();
    assert_eq!(tools, [(0, 0), (1, 1)]);
    let slots = checks.slot_plan().unwrap().slots;
    assert_eq!(
        slots.iter().map(|s| s.at.slot_id).collect::<Vec<_>>(),
        [0, 1]
    );
    assert_eq!(
        start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO),
        Ok(Sent { confirmed: true })
    );
    let sets = sets(&fake);
    assert_eq!(sets.len(), 2);
    let mapping = sets[0]["colorMatch"]["list"].as_array().unwrap();
    assert_eq!(mapping.len(), 2);
    assert_eq!(mapping[0]["id"], "T1A");
    assert_eq!(mapping[0]["materialId"], 0);
    assert_eq!(mapping[1]["id"], "T1B");
    assert_eq!(mapping[1]["materialId"], 1);
    assert_eq!(sets[1]["multiColorPrint"]["enableSelfTest"], 1);
    assert!(fake.when("multiColorPrint") >= fake.when("colorMatch") + Duration::from_millis(1450));
}

fn k2_with_box_map(box_map: Value) -> Fake {
    let mut fake = k2("PLA", prints);
    fake.ports.moonraker = fake.http(move |line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        "GET /server/files/roots" => Some((
            200,
            json!({"result": [
                {"name": "gcodes", "path": "/mnt/UDISK/printer_data/gcodes"}
            ]}),
        )),
        "GET /server/files/metadata?filename=cube.gcode" => Some((
            200,
            json!({
                "result": {
                    "size": 1000, "filament_type": "PLA;PETG",
                    "referenced_tools": [0, 1], "filament_weights": [40.0, 60.0],
                    "filament_colors": ["#FF0000", "#00FF00"], "first_layer_extr_temp": 220.0
                }
            }),
        )),
        "GET /printer/objects/query?box" => Some((
            200,
            json!({"result": {"status": {"box": {"map": box_map}}}}),
        )),
        _ => None,
    });
    fake
}

#[test]
fn box_map_verified_before_multicolor_print() {
    let fake = k2_with_box_map(json!({"T0": "T1A", "T1": "T1B"}));
    let checks = receipt(&fake, ask());
    assert_eq!(
        start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO),
        Ok(Sent { confirmed: true })
    );
    assert_eq!(fake.count("colorMatch"), 1);
    assert_eq!(fake.count("multiColorPrint"), 1);
}

#[test]
fn box_map_mismatch_refuses_multicolor_print_without_retry() {
    let fake = k2_with_box_map(json!({"T0": "T1C", "T1": "T1B"}));
    let checks = receipt(&fake, ask());
    let err = start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO).unwrap_err();
    assert!(matches!(err, ControlError::Refused(_)), "{err:?}");
    assert!(err.to_string().contains("box.map"));
    assert_eq!(fake.count("colorMatch"), 1);
    assert_eq!(fake.count("multiColorPrint"), 0);
}

#[test]
fn empty_box_map_refuses_multicolor_print_without_retry() {
    let fake = k2_with_box_map(json!({}));
    let checks = receipt(&fake, ask());
    let err = start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO).unwrap_err();
    assert!(matches!(err, ControlError::Refused(_)), "{err:?}");
    assert_eq!(fake.count("colorMatch"), 1);
    assert_eq!(fake.count("multiColorPrint"), 0);
}

#[test]
fn a_spool_match_that_cannot_be_read_back_starts_nothing() {
    for (map, says) in [
        (Value::Null, "didn't say which CFS slots it matched"),
        (
            json!({"T0": "T1A", "T1": "--"}),
            "filament 2 to A2 (got --)",
        ),
        (json!({"T0": "T1A", "T1": ""}), "filament 2 to A2 (got --)"),
        (json!({"T0": "T1A"}), "filament 2 to A2 (got --)"),
    ] {
        let fake = k2_with_box_map(map);
        let checks = receipt(&fake, ask());
        let err = start(StartPermit::new(checks, tapped()).unwrap(), PACE, &GO).unwrap_err();
        assert!(matches!(err, ControlError::Refused(_)), "{err:?}");
        assert!(err.to_string().contains(says), "{err}");
        assert_eq!(fake.count("colorMatch"), 1);
        assert_eq!(fake.count("multiColorPrint"), 0);
    }
}

#[test]
fn an_unread_slot_is_never_picked_and_cannot_be_chosen() {
    let fake = k2("PLA", prints);
    // The first slot still lists the spool before, in a state that isn't known.
    fake.state.lock().unwrap()["boxsInfo"]["materialBoxs"][1]["materials"][0]["state"] = json!(9);
    let cfs = snapshot(&fake.target()).unwrap().cfs.unwrap();
    let a1 = SlotRef {
        box_id: 1,
        slot_id: 0,
    };
    assert!(cfs.slot(a1).unwrap().unread());
    let need = ToolNeed {
        tool: 0,
        material: Some("PLA".into()),
        color: Some("#ff0000".into()),
        grams: Some(1.0),
        ..ToolNeed::default()
    };
    let suggested = suggest_cfs_mapping(&cfs, &[need]);
    assert_eq!(suggested[0].slot_label.as_deref(), Some("A4"));

    let why = failed(
        &fake,
        PreflightAsk {
            feed: Feed::Slots(vec![(0, a1)]),
            ..ask()
        },
    );
    assert!(why.contains("A1 (box 1 slot 1) shows ?"), "{why}");
    assert!(why.contains("left over from the spool before"), "{why}");
    assert_eq!(fake.count("set "), 0);
}

#[test]
fn suggest_cfs_mapping_picks_nearest_color_and_flags_material_mismatch() {
    let slot = |slot_id: i64, material: &str, color: &str| Slot {
        at: SlotRef { box_id: 1, slot_id },
        state: SlotState::Rfid,
        material: material.into(),
        name: material.into(),
        color: Some(color.into()),
        percent: Some(80.0),
        min_temp: Some(190.0),
        max_temp: Some(230.0),
        selected: false,
        edit_status: None,
        vendor: String::new(),
    };
    let cfs = Cfs {
        boxes: vec![MaterialBox {
            id: 1,
            kind: BoxKind::Cfs,
            temp: None,
            humidity: None,
            error: None,
            slots: vec![
                slot(0, "PLA", "#ff0000"),
                slot(1, "PLA", "#0000ff"),
                slot(2, "PETG", "#00ff00"),
                slot(3, "PLA", "#fe0202"),
            ],
        }],
    };
    let tools = vec![
        ToolNeed {
            tool: 0,
            material: Some("PLA".into()),
            color: Some("#f00000".into()),
            grams: Some(10.0),
            nozzle_temp: None,
        },
        ToolNeed {
            tool: 1,
            material: Some("ABS".into()),
            color: Some("#00f000".into()),
            grams: Some(15.0),
            nozzle_temp: None,
        },
    ];
    let suggested = suggest_cfs_mapping(&cfs, &tools);
    assert_eq!(suggested.len(), 2);
    // #fe0202 (dist^2 = 204) is closer to #f00000 than #ff0000 (dist^2 = 225).
    assert_eq!(suggested[0].slot_label.as_deref(), Some("A4"));
    assert!(suggested[0].material_match);
    assert!(suggested[0].warning.is_none());
    assert_eq!(suggested[1].slot_label.as_deref(), Some("A3"));
    assert!(!suggested[1].material_match);
    assert!(suggested[1]
        .warning
        .as_deref()
        .is_some_and(|w| w.contains("ABS")));
}

fn idle_halot() -> Fake {
    let mut fake = Fake::new();
    fake.state
        .lock()
        .unwrap()
        .insert("printStatus".into(), json!("PRINT_GENERAL"));
    fake.state
        .lock()
        .unwrap()
        .insert("compress".into(), json!(false));
    fake.ports.halot = fake.halot();
    fake
}

fn resin(n: usize, tail: [u8; 4]) -> Vec<u8> {
    let mut bytes = vec![7u8; n];
    let at = bytes.len() - 4;
    bytes[at..].copy_from_slice(&tail);
    bytes
}

#[test]
fn halot_des_short_and_long_tokens_and_token_error_fallback() {
    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("token".into(), json!("dh0hxY3ELpKsR7ACiBVuXA=="));
    let mut target = fake.target();
    target.key = Some("12345".into());
    assert_eq!(snapshot(&target).unwrap().telemetry.state, JobState::Idle);
    upload(&target, "cube.cxdlp", &resin(8, [1, 0, 0, 0])).unwrap();

    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("token".into(), json!("lTAPwGi4umM="));
    let mut target = fake.target();
    target.key = Some("1234".into());
    assert_eq!(snapshot(&target).unwrap().telemetry.state, JobState::Idle);
}

#[test]
fn a_halot_upload_sends_start_file_key_chunks_and_starts_nothing() {
    let fake = idle_halot();
    let plus = resin(8, [1, 0, 0, 0]);
    upload(&fake.target(), "cube.cxdlp", &plus).unwrap();
    assert!(fake.heard().iter().any(|h| h.contains("START_FILE key 1")));
    assert_eq!(fake.count("START_PRINT"), 0);

    let fake = idle_halot();
    let minus = resin(8, [0xff, 0xff, 0xff, 0xff]);
    upload(&fake.target(), "cube.cxdlpv4", &minus).unwrap();
    assert!(fake.heard().iter().any(|h| h.contains("START_FILE key -1")));
    assert!(upload(&fake.target(), "tiny.cxdlp", &[1, 2, 3]).is_err());
}

#[test]
fn a_halot_upload_honors_compress_resume_busy_checkstate_and_cancel() {
    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("compress".into(), json!(true));
    upload(&fake.target(), "cube.cxdlp", &resin(32, [2, 0, 0, 0])).unwrap();

    let fake = idle_halot();
    let big = resin(1024 * 1024 + 16, [3, 0, 0, 0]);
    upload(&fake.target(), "big.cxdlp", &big).unwrap();
    assert!(fake.count("chunk ") >= 2);

    let fake = idle_halot();
    fake.state.lock().unwrap().insert("offset".into(), json!(4));
    upload(&fake.target(), "cube.cxdlp", &resin(12, [4, 0, 0, 0])).unwrap();
    assert!(fake.heard().iter().any(|h| h == "chunk 12"));

    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("busy".into(), json!(true));
    let err = upload(&fake.target(), "cube.cxdlp", &resin(8, [5, 0, 0, 0])).unwrap_err();
    assert!(matches!(err, ControlError::Refused(_)));

    for check in [0, 1] {
        let fake = idle_halot();
        fake.state
            .lock()
            .unwrap()
            .insert("checkstate".into(), json!(check));
        upload(&fake.target(), "cube.cxdlp", &resin(8, [6, 0, 0, 0])).unwrap();
    }

    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("fail_chunk".into(), json!(true));
    assert!(upload(&fake.target(), "cube.cxdlp", &resin(8, [7, 0, 0, 0])).is_err());
    let until = Instant::now() + Duration::from_secs(1);
    while fake.count("CANCEL_FILE") == 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fake.count("CANCEL_FILE"), 1);
}

#[test]
fn a_halot_start_sends_start_print_once_and_does_not_replay() {
    let fake = idle_halot();
    let checks = preflight(
        &fake.target(),
        PreflightAsk {
            file: "cube.cxdlp".into(),
            ..PreflightAsk::default()
        },
    )
    .unwrap();
    let permit = StartPermit::new(checks.receipt.unwrap(), tapped()).unwrap();
    assert_eq!(start(permit, PACE, &GO), Ok(Sent { confirmed: true }));
    assert_eq!(fake.count("START_PRINT"), 1);

    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("silent".into(), json!(true));
    let checks = preflight(
        &fake.target(),
        PreflightAsk {
            file: "cube.cxdlp".into(),
            ..PreflightAsk::default()
        },
    )
    .unwrap();
    let permit = StartPermit::new(checks.receipt.unwrap(), tapped()).unwrap();
    assert!(matches!(
        start(permit, PACE, &GO),
        Err(ControlError::Unknown(_))
    ));
    assert_eq!(fake.count("START_PRINT"), 1);
}

// --- Live K2 Plus monitor, Moonraker objects, CFS errors & discovery ---

#[test]
fn format_error_describes_known_cfs_codes_and_falls_back_to_raw_errcode_and_key() {
    assert_eq!(format_error(&json!({"errcode": 0, "key": 0})), None);
    assert_eq!(format_error(&json!({"errcode": 0, "key": ""})), None);
    assert_eq!(format_error(&json!({"id": 1, "type": 0})), None);

    let known = format_error(&json!({"errcode": 2849, "key": "FR2849"})).unwrap();
    assert!(known.contains("tangle"), "{known}");
    assert!(known.contains("errcode 2849"), "{known}");
    assert!(known.contains("key FR2849"), "{known}");

    let unknown_both = format_error(&json!({"errcode": 9412, "key": "CF9412"})).unwrap();
    assert_eq!(unknown_both, "printer fault: errcode 9412, key CF9412");

    let unknown_code = format_error(&json!({"errcode": 9412})).unwrap();
    assert_eq!(unknown_code, "printer fault: errcode 9412");

    let unknown_key = format_error(&json!({"key": "CF9999"})).unwrap();
    assert_eq!(unknown_key, "printer fault: key CF9999");

    let scalar = format_error(&json!(777)).unwrap();
    assert_eq!(scalar, "printer fault: errcode 777");
}

#[test]
fn moonraker_status_parses_chamber_exclude_object_and_box() {
    let mut fake = Fake::new();
    fake.ports.moonraker = fake.http(|line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        l if l.starts_with("GET /printer/objects/query")
            && l.contains("heater_generic%20chamber_heater")
            && l.contains("exclude_object")
            && l.contains("box") =>
        {
            Some((
                200,
                json!({"result": {"status": {
                    "webhooks": {"state": "ready"},
                    "print_stats": {"state": "printing", "filename": "/gcodes/plate.gcode", "info": {"current_layer": 5, "total_layer": 20}},
                    "display_status": {"progress": 0.25},
                    "virtual_sdcard": {"progress": 0.24},
                    "extruder": {"temperature": 215.5, "target": 220.0},
                    "heater_bed": {"temperature": 59.0, "target": 60.0},
                    "heater_generic chamber_heater": {"temperature": 41.2, "target": 45.0},
                    "exclude_object": {
                        "objects": [{"name": "part_a"}, {"name": "part_b"}],
                        "excluded_objects": ["part_b"],
                        "current_object": "part_a"
                    },
                    "box": {
                        "state": "loaded",
                        "active_slot": "T1A",
                        "temp": 29.5,
                        "humidity": 22.0,
                        "err": {"errcode": 9042, "key": "BX9042"}
                    }
                }}}),
            ))
        }
        _ => None,
    });
    let snap = snapshot(&fake.target()).unwrap();
    assert_eq!(snap.fingerprint.bucket, Bucket::Moonraker);
    assert!(!snap.fingerprint.creality_ws);
    assert_eq!(
        snap.telemetry.chamber,
        Some(Temp {
            now: 41.2,
            target: 45.0
        })
    );
    assert_eq!(
        snap.telemetry.exclude_object,
        Some(ExcludeObject {
            objects: vec!["part_a".into(), "part_b".into()],
            excluded: vec!["part_b".into()],
            current: Some("part_a".into()),
        })
    );
    assert_eq!(
        snap.telemetry.box_status,
        Some(BoxStatus {
            state: Some("loaded".into()),
            active_slot: Some("T1A".into()),
            temp: Some(29.5),
            humidity: Some(22.0),
            error: Some("printer fault: errcode 9042, key BX9042".into()),
        })
    );
}

#[test]
fn k2_plus_snapshot_merges_ws_9999_and_moonraker_7125_objects() {
    let mut fake = Fake::new();
    let mut state = idle();
    state.insert("printLeftTime".into(), json!(360));
    state.insert("err".into(), json!({"errcode": 9501, "key": "KX9501"}));
    state.insert(
        "boxsInfo".into(),
        json!({"materialBoxs": [{
            "id": 1, "type": 0, "state": 1,
            "temp": 31.0, "humidity": 18.0,
            "err": {"errcode": 9502, "key": "CX9502"},
            "materials": [slot(0, "PLA", "#0ff0000", 85, 1)]
        }]}),
    );
    *fake.state.lock().unwrap() = state;
    fake.ports.web = web(&fake, "K2 Plus", "AA:BB:CC:00:11:33");
    fake.ports.stock = fake.stock(|_, _| true);
    fake.ports.moonraker = fake.http(|line, _| match line {
        "GET /server/info" => Some((200, json!({"result": {"klippy_state": "ready"}}))),
        l if l.starts_with("GET /printer/objects/query") => Some((
            200,
            json!({"result": {"status": {
                "webhooks": {"state": "ready"},
                "print_stats": {"state": "printing", "filename": "benchy.gcode"},
                "display_status": {"progress": 0.5},
                "extruder": {"temperature": 200.0, "target": 210.0},
                "heater_bed": {"temperature": 60.0, "target": 60.0},
                "heater_generic chamber_heater": {"temperature": 38.0, "target": 40.0},
                "exclude_object": {
                    "objects": [{"name": "obj1"}],
                    "excluded_objects": [],
                    "current_object": "obj1"
                },
                "box": {"state": "feeding", "active_slot": "1:0"}
            }}}),
        )),
        _ => None,
    });

    let snap = snapshot(&fake.target()).unwrap();
    assert_eq!(snap.fingerprint.bucket, Bucket::Moonraker);
    assert!(snap.fingerprint.creality_ws);
    assert_eq!(snap.telemetry.eta_secs, Some(360));
    assert_eq!(snap.telemetry.nozzle.unwrap().now, 27.51);
    assert_eq!(
        snap.telemetry.chamber,
        Some(Temp {
            now: 38.0,
            target: 40.0
        })
    );
    assert_eq!(
        snap.telemetry.message.as_deref(),
        Some("printer fault: errcode 9501, key KX9501")
    );
    assert_eq!(
        snap.telemetry.exclude_object,
        Some(ExcludeObject {
            objects: vec!["obj1".into()],
            excluded: vec![],
            current: Some("obj1".into()),
        })
    );
    assert_eq!(
        snap.telemetry.box_status,
        Some(BoxStatus {
            state: Some("feeding".into()),
            active_slot: Some("1:0".into()),
            temp: None,
            humidity: None,
            error: None,
        })
    );
    let cfs_box = &snap.cfs.unwrap().boxes[0];
    assert_eq!(cfs_box.temp, Some(31.0));
    assert_eq!(cfs_box.humidity, Some(18.0));
    assert_eq!(
        cfs_box.error.as_deref(),
        Some("printer fault: errcode 9502, key CX9502")
    );
}

#[test]
fn probe_leads_reports_model_and_bucket_for_reachable_printer() {
    let fake = k2("PLA", |_, _| true);
    let found = vec![Found {
        name: "Creality-K2".into(),
        ip: std::net::Ipv4Addr::LOCALHOST.into(),
    }];
    let probed = probe_leads(found, fake.ports, MAX_DISCOVERED);
    assert_eq!(probed.len(), 1);
    assert_eq!(probed[0].name, "Creality-K2");
    assert_eq!(probed[0].model.as_deref(), Some("F008"));
    assert_eq!(probed[0].bucket.as_deref(), Some("Moonraker"));

    let closed = probe_leads(
        vec![Found {
            name: "Silent".into(),
            ip: std::net::Ipv4Addr::LOCALHOST.into(),
        }],
        Ports {
            web: 1,
            moonraker: 1,
            stock: 1,
            halot: 1,
            octoprint: 1,
        },
        MAX_DISCOVERED,
    );
    assert_eq!(closed[0].model, None);
    assert_eq!(closed[0].bucket, None);
}

// --- Halot resin workspace ---

fn halot_confirmed() -> HalotConfirmation {
    HalotConfirmation {
        vat_film_plate: true,
        overwrite: true,
    }
}

fn halot_file(name: &str, size: usize) -> std::sync::Arc<HalotFile> {
    std::sync::Arc::new(HalotFile::new(name.into(), resin(size, [3, 0, 0, 0])).unwrap())
}

#[test]
fn halot_workspace_uploads_each_resin_format_with_progress() {
    for name in ["cube.cxdlp", "cube.cxdlpv4", "cube.CTB"] {
        let fake = idle_halot();
        let size = 1024 * 1024 + 16;
        let draft = HalotDraft::prepare(
            fake.target(),
            HalotAction::Upload,
            Some(halot_file(name, size)),
            None,
        )
        .unwrap();
        assert_eq!(fake.count("START_FILE"), 0);
        let mut progress = Vec::new();
        // The click is the approval: nothing is ticked for an upload on its own.
        let outcome = draft.run(HalotConfirmation::default(), &mut |sent, total| {
            progress.push((sent, total))
        });
        assert!(outcome.uploaded, "{name}: {:?}", outcome.error);
        assert_eq!(outcome.error, None);
        assert_eq!(progress, vec![(0, size), (1024 * 1024, size), (size, size)]);
        assert_eq!(fake.count("START_FILE"), 1);
        assert_eq!(fake.count("START_PRINT"), 0);
    }
}

#[test]
fn halot_workspace_requires_safety_and_overwrite_confirmation() {
    let fake = idle_halot();
    for confirmation in [
        HalotConfirmation::default(),
        HalotConfirmation {
            vat_film_plate: false,
            overwrite: true,
        },
        HalotConfirmation {
            vat_film_plate: true,
            overwrite: false,
        },
    ] {
        let draft = HalotDraft::prepare(
            fake.target(),
            HalotAction::UploadAndStart,
            Some(halot_file("cube.cxdlp", 8)),
            None,
        )
        .unwrap();
        assert!(draft.checks().iter().any(|c| c.what == "Vat"
            && c.detail
                == "The vat has resin, the film is intact, and the last print is off the plate."));
        let outcome = draft.run(confirmation, &mut |_, _| {});
        assert!(matches!(outcome.error, Some(ControlError::Refused(_))));
        assert!(!outcome.uploaded);
    }
    assert_eq!(fake.count("START_FILE"), 0);
    assert_eq!(fake.count("START_PRINT"), 0);

    let draft = HalotDraft::prepare(
        fake.target(),
        HalotAction::UploadAndStart,
        Some(halot_file("cube.cxdlpv4", 8)),
        None,
    )
    .unwrap();
    let outcome = draft.run(halot_confirmed(), &mut |_, _| {});
    assert!(outcome.uploaded);
    assert_eq!(outcome.error, None);
    assert_eq!(fake.count("START_FILE"), 1);
    assert_eq!(fake.count("START_PRINT"), 1);
}

#[test]
fn halot_workspace_never_starts_or_retries_after_a_failed_upload() {
    let fake = idle_halot();
    fake.state
        .lock()
        .unwrap()
        .insert("fail_chunk".into(), json!(true));
    let draft = HalotDraft::prepare(
        fake.target(),
        HalotAction::UploadAndStart,
        Some(halot_file("cube.ctb", 8)),
        None,
    )
    .unwrap();
    let outcome = draft.run(halot_confirmed(), &mut |_, _| {});
    assert!(!outcome.uploaded);
    assert!(matches!(outcome.error, Some(ControlError::Unknown(_))));
    assert_eq!(fake.count("START_FILE"), 1);
    assert_eq!(fake.count("chunk "), 1);
    assert_eq!(fake.count("START_PRINT"), 0);
}

#[test]
fn halot_workspace_refuses_changed_printer_state_and_invalid_files() {
    for name in ["cube.gcode", "../cube.ctb", ".cube.cxdlp", "cube.cxdlp.txt"] {
        assert!(
            HalotFile::new(name.into(), vec![1, 2, 3, 4]).is_err(),
            "{name}"
        );
    }
    assert!(HalotFile::new("tiny.ctb".into(), vec![1, 2, 3]).is_err());

    let fake = idle_halot();
    let draft = HalotDraft::prepare(
        fake.target(),
        HalotAction::Upload,
        Some(halot_file("cube.cxdlp", 8)),
        None,
    )
    .unwrap();
    fake.state
        .lock()
        .unwrap()
        .insert("printStatus".into(), json!("PRINT_PROCESSING"));
    let outcome = draft.run(halot_confirmed(), &mut |_, _| {});
    assert!(matches!(outcome.error, Some(ControlError::Refused(_))));
    assert_eq!(fake.count("START_FILE"), 0);

    let pause = HalotDraft::prepare(fake.target(), HalotAction::Pause, None, None).unwrap();
    assert_eq!(
        pause
            .run(HalotConfirmation::default(), &mut |_, _| {})
            .error,
        None
    );
    assert_eq!(fake.count("PRINT_PAUSE"), 1);

    fake.state
        .lock()
        .unwrap()
        .insert("printStatus".into(), json!("PRINT_PAUSE"));
    assert!(HalotDraft::prepare(fake.target(), HalotAction::Pause, None, None).is_err());
    let stop = HalotDraft::prepare(fake.target(), HalotAction::Stop, None, None).unwrap();
    assert_eq!(
        stop.run(HalotConfirmation::default(), &mut |_, _| {}).error,
        None
    );
    assert_eq!(fake.count("PRINT_STOP"), 1);
}
