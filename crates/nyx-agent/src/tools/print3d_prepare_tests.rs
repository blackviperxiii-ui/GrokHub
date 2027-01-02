use std::cell::RefCell;
use std::io::{BufRead, Write};

#[cfg(unix)]
use nyx_core::print3d::slicer;

use super::*;
use crate::gate::{self, Decision, Gate, PermMode};
use crate::perm::ConfigGuard;

const WORKER_ENV: &str = "NYX_PREPARE_TEST_WORKER";
const ORIGINAL: &str = "solid original\nendsolid original\n";
static NEXT_LAB: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static EVENTS: RefCell<Vec<OutputWritten>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn record(event: &OutputWritten) {
    EVENTS.with(|events| events.borrow_mut().push(event.clone()));
}

fn events() -> Vec<OutputWritten> {
    EVENTS.with(|events| events.borrow().clone())
}

/// A mesh worker in a child copy of this test binary, on every platform.
#[test]
fn prepare_worker_child() {
    let Ok(dir) = std::env::var(WORKER_ENV) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let mut out = std::io::stdout();
    let mut send = |msg: Value| {
        writeln!(out, "{msg}").unwrap();
        out.flush().unwrap();
    };
    // The test harness left its own line open.
    send(json!("a fake mesh worker"));
    send(json!({"jsonrpc": "2.0", "method": "ready", "params": {"version": "test"}}));
    for line in std::io::stdin().lock().lines() {
        let ask: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let params = &ask["params"];
        let method = ask["method"].as_str().unwrap();
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("worker-log.jsonl"))
            .unwrap();
        writeln!(log, "{ask}").unwrap();
        let extents = [300.0, 20.0, 10.0];
        let fits = (0..3).all(|i| {
            params["build_volume_mm"][i]
                .as_f64()
                .is_some_and(|limit| extents[i] <= limit)
        });
        let mut metrics = json!({
            "vertex_count": 8,
            "face_count": 12,
            "is_watertight": false,
            "is_winding_consistent": true,
            "euler_number": 2,
            "volume_mm3": 60000.0,
            "surface_area_mm2": 18400.0,
            "bounds_mm": {"min": [0.0, 0.0, 0.0], "max": extents, "extents": extents},
            "fits_build_volume": fits,
            "overhang_face_count": 0,
            "overhang_area_ratio": 0.0,
            "needs_supports": false,
        });
        let result = match method {
            "inspect" => {
                let input = PathBuf::from(params["path"].as_str().unwrap());
                if fs::read_to_string(input).is_ok_and(|text| text.contains("stall-inspection")) {
                    std::thread::sleep(Duration::from_secs(30));
                }
                metrics
            }
            "check" => json!({
                "ok": fits,
                "checks": [{
                    "name": "build_volume",
                    "verdict": if fits { "pass" } else { "fail" },
                    "detail": params["build_volume_mm"].to_string(),
                }],
                "metrics": metrics,
            }),
            "repair" => {
                let input = PathBuf::from(params["input_path"].as_str().unwrap());
                let output = PathBuf::from(params["output_path"].as_str().unwrap());
                let content = fs::read_to_string(&input).unwrap();
                // Change the working copy to prove the original is separate.
                fs::write(&input, "changed working copy").unwrap();
                fs::write(&output, format!("repaired: {content}")).unwrap();
                metrics["output_path"] = params["output_path"].clone();
                metrics["repaired"] = json!(true);
                metrics["is_watertight"] = json!(!content.contains("unrepairable"));
                metrics
            }
            "shutdown" => json!({"ok": true}),
            other => panic!("unexpected worker method {other}"),
        };
        send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": result}));
        if method == "shutdown" {
            break;
        }
    }
    std::process::exit(0);
}

struct Lab {
    dir: tempfile::TempDir,
    session: String,
    _config: ConfigGuard,
}

impl Lab {
    fn new(tag: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigGuard::set(dir.path());
        fs::create_dir_all(dir.path().join("print-lab/splits/bar/nested")).unwrap();
        fs::write(dir.path().join("print-lab/part.stl"), ORIGINAL).unwrap();
        TEST_WORKER.with(|slot| {
            *slot.borrow_mut() = Some(WorkerLaunch {
                program: std::env::current_exe().unwrap(),
                args: vec![
                    "tools::print3d::prepare::tests::prepare_worker_child".into(),
                    "--exact".into(),
                    "--nocapture".into(),
                ],
                env: vec![(WORKER_ENV.into(), dir.path().to_string_lossy().into_owned())],
                dir: None,
            });
        });
        EVENTS.with(|events| events.borrow_mut().clear());
        let seq = NEXT_LAB.fetch_add(1, Ordering::Relaxed);
        Self {
            dir,
            session: format!("prepare-{tag}-{}-{seq}", std::process::id()),
            _config: config,
        }
    }

