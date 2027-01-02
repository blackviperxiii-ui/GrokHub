//! Split models that exceed a printer build volume.
//!
//! Fallback order: designer pre-split, OrcaSlicer object export, manifold3d
//! plane split with dowels, EasySlice Print through Blender, then Cleave as a
//! live GUI co-pilot. Cleave is never purchased and is not required.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::proc_util::{capture_cancellable, command, CaptureOutcome};
use crate::runtime_download::find_on_path;

use super::mesh_worker::{MeshWorkerClient, WorkerLaunch};
use super::plate::{self, PlateMatrix, Scratch};
use super::slicer::{cli_path, export_stls, installed as orca_installed};
use super::threemf::{read_3mf, read_stl, MeshData};

/// PLA pin/socket clearance on each side.
pub const PLA_DOWEL_CLEARANCE_MM: f64 = 0.2;

const EASY_SLICE_SCRIPT: &str = include_str!("../../../../sidecars/blender/easy_slice_split.py");

/// One step in the oversized-model fallback list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitRoute {
    AlreadyFits,
    DesignerPresplit,
    OrcaExportParts,
    ManifoldPlane,
    EasySlicePrint,
    CleaveCopilot,
}

/// Routes tried after a model is known not to fit, in order.
pub const FALLBACK_ORDER: [SplitRoute; 5] = [
    SplitRoute::DesignerPresplit,
    SplitRoute::OrcaExportParts,
    SplitRoute::ManifoldPlane,
    SplitRoute::EasySlicePrint,
    SplitRoute::CleaveCopilot,
];

/// Why a route was skipped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSkip {
    pub route: SplitRoute,
    pub reason: String,
}

/// One printable part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitPart {
    pub path: PathBuf,
    pub extents_mm: [f64; 3],
    pub fits: bool,
}

/// Result of one split attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitOutcome {
    pub route: SplitRoute,
    pub skipped: Vec<RouteSkip>,
    pub parts: Vec<SplitPart>,
    pub connectors: usize,
    pub copilot: Option<String>,
    pub purchased: bool,
}

impl SplitOutcome {
    /// Why there are no parts, for a person who asked for a split. `None`
    /// when there are some.
    pub fn not_split(&self) -> Option<String> {
        if !self.parts.is_empty() {
            return None;
        }
        let why: Vec<&str> = self.skipped.iter().map(|s| s.reason.as_str()).collect();
        Some(format!("Nothing was split: {}.", why.join("; ")))
    }
}

/// Inputs for [`split_oversized`].
#[derive(Debug, Clone)]
pub struct SplitJob {
    pub input: PathBuf,
    pub output_dir: PathBuf,
    pub build_volume_mm: [f64; 3],
    pub config_dir: PathBuf,
    pub mesh_launch: Option<WorkerLaunch>,
    pub blender: Option<PathBuf>,
    pub easy_slice_zip: Option<PathBuf>,
    pub orca: Option<PathBuf>,
    /// How the viewport turned and scaled the model. The split cuts a copy
    /// in that pose and leaves `input` as it is.
    pub pose: Option<PlateMatrix>,
    /// The saved model, while `input` is its posed copy.
    saved: Option<PathBuf>,
}

impl SplitJob {
    pub fn new(
        input: PathBuf,
        output_dir: PathBuf,
        config_dir: PathBuf,
        build_volume_mm: [f64; 3],
    ) -> Self {
        Self {
            input,
            output_dir,
            build_volume_mm,
            config_dir,
            mesh_launch: None,
            blender: None,
            easy_slice_zip: None,
            orca: None,
            pose: None,
            saved: None,
        }
    }

    fn saved(&self) -> &Path {
        self.saved.as_deref().unwrap_or(&self.input)
    }
}

