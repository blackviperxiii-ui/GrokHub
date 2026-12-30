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

fn alert(reason: Option<&str>) -> VisionAlert {
    VisionAlert {
        id: 1,
        file: Some("plate.gcode".into()),
        score: 0.9,
        verdict: reason.map(|reason| nyx_core::print_alerts::vision::VisionVerdict {
            verdict: VerdictKind::Failure,
            reason: reason.into(),
        }),
        vlm_error: None,
    }
}

#[test]
fn an_alert_is_filed_as_what_the_vision_model_says_it_shows() {
    // The detector alone looks for loose strands.
    assert_eq!(seen(&alert(None)), Outcome::Spaghetti);
    for (reason, outcome) in [
        (
            "Loose strands of filament are piling up around the nozzle.",
            Outcome::Spaghetti,
        ),
        (
            "Spaghetti near the nozzle, no layer shift.",
            Outcome::Spaghetti,
        ),
        (
            "The part hasn't detached, but strands hang off it.",
            Outcome::Spaghetti,
        ),
        (
            "The print detached from the bed and is being dragged.",
            Outcome::Adhesion,
        ),
        (
            "One corner lifted and the part came loose.",
            Outcome::Adhesion,
        ),
        (
            "The upper layers are shifted sideways from the base.",
            Outcome::LayerShift,
        ),
        (
            "A clear layer shift halfway up the part.",
            Outcome::LayerShift,
        ),
    ] {
        assert_eq!(seen(&alert(Some(reason))), outcome, "{reason}");
    }
    // A reason the model gave for calling it clear decides nothing.
    let mut clear = alert(Some("No layer shift."));
    clear.verdict.as_mut().unwrap().verdict = VerdictKind::Clear;
    assert_eq!(seen(&clear), Outcome::Spaghetti);
}

/// A saved ledger with one print on K2 Plus that ended as `end`.
fn ledger_with(dir: &Path, end: &str) {
    let job = serde_json::json!({
        "printer": "K2 Plus", "key": "moonraker:4:100", "file": "plate.gcode",
        "name": "plate.gcode", "end": end, "cause": null, "started": 100, "ended": null,
        "printSecs": null, "fileKept": true, "bytes": null,
        "spent": [{"tool": 0, "material": "PLA", "color": "#ff0000", "grams": null, "from": "slicer"}],
    });
    let text = serde_json::json!({"jobs": [job]}).to_string();
    std::fs::write(dir.join(print_ledger::LEDGER_FILE), text).unwrap();
}

#[test]
fn what_the_guard_saw_lands_on_the_running_print_once_the_ledger_knows_it() {
    use super::super::ledger::detected;
    use nyx_core::print_ledger::{Rating, RatingSource};

    let dir = Dir(std::env::temp_dir().join(format!(
        "print-lab-vision-ledger-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join(print_ledger::LEDGER_FILE);
    let outcome = seen(&alert(Some("The print detached from the bed.")));
    let tag = |read: &dyn Fn() -> Result<(), String>| {
        detected(&dir.0, "K2 Plus", Some("plate.gcode"), outcome, read)
    };

    // The ledger has no such print, and the printer can't be read: nothing
    // is saved and nothing breaks.
    assert!(!tag(&|| Err("The printer didn't answer.".into())));
    assert!(!file.exists());
    // Read, the printer lists no running print either.
    assert!(!tag(&|| Ok(())));
    assert!(!file.exists());
    // A damaged ledger is left as it is.
    std::fs::write(&file, "not json").unwrap();
    assert!(!tag(&|| Ok(())));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
    std::fs::remove_file(&file).unwrap();

    // Reading the printer brings the print in, and it takes the tag.
    assert!(tag(&|| {
        ledger_with(&dir.0, "running");
        Ok(())
    }));
    let rating = || print_ledger::load(&dir.0).unwrap().jobs[0].rating;
    let saved = rating().unwrap();
    assert_eq!(
        Rating { at_ms: 0, ..saved },
        Rating {
            outcome: Outcome::Adhesion,
            at_ms: 0,
            source: RatingSource::Vision,
        }
    );
    // Already there, it doesn't need the printer.
    assert!(tag(&|| panic!("the printer was read again")));
    assert_eq!(rating(), Some(saved));

    // A print that already ended isn't the one on camera.
    ledger_with(&dir.0, "finished");
    assert!(!tag(&|| Ok(())));
    assert_eq!(rating(), None);
}

#[test]
fn a_session_files_each_alert_once_on_the_print_it_watches() {
    use nyx_core::print_ledger::{Rating, RatingSource};

    let dir = Dir(std::env::temp_dir().join(format!(
        "print-lab-vision-note-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    save(&dir.0, "127.0.0.1");
    ledger_with(&dir.0, "running");
    let config = VisionConfig {
        enabled: true,
        ..VisionConfig::default()
    };
    let id = start(&dir.0, "K2 Plus", config).unwrap();
    let watching = session(&dir.0, &id).unwrap();
    let rating = || print_ledger::load(&dir.0).unwrap().jobs[0].rating;
    let by_vision = |outcome| Rating {
        outcome,
        at_ms: 0,
        source: RatingSource::Vision,
    };

    let first = alert(Some("A clear layer shift halfway up the part."));
    assert!(note(&watching, &first).unwrap().join().unwrap());
    let saved = rating().map(|r| Rating { at_ms: 0, ..r });
    assert_eq!(saved, Some(by_vision(Outcome::LayerShift)));

    // The person cleared it. The same alert, still on screen, doesn't put it back.
    print_ledger::rate(&dir.0, "K2 Plus", "moonraker:4:100", None, 5).unwrap();
    assert!(note(&watching, &first).is_none());
    assert_eq!(rating(), None);

    // A new alert is a new answer to give.
    let next = VisionAlert {
        id: 2,
        ..alert(None)
    };
    assert!(note(&watching, &next).unwrap().join().unwrap());
    let saved = rating().map(|r| Rating { at_ms: 0, ..r });
    assert_eq!(saved, Some(by_vision(Outcome::Spaghetti)));
    stop(&dir.0, &id);
}
