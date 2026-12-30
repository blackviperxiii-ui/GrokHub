use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;

use nyx_core::creality::{FleetPrinter, Ports};
use serde_json::{json, Value};

use super::*;

const SLICE: &str = "; printer_settings_id = K2 Plus 0.4 nozzle\nG28\n";

/// A config folder with a printer called Shop that one job finished on, ten
/// minutes from now by its own clock.
struct Bench {
    dir: PathBuf,
    job: String,
    printing: Arc<Mutex<bool>>,
}

impl Bench {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("print-ledger-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let start = nyx_core::now_ms() / 1000;
        let printing = Arc::new(Mutex::new(false));
        let port = serve(start, Arc::clone(&printing));
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "Shop".into(),
            link: Link::Lan {
                ip: Ipv4Addr::LOCALHOST.into(),
                ports: Ports {
                    web: 1,
                    moonraker: port,
                    stock: 1,
                    halot: 1,
                    octoprint: 1,
                },
            },
            key: None,
        });
        fleet.save(&dir).unwrap();
        Self {
            dir,
            job: format!("moonraker:7:{start}"),
            printing,
        }
    }

    fn spool(&self) -> String {
        let spool = serde_json::from_value(json!({"material": "PLA", "color": "#ff0000",
            "grams": 500, "printer": "Shop"}))
        .unwrap();
        ledger::save_spool(&self.dir, spool, nyx_core::now_ms())
            .unwrap()
            .id
    }

    fn grams(&self) -> f32 {
        view(&self.dir).unwrap().spools[0].spool.grams
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn serve(start: u64, printing: Arc<Mutex<bool>>) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            reader.read_line(&mut line).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                header.clear();
            }
            let path = line.split(' ').nth(1).unwrap_or("").to_string();
            let busy = *printing.lock().unwrap();
            let body = match answer(&path, start, busy) {
                Some(Value::String(file)) => file,
                Some(result) => json!({ "result": result }).to_string(),
                None => {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

fn answer(path: &str, start: u64, busy: bool) -> Option<Value> {
    Some(match path {
        "/server/info" => json!({"klippy_state": "ready"}),
        "/server/history/totals" => json!({"job_totals": {"total_jobs": 7,
            "total_print_time": 3600.0, "total_filament_used": 5000.0}}),
        "/server/files/gcodes/bracket.gcode" => json!(SLICE),
        p if p.starts_with("/printer/objects/query") => json!({"status": {
            "webhooks": {"state": "ready"},
            "print_stats": {"state": if busy { "printing" } else { "complete" },
                "filename": "bracket.gcode"}}}),
        p if p.starts_with("/server/history/list") => json!({"count": 1, "jobs": [{
            "job_id": "7", "exists": true, "filename": "bracket.gcode",
            "status": if busy { "in_progress" } else { "completed" },
            "start_time": start, "end_time": if busy { json!(null) } else { json!(start + 600) },
            "print_duration": 580.0, "filament_used": 4000.0,
            "metadata": {"size": SLICE.len(), "filament_total": 4000.0, "filament_type": "PLA",
                "filament_colors": ["#FF0000"], "filament_weights": [12.0]}}]}),
        _ => return None,
    })
}

#[test]
fn the_tab_reads_a_printer_counts_its_print_and_clones_the_slice() {
    let bench = Bench::new("tab");
    let spool = bench.spool();
    let shown = serde_json::to_value(history(&bench.dir, "shop").unwrap()).unwrap();
    assert_eq!(shown["error"], json!(null));
    assert_eq!(
        shown["totals"],
        json!({"jobs": 7, "printSecs": 3600, "filamentMm": 5000.0})
    );
    let job = &shown["jobs"][0];
    assert_eq!(job["key"], json!(bench.job));
    assert_eq!(job["end"], "finished");
    assert_eq!(job["fileKept"], true);
    assert_eq!(job["spent"][0]["grams"], 12.0);
    assert_eq!(job["spent"][0]["from"], "slicer");
    assert_eq!(job["spent"][0]["taken"]["spool"], json!(spool));
    let ledger = serde_json::to_value(view(&bench.dir).unwrap()).unwrap();
    assert_eq!(ledger["spools"][0]["grams"], 488.0);
    assert_eq!(ledger["spools"][0]["tag"], json!({"kind": "byHand"}));

    let cloned = clone(&bench.dir, "Shop", &bench.job).unwrap();
    assert_eq!(cloned.name, "bracket.gcode");
    assert_eq!(
        cloned.presets.printer.as_deref(),
        Some("K2 Plus 0.4 nozzle")
    );
    let read = read_clone(&bench.dir, &cloned.name).unwrap();
    assert_eq!(read, SLICE.as_bytes());
    let sent = super::super::send::load_library_file(&bench.dir, "known-good/bracket.gcode");
    let sent = sent.unwrap();
    assert_eq!(sent.upload_name, "bracket.gcode");
    assert_eq!(sent.gcode_bytes.unwrap(), SLICE.as_bytes());
    assert!(
        super::super::send::load_library_file(&bench.dir, "known-good/../bracket.gcode").is_err()
    );
    // The clone is a sliced file, so the model library doesn't list it.
    assert!(super::super::list_models(&bench.dir).unwrap().is_empty());
    for name in ["../bracket.gcode", "/etc/passwd", "a/b.gcode", "", "x.stl"] {
        assert_eq!(
            read_clone(&bench.dir, name).unwrap_err(),
            "That isn't a cloned slice.",
            "{name}"
        );
    }
}

#[test]
fn a_printer_that_is_off_shows_the_prints_saved_before() {
    let bench = Bench::new("off");
    bench.spool();
    history(&bench.dir, "Shop").unwrap();
    let mut fleet = Fleet::load(&bench.dir).unwrap();
    if let Link::Lan { ports, .. } = &mut fleet.printers[0].link {
        ports.moonraker = 1;
    }
    fleet.save(&bench.dir).unwrap();
    let shown = history(&bench.dir, "Shop").unwrap();
    assert_eq!(shown.jobs.len(), 1);
    assert_eq!(bench.grams(), 488.0);
    assert!(shown.error.unwrap().contains("No printer answered there"));
    assert_eq!(
        history(&bench.dir, "Nope").unwrap_err(),
        "That printer isn't in the saved fleet."
    );
}

#[test]
fn a_print_that_just_ended_is_counted_without_opening_the_ledger() {
    let bench = Bench::new("ended");
    bench.spool();
    assert!(!turned("Far", false));
    assert!(turned("Far", true));
    assert!(!turned("Far", true));
    assert!(turned("Far", false));
    assert!(!turned("Far", false));

    // An idle printer on the same host, listed first, isn't mixed up with it.
    let idle = serve(nyx_core::now_ms() / 1000, Arc::new(Mutex::new(false)));
    let mut fleet = Fleet::load(&bench.dir).unwrap();
    let mut desk = fleet.printers[0].clone();
    desk.name = "Desk".into();
    let Link::Lan { ports, .. } = &mut desk.link else {
        unreachable!()
    };
    let port = std::mem::replace(&mut ports.moonraker, idle);
    fleet.printers.insert(0, desk);
    fleet.save(&bench.dir).unwrap();
    let found = printer_at(&bench.dir, (Ipv4Addr::LOCALHOST, port).into());
    assert_eq!(found.unwrap().0, "Shop");

    // The status the Printers tab polls is what notices the end.
    *bench.printing.lock().unwrap() = true;
    super::super::telemetry_view(&bench.dir, "Shop").unwrap();
    super::super::telemetry_view(&bench.dir, "Desk").unwrap();
    assert_eq!(bench.grams(), 500.0);

    // A list that can't be read, or still has the print running, is read again.
    let (_, shop) = Fleet::load(&bench.dir).unwrap().known(&bench.dir)[1].clone();
    let mut gone = shop.clone();
    let Link::Lan { ports, .. } = &mut gone.link else {
        unreachable!()
    };
    ports.moonraker = 1;
    assert!(!counted(&bench.dir, "Shop", &gone, false));
    assert!(!counted(&bench.dir, "Shop", &shop, false));
    assert!(counted(&bench.dir, "Shop", &shop, true));

    *bench.printing.lock().unwrap() = false;
    super::super::telemetry_view(&bench.dir, "Shop").unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while bench.grams() != 488.0 {
        assert!(
            std::time::Instant::now() < until,
            "the print was never counted"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn a_rated_print_is_saved_and_changes_the_next_tune_of_that_spool() {
    use crate::print_lab::state;
    use nyx_core::print3d::session::{self, Selection, SessionFilament};

    let bench = Bench::new("rated");
    bench.spool();
    let shown = history(&bench.dir, "Shop").unwrap();
    assert_eq!(shown.jobs[0].rating, None);
    let saved = rate(&bench.dir, "Shop", &bench.job, Some(Outcome::Stringing)).unwrap();
    assert_eq!(saved[0].rating.unwrap().outcome, Outcome::Stringing);
    let ledger = serde_json::to_value(view(&bench.dir).unwrap()).unwrap();
    assert_eq!(
        ledger["spools"][0]["went"],
        json!([{"outcome": "stringing", "times": 1}])
    );
    // Reading the printer again keeps it.
    let again = history(&bench.dir, "Shop").unwrap();
    assert_eq!(again.jobs[0].rating.unwrap().outcome, Outcome::Stringing);

    let tuned = || {
        let selection = Selection {
            machine: "Creality K2 Plus 0.4 nozzle".into(),
            process: "0.20mm Standard @Creality K2 Plus 0.4 nozzle".into(),
            printer: Some("Shop".into()),
            filaments: vec![SessionFilament {
                name: "Generic PLA @K2 Plus-all".into(),
                ..SessionFilament::default()
            }],
            ..Selection::default()
        };
        session::with(&bench.dir, |s, r| s.select(r, selection)).unwrap();
        serde_json::to_value(
            state::tune(
                &bench.dir,
                serde_json::from_value(json!("balanced")).unwrap(),
            )
            .unwrap(),
        )
        .unwrap()
    };
    let wipe = |reply: &Value| {
        let settings = reply["state"]["settings"].as_array().unwrap();
        let wipe = settings.iter().find(|s| s["key"] == "wipe").unwrap();
        (wipe["value"].clone(), wipe["source"].clone())
    };
    let reply = tuned();
    assert_eq!(
        reply["tuned"]["learned"],
        json!(["PLA had stringing on a recent print, so this tune allows for it."])
    );
    assert_eq!(wipe(&reply), (json!(true), json!("ai")));

    rate(&bench.dir, "Shop", &bench.job, None).unwrap();
    let reply = tuned();
    assert_eq!(reply["tuned"].get("learned"), None);
    assert_eq!(wipe(&reply).1, json!("preset"));
}