    fn lib(&self, name: &str) -> PathBuf {
        self.dir.path().join("print-lab").join(name)
    }

    fn call(&self, name: &str, args: Value) -> ToolOutput {
        let ctx = ToolCtx {
            workspace: self.dir.path(),
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(&self.session),
            live: None,
        };
        crate::tools::dispatch(&ctx, name, &args.to_string())
    }

    fn ok(&self, name: &str, args: Value) -> Value {
        let out = self.call(name, args);
        assert!(!out.failed, "{name}: {}", out.text);
        let start = out.text.find("Tier ").expect("tier prefix");
        let body = &out.text[start + "Tier 0: ".len()..];
        serde_json::Deserializer::from_str(body)
            .into_iter::<Value>()
            .next()
            .unwrap()
            .unwrap_or_else(|e| panic!("{e}: {}", out.text))
    }

    fn fails(&self, name: &str, args: Value) -> String {
        let out = self.call(name, args);
        assert!(out.failed, "{name} should fail: {}", out.text);
        out.text
    }

    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = fs::read_dir(self.lib(""))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        files
    }

    fn log(&self) -> Vec<Value> {
        fs::read_to_string(self.dir.path().join("worker-log.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn original_unchanged(&self) {
        assert_eq!(fs::read_to_string(self.lib("part.stl")).unwrap(), ORIGINAL);
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        TEST_WORKER.with(|slot| *slot.borrow_mut() = None);
        EVENTS.with(|events| events.borrow_mut().clear());
        forget_told(&self.lib(""));
    }
}

#[test]
fn lists_library_models_and_split_parts() {
    let lab = Lab::new("list");
    fs::write(lab.lib("splits/bar/bar_1.stl"), "a").unwrap();
    fs::write(lab.lib("splits/bar/nested/bar_2.3mf"), "bb").unwrap();
    fs::write(lab.lib("notes.txt"), "notes").unwrap();
    fs::create_dir_all(lab.lib("other")).unwrap();
    fs::write(lab.lib("other/hidden.stl"), "x").unwrap();
    fs::create_dir_all(lab.lib(".prepare-test")).unwrap();
    fs::write(lab.lib(".prepare-test/staged.stl"), "x").unwrap();

    let out = crate::tools::execute(lab.dir.path(), &lab.session, MODELS, "{}");
    assert!(!out.failed, "{}", out.text);
    assert!(out.text.contains("splits/bar/bar_1.stl"), "{}", out.text);

    let all = lab.ok(MODELS, json!({}));
    let names: Vec<&str> = all["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "part.stl",
            "splits/bar/bar_1.stl",
            "splits/bar/nested/bar_2.3mf"
        ]
    );
    assert_eq!(all["models"][1]["split_of"], "bar");
    assert_eq!(all["models"][2]["size"], 2);

    let filtered = lab.ok(MODELS, json!({"filter": "BAR_2"}));
    assert_eq!(filtered["total"], 1);
    let page = lab.ok(MODELS, json!({"offset": 2}));
    assert_eq!(page["models"].as_array().unwrap().len(), 1);
    assert_eq!(page["models"][0]["name"], "splits/bar/nested/bar_2.3mf");
    assert!(events().is_empty());
}

#[test]
fn the_model_list_leaves_out_working_files_of_older_splits() {
    let lab = Lab::new("list-work");
    for name in [
        "splits/bar/manifold/part_00.stl",
        "splits/bar/manifold/_work/cut_00/part_a.stl",
        "splits/bar/_work/part_01.stl",
        "splits/_work/manifold/part_00.stl",
    ] {
        let path = lab.lib(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "a").unwrap();
    }
    let all = lab.ok(MODELS, json!({}));
    let names: Vec<&str> = all["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "part.stl",
            "splits/_work/manifold/part_00.stl",
            "splits/bar/manifold/part_00.stl"
        ]
    );
}

#[test]
fn inspection_uses_the_k2_plus_build_volume_and_writes_nothing() {
    let lab = Lab::new("inspect");
    fs::write(lab.lib("splits/bar/bar_1.stl"), ORIGINAL).unwrap();
    let out = lab.ok(INSPECT, json!({"model": "splits/bar/bar_1.stl"}));
    assert_eq!(out["build_volume_mm"], json!([350.0, 350.0, 350.0]));
    assert_eq!(out["inspection"]["fits_build_volume"], true);
    assert_eq!(out["inspection"]["bounds_mm"]["extents"][0], 300.0);
    assert_eq!(out["ok"], true);
    let log = lab.log();
    let checks: Vec<&Value> = log
        .iter()
        .filter(|l| l["method"] == "inspect" || l["method"] == "check")
        .collect();
    assert_eq!(checks.len(), 2);
    for call in checks {
        assert_eq!(
            call["params"]["build_volume_mm"],
            json!([350.0, 350.0, 350.0])
        );
        assert_eq!(call["params"]["overhang_deg"], 45.0);
    }

    let catalog = ProfileRegistry::bundled().unwrap();
    let small = catalog
        .machines()
        .find(|m| catalog.build_volume(m).is_some_and(|v| v.size[0] < 300.0))
        .expect("a smaller Creality printer")
        .to_string();
    let out = lab.ok(INSPECT, json!({"model": "part.stl", "machine": small}));
    assert_eq!(out["inspection"]["fits_build_volume"], false);
    assert_eq!(out["ok"], false);
    assert_eq!(lab.files(), ["part.stl", "splits"]);
    lab.original_unchanged();
    assert!(events().is_empty());
}

