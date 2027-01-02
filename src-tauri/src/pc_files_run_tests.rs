use super::*;
use crate::print_lab::notice::{PrintAlert, Priority};
use nyx_core::downloads_tidy::{FileInfo, Kind};
use nyx_core::print_alerts::{PrintState, PrinterStatus};
use nyx_core::scheduler_lease::{write_lease, LeaseOwner, SchedulerLease};
use std::cell::{Cell, RefCell};

const NOW: u64 = 1_800_000_000_000;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "grokhub-pc-files-run-{name}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn finding(name: &str, bytes: u64) -> Finding {
    Finding {
        file: FileInfo {
            path: PathBuf::from(name),
            name: name.into(),
            bytes,
            modified_ms: 0,
        },
        kind: Kind::Installer,
        why: "installed already".into(),
    }
}

const BIG: u64 = 200 * 1024 * 1024;

#[test]
fn the_weekly_tidy_posts_one_card_then_waits_a_week() {
    let c = dir("tidy-week");
    let scans = Cell::new(0);
    let scan = || {
        scans.set(scans.get() + 1);
        vec![finding("setup.exe", BIG)]
    };
    assert!(tidy_tick(&c, NOW, &scan));
    assert_eq!(scans.get(), 1);
    assert_eq!(dt::load(&c).last_check_ms, NOW);
    let cards = crate::pulse::cards(&c).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "200 MB of old installers in Downloads");
    let report = cards[0].pulse.report.as_ref().expect("tidy report");
    assert!(
        report
            .summary
            .contains("Flagged by the weekly Downloads check"),
        "{}",
        report.summary
    );
    assert!(
        report
            .evidence
            .iter()
            .any(|line| line.contains("setup.exe")),
        "{:?}",
        report.evidence
    );
    assert!(!tidy_tick(&c, NOW + 6 * 24 * 3_600_000, &scan));
    assert_eq!(scans.get(), 1, "not due again until a week has passed");
    assert!(tidy_tick(&c, NOW + 8 * 24 * 3_600_000, &|| vec![finding(
        "b.exe", BIG
    )]));
}

#[test]
fn a_small_tidy_result_posts_nothing_but_counts_as_checked() {
    let c = dir("tidy-small");
    assert!(!tidy_tick(&c, NOW, &|| vec![finding("tiny.exe", 1024)]));
    assert_eq!(dt::load(&c).last_check_ms, NOW);
    assert!(crate::pulse::cards(&c).unwrap().is_empty());
}

fn downloads_with_a_duplicate() -> PathBuf {
    let d = dir("downloads");
    std::fs::write(d.join("a.bin"), b"same bytes").unwrap();
    std::fs::write(d.join("a (1).bin"), b"same bytes").unwrap();
    std::fs::write(d.join("keep.txt"), b"mine").unwrap();
    d
}

#[test]
fn reviewing_moves_nothing_and_trashing_takes_only_current_suggestions() {
    let d = downloads_with_a_duplicate();
    let found = scan_dir(&d, &[], NOW);
    let shown = rows(&found);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].name, "a (1).bin");
    assert_eq!(shown[0].kind, "Duplicate");
    assert_eq!(shown[0].why, "Same file as a.bin");
    assert_eq!(shown[0].bytes, 10);
    for name in ["a.bin", "a (1).bin", "keep.txt"] {
        assert!(d.join(name).exists(), "{name} is untouched by a review");
    }

    let sent: RefCell<Vec<PathBuf>> = RefCell::new(Vec::new());
    let trash = |paths: &[PathBuf]| {
        sent.borrow_mut().extend_from_slice(paths);
        Ok(())
    };
    let err = trash_from(&d, &[], &["keep.txt".into(), "a.bin".into()], &trash).unwrap_err();
    assert_eq!(
        err,
        "None of those files are suggestions any more. Nothing was moved."
    );
    assert!(
        sent.borrow().is_empty(),
        "files that aren't suggestions never reach the Trash"
    );

    let done = trash_from(&d, &[], &["keep.txt".into(), "a (1).bin".into()], &trash).unwrap();
    assert_eq!(done.moved, 1);
    assert_eq!(done.note, "Moved 1 file (1 KB) to the Trash.");
    assert_eq!(*sent.borrow(), vec![d.join("a (1).bin")]);
}

