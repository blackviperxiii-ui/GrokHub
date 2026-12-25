//! Tests for the deferred `"cad"` agent toolset.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;

use serde_json::json;

use crate::gate::{Gate, PermMode};
use crate::tools::{dispatch_for_job, registry, ToolCtx};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-agent-cad-{label}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn cube_ascii_stl(size: f64) -> String {
    let s = size;
    let tris = [
        ([0.0, 0.0, 0.0], [s, s, 0.0], [s, 0.0, 0.0]),
        ([0.0, 0.0, 0.0], [0.0, s, 0.0], [s, s, 0.0]),
        ([0.0, 0.0, s], [s, 0.0, s], [s, s, s]),
        ([0.0, 0.0, s], [s, s, s], [0.0, s, s]),
        ([0.0, 0.0, 0.0], [s, 0.0, 0.0], [s, 0.0, s]),
        ([0.0, 0.0, 0.0], [s, 0.0, s], [0.0, 0.0, s]),
        ([0.0, s, 0.0], [s, s, s], [s, s, 0.0]),
        ([0.0, s, 0.0], [0.0, s, s], [s, s, s]),
        ([0.0, 0.0, 0.0], [0.0, 0.0, s], [0.0, s, s]),
        ([0.0, 0.0, 0.0], [0.0, s, s], [0.0, s, 0.0]),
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

fn write_fake_worker(dir: &std::path::Path) -> PathBuf {
    let exe = if cfg!(windows) {
        "mesh-worker.exe"
    } else {
        "mesh-worker"
    };
    let script = dir.join(exe);
    let code = r#"#!/usr/bin/env python3
import json, shutil, sys
def send(o):
    sys.stdout.write(json.dumps(o) + "\n")
    sys.stdout.flush()
send({"jsonrpc": "2.0", "method": "ready", "params": {"version": "test"}})
metrics = {
    "vertex_count": 8,
    "face_count": 12,
    "is_watertight": True,
    "is_winding_consistent": True,
    "euler_number": 2,
    "volume_mm3": 8000.0,
    "surface_area_mm2": 600.0,
    "bounds_mm": {"min": [0.0, 0.0, 0.0], "max": [20.0, 20.0, 20.0], "extents": [20.0, 20.0, 20.0]},
    "fits_build_volume": True,
    "overhang_face_count": 0,
    "overhang_area_ratio": 0.0,
    "needs_supports": False,
}
for line in sys.stdin:
    msg = json.loads(line)
    mid = msg["id"]
    m = msg["method"]
    p = msg.get("params", {})
    if m == "shutdown":
        send({"jsonrpc": "2.0", "id": mid, "result": {"ok": True}})
        break
    if m == "repair":
        shutil.copyfile(p["input_path"], p["output_path"])
        out = dict(metrics)
        out["output_path"] = p["output_path"]
        out["repaired"] = True
        send({"jsonrpc": "2.0", "id": mid, "result": out})
    elif m == "inspect":
        send({"jsonrpc": "2.0", "id": mid, "result": metrics})
    elif m == "cad_capabilities":
        send({"jsonrpc": "2.0", "id": mid, "result": {"available": False, "version": None, "license": "Apache-2.0"}})
    else:
        send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32601, "message": m}})
"#;
    fs::write(&script, code).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