#[test]
fn desktop_reuses_the_confined_worker_and_publishes_only_a_new_copy() {
    let lab = Lab::new("desktop");
    let dir = lab.dir.path();
    let build = [350.0, 320.0, 310.0];
    let inspected = inspect_library_model(dir, "part.stl", build, 45.0, &|| false).unwrap();
    assert_eq!(inspected["build_volume_mm"], json!(build));
    assert_eq!(inspected["inspection"]["fits_build_volume"], true);
    let repaired =
        repair_library_model(dir, "part.stl", build, "stl", &|| false, false, None).unwrap();
    assert_eq!(repaired["saved"], "part-repaired.stl");
    assert_eq!(
        fs::read_to_string(lab.lib("part-repaired.stl")).unwrap(),
        format!("repaired: {ORIGINAL}")
    );
    lab.original_unchanged();
    assert!(events().is_empty(), "desktop owns its refresh");
    for call in lab.log().iter().filter(|call| call["method"] != "shutdown") {
        assert_eq!(call["params"]["build_volume_mm"], json!(build));
    }
    assert!(inspect_library_model(dir, "../part.stl", build, 45.0, &|| false).is_err());
    assert!(repair_library_model(
        dir,
        "part.stl",
        [0.0, 350.0, 350.0],
        "stl",
        &|| false,
        false,
        None
    )
    .is_err());
    assert_eq!(lab.files(), ["part-repaired.stl", "part.stl", "splits"]);
}

#[test]
fn a_cancelled_inspection_never_launches_the_worker() {
    let lab = Lab::new("desktop-cancel");
    let result = inspect_library_model(lab.dir.path(), "part.stl", [350.0; 3], 45.0, &|| true);
    assert!(result.unwrap_err().contains("Stopped"));
    lab.original_unchanged();
    assert!(!lab.dir.path().join("worker-log.jsonl").exists());
}

#[test]
fn cancellation_stops_a_running_inspection_worker() {
    let lab = Lab::new("running-inspection");
    let source = lab.lib("part.stl");
    fs::write(&source, "stall-inspection").unwrap();
    let log = lab.dir.path().join("worker-log.jsonl");
    let started = std::time::Instant::now();
    // The child writes the request before it deliberately stalls, proving the
    // stop reaches the running worker rather than only a preflight check.
    let result = inspect_library_model(lab.dir.path(), "part.stl", [350.0; 3], 45.0, &|| {
        log.exists()
    });
    assert!(result.unwrap_err().contains("cancelled"));
    assert!(log.exists());
    assert!(started.elapsed() < Duration::from_secs(15));
    assert_eq!(fs::read_to_string(source).unwrap(), "stall-inspection");
    assert_eq!(lab.files(), ["part.stl", "splits"]);
}

#[test]
fn desktop_repair_rejects_an_oversized_output_before_publish() {
    let lab = Lab::new("desktop-oversize");
    let dir = lab.dir.path();
    let err = repair_library_model(
        dir,
        "part.stl",
        [350.0; 3],
        "stl",
        &|| false,
        false,
        Some(3),
    )
    .unwrap_err();
    assert!(err.contains("too large for the viewport"));
    lab.original_unchanged();
    assert_eq!(lab.files(), ["part.stl", "splits"]);
    assert!(events().is_empty());
}

