use std::path::Path;

use serde_json::{json, Map, Value};

use super::fake::Fake;
use super::*;
use crate::print_ledger::{self, SlotAt, SpoolEdit};

const T0: u64 = 1_760_000_000;

fn dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nyx-history-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn moonraker_job(id: &str, status: &str, start: u64, used: f64, exists: bool) -> Value {
    json!({
        "job_id": id, "exists": exists, "end_time": (start + 3600) as f64 + 0.5,
        "filament_used": used, "filename": "shop/two tone.gcode", "status": status,
        "print_duration": 3000.4, "total_duration": 3600.5, "start_time": start as f64 + 0.25,
        "metadata": {
            "size": 16, "filament_total": 10000.0, "filament_type": "PLA;PETG",
            "filament_colors": ["#FF0000", "#00FF00"], "filament_weights": [20.0, 10.0],
            "referenced_tools": [0, 1],
        },
    })
}

/// A printer whose Moonraker keeps `jobs`, newest first.
fn moonraker(jobs: Vec<Value>, state: &'static str, message: &'static str) -> Fake {
    let mut fake = Fake::new();
    fake.ports.moonraker = fake.http(move |line, _| {
        let result = match line {
            "GET /server/info" => json!({"klippy_state": "ready"}),
            "GET /server/history/list?limit=50&order=desc" => {
                json!({"count": jobs.len(), "jobs": jobs.clone()})
            }
            // An older job than one list holds is found by its number.
            "GET /server/history/job?uid=0A" => {
                json!({"job": moonraker_job("0A", "completed", T0 - 900, 10.0, true)})
            }
            "GET /server/history/totals" => json!({"job_totals": {
                "total_jobs": 7, "total_time": 9000.0, "total_print_time": 8000.9,
                "total_filament_used": 12345.5, "longest_job": 1.0, "longest_print": 1.0}}),
            // Sixteen bytes, as the job's own record says.
            "GET /server/files/gcodes/shop/two%20tone.gcode" => {
                return Some((200, json!({"G28": "home  "})))
            }
            l if l.starts_with("GET /printer/objects/query") => json!({"status": {
                "webhooks": {"state": "ready"},
                "print_stats": {"state": state, "filename": "shop/two tone.gcode",
                    "message": message},
            }}),
            _ => return None,
        };
        Some((200, json!({ "result": result })))
    });
    fake
}

fn grams(job: &PastJob) -> Vec<(u8, Option<f32>, GramsFrom)> {
    job.uses.iter().map(|u| (u.tool, u.grams, u.from)).collect()
}

#[test]
fn moonraker_jobs_say_how_they_ended_and_what_each_filament_gave() {
    let fake = moonraker(
        vec![
            moonraker_job("5", "error", T0 + 40_000, 2500.0, true),
            moonraker_job("4", "klippy_shutdown", T0 + 30_000, 0.0, true),
            moonraker_job("3", "interrupted", T0 + 20_000, 5000.0, false),
            moonraker_job("2", "cancelled", T0 + 10_000, 5000.0, true),
            moonraker_job("1", "completed", T0, 9_000.0, true),
        ],
        "error",
        "Extruder not heating\nat expected rate",
    );
    let log = printer_log(&fake.target()).unwrap();
    assert_eq!(
        log.totals,
        Some(Totals {
            jobs: 7,
            print_secs: 8000,
            filament_mm: 12345.5
        })
    );
    let ends: Vec<_> = log
        .jobs
        .iter()
        .map(|j| (j.end, j.cause.as_deref()))
        .collect();
    assert_eq!(
        ends,
        [
            (
                JobEnd::Failed,
                Some("The printer stopped on an error. The printer says: Extruder not heating at expected rate")
            ),
            (
                JobEnd::Failed,
                Some("The printer's firmware shut down during the print.")
            ),
            (
                JobEnd::Failed,
                Some("The printer lost power or restarted during the print.")
            ),
            (JobEnd::Stopped, Some("It was cancelled.")),
            (JobEnd::Finished, None),
        ]
    );
    // A finished print used all the slicer planned; a part print used its share.
    assert_eq!(
        grams(&log.jobs[4]),
        [
            (0, Some(20.0), GramsFrom::Slicer),
            (1, Some(10.0), GramsFrom::Slicer)
        ]
    );
    assert_eq!(
        grams(&log.jobs[3]),
        [
            (0, Some(10.0), GramsFrom::Share),
            (1, Some(5.0), GramsFrom::Share)
        ]
    );
    let first = &log.jobs[4];
    assert_eq!(first.key, format!("moonraker:1:{T0}"));
    assert_eq!(first.name, "two tone.gcode");
    assert_eq!(first.file, "shop/two tone.gcode");
    assert_eq!(first.ended, Some(T0 + 3600));
    assert_eq!(first.print_secs, Some(3000));
    assert_eq!(first.uses[1].color.as_deref(), Some("#00ff00"));
    assert!(!log.jobs[2].file_kept);
    assert!(fake.heard().is_empty(), "a read sent {:?}", fake.heard());
}