#[test]
fn a_failed_trash_reports_and_changes_nothing() {
    let d = downloads_with_a_duplicate();
    let err = trash_from(&d, &[], &["a (1).bin".into()], &|_| {
        Err("no trash here".into())
    })
    .unwrap_err();
    assert_eq!(err, "no trash here");
    assert!(d.join("a (1).bin").exists());
}

#[test]
fn model_drop_offers_a_new_model_once_and_ignores_what_was_already_there() {
    let c = dir("models-cfg");
    let d = dir("models-dl");
    std::fs::write(d.join("old.stl"), b"x").unwrap();
    std::fs::write(d.join("notes.txt"), b"x").unwrap();
    let mut seen = BTreeSet::new();
    assert_eq!(
        models_tick(&c, &d, &mut seen, true, NOW, None),
        0,
        "the first look only records"
    );
    assert_eq!(models_tick(&c, &d, &mut seen, false, NOW + 20_000, None), 0);
    std::fs::write(d.join("benchy.stl"), b"x").unwrap();
    std::fs::write(d.join("readme.md"), b"x").unwrap();
    assert_eq!(models_tick(&c, &d, &mut seen, false, NOW + 40_000, None), 1);
    assert_eq!(
        models_tick(&c, &d, &mut seen, false, NOW + 60_000, None),
        0,
        "once"
    );
    let cards = crate::pulse::cards(&c).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "New model: benchy.stl");
    let index =
        nyx_core::pulse_models::ModelIndex::open(&c.join(nyx_core::pulse_models::DB_FILE)).unwrap();
    let mut names: Vec<_> = index
        .models()
        .unwrap()
        .into_iter()
        .map(|m| m.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["benchy.stl", "old.stl"]);
}

fn run_git_in(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "git {args:?}");
}

#[test]
fn code_resume_reads_a_repo_with_an_unpushed_commit() {
    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let root = dir("resume");
    let remote = root.join("remote.git");
    let work = root.join("code").join("proj");
    std::fs::create_dir_all(&work).unwrap();
    run_git_in(
        &root,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    run_git_in(&work, &["init", "-b", "main"]);
    std::fs::write(work.join("a.txt"), "1").unwrap();
    run_git_in(&work, &["add", "."]);
    run_git_in(&work, &["commit", "-m", "one"]);
    run_git_in(
        &work,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git_in(&work, &["push", "-u", "origin", "main"]);
    std::fs::write(work.join("a.txt"), "2").unwrap();
    run_git_in(&work, &["commit", "-am", "two"]);
    let repos = scan_repos(
        &[root.join("code").to_string_lossy().to_string()],
        NOW / 1000,
    );
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].name, "proj");
    assert_eq!(repos[0].ahead, 1, "one commit isn't pushed");
    assert!(repos[0].pending());
}

fn reminder() -> Reminder {
    Reminder {
        lines: vec!["proj has 2 commits not pushed for 5 days".into()],
        push: None,
        tool: None,
    }
}

#[test]
fn the_backup_check_posts_once_a_day_and_never_while_snoozed() {
    let c = dir("backup");
    let asked = Cell::new(0);
    let check = || {
        asked.set(asked.get() + 1);
        Some(reminder())
    };
    assert!(backup_tick(&c, NOW, &check));
    let state = bn::load(&c);
    assert_eq!(state.last_shown_ms, NOW);
    assert!(state.reminder.is_some());
    assert!(!backup_tick(&c, NOW + 3_600_000, &check));
    assert_eq!(
        asked.get(),
        1,
        "a second look the same day doesn't even check"
    );
    let mut s = bn::load(&c);
    s.snooze(NOW + 25 * 3_600_000);
    bn::save(&c, &s).unwrap();
    assert!(!backup_tick(&c, NOW + 26 * 3_600_000, &check));
    assert_eq!(asked.get(), 1);
}

