use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::matter_sidecar::{is_sealed, seal_install, Fetch};
use crate::model_download::sha256_hex;
use crate::runtime_download::PlatformAsset;

use super::mesh_worker::{
    download_and_seal, install_dir, manifest_for_key, validate_manifest_urls, Manifest,
    MeshWorkerClient, WorkerLaunch, ENTRY_NAME,
};
use super::slicer::{
    build_cli_args, export_stls_args, slice_headless, validate_builds, SliceError, SliceRequest,
    ORCA_SLICER,
};
use super::threemf::{read_3mf, stl_to_3mf, write_3mf, MeshData};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-print3d-{label}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn unit_tetrahedron_stl() -> &'static str {
    "solid tetra\n\
     facet normal 0 0 -1\n\
       outer loop\n\
         vertex 0 0 0\n\
         vertex 10 0 0\n\
         vertex 0 10 0\n\
       endloop\n\
     endfacet\n\
     facet normal 0 -1 0\n\
       outer loop\n\
         vertex 0 0 0\n\
         vertex 0 0 10\n\
         vertex 10 0 0\n\
       endloop\n\
     endfacet\n\
     facet normal -1 0 0\n\
       outer loop\n\
         vertex 0 0 0\n\
         vertex 0 10 0\n\
         vertex 0 0 10\n\
       endloop\n\
     endfacet\n\
     facet normal 1 1 1\n\
       outer loop\n\
         vertex 10 0 0\n\
         vertex 0 0 10\n\
         vertex 0 10 0\n\
       endloop\n\
     endfacet\n\
     endsolid tetra\n"
}

fn tiny_tgz_with_entry() -> Vec<u8> {
    let mut inner = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut inner);
        let data = b"#!/bin/sh\necho worker\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(&mut header, ENTRY_NAME, &data[..])
            .unwrap();
        builder.finish().unwrap();
    }
    let mut enc = Vec::new();
    {
        let mut gz = flate2::write::GzEncoder::new(&mut enc, flate2::Compression::default());
        gz.write_all(&inner).unwrap();
        gz.finish().unwrap();
    }
    enc
}

struct BytesFetch(Vec<u8>);

impl Fetch for BytesFetch {
    fn open(&self, _url: &str) -> Result<Vec<u8>, String> {
        Ok(self.0.clone())
    }
}

#[test]
fn orca_slicer_builds_and_manifest_urls_are_valid() {
    validate_builds().expect("orca builds");
    validate_manifest_urls().expect("mesh worker manifest");
    assert!(ORCA_SLICER.asset_for("linux-x86_64").is_some());
    assert!(ORCA_SLICER.asset_for("windows-x86_64").is_some());
    assert!(manifest_for_key("linux-x86_64").is_some());
}

#[test]
fn orca_export_stls_args_put_double_dash_before_the_input() {
    let args = export_stls_args(Path::new("-part.3mf"), Path::new("export-out")).unwrap();
    let rendered: Vec<String> = args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(rendered, ["--export-stls", "export-out", "--", "-part.3mf"]);
}

#[test]
fn cli_args_use_equals_flags_semicolon_profiles_and_double_dash() {
    let req = SliceRequest {
        inputs: vec![PathBuf::from("-leading.stl"), PathBuf::from("part.3mf")],
        output_3mf: PathBuf::from("/out/result.3mf"),
        output_dir: Some(PathBuf::from("/out")),
        machine_profile: Some(PathBuf::from("/cfg/m.json")),
        process_profile: Some(PathBuf::from("/cfg/p.json")),
        filament_profiles: vec![PathBuf::from("/cfg/f1.json"), PathBuf::from("/cfg/f2.json")],
        plate: 0,
        arrange: Some(true),
        orient: Some(false),
        allow_rotations: Some(false),
        convert_unit: false,
        datadir: Some(PathBuf::from("/data")),
        timeout: Duration::from_secs(30),
    };
    let args: Vec<String> = build_cli_args(&req)
        .unwrap()
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        args,
        vec![
            "--slice=0",
            "--arrange=1",
            "--orient=0",
            "--allow-rotations=0",
            "--datadir",
            "/data",
            "--load-settings",
            "/cfg/m.json;/cfg/p.json",
            "--load-filaments",
            "/cfg/f1.json;/cfg/f2.json",
            "--outputdir",
            "/out",
            "--export-3mf",
            "result.3mf",
            "--",
            "-leading.stl",
            "part.3mf",
        ]
    );

    let bad = SliceRequest {
        machine_profile: Some(PathBuf::from("/cfg/bad;name.json")),
        ..req
    };
    assert!(matches!(
        build_cli_args(&bad),
        Err(SliceError::InvalidRequest(_))
    ));
}

