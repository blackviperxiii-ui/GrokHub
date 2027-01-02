use std::fs;
use std::path::{Path, PathBuf};

use super::split::{
    split_oversized, HostDrivers, SplitDrivers, SplitJob, SplitOutcome, SplitPart, SplitRoute,
    FALLBACK_ORDER,
};
use super::WorkerLaunch;
use crate::test_support::mesh_worker::{python_with_mesh_packages, FakeWorker};
use crate::test_support::TEST_BED_MM;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-split-{label}-{}-{}",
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

fn ascii_box(path: &Path, sx: f64, sy: f64, sz: f64) {
    let v = [
        [0.0, 0.0, 0.0],
        [sx, 0.0, 0.0],
        [sx, sy, 0.0],
        [0.0, sy, 0.0],
        [0.0, 0.0, sz],
        [sx, 0.0, sz],
        [sx, sy, sz],
        [0.0, sy, sz],
    ];
    let faces = [
        [0, 1, 2],
        [0, 2, 3],
        [4, 6, 5],
        [4, 7, 6],
        [0, 4, 5],
        [0, 5, 1],
        [1, 5, 6],
        [1, 6, 2],
        [2, 6, 7],
        [2, 7, 3],
        [3, 7, 4],
        [3, 4, 0],
    ];
    let mut out = String::from("solid box\n");
    for f in faces {
        out.push_str("  facet normal 0 0 0\n    outer loop\n");
        for i in f {
            out.push_str(&format!(
                "      vertex {} {} {}\n",
                v[i][0], v[i][1], v[i][2]
            ));
        }
        out.push_str("    endloop\n  endfacet\n");
    }
    out.push_str("endsolid box\n");
    fs::write(path, out).unwrap();
}

fn fitting_part(path: PathBuf) -> SplitPart {
    SplitPart {
        path,
        extents_mm: [10.0, 10.0, 10.0],
        fits: true,
    }
}

struct Scripted {
    log: Vec<SplitRoute>,
    designer: Option<SplitOutcome>,
    orca: Option<SplitOutcome>,
    manifold: Option<SplitOutcome>,
    easy: Option<SplitOutcome>,
}

impl SplitDrivers for Scripted {
    fn designer(&mut self, _job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        self.log.push(SplitRoute::DesignerPresplit);
        Ok(self.designer.clone())
    }
    fn orca(&mut self, _job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        self.log.push(SplitRoute::OrcaExportParts);
        Ok(self.orca.clone())
    }
    fn manifold(&mut self, _job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        self.log.push(SplitRoute::ManifoldPlane);
        Ok(self.manifold.clone())
    }
    fn easy_slice(&mut self, _job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        self.log.push(SplitRoute::EasySlicePrint);
        Ok(self.easy.clone())
    }
}

fn oversized_job(tmp: &Scratch) -> SplitJob {
    let input = tmp.0.join("oversized.stl");
    ascii_box(&input, 400.0, 40.0, 40.0);
    SplitJob::new(input, tmp.0.join("out"), tmp.0.join("config"), TEST_BED_MM)
}

fn outcome(route: SplitRoute, connectors: usize) -> SplitOutcome {
    SplitOutcome {
        route,
        skipped: Vec::new(),
        parts: vec![
            fitting_part(PathBuf::from("a.stl")),
            fitting_part(PathBuf::from("b.stl")),
        ],
        connectors,
        copilot: None,
        purchased: false,
    }
}

#[test]
fn fallback_order_is_designer_orca_manifold_easyslice_cleave() {
    assert_eq!(
        FALLBACK_ORDER,
        [
            SplitRoute::DesignerPresplit,
            SplitRoute::OrcaExportParts,
            SplitRoute::ManifoldPlane,
            SplitRoute::EasySlicePrint,
            SplitRoute::CleaveCopilot,
        ]
    );
}