fn status(state: PrintState) -> PrinterStatus {
    PrinterStatus {
        name: "voron".into(),
        kind: PrinterKind::Moonraker,
        state,
        progress_pct: Some(100.0),
        eta_secs: None,
        filename: Some("benchy.gcode".into()),
        message: None,
        camera_path: None,
        cancelled: false,
    }
}

fn printer_setup(name: &str) -> PathBuf {
    let c = dir(name);
    crate::pc_files::set_switch(&c, "printAlerts", true).unwrap();
    crate::pc_files::save_printer(
        &c,
        SavedPrinter {
            endpoint: "192.168.1.50:7125".into(),
            kind: PrinterKind::Moonraker,
            name: "voron".into(),
            enabled: true,
            api_key: None,
        },
    )
    .unwrap();
    c
}

#[test]
fn a_print_that_finishes_posts_one_card_and_the_camera_stays_off_unless_asked() {
    let c = printer_setup("print");
    let snaps = Cell::new(0);
    let snap = |_: &SavedPrinter| {
        snaps.set(snaps.get() + 1);
        Some("http://192.168.1.50:7125/cam.jpg".to_string())
    };
    let now = Cell::new(PrintState::Printing);
    let fetch = |_: &SavedPrinter| Some(status(now.get()));
    assert_eq!(
        print_tick(&c, NOW, &fetch, &snap),
        Vec::new(),
        "printing is not an alert"
    );
    now.set(PrintState::Complete);
    let notices = print_tick(&c, NOW + 15_000, &fetch, &snap);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].key, "192.168.1.50:7125:finished");
    assert_eq!(notices[0].alert, PrintAlert::Finished);
    assert_eq!(notices[0].priority, Priority::High);
    assert_eq!(notices[0].printer, "voron");
    assert_eq!(notices[0].title, "voron finished a print");
    assert_eq!(snaps.get(), 0, "no camera frame without the camera switch");
    assert_eq!(
        print_tick(&c, NOW + 30_000, &fetch, &snap),
        Vec::new(),
        "one alert per finish"
    );
    let cards = crate::pulse::cards(&c).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "voron finished a print");
    assert!(cards[0].pulse.image_urls.is_empty());
}

#[test]
fn a_failed_print_with_the_camera_on_carries_the_snapshot() {
    let c = printer_setup("print-cam");
    crate::pc_files::set_switch(&c, "printCamera", true).unwrap();
    let now = Cell::new(PrintState::Printing);
    let fetch = |_: &SavedPrinter| Some(status(now.get()));
    let snap = |_: &SavedPrinter| Some("http://192.168.1.50:7125/cam.jpg".to_string());
    print_tick(&c, NOW, &fetch, &snap);
    now.set(PrintState::Error);
    let notices = print_tick(&c, NOW + 15_000, &fetch, &snap);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].key, "192.168.1.50:7125:failed");
    assert_eq!(notices[0].alert, PrintAlert::Failed);
    assert_eq!(notices[0].priority, Priority::Critical);
    assert_eq!(notices[0].title, "voron print failed");
    let cards = crate::pulse::cards(&c).unwrap();
    assert_eq!(
        cards[0].pulse.image_urls,
        vec!["http://192.168.1.50:7125/cam.jpg".to_string()]
    );
}

#[test]
fn a_failure_still_notifies_when_pulse_refuses_its_card() {
    let c = printer_setup("print-refused");
    let now = Cell::new(PrintState::Printing);
    // Pulse refuses a card that says "this job"; the alert is still real.
    let fetch = |_: &SavedPrinter| {
        Some(PrinterStatus {
            filename: Some("this job.gcode".into()),
            ..status(now.get())
        })
    };
    let snap = |_: &SavedPrinter| None;
    print_tick(&c, NOW, &fetch, &snap);
    now.set(PrintState::Error);
    let notices = print_tick(&c, NOW + 15_000, &fetch, &snap);
    assert_eq!(crate::pulse::cards(&c).unwrap(), Vec::new());
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].alert, PrintAlert::Failed);
    assert_eq!(notices[0].title, "voron print failed");
}