/// Tool backends. Tests inject fakes; production uses [`HostDrivers`].
pub trait SplitDrivers {
    fn designer(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String>;
    fn orca(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String>;
    fn manifold(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String>;
    fn easy_slice(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String>;
}

/// Real filesystem and process backends.
pub struct HostDrivers;

/// Split `job.input` so every part fits `job.build_volume_mm`.
pub fn split_oversized(
    job: &SplitJob,
    drivers: &mut dyn SplitDrivers,
) -> Result<SplitOutcome, String> {
    let Some(pose) = job.pose.filter(|_| !job.input.is_dir()) else {
        return split_as_is(job, drivers);
    };
    let scratch = Scratch::new()?;
    let name = job.input.file_name().unwrap_or_default();
    let copy = scratch.0.join(name);
    fs::write(&copy, plate::posed_bytes(&job.input, &pose)?)
        .map_err(|e| format!("write posed model: {e}"))?;
    let posed = SplitJob {
        input: copy,
        pose: None,
        saved: Some(job.input.clone()),
        ..job.clone()
    };
    split_as_is(&posed, drivers)
}

fn split_as_is(job: &SplitJob, drivers: &mut dyn SplitDrivers) -> Result<SplitOutcome, String> {
    fs::create_dir_all(&job.output_dir).map_err(|e| format!("create split dir: {e}"))?;
    if let Some(outcome) = already_fits(job)? {
        return Ok(outcome);
    }

    let mut skipped = Vec::new();
    for route in FALLBACK_ORDER {
        let attempt = match route {
            SplitRoute::DesignerPresplit => drivers.designer(job),
            SplitRoute::OrcaExportParts => drivers.orca(job),
            SplitRoute::ManifoldPlane => drivers.manifold(job),
            SplitRoute::EasySlicePrint => drivers.easy_slice(job),
            SplitRoute::CleaveCopilot => Ok(Some(cleave_copilot(job, skipped.clone()))),
            SplitRoute::AlreadyFits => Ok(None),
        }?;
        match attempt {
            Some(mut outcome) => {
                outcome.skipped = skipped.clone();
                outcome.purchased = false;
                if parts_fit(&outcome.parts, job.build_volume_mm)
                    || outcome.route == SplitRoute::CleaveCopilot
                {
                    return Ok(outcome);
                }
                skipped.push(RouteSkip {
                    route,
                    reason: "route produced a part that still exceeds the build volume".into(),
                });
            }
            None => skipped.push(RouteSkip {
                route,
                reason: skip_reason(route, job),
            }),
        }
    }
    Ok(cleave_copilot(job, skipped))
}

/// Fill missing tool paths from the host, then run [`split_oversized`].
pub fn split_on_host(job: &SplitJob) -> Result<SplitOutcome, String> {
    let mut filled = job.clone();
    if filled.orca.is_none() {
        if orca_installed(&filled.config_dir) {
            filled.orca = Some(cli_path(&filled.config_dir));
        } else {
            filled.orca = find_on_path("orca-slicer");
        }
    }
    if filled.blender.is_none() {
        filled.blender = crate::blender::find(&filled.config_dir)
            .filter(|found| found.version.support() != crate::blender::Support::TooOld)
            .map(|found| found.program);
    }
    if filled.mesh_launch.is_none() {
        filled.mesh_launch = super::mesh_worker::launch_without_download(&filled.config_dir);
    }
    split_oversized(&filled, &mut HostDrivers)
}

fn already_fits(job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
    if job.input.is_dir() {
        return Ok(None);
    }
    let extents = extents_of(&job.input)?;
    if fits(extents, job.build_volume_mm) {
        Ok(Some(SplitOutcome {
            route: SplitRoute::AlreadyFits,
            skipped: Vec::new(),
            parts: vec![SplitPart {
                path: job.saved().to_path_buf(),
                extents_mm: extents,
                fits: true,
            }],
            connectors: 0,
            copilot: None,
            purchased: false,
        }))
    } else {
        Ok(None)
    }
}

fn skip_reason(route: SplitRoute, job: &SplitJob) -> String {
    match route {
        SplitRoute::DesignerPresplit => "no designer pre-split files that each fit".into(),
        SplitRoute::OrcaExportParts => {
            if job.orca.is_none() {
                "OrcaSlicer is not installed".into()
            } else {
                "OrcaSlicer CLI has no plane-cut action, and the input is not a multi-object export"
                    .into()
            }
        }
        SplitRoute::ManifoldPlane => {
            if job.mesh_launch.is_none() {
                super::mesh_worker::MISSING.into()
            } else {
                "mesh worker split did not produce fitting parts".into()
            }
        }
        SplitRoute::EasySlicePrint => {
            if job.blender.is_none() {
                "Blender is not installed".into()
            } else {
                "EasySlice Print split did not produce fitting parts".into()
            }
        }
        SplitRoute::CleaveCopilot => "Cleave stays a live GUI co-pilot".into(),
        SplitRoute::AlreadyFits => "model already fits".into(),
    }
}

fn cleave_copilot(job: &SplitJob, skipped: Vec<RouteSkip>) -> SplitOutcome {
    SplitOutcome {
        route: SplitRoute::CleaveCopilot,
        skipped,
        parts: Vec::new(),
        connectors: 0,
        copilot: Some(format!(
            "Open {} in Blender. If Cleave is already installed, split until every part fits {:.0} x {:.0} x {:.0} mm. Nyx Agent will not buy Cleave.",
            job.saved().display(),
            job.build_volume_mm[0],
            job.build_volume_mm[1],
            job.build_volume_mm[2]
        )),
        purchased: false,
    }
}

impl SplitDrivers for HostDrivers {
    fn designer(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        let files = designer_files(job.saved())?;
        if files.len() < 2 {
            return Ok(None);
        }
        let mut parts = Vec::new();
        for path in files {
            let extents = extents_of(&path)?;
            if !fits(extents, job.build_volume_mm) {
                return Ok(None);
            }
            parts.push(SplitPart {
                path,
                extents_mm: extents,
                fits: true,
            });
        }
        Ok(Some(SplitOutcome {
            route: SplitRoute::DesignerPresplit,
            skipped: Vec::new(),
            parts,
            connectors: 0,
            copilot: None,
            purchased: false,
        }))
    }

    fn orca(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        let Some(binary) = job.orca.as_deref() else {
            return Ok(None);
        };
        if !is_multi_object_3mf(&job.input) {
            return Ok(None);
        }
        let out = job.output_dir.join("orca");
        let exported =
            match export_stls(binary, &job.input, &out, Duration::from_secs(120), || false) {
                Ok(paths) => paths,
                Err(_) => return Ok(None),
            };
        parts_outcome(
            SplitRoute::OrcaExportParts,
            exported,
            job.build_volume_mm,
            0,
        )
    }

    fn manifold(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        let Some(launch) = job.mesh_launch.as_ref() else {
            return Ok(None);
        };
        let mut client = match MeshWorkerClient::spawn(launch, Duration::from_secs(15)) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        // Cut into a fresh folder, so a failed split keeps the earlier parts.
        let fresh = job.output_dir.join("_work");
        remove_dir(&fresh)?;
        let value = client.split_to_fit(
            &job.input,
            &fresh,
            job.build_volume_mm,
            Duration::from_secs(120),
            || false,
        );
        client.shutdown();
        let kept = match value {
            Ok(value) => worker_outcome(SplitRoute::ManifoldPlane, &value, job.build_volume_mm)
                .and_then(|outcome| match outcome {
                    Some(outcome) => keep_parts(job, &fresh, outcome).map(Some),
                    None => Ok(None),
                }),
            Err(_) => Ok(None),
        };
        let _ = fs::remove_dir_all(&fresh);
        kept
    }

    fn easy_slice(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
        let Some(blender) = job.blender.as_deref() else {
            return Ok(None);
        };
        if let Some(zip) = job.easy_slice_zip.as_deref() {
            if !install_easy_slice(blender, zip) {
                return Ok(None);
            }
        }
        let script = job.output_dir.join("easy_slice_split.py");
        fs::write(&script, EASY_SLICE_SCRIPT).map_err(|e| format!("write blender script: {e}"))?;
        let out = job.output_dir.join("easyslice");
        fs::create_dir_all(&out).map_err(|e| format!("create easyslice dir: {e}"))?;
        let volume = serde_json::to_string(&job.build_volume_mm).map_err(|e| e.to_string())?;
        let mut cmd = command(blender);
        cmd.args(["--background", "--python"]);
        cmd.arg(&script);
        cmd.arg("--");
        cmd.arg(&job.input);
        cmd.arg(&out);
        cmd.arg(volume);
        cmd.arg(PLA_DOWEL_CLEARANCE_MM.to_string());
        let captured =
            match capture_cancellable(&mut cmd, Duration::from_secs(180), 1 << 20, || false) {
                CaptureOutcome::Completed(c) => c,
                _ => return Ok(None),
            };
        if !captured.success {
            return Ok(None);
        }
        let parsed: serde_json::Value = match captured
            .stdout
            .lines()
            .rev()
            .find_map(|line| serde_json::from_str(line).ok())
        {
            Some(v) => v,
            None => return Ok(None),
        };
        worker_outcome(SplitRoute::EasySlicePrint, &parsed, job.build_volume_mm)
    }
}

fn remove_dir(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("clear split dir: {e}")),
        _ => Ok(()),
    }
}

/// Replace the parts of an earlier split with the ones in `fresh`. The
/// worker's intermediate cuts stay behind in `fresh`.
fn keep_parts(
    job: &SplitJob,
    fresh: &Path,
    mut outcome: SplitOutcome,
) -> Result<SplitOutcome, String> {
    let out = job.output_dir.join("manifold");
    let mut names = Vec::new();
    for part in &outcome.parts {
        let name = part
            .path
            .file_name()
            .filter(|name| fresh.join(name).is_file())
            .ok_or_else(|| format!("split part missing: {}", part.path.display()))?;
        names.push(name.to_os_string());
    }
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if real(job.saved()).starts_with(real(&out)) {
        // The model being split is one of the earlier parts.
        remove_dir(&out.join("_work"))?;
    } else {
        remove_dir(&out)?;
        fs::create_dir_all(&out).map_err(|e| format!("create split dir: {e}"))?;
    }
    for (part, name) in outcome.parts.iter_mut().zip(names) {
        let dest = out.join(&name);
        fs::rename(fresh.join(&name), &dest).map_err(|e| format!("save split part: {e}"))?;
        part.path = dest;
    }
    Ok(outcome)
}

fn install_easy_slice(blender: &Path, zip: &Path) -> bool {
    if !zip.is_file() {
        return false;
    }
    let mut cmd = command(blender);
    cmd.args(["--command", "extension", "install-file"]);
    cmd.arg(zip);
    cmd.args(["--repo", "user_default", "--enable"]);
    matches!(
        capture_cancellable(&mut cmd, Duration::from_secs(60), 1 << 20, || false),
        CaptureOutcome::Completed(c) if c.success
    )
}

fn worker_outcome(
    route: SplitRoute,
    value: &serde_json::Value,
    volume: [f64; 3],
) -> Result<Option<SplitOutcome>, String> {
    let Some(parts_v) = value.get("parts").and_then(|v| v.as_array()) else {
        return Ok(None);
    };
    let mut parts = Vec::new();
    for item in parts_v {
        let path = item
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "split part missing path".to_string())?;
        let extents = extents_from_json(item.get("extents_mm"))
            .unwrap_or_else(|| extents_of(Path::new(path)).unwrap_or([f64::INFINITY; 3]));
        parts.push(SplitPart {
            path: PathBuf::from(path),
            extents_mm: extents,
            fits: fits(extents, volume),
        });
    }
    if parts.is_empty() || !parts_fit_parts(&parts) {
        return Ok(None);
    }
    let connectors = value
        .get("connectors")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;
    Ok(Some(SplitOutcome {
        route,
        skipped: Vec::new(),
        parts,
        connectors,
        copilot: None,
        purchased: false,
    }))
}

fn parts_outcome(
    route: SplitRoute,
    paths: Vec<PathBuf>,
    volume: [f64; 3],
    connectors: usize,
) -> Result<Option<SplitOutcome>, String> {
    let mut parts = Vec::new();
    for path in paths {
        let extents = extents_of(&path)?;
        parts.push(SplitPart {
            fits: fits(extents, volume),
            extents_mm: extents,
            path,
        });
    }
    if parts.len() < 2 || !parts_fit_parts(&parts) {
        return Ok(None);
    }
    Ok(Some(SplitOutcome {
        route,
        skipped: Vec::new(),
        parts,
        connectors,
        copilot: None,
        purchased: false,
    }))
}

fn designer_files(input: &Path) -> Result<Vec<PathBuf>, String> {
    if input.is_dir() {
        return list_mesh_files(input);
    }
    let Some(stem) = input.file_stem().and_then(|s| s.to_str()) else {
        return Ok(Vec::new());
    };
    let Some(parent) = input.parent() else {
        return Ok(Vec::new());
    };
    let sidecar = parent.join(format!("{stem}_parts"));
    if sidecar.is_dir() {
        return list_mesh_files(&sidecar);
    }
    let mut found = Vec::new();
    let entries = fs::read_dir(parent).map_err(|e| format!("read model folder: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with(&format!("{stem}_part")) && is_mesh_file(&path) {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

fn list_mesh_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    let entries = fs::read_dir(dir).map_err(|e| format!("read split folder: {e}"))?;
    for entry in entries {
        let path = entry.map_err(|e| e.to_string())?.path();
        if is_mesh_file(&path) {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

fn is_mesh_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "stl" | "3mf" | "obj"))
}

fn is_multi_object_3mf(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("3mf"))
        && read_3mf(path)
            .map(|info| info.object_count.max(info.build_item_count) >= 2)
            .unwrap_or(false)
}

fn extents_of(path: &Path) -> Result<[f64; 3], String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "stl" => Ok(mesh_extents(&read_stl(path)?)),
        "3mf" => {
            let info = read_3mf(path)?;
            info.bounds_mm
                .map(|b| b.extents)
                .ok_or_else(|| format!(
                    "{} has nothing to measure: a part it names is missing, or nothing is on the bed.",
                    path.display()
                ))
        }
        _ => Err(format!("cannot measure {}", path.display())),
    }
}

fn mesh_extents(mesh: &MeshData) -> [f64; 3] {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for v in &mesh.vertices {
        for i in 0..3 {
            min[i] = min[i].min(v[i]);
            max[i] = max[i].max(v[i]);
        }
    }
    [max[0] - min[0], max[1] - min[1], max[2] - min[2]]
}

fn fits(extents: [f64; 3], volume: [f64; 3]) -> bool {
    extents[0] <= volume[0] + 1e-6
        && extents[1] <= volume[1] + 1e-6
        && extents[2] <= volume[2] + 1e-6
}

fn parts_fit(parts: &[SplitPart], volume: [f64; 3]) -> bool {
    !parts.is_empty() && parts.iter().all(|p| fits(p.extents_mm, volume) && p.fits)
}

fn parts_fit_parts(parts: &[SplitPart]) -> bool {
    !parts.is_empty() && parts.iter().all(|p| p.fits)
}

fn extents_from_json(value: Option<&serde_json::Value>) -> Option<[f64; 3]> {
    let arr = value?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?])
}
