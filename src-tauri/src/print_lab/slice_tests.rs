use std::fs;
#[cfg(target_os = "linux")]
use std::time::Instant;

#[cfg(target_os = "linux")]
use nyx_core::print3d::slicer;
use serde_json::{json, Value};

use super::*;

const K2: &str = "Creality K2 Plus 0.4 nozzle";
const PROCESS: &str = "0.20mm Standard @Creality K2 Plus 0.4 nozzle";
const HYPER: &str = "Hyper PLA @K2 Plus-all";

struct Lab(PathBuf);

impl Lab {
    /// A library with `part.stl`.
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "print-lab-slice-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        fs::create_dir_all(dir.join("print-lab")).unwrap();
        fs::write(
            dir.join("print-lab/part.stl"),
            "solid part\nendsolid part\n",
        )
        .unwrap();
        Self(dir)
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.0.join("print-lab"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

}

impl Drop for Lab {
    /// Leaves no run behind: other tests read the whole background list.
    fn drop(&mut self) {
        let job = lock(&JOB).take();
        if let Some(job) = job {
            bg_runs::cancel_run(job.id);
            while matches!(
                bg_runs::job_phase(job.id),
                Some(bg_runs::BgJobPhase::Running)
            ) {
                std::thread::sleep(Duration::from_millis(5));
            }
            bg_runs::clear_for_test();
        }
        let _ = fs::remove_dir_all(&self.0);
    }

}

fn request() -> Value {
    json!({
        "model": "part.stl",
        "machine": K2,
        "process": PROCESS,
        "filaments": [{"name": HYPER, "pressureAdvance": null}],
        "purpose": "standard",
        "supports": true,
        "brim": false,
        "install": false,
    })

}

fn begin(lab: &Lab, request: Value) -> Result<SliceView, String> {
    start(
        lab.0.clone(),
        serde_json::from_value(request).unwrap(),
        Box::new(|_| {}),
    )

}

#[test]
fn the_picker_says_why_an_older_creality_print_cant_slice() {
    let lab = Lab::new("old-creality");
    let program = lab.0.join("CrealityPrint");
    fs::write(&program, b"\0Creality_Print V7.2.1.5476\0").unwrap();
    let host = Host::current().unwrap();
    let path = program.to_str().unwrap();
    engines::set_custom_path(&lab.0, &host, EngineId::CrealityPrint, path).unwrap();
    engines::set_default(&lab.0, EngineId::CrealityPrint).unwrap();
    let found = catalog(&lab.0).unwrap();
    assert!(found.slicer_installed);
    assert_eq!(
        found.slicer_problem.as_deref(),
        Some("Creality Print 7.2.1.5476 can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. Install Creality Print 8.0.0 or choose OrcaSlicer under Slicer engines in Settings.")
    );
    fs::write(&program, b"\0Creality_Print V7.3.0.6149\0\0").unwrap();
    assert_eq!(catalog(&lab.0).unwrap().slicer_problem, None);

}

#[test]
fn the_picker_lists_every_bundled_printer_and_starts_on_the_k2_plus() {
    let lab = Lab::new("catalog");
    let found = catalog(&lab.0).unwrap();
    assert_eq!(found.default_machine, "Creality K2 Plus 0.4 nozzle");
    assert_eq!(found.slicer, "Creality Print");
    assert_eq!(found.printers.len(), 57);
    let machines: usize = found.printers.iter().map(|p| p.machines.len()).sum();
    assert_eq!(machines, 120);

    let k2 = options(&lab.0, K2).unwrap();
    assert_eq!(k2.process.as_deref(), Some(PROCESS));
    assert_eq!(k2.filament.as_deref(), Some(HYPER));
    let brim = |name: &str| k2.filaments.iter().find(|f| f.name == name).unwrap().brim;
    assert!(!brim(HYPER));
    assert!(brim("Hyper ABS @K2 Plus-all"));

    let bare = options(&lab.0, "Creality Ender-5 Max 0.8 nozzle").unwrap();
    assert!(bare.filaments.is_empty());
    assert_eq!(bare.filament, None);
    assert!(k2.has_cfs);
    assert_eq!(k2.volume.unwrap().size, [350.0; 3]);
    assert!(options(&lab.0, "no such printer").is_err());

}

#[test]
fn the_page_reads_whether_a_printer_has_a_cfs() {
    let lab = Lab::new("has-cfs");
    let sent = |machine| serde_json::to_value(options(&lab.0, machine).unwrap()).unwrap();
    assert_eq!(sent(K2)["hasCfs"], json!(true));
    assert_eq!(
        sent("Creality Ender-3 V2 0.4 nozzle")["hasCfs"],
        json!(false)
    );
}

/// Save "Shop printer", a Moonraker printer whose `/info` reports `code`.
fn save_printer(lab: &Lab, code: &'static str) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            let mut header = String::new();
            while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                header.clear();
            }
            let body = match line.split(' ').nth(1).unwrap_or("") {
                "/info" => json!({"model": code, "mac": "AA:BB:CC:00:11:22"}),
                "/server/info" => json!({"result": {"klippy_state": "ready"}}),
                path if path.starts_with("/printer/objects/query") => json!({"result": {
                    "status": {"webhooks": {"state": "ready"},
                        "print_stats": {"state": "standby", "filename": ""}}}}),
                _ => {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
            }
            .to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let mut fleet = nyx_core::creality::Fleet::default();
    fleet.put(
        serde_json::from_value(json!({"name": "Shop printer", "link": {"lan": {
            "ip": "127.0.0.1",
            "ports": {"web": port, "moonraker": port, "stock": 1, "halot": 1, "octoprint": 1},
        }}}))
        .unwrap(),
    );
    fleet.save(&lab.0).unwrap();
}

#[test]
fn the_code_a_printer_reports_shows_as_its_catalog_model() {
    let lab = Lab::new("model-code");
    save_printer(&lab, "F012");
    let view = crate::print_lab::telemetry_view(&lab.0, "Shop printer").unwrap();
    assert_eq!(view.model.as_deref(), Some("Creality K2 Pro"));
    assert_eq!(
        catalog(&lab.0).unwrap().default_machine,
        "Creality K2 Pro 0.4 nozzle"
    );

    let lab = Lab::new("model-unknown");
    save_printer(&lab, "F999");
    let view = crate::print_lab::telemetry_view(&lab.0, "Shop printer").unwrap();
    assert_eq!(view.model.as_deref(), Some("F999"));
}

#[test]
fn the_first_catalog_asks_a_saved_printer_for_its_model() {
    let lab = Lab::new("model-first");
    save_printer(&lab, "F012");
    assert_eq!(
        opening_catalog(&lab.0).unwrap().default_machine,
        "Creality K2 Pro 0.4 nozzle"
    );
}

#[test]
fn a_slice_that_cannot_run_is_refused_before_it_starts() {
    let lab = Lab::new("refused");
    let refuse = |change: &dyn Fn(&mut Value), why: &str| {
        let mut asked = request();
        change(&mut asked);
        let error = begin(&lab, asked).unwrap_err();
        assert!(error.contains(why), "{error}");
    };
    // This computer may have its own Creality Print (the default engine).
    if !installed(&lab.0, EngineId::CrealityPrint) {
        refuse(&|_| {}, "Download Creality Print to slice this model.");
    }
    refuse(
        &|r| r["model"] = json!("gone.stl"),
        "isn't in the Print Lab",
    );
    refuse(&|r| r["filaments"] = json!([]), "Pick 1 to 16 filaments");
    let install = |r: &mut Value| r["install"] = json!(true);
    refuse(
        &|r| {
            install(r);
            r["process"] = json!("no such process");
        },
        "compatible process",
    );
    refuse(
        &|r| {
            install(r);
            r["filaments"][0]["pressureAdvance"] = json!(9);
        },
        "Pressure advance",
    );
    let at = json!([1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
    refuse(
        &|r| r["layout"] = json!([{"model": "gone.stl", "matrix": at}]),
        "isn't in the Print Lab",
    );
    refuse(
        &|r| r["layout"] = json!([{"model": "part.stl", "matrix": at, "filament": 2}]),
        "Pick a filament for part.stl.",
    );
    refuse(
        &|r| r["layout"] = json!([{"model": "part.stl", "matrix": vec![0; 12]}]),
        "transform",
    );
    refuse(&|r| r["slots"] = json!(["A1", "A2"]), "one short slot name");
    refuse(
        &|r| {
            install(r);
            r["overrides"] = json!({"infill": 150});
        },
        "Infill must be from 0 to 100.",
    );
    refuse(
        &|r| {
            install(r);
            r["filaments"][0]["name"] = json!("Generic TPU @K2 Plus-all");
            r["slots"] = json!(["A1"]);
        },
        "TPU is mapped to CFS slot A1.",
    );
    refuse(
        &|r| {
            install(r);
            r["filaments"][0]["name"] = json!("Generic TPU @K2 Plus-all");
            r["slots"] = json!(["Extruder 1"]);
        },
        "TPU is mapped to CFS slot A1.",
    );
    refuse(
        &|r| {
            install(r);
            r["slots"] = json!(["A1"]);
            r["loaded"] = json!(["PETG"]);
        },
        "Filament 1 is set up for PLA, and slot A1 holds PETG.",
    );
    refuse(
        &|r| {
            install(r);
            r["overrides"] = json!({"chamberTemp": 50});
        },
        "A 50 °C chamber is too warm for PLA.",
    );
    assert!(status().is_none());
    assert_eq!(lab.files(), ["part.stl"]);

}

/// Stands in for the CLI: reports progress on the pipe, then waits for a
/// `go` file before it writes the sliced 3MF.
#[cfg(target_os = "linux")]
fn install_fake_slicer(lab: &Lab) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = r##"#!/usr/bin/env python3
import json, os, sys, time, zipfile
args = sys.argv[1:]
value = lambda flag: args[args.index(flag) + 1]
here = os.path.dirname(os.path.abspath(__file__))
if os.path.exists(os.path.join(here, "keep")):
    with zipfile.ZipFile(args[-1]) as job:
        for name in ("3D/3dmodel.model", "Metadata/model_settings.config", "Metadata/project_settings.config"):
            with open(os.path.join(here, os.path.basename(name)), "wb") as kept:
                kept.write(job.read(name))
with open(value("--pipe"), "w") as pipe:
    pipe.write('{"message":"Generating walls","plate_percent":15,"total_percent":16}\n')
    pipe.flush()
    while not os.path.exists(os.path.join(here, "go")):
        time.sleep(0.01)
if os.path.exists(os.path.join(here, "fail")):
    sys.stderr.write("no object fits the plate")
    sys.exit(1)
with zipfile.ZipFile(os.path.join(value("--outputdir"), value("--export-3mf")), "w") as z:
    z.writestr("3D/3dmodel.model", '<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>')
    z.writestr("Metadata/plate_1.gcode", "; total layer number: 120\nT0\nT1\n; filament_type = PLA;PLA\n; total filament cost = 0.84\n")
    z.writestr("Metadata/slice_info.config", '<config><plate><metadata key="index" value="1"/><metadata key="prediction" value="2036"/><metadata key="weight" value="33.50"/><filament id="1" type="PLA" color="#F2754E" used_m="10.39" used_g="31.00"/><filament id="2" type="PLA" color="#000000" used_m="0.84" used_g="2.50"/></plate></config>')
"##;
    let binary = slicer::cli_path(&lab.0);
    let dir = binary.parent().unwrap().to_path_buf();
    fs::create_dir_all(&dir).unwrap();
    fs::write(&binary, script).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        slicer::ORCA_SLICER.dir(&lab.0).join("version.txt"),
        slicer::ORCA_VERSION,
    )
    .unwrap();
    engines::set_default(&lab.0, EngineId::OrcaSlicer).unwrap();
    dir

}

/// Waits for the newest slice to reach a state `want` accepts.
#[cfg(target_os = "linux")]
fn wait_for(want: impl Fn(&SliceState) -> bool) -> SliceView {
    let begun = Instant::now();
    loop {
        let now = status().unwrap();
        if want(&now.state) {
            return now;
        }
        assert!(begun.elapsed() < Duration::from_secs(20), "{now:?}");
        std::thread::sleep(Duration::from_millis(5));
    }

}

#[cfg(target_os = "linux")]
fn walls() -> SliceState {
    SliceState::Running {
        percent: Some(16),
        message: "Generating walls".into(),
    }

}

#[cfg(target_os = "linux")]
#[test]
fn a_slice_shows_progress_then_time_and_grams_per_filament() {
    let lab = Lab::new("done");
    let slicer_dir = install_fake_slicer(&lab);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let heard = seen.clone();
    let mut asked = request();
    asked["filaments"] = json!([
        {"name": HYPER, "pressureAdvance": null},
        {"name": "Generic PLA @K2 Plus-all", "pressureAdvance": null},
        // Picked, but nothing in the sliced file uses it.
        {"name": "Generic TPU @K2 Plus-all", "pressureAdvance": 0.05},
    ]);
    let observer = move |job: &SliceView| lock(&heard).push(job.clone());
    let asked = serde_json::from_value(asked).unwrap();
    let begun = start(lab.0.clone(), asked, Box::new(observer)).unwrap();
    assert!(matches!(begun.state, SliceState::Running { .. }));
    wait_for(|s| *s == walls());
    let busy = begin(&lab, request()).unwrap_err();
    assert!(busy.contains("Another model is slicing"), "{busy}");

    fs::write(slicer_dir.join("go"), "").unwrap();
    let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    assert_eq!(
        serde_json::to_value(&done).unwrap(),
        json!({
            "id": begun.id,
            "model": "part.stl",
            "state": "done",
            "slicer": "OrcaSlicer",
            "saved": "part-sliced.gcode.3mf",
            "path": lab.0.join("print-lab/part-sliced.gcode.3mf"),
            "predictionS": 2036.0,
            "layers": [120],
            "totalGrams": 33.5,
            "cost": 0.84,
            "filaments": [
                {"number": 1, "name": HYPER, "material": "PLA", "color": "#F2754E", "grams": 31.0, "lengthM": 10.39},
                {"number": 2, "name": "Generic PLA @K2 Plus-all", "material": "PLA", "color": "#000000", "grams": 2.5, "lengthM": 0.84},
            ],
            "calibration": true,
        })
    );
    assert_eq!(lab.files(), ["part-sliced.gcode.3mf", "part.stl"]);
    let settle = Instant::now();
    while lock(&seen).last() != Some(&done) {
        assert!(settle.elapsed() < Duration::from_secs(20), "{seen:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(lock(&seen).iter().any(|job| job.state == walls()));

    // A measured pressure advance turns calibration off.
    let mut measured = request();
    measured["filaments"][0]["pressureAdvance"] = json!(0.036);
    begin(&lab, measured).unwrap();
    let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    assert!(
        matches!(
            done.state,
            SliceState::Done {
                calibration: false,
                ..
            }
        ),
        "{done:?}"
    );

    // A printer of another family goes the same way, and so does calibration
    // that was turned off by hand.
    let mut ender = request();
    ender["machine"] = json!("Creality Ender-3 V2 0.4 nozzle");
    let options = options(&lab.0, "Creality Ender-3 V2 0.4 nozzle").unwrap();
    ender["process"] = json!(options.process);
    ender["filaments"][0]["name"] = json!(options.filament);
    ender["overrides"] = json!({"walls": 5, "calibration": false});
    begin(&lab, ender).unwrap();
    let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    assert!(
        matches!(
            done.state,
            SliceState::Done {
                calibration: false,
                ..
            }
        ),
        "{done:?}"
    );

}

#[cfg(target_os = "linux")]
#[test]
fn orcaslicer_cannot_be_removed_while_it_slices() {
    use nyx_core::print3d::engines::{detect::Host, install, EngineId};
    let lab = Lab::new("in-use");
    let slicer_dir = install_fake_slicer(&lab);
    let host = Host::current().unwrap();
    let remove = || install::remove(&lab.0, &host, EngineId::OrcaSlicer);
    begin(&lab, request()).unwrap();
    wait_for(|s| *s == walls());
    assert_eq!(
        remove().unwrap_err(),
        "OrcaSlicer is slicing a model. Let it finish, then try again."
    );
    fs::write(slicer_dir.join("go"), "").unwrap();
    let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    assert!(matches!(done.state, SliceState::Done { .. }), "{done:?}");
    remove().unwrap();
    assert!(!slicer::installed(&lab.0));

}

#[test]
fn an_install_shows_its_download_percent() {
    let step = |done, total| install_step(&Step::Downloading { done, total }, "Creality Print");
    let text = "Creality Print is installing…".to_string();
    assert_eq!(step(50, Some(200)), (Some(25), text.clone()));
    assert_eq!(step(50, None), (None, text));
    assert_eq!(
        install_step(&Step::Unpacking, "Creality Print"),
        (None, "Creality Print is installing…".into())
    );

}

#[cfg(target_os = "linux")]
#[test]
fn stop_ends_the_slicer_and_saves_nothing_and_a_failure_says_why() {
    let lab = Lab::new("stop");
    let slicer_dir = install_fake_slicer(&lab);
    let begun = begin(&lab, request()).unwrap();
    wait_for(|s| *s == walls());
    assert!(bg_runs::cancel_run(begun.id));
    let stopped = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    assert_eq!(stopped.state, SliceState::Stopped);
    assert_eq!(lab.files(), ["part.stl"]);

    fs::write(slicer_dir.join("go"), "").unwrap();
    fs::write(slicer_dir.join("fail"), "").unwrap();
    begin(&lab, request()).unwrap();
    let failed = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    assert_eq!(
        failed.state,
        SliceState::Failed {
            error: "OrcaSlicer failed: no object fits the plate".into(),
            details: Some("no object fits the plate".into()),
        }
    );
    assert_eq!(lab.files(), ["part.stl"]);

}

#[cfg(target_os = "linux")]
#[test]
fn a_plate_layout_reaches_the_slicer_with_its_slots_and_overrides() {
    let lab = Lab::new("layout");
    fs::write(
        lab.0.join("print-lab/part.stl"),
        "solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 10\nendloop\nendfacet\nendsolid part\n",
    )
    .unwrap();
    let slicer_dir = install_fake_slicer(&lab);
    fs::write(slicer_dir.join("keep"), "").unwrap();
    fs::write(slicer_dir.join("go"), "").unwrap();
    let mut asked = request();
    asked["filaments"] = json!([
        {"name": HYPER, "pressureAdvance": null},
        {"name": HYPER, "pressureAdvance": null},
    ]);
    asked["layout"] = json!([
        {"model": "part.stl", "matrix": [1, 0, 0, 0, 1, 0, 0, 0, 1, 50, 60, 0], "filament": 1},
        {"model": "part.stl", "matrix": [2, 0, 0, 0, 2, 0, 0, 0, 2, 100, 60, 0], "filament": 2},
    ]);
    asked["overrides"] = json!({"walls": 4});
    asked["slots"] = json!(["A3", "A1"]);
    asked["keepSlots"] = json!(true);
    asked["skipCalibration"] = json!(true);
    begin(&lab, asked).unwrap();
    let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    let SliceState::Done {
        filaments,
        calibration,
        keep_slots,
        ..
    } = done.state
    else {
        panic!("{done:?}");
    };
    assert!(!calibration);
    assert!(keep_slots);
    let slots: Vec<_> = filaments.iter().map(|f| f.slot.as_deref()).collect();
    assert_eq!(slots, [Some("A3"), Some("A1")]);
    let kept = |name: &str| fs::read_to_string(slicer_dir.join(name)).unwrap();
    let model = kept("3dmodel.model");
    assert!(model.contains(r#"x="120""#), "{model}");
    assert!(kept("model_settings.config").contains(r#"key="extruder" value="2""#));
    let settings: Value = serde_json::from_str(&kept("project_settings.config")).unwrap();
    assert_eq!(settings["wall_loops"], "4");

}

#[cfg(target_os = "linux")]
#[test]
fn final_pre_slice_gate_refuses_unsafe_override_and_links_review_id_on_success() {
    use nyx_core::print_ledger::{self, AiReviewDecision, ConfidenceLevel};

    let lab = Lab::new("review-link");
    fs::write(
        lab.0.join("print-lab/part.stl"),
        "solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 10\nendloop\nendfacet\nendsolid part\n",
    )
    .unwrap();
    let slicer_dir = install_fake_slicer(&lab);
    fs::write(slicer_dir.join("go"), "").unwrap();

    // Unsafe PLA nozzle temperature must be refused by the final pre-slice gate.
    let mut unsafe_req = request();
    unsafe_req["overrides"] = json!({"nozzleTemp": 300});
    assert!(begin(&lab, unsafe_req).is_err());

    // Record an accepted AI review decision, then slice with its reviewId.
    print_ledger::record_ai_review_decisions(
        &lab.0,
        &[AiReviewDecision {
            review_id: "rev-slice-1".into(),
            printer: "Creality K2 Plus 0.4 nozzle".into(),
            filament_preset: HYPER.into(),
            material: "PLA".into(),
            spool: None,
            setting: nyx_core::print3d::profiles::SettingKey::Walls,
            from: Some(2.0.into()),
            to: 4.0.into(),
            accepted: true,
            confidence: ConfidenceLevel::High,
            model_source: "local".into(),
            intent: Some("strong".into()),
            at_ms: 1_000,
            sliced_job_id: None,
        }],
    )
    .unwrap();

    let mut asked = request();
    asked["overrides"] = json!({"walls": 4});
    asked["reviewId"] = json!("rev-slice-1");
    begin(&lab, asked).unwrap();
    let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
    let SliceState::Done { saved, .. } = done.state else {
        panic!("{done:?}");
    };
    let ledger = print_ledger::load(&lab.0).unwrap();
    assert_eq!(ledger.ai_reviews.len(), 1);
    assert_eq!(
        ledger.ai_reviews[0].sliced_job_id.as_deref(),
        Some(saved.as_str())
    );

}

#[test]
fn pre_slice_safety_check_uses_cached_session_analysis_to_block_oversized_model() {
    let lab = Lab::new("cached-too-big");
    let stl = "\
solid huge
  facet normal 0 0 -1
    outer loop
      vertex 0 0 0
      vertex 0 400 0
      vertex 400 0 0
    endloop
  endfacet
  facet normal 0 -1 0
    outer loop
      vertex 0 0 0
      vertex 400 0 0
      vertex 0 0 400
    endloop
  endfacet
  facet normal -1 0 0
    outer loop
      vertex 0 0 0
      vertex 0 0 400
      vertex 0 400 0
    endloop
  endfacet
  facet normal 1 1 1
    outer loop
      vertex 400 0 0
      vertex 0 400 0
      vertex 0 0 400
    endloop
  endfacet
endsolid huge
";
    fs::write(lab.0.join("print-lab/part.stl"), stl).unwrap();
    session::with(&lab.0, |s, r| {
        let mut next = s.selection().clone();
        next.machine = K2.into();
        next.process = PROCESS.into();
        next.model = Some("part.stl".into());
        next.filaments = vec![session::SessionFilament {
            name: HYPER.into(),
            ..session::SessionFilament::default()
        }];
        s.select(r, next)
    })
    .unwrap();
    let state = session::measure(&lab.0, &|name| library::library_path(&lab.0, name)).unwrap();
    assert!(
        state.analysis.as_ref().is_some_and(|a| a.fits_bed == Some(false)),
        "expected cached analysis to mark oversized model as not fitting bed: {:?}",
        state.analysis
    );

    let mut asked = request();
    asked["install"] = json!(true);
    let err = begin(&lab, asked).unwrap_err();
    assert!(
        err.contains("cannot fit even rotated") && err.contains("400"),
        "expected blocking TooBig error, got: {err}"
    );

}

#[test]
fn slice_start_without_quality_speed_cap_defaults_false() {
    let parsed: SliceStart = serde_json::from_value(request()).unwrap();
    assert!(!parsed.quality_speed_cap);

    let mut capped = request();
    capped["qualitySpeedCap"] = json!(true);
    let parsed_capped: SliceStart = serde_json::from_value(capped).unwrap();
    assert!(parsed_capped.quality_speed_cap);
}

#[cfg(target_os = "linux")]
#[test]
fn quality_speed_cap_caps_fast_printers_keeps_slow_printers_and_honors_user_overrides() {
    let lab = Lab::new("quality-cap");
    fs::write(
        lab.0.join("print-lab/part.stl"),
        "solid part\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 10\nendloop\nendfacet\nendsolid part\n",
    )
    .unwrap();
    let slicer_dir = install_fake_slicer(&lab);
    fs::write(slicer_dir.join("keep"), "").unwrap();
    fs::write(slicer_dir.join("go"), "").unwrap();

    let slice_speed = |mut asked: Value| -> String {
        asked["layout"] = json!([
            {
                "model": "part.stl",
                "matrix": [1, 0, 0, 0, 1, 0, 0, 0, 1, 50, 60, 0],
                "filament": 1
            }
        ]);
        begin(&lab, asked).unwrap();
        let done = wait_for(|s| !matches!(s, SliceState::Running { .. }));
        assert!(matches!(done.state, SliceState::Done { .. }), "{done:?}");
        let settings: Value = serde_json::from_str(
            &fs::read_to_string(slicer_dir.join("project_settings.config")).unwrap(),
        )
        .unwrap();
        settings["outer_wall_speed"].as_str().unwrap().to_string()
    };

    // AC-1 & AC-3: Ender-3 V2 (25 mm/s) stays at 25 with qualitySpeedCap under standard & functional.
    let ender_machine = "Creality Ender-3 V2 0.4 nozzle";
    let ender_opts = options(&lab.0, ender_machine).unwrap();
    for purpose in ["standard", "functional"] {
        let mut ender = request();
        ender["machine"] = json!(ender_machine);
        ender["process"] = json!(ender_opts.process);
        ender["filaments"][0]["name"] = json!(ender_opts.filament);
        ender["purpose"] = json!(purpose);
        ender["qualitySpeedCap"] = json!(true);
        assert_eq!(slice_speed(ender), "25", "{purpose}");
    }

    // AC-3: Explicit user override of 80 on Ender-3 V2 is applied verbatim.
    let mut ender_override = request();
    ender_override["machine"] = json!(ender_machine);
    ender_override["process"] = json!(ender_opts.process);
    ender_override["filaments"][0]["name"] = json!(ender_opts.filament);
    ender_override["qualitySpeedCap"] = json!(true);
    ender_override["overrides"] = json!({"outerWallSpeed": 80});
    assert_eq!(slice_speed(ender_override), "80");

    // AC-2: K2 Plus (200 mm/s) drops to 80 with qualitySpeedCap under standard.
    let mut fast_capped = request();
    fast_capped["qualitySpeedCap"] = json!(true);
    assert_eq!(slice_speed(fast_capped), "80");

    // AC-3: Explicit user override of 150 on K2 Plus is applied verbatim despite cap.
    let mut fast_override = request();
    fast_override["qualitySpeedCap"] = json!(true);
    fast_override["overrides"] = json!({"outerWallSpeed": 150});
    assert_eq!(slice_speed(fast_override), "150");

    // AC-8: Omitted qualitySpeedCap leaves K2 Plus standard at 200.
    assert_eq!(slice_speed(request()), "200");
}