#[test]
fn a_cancelled_print_keeps_its_card_and_sends_no_alert() {
    let c = printer_setup("print-cancelled");
    let now = Cell::new((PrintState::Printing, false));
    let fetch = |_: &SavedPrinter| {
        let (state, cancelled) = now.get();
        Some(PrinterStatus {
            cancelled,
            ..status(state)
        })
    };
    let snap = |_: &SavedPrinter| None;
    print_tick(&c, NOW, &fetch, &snap);
    now.set((PrintState::Error, true));
    assert_eq!(print_tick(&c, NOW + 15_000, &fetch, &snap), Vec::new());
    let cards = crate::pulse::cards(&c).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "voron print failed");
}

#[test]
fn nothing_is_polled_while_the_watch_is_off_or_the_printer_is_off() {
    let c = printer_setup("print-off");
    let fetch = |_: &SavedPrinter| -> Option<PrinterStatus> { panic!("polled") };
    let snap = |_: &SavedPrinter| None;
    crate::pc_files::set_printer_enabled(&c, "192.168.1.50:7125", false).unwrap();
    assert_eq!(print_tick(&c, NOW, &fetch, &snap), Vec::new());
    crate::pc_files::set_printer_enabled(&c, "192.168.1.50:7125", true).unwrap();
    crate::pc_files::set_switch(&c, "printAlerts", false).unwrap();
    assert_eq!(print_tick(&c, NOW, &fetch, &snap), Vec::new());
}

#[test]
fn only_lan_addresses_are_ever_requested() {
    assert!(on_lan("192.168.1.50:7125"));
    assert!(on_lan("http://127.0.0.1:5000/"));
    assert!(!on_lan("8.8.8.8:80"));
    assert!(!on_lan("printer.local:80"));
    let agent = agent();
    assert!(get_text(&agent, "http://8.8.8.8/api/job", None).is_none());
}

#[test]
fn every_job_stays_idle_while_its_switch_is_off_and_while_the_cabin_runs() {
    let c = dir("beat");
    let mut run = Run::default();
    assert_eq!(beat(&c, 7, NOW, &mut run), Did::default());
    assert!(!run.tidy_checked && !run.backup_checked && !run.models_first_done);
    crate::pc_files::set_switch(&c, "backupNudge", true).unwrap();
    write_lease(
        &c,
        &SchedulerLease {
            owner: LeaseOwner::Cabin,
            pid: 99,
            beat_ms: NOW,
        },
    )
    .unwrap();
    assert_eq!(beat(&c, 7, NOW, &mut run), Did::default());
    assert!(!run.backup_checked, "the cabin's fresh beat wins");
}

/// A `Command`'s creation flags can't be read back, so the source is the
/// guard: the shell is a windows-subsystem app, and a git started without
/// `hide_windows_console` flashes a console window for every call.
#[test]
fn git_runs_with_no_console_window_and_no_stdin() {
    let src = include_str!("pc_files_run.rs").replace("\r\n", "\n");
    let start = src.find("fn run_git(").expect("run_git");
    let body = &src[start..start + src[start..].find("\n}\n").expect("end of run_git")];
    assert!(
        body.contains("nyx_core::proc_util::hide_windows_console(&mut cmd);"),
        "{body}"
    );
    assert!(body.contains(".stdin(Stdio::null())"), "{body}");
    assert_eq!(
        src.matches("git_cmd::git()").count(),
        1,
        "every git call in this file goes through run_git"
    );
}

/// A one-shot printer on 127.0.0.1: answers the webcam list, then serves
/// `frame` as the snapshot. Returns its `host:port`.
fn serve_webcam(frame: Vec<u8>) -> String {
    use std::io::Write as _;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut conn, _)) = listener.accept() else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            let (kind, body) = if head.starts_with(b"GET /server/webcams/list ") {
                (
                    "application/json",
                    br#"{"result":{"webcams":[{"snapshot_url":"/webcam/?action=snapshot"}]}}"#
                        .to_vec(),
                )
            } else {
                ("image/jpeg", frame.clone())
            };
            let _ = write!(
                conn,
                "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = conn.write_all(&body);
        }
    });
    addr
}