#[test]
fn native_3mf_round_trip_and_stl_conversion_preserve_mesh_and_metadata() {
    let tmp = Scratch::new("3mf");
    let mesh = MeshData {
        name: Some("cube".into()),
        vertices: vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
    };
    let mut meta = BTreeMap::new();
    meta.insert("Title".into(), "RoundTrip".into());
    let out_3mf = tmp.0.join("sample.3mf");
    write_3mf(&out_3mf, &[mesh], &meta).unwrap();

    let info = read_3mf(&out_3mf).unwrap();
    assert_eq!(info.object_count, 1);
    assert_eq!(info.build_item_count, 1);
    assert_eq!(info.vertex_count, 4);
    assert_eq!(info.triangle_count, 2);
    assert_eq!(
        info.metadata.get("Title").map(String::as_str),
        Some("RoundTrip")
    );
    assert_eq!(info.bounds_mm.unwrap().extents, [10.0, 10.0, 0.0]);

    let stl = tmp.0.join("tetra.stl");
    fs::write(&stl, unit_tetrahedron_stl()).unwrap();
    let converted = tmp.0.join("tetra.3mf");
    let cinfo = stl_to_3mf(&stl, &converted).unwrap();
    assert_eq!(cinfo.triangle_count, 4);
    assert_eq!(cinfo.bounds_mm.unwrap().extents, [10.0, 10.0, 10.0]);
}

#[test]
fn mesh_worker_seals_good_hash_and_refuses_bad_hash() {
    let tmp = Scratch::new("seal");
    let body = tiny_tgz_with_entry();
    let good = sha256_hex(&body);
    let mut m = Manifest {
        version: "0.1.0-1".into(),
        platform_key: "linux-x86_64".into(),
        asset: PlatformAsset {
            url: "https://github.com/blackviperxiii-ui/GrokHub/releases/download/mesh-worker-0.1.0-1/mesh-worker-linux-x86_64.tar.gz".into(),
            size: body.len() as u64,
            sha256: good.clone(),
            format: "tar.gz".into(),
            version: None,
        },
    };
    let entry = download_and_seal(&tmp.0, &m, &BytesFetch(body.clone())).unwrap();
    assert!(entry.is_file());
    assert!(is_sealed(&install_dir(&tmp.0), &good, &m.version));

    let dirty = Scratch::new("bad-hash");
    m.asset.sha256 = "f".repeat(64);
    let err = download_and_seal(&dirty.0, &m, &BytesFetch(body)).unwrap_err();
    assert!(err.contains("checksum") || err.contains("sha256"), "{err}");
    assert!(!is_sealed(
        &install_dir(&dirty.0),
        &m.asset.sha256,
        &m.version
    ));
}

struct ProgressFetch {
    body: Vec<u8>,
    fail: Option<String>,
}

impl Fetch for ProgressFetch {
    fn open(&self, url: &str) -> Result<Vec<u8>, String> {
        self.open_with_progress(url, &mut |_, _| {})
    }

    fn open_with_progress(
        &self,
        _url: &str,
        on: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        if let Some(why) = &self.fail {
            return Err(why.clone());
        }
        let total = self.body.len() as u64;
        let mid = (self.body.len() / 2).max(1) as u64;
        on(mid.min(total), Some(total));
        on(total, Some(total));
        Ok(self.body.clone())
    }
}