#[test]
fn designer_presplit_wins_before_later_routes() {
    let tmp = Scratch::new("designer");
    let job = oversized_job(&tmp);
    let mut drivers = Scripted {
        log: Vec::new(),
        designer: Some(outcome(SplitRoute::DesignerPresplit, 0)),
        orca: Some(outcome(SplitRoute::OrcaExportParts, 0)),
        manifold: Some(outcome(SplitRoute::ManifoldPlane, 2)),
        easy: Some(outcome(SplitRoute::EasySlicePrint, 2)),
    };
    let got = split_oversized(&job, &mut drivers).unwrap();
    assert_eq!(got.route, SplitRoute::DesignerPresplit);
    assert_eq!(drivers.log, vec![SplitRoute::DesignerPresplit]);
    assert!(!got.purchased);
}

#[test]
fn missing_earlier_routes_falls_through_to_manifold() {
    let tmp = Scratch::new("manifold");
    let job = oversized_job(&tmp);
    let mut drivers = Scripted {
        log: Vec::new(),
        designer: None,
        orca: None,
        manifold: Some(outcome(SplitRoute::ManifoldPlane, 2)),
        easy: Some(outcome(SplitRoute::EasySlicePrint, 2)),
    };
    let got = split_oversized(&job, &mut drivers).unwrap();
    assert_eq!(got.route, SplitRoute::ManifoldPlane);
    assert_eq!(got.connectors, 2);
    assert_eq!(
        drivers.log,
        vec![
            SplitRoute::DesignerPresplit,
            SplitRoute::OrcaExportParts,
            SplitRoute::ManifoldPlane,
        ]
    );
    assert_eq!(got.skipped[0].route, SplitRoute::DesignerPresplit);
    assert_eq!(got.skipped[1].route, SplitRoute::OrcaExportParts);
}

#[test]
fn manifold_failure_tries_easyslice_then_cleave_without_purchase() {
    let tmp = Scratch::new("cleave");
    let job = oversized_job(&tmp);
    let mut drivers = Scripted {
        log: Vec::new(),
        designer: None,
        orca: None,
        manifold: None,
        easy: None,
    };
    let got = split_oversized(&job, &mut drivers).unwrap();
    assert_eq!(got.route, SplitRoute::CleaveCopilot);
    assert!(!got.purchased);
    let text = got.copilot.expect("copilot text");
    assert!(text.contains("will not buy Cleave"), "{text}");
    assert_eq!(
        drivers.log,
        vec![
            SplitRoute::DesignerPresplit,
            SplitRoute::OrcaExportParts,
            SplitRoute::ManifoldPlane,
            SplitRoute::EasySlicePrint,
        ]
    );
}

#[test]
fn host_designer_parts_are_used_when_each_file_fits() {
    let tmp = Scratch::new("host-designer");
    let input = tmp.0.join("figure.stl");
    ascii_box(&input, 400.0, 40.0, 40.0);
    ascii_box(&tmp.0.join("figure_part1.stl"), 40.0, 40.0, 40.0);
    ascii_box(&tmp.0.join("figure_part2.stl"), 40.0, 40.0, 40.0);
    let job = SplitJob::new(input, tmp.0.join("out"), tmp.0.join("config"), TEST_BED_MM);
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::DesignerPresplit);
    assert_eq!(got.parts.len(), 2);
    assert!(got.parts.iter().all(|p| p.fits));
}

/// The other end of the stand-in worker below.
#[test]
fn fake_mesh_worker_child() {
    crate::test_support::mesh_worker::serve_if_child();
}

#[test]
fn host_manifold_takes_the_parts_a_mesh_worker_made() {
    let tmp = Scratch::new("host-fake-worker");
    let mut job = oversized_job(&tmp);
    let worker = FakeWorker {
        watertight: true,
        volume_mm3: 640_000.0,
        extents_mm: [400.0, 40.0, 40.0],
    };
    job.mesh_launch = Some(worker.launch("print3d::split_tests::fake_mesh_worker_child"));
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::ManifoldPlane);
    assert_eq!((got.parts.len(), got.connectors), (2, 2));
    assert!(got
        .parts
        .iter()
        .all(|part| part.fits && part.path.is_file()));
    assert_eq!(got.not_split(), None);
}

fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_below(&path));
        } else {
            found.push(path);
        }
    }
    found.sort();
    found
}