fn webcam_frame(padded_to: usize) -> Vec<u8> {
    let img = image::RgbImage::from_fn(480, 320, |x, y| image::Rgb([x as u8, y as u8, 90]));
    let mut frame = Vec::new();
    img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
        &mut frame, 90,
    ))
    .unwrap();
    frame.resize(padded_to.max(frame.len()), 0);
    frame
}

fn webcam_printer(endpoint: String) -> SavedPrinter {
    SavedPrinter {
        endpoint,
        kind: PrinterKind::Moonraker,
        name: "voron".into(),
        enabled: true,
        api_key: None,
    }
}

#[test]
fn a_webcam_frame_is_cached_by_its_snapshot_url() {
    let c = dir("snap-ok");
    let frame = webcam_frame(0);
    let printer = webcam_printer(serve_webcam(frame.clone()));
    let url = cache_snapshot(&c, &agent(), &printer).expect("cached");
    assert_eq!(
        url,
        format!("http://{}/webcam/?action=snapshot", printer.endpoint)
    );
    let stored = std::fs::read(
        crate::pulse_feed::images_dir(&c).join(nyx_core::pulse::image_cache_name(&url)),
    )
    .unwrap();
    assert_eq!(stored, frame);
}

#[test]
fn a_webcam_frame_over_four_mib_is_refused_not_cut() {
    let c = dir("snap-big");
    let frame = webcam_frame(5 * 1024 * 1024);
    let printer = webcam_printer(serve_webcam(frame));
    assert_eq!(cache_snapshot(&c, &agent(), &printer), None);
    assert!(!crate::pulse_feed::images_dir(&c).exists());
}

#[test]
fn on_lan_accepts_bracketed_ipv6_lan_hosts() {
    assert!(on_lan("[::1]:7125"));
    assert!(on_lan("127.0.0.1:7125"));
    assert!(!on_lan("[2001:db8::1]:7125"));
}

/// A fake printer on 127.0.0.1. `answer` gets the path and the `X-Api-Key`
/// header and returns a status and a JSON body. Returns its port.
fn serve_printer(answer: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> u16 {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let mut key = String::new();
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("x-api-key") {
                        key = value.trim().to_string();
                    }
                }
                header.clear();
            }
            let (code, body) = answer(line.split(' ').nth(1).unwrap_or(""), &key);
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

type Shared = std::sync::Arc<std::sync::Mutex<(&'static str, &'static str)>>;