#[test]
fn mesh_worker_download_reports_progress_and_refuses_a_short_body() {
    let tmp = Scratch::new("progress");
    let body = tiny_tgz_with_entry();
    let good = sha256_hex(&body);
    let m = Manifest {
        version: "0.1.0-1".into(),
        platform_key: "linux-x86_64".into(),
        asset: PlatformAsset {
            url: "https://github.com/blackviperxiii-ui/GrokHub/releases/download/mesh-worker-0.1.0-1/mesh-worker-linux-x86_64.tar.gz".into(),
            size: body.len() as u64,
            sha256: good,
            format: "tar.gz".into(),
            version: None,
        },
    };
    let mut seen = Vec::new();
    let entry = super::mesh_worker::download_and_seal_progress(
        &tmp.0,
        &m,
        &ProgressFetch {
            body: body.clone(),
            fail: None,
        },
        &mut |p| seen.push((p.received, p.total)),
    )
    .unwrap();
    assert!(entry.is_file());
    assert_eq!(
        seen.last().copied(),
        Some((body.len() as u64, Some(body.len() as u64)))
    );
    assert!(seen.len() >= 2, "{seen:?}");

    let short = Scratch::new("short");
    let mut truncated = m.clone();
    truncated.asset.size = body.len() as u64 + 9;
    let err = super::mesh_worker::download_and_seal(
        &short.0,
        &truncated,
        &ProgressFetch { body, fail: None },
    )
    .unwrap_err();
    assert!(err.contains("bytes"), "{err}");
}

#[test]
fn mesh_worker_download_failure_can_be_retried() {
    let tmp = Scratch::new("retry");
    let body = tiny_tgz_with_entry();
    let good = sha256_hex(&body);
    let m = Manifest {
        version: "0.1.0-1".into(),
        platform_key: "linux-x86_64".into(),
        asset: PlatformAsset {
            url: "https://github.com/blackviperxiii-ui/GrokHub/releases/download/mesh-worker-0.1.0-1/mesh-worker-linux-x86_64.tar.gz".into(),
            size: body.len() as u64,
            sha256: good.clone(),
            format: "tar.gz".into(),
            version: None,
        },
    };
    let err = super::mesh_worker::download_and_seal(
        &tmp.0,
        &m,
        &ProgressFetch {
            body: body.clone(),
            fail: Some("Couldn't download the mesh repair tool (HTTP 404).".into()),
        },
    )
    .unwrap_err();
    assert!(err.contains("404"), "{err}");
    assert!(!is_sealed(&install_dir(&tmp.0), &good, &m.version));

    let entry =
        super::mesh_worker::download_and_seal(&tmp.0, &m, &ProgressFetch { body, fail: None })
            .unwrap();
    assert!(entry.is_file());
    assert!(is_sealed(&install_dir(&tmp.0), &good, &m.version));
}

#[test]
fn unsealed_mesh_worker_is_not_treated_as_installed() {
    let tmp = Scratch::new("unsealed");
    let dir = install_dir(&tmp.0);
    fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(if cfg!(windows) {
        format!("{ENTRY_NAME}.exe")
    } else {
        ENTRY_NAME.to_string()
    });
    fs::write(&exe, b"partial").unwrap();

    if let Some(launch) = super::mesh_worker::launch_without_download(&tmp.0) {
        assert_ne!(launch.program, exe);
    }

    let manifest = super::mesh_worker::manifest_for_host().expect("host mesh worker manifest");
    seal_install(&dir, &manifest.asset.sha256, &manifest.version).unwrap();
    let launch = super::mesh_worker::launch_without_download(&tmp.0).unwrap();
    assert_eq!(launch.program, exe);
}