fn fake_worker_job(tmp: &Scratch) -> SplitJob {
    let mut job = oversized_job(tmp);
    let worker = FakeWorker {
        watertight: true,
        volume_mm3: 640_000.0,
        extents_mm: [400.0, 40.0, 40.0],
    };
    job.mesh_launch = Some(worker.launch("print3d::split_tests::fake_mesh_worker_child"));
    job
}

#[test]
fn a_new_split_replaces_earlier_parts_and_leaves_no_working_files() {
    let tmp = Scratch::new("resplit");
    let job = fake_worker_job(&tmp);
    let out = job.output_dir.join("manifold");
    fs::create_dir_all(out.join("_work")).unwrap();
    fs::write(out.join("part_9.stl"), "old").unwrap();
    fs::write(out.join("_work").join("old.stl"), "old").unwrap();

    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    let parts = vec![out.join("part_1.stl"), out.join("part_2.stl")];
    assert_eq!(
        got.parts.iter().map(|p| p.path.clone()).collect::<Vec<_>>(),
        parts
    );
    assert_eq!(files_below(&job.output_dir), parts);
    assert!(!out.join("_work").exists());
}

#[test]
fn a_failed_split_keeps_the_earlier_parts() {
    let tmp = Scratch::new("resplit-failed");
    let mut job = fake_worker_job(&tmp);
    // The stand-in worker's 175 mm parts don't fit this bed.
    job.build_volume_mm = [100.0; 3];
    let old = job.output_dir.join("manifold").join("part_9.stl");
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, "old").unwrap();

    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::CleaveCopilot);
    assert_eq!(files_below(&job.output_dir), vec![old]);
}

#[test]
fn splitting_a_part_inside_its_own_output_keeps_that_part() {
    let tmp = Scratch::new("resplit-inside");
    let mut job = fake_worker_job(&tmp);
    let out = job.output_dir.join("manifold");
    fs::create_dir_all(&out).unwrap();
    let input = out.join("manifold.stl");
    fs::copy(&job.input, &input).unwrap();
    job.input = input.clone();

    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::ManifoldPlane);
    assert_eq!(
        files_below(&job.output_dir),
        vec![input, out.join("part_1.stl"), out.join("part_2.stl")]
    );
}

#[test]
fn a_split_with_no_tool_installed_says_why() {
    let tmp = Scratch::new("no-tools");
    let got = split_oversized(&oversized_job(&tmp), &mut HostDrivers).unwrap();
    assert_eq!(
        got.not_split().unwrap(),
        "Nothing was split: no designer pre-split files that each fit; OrcaSlicer is not installed; the mesh repair tool is not installed; Blender is not installed."
    );
}

/// The real worker on a real mesh. It needs Python with the worker's own
/// packages, so without them the run says so and stops.
#[test]
fn host_manifold_splits_oversized_bar_with_connectors() {
    let Some(py) = python_with_mesh_packages() else {
        eprintln!("skipped: no Python with trimesh, manifold3d and numpy on PATH");
        return;
    };
    let tmp = Scratch::new("host-manifold");
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut job = oversized_job(&tmp);
    job.mesh_launch = Some(WorkerLaunch::python_dev(&py, &repo));
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::ManifoldPlane);
    assert!(got.parts.len() >= 2, "{}", got.parts.len());
    assert!(got.connectors >= 1, "connectors={}", got.connectors);
    for part in &got.parts {
        assert!(part.path.is_file(), "{}", part.path.display());
        assert!(part.extents_mm[0] <= TEST_BED_MM[0]);
        assert!(part.extents_mm[1] <= TEST_BED_MM[1]);
        assert!(part.extents_mm[2] <= TEST_BED_MM[2]);
        assert!(part.fits);
    }
    let mut parts: Vec<PathBuf> = got.parts.iter().map(|p| p.path.clone()).collect();
    parts.sort();
    assert_eq!(files_below(&job.output_dir), parts);
    assert!(!got.purchased);
}

/// A quarter turn about Z: X becomes Y.
const QUARTER_TURN: [f64; 12] = [0., 1., 0., -1., 0., 0., 0., 0., 1., 100., 0., 0.];

