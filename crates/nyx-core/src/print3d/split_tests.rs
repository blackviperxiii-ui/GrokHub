use std::fs;
use std::path::{Path, PathBuf};

use super::split::{
    split_oversized, HostDrivers, SplitDrivers, SplitJob, SplitOutcome, SplitPart, SplitRoute,
    FALLBACK_ORDER, K2_PLUS_BUILD_MM,
};
use super::WorkerLaunch;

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
    SplitJob::k2_plus(input, tmp.0.join("out"), tmp.0.join("config"))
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
    let job = SplitJob::k2_plus(input, tmp.0.join("out"), tmp.0.join("config"));
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::DesignerPresplit);
    assert_eq!(got.parts.len(), 2);
    assert!(got.parts.iter().all(|p| p.fits));
}

#[test]
fn host_manifold_splits_oversized_bar_with_connectors() {
    let tmp = Scratch::new("host-manifold");
    let input = tmp.0.join("bar.stl");
    let py = PathBuf::from("python3");
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bar_py = tmp.0.join("make_bar.py");
    fs::write(
        &bar_py,
        "import trimesh,sys\ntrimesh.creation.box(extents=[400.0,40.0,40.0]).export(sys.argv[1])\n",
    )
    .unwrap();
    let status = std::process::Command::new(&py)
        .args([bar_py.to_str().unwrap(), input.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success(), "python3 must write the oversized fixture");

    let mut job = SplitJob::k2_plus(input, tmp.0.join("out"), tmp.0.join("config"));
    job.mesh_launch = Some(WorkerLaunch::python_dev(&py, &repo));
    let got = split_oversized(&job, &mut HostDrivers).unwrap();
    assert_eq!(got.route, SplitRoute::ManifoldPlane);
    assert!(got.parts.len() >= 2, "{}", got.parts.len());
    assert!(got.connectors >= 1, "connectors={}", got.connectors);
    for part in &got.parts {
        assert!(part.path.is_file(), "{}", part.path.display());
        assert!(part.extents_mm[0] <= K2_PLUS_BUILD_MM[0]);
        assert!(part.extents_mm[1] <= K2_PLUS_BUILD_MM[1]);
        assert!(part.extents_mm[2] <= K2_PLUS_BUILD_MM[2]);
        assert!(part.fits);
    }
    assert!(!got.purchased);
}