#[cfg(unix)]
#[test]
fn fake_slicer_runs_and_cancels_cleanly() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    let tmp = Scratch::new("fake-slicer");
    let stl = tmp.0.join("part.stl");
    fs::write(&stl, unit_tetrahedron_stl()).unwrap();
    let seed_3mf = tmp.0.join("seed.3mf");
    stl_to_3mf(&stl, &seed_3mf).unwrap();

    let script = tmp.0.join("fake-orca");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nout=\"\"\nexp=\"\"\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    --outputdir) out=\"$2\"; shift 2;;\n    --export-3mf) exp=\"$2\"; shift 2;;\n    --) shift; break;;\n    *) shift;;\n  esac\ndone\ncp '{}' \"$out/$exp\"\nprintf '{{\"return_code\":0}}' > \"$out/result.json\"\n",
            seed_3mf.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let req = SliceRequest {
        inputs: vec![stl.clone()],
        output_3mf: tmp.0.join("out/sliced.3mf"),
        output_dir: Some(tmp.0.join("out")),
        plate: 0,
        timeout: Duration::from_secs(10),
        ..SliceRequest::default()
    };
    let done = slice_headless(&script, &req, || false).unwrap();
    assert!(done.output_3mf.is_file());
    assert_eq!(done.info.triangle_count, 4);

    let slow = tmp.0.join("slow-orca");
    fs::write(&slow, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let trig = cancel.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        trig.store(true, Ordering::SeqCst);
    });
    let start = Instant::now();
    let err = slice_headless(&slow, &req, || cancel.load(Ordering::SeqCst)).unwrap_err();
    stopper.join().unwrap();
    assert_eq!(err, SliceError::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[cfg(unix)]
#[test]
fn fake_mesh_worker_round_trip_and_cancel() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    let tmp = Scratch::new("fake-worker");
    let worker = tmp.0.join("worker");
    fs::write(
        &worker,
        "#!/bin/sh\nprintf '{\"jsonrpc\":\"2.0\",\"method\":\"ready\"}\\n'\nwhile IFS= read -r line; do\n  case \"$line\" in\n    *\"\\\"method\\\":\\\"inspect\\\"\"*)\n      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"vertex_count\":8,\"face_count\":12,\"is_watertight\":true,\"is_winding_consistent\":true,\"euler_number\":2,\"volume_mm3\":1000.0,\"surface_area_mm2\":600.0,\"bounds_mm\":{\"min\":[0,0,0],\"max\":[10,10,10],\"extents\":[10,10,10]},\"fits_build_volume\":true,\"overhang_face_count\":0,\"overhang_area_ratio\":0.0,\"needs_supports\":false}}\\n' \"$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\"\n      ;;\n    *\"\\\"method\\\":\\\"repair\\\"\"*)\n      sleep 30\n      ;;\n    *\"\\\"method\\\":\\\"shutdown\\\"\"*)\n      printf '{\"jsonrpc\":\"2.0\",\"id\":%s,\"result\":{\"ok\":true}}\\n' \"$(printf '%s' \"$line\" | sed -n 's/.*\"id\":\\([0-9]*\\).*/\\1/p')\"\n      exit 0\n      ;;\n  esac\ndone\n",
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();

    let mut client =
        MeshWorkerClient::spawn(&WorkerLaunch::binary(worker), Duration::from_secs(5)).unwrap();
    let info = client
        .inspect(
            &tmp.0.join("a.stl"),
            [250.0, 250.0, 250.0],
            45.0,
            Duration::from_secs(5),
            || false,
        )
        .unwrap();
    assert!(info.is_watertight);
    assert_eq!(info.volume_mm3, 1000.0);

    let cancel = Arc::new(AtomicBool::new(false));
    let trig = cancel.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        trig.store(true, Ordering::SeqCst);
    });
    let start = Instant::now();
    let err = client
        .repair(
            &tmp.0.join("a.stl"),
            &tmp.0.join("b.stl"),
            Duration::from_secs(30),
            || cancel.load(Ordering::SeqCst),
        )
        .unwrap_err();
    stopper.join().unwrap();
    assert_eq!(err, super::mesh_worker::WorkerError::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
#[ignore = "requires NYX_TEST_ORCA_BIN and NYX_TEST_ORCA_PROFILES"]
fn live_orcaslicer_creality_slice_and_3mf_read() {
    let bin = PathBuf::from(std::env::var("NYX_TEST_ORCA_BIN").expect("NYX_TEST_ORCA_BIN"));
    let profiles =
        PathBuf::from(std::env::var("NYX_TEST_ORCA_PROFILES").expect("NYX_TEST_ORCA_PROFILES"));
    let sample_stl =
        PathBuf::from(std::env::var("NYX_TEST_SAMPLE_STL").expect("NYX_TEST_SAMPLE_STL"));
    let tmp = Scratch::new("live-orca");
    let req = SliceRequest {
        inputs: vec![sample_stl],
        output_3mf: tmp.0.join("out/sliced.3mf"),
        output_dir: Some(tmp.0.join("out")),
        machine_profile: Some(profiles.join("machine.json")),
        process_profile: Some(profiles.join("process.json")),
        filament_profiles: vec![profiles.join("filament.json")],
        plate: 0,
        arrange: Some(true),
        timeout: Duration::from_secs(120),
        ..SliceRequest::default()
    };
    let done = slice_headless(&bin, &req, || false).expect("live slice");
    println!(
        "live slice: objects={} build_items={} verts={} tris={} gcode={:?} job_facts={:?}",
        done.info.object_count,
        done.info.build_item_count,
        done.info.vertex_count,
        done.info.triangle_count,
        done.info.gcode_entries,
        done.info.job_facts
    );
    assert!(done.output_3mf.is_file());
    assert_eq!(done.info.triangle_count, 12);
    assert!(done.info.vertex_count > 0);
    assert!(done.info.bounds_mm.is_some());
    assert!(!done.info.gcode_entries.is_empty());
    assert!(done.info.job_facts.is_some());
}

#[test]
#[ignore = "requires NYX_TEST_MESH_PYTHON and NYX_TEST_BROKEN_STL"]
fn live_mesh_worker_repair_and_split() {
    let py = PathBuf::from(std::env::var("NYX_TEST_MESH_PYTHON").expect("NYX_TEST_MESH_PYTHON"));
    let broken = PathBuf::from(std::env::var("NYX_TEST_BROKEN_STL").expect("NYX_TEST_BROKEN_STL"));
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let tmp = Scratch::new("live-worker");

    let mut client = MeshWorkerClient::spawn(
        &WorkerLaunch::python_dev(&py, &repo_root),
        Duration::from_secs(15),
    )
    .expect("spawn python mesh worker");

    let repaired_path = tmp.0.join("repaired.stl");
    let rep = client
        .repair(&broken, &repaired_path, Duration::from_secs(30), || false)
        .expect("repair");
    println!(
        "live repair: watertight={} vol={:.2} faces={}",
        rep.is_watertight, rep.volume_mm3, rep.face_count
    );
    assert!(rep.is_watertight);
    assert!(rep.volume_mm3 > 7900.0);

    let split_req = super::mesh_worker::SplitRequest {
        input_path: repaired_path.clone(),
        output_dir: tmp.0.join("split"),
        plane_origin: [10.0, 10.0, 10.0],
        plane_normal: [0.0, 0.0, 1.0],
        add_dowels: true,
        dowel_diameter_mm: 4.0,
        dowel_depth_mm: 6.0,
        dowel_clearance_mm: 0.2,
        dowel_count: 2,
        format: "stl".into(),
    };
    let split = client
        .plane_split(&split_req, Duration::from_secs(30), || false)
        .expect("plane_split");
    println!(
        "live split: dowels={} a_wt={} a_vol={:.2} b_wt={} b_vol={:.2}",
        split.dowels_added,
        split.part_a.is_watertight,
        split.part_a.volume_mm3,
        split.part_b.is_watertight,
        split.part_b.volume_mm3
    );
    assert!(split.dowels_added >= 1);
    assert!(split.part_a.is_watertight && split.part_a.volume_mm3 > 0.0);
    assert!(split.part_b.is_watertight && split.part_b.volume_mm3 > 0.0);

    let chk = client
        .check(
            &repaired_path,
            [250.0, 250.0, 250.0],
            45.0,
            Duration::from_secs(15),
            || false,
        )
        .expect("check");
    assert!(chk.ok);

    client.shutdown();
}

#[test]
fn bundled_creality_profiles_prepare_isolated_cli_request() {
    use super::profiles::CrealityProfiles;
    let c = CrealityProfiles::bundled().unwrap();
    let resolved = c.resolve("Creality K2 Plus 0.4 nozzle", None, &[]).unwrap();
    let tmp = Scratch::new("bundled-profiles");
    let dir = tmp.0.join("fresh");
    let mut req = SliceRequest {
        inputs: vec![tmp.0.join("input.stl")],
        output_3mf: tmp.0.join("out/sliced.3mf"),
        ..SliceRequest::default()
    };
    resolved.prepare_slice(&mut req, &dir).unwrap();
    let machine: serde_json::Value =
        serde_json::from_slice(&fs::read(req.machine_profile.as_ref().unwrap()).unwrap()).unwrap();
    assert_eq!(machine["printer_model"], "Creality K2 Plus");
    assert!(machine.get("inherits").is_none());
    assert_eq!(req.datadir, Some(dir.join("orca-data")));
    assert_eq!(req.filament_profiles, vec![dir.join("filament-0.json")]);
    let args = build_cli_args(&req).unwrap();
    assert!(args.iter().any(|a| a == "--load-settings"));
    assert!(args.iter().any(|a| a == "--load-filaments"));
    assert!(args.iter().any(|a| a == "--datadir"));
    assert!(resolved.prepare_slice(&mut req, &dir).is_err());
    assert!(resolved
        .prepare_slice(&mut req, PathBuf::from("relative").as_path())
        .is_err());
    assert!(resolved
        .prepare_slice(&mut req, &tmp.0.join("unsafe;name"))
        .is_err());
}

#[test]
#[ignore = "requires pinned NYX_TEST_ORCA_BIN and NYX_TEST_SAMPLE_STL"]
fn live_bundled_k2_plus_profile_slice() {
    use super::profiles::CrealityProfiles;
    use std::io::Read;
    let bin = PathBuf::from(std::env::var("NYX_TEST_ORCA_BIN").expect("NYX_TEST_ORCA_BIN"));
    let sample = PathBuf::from(std::env::var("NYX_TEST_SAMPLE_STL").expect("NYX_TEST_SAMPLE_STL"));
    let tmp = Scratch::new("bundled-live-orca");
    let c = CrealityProfiles::bundled().unwrap();
    let resolved = c.resolve("Creality K2 Plus 0.4 nozzle", None, &[]).unwrap();
    let mut req = SliceRequest {
        inputs: vec![sample],
        output_3mf: tmp.0.join("out/sliced.3mf"),
        arrange: Some(true),
        timeout: Duration::from_secs(120),
        ..SliceRequest::default()
    };
    resolved
        .prepare_slice(&mut req, &tmp.0.join("profiles"))
        .unwrap();
    let done = slice_headless(&bin, &req, || false).expect("live bundle slice");
    assert_eq!(done.info.triangle_count, 12);
    assert!(done.info.job_facts.is_some());
    assert!(!done.info.gcode_entries.is_empty());
    let mut zip = zip::ZipArchive::new(fs::File::open(&done.output_3mf).unwrap()).unwrap();
    let mut settings = String::new();
    zip.by_name("Metadata/project_settings.config")
        .unwrap()
        .read_to_string(&mut settings)
        .unwrap();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(settings["printer_model"], "Creality K2 Plus");
    assert_eq!(
        settings["printer_settings_id"],
        "Creality K2 Plus 0.4 nozzle"
    );
    assert_eq!(
        settings["print_settings_id"],
        "0.16mm Optimal @Creality K2 Plus 0.4 nozzle"
    );
    assert_eq!(
        settings["filament_settings_id"],
        serde_json::json!(["Generic PLA @K2 Plus-all"])
    );
    assert_eq!(settings["printable_height"], "350");
    assert_eq!(settings["layer_height"], "0.16");
    assert_eq!(settings["nozzle_temperature"], serde_json::json!(["220"]));
    println!(
        "K2 Plus: {} triangles, {:?}, {:?}",
        done.info.triangle_count, done.info.gcode_entries, done.info.job_facts
    );
}

/// What the Slicer tab sends: tuned presets, with progress and estimates.
#[test]
#[ignore = "requires pinned NYX_TEST_ORCA_BIN and NYX_TEST_SAMPLE_STL"]
fn live_tuned_slice_reports_progress_and_estimates() {
    use super::profiles::{CrealityProfiles, Purpose, Tuning, DEFAULT_MACHINE};
    use super::slicer::{read_estimates, slice_with_progress};
    use std::io::Read;
    let bin = PathBuf::from(std::env::var("NYX_TEST_ORCA_BIN").expect("NYX_TEST_ORCA_BIN"));
    let sample = PathBuf::from(std::env::var("NYX_TEST_SAMPLE_STL").expect("NYX_TEST_SAMPLE_STL"));
    let tmp = Scratch::new("tuned-live-orca");
    let c = CrealityProfiles::bundled().unwrap();
    let (process, filament) = c.starting_presets(DEFAULT_MACHINE);
    let mut resolved = c
        .resolve(DEFAULT_MACHINE, process, &[filament.unwrap()])
        .unwrap();
    let tuning = Tuning {
        purpose: Purpose::Functional,
        supports: true,
        brim: true,
        ..Tuning::default()
    };
    resolved.tune(tuning, &[Some(0.036)]).unwrap();
    let mut req = SliceRequest {
        inputs: vec![sample],
        output_3mf: tmp.0.join("out/sliced.3mf"),
        arrange: Some(true),
        ..SliceRequest::default()
    };
    resolved
        .prepare_slice(&mut req, &tmp.0.join("profiles"))
        .unwrap();
    let mut seen = Vec::new();
    let done = slice_with_progress(&bin, &req, || false, &mut |p| seen.push(p)).expect("slice");
    println!("progress: {seen:?}");
    assert!(seen.len() > 3);
    assert!(seen.windows(2).all(|w| w[0].percent <= w[1].percent));
    assert_eq!(seen.last().unwrap().percent, 100);

    let mut zip = zip::ZipArchive::new(fs::File::open(&done.output_3mf).unwrap()).unwrap();
    let mut settings = String::new();
    zip.by_name("Metadata/project_settings.config")
        .unwrap()
        .read_to_string(&mut settings)
        .unwrap();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
    for (key, value) in [
        ("wall_loops", "6"),
        ("sparse_infill_density", "30%"),
        ("enable_support", "1"),
        ("support_top_z_distance", "0.4"),
        ("brim_type", "outer_only"),
        ("brim_object_gap", "0.15"),
    ] {
        assert_eq!(settings[key], value, "{key}");
    }
    assert_eq!(settings["pressure_advance"], serde_json::json!(["0.036"]));
    assert!(done.info.job_facts.as_ref().unwrap().manual_pa);

    let plates = read_estimates(&done.output_3mf).unwrap();
    println!("estimates: {plates:?}");
    assert_eq!(plates.len(), 1);
    assert!(plates[0].prediction_s.unwrap() > 60.0);
    assert_eq!(plates[0].filaments.len(), 1);
    assert!(plates[0].filaments[0].grams.unwrap() > 0.5);
}

#[test]
fn the_worker_download_asks_the_guard_before_it_connects() {
    use crate::matter_sidecar::Fetch;
    let asked = std::sync::Mutex::new(Vec::new());
    let fetch = super::mesh_worker::HttpFetch(|hop: &str| {
        asked.lock().unwrap().push(hop.to_string());
        Err("not sent: the net log is full".to_string())
    });
    let url = super::mesh_worker::manifest_for_host().unwrap().asset.url;
    assert_eq!(
        fetch.open(&url).unwrap_err(),
        "not sent: the net log is full"
    );
    assert_eq!(*asked.lock().unwrap(), [url]);
    // A host off the list never gets as far as the guard.
    assert!(fetch.open("https://example.org/worker.zip").is_err());
    assert_eq!(asked.lock().unwrap().len(), 1);
}
