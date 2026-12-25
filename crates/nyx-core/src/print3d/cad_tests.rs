//! Unit and integration tests for parametric CAD, mandatory repair gate, closed loop, and Gen3D.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::matter_sidecar::installer_forbids;
use crate::tool_engine;

use super::cad::{
    build_openscad_args, compile_openscad, export_repaired_3mf, parse_bracket_spec,
    render_bracket_build123d, render_bracket_scad, run_cad_loop, run_mandatory_repair,
    validate_openscad_builds, CadBackend, CadLoopConfig, CadLoopDrivers, CadLoopError,
    CritiqueVerdict, OpenScadError, OpenScadRequest, RepairGateError, RepairedMesh, OPENSCAD,
};
use super::gen3d::{
    build_comfy_workflow, generate_and_repair, probe_comfyui, select_model,
    validate_loopback_base_url, Gen3dError, Gen3dLicenseKind, Gen3dLicensePolicy,
    DEFAULT_GEN3D_MODEL_ID, GEN3D_MODELS,
};
use super::mesh_worker::{MeshInspect, MeshWorkerClient, WorkerLaunch};
use super::slicer::{slice_repaired, SliceError, SliceRequest};
use super::split::K2_PLUS_BUILD_MM;
use super::threemf::{read_3mf, write_3mf, MeshData};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-cad-{label}-{}-{}",
        std::process::id(),
        crate::now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cube_ascii_stl(size: f64) -> String {
    let s = size;
    let tris = [
        // bottom (z=0)
        ([0.0, 0.0, 0.0], [s, s, 0.0], [s, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [0.0, s, 0.0], [s, s, 0.0]),
        // top (z=s)
        ([0.0, 0.0, s], [s, 0.0, s], [s, s, s]),
        ([0.0, 0.0, s], [s, s, s], [0.0, s, s]),
        // front (y=0)
        ([0.0, 0.0, 0.0], [s, 0.0, 0.0], [s, 0.0, s]),
        ([0.0, 0.0, 0.0], [s, 0.0, s], [0.0, 0.0, s]),
        // back (y=s)
        ([0.0, s, 0.0], [s, s, s], [s, s, 0.0]),
        ([0.0, s, 0.0], [0.0, s, s], [s, s, s]),
        // left (x=0)
        ([0.0, 0.0, 0.0], [0.0, 0.0, s], [0.0, s, s]),
        ([0.0, 0.0, 0.0], [0.0, s, s], [0.0, s, 0.0]),
        // right (x=s)
        ([s, 0.0, 0.0], [s, s, s], [s, 0.0, s]),
        ([s, 0.0, 0.0], [s, s, 0.0], [s, s, s]),
    ];
    let mut out = String::from("solid cube\n");
    for (a, b, c) in tris {
        out.push_str("  facet normal 0 0 0\n    outer loop\n");
        for v in [a, b, c] {
            out.push_str(&format!("      vertex {} {} {}\n", v[0], v[1], v[2]));
        }
        out.push_str("    endloop\n  endfacet\n");
    }
    out.push_str("endsolid cube\n");
    out
}

fn fake_worker_script(dir: &Path, watertight: bool, volume: f64, extents: [f64; 3]) -> PathBuf {
    let script = dir.join(format!(
        "fake_worker_{}_{}_{}.py",
        watertight, volume as i64, extents[0] as i64
    ));
    let wt = if watertight { "True" } else { "False" };
    let fits = if extents[0] <= K2_PLUS_BUILD_MM[0]
        && extents[1] <= K2_PLUS_BUILD_MM[1]
        && extents[2] <= K2_PLUS_BUILD_MM[2]
    {
        "True"
    } else {
        "False"
    };
    let code = format!(
        r#"
import json, shutil, sys
def send(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()
send({{"jsonrpc": "2.0", "method": "ready", "params": {{"version": "test"}}}})
metrics = {{
    "vertex_count": 8,
    "face_count": 12,
    "is_watertight": {wt},
    "is_winding_consistent": True,
    "euler_number": 2,
    "volume_mm3": {volume},
    "surface_area_mm2": 600.0,
    "bounds_mm": {{"min": [0.0, 0.0, 0.0], "max": [{ex}, {ey}, {ez}], "extents": [{ex}, {ey}, {ez}]}},
    "fits_build_volume": {fits},
    "overhang_face_count": 0,
    "overhang_area_ratio": 0.0,
    "needs_supports": False,
}}
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg["id"]
    method = msg["method"]
    p = msg.get("params", {{}})
    if method == "shutdown":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"ok": True}}}})
        break
    if method == "repair":
        shutil.copyfile(p["input_path"], p["output_path"])
        out = dict(metrics)
        out["output_path"] = p["output_path"]
        out["repaired"] = True
        send({{"jsonrpc": "2.0", "id": mid, "result": out}})
    elif method == "inspect":
        send({{"jsonrpc": "2.0", "id": mid, "result": metrics}})
    elif method == "cad_capabilities":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"available": False, "version": None, "license": "Apache-2.0"}}}})
    else:
        send({{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32601, "message": method}}}})