#[test]
fn repair_saves_new_copies_and_announces_each_one() {
    let lab = Lab::new("repair");
    fs::write(lab.lib("part-repaired.stl"), "existing copy").unwrap();
    let first = lab.ok(REPAIR, json!({"model": "part.stl"}));
    assert_eq!(first["saved"], "part-repaired-2.stl");
    assert_eq!(first["before"]["is_watertight"], false);
    assert_eq!(first["after"]["is_watertight"], true);
    assert_eq!(
        fs::read_to_string(lab.lib("part-repaired-2.stl")).unwrap(),
        format!("repaired: {ORIGINAL}")
    );
    assert_eq!(
        fs::read_to_string(lab.lib("part-repaired.stl")).unwrap(),
        "existing copy"
    );

    fs::write(lab.lib("splits/bar/bar_1.stl"), ORIGINAL).unwrap();
    let second = lab.ok(
        REPAIR,
        json!({"model": "splits/bar/bar_1.stl", "format": "obj"}),
    );
    assert_eq!(second["saved"], "bar_1-repaired.obj");
    assert_eq!(
        fs::read_to_string(lab.lib("splits/bar/bar_1.stl")).unwrap(),
        ORIGINAL
    );
    lab.original_unchanged();
    assert_eq!(
        events(),
        [
            OutputWritten {
                tool: "print3d_repair".into(),
                source: "part.stl".into(),
                name: "part-repaired-2.stl".into(),
                prediction_s: None,
            },
            OutputWritten {
                tool: "print3d_repair".into(),
                source: "splits/bar/bar_1.stl".into(),
                name: "bar_1-repaired.obj".into(),
                prediction_s: None,
            },
        ]
    );
    assert_eq!(
        json!(events()[0]),
        json!({
            "tool": "print3d_repair",
            "source": "part.stl",
            "name": "part-repaired-2.stl",
            "predictionS": null,
        })
    );
    assert_eq!(
        lab.files(),
        [
            "bar_1-repaired.obj",
            "part-repaired-2.stl",
            "part-repaired.stl",
            "part.stl",
            "splits"
        ]
    );
}

#[test]
fn a_sliced_file_from_any_tool_is_announced_once() {
    let lab = Lab::new("any-tool");
    fs::write(lab.lib("old.gcode.3mf"), "old").unwrap();
    let ctx = ToolCtx {
        workspace: &lab.dir.path().join("print-lab"),
        desktop: None,
        stop: &|| false,
        tasks: None,
        owner: None,
        session: Some(&lab.session),
        live: None,
    };
    let write = |path: &str| {
        let args =
            json!({"path": path, "file_path": path, "content": "G28\n", "contents": "G28\n"});
        let out = crate::tools::dispatch(&ctx, "write", &args.to_string());
        assert!(!out.failed, "{}", out.text);
    };
    write("notes.txt");
    let slower = SlicedFiles::before("shell");
    write("fresh.gcode");
    write("notes.txt");
    // A slower tool that ran at the same time doesn't tell of it again.
    slower.announce("shell");
    let told: Vec<(String, String)> = events().into_iter().map(|e| (e.tool, e.name)).collect();
    assert_eq!(told, [("write".to_string(), "fresh.gcode".to_string())]);
}

#[test]
fn a_sliced_file_from_a_background_command_is_announced_when_it_ends() {
    struct HaltHub(Arc<crate::tasks::TaskHub>);
    impl Drop for HaltHub {
        fn drop(&mut self) {
            self.0.halt_all();
        }
    }

    let lab = Lab::new("background");
    let expected_dir = lab.lib("");
    let (send, heard) = std::sync::mpsc::channel();
    let send = Mutex::new(send);
    let _observer = OutputObserverGuard::set(Arc::new(move |event| {
        if expected_dir.join(&event.name).is_file() {
            let _ = send.lock().unwrap().send(event.name.clone());
        }
    }));
    let hub = crate::tasks::TaskHub::new(&lab.session);
    let _halt = HaltHub(Arc::clone(&hub));
    let command = if cfg!(windows) {
        "Start-Sleep -Seconds 1; Set-Content late.gcode G28"
    } else {
        "sleep 1; echo G28 > late.gcode"
    };
    let task_id = hub.spawn(&lab.lib(""), command).unwrap();
    let told = heard.recv_timeout(std::time::Duration::from_secs(60));
    let _ = hub.read_output(&task_id, 10_000);
    assert_eq!(told.as_deref(), Ok("late.gcode"));
}

#[test]
fn scoped_observer_and_told_state_restore_after_panic() {
    let mut leaked_file = None;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let lab = Lab::new("panic-cleanup");
        let file = lab.lib("panic.gcode");
        fs::write(&file, "G28\n").unwrap();
        let _observer = OutputObserverGuard::set(Arc::new(|_| {}));
        notify(
            &lab.lib(""),
            &OutputWritten {
                tool: "write".into(),
                source: "panic.gcode".into(),
                name: "panic.gcode".into(),
                prediction_s: None,
            },
        );
        leaked_file = Some(file);
        panic!("simulated assertion panic");
    }));
    assert!(outcome.is_err());
    let leaked_file = leaked_file.expect("file created before panic");
    assert!(
        SCOPED_OBSERVER.with(|slot| slot.borrow().is_none()),
        "scoped observer was not restored on panic"
    );
    assert!(events().is_empty(), "EVENTS was not cleared on panic");
    assert!(
        !TOLD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&leaked_file),
        "TOLD retained entry after Lab::drop on panic"
    );
}