fn stock(entries: Value, state: i64, file: &str) -> Fake {
    let mut fake = Fake::new();
    let Value::Object(fields) = json!({
        "state": state, "nozzleTemp": "27.5", "targetNozzleTemp": 0, "bedTemp0": "25.1",
        "targetBedTemp0": 0, "printFileName": format!("/g/{file}"), "printProgress": 0,
        "printLeftTime": 0, "deviceState": 0,
        "boxsInfo": {"materialBoxs": [{"id": 1, "type": 0, "state": 1, "materials": [
            {"id": 0, "type": "PLA", "name": "Hyper PLA", "vendor": "Creality",
             "color": "#0ff0000", "percent": 40, "state": 2},
            {"id": 1, "type": "PETG", "name": "Mine", "vendor": "Generic",
             "color": "#000ff00", "percent": 100, "state": 1},
            {"id": 2, "type": "", "state": 0}]}]},
        "retGcodeFileInfo2": [
            {"path": "/g/cube.gcode", "material": "PLA", "materialColors": "#ff0000",
             "filamentWeight": "10.0", "file_size": 900},
            {"path": "/g/new.gcode", "material": "PLA", "filamentWeight": "10.0",
             "file_size": 111}],
        "historyList": entries,
        "totalJob": 3, "totalUsageTime": 4000, "totalUsageMaterial": 5000.5,
    }) else {
        unreachable!()
    };
    *fake.state.lock().unwrap() = fields;
    fake.ports.stock = fake.stock(|_, _: &mut Map<String, Value>| true);
    fake
}

fn entry(id: u64, name: &str, size: u64, secs: u64, mm: f64, finished: i64) -> Value {
    json!({"id": id, "filename": format!("/g/{name}"), "size": size, "starttime": id,
        "usagetime": secs, "usagematerial": mm, "printfinish": finished})
}

#[test]
fn creality_os_jobs_never_guess_why_a_print_ended() {
    let list = json!([
        entry(T0 + 300, "cube.gcode", 900, 0, 0.0, 0),
        entry(T0 + 200, "cube.gcode", 900, 60, 1000.0, 0),
        entry(T0 + 100, "new.gcode", 900, 600, 3300.0, 1),
        entry(T0, "cube.gcode", 900, 600, 3300.0, 1),
    ]);
    let fake = stock(list.clone(), 1, "cube.gcode");
    let log = printer_log(&fake.target()).unwrap();
    let ends: Vec<_> = log.jobs.iter().map(|j| j.end).collect();
    assert_eq!(
        ends,
        [
            JobEnd::Running,
            JobEnd::Unfinished,
            JobEnd::Finished,
            JobEnd::Finished
        ]
    );
    assert_eq!(log.jobs[1].cause, None);
    assert_eq!(log.jobs[3].key, format!("creality:{T0}:{T0}"));
    assert_eq!(log.jobs[3].ended, Some(T0 + 600));
    assert_eq!(grams(&log.jobs[3]), [(0, Some(10.0), GramsFrom::Slicer)]);
    // 1000 mm of 1.75 mm PLA at 1.24 g/cm3 is 2.98 g.
    let (_, part, from) = grams(&log.jobs[1])[0];
    assert!((part.unwrap() - 2.983).abs() < 0.001, "{part:?}");
    assert_eq!(from, GramsFrom::Length);
    // The file of that name is a newer one, so its weight isn't this job's.
    assert_eq!(log.jobs[2].uses, []);
    // Stock firmware has no file server to copy from.
    assert!(!log.jobs[3].file_kept);
    assert_eq!(log.totals.unwrap().filament_mm, 5000.5);

    // Nothing runs, so the newest one ended.
    let idle = stock(list, 0, "cube.gcode");
    let log = printer_log(&idle.target()).unwrap();
    assert_eq!(log.jobs[0].end, JobEnd::Unfinished);
}