"#,
        ex = extents[0],
        ey = extents[1],
        ez = extents[2],
    );
    fs::write(&script, code).unwrap();
    script
}

fn spawn_fake_worker(script: &Path) -> MeshWorkerClient {
    let launch = WorkerLaunch {
        program: PathBuf::from("python3"),
        args: vec![script.display().to_string()],
        env: Vec::new(),
        dir: None,
    };
    MeshWorkerClient::spawn(&launch, Duration::from_secs(5)).unwrap()
}

#[test]
fn openscad_tool_pins_and_installer_guard() {
    validate_openscad_builds().unwrap();
    assert_eq!(tool_engine::openscad().name, "openscad");
    assert!(OPENSCAD.asset_for("linux-x86_64").is_some());
    assert!(OPENSCAD.asset_for("windows-x86_64").is_some());
    assert!(installer_forbids("openscad"));
}

#[test]
fn openscad_args_enforce_manifold_and_validate_defines() {
    let mut defines = BTreeMap::new();
    defines.insert("width".into(), "60".into());
    let req = OpenScadRequest {
        input_scad: PathBuf::from("-evil.scad"),
        output_path: PathBuf::from("out.stl"),
        defines,
        timeout: Duration::from_secs(10),
    };
    let args: Vec<String> = build_openscad_args(&req)
        .unwrap()
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert_eq!(args[0], "--backend=Manifold");
    assert_eq!(args[1], "--export-format=binstl");
    assert_eq!(args[2], "-o");
    assert_eq!(args[3], "out.stl");
    assert_eq!(args[4], "-D");
    assert_eq!(args[5], "width=60");
    assert_eq!(args[6], "./-evil.scad");

    let bad_req = OpenScadRequest {
        input_scad: PathBuf::from("a.scad"),
        output_path: PathBuf::from("a.stl"),
        defines: BTreeMap::from([("bad=key".into(), "1".into())]),
        timeout: Duration::from_secs(10),
    };
    assert!(matches!(
        build_openscad_args(&bad_req),
        Err(OpenScadError::InvalidRequest(_))
    ));

    let bad_val = OpenScadRequest {
        input_scad: PathBuf::from("a.scad"),
        output_path: PathBuf::from("a.stl"),
        defines: BTreeMap::from([("w".into(), "1\n2".into())]),
        timeout: Duration::from_secs(10),
    };
    assert!(matches!(
        build_openscad_args(&bad_val),
        Err(OpenScadError::InvalidRequest(_))
    ));
}