#[test]
fn failed_or_stopped_repairs_save_nothing() {
    let lab = Lab::new("repair-fail");
    fs::write(lab.lib("bad.stl"), "unrepairable").unwrap();
    let why = lab.fails(REPAIR, json!({"model": "bad.stl"}));
    assert!(why.contains("isn't watertight"), "{why}");

    let ctx = ToolCtx {
        workspace: lab.dir.path(),
        desktop: None,
        stop: &|| true,
        tasks: None,
        owner: None,
        session: Some(&lab.session),
        live: None,
    };
    let out = crate::tools::dispatch(&ctx, REPAIR, r#"{"model":"part.stl"}"#);
    assert!(out.failed);
    assert!(out.text.contains("Stopped"), "{}", out.text);
    assert_eq!(lab.files(), ["bad.stl", "part.stl", "splits"]);
    lab.original_unchanged();
    assert!(events().is_empty());
}

#[test]
fn models_outside_the_library_are_refused() {
    let lab = Lab::new("paths");
    let outside = lab.dir.path().join("outside.stl");
    fs::write(&outside, ORIGINAL).unwrap();
    let absolute = outside.to_string_lossy().into_owned();
    for model in [
        "../outside.stl",
        absolute.as_str(),
        "splits/../part.stl",
        "..\\outside.stl",
        "splits/bar/../../../outside.stl",
    ] {
        for tool in [INSPECT, REPAIR, SLICE] {
            let why = lab.fails(tool, json!({"model": model}));
            assert!(
                why.contains("isn't a Print Lab model name"),
                "{tool} {model}: {why}"
            );
        }
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, lab.lib("link.stl")).unwrap();
        std::os::unix::fs::symlink(lab.dir.path(), lab.lib("splits/linked")).unwrap();
        lab.fails(REPAIR, json!({"model": "link.stl"}));
        lab.fails(INSPECT, json!({"model": "splits/linked/outside.stl"}));
        let listed = lab.ok(MODELS, json!({}));
        assert_eq!(listed["total"], 1);
    }
    let inside = lab.lib("part.stl").to_string_lossy().into_owned();
    assert_eq!(
        lab.ok(INSPECT, json!({"model": inside}))["model"],
        "part.stl"
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), ORIGINAL);
    assert!(events().is_empty());
}

#[test]
fn profiles_default_to_k2_plus_and_reject_incompatible_presets() {
    let lab = Lab::new("profiles");
    let out = lab.ok(PROFILES, json!({}));
    assert_eq!(out["machine"], "Creality K2 Plus 0.4 nozzle");
    assert_eq!(
        out["selected"]["process"],
        "0.20mm Standard @Creality K2 Plus 0.4 nozzle"
    );
    assert_eq!(
        out["selected"]["filaments"][0]["name"],
        "Hyper PLA @K2 Plus-all"
    );
    assert_eq!(
        out["selected"]["build_volume_mm"],
        json!([350.0, 350.0, 350.0])
    );
    assert_eq!(out["slicer"], "Creality Print");
    assert!(!out.to_string().contains("machine_start_gcode"));

    let filtered = lab.ok(PROFILES, json!({"filter": "PETG"}));
    let filaments = filtered["filaments"].as_array().unwrap();
    assert!(!filaments.is_empty());
    assert!(filaments
        .iter()
        .all(|f| f.as_str().unwrap().to_lowercase().contains("petg")));

    let machines = lab.ok(
        PROFILES,
        json!({"list_machines": true, "filter": "K2 Plus"}),
    );
    assert!(machines["machines"]
        .as_array()
        .unwrap()
        .contains(&json!("Creality K2 Plus 0.4 nozzle")));
    lab.fails(PROFILES, json!({"process": "no such process"}));
    lab.fails(PROFILES, json!({"machine": "no such printer"}));
    assert!(events().is_empty());
}