#[test]
fn a_usb_printer_and_a_silent_one_are_told_apart() {
    let usb = Target {
        link: Link::Usb {
            path: "/dev/ttyUSB7".into(),
        },
        key: None,
    };
    assert_eq!(
        printer_log(&usb).unwrap_err(),
        "A printer on USB keeps no job history Nyx can read."
    );
    let mut fake = Fake::new();
    fake.ports.moonraker = fake.http(|line, _| {
        let result = match line {
            "GET /server/info" => json!({"klippy_state": "ready"}),
            l if l.starts_with("GET /printer/objects") => json!({"status": {
                "webhooks": {"state": "ready"}, "print_stats": {"state": "standby"}}}),
            _ => return None,
        };
        Some((200, json!({ "result": result })))
    });
    assert_eq!(
        printer_log(&fake.target()).unwrap_err(),
        "The printer didn't send its job history."
    );
}

fn spool(dir: &Path, material: &str, color: &str, slot: i64) -> print_ledger::Spool {
    print_ledger::save_spool(
        dir,
        SpoolEdit {
            material: Some(material.into()),
            color: Some(color.into()),
            grams: Some(400.0),
            capacity: Some(1000.0),
            printer: Some("Shop".into()),
            slot: Some(Some(SlotAt {
                box_id: 1,
                slot_id: slot,
            })),
            ..SpoolEdit::default()
        },
        (T0 - 60) * 1000,
    )
    .unwrap()
}

#[test]
fn reading_a_printer_takes_a_finished_job_off_its_spool_once_and_reads_the_tag() {
    let dir = dir("sync");
    let red = spool(&dir, "PLA", "#ff0000", 0);
    let fake = stock(
        json!([entry(T0, "cube.gcode", 900, 600, 3300.0, 1)]),
        0,
        "cube.gcode",
    );
    let now = T0 * 1000 + 700_000;
    let (peeked, _) = print_ledger::peek(&dir, "Shop", &fake.target(), now).unwrap();
    assert_eq!(peeked.spools[0].grams, 390.0);
    assert_eq!(print_ledger::load(&dir).unwrap().spools[0].grams, 400.0);
    for _ in 0..2 {
        let (_, synced) = print_ledger::sync(&dir, "Shop", &fake.target(), now).unwrap();
        // The other loaded spool has no tag, so nothing is assumed about it.
        assert_eq!(synced.untracked.len(), 1);
        assert_eq!(synced.untracked[0].material, "PETG");
        assert_eq!(synced.untracked[0].rfid_percent, None);
    }
    let ledger = print_ledger::load(&dir).unwrap();
    assert_eq!(ledger.spools[0].id, red.id);
    assert_eq!(ledger.spools[0].grams, 390.0);
    assert_eq!(
        print_ledger::tag(&ledger.spools[0]),
        print_ledger::Tag::Grams {
            percent: 40.0,
            grams: 400.0,
            off: false
        }
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cloning_copies_the_exact_file_of_a_finished_job_and_nothing_else() {
    let dir = dir("clone");
    let fake = moonraker(
        vec![
            moonraker_job("3", "cancelled", T0 + 200, 10.0, true),
            moonraker_job("2", "completed", T0 + 100, 10.0, false),
            moonraker_job("1", "completed", T0, 10.0, true),
        ],
        "standby",
        "",
    );
    let folder = dir.join("known-good");
    let clone = |id: &str, start: u64| {
        print_ledger::clone_slice(&fake.target(), &format!("moonraker:{id}:{start}"), &folder)
    };
    let first = clone("1", T0).unwrap();
    assert_eq!(first, folder.join("two tone.gcode"));
    assert_eq!(
        std::fs::read_to_string(&first).unwrap(),
        r#"{"G28":"home  "}"#
    );
    // A second clone never replaces the first.
    assert_eq!(clone("1", T0).unwrap(), folder.join("two tone (2).gcode"));
    assert_eq!(
        clone("3", T0 + 200).unwrap_err(),
        "Only a print that finished can be cloned."
    );
    assert_eq!(
        clone("2", T0 + 100).unwrap_err(),
        "The printer no longer has that exact file, or doesn't let Nyx copy it."
    );
    assert_eq!(
        clone("9", T0).unwrap_err(),
        "The printer no longer lists that print."
    );

    // Older than the list, and a number that now means another print.
    assert_eq!(
        clone("0A", T0 - 900).unwrap(),
        folder.join("two tone (3).gcode")
    );
    assert_eq!(
        clone("0A", T0).unwrap_err(),
        "The printer no longer lists that print."
    );

    // A file of another size is not the one that job ran.
    let mut other = moonraker_job("1", "completed", T0, 10.0, true);
    other["metadata"]["size"] = json!(15);
    let changed = moonraker(vec![other], "standby", "");
    let why = print_ledger::clone_slice(&changed.target(), &format!("moonraker:1:{T0}"), &folder)
        .unwrap_err();
    assert!(why.contains("isn't the one that job ran"), "{why}");
    let mut left: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["two tone (2).gcode", "two tone (3).gcode", "two tone.gcode"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