#[test]
fn a_posed_model_is_measured_in_its_pose() {
    let tmp = Scratch::new("posed-fit");
    let stl = tmp.0.join("bar.stl");
    ascii_box(&stl, 300.0, 40.0, 20.0);
    let threemf = tmp.0.join("bar.3mf");
    super::threemf::stl_to_3mf(&stl, &threemf).unwrap();
    for input in [stl, threemf] {
        let before = fs::read(&input).unwrap();
        let mut job = SplitJob::new(
            input.clone(),
            tmp.0.join("out"),
            tmp.0.join("config"),
            [200.0, 320.0, 100.0],
        );
        let saved = split_oversized(&job, &mut HostDrivers).unwrap();
        assert_eq!(saved.route, SplitRoute::CleaveCopilot);

        job.pose = Some(QUARTER_TURN);
        let posed = split_oversized(&job, &mut HostDrivers).unwrap();
        assert_eq!(posed.route, SplitRoute::AlreadyFits);
        assert_eq!(posed.parts[0].extents_mm, [40.0, 300.0, 20.0]);
        assert_eq!(posed.parts[0].path, input);
        assert_eq!(fs::read(&input).unwrap(), before);

        job.pose = Some([0.0; 12]);
        assert_eq!(
            split_oversized(&job, &mut HostDrivers).unwrap_err(),
            "The transform must keep the model's size and orientation valid."
        );
    }
}

#[test]
fn a_posed_split_still_knows_where_the_model_is_saved() {
    let tmp = Scratch::new("posed-saved");
    let input = tmp.0.join("figure.stl");
    ascii_box(&input, 400.0, 40.0, 40.0);
    ascii_box(&tmp.0.join("figure_part1.stl"), 40.0, 40.0, 40.0);
    ascii_box(&tmp.0.join("figure_part2.stl"), 40.0, 40.0, 40.0);
    let mut job = SplitJob::new(input, tmp.0.join("out"), tmp.0.join("config"), TEST_BED_MM);
    job.pose = Some(QUARTER_TURN);
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::DesignerPresplit);

    let mut job = fake_worker_job(&tmp);
    let out = job.output_dir.join("manifold");
    fs::create_dir_all(&out).unwrap();
    let input = out.join("manifold.stl");
    fs::copy(&job.input, &input).unwrap();
    job.input = input.clone();
    job.pose = Some(QUARTER_TURN);
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::ManifoldPlane);
    assert_eq!(
        files_below(&job.output_dir),
        vec![input, out.join("part_1.stl"), out.join("part_2.stl")]
    );
}

#[test]
fn host_manifold_cuts_the_model_in_its_pose() {
    let Some(py) = python_with_mesh_packages() else {
        eprintln!("skipped: no Python with trimesh, manifold3d and numpy on PATH");
        return;
    };
    let tmp = Scratch::new("posed-manifold");
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let stl = tmp.0.join("bar.stl");
    ascii_box(&stl, 200.0, 40.0, 30.0);
    let threemf = tmp.0.join("bar.3mf");
    super::threemf::stl_to_3mf(&stl, &threemf).unwrap();
    for (n, input) in [stl, threemf].into_iter().enumerate() {
        let mut job = SplitJob::new(
            input,
            tmp.0.join(format!("out{n}")),
            tmp.0.join("config"),
            TEST_BED_MM,
        );
        job.mesh_launch = Some(WorkerLaunch::python_dev(&py, &repo));
        // Twice the size, turned a quarter: 80 x 400 x 60 mm.
        job.pose = Some([0., 2., 0., -2., 0., 0., 0., 0., 2., 0., 0., 0.]);
        let got = split_oversized(&job, &mut HostDrivers).unwrap();
        assert_eq!(got.route, SplitRoute::ManifoldPlane);
        assert_eq!(got.parts.len(), 2);
        for part in &got.parts {
            let [x, y, z] = part.extents_mm;
            assert!((x - 80.0).abs() < 0.01, "{x}");
            assert!((z - 60.0).abs() < 0.01, "{z}");
            assert!((199.0..220.0).contains(&y), "{y}");
        }
    }
}