#[cfg(unix)]
fn install_fake_slicer(lab: &Lab) {
    use std::os::unix::fs::PermissionsExt;
    let script = r##"#!/usr/bin/env python3
import json, os, sys, zipfile

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
split = args.index("--")
opts = args[:split]
inputs = args[split + 1:]

def value(flag):
    return opts[opts.index(flag) + 1]

def load(paths):
    result = []
    for p in paths.split(";"):
        with open(p) as f:
            result.append(json.load(f))
    return result

record = {
    "options": opts,
    "inputs": inputs,
    "settings": [p.get("name") for p in load(value("--load-settings"))],
    "filaments": [p.get("name") for p in load(value("--load-filaments"))],
}
with open(os.path.join(here, "calls.json"), "w") as f:
    json.dump(record, f)

mode_file = os.path.join(here, "mode")
mode = open(mode_file).read().strip() if os.path.exists(mode_file) else "ok"
for p in inputs:
    with open(p, "w") as f:
        f.write("changed by slicer")
if mode == "fail":
    sys.stderr.write("fake slicing failure")
    sys.exit(1)

out = os.path.join(value("--outputdir"), value("--export-3mf"))
with zipfile.ZipFile(out, "w") as z:
    z.writestr("3D/3dmodel.model", '<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>')
    if mode != "no-gcode":
        z.writestr("Metadata/plate_1.gcode", "; estimated printing time (normal mode) = 1h 2m 3s\nT0\nT1\n; filament_type = PLA;PETG\n; filament used [g] = 12.5,7.5\n")
    if mode == "metadata":
        z.writestr("Metadata/slice_info.config", '<config><plate><metadata key="index" value="1"/><metadata key="prediction" value="4000"/><filament id="1" type="PLA" color="#FFFFFF" used_g="13.5"/><filament id="2" type="PETG" color="#000000" used_g="8"/></plate></config>')
with open(os.path.join(value("--outputdir"), "result.json"), "w") as f:
    json.dump({"return_code": 0}, f)
"##;
    let binary = slicer::cli_path(lab.dir.path());
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::write(&binary, script).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        slicer::ORCA_SLICER.dir(lab.dir.path()).join("version.txt"),
        slicer::ORCA_VERSION,
    )
    .unwrap();
    engines::set_default(lab.dir.path(), EngineId::OrcaSlicer).unwrap();
}

#[cfg(unix)]
#[test]
fn slicing_saves_new_copies_with_time_and_filament_estimates() {
    let lab = Lab::new("slice");
    install_fake_slicer(&lab);
    let slicer_dir = slicer::ORCA_SLICER.dir(lab.dir.path());
    let first = lab.ok(SLICE, json!({"model": "part.stl"}));
    assert_eq!(first["saved"], "part-sliced.gcode.3mf");
    assert_eq!(first["prediction_s"], 3723.0);
    assert_eq!(first["total_grams"], 20.0);
    assert_eq!(first["filaments"][0]["tool"], 0);
    assert_eq!(first["filaments"][0]["grams"], 12.5);
    assert_eq!(first["filaments"][1]["tool"], 1);
    assert_eq!(first["filaments"][1]["material"], "PETG");
    assert_eq!(first["printing_started"], false);
    let calls: Value =
        serde_json::from_str(&fs::read_to_string(slicer_dir.join("calls.json")).unwrap()).unwrap();
    assert_eq!(
        calls["settings"],
        json!([
            "Creality K2 Plus 0.4 nozzle",
            "0.20mm Standard @Creality K2 Plus 0.4 nozzle"
        ])
    );
    assert_eq!(calls["filaments"], json!(["Hyper PLA @K2 Plus-all"]));
    assert!(calls["options"]
        .as_array()
        .unwrap()
        .contains(&json!("--arrange=1")));
    lab.original_unchanged();
    let saved = fs::read(lab.lib("part-sliced.gcode.3mf")).unwrap();

    fs::write(slicer_dir.join("mode"), "metadata").unwrap();
    let second = lab.ok(SLICE, json!({"model": "part-sliced.gcode.3mf"}));
    assert_eq!(second["saved"], "part-sliced-sliced.gcode.3mf");
    assert_eq!(second["prediction_s"], 4000.0);
    assert_eq!(second["total_grams"], 21.5);
    let calls: Value =
        serde_json::from_str(&fs::read_to_string(slicer_dir.join("calls.json")).unwrap()).unwrap();
    assert!(calls["options"]
        .as_array()
        .unwrap()
        .contains(&json!("--arrange=0")));

    let third = lab.ok(
        SLICE,
        json!({"model": "part.stl", "additional_models": ["part-sliced.gcode.3mf"]}),
    );
    assert_eq!(third["saved"], "part-sliced-2.gcode.3mf");
    assert_eq!(fs::read(lab.lib("part-sliced.gcode.3mf")).unwrap(), saved);
    assert_eq!(events().len(), 3);
    assert_eq!(
        events()[0],
        OutputWritten {
            tool: "print3d_slice".into(),
            source: "part.stl".into(),
            name: "part-sliced.gcode.3mf".into(),
            prediction_s: Some(3723),
        }
    );

    let before = lab.files();
    fs::write(slicer_dir.join("mode"), "fail").unwrap();
    let why = lab.fails(SLICE, json!({"model": "part.stl"}));
    assert!(why.contains("fake slicing failure"), "{why}");
    fs::write(slicer_dir.join("mode"), "no-gcode").unwrap();
    let why = lab.fails(SLICE, json!({"model": "part.stl"}));
    assert!(why.contains("no G-code"), "{why}");
    assert_eq!(lab.files(), before);
    assert_eq!(events().len(), 3);
    lab.original_unchanged();
}

