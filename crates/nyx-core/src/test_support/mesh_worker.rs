//! A stand-in mesh worker, so tests that drive one need no Python.
//!
//! The test binary runs itself: [`FakeWorker::launch`] starts it again on one
//! test, and that test calls [`serve_if_child`], which speaks the worker's
//! JSON-RPC over stdio. In an ordinary run that test does nothing.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

use crate::print3d::mesh_worker::dev_python;
use crate::print3d::WorkerLaunch;
use crate::test_support::TEST_BED_MM;

const CHILD_ENV: &str = "NYX_FAKE_MESH_WORKER";

/// What the worker says about every mesh.
pub struct FakeWorker {
    pub watertight: bool,
    pub volume_mm3: f64,
    pub extents_mm: [f64; 3],
}

impl FakeWorker {
    /// `child_test` is the full path of the test that calls [`serve_if_child`].
    pub fn launch(&self, child_test: &str) -> WorkerLaunch {
        let fits = (0..3).all(|i| self.extents_mm[i] <= TEST_BED_MM[i]);
        let metrics = json!({
            "vertex_count": 8,
            "face_count": 12,
            "is_watertight": self.watertight,
            "is_winding_consistent": true,
            "euler_number": 2,
            "volume_mm3": self.volume_mm3,
            "surface_area_mm2": 600.0,
            "bounds_mm": {
                "min": [0.0, 0.0, 0.0],
                "max": self.extents_mm,
                "extents": self.extents_mm,
            },
            "fits_build_volume": fits,
            "overhang_face_count": 0,
            "overhang_area_ratio": 0.0,
            "needs_supports": false,
        });
        WorkerLaunch {
            program: std::env::current_exe().unwrap_or_default(),
            args: vec![child_test.into(), "--exact".into(), "--nocapture".into()],
            env: vec![(CHILD_ENV.into(), metrics.to_string())],
            dir: None,
        }
    }
}

/// Serves as the worker and ends the process, when a [`FakeWorker`] started it.
pub fn serve_if_child() {
    let Ok(metrics) = std::env::var(CHILD_ENV) else {
        return;
    };
    let code = match serve(&metrics) {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("fake mesh worker: {why}");
            1
        }
    };
    std::process::exit(code);
}

fn serve(metrics: &str) -> Result<(), Box<dyn std::error::Error>> {
    let metrics: Value = serde_json::from_str(metrics)?;
    let mut out = std::io::stdout();
    let mut send = |msg: Value| writeln!(out, "{msg}").and_then(|()| out.flush());
    // The test harness left its own line open.
    send(json!("a fake mesh worker"))?;
    send(json!({"jsonrpc": "2.0", "method": "ready", "params": {"version": "test"}}))?;
    for line in std::io::stdin().lock().lines() {
        let ask: Value = serde_json::from_str(&line?)?;
        let params = &ask["params"];
        let path = |key: &str| PathBuf::from(params[key].as_str().unwrap_or_default());
        let method = ask["method"].as_str().unwrap_or_default();
        let mut result = metrics.clone();
        match method {
            "inspect" => {}
            "repair" => {
                std::fs::copy(path("input_path"), path("output_path"))?;
                result["output_path"] = params["output_path"].clone();
                result["repaired"] = json!(true);
            }
            // Two copies, each said to be half as long as the build volume.
            "split_to_fit" => {
                let dir = path("output_dir");
                // The real worker leaves its intermediate cuts here.
                let work = dir.join("_work").join("cut_00");
                std::fs::create_dir_all(&work)?;
                std::fs::copy(path("input_path"), work.join("part_a.stl"))?;
                let mut parts = Vec::new();
                for name in ["part_1.stl", "part_2.stl"] {
                    let part = dir.join(name);
                    std::fs::copy(path("input_path"), &part)?;
                    let extents = [TEST_BED_MM[0] / 2.0, 40.0, 40.0];
                    parts.push(json!({"path": part, "extents_mm": extents}));
                }
                result = json!({"parts": parts, "connectors": 2});
            }
            "cad_capabilities" => {
                result = json!({"available": false, "version": null, "license": "Apache-2.0"});
            }
            "shutdown" => result = json!({"ok": true}),
            other => {
                let error = json!({"code": -32601, "message": other});
                send(json!({"jsonrpc": "2.0", "id": ask["id"], "error": error}))?;
                continue;
            }
        }
        send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": result}))?;
        if method == "shutdown" {
            break;
        }
    }
    Ok(())
}

/// A Python that can run the real worker from a checkout, if there is one.
pub fn python_with_mesh_packages() -> Option<PathBuf> {
    let python = dev_python()?;
    let mut probe = crate::proc_util::command(&python);
    probe.args(["-c", "import trimesh, manifold3d, numpy"]);
    crate::proc_util::output_within(&mut probe, Duration::from_secs(60), 1024).map(|_| python)
}