fn spawn_fake_comfyui(stl_bytes: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req_buf = vec![0u8; 8192];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let (status, ctype, body): (&str, &str, Vec<u8>) = if path == "/prompt" {
                (
                    "200 OK",
                    "application/json",
                    br#"{"prompt_id":"job-a"}"#.to_vec(),
                )
            } else if path.starts_with("/history/job-a") {
                (
                    "200 OK",
                    "application/json",
                    br#"{"job-a":{"status":{"status_str":"success"},"outputs":{"3":{"meshes":[{"filename":"gen.stl","subfolder":"","type":"output"}]}}}}"#.to_vec(),
                )
            } else if path.starts_with("/view?") {
                ("200 OK", "application/octet-stream", stl_bytes.clone())
            } else {
                ("404 Not Found", "text/plain", b"nope".to_vec())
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
fn cad_toolset_is_deferred_and_discoverable() {
    for name in [
        super::STATUS,
        super::COMPILE,
        super::GEN3D,
        super::REPAIR_EXPORT,
    ] {
        assert_eq!(registry::toolset_for(name), Some("cad"), "{name}");
    }
    let dir = temp_dir("discover");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let gate = Gate {
        mode: PermMode::Auto,
        readonly_session: false,
        attended: true,
        desktop: false,
    };
    registry::set_enabled_for_tests(Some(true));
    registry::begin_turn("cad-discover");
    let schemas = registry::schemas_for(&gate);
    registry::set_enabled_for_tests(None);
    let names: Vec<&str> = schemas.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(!names.contains(&super::COMPILE));
    assert!(!names.contains(&super::GEN3D));
    let found = registry::run_tool_search(&json!({ "query": "cad" }));
    assert!(!found.failed, "{}", found.text);
    assert!(found.text.contains("cad_status"), "{}", found.text);
    assert!(found.text.contains("cad_compile"), "{}", found.text);
    assert!(found.text.contains("cad_gen3d"), "{}", found.text);
    assert!(found.text.contains("cad_repair_export"), "{}", found.text);

    let loaded = registry::run_load_tool_schema(&json!({ "name": super::COMPILE }));
    assert!(!loaded.failed, "{}", loaded.text);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn readonly_gate_allows_cad_status_and_blocks_mutating_cad_tools() {
    let readonly = Gate {
        mode: PermMode::Auto,
        readonly_session: true,
        attended: true,
        desktop: false,
    };
    assert_eq!(
        crate::gate::decide(&readonly, super::STATUS, false, None),
        crate::gate::Decision::Run
    );
    assert!(crate::gate::is_readonly(super::STATUS));
    for name in [super::COMPILE, super::GEN3D, super::REPAIR_EXPORT] {
        assert!(!crate::gate::is_readonly(name), "{name}");
        assert_ne!(
            crate::gate::decide(&readonly, name, false, None),
            crate::gate::Decision::Run,
            "{name}"
        );
    }
}

#[test]
fn cad_tools_run_repair_export_and_gen3d_license_guard() {
    let dir = temp_dir("run");
    let cfg = dir.join("cfg");
    fs::create_dir_all(cfg.join("bin/mesh-worker")).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let fake_worker = write_fake_worker(&cfg.join("bin/mesh-worker"));
    let _ = fake_worker; // installed at `{cfg}/bin/mesh-worker/mesh-worker`

    let raw_stl = dir.join("part.stl");
    fs::write(&raw_stl, cube_ascii_stl(20.0)).unwrap();

    let stop = || false;
    let ctx = ToolCtx {
        workspace: &dir,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some("cad-test"),
    };

    // 1. cad_status works and exposes MIT defaults + hunyuan restriction.
    let status = dispatch_for_job(&ctx, super::STATUS, "{}", None);
    assert!(!status.failed, "{}", status.text);
    assert!(status.text.contains("trellis2-4b-amd"), "{}", status.text);
    assert!(status.text.contains("hunyuan3d-2.1"), "{}", status.text);

    // 2. cad_repair_export seals and writes a verified watertight 3MF.
    let rep = dispatch_for_job(
        &ctx,
        super::REPAIR_EXPORT,
        &json!({
            "input_mesh": "part.stl",
            "output_3mf": "repaired.3mf",
        })
        .to_string(),
        None,
    );
    assert!(!rep.failed, "{}", rep.text);
    assert!(dir.join("repaired.3mf").is_file());
    assert!(rep.text.contains("\"watertight\": true"), "{}", rep.text);

    // 3. cad_gen3d refuses Hunyuan3D-2.1 in EU by license guard.
    let refused = dispatch_for_job(
        &ctx,
        super::GEN3D,
        &json!({
            "prompt": "bracket",
            "model": "hunyuan3d-2.1",
            "region": "EU",
            "accept_restricted_license": true,
            "output_3mf": "blocked.3mf",
        })
        .to_string(),
        None,
    );
    assert!(refused.failed);
    assert!(refused.text.contains("excluded"), "{}", refused.text);
    assert!(!dir.join("blocked.3mf").exists());

    // 4. cad_gen3d succeeds against loopback fake ComfyUI and exports repaired 3MF.
    let (base, server) = spawn_fake_comfyui(cube_ascii_stl(20.0).into_bytes());
    let generated = dispatch_for_job(
        &ctx,
        super::GEN3D,
        &json!({
            "prompt": "bracket",
            "comfyui_url": base,
            "output_3mf": "gen.3mf",
        })
        .to_string(),
        None,
    );
    let _ = server.join();
    assert!(!generated.failed, "{}", generated.text);
    assert!(dir.join("gen.3mf").is_file());
    assert!(
        generated.text.contains("trellis2-4b-amd"),
        "{}",
        generated.text
    );

    // 5. Critique JSON parser handles approved/rejected payloads cleanly.
    let v = super::parse_critique_reply(
        r#"{"approved": false, "summary": "hole too close to edge", "issues": ["move hole"]}"#,
    );
    assert!(!v.approved);
    assert_eq!(v.issues, vec!["move hole"]);

    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn cad_compile_runs_openscad_and_loopback_vlm_critique() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("compile-vlm");
    let cfg = dir.join("cfg");
    fs::create_dir_all(cfg.join("bin/mesh-worker")).unwrap();
    fs::create_dir_all(cfg.join("bin/openscad")).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    write_fake_worker(&cfg.join("bin/mesh-worker"));

    // Fake OpenSCAD CLI emitting a 20 mm cube STL and reporting success.
    let fake_scad = cfg.join("bin/openscad/openscad");
    let stl_body = cube_ascii_stl(20.0);
    let stl_file = dir.join("template.stl");
    fs::write(&stl_file, &stl_body).unwrap();
    fs::write(
        &fake_scad,
        format!(
            "#!/bin/sh\nout=''\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = '-o' ]; then out=\"$2\"; shift 2; else shift; fi\ndone\ncp '{}' \"$out\"\n",
            stl_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_scad, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        cfg.join("bin/openscad/version.txt"),
        nyx_core::print3d::OPENSCAD_VERSION,
    )
    .unwrap();

    // Fake loopback VLM endpoint returning an approved critique JSON payload.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let vlm_base = format!("http://{addr}");
    let vlm_server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = vec![0u8; 8192];
            let _ = stream.read(&mut buf);
            let body = br#"{"choices":[{"message":{"content":"{\"approved\":true,\"summary\":\"clean\",\"issues\":[]}"}}]}"#;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    let stop = || false;
    let ctx = ToolCtx {
        workspace: &dir,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some("cad-compile-test"),
    };
    let out = dispatch_for_job(
        &ctx,
        super::COMPILE,
        &json!({
            "prompt": "60x40x35mm L-bracket with 5mm wall, M4 holes",
            "backend": "openscad",
            "output_3mf": "bracket.3mf",
            "render_preview": false,
            "vlm_critique": true,
            "vlm_endpoint": vlm_base,
        })
        .to_string(),
        None,
    );
    assert!(!out.failed, "{}", out.text);
    assert!(dir.join("bracket.3mf").is_file());
    assert!(out.text.contains("\"converged\": true"), "{}", out.text);
    assert!(out.text.contains("\"watertight\": true"), "{}", out.text);

    // Directly exercise call_vlm_endpoint against the loopback fake VLM server.
    let sheet = dir.join("sheet.png");
    fs::write(&sheet, b"\x89PNG\r\n\x1a\nfake").unwrap();
    let metrics = nyx_core::print3d::MeshInspect {
        vertex_count: 8,
        face_count: 12,
        is_watertight: true,
        is_winding_consistent: true,
        euler_number: 2,
        volume_mm3: 8000.0,
        surface_area_mm2: 2400.0,
        bounds_mm: nyx_core::print3d::mesh_worker::MeshBounds {
            min: [0.0, 0.0, 0.0],
            max: [20.0, 20.0, 20.0],
            extents: [20.0, 20.0, 20.0],
        },
        fits_build_volume: true,
        overhang_face_count: 0,
        overhang_area_ratio: 0.0,
        needs_supports: false,
    };
    let verdict = super::call_vlm_endpoint(
        &vlm_base,
        None,
        "test bracket",
        &sheet,
        &metrics,
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    let _ = vlm_server.join();
    assert!(verdict.approved);
    assert_eq!(verdict.summary, "clean");
    assert!(verdict.issues.is_empty());

    let _ = fs::remove_dir_all(dir);
}