/// Creality Print from a path the person chose, as a script that keeps its job
/// and writes G-code.
#[cfg(unix)]
#[test]
fn creality_print_gets_the_filament_of_each_model() {
    use std::os::unix::fs::PermissionsExt;
    let lab = Lab::new("default-slicer");
    let program = lab.dir.path().join("CrealityPrint");
    let script = r##"#!/usr/bin/env python3
# Creality_Print V7.3.3.6465
import os, sys, zipfile
args = sys.argv[1:]
assert args[0] == "--cli"
with zipfile.ZipFile(args[-1]) as job:
    parts = job.read("Metadata/model_settings.config")
with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "parts"), "wb") as f:
    f.write(parts)
with open(os.path.join(args[args.index("--outputdir") + 1], "plate_1.gcode"), "w") as f:
    f.write("; filament used [mm] = 1000.00, 500.00\n; filament used [g] = 3.00, 1.50\n; total layers count = 7\n; estimated printing time (normal mode) = 1h 2m 3s\n")
"##;
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let host = Host::current().unwrap();
    let path = program.to_str().unwrap();
    engines::set_custom_path(lab.dir.path(), &host, EngineId::CrealityPrint, path).unwrap();
    engines::set_default(lab.dir.path(), EngineId::CrealityPrint).unwrap();
    let solid = "solid s\nfacet normal 0 0 0\nouter loop\nvertex 0 0 0\nvertex 0 9 0\nvertex 9 0 0\nendloop\nendfacet\nfacet normal 0 0 0\nouter loop\nvertex 0 0 0\nvertex 9 0 0\nvertex 0 0 9\nendloop\nendfacet\nfacet normal 0 0 0\nouter loop\nvertex 0 0 0\nvertex 0 0 9\nvertex 0 9 0\nendloop\nendfacet\nfacet normal 0 0 0\nouter loop\nvertex 9 0 0\nvertex 0 9 0\nvertex 0 0 9\nendloop\nendfacet\nendsolid s\n";
    fs::write(lab.lib("base.stl"), solid).unwrap();
    fs::write(lab.lib("lid.stl"), solid).unwrap();

    let hyper = "Hyper PLA @K2 Plus-all";
    let slice = |filaments: Value| {
        json!({
            "model": "base.stl",
            "additional_models": ["lid.stl"],
            "filaments": [hyper, hyper],
            "model_filaments": filaments,
        })
    };
    let done = lab.ok(SLICE, slice(json!([2, 1])));
    assert_eq!(done["slicer"], "Creality Print");
    assert_eq!(done["saved"], "base-sliced.gcode.3mf");
    assert_eq!(done["prediction_s"], 3723.0);
    assert_eq!(done["plates"][0]["layers"], 7);
    assert_eq!(done["filaments"][1]["grams"], 1.5);
    assert_eq!(done["filaments"][1]["length_mm"], 500.0);
    assert_eq!(done["cost"], 0.09);
    let parts = fs::read_to_string(lab.dir.path().join("parts")).unwrap();
    let extruders: Vec<&str> = parts
        .split(r#"key="extruder" value=""#)
        .skip(1)
        .map(|rest| &rest[..1])
        .collect();
    assert_eq!(extruders, ["2", "1"]);

    let why = lab.fails(SLICE, slice(json!([1])));
    assert!(why.contains("each of the 2 models"), "{why}");
    let why = lab.fails(SLICE, slice(json!([0, 1])));
    assert!(why.contains("start at 1"), "{why}");
    let why = lab.fails(SLICE, slice(json!([3, 1])));
    assert!(why.contains("filament 3 is not in this job"), "{why}");
}

#[test]
fn a_filament_with_an_unknown_part_has_no_total() {
    let plate = |grams, length_mm: Option<f64>| PlateEstimate {
        filaments: vec![ToolNeed {
            tool: 1,
            grams,
            ..ToolNeed::default()
        }],
        lengths_mm: length_mm.map(|mm| (1, mm)).into_iter().collect(),
        ..PlateEstimate::default()
    };
    let sums = filament_totals(&[plate(Some(2.0), Some(10.0)), plate(Some(3.0), None)]);
    assert_eq!(sums.len(), 1);
    assert_eq!(sums[0].need.grams, Some(5.0));
    assert_eq!(sums[0].length_mm, None);
    assert_eq!(total([Some(1.0), Some(2.5)].into_iter()), Some(3.5));
    assert_eq!(total([Some(1.0), None].into_iter()), None);
    assert_eq!(total(std::iter::empty()), None);
}