#[cfg(unix)]
#[test]
fn openscad_compile_runs_fake_cli_and_supports_cancellation() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("fake-scad");
    let scad = dir.join("part.scad");
    let stl = dir.join("part.stl");
    fs::write(&scad, "cube(10);\n").unwrap();

    let ok_bin = dir.join("fake-openscad");
    fs::write(
        &ok_bin,
        "#!/bin/sh\nout=''\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = '-o' ]; then out=\"$2\"; shift 2; else shift; fi\ndone\nprintf 'solid c\\nendsolid c\\n' > \"$out\"\n",
    )
    .unwrap();
    fs::set_permissions(&ok_bin, fs::Permissions::from_mode(0o755)).unwrap();

    let res = compile_openscad(
        &ok_bin,
        &OpenScadRequest {
            input_scad: scad.clone(),
            output_path: stl.clone(),
            defines: BTreeMap::new(),
            timeout: Duration::from_secs(5),
        },
        || false,
    )
    .unwrap();
    assert_eq!(res.output_path, stl);
    assert!(stl.is_file());

    let slow_bin = dir.join("slow-openscad");
    fs::write(&slow_bin, "#!/bin/sh\nsleep 5\n").unwrap();
    fs::set_permissions(&slow_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        stop_clone.store(true, Ordering::SeqCst);
    });
    let err = compile_openscad(
        &slow_bin,
        &OpenScadRequest {
            input_scad: scad,
            output_path: dir.join("never.stl"),
            defines: BTreeMap::new(),
            timeout: Duration::from_secs(5),
        },
        || stop.load(Ordering::SeqCst),
    );
    assert_eq!(err.unwrap_err(), OpenScadError::Cancelled);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn mandatory_repair_gate_accepts_watertight_and_rejects_bad_or_oversized_meshes() {
    let dir = temp_dir("repair-gate");
    let raw = dir.join("raw.stl");
    fs::write(&raw, cube_ascii_stl(20.0)).unwrap();

    // 1. Valid watertight mesh within K2 Plus volume -> passes + exports 3MF + passes slice gate check
    let ok_worker_py = fake_worker_script(&dir, true, 8000.0, [20.0, 20.0, 20.0]);
    let mut ok_worker = spawn_fake_worker(&ok_worker_py);
    let repaired_path = dir.join("repaired.stl");
    let token = run_mandatory_repair(
        &mut ok_worker,
        &raw,
        &repaired_path,
        K2_PLUS_BUILD_MM,
        Duration::from_secs(5),
        || false,
    )
    .unwrap();
    ok_worker.shutdown();
    assert!(token.metrics().is_watertight);
    assert!(token.metrics().fits_build_volume);

    let out_3mf = dir.join("bracket.3mf");
    let info = export_repaired_3mf(&token, &out_3mf, &[("nyx_source", "unit")]).unwrap();
    assert_eq!(info.triangle_count, 12);
    assert_eq!(
        info.metadata.get("nyx_repair_verified").map(String::as_str),
        Some("true")
    );
    assert_eq!(read_3mf(&out_3mf).unwrap().object_count, 1);

    // slice_repaired refuses an unverified/different path before launching OrcaSlicer.
    let bad_slice = slice_repaired(
        Path::new("/nonexistent/orca"),
        &token,
        &SliceRequest {
            inputs: vec![raw.clone()],
            output_3mf: dir.join("sliced.3mf"),
            ..Default::default()
        },
        || false,
    );
    assert!(
        matches!(bad_slice, Err(SliceError::InvalidRequest(msg)) if msg.contains("mandatory repair gate"))
    );

    // Tampering with the repaired STL invalidates both export and slice_repaired.
    fs::write(&repaired_path, cube_ascii_stl(25.0)).unwrap();
    assert!(matches!(
        export_repaired_3mf(&token, &dir.join("tampered.3mf"), &[]),
        Err(RepairGateError::Tampered { .. })
    ));

    // 2. Non-watertight mesh -> rejected.
    let leaky_py = fake_worker_script(&dir, false, 8000.0, [20.0, 20.0, 20.0]);
    let mut leaky = spawn_fake_worker(&leaky_py);
    let err = run_mandatory_repair(
        &mut leaky,
        &raw,
        &dir.join("leaky.stl"),
        K2_PLUS_BUILD_MM,
        Duration::from_secs(5),
        || false,
    );
    leaky.shutdown();
    assert!(matches!(err, Err(RepairGateError::NotWatertight { .. })));

    // 3. Oversized mesh (> 350 mm K2 Plus) -> rejected.
    let big_py = fake_worker_script(&dir, true, 50_000_000.0, [400.0, 100.0, 100.0]);
    let mut big = spawn_fake_worker(&big_py);
    let err = run_mandatory_repair(
        &mut big,
        &raw,
        &dir.join("big.stl"),
        K2_PLUS_BUILD_MM,
        Duration::from_secs(5),
        || false,
    );
    big.shutdown();
    assert!(matches!(
        err,
        Err(RepairGateError::ExceedsBuildVolume { .. })
    ));

    // 4. Zero-volume mesh -> rejected.
    let zero_py = fake_worker_script(&dir, true, 0.0, [20.0, 20.0, 20.0]);
    let mut zero = spawn_fake_worker(&zero_py);
    let err = run_mandatory_repair(
        &mut zero,
        &raw,
        &dir.join("zero.stl"),
        K2_PLUS_BUILD_MM,
        Duration::from_secs(5),
        || false,
    );
    zero.shutdown();
    assert!(matches!(
        err,
        Err(RepairGateError::NonPositiveVolume { .. })
    ));

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn bracket_spec_parsing_and_script_generation() {
    let spec =
        parse_bracket_spec("make an 80x50x45mm L-bracket with 6mm wall and M5 holes, no gusset");
    assert_eq!(spec.width_mm, 80.0);
    assert_eq!(spec.depth_mm, 50.0);
    assert_eq!(spec.height_mm, 45.0);
    assert_eq!(spec.thickness_mm, 6.0);
    assert_eq!(spec.hole_diameter_mm, 5.5);
    assert!(!spec.gusset);

    let scad = render_bracket_scad(&spec);
    assert!(scad.contains("width = 80.000;"));
    assert!(scad.contains("difference()"));
    assert!(!scad.contains("Corner gusset ribs"));

    let b3d = render_bracket_build123d(&spec);
    assert!(b3d.contains("BuildPart()"));
    assert!(b3d.contains("result = bp.part"));
}

struct ScriptedDrivers {
    dir: PathBuf,
    compile_calls: usize,
    repair_calls: usize,
    worker_ok: PathBuf,
    worker_bad: PathBuf,
    critique_calls: Arc<AtomicUsize>,
    always_fail_repair: bool,
}

impl CadLoopDrivers for ScriptedDrivers {
    fn generate_source(
        &mut self,
        _backend: CadBackend,
        prompt: &str,
        iteration: usize,
        feedback: &[String],
    ) -> Result<String, String> {
        Ok(format!(
            "// iter {iteration} prompt={prompt} fb={}\ncube(20);\n",
            feedback.len()
        ))
    }

    fn compile(
        &mut self,
        _backend: CadBackend,
        _source_path: &Path,
        raw_stl: &Path,
        _step_out: Option<&Path>,
        _defines: &BTreeMap<String, String>,
        _timeout: Duration,
        _cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, String> {
        self.compile_calls += 1;
        if self.compile_calls == 1 && !self.always_fail_repair {
            return Err("syntax error on line 3".into());
        }
        fs::write(raw_stl, cube_ascii_stl(20.0)).unwrap();
        Ok(None)
    }

    fn repair_and_check(
        &mut self,
        raw_stl: &Path,
        repaired_stl: &Path,
        build_volume_mm: [f64; 3],
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<RepairedMesh, RepairGateError> {
        self.repair_calls += 1;
        let use_bad = self.always_fail_repair || self.repair_calls == 1;
        let script = if use_bad {
            &self.worker_bad
        } else {
            &self.worker_ok
        };
        let mut client = spawn_fake_worker(script);
        let res = run_mandatory_repair(
            &mut client,
            raw_stl,
            repaired_stl,
            build_volume_mm,
            timeout,
            cancelled,
        );
        client.shutdown();
        res
    }

    fn render_four_view(
        &mut self,
        _repaired_stl: &Path,
        _timeout: Duration,
        _cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, String> {
        let sheet = self.dir.join("sheet.png");
        fs::write(&sheet, b"\x89PNG\r\n\x1a\nfake").unwrap();
        Ok(Some(sheet))
    }

    fn critique_four_view(
        &mut self,
        _prompt: &str,
        _sheet_png: &Path,
        _metrics: &MeshInspect,
        _cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<CritiqueVerdict>, String> {
        let n = self.critique_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if n == 1 {
            Ok(Some(CritiqueVerdict {
                approved: false,
                summary: "needs stiffer corner rib".into(),
                issues: vec!["add gusset".into()],
            }))
        } else {
            Ok(Some(CritiqueVerdict {
                approved: true,
                summary: "geometry looks clean and printable".into(),
                issues: Vec::new(),
            }))
        }
    }
}

#[test]
fn closed_loop_recovers_from_compile_repair_and_vlm_critique() {
    let dir = temp_dir("loop");
    let worker_ok = fake_worker_script(&dir, true, 8000.0, [20.0, 20.0, 20.0]);
    let worker_bad = fake_worker_script(&dir, false, 8000.0, [20.0, 20.0, 20.0]);
    let mut drivers = ScriptedDrivers {
        dir: dir.clone(),
        compile_calls: 0,
        repair_calls: 0,
        worker_ok: worker_ok.clone(),
        worker_bad: worker_bad.clone(),
        critique_calls: Arc::new(AtomicUsize::new(0)),
        always_fail_repair: false,
    };
    let out_3mf = dir.join("out.3mf");
    let cfg = CadLoopConfig {
        backend: CadBackend::OpenScad,
        prompt: "60x40x35 bracket".into(),
        work_dir: dir.join("work"),
        output_3mf: out_3mf.clone(),
        max_iterations: 5,
        render_preview: true,
        require_visual_review: true,
        ..Default::default()
    };
    let outcome = run_cad_loop(&cfg, &mut drivers, || false).unwrap();
    assert!(outcome.converged);
    // iter 1: compile error, iter 2: repair fail, iter 3: VLM rejects, iter 4: VLM approves.
    assert_eq!(outcome.iterations.len(), 4);
    assert!(outcome.iterations[0].compile_error.is_some());
    assert!(outcome.iterations[1].repair_error.is_some());
    assert_eq!(
        outcome.iterations[2].critique.as_ref().map(|c| c.approved),
        Some(false)
    );
    assert_eq!(
        outcome.iterations[3].critique.as_ref().map(|c| c.approved),
        Some(true)
    );
    assert!(out_3mf.is_file());
    assert_eq!(outcome.threemf_info.triangle_count, 12);

    // If repair never passes, no 3MF is written.
    let fail_3mf = dir.join("must_not_exist.3mf");
    let mut fail_drivers = ScriptedDrivers {
        dir: dir.clone(),
        compile_calls: 0,
        repair_calls: 0,
        worker_ok,
        worker_bad,
        critique_calls: Arc::new(AtomicUsize::new(0)),
        always_fail_repair: true,
    };
    let err = run_cad_loop(
        &CadLoopConfig {
            work_dir: dir.join("work_fail"),
            output_3mf: fail_3mf.clone(),
            max_iterations: 2,
            ..cfg
        },
        &mut fail_drivers,
        || false,
    );
    assert!(matches!(err, Err(CadLoopError::RepairGateFailed { .. })));
    assert!(!fail_3mf.exists());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn gen3d_catalog_defaults_to_mit_and_guards_hunyuan_regions() {
    let default_model = select_model(None, &Gen3dLicensePolicy::default()).unwrap();
    assert_eq!(default_model.id, DEFAULT_GEN3D_MODEL_ID);
    assert_eq!(default_model.license, Gen3dLicenseKind::Mit);
    assert!(default_model.default_safe);

    for mit_id in ["trellis2-4b-amd", "triposg", "partcrafter"] {
        let m = select_model(Some(mit_id), &Gen3dLicensePolicy::default()).unwrap();
        assert_eq!(m.license, Gen3dLicenseKind::Mit);
        assert!(m.default_safe);
        let wf = build_comfy_workflow(m, "bracket", None, 42);
        assert_eq!(wf["1"]["inputs"]["model_id"], mit_id);
        assert_eq!(wf["1"]["inputs"]["device"], "rocm");
    }

    assert!(GEN3D_MODELS
        .iter()
        .any(|m| m.id == "hunyuan3d-2.1" && !m.default_safe));

    // Hunyuan3D-2.1 refused by default, without region, and in EU/UK/KR.
    assert!(matches!(
        select_model(Some("hunyuan3d-2.1"), &Gen3dLicensePolicy::default()),
        Err(Gen3dError::LicenseRestricted { .. })
    ));
    for region in ["EU", "DE", "FR", "UK", "GB", "KR"] {
        let err = select_model(
            Some("hunyuan3d-2.1"),
            &Gen3dLicensePolicy {
                allow_restricted_models: true,
                region_code: Some(region.into()),
            },
        );
        assert!(
            matches!(err, Err(Gen3dError::LicenseRestricted { .. })),
            "expected {region} to be refused"
        );
    }
    let allowed = select_model(
        Some("hunyuan3d-2.1"),
        &Gen3dLicensePolicy {
            allow_restricted_models: true,
            region_code: Some("US".into()),
        },
    )
    .unwrap();
    assert_eq!(allowed.id, "hunyuan3d-2.1");

    // Loopback-only guard.
    assert!(validate_loopback_base_url("http://127.0.0.1:8188").is_ok());
    assert!(validate_loopback_base_url("http://localhost:8188").is_ok());
    assert!(validate_loopback_base_url("https://example.com").is_err());
    assert!(validate_loopback_base_url("http://10.0.0.5:8188").is_err());
}

fn spawn_fake_comfyui(stl_bytes: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_buf = vec![0u8; 8192];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let (status, ctype, body): (&str, &str, Vec<u8>) = if path == "/system_stats" {
                (
                    "200 OK",
                    "application/json",
                    br#"{"devices":[{"name":"AMD Radeon ROCm","type":"rocm"}]}"#.to_vec(),
                )
            } else if path == "/prompt" {
                (
                    "200 OK",
                    "application/json",
                    br#"{"prompt_id":"job-1"}"#.to_vec(),
                )
            } else if path.starts_with("/history/job-1") {
                (
                    "200 OK",
                    "application/json",
                    br#"{"job-1":{"status":{"status_str":"success"},"outputs":{"3":{"meshes":[{"filename":"gen.stl","subfolder":"","type":"output"}]}}}}"#.to_vec(),
                )
            } else if path.starts_with("/view?") {
                ("200 OK", "application/octet-stream", stl_bytes.clone())
            } else {
                ("404 Not Found", "text/plain", b"not found".to_vec())
            };
            let header = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    (base, handle)
}

#[test]
fn gen3d_loopback_comfyui_runs_mandatory_repair_and_exports_3mf() {
    let dir = temp_dir("gen3d-e2e");
    let stl_bytes = cube_ascii_stl(30.0).into_bytes();
    let (base, server) = spawn_fake_comfyui(stl_bytes);

    let status = probe_comfyui(&base, Duration::from_secs(5)).unwrap();
    assert!(status.reachable);
    assert!(status.rocm_detected);

    let worker_py = fake_worker_script(&dir, true, 27_000.0, [30.0, 30.0, 30.0]);
    let mut worker = spawn_fake_worker(&worker_py);
    let out_3mf = dir.join("gen3d.3mf");
    let outcome = generate_and_repair(
        &base,
        None,
        &Gen3dLicensePolicy::default(),
        "clean mounting bracket",
        None,
        7,
        &dir.join("work"),
        &out_3mf,
        K2_PLUS_BUILD_MM,
        &mut worker,
        Duration::from_secs(5),
        || false,
    )
    .unwrap();
    worker.shutdown();
    let _ = server.join();

    assert_eq!(outcome.model_id, DEFAULT_GEN3D_MODEL_ID);
    assert!(outcome.repaired.metrics().is_watertight);
    assert_eq!(
        outcome
            .threemf_info
            .metadata
            .get("nyx_repair_verified")
            .map(String::as_str),
        Some("true")
    );
    assert_eq!(
        outcome
            .threemf_info
            .metadata
            .get("nyx_gen3d_model")
            .map(String::as_str),
        Some("trellis2-4b-amd")
    );

    // Ensure write_3mf round-trip helper stays exercised cleanly.
    let roundtrip = dir.join("rt.3mf");
    write_3mf(
        &roundtrip,
        &[MeshData {
            name: Some("tri".into()),
            vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![[0, 1, 2]],
        }],
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(roundtrip.is_file());

    let _ = fs::remove_dir_all(dir);
}

#[test]
#[ignore = "requires NYX_TEST_OPENSCAD_BIN and NYX_TEST_MESH_PYTHON"]
fn live_openscad_bracket_loop_exports_watertight_3mf() {
    let openscad_bin =
        PathBuf::from(std::env::var("NYX_TEST_OPENSCAD_BIN").expect("set NYX_TEST_OPENSCAD_BIN"));
    let mesh_py =
        PathBuf::from(std::env::var("NYX_TEST_MESH_PYTHON").expect("set NYX_TEST_MESH_PYTHON"));
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let launch = WorkerLaunch::python_dev(&mesh_py, &repo_root);
    let mut worker = MeshWorkerClient::spawn(&launch, Duration::from_secs(15)).unwrap();

    let dir = temp_dir("live-openscad");
    let out_3mf = dir.join("bracket.3mf");
    let mut drivers = super::cad::HostCadDrivers {
        config_dir: dir.join("cfg"),
        openscad: Some(openscad_bin),
        worker: &mut worker,
        blender: None,
        preview_size: 256,
        critique: None,
    };
    let outcome = run_cad_loop(
        &CadLoopConfig {
            backend: CadBackend::OpenScad,
            prompt: "60x40x35mm L-bracket with 5mm wall, M4 holes, and corner gusset".into(),
            work_dir: dir.join("work"),
            output_3mf: out_3mf.clone(),
            build_volume_mm: K2_PLUS_BUILD_MM,
            max_iterations: 2,
            render_preview: false,
            require_visual_review: false,
            ..Default::default()
        },
        &mut drivers,
        || false,
    )
    .unwrap();
    drop(drivers);
    worker.shutdown();

    let m = outcome.repaired.metrics();
    println!(
        "LIVE_OPENSCAD_3MF: converged={} verts={} tris={} vol_mm3={:.2} extents={:?} watertight={} fits_k2={}",
        outcome.converged,
        outcome.threemf_info.vertex_count,
        outcome.threemf_info.triangle_count,
        m.volume_mm3,
        m.bounds_mm.extents,
        m.is_watertight,
        m.fits_build_volume,
    );
    assert!(outcome.converged);
    assert!(m.is_watertight);
    assert!(m.is_winding_consistent);
    assert!(m.volume_mm3 > 0.0);
    assert!(m.fits_build_volume);
    let info = read_3mf(&out_3mf).unwrap();
    assert!(info.triangle_count > 0);
    assert_eq!(
        info.metadata.get("nyx_repair_verified").map(String::as_str),
        Some("true")
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
#[ignore = "requires NYX_TEST_OPENSCAD_BIN and NYX_TEST_MESH_PYTHON"]
fn live_build123d_bracket_loop_exports_step_and_watertight_3mf() {
    let mesh_py =
        PathBuf::from(std::env::var("NYX_TEST_MESH_PYTHON").expect("set NYX_TEST_MESH_PYTHON"));
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let launch = WorkerLaunch::python_dev(&mesh_py, &repo_root);
    let mut worker = MeshWorkerClient::spawn(&launch, Duration::from_secs(15)).unwrap();

    let dir = temp_dir("live-build123d");
    let out_3mf = dir.join("bracket_brep.3mf");
    let out_step = dir.join("bracket_brep.step");
    let mut drivers = super::cad::HostCadDrivers {
        config_dir: dir.join("cfg"),
        openscad: None,
        worker: &mut worker,
        blender: None,
        preview_size: 256,
        critique: None,
    };
    let outcome = run_cad_loop(
        &CadLoopConfig {
            backend: CadBackend::Build123d,
            prompt: "60x40x35mm L-bracket with 5mm wall, M4 holes".into(),
            work_dir: dir.join("work"),
            output_3mf: out_3mf.clone(),
            output_step: Some(out_step.clone()),
            build_volume_mm: K2_PLUS_BUILD_MM,
            max_iterations: 2,
            render_preview: false,
            require_visual_review: false,
            ..Default::default()
        },
        &mut drivers,
        || false,
    )
    .unwrap();
    drop(drivers);
    worker.shutdown();

    let m = outcome.repaired.metrics();
    let step_text = fs::read_to_string(&out_step).unwrap();
    println!(
        "LIVE_BUILD123D_3MF: converged={} step_bytes={} verts={} tris={} vol_mm3={:.2} extents={:?} watertight={} fits_k2={}",
        outcome.converged,
        step_text.len(),
        outcome.threemf_info.vertex_count,
        outcome.threemf_info.triangle_count,
        m.volume_mm3,
        m.bounds_mm.extents,
        m.is_watertight,
        m.fits_build_volume,
    );
    assert!(outcome.converged);
    assert!(step_text.contains("ISO-10303-21"));
    assert!(m.is_watertight);
    assert!(m.is_winding_consistent);
    assert!(m.volume_mm3 > 0.0);
    assert!(m.fits_build_volume);
    let info = read_3mf(&out_3mf).unwrap();
    assert!(info.triangle_count > 0);
    assert_eq!(
        info.metadata.get("nyx_repair_verified").map(String::as_str),
        Some("true")
    );
    let _ = fs::remove_dir_all(dir);
}
