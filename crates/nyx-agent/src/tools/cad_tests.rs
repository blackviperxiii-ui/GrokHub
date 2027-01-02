//! Tests for the deferred `"cad"` agent toolset.

use std::fs;
use std::io::{BufRead, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::thread;

use nyx_core::test_support::http::read_request;
use nyx_core::test_support::mesh_worker::FakeWorker;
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

/// The other end of [`fake_worker`].
#[test]
fn fake_mesh_worker_child() {
    nyx_core::test_support::mesh_worker::serve_if_child();
}

/// Every mesh is a sound 20 mm cube to this thread's mesh worker.
fn fake_worker() -> super::ForceWorker {
    let worker = FakeWorker {
        watertight: true,
        volume_mm3: 8000.0,
        extents_mm: [20.0; 3],
    };
    super::ForceWorker::set(worker.launch("tools::cad::tests::fake_mesh_worker_child"))
}

/// An installed worker is found with no Python and no setting.
#[test]
fn the_installed_mesh_worker_is_the_one_that_runs() {
    let cfg = temp_dir("installed-worker");
    let bin = cfg.join("bin").join("mesh-worker");
    fs::create_dir_all(&bin).unwrap();
    assert!(super::find_worker_launch(&cfg, &cfg).is_none());
    let exe = bin.join(format!("mesh-worker{}", std::env::consts::EXE_SUFFIX));
    fs::write(&exe, b"").unwrap();
    assert!(super::find_worker_launch(&cfg, &cfg).is_none());
    let manifest = nyx_core::print3d::mesh_worker::manifest_for_host().expect("host manifest");
    nyx_core::matter_sidecar::seal_install(&bin, &manifest.asset.sha256, &manifest.version)
        .unwrap();
    let launch = super::find_worker_launch(&cfg, &cfg).unwrap();
    assert_eq!((launch.program, launch.args), (exe, Vec::new()));
    let _ = fs::remove_dir_all(cfg);
}

pub(super) const ALL_NODES: &str = r#"{"SaveMeshSTL":{},"Trellis2ModelLoader":{},"Trellis2GenerateMesh":{},"Hunyuan3D21ModelLoader":{},"Hunyuan3D21GenerateMesh":{}}"#;
const TRIPO_NODES: &str = r#"{"SaveMeshSTL":{},"TripoSGModelLoader":{},"TripoSGGenerateMesh":{}}"#;
const PLAIN_NODES: &str = r#"{"KSampler":{},"LoadImage":{}}"#;

/// A ComfyUI that lists `nodes` and answers until the test ends.
pub(super) fn spawn_fake_comfyui(nodes: &'static str) -> String {
    let stl_bytes = cube_ascii_stl(20.0).into_bytes();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let req = read_request(&mut stream);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let (status, ctype, body): (&str, &str, Vec<u8>) = if path == "/object_info" {
                ("200 OK", "application/json", nodes.as_bytes().to_vec())
            } else if path == "/system_stats" {
                ("200 OK", "application/json", br#"{"devices":[]}"#.to_vec())
            } else if path == "/prompt" {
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
    base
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
    let _comfy = super::ForceComfy::set(&spawn_fake_comfyui(ALL_NODES));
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
    fs::create_dir_all(&cfg).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let _worker = fake_worker();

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
        live: None,
    };

    // 1. cad_status works and exposes MIT defaults + hunyuan restriction.
    let base = spawn_fake_comfyui(ALL_NODES);
    let status = dispatch_for_job(
        &ctx,
        super::STATUS,
        &json!({ "comfyui_url": base }).to_string(),
        None,
    );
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
    fs::create_dir_all(cfg.join("bin/openscad")).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let _worker = fake_worker();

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
            read_request(&mut stream);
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
        live: None,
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

/// Fails on `broken`, marks the mesh of `h=500`, and copies a cube otherwise.
#[cfg(unix)]
fn fake_openscad(dir: &std::path::Path) -> String {
    let stl = dir.join("template.stl");
    fs::write(&stl, cube_ascii_stl(20.0)).unwrap();
    format!(
        "#!/bin/sh\nout=''\nwhile [ $# -gt 1 ]; do\n  if [ \"$1\" = '-o' ]; then out=\"$2\"; fi\n  shift\ndone\n\
         if grep -q broken \"$1\"; then echo \"ERROR: Parser error: syntax error in line 1\" >&2; exit 1; fi\n\
         if grep -q 'h=500' \"$1\"; then echo tall > \"$out\"; exit 0; fi\n\
         cp '{}' \"$out\"\n",
        stl.display()
    )
}

#[cfg(unix)]
fn install_fake_openscad(cfg: &std::path::Path, dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(cfg.join("bin/openscad")).unwrap();
    let bin = cfg.join("bin/openscad/openscad");
    fs::write(&bin, fake_openscad(dir)).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        cfg.join("bin/openscad/version.txt"),
        nyx_core::print3d::OPENSCAD_VERSION,
    )
    .unwrap();
}

fn call(dir: &std::path::Path, tool: &str, args: serde_json::Value) -> crate::tools::ToolOutput {
    let stop = || false;
    let ctx = ToolCtx {
        workspace: dir,
        desktop: None,
        stop: &stop,
        tasks: None,
        owner: None,
        session: Some("cad-test"),
        live: None,
    };
    dispatch_for_job(&ctx, tool, &args.to_string(), None)
}

#[cfg(unix)]
fn left_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n != "cfg" && n != "template.stl")
        .collect();
    names.sort();
    names
}

