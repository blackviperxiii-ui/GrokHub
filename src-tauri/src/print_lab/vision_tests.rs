use super::*;
use base64::Engine;
use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn save(dir: &Path, ip: &str) {
    let mut fleet = Fleet::load(dir).unwrap();
    fleet.put(FleetPrinter {
        name: "K2 Plus".into(),
        link: Link::Lan {
            ip: ip.parse().unwrap(),
            ports: Ports::default(),
        },
        key: None,
    });
    fleet.save(dir).unwrap();
}

#[test]
fn sessions_require_opt_in_and_end_when_stopped_or_printer_changes() {
    let dir = Dir(std::env::temp_dir().join(format!(
        "print-lab-vision-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    save(&dir.0, "127.0.0.1");
    assert_eq!(
        start(&dir.0, "K2 Plus", VisionConfig::default()).unwrap_err(),
        ENDED
    );

    let config = VisionConfig {
        enabled: true,
        ..VisionConfig::default()
    };
    let id = start(&dir.0, "K2 Plus", config.clone()).unwrap();
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let jpeg = base64::engine::general_purpose::STANDARD.encode(image.into_inner());
    let job = VisionJob {
        state: "printing".into(),
        file: Some("plate.gcode".into()),
        ..VisionJob::default()
    };
    let status = frame(&dir.0, &id, job.clone(), Some(jpeg.clone()), false).unwrap();
    assert_eq!(status.frames, 1);
    assert_eq!(status.alert, None);
    // Nothing is announced for a session with no alert, or one that ended.
    assert_eq!(alert_notice(&dir.0, &id), Ok(None));
    assert_eq!(alert_notice(&dir.0, "vision-0"), Err(ENDED.to_string()));

    let invalid = frame(&dir.0, &id, job.clone(), Some("AAAA".into()), false);
    assert_eq!(
        invalid.unwrap_err(),
        "The camera snapshot isn't a valid JPEG."
    );

    let other = dir.0.join("other");
    assert_eq!(
        frame(&other, &id, job.clone(), Some(jpeg.clone()), false).unwrap_err(),
        ENDED
    );

    save(&dir.0, "127.0.0.2");
    assert_eq!(
        frame(&dir.0, &id, job.clone(), Some(jpeg.clone()), false).unwrap_err(),
        "The saved printer changed. Turn the vision failure guard on again."
    );

    let id = start(&dir.0, "K2 Plus", config).unwrap();
    stop(&dir.0, &id);
    assert_eq!(
        frame(&dir.0, &id, job, Some(jpeg), false).unwrap_err(),
        ENDED
    );
}

#[test]
fn the_model_list_names_each_installed_vision_model_once() {
    let model = |name: &str, source, vision, blocked: Option<&str>| FoundModel {
        name: name.into(),
        path: PathBuf::from("/m").join(name),
        bytes: 1,
        source,
        sha256: None,
        blocked: blocked.map(str::to_string),
        vision,
    };
    let found = [
        model(
            "maker/Look-GGUF/Look-8B-Q4_K_M.gguf",
            Source::LmStudio,
            true,
            None,
        ),
        model("Look-8B-Q4_K_M.gguf", Source::Folder, true, None),
        model("eyes:8b", Source::Ollama, true, None),
        model("Big-VL-00001-of-00002.gguf", Source::Folder, true, None),
        model("Big-VL-00002-of-00002.gguf", Source::Folder, true, None),
        model("Text-7B.gguf", Source::Folder, false, None),
        model("Bad-VL.gguf", Source::Folder, true, Some("Blocked")),
        model("Look-8B-mmproj-F16.gguf", Source::Folder, true, None),
    ];
    assert_eq!(
        vision_names(&found),
        ["Big-VL", "eyes:8b", "Look-8B-Q4_K_M"]
    );
    assert_eq!(vision_names(&[]), Vec::<String>::new());
}

#[test]
fn vision_alert_classifies_spaghetti_detachment_and_layer_shift() {
    use nyx_core::print_alerts::vision::{VerdictKind, VisionVerdict};
    let alert_with = |reason: Option<&str>| VisionAlert {
        id: 1,
        file: Some("plate.gcode".into()),
        score: 0.9,
        verdict: reason.map(|r| VisionVerdict {
            verdict: VerdictKind::Failure,
            reason: r.into(),
        }),
        vlm_error: None,
    };
    assert_eq!(
        classify_vision_outcome(&alert_with(None)),
        Outcome::Spaghetti
    );
    assert_eq!(
        classify_vision_outcome(&alert_with(Some("Spaghetti tangled around the nozzle"))),
        Outcome::Spaghetti
    );
    assert_eq!(
        classify_vision_outcome(&alert_with(Some("Part detached from the bed and lifted"))),
        Outcome::Adhesion
    );
    assert_eq!(
        classify_vision_outcome(&alert_with(Some(
            "Visible layer shift partway up the print"
        ))),
        Outcome::LayerShift
    );
}

#[test]
fn vision_alert_tags_matching_ledger_job_and_handles_missing_job_safely() {
    use nyx_core::creality::{GramsFrom, JobEnd, PastJob, ToolUse};
    use nyx_core::print3d::profiles::ProfileRegistry;
    use nyx_core::print3d::session::{Selection, Session, SessionFilament, TuneRequest};
    use nyx_core::print_alerts::vision::WARMUP_FRAMES;
    use nyx_core::print_ledger::{
        self, Job, Ledger, RatingSource, Spool, Use, VisionIngest, LEDGER_FILE,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let dir = Dir(std::env::temp_dir().join(format!(
        "print-lab-vision-ingest-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    save(&dir.0, "127.0.0.1");

    // No matching job in ledger yet: Pending (retry later), never crashes.
    let early_alert = VisionAlert {
        id: 1,
        file: Some("plate.gcode".into()),
        score: 0.95,
        verdict: None,
        vlm_error: None,
    };
    assert_eq!(
        ingest_vision_alert(&dir.0, "K2 Plus", &early_alert),
        Ok(VisionIngest::Pending)
    );

    // Seed ledger with a running job and spool.
    let spool = Spool {
        id: "sp1".into(),
        name: "Test PLA".into(),
        material: "PLA".into(),
        color: "#ff0000".into(),
        grams: 500.0,
        printer: "K2 Plus".into(),
        since: 1,
        placed: 1,
        ..Spool::default()
    };
    let seeded = Ledger {
        spools: vec![spool],
        jobs: vec![Job {
            printer: "K2 Plus".into(),
            job: PastJob {
                key: "moonraker:1:100".into(),
                file: "plate.gcode".into(),
                name: "plate.gcode".into(),
                end: JobEnd::Running,
                cause: None,
                started: 100,
                ended: None,
                print_secs: None,
                uses: Vec::new(),
                file_kept: false,
                bytes: None,
            },
            spent: vec![Use {
                need: ToolUse {
                    tool: 0,
                    material: Some("PLA".into()),
                    color: Some("#ff0000".into()),
                    grams: Some(15.0),
                    from: GramsFrom::Slicer,
                },
                taken: None,
                by_hand: false,
            }],
            ran_ms: Some(100_000),
            over_ms: None,
            rating: None,
        }],
        ..Ledger::default()
    };
    std::fs::write(
        dir.0.join(LEDGER_FILE),
        serde_json::to_vec(&seeded).unwrap(),
    )
    .unwrap();

    // Start a minimal mock Obico server returning high failure score.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req = [0u8; 2048];
            let n = stream.read(&mut req).unwrap_or(0);
            let text = String::from_utf8_lossy(&req[..n]);
            if let Some(raw_img) = text
                .split("img=")
                .nth(1)
                .and_then(|s| s.split([' ', '&', '\r', '\n']).next())
            {
                let img_url = raw_img
                    .replace("%3A", ":")
                    .replace("%3a", ":")
                    .replace("%2F", "/")
                    .replace("%2f", "/");
                let _ = nyx_core::http::agent(nyx_core::http::Opts::default())
                    .get(&img_url)
                    .call();
            }
            let body = r#"{"detections":[["failure",0.95]]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let config = VisionConfig {
        enabled: true,
        obico_port: port,
        docker_bridge: false,
        vlm: None,
    };
    let id = start(&dir.0, "K2 Plus", config).unwrap();
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let jpeg = base64::engine::general_purpose::STANDARD.encode(image.into_inner());
    let job = VisionJob {
        state: "printing".into(),
        file: Some("plate.gcode".into()),
        ..VisionJob::default()
    };
    for _ in 0..(WARMUP_FRAMES + 2) {
        let _ = frame(&dir.0, &id, job.clone(), Some(jpeg.clone()), false).unwrap();
    }
    stop(&dir.0, &id);
    let _ = server.join();

    let after = print_ledger::load(&dir.0).unwrap();
    let rating = after.jobs[0].rating.expect("vision alert tagged the job");
    assert_eq!(rating.outcome, Outcome::Spaghetti);
    assert_eq!(rating.source, RatingSource::Vision);

    // Auto-Tune picks up the Vision Guard note on the next tune for that printer+filament.
    let registry = ProfileRegistry::bundled().unwrap();
    let mut session = Session::new(&registry, "Creality K2 Plus 0.4 nozzle");
    session
        .select(
            &registry,
            Selection {
                machine: "Creality K2 Plus 0.4 nozzle".into(),
                printer: Some("K2 Plus".into()),
                process: "0.20mm Standard @Creality K2 Plus 0.4 nozzle".into(),
                filaments: vec![SessionFilament {
                    name: "Hyper PLA @K2 Plus-all".into(),
                    ..SessionFilament::default()
                }],
                ..Selection::default()
            },
        )
        .unwrap();
    session.remember(&registry, &after);
    let reply = session.tune(&registry, TuneRequest::default()).unwrap();
    assert!(
        reply
            .learned
            .iter()
            .any(|n| n.contains("spaghetti") && n.contains("Vision Guard")),
        "{:?}",
        reply.learned
    );

    // Existing user rating is never overwritten by a later Vision Guard alert.
    let mut user_rated = after;
    user_rated.jobs[0].job.end = JobEnd::Finished;
    std::fs::write(
        dir.0.join(LEDGER_FILE),
        serde_json::to_vec(&user_rated).unwrap(),
    )
    .unwrap();
    print_ledger::rate(
        &dir.0,
        "K2 Plus",
        "moonraker:1:100",
        Some(Outcome::Warping),
        nyx_core::now_ms(),
    )
    .unwrap();
    // Finished + user-rated: no Running match, so Pending (not an overwrite).
    assert_eq!(
        ingest_vision_alert(&dir.0, "K2 Plus", &early_alert),
        Ok(VisionIngest::Pending)
    );
    assert_eq!(
        print_ledger::load(&dir.0).unwrap().jobs[0]
            .rating
            .unwrap()
            .outcome,
        Outcome::Warping
    );
}

#[test]
fn vision_frame_retries_pending_alert_until_active_job_is_in_ledger() {
    use nyx_core::creality::{GramsFrom, JobEnd, PastJob, ToolUse};
    use nyx_core::print_alerts::vision::WARMUP_FRAMES;
    use nyx_core::print_ledger::{self, Job, Ledger, RatingSource, Spool, Use, LEDGER_FILE};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let dir = Dir(std::env::temp_dir().join(format!(
        "print-lab-vision-retry-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    save(&dir.0, "127.0.0.1");

    // Ledger starts empty — alert must stay pending across frames.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req = [0u8; 2048];
            let n = stream.read(&mut req).unwrap_or(0);
            let text = String::from_utf8_lossy(&req[..n]);
            if let Some(raw_img) = text
                .split("img=")
                .nth(1)
                .and_then(|s| s.split([' ', '&', '\r', '\n']).next())
            {
                let img_url = raw_img
                    .replace("%3A", ":")
                    .replace("%3a", ":")
                    .replace("%2F", "/")
                    .replace("%2f", "/");
                let _ = nyx_core::http::agent(nyx_core::http::Opts::default())
                    .get(&img_url)
                    .call();
            }
            let body = r#"{"detections":[["failure",0.95]]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let config = VisionConfig {
        enabled: true,
        obico_port: port,
        docker_bridge: false,
        vlm: None,
    };
    let id = start(&dir.0, "K2 Plus", config).unwrap();
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let jpeg = base64::engine::general_purpose::STANDARD.encode(image.into_inner());
    let job = VisionJob {
        state: "printing".into(),
        file: Some("plate.gcode".into()),
        ..VisionJob::default()
    };
    for _ in 0..(WARMUP_FRAMES + 2) {
        let _ = frame(&dir.0, &id, job.clone(), Some(jpeg.clone()), false).unwrap();
    }
    assert!(
        print_ledger::load(&dir.0).is_err()
            || print_ledger::load(&dir.0)
                .unwrap()
                .jobs
                .iter()
                .all(|j| j.rating.is_none()),
        "alert must not be lost onto a missing/wrong job before sync"
    );

    // Sync the active job in; later frames retry the pending alert without
    // another Obico call (jpeg=None keeps status + runs ledger ingest).
    let spool = Spool {
        id: "sp1".into(),
        name: "Test PLA".into(),
        material: "PLA".into(),
        color: "#ff0000".into(),
        grams: 500.0,
        printer: "K2 Plus".into(),
        since: 1,
        placed: 1,
        ..Spool::default()
    };
    let seeded = Ledger {
        spools: vec![spool],
        jobs: vec![Job {
            printer: "K2 Plus".into(),
            job: PastJob {
                key: "moonraker:1:100".into(),
                file: "plate.gcode".into(),
                name: "plate.gcode".into(),
                end: JobEnd::Running,
                cause: None,
                started: 100,
                ended: None,
                print_secs: None,
                uses: Vec::new(),
                file_kept: false,
                bytes: None,
            },
            spent: vec![Use {
                need: ToolUse {
                    tool: 0,
                    material: Some("PLA".into()),
                    color: Some("#ff0000".into()),
                    grams: Some(15.0),
                    from: GramsFrom::Slicer,
                },
                taken: None,
                by_hand: false,
            }],
            ran_ms: Some(100_000),
            over_ms: None,
            rating: None,
        }],
        ..Ledger::default()
    };
    std::fs::write(
        dir.0.join(LEDGER_FILE),
        serde_json::to_vec(&seeded).unwrap(),
    )
    .unwrap();

    let status = frame(&dir.0, &id, job.clone(), None, false).unwrap();
    assert!(status.alert.is_some(), "alert stays visible while pending");
    stop(&dir.0, &id);
    let _ = server.join();

    let after = print_ledger::load(&dir.0).unwrap();
    let rating = after.jobs[0]
        .rating
        .expect("pending Vision Guard alert must tag once the active job syncs");
    assert_eq!(rating.outcome, Outcome::Spaghetti);
    assert_eq!(rating.source, RatingSource::Vision);
}