#[test]
fn slicing_named_presets_refuses_filaments_that_cannot_share_a_job() {
    let lab = Lab::new("unsafe-presets");
    let k2 = "Creality K2 Plus 0.4 nozzle";
    let process = "0.20mm Standard @Creality K2 Plus 0.4 nozzle";
    let pla = "Hyper PLA @K2 Plus-all";
    let abs = "Generic ABS @K2 Plus-all";
    let petg = "Generic PETG @K2 Plus-all";
    let bed = "PLA and ABS can't share a bed. ABS needs it at 70 °C or more and PLA takes 70 °C at most. Print them as separate jobs.";
    for args in [
        json!({"model": "part.stl", "machine": k2, "process": process, "filaments": [pla, abs]}),
        json!({"model": "part.stl", "machine": k2, "process": process, "filaments": [abs, pla]}),
        json!({"model": "part.stl", "filaments": [pla, abs]}),
    ] {
        let why = lab.fails(SLICE, args);
        assert!(why.contains(bed), "{why}");
    }
    let why = lab.fails(
        SLICE,
        json!({"model": "part.stl", "machine": k2, "filaments": [petg, abs]}),
    );
    assert!(why.contains("ABS warms the chamber to"), "{why}");
    assert_eq!(lab.files(), ["part.stl", "splits"]);
    assert!(events().is_empty());
}

#[test]
fn slicing_without_a_slicer_saves_nothing() {
    let lab = Lab::new("no-slicer");
    let host = Host {
        os: engines::Os::Linux,
        arm: false,
        home: None,
        path: vec![],
        roots: vec![],
        flatpak: vec![],
        tools: None,
    };
    let why = slicer_program(lab.dir.path(), &host, &|| false).unwrap_err();
    assert_eq!(
        why,
        "Creality Print isn't installed. Install it under Slicer engines in Settings, then slice again."
    );
    fs::write(lab.lib("view.glb"), "glb").unwrap();
    let why = lab.fails(SLICE, json!({"model": "view.glb"}));
    assert!(why.contains("GLB"), "{why}");
    assert_eq!(lab.files(), ["part.stl", "splits", "view.glb"]);
    assert!(events().is_empty());
}

#[test]
fn tiers_allow_preparation_and_keep_printer_actions_behind_a_tap() {
    let lab = Lab::new("tiers");
    let mut gate = Gate {
        mode: PermMode::Auto,
        readonly_session: false,
        attended: true,
        desktop: true,
    };
    let reads = ["print_lab_models", "print3d_inspect", "print3d_profiles"];
    let writes = ["print3d_repair", "print3d_slice"];
    assert_eq!(tier("print3d_tune"), Some(1));
    assert!(!gate::is_readonly("print3d_tune"));
    assert_eq!(
        gate::decide(&gate, "print3d_tune", false, None),
        Decision::Run
    );
    for name in reads {
        assert_eq!(tier(name), Some(0));
        assert!(gate::is_readonly(name));
        assert_eq!(gate::decide(&gate, name, false, None), Decision::Run);
    }
    for name in writes {
        assert_eq!(tier(name), Some(1));
        assert!(!gate::is_readonly(name));
        assert_eq!(gate::decide(&gate, name, false, None), Decision::Run);
        let out = crate::tools::execute(
            lab.dir.path(),
            &lab.session,
            name,
            r#"{"model":"part.stl"}"#,
        );
        assert!(out.failed, "{name}: {}", out.text);
    }
    for name in [
        "print3d_add",
        "print3d_upload",
        "print3d_start",
        "print3d_control",
    ] {
        assert_eq!(tier(name), Some(2));
        let unattended = Gate {
            attended: false,
            mode: PermMode::Always,
            ..gate
        };
        assert_eq!(
            gate::decide(&unattended, name, true, None),
            Decision::Refuse(gate::physical_refusal(name))
        );
    }

    // Extra arguments can't turn a preparation tool into a printer command.
    for name in reads.into_iter().chain(writes) {
        for key in ["start", "heat", "move", "cancel", "gcode", "output_path"] {
            let mut args = json!({});
            if name != MODELS && name != PROFILES {
                args["model"] = json!("part.stl");
            }
            args[key] = json!(true);
            let why = lab.fails(name, args);
            assert!(why.contains("can't heat, move, start or cancel"), "{why}");
        }
    }

    gate.readonly_session = true;
    crate::tools::registry::bind_session(&lab.session);
    let _ = crate::tools::registry::schemas_for(&gate);
    for name in reads {
        assert_eq!(gate::decide(&gate, name, false, None), Decision::Run);
    }
    for name in writes {
        assert!(matches!(
            gate::decide(&gate, name, true, None),
            Decision::Refuse(_)
        ));
        let why = lab.fails(name, json!({"model": "part.stl"}));
        assert_eq!(why, gate::readonly_refusal(name));
    }
    assert_eq!(lab.ok(MODELS, json!({}))["total"], 1);
    assert_eq!(lab.files(), ["part.stl", "splits"]);
    lab.original_unchanged();
    assert!(lab.log().is_empty());
    assert!(events().is_empty());
}