#[cfg(unix)]
#[test]
fn a_broken_script_returns_its_error_and_leaves_nothing() {
    let dir = temp_dir("broken");
    let cfg = dir.join("cfg");
    install_fake_openscad(&cfg, &dir);
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let _worker = fake_worker();
    let out = call(
        &dir,
        super::COMPILE,
        json!({
            "prompt": "L-bracket",
            "source": "broken(",
            "output_3mf": "part.3mf",
            "render_preview": false,
        }),
    );
    assert!(out.failed, "{}", out.text);
    assert_eq!(
        out.text,
        "Nothing was made: OpenSCAD compile failed: ERROR: Parser error: syntax error in line 1"
    );
    assert_eq!(left_in(&dir), Vec::<String>::new());
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn a_part_too_big_for_the_bed_returns_its_size_and_leaves_nothing() {
    let dir = temp_dir("too-big");
    let cfg = dir.join("cfg");
    install_fake_openscad(&cfg, &dir);
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let _worker = measuring_worker("plain");
    let out = call(
        &dir,
        super::COMPILE,
        json!({
            "source": "cylinder(h=500, r=15);",
            "output_3mf": "part.3mf",
            "build_volume_mm": [350, 350, 350],
            "render_preview": false,
        }),
    );
    assert!(out.failed, "{}", out.text);
    assert_eq!(
        out.text,
        "Nothing was made: mesh extents 30.00x30.00x500.00 mm exceed build volume 350.00x350.00x350.00 mm"
    );
    assert_eq!(left_in(&dir), Vec::<String>::new());
    let _ = fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn only_a_bracket_is_made_without_a_script() {
    let dir = temp_dir("no-source");
    let cfg = dir.join("cfg");
    install_fake_openscad(&cfg, &dir);
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let _worker = fake_worker();
    let ask = |prompt: &str, out: &str| {
        call(
            &dir,
            super::COMPILE,
            json!({ "prompt": prompt, "output_3mf": out, "render_preview": false }),
        )
    };
    let stand = ask("round phone stand", "stand.3mf");
    assert!(stand.failed, "{}", stand.text);
    assert_eq!(
        stand.text,
        "Nothing was made: write the part as a script in `source`. Only an L-bracket can be made from `prompt` alone."
    );
    assert_eq!(left_in(&dir), Vec::<String>::new());
    let bracket = ask("60x40x35mm shelf bracket", "bracket.3mf");
    assert!(!bracket.failed, "{}", bracket.text);
    assert!(dir.join("bracket.3mf").is_file());
    let _ = fs::remove_dir_all(dir);
}

/// A worker that sees 500 mm in a mesh marked `tall` and 20 mm in any other.
/// `kind` "brep" also reports build123d.
fn measuring_worker(kind: &str) -> super::ForceWorker {
    super::ForceWorker::set(nyx_core::print3d::WorkerLaunch {
        program: std::env::current_exe().unwrap(),
        args: vec![
            "tools::cad::tests::measuring_worker_child".into(),
            "--exact".into(),
            "--nocapture".into(),
        ],
        env: vec![("NYX_CAD_TEST_WORKER".into(), kind.into())],
        dir: None,
    })
}

#[test]
fn measuring_worker_child() {
    let Ok(kind) = std::env::var("NYX_CAD_TEST_WORKER") else {
        return;
    };
    let mut out = std::io::stdout();
    let mut send = |msg: serde_json::Value| {
        writeln!(out, "{msg}").unwrap();
        out.flush().unwrap();
    };
    send(json!("a measuring worker"));
    send(json!({"jsonrpc": "2.0", "method": "ready", "params": {"version": "test"}}));
    for line in std::io::stdin().lock().lines() {
        let ask: serde_json::Value = serde_json::from_str(&line.unwrap()).unwrap();
        let params = &ask["params"];
        let path = |key: &str| params[key].as_str().unwrap().to_string();
        let method = ask["method"].as_str().unwrap();
        let result = match method {
            "cad_capabilities" => {
                json!({"available": kind == "brep", "version": null, "license": "Apache-2.0"})
            }
            "shutdown" => json!({"ok": true}),
            _ => {
                let mesh = if method == "repair" {
                    fs::copy(path("input_path"), path("output_path")).unwrap();
                    path("output_path")
                } else {
                    path("path")
                };
                let tall = fs::read_to_string(&mesh).unwrap().starts_with("tall");
                let size = if tall { [30.0, 30.0, 500.0] } else { [20.0; 3] };
                json!({
                    "output_path": mesh, "repaired": false,
                    "vertex_count": 8, "face_count": 12,
                    "is_watertight": true, "is_winding_consistent": true,
                    "euler_number": 2, "volume_mm3": 8000.0, "surface_area_mm2": 600.0,
                    "bounds_mm": {"min": [0.0, 0.0, 0.0], "max": size, "extents": size},
                    "fits_build_volume": !tall,
                    "overhang_face_count": 0, "overhang_area_ratio": 0.0, "needs_supports": false,
                })
            }
        };
        send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": result}));
        if method == "shutdown" {
            break;
        }
    }
    std::process::exit(0);
}

#[cfg(unix)]
#[test]
fn the_first_compile_installs_openscad_once() {
    let dir = temp_dir("first-use");
    let cfg = dir.join("cfg");
    fs::create_dir_all(&cfg).unwrap();
    let _cfg = crate::perm::ConfigGuard::set(&cfg);
    let _worker = fake_worker();
    let url = "https://github.com/acme/openscad.AppImage";
    let served = nyx_core::tool_engine::fake::Serve::program(url, fake_openscad(&dir).as_bytes());
    assert_eq!(nyx_core::print3d::find_openscad(&cfg), None);
    for name in ["one.3mf", "two.3mf"] {
        let out = call(
            &dir,
            super::COMPILE,
            json!({ "source": "cube(20);", "output_3mf": name, "render_preview": false }),
        );
        assert!(!out.failed, "{}", out.text);
        assert!(dir.join(name).is_file());
    }
    assert_eq!(served.urls(), vec![url]);
    assert!(nyx_core::print3d::openscad_installed(&cfg));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn gen3d_is_offered_only_with_the_nodes_it_needs() {
    let dir = temp_dir("gen3d-nodes");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let _worker = fake_worker();
    let gate = Gate {
        mode: PermMode::Auto,
        readonly_session: false,
        attended: true,
        desktop: false,
    };
    let offered = || (crate::tools::defs::find_def(super::GEN3D).unwrap().visible)(&gate);
    let status = |url: &str| -> serde_json::Value {
        serde_json::from_str(&call(&dir, super::STATUS, json!({ "comfyui_url": url })).text)
            .unwrap()
    };

    let plain = spawn_fake_comfyui(PLAIN_NODES);
    {
        let _comfy = super::ForceComfy::set(&plain);
        assert!(!offered());
        let report = status(&plain);
        assert_eq!(report["comfyui_rocm"]["reachable"], true);
        assert_eq!(report["gen3d_models"], json!([]));
        assert_eq!(report["gen3d_default_model"], json!(null));
        let out = call(
            &dir,
            super::GEN3D,
            json!({ "prompt": "vase", "output_3mf": "vase.3mf" }),
        );
        assert!(out.failed);
        assert_eq!(
            out.text,
            format!(
                "Nothing was made: ComfyUI at {plain} has none of the 3D nodes this tool needs."
            )
        );
    }

    let tripo = spawn_fake_comfyui(TRIPO_NODES);
    let _comfy = super::ForceComfy::set(&tripo);
    assert!(offered());
    let schema = super::gen3d_schema();
    assert_eq!(
        schema["parameters"]["properties"]["model"]["enum"],
        json!(["triposg"])
    );
    assert_eq!(status(&tripo)["gen3d_default_model"], "triposg");
    let out = call(
        &dir,
        super::GEN3D,
        json!({ "prompt": "vase", "output_3mf": "vase.3mf" }),
    );
    assert!(!out.failed, "{}", out.text);
    let made: serde_json::Value = serde_json::from_str(&out.text).unwrap();
    assert_eq!(made["model_id"], "triposg");
    let out = call(
        &dir,
        super::GEN3D,
        json!({ "prompt": "vase", "model": "partcrafter", "output_3mf": "other.3mf" }),
    );
    assert_eq!(
        out.text,
        format!("Nothing was made: ComfyUI at {tripo} lacks the nodes for partcrafter. It can run: triposg.")
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn build123d_is_offered_only_when_the_worker_has_it() {
    let dir = temp_dir("brep");
    let _cfg = crate::perm::ConfigGuard::set(&dir);
    let properties = || super::compile_schema()["parameters"]["properties"].clone();
    assert_eq!(properties()["backend"]["enum"], json!(["openscad"]));
    {
        let _worker = measuring_worker("plain");
        assert_eq!(properties()["backend"]["enum"], json!(["openscad"]));
        assert!(properties().get("output_step").is_none());
        let out = call(
            &dir,
            super::COMPILE,
            json!({ "backend": "build123d", "source": "result = Box(1, 1, 1)", "output_3mf": "a.3mf" }),
        );
        assert_eq!(
            out.text,
            "Nothing was made: the mesh worker on this computer has no build123d. Write the part in OpenSCAD."
        );
    }
    let _worker = measuring_worker("brep");
    assert_eq!(
        properties()["backend"]["enum"],
        json!(["openscad", "build123d"])
    );
    assert!(properties().get("output_step").is_some());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_offline_eval_measures_the_same_tools_on_every_computer() {
    let mut tasks = crate::load_tasks().unwrap();
    tasks.truncate(1);
    let measured = || -> Vec<u64> {
        let report = crate::run_technique_matrix(crate::DEFAULT_MODEL, &tasks).unwrap();
        report.arms.iter().map(|a| a.metrics.schema_bytes).collect()
    };
    let bare = measured();
    assert!(bare.iter().all(|&bytes| bytes > 0), "{bare:?}");

    let _worker = measuring_worker("brep");
    let _comfy = super::ForceComfy::set(&spawn_fake_comfyui(ALL_NODES));
    assert_eq!(measured(), bare);

    // Outside the eval the same backends are offered.
    assert!(super::brep_offered());
    assert!(super::gen3d_available());
}