/// A Moonraker printer saved in the Print Lab fleet as `name`.
fn fleet_printer(c: &Path, name: &str) -> (u16, Shared) {
    use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};
    let now: Shared = std::sync::Arc::new(std::sync::Mutex::new(("printing", "")));
    let seen = now.clone();
    let port = serve_printer(move |path, _| {
        let (state, message) = *seen.lock().unwrap();
        let result = match path {
            "/server/info" => serde_json::json!({"klippy_state": "ready"}),
            "/printer/print/pause" => serde_json::json!("ok"),
            "/printer/info" => serde_json::json!({"hostname": "fake", "state": "ready"}),
            p if p.starts_with("/printer/objects/query") => serde_json::json!({"status": {
                "webhooks": {"state": "ready"},
                "print_stats": {"state": state, "message": message, "filename": "lid.gcode"},
                "display_status": {"progress": 0.5}}}),
            _ => return (404, "{}".into()),
        };
        (200, serde_json::json!({ "result": result }).to_string())
    });
    let mut fleet = Fleet::default();
    fleet.put(FleetPrinter {
        name: name.into(),
        link: Link::Lan {
            ip: std::net::Ipv4Addr::LOCALHOST.into(),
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
    fleet.save(c).unwrap();
    (port, now)
}

/// The titles of the notices that `states` raise, one poll each.
fn poll_through(c: &Path, now: &Shared, states: &[(&'static str, &'static str)]) -> Vec<String> {
    let mut run = Run::default();
    let mut titles = Vec::new();
    for (i, state) in states.iter().enumerate() {
        *now.lock().unwrap() = *state;
        let did = beat(c, 7, NOW + i as u64 * pa::POLL_EVERY_MS, &mut run);
        titles.extend(did.print_notices.into_iter().map(|n| n.title));
    }
    titles
}

#[test]
fn a_printer_saved_only_in_print_lab_alerts_once_when_it_finishes() {
    let c = dir("fleet-finish");
    let (_, now) = fleet_printer(&c, "Finisher");
    let titles = poll_through(
        &c,
        &now,
        &[("printing", ""), ("complete", ""), ("complete", "")],
    );
    assert_eq!(titles, vec!["Finisher finished a print"]);
}

#[test]
fn a_print_lab_cancel_stays_quiet_and_a_failure_alerts() {
    let c = dir("fleet-cancel");
    let (_, now) = fleet_printer(&c, "Stopper");
    let titles = poll_through(
        &c,
        &now,
        &[
            ("printing", ""),
            ("cancelled", ""),
            ("printing", ""),
            ("error", "Move out of range"),
            ("printing", ""),
            ("paused", "Filament runout detected"),
        ],
    );
    assert_eq!(
        titles,
        vec!["Stopper print failed", "Stopper needs filament"]
    );
}

#[test]
fn a_printer_in_both_lists_alerts_once() {
    let c = dir("fleet-both");
    let (port, now) = fleet_printer(&c, "Twice");
    crate::pc_files::set_switch(&c, "printAlerts", true).unwrap();
    crate::pc_files::save_printer(&c, webcam_printer(format!("127.0.0.1:{port}"))).unwrap();
    let titles = poll_through(&c, &now, &[("printing", ""), ("complete", "")]);
    assert_eq!(titles, vec!["voron finished a print"]);
}

#[test]
fn print_lab_alerts_off_keeps_the_fleet_quiet() {
    let c = dir("fleet-off");
    let (_, now) = fleet_printer(&c, "Quiet");
    let mut settings = crate::settings::load(&c);
    settings.notify_print_lab = false;
    crate::settings::save(&c, &settings).unwrap();
    let states = [("printing", ""), ("complete", "")];
    assert_eq!(poll_through(&c, &now, &states), Vec::<String>::new());
    settings.notify_print_lab = true;
    crate::settings::save(&c, &settings).unwrap();
    assert_eq!(
        poll_through(&c, &now, &states),
        vec!["Quiet finished a print"]
    );
}

/// An OctoPrint server that wants `fake-key`.
fn keyed_octoprint() -> (String, Shared) {
    let now: Shared = std::sync::Arc::new(std::sync::Mutex::new(("Printing", "40.5")));
    let seen = now.clone();
    let port = serve_printer(move |path, key| {
        if !path.starts_with("/api/") {
            return (404, "{}".into());
        }
        if key != "fake-key" {
            return (403, r#"{"error":"You don't have the permission"}"#.into());
        }
        let (state, done) = *seen.lock().unwrap();
        let body = match path {
            "/api/version" => r#"{"api":"0.1","server":"1.11.0","text":"OctoPrint 1.11.0"}"#.into(),
            "/api/job" => format!(
                r#"{{"job":{{"file":{{"name":"cube.gcode"}}}},"progress":{{"completion":{done},"printTimeLeft":null}},"state":"{state}","error":null}}"#
            ),
            _ => return (404, "{}".into()),
        };
        (200, body)
    });
    (format!("127.0.0.1:{port}"), now)
}

#[test]
fn an_octoprint_that_wants_a_key_is_added_with_it_and_alerts() {
    let c = dir("octo-key");
    let (endpoint, now) = keyed_octoprint();
    assert_eq!(
        identify_printer(&endpoint, None).unwrap_err(),
        "That printer needs an API key."
    );
    assert_eq!(
        identify_printer(&endpoint, Some("wrong-key")).unwrap_err(),
        "That printer refused the API key. Check it and try again."
    );
    let saved = identify_printer(&endpoint, Some(" fake-key ")).unwrap();
    assert_eq!(saved.kind, PrinterKind::OctoPrint);
    assert_eq!(saved.api_key.as_deref(), Some("fake-key"));
    crate::pc_files::set_switch(&c, "printAlerts", true).unwrap();
    crate::pc_files::save_printer(&c, saved).unwrap();
    let titles = poll_through(&c, &now, &[("Printing", "40.5"), ("Operational", "100")]);
    assert_eq!(
        titles,
        vec![format!("OctoPrint @ {endpoint} finished a print")]
    );
}

#[test]
fn installed_apps_on_a_mac_are_found_in_its_applications_folders() {
    let home = dir("mac-home");
    let roots = unix_app_roots("macos", &home);
    assert_eq!(
        roots,
        vec![PathBuf::from("/Applications"), home.join("Applications")]
    );
    std::fs::create_dir_all(home.join("Applications/Inkwell.app/Contents")).unwrap();
    let d = dir("mac-downloads");
    std::fs::write(d.join("Inkwell-2.1-arm64.dmg"), b"x").unwrap();
    let found = scan_dir(&d, &roots[1..], nyx_core::now_ms() + 10 * 24 * 3_600_000);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].why, "Inkwell is already installed");
    assert_eq!(
        unix_app_roots("linux", &home)[0],
        PathBuf::from("/usr/share/applications")
    );
}

#[test]
fn a_pause_sent_from_the_app_stays_quiet_and_a_later_one_alerts() {
    use nyx_core::creality::{act, snapshot, Action, ActionPermit, Fleet, Pace, UserTap};
    let c = dir("fleet-own-pause");
    let (_, now) = fleet_printer(&c, "Pauser");
    let (_, target) = Fleet::load(&c).unwrap().known(&c).remove(0);
    let mut run = Run::default();
    let mut poll = |n: u64, state| {
        *now.lock().unwrap() = (state, "");
        beat(&c, 7, NOW + n * pa::POLL_EVERY_MS, &mut run)
            .print_notices
            .into_iter()
            .map(|n| n.title)
            .collect::<Vec<_>>()
    };
    assert!(poll(0, "printing").is_empty());
    let permit = ActionPermit::new(
        target.clone(),
        snapshot(&target).unwrap(),
        Action::Pause,
        UserTap::on_card(std::time::Instant::now()),
    )
    .unwrap();
    act(permit, Pace::default(), &|| false).unwrap();
    assert!(poll(1, "paused").is_empty());
    assert!(poll(2, "printing").is_empty());
    assert_eq!(poll(3, "paused"), vec!["Pauser print paused"]);
}

#[test]
fn an_octoprint_fault_in_print_lab_alerts_though_its_status_page_refuses() {
    use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};
    let c = dir("fleet-octo");
    let now: Shared = std::sync::Arc::new(std::sync::Mutex::new(("Printing", "")));
    let seen = now.clone();
    let port = serve_printer(move |path, _| {
        let (state, error) = *seen.lock().unwrap();
        let body = match path {
            "/api/version" => serde_json::json!({"text": "OctoPrint 1.11.0"}),
            "/api/printer?exclude=sd" if error.is_empty() => {
                serde_json::json!({"state": {"flags": {"printing": true}}})
            }
            "/api/printer?exclude=sd" => return (409, "{}".into()),
            "/api/job" => serde_json::json!({"state": state, "error": error,
                "job": {"file": {"name": "cube.gcode"}}, "progress": {"completion": 30.0}}),
            _ => return (404, "{}".into()),
        };
        (200, body.to_string())
    });
    let mut fleet = Fleet::default();
    fleet.put(FleetPrinter {
        name: "Octo".into(),
        link: Link::Lan {
            ip: std::net::Ipv4Addr::LOCALHOST.into(),
            ports: Ports {
                web: 1,
                moonraker: 1,
                stock: 1,
                halot: 1,
                octoprint: port,
            },
        },
        key: None,
    });
    fleet.save(&c).unwrap();
    let mut run = Run::default();
    beat(&c, 7, NOW, &mut run);
    *now.lock().unwrap() = ("Offline after error", "Thermal runaway");
    let notices = beat(&c, 7, NOW + pa::POLL_EVERY_MS, &mut run).print_notices;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].title, "Octo print failed");
    assert_eq!(notices[0].body, "30% · cube.gcode · Thermal runaway");
}
