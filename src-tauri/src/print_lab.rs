//! Print Lab IPC: the saved Creality fleet, one printer's telemetry, preview
//! meshes under the config folder, the filament ledger, oversized-model split,
//! and Blender status for Fleet. Fleet shapes come from [`nyx_core::creality`];
//! this module does not speak a printer protocol.

use std::path::{Component, Path, PathBuf};

use nyx_core::blender::view::{shots, status, Shots, Status};
use nyx_core::creality::{
    BoxKind, BoxStatus, Cfs, ExcludeObject, Fleet, Link, Snapshot, Telemetry,
};
use nyx_core::print3d::plate::PlateMatrix;
use nyx_core::print3d::{session, split_on_host, SplitJob, SplitOutcome};
use serde::Serialize;
use tauri::ipc::Response;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::{capabilities, ShellState};

#[path = "print_lab/camera.rs"]
pub(crate) mod camera;
#[path = "print_lab/context.rs"]
pub(crate) mod context;
#[path = "print_lab/file_cache.rs"]
mod file_cache;
#[path = "print_lab/fleet.rs"]
pub(crate) mod fleet;
#[cfg(desktop)]
#[path = "print_lab/fleet_watch.rs"]
pub(crate) mod fleet_watch;
#[path = "print_lab/ledger.rs"]
pub(crate) mod ledger;
#[path = "print_lab/library.rs"]
pub(crate) mod library;
#[path = "print_lab/mesh_jobs.rs"]
mod mesh_jobs;
#[path = "print_lab/notice.rs"]
pub(crate) mod notice;
#[path = "print_lab/plate.rs"]
pub(crate) mod plate;
#[path = "print_lab/low_filament.rs"]
pub(crate) mod low_filament;
#[path = "print_lab/plate_queue.rs"]
pub(crate) mod plate_queue;
#[path = "print_lab/resin.rs"]
pub(crate) mod resin;
#[path = "print_lab/send.rs"]
pub(crate) mod send;
#[path = "print_lab/slice.rs"]
pub(crate) mod slice;
#[path = "print_lab/state.rs"]
pub(crate) mod state;
#[path = "print_lab/trash.rs"]
pub(crate) mod trash;
#[path = "print_lab/vision.rs"]
pub(crate) mod vision;

pub const MODELS_DIR: &str = "print-lab";
/// The largest model or slice Print Lab opens. Chat attachments keep their own,
/// smaller cap.
const PREVIEW_MAX_BYTES: u64 = 128 * 1024 * 1024;
const MODEL_EXTS: &[&str] = &["stl", "3mf", "obj", "glb"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetCard {
    pub name: String,
    pub link: String,
    pub lan: bool,
    pub k2_plus: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetView {
    pub printers: Vec<FleetCard>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TempView {
    pub now: f32,
    pub target: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotView {
    pub box_id: i64,
    pub slot_id: i64,
    pub state: String,
    pub material: String,
    pub name: String,
    pub color: Option<String>,
    pub percent: Option<f32>,
    pub selected: bool,
    #[serde(flatten)]
    pub details: nyx_core::creality::SlotDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExcludeObjectView {
    pub objects: Vec<String>,
    pub excluded: Vec<String>,
    pub current: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxStatusView {
    pub state: Option<String>,
    pub active_slot: Option<String>,
    pub temp: Option<f32>,
    pub humidity: Option<f32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CfsBoxView {
    pub id: i64,
    pub kind: String,
    pub temp: Option<f32>,
    pub humidity: Option<f32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FansView {
    pub part: Option<u8>,
    pub aux: Option<u8>,
    pub case: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlCapabilitiesView {
    pub fan_percent: bool,
    pub part_fan: bool,
    pub aux_fan: bool,
    pub case_fan: bool,
    pub speed: bool,
    pub flow: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryView {
    pub name: String,
    pub reachable: bool,
    pub error: Option<String>,
    /// The catalog model, or what the printer calls itself when unknown.
    pub model: Option<String>,
    pub bucket: Option<String>,
    pub state: Option<String>,
    pub file: Option<String>,
    pub progress_pct: Option<f32>,
    pub eta_secs: Option<u64>,
    pub layer: Option<u32>,
    pub layers: Option<u32>,
    pub nozzle: Option<TempView>,
    pub bed: Option<TempView>,
    pub chamber: Option<TempView>,
    pub thumbnail: Option<String>,
    pub slots: Vec<SlotView>,
    pub k2_plus: bool,
    pub calibration_default: bool,
    pub message: Option<String>,
    pub exclude_object: Option<ExcludeObjectView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fans: Option<FansView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_pct: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flow_pct: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ControlCapabilitiesView>,
    pub box_status: Option<BoxStatusView>,
    pub boxes: Vec<CfsBoxView>,
    pub sampled_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFile {
    pub name: String,
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Last modified, in milliseconds since the Unix epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<u64>,
    /// The `splits/<stem>` folder this part belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split_of: Option<String>,
}

pub(crate) fn require_print_lab() -> Result<(), String> {
    capabilities::needs(capabilities::current().print_lab, "Print Lab")
}

fn link_label(link: &Link) -> String {
    match link {
        Link::Lan { ip, .. } => ip.to_string(),
        Link::Usb { path } => path.display().to_string(),
    }
}

pub(crate) use nyx_core::creality::is_k2_plus;

pub fn fleet_view(config_dir: &Path) -> Result<FleetView, String> {
    let fleet = Fleet::load(config_dir)?;
    let printers: Vec<FleetCard> = fleet
        .known(config_dir)
        .into_iter()
        .map(|(name, target)| FleetCard {
            k2_plus: is_k2_plus(None, &name),
            link: link_label(&target.link),
            lan: matches!(&target.link, Link::Lan { .. }),
            name,
        })
        .collect();
    #[cfg(desktop)]
    if printers.is_empty() {
        crate::situational::note_no_printers();
    } else {
        crate::situational::note_printers_configured(true);
    }
    Ok(FleetView { printers })
}

fn slots_of(cfs: Option<&Cfs>) -> Vec<SlotView> {
    let Some(cfs) = cfs else {
        return Vec::new();
    };
    cfs.boxes
        .iter()
        .flat_map(|unit| {
            unit.slots.iter().map(|slot| SlotView {
                box_id: slot.at.box_id,
                slot_id: slot.at.slot_id,
                state: format!("{:?}", slot.state).to_ascii_lowercase(),
                material: slot.material.clone(),
                name: slot.name.clone(),
                color: slot.color.clone(),
                percent: slot.percent,
                selected: slot.selected,
                details: slot.into(),
            })
        })
        .collect()
}

fn boxes_of(cfs: Option<&Cfs>) -> Vec<CfsBoxView> {
    let Some(cfs) = cfs else {
        return Vec::new();
    };
    cfs.boxes
        .iter()
        .map(|unit| CfsBoxView {
            id: unit.id,
            kind: match unit.kind {
                BoxKind::Cfs => "cfs",
                BoxKind::SpoolHolder => "spool_holder",
                BoxKind::Unknown => "unknown",
            }
            .to_string(),
            temp: unit.temp,
            humidity: unit.humidity,
            error: unit.error.clone(),
        })
        .collect()
}

fn exclude_object_view(value: Option<ExcludeObject>) -> Option<ExcludeObjectView> {
    value.map(|eo| ExcludeObjectView {
        objects: eo.objects,
        excluded: eo.excluded,
        current: eo.current,
    })
}

fn box_status_view(value: Option<BoxStatus>) -> Option<BoxStatusView> {
    value.map(|b| BoxStatusView {
        state: b.state,
        active_slot: b.active_slot,
        temp: b.temp,
        humidity: b.humidity,
        error: b.error,
    })
}

fn now_ms() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn temp_view(temp: Option<nyx_core::creality::Temp>) -> Option<TempView> {
    temp.map(|t| TempView {
        now: t.now,
        target: t.target,
    })
}

fn telemetry_from_snapshot(name: &str, snap: Snapshot) -> TelemetryView {
    let model = snap.fingerprint.model.clone();
    let k2_plus = is_k2_plus(model.as_deref(), name);
    // The Slicer tab compares this with the catalog's models.
    let model = model.map(|model| {
        let catalog = nyx_core::print3d::ProfileRegistry::bundled().ok();
        let known = catalog.as_ref().and_then(|c| c.model_of(&model));
        known.map_or(model, str::to_string)
    });
    let Telemetry {
        state,
        file,
        progress_pct,
        eta_secs,
        layer,
        layers,
        nozzle,
        bed,
        chamber,
        message,
        thumbnail,
        exclude_object,
        light,
        fans,
        speed_pct,
        flow_pct,
        capabilities,
        box_status,
        ..
    } = snap.telemetry;
    let fans_view =
        (fans.part.is_some() || fans.aux.is_some() || fans.case.is_some()).then_some(FansView {
            part: fans.part,
            aux: fans.aux,
            case: fans.case,
        });
    let capabilities_view = Some(ControlCapabilitiesView {
        fan_percent: capabilities.fan_percent,
        part_fan: capabilities.part_fan,
        aux_fan: capabilities.aux_fan,
        case_fan: capabilities.case_fan,
        speed: capabilities.speed,
        flow: capabilities.flow,
    });
    TelemetryView {
        name: name.to_string(),
        reachable: true,
        error: None,
        model,
        bucket: Some(snap.fingerprint.bucket.label().to_string()),
        state: Some(state.label().to_string()),
        file,
        progress_pct,
        eta_secs,
        layer,
        layers,
        nozzle: temp_view(nozzle),
        bed: temp_view(bed),
        chamber: temp_view(chamber),
        thumbnail,
        slots: slots_of(snap.cfs.as_ref()),
        k2_plus,
        calibration_default: k2_plus,
        message,
        exclude_object: exclude_object_view(exclude_object),
        light: light.filter(|_| snap.fingerprint.creality_ws),
        fans: fans_view,
        speed_pct,
        flow_pct,
        capabilities: capabilities_view,
        box_status: box_status_view(box_status),
        boxes: boxes_of(snap.cfs.as_ref()),
        sampled_at_ms: now_ms(),
    }
}

fn unreachable(name: &str, k2_plus: bool, error: String) -> TelemetryView {
    TelemetryView {
        name: name.to_string(),
        reachable: false,
        error: Some(error),
        model: None,
        bucket: None,
        state: None,
        file: None,
        progress_pct: None,
        eta_secs: None,
        layer: None,
        layers: None,
        nozzle: None,
        bed: None,
        chamber: None,
        thumbnail: None,
        slots: Vec::new(),
        k2_plus,
        calibration_default: k2_plus,
        message: None,
        exclude_object: None,
        light: None,
        fans: None,
        speed_pct: None,
        flow_pct: None,
        capabilities: None,
        box_status: None,
        boxes: Vec::new(),
        sampled_at_ms: None,
    }
}

pub fn telemetry_view(config_dir: &Path, name: &str) -> Result<TelemetryView, String> {
    let fleet = Fleet::load(config_dir)?;
    let Some((found, target)) = fleet
        .known(config_dir)
        .into_iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
    else {
        return Err("That printer isn't in the saved fleet.".into());
    };
    let k2_plus = is_k2_plus(None, &found);
    // This endpoint may be polled with nobody here. Opening USB can restart
    // a board mid-print; leave the explicit Connect approval to print3d.
    if matches!(&target.link, Link::Usb { .. }) {
        return Ok(unreachable(
            &found,
            k2_plus,
            "USB telemetry needs an explicit connection in Chat.".into(),
        ));
    }
    match nyx_core::creality::snapshot(&target) {
        Ok(snap) => {
            let state = snap.telemetry.state;
            let model = snap.fingerprint.model.as_deref().unwrap_or_default();
            let _ = nyx_core::print3d::profiles::remember_model(config_dir, &target.link, model);
            // A fault can sit over a paused print, so it doesn't end one.
            if state.busy() || state.ready() {
                ledger::saw(config_dir, &found, &target, state.busy());
            }
            #[cfg(desktop)]
            crate::situational::note_print(crate::situational::print_phase_from_job(state));
            Ok(telemetry_from_snapshot(&found, snap))
        }
        Err(error) => Ok(unreachable(&found, k2_plus, error)),
    }
}

fn models_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(MODELS_DIR)
}

/// A 3D model's format. G-code has none: there is no shape to edit in it.
pub(crate) fn mesh_format(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    MODEL_EXTS.iter().copied().find(|allowed| *allowed == ext)
}

/// The format of a file the library keeps: a model, or G-code to print.
fn format_of(path: &Path) -> Option<&'static str> {
    let gcode = || {
        path.extension()?
            .eq_ignore_ascii_case("gcode")
            .then_some("gcode")
    };
    mesh_format(path).or_else(gcode)
}

fn safe_model_path(config_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Pick a model file.".into());
    }
    let candidate = Path::new(trimmed);
    if candidate
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("That model path isn't allowed.".into());
    }
    if format_of(candidate).is_none() {
        return Err("Print Lab opens STL, 3MF, OBJ, GLB and G-code files.".into());
    }
    let root = models_dir(config_dir);
    let path = root.join(candidate);
    let root_canon = root.canonicalize().unwrap_or(root);
    if let Ok(canon) = path.canonicalize() {
        if !canon.starts_with(&root_canon) {
            return Err("That model path isn't allowed.".into());
        }
        return Ok(canon);
    }
    Ok(path)
}

pub fn list_models(config_dir: &Path) -> Result<Vec<ModelFile>, String> {
    let dir = models_dir(config_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("The Print Lab models folder can't be read: {e}")),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(format) = format_of(&path) else {
            continue;
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        files.push(library::model_file(name.to_string(), format, &path, None));
    }
    library::index_splits(&dir, &mut files)?;
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

fn cube_stl() -> Vec<u8> {
    let mut out = vec![0u8; 80];
    out.extend_from_slice(&12u32.to_le_bytes());
    let faces: [[f32; 9]; 12] = [
        [0., 0., 0., 20., 0., 0., 20., 20., 0.],
        [0., 0., 0., 20., 20., 0., 0., 20., 0.],
        [0., 0., 20., 20., 20., 20., 20., 0., 20.],
        [0., 0., 20., 0., 20., 20., 20., 20., 20.],
        [0., 0., 0., 0., 0., 20., 20., 0., 20.],
        [0., 0., 0., 20., 0., 20., 20., 0., 0.],
        [0., 20., 0., 20., 20., 0., 20., 20., 20.],
        [0., 20., 0., 20., 20., 20., 0., 20., 20.],
        [0., 0., 0., 0., 20., 0., 0., 20., 20.],
        [0., 0., 0., 0., 20., 20., 0., 0., 20.],
        [20., 0., 0., 20., 0., 20., 20., 20., 20.],
        [20., 0., 0., 20., 20., 20., 20., 20., 0.],
    ];
    for tri in faces {
        out.extend_from_slice(&[0u8; 12]);
        for v in tri {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

/// Check that a model is a regular file Print Lab may open.
fn check_model_file(path: &Path, cap: u64) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| "Couldn't read the model.")?;
    if !meta.is_file() || meta.len() > cap {
        return Err(format!(
            "That model is not a regular file under {} MiB.",
            cap / (1024 * 1024)
        ));
    }
    Ok(())
}

/// Read a regular model with a hard cap even if it grows during the read.
pub(crate) fn read_model_bytes(path: &Path) -> Result<Vec<u8>, String> {
    read_capped(path, PREVIEW_MAX_BYTES)
}

/// [`read_model_bytes`] with the caller's own cap.
pub(crate) fn read_capped(path: &Path, cap: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    check_model_file(path, cap)?;
    let file = std::fs::File::open(path).map_err(|_| "Couldn't open the model.")?;
    if !file
        .metadata()
        .map_err(|_| "Couldn't read the model.")?
        .is_file()
    {
        return Err("That model is not a regular file.".into());
    }
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Couldn't read the model.")?;
    if bytes.len() as u64 > cap {
        return Err("That model is too large to preview.".into());
    }
    Ok(bytes)
}

/// The bytes of a saved model, or of the sample cube. The window knows the name
/// it asked for, so nothing else travels with them.
pub fn preview_bytes(config_dir: &Path, name: Option<&str>) -> Result<Vec<u8>, String> {
    let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) else {
        return Ok(cube_stl());
    };
    let path = safe_model_path(config_dir, name)?;
    format_of(&path).ok_or("Print Lab opens STL, 3MF, OBJ, GLB and G-code files.")?;
    read_model_bytes(&path)
}

/// Copy a regular STL/3MF/OBJ/GLB/G-code file under 128 MiB into the Print Lab folder.
/// A different model with the same name stays, and an identical one is reused.
pub fn import_model(config_dir: &Path, src: &Path) -> Result<ModelFile, String> {
    if format_of(src).is_none() {
        return Err("Print Lab opens STL, 3MF, OBJ, GLB and G-code files.".into());
    }
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| "That model file has no name.".to_string())?;
    if Path::new(name)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("That model path isn't allowed.".into());
    }
    let bytes = read_import_bytes(src)?;
    library::import_reusing(config_dir, &library::import_name(name), &bytes)
}

fn read_import_bytes(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path).map_err(|_| "Couldn't read the model.")?;
    if !meta.is_file() {
        return Err("That model is not a regular file.".into());
    }
    if meta.len() > PREVIEW_MAX_BYTES {
        return Err("That model is over 128 MiB.".into());
    }
    let file = std::fs::File::open(path).map_err(|_| "Couldn't open the model.")?;
    if !file
        .metadata()
        .map_err(|_| "Couldn't read the model.")?
        .is_file()
    {
        return Err("That model is not a regular file.".into());
    }
    let mut bytes = Vec::new();
    file.take(PREVIEW_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Couldn't read the model.")?;
    if bytes.len() as u64 > PREVIEW_MAX_BYTES {
        return Err("That model is over 128 MiB.".into());
    }
    Ok(bytes)
}

pub fn models_folder(config_dir: &Path) -> Result<PathBuf, String> {
    let dir = models_dir(config_dir);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("The Print Lab models folder can't be opened: {e}"))?;
    Ok(dir)
}

#[tauri::command]
pub(crate) async fn print_lab_fleet(state: State<'_, ShellState>) -> Result<FleetView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || fleet_view(&dir))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_telemetry(
    state: State<'_, ShellState>,
    name: String,
) -> Result<TelemetryView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || telemetry_view(&dir, &name))
        .await
        .map_err(|e| e.to_string())?
}

/// The current Print Lab state. Reads only; never opens a USB printer.
#[tauri::command]
pub(crate) async fn print_lab_context(
    state: State<'_, ShellState>,
    request: Option<context::ContextRequest>,
) -> Result<context::ContextReply, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || context::read(&dir, &request.unwrap_or_default()))
        .await
        .map_err(|e| e.to_string())?
}

/// Availability and version of out-of-process `UVtoolsCmd`.
#[tauri::command]
pub(crate) async fn print_lab_uvtools_status(
    state: State<'_, ShellState>,
) -> Result<resin::UvtoolsStatusView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || resin::uvtools_status(&dir))
        .await
        .map_err(|e| e.to_string())
}

/// Inspect a selected resin file for properties, islands, and suction cups via `UVtoolsCmd`.
#[tauri::command]
pub(crate) async fn print_lab_resin_inspect(
    state: State<'_, ShellState>,
    file_id: String,
) -> Result<resin::ResinInspectionView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || resin::inspect_file(&dir, &file_id))
        .await
        .map_err(|e| e.to_string())?
}

/// Extract resin layer PNG previews using `UVtoolsCmd extract --content Layers`.
#[tauri::command]
pub(crate) async fn print_lab_resin_extract_layers(
    state: State<'_, ShellState>,
    file_id: String,
) -> Result<resin::ResinLayersView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || resin::extract_layers(&dir, &file_id))
        .await
        .map_err(|e| e.to_string())?
}

/// Read one extracted resin layer PNG (0-based index) as base64 along with layer issues.
#[tauri::command]
pub(crate) async fn print_lab_resin_layer(
    state: State<'_, ShellState>,
    file_id: String,
    layer: usize,
) -> Result<resin::ResinLayerImage, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || resin::read_layer_png(&dir, &file_id, layer))
        .await
        .map_err(|e| e.to_string())?
}

/// Convert a selected resin file into another Halot-compatible format via `UVtoolsCmd convert`.
#[tauri::command]
pub(crate) async fn print_lab_resin_convert(
    state: State<'_, ShellState>,
    file_id: String,
    target_format: String,
) -> Result<resin::ConvertResinResult, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        resin::convert_file(&dir, &file_id, &target_format)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_models(
    state: State<'_, ShellState>,
) -> Result<Vec<ModelFile>, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || list_models(&dir))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_preview(
    state: State<'_, ShellState>,
    name: Option<String>,
) -> Result<Response, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || preview_bytes(&dir, name.as_deref()))
        .await
        .map_err(|e| e.to_string())?
        .map(Response::new)
}

pub const MESH_WORKER_EVENT: &str = "print-lab://mesh-worker";

/// Sent after an agent tool saves a repaired or sliced copy in Print Lab.
pub const OUTPUT_EVENT: &str = "print-lab://output-written";

/// Sent with the newest slice each time its progress or state changes.
pub const SLICE_EVENT: &str = "print-lab://slice-progress";

/// The live slicer setup, after every change by the person or the AI.
pub const SESSION_EVENT: &str = "print-lab://slicer-session";

/// Sent after an agent tool changes the printers, a print or the ledger.
pub const CHANGED_EVENT: &str = "print-lab://changed";

/// Connect the agent's Print Lab tools to this window and to the slicer installer.
pub(crate) fn register_agent_tools(app: &AppHandle) {
    let handle = app.clone();
    nyx_agent::set_print_lab_output_observer(std::sync::Arc::new(move |output| {
        let _ = handle.emit(OUTPUT_EVENT, output);
    }));
    let handle = app.clone();
    nyx_agent::set_print_lab_change_observer(std::sync::Arc::new(move |change| {
        let _ = handle.emit(CHANGED_EVENT, change);
    }));
    let config = app.state::<ShellState>().config_dir.clone();
    let handle = app.clone();
    session::set_observer(move |state| {
        let _ = handle.emit(SESSION_EVENT, state);
    });
    nyx_agent::set_print_lab_slicer_installer(std::sync::Arc::new(move |dir, id, stop| {
        if dir != config {
            return Err("Slicers can only be installed in this app's settings folder.".into());
        }
        crate::slicer_engines::ensure_installed(dir, id, stop, &mut |_| {}).map(|_| ())
    }));
}

/// Fetch the mesh repair tool when this install does not already have it.
#[tauri::command]
pub(crate) async fn print_lab_ensure_mesh_worker(
    app: AppHandle,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || ensure_mesh_worker(&app, &dir))
        .await
        .map_err(|e| e.to_string())?
}

fn ensure_mesh_worker(app: &AppHandle, config_dir: &Path) -> Result<(), String> {
    if nyx_core::print3d::mesh_worker::worker_ready(config_dir) {
        return Ok(());
    }
    nyx_core::print3d::mesh_worker::ensure_installed(
        config_dir,
        &nyx_core::print3d::mesh_worker::HttpFetch(|hop: &str| {
            nyx_agent::harness::guard_quiet(
                config_dir,
                &nyx_agent::harness::EgressReq::new(hop, &[]),
            )
        }),
        &mut |progress| {
            let _ = app.emit(MESH_WORKER_EVENT, progress);
        },
    )
    .map(|_| ())
}

fn check_build_volume(build: [f64; 3]) -> Result<(), String> {
    if !build.iter().all(|d| d.is_finite() && *d > 0.0) {
        return Err("Printer build volume must have three positive finite dimensions.".into());
    }
    Ok(())
}

fn validate_mesh_request(dir: &Path, name: &str, build: [f64; 3]) -> Result<(), String> {
    check_build_volume(build)?;
    let path = library::library_path(dir, name)?;
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > PREVIEW_MAX_BYTES {
        return Err("This model is too large to inspect in the viewport.".into());
    }
    Ok(())
}

static MESH_INSPECTIONS: mesh_jobs::InspectionJobs = mesh_jobs::InspectionJobs::new();

#[tauri::command]
pub(crate) fn print_lab_cancel_mesh_inspection(request_id: String) -> Result<(), String> {
    require_print_lab()?;
    MESH_INSPECTIONS.cancel(request_id);
    Ok(())
}

/// Inspect the saved model, not a temporary viewport transform. Installation
/// is opt-in; an already installed worker runs without another download.
#[tauri::command]
pub(crate) async fn print_lab_inspect_mesh(
    app: AppHandle,
    state: State<'_, ShellState>,
    name: String,
    build_volume_mm: [f64; 3],
    install: bool,
    request_id: String,
) -> Result<serde_json::Value, String> {
    require_print_lab()?;
    let ticket = MESH_INSPECTIONS.begin(request_id)?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        ticket.run(|stop| {
            validate_mesh_request(&dir, &name, build_volume_mm)?;
            if install {
                ensure_mesh_worker(&app, &dir)?;
            }
            nyx_agent::inspect_print_lab_model(&dir, &name, build_volume_mm, 45.0, stop)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Repair is deliberately a new STL copy: the original, including any paint
/// and per-part data, stays in the library.
#[tauri::command]
pub(crate) async fn print_lab_repair_mesh(
    app: AppHandle,
    state: State<'_, ShellState>,
    name: String,
    build_volume_mm: [f64; 3],
) -> Result<ModelFile, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = MESH_INSPECTIONS.repair_gate();
        validate_mesh_request(&dir, &name, build_volume_mm)?;
        ensure_mesh_worker(&app, &dir)?;
        let result = nyx_agent::repair_print_lab_model(
            &dir,
            &name,
            build_volume_mm,
            "stl",
            &|| false,
            false,
            Some(PREVIEW_MAX_BYTES),
        )?;
        let saved = result["saved"]
            .as_str()
            .ok_or("Repair didn't return a saved model.")?;
        let path = library::library_path(&dir, saved)?;
        Ok(library::model_file(saved.to_string(), "stl", &path, None))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Split a Print Lab model that exceeds `build_volume_mm`, or the build volume
/// of the printer in use when none is given.
#[tauri::command]
pub(crate) async fn print_lab_split(
    app: AppHandle,
    state: State<'_, ShellState>,
    name: String,
    build_volume_mm: Option<[f64; 3]>,
    matrix: Option<PlateMatrix>,
) -> Result<SplitOutcome, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        split_retrying_missing_worker(&dir, &name, build_volume_mm, matrix, || {
            ensure_mesh_worker(&app, &dir)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Split with whatever is already on this computer. Download the worker only
/// when that split failed because the mesh repair tool is missing.
fn split_retrying_missing_worker(
    config_dir: &Path,
    name: &str,
    build: Option<[f64; 3]>,
    pose: Option<PlateMatrix>,
    ensure: impl FnOnce() -> Result<(), String>,
) -> Result<SplitOutcome, String> {
    let split = || split_named_model_with(config_dir, name, build, pose, split_on_host);
    match split() {
        Ok(outcome) => Ok(outcome),
        Err(why)
            if !nyx_core::print3d::mesh_worker::worker_ready(config_dir)
                && why.contains(nyx_core::print3d::mesh_worker::MISSING) =>
        {
            ensure()?;
            split()
        }
        Err(why) => Err(why),
    }
}

/// The views Blender rendered last, of the model called `name` when given.
#[tauri::command]
pub(crate) async fn print_lab_blender_previews(
    state: State<'_, ShellState>,
    name: Option<String>,
) -> Result<Shots, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || shots(&dir, name.as_deref()))
        .await
        .map_err(|e| e.to_string())
}

/// Native picker, then copy into `print-lab/`. `None` when the picker closed.
#[tauri::command]
pub(crate) async fn print_lab_import(app: AppHandle) -> Result<Option<ModelFile>, String> {
    require_print_lab()?;
    #[cfg(desktop)]
    {
        use tauri_plugin_dialog::DialogExt;
        let dir = app.state::<ShellState>().config_dir.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let Some(path) = app
                .dialog()
                .file()
                .set_title("Import a Print Lab model")
                .add_filter(
                    "Models",
                    &["stl", "3mf", "obj", "glb", "STL", "3MF", "OBJ", "GLB"],
                )
                .blocking_pick_file()
                .and_then(|p| p.into_path().ok())
            else {
                return Ok(None);
            };
            import_model(&dir, &path).map(Some)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err(crate::attach::NO_PICKER.into())
    }
}

/// Copy a Library/chat 3D artifact into `print-lab/`.
#[tauri::command]
pub(crate) async fn print_lab_import_artifact(
    state: State<'_, ShellState>,
    path: String,
) -> Result<ModelFile, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::artifacts::import_print_lab_model(&dir, &path)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Reveal `<config_dir>/print-lab/` in the OS file manager.
#[tauri::command]
pub(crate) async fn print_lab_open_folder(state: State<'_, ShellState>) -> Result<(), String> {
    require_print_lab()?;
    capabilities::needs(cfg!(desktop), "Opening the Print Lab folder")?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let folder = models_folder(&dir)?;
        crate::privacy::open_folder(&folder)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Which Blender Fleet's Detected tools card shows, and whether its live
/// bridge is on.
#[tauri::command]
pub(crate) async fn blender_status(state: State<'_, ShellState>) -> Result<Status, String> {
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || status(&dir))
        .await
        .map_err(|e| e.to_string())
}

pub fn split_named_model(
    config_dir: &Path,
    name: &str,
    build: Option<[f64; 3]>,
) -> Result<SplitOutcome, String> {
    split_named_model_with(config_dir, name, build, None, split_on_host)
}

fn split_named_model_with(
    config_dir: &Path,
    name: &str,
    build: Option<[f64; 3]>,
    pose: Option<PlateMatrix>,
    split: impl FnOnce(&SplitJob) -> Result<SplitOutcome, String>,
) -> Result<SplitOutcome, String> {
    let input = safe_model_path(config_dir, name)?;
    if !input.is_file() {
        return Err("That model isn't in the Print Lab folder.".into());
    }
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let output_dir = models_dir(config_dir).join("splits").join(stem);
    let build = match build {
        Some(build) => {
            check_build_volume(build)?;
            build
        }
        None => session::build_volume(config_dir)?,
    };
    let mut job = SplitJob::new(input, output_dir, config_dir.to_path_buf(), build);
    job.pose = pose;
    let outcome = split(&job)?;
    match outcome.not_split() {
        Some(why) => Err(why),
        None => Ok(outcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::creality::{FleetPrinter, Ports};
    use tauri::ipc::{InvokeResponseBody, IpcResponse};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "print-lab-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fleet_lists_a_saved_k2_plus_by_name() {
        let dir = temp_dir("fleet");
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "K2 Plus".into(),
            link: Link::Lan {
                ip: "192.168.1.40".parse().unwrap(),
                ports: Ports::default(),
            },
            key: None,
        });
        fleet.save(&dir).unwrap();
        let view = fleet_view(&dir).unwrap();
        assert_eq!(view.printers.len(), 1);
        assert_eq!(view.printers[0].name, "K2 Plus");
        assert_eq!(view.printers[0].link, "192.168.1.40");
        assert!(view.printers[0].k2_plus);
        assert!(view.printers[0].lan);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_supplies_active_print_layer_eta_and_temperatures() {
        use nyx_core::creality::{Bucket, Fingerprint, JobState, Limits, MaterialBox, Temp};
        let snapshot = Snapshot {
            fingerprint: Fingerprint {
                bucket: Bucket::CrealityOs,
                creality_ws: true,
                mac: None,
                model: Some("K2 Plus".into()),
            },
            telemetry: Telemetry {
                state: JobState::Printing,
                file: Some("fixture.gcode".into()),
                progress_pct: Some(33.0),
                eta_secs: Some(123),
                layer: Some(3),
                layers: Some(9),
                nozzle: Some(Temp {
                    now: 211.,
                    target: 215.,
                }),
                bed: Some(Temp {
                    now: 59.,
                    target: 60.,
                }),
                chamber: None,
                limits: Limits::default(),
                light: None,
                fans: nyx_core::creality::Fans::default(),
                speed_pct: None,
                flow_pct: None,
                capabilities: nyx_core::creality::ControlCapabilities::default(),
                message: Some("printer fault: errcode 9042, key BX9042".into()),
                thumbnail: None,
                nozzle_material_status: None,
                exclude_object: Some(ExcludeObject {
                    objects: vec!["a".into(), "b".into()],
                    excluded: vec!["b".into()],
                    current: Some("a".into()),
                }),
                box_status: Some(BoxStatus {
                    state: Some("feeding".into()),
                    active_slot: Some("1:0".into()),
                    temp: Some(29.0),
                    humidity: Some(20.0),
                    error: None,
                }),
            },
            cfs: Some(Cfs {
                boxes: vec![MaterialBox {
                    id: 1,
                    kind: BoxKind::Cfs,
                    slots: Vec::new(),
                    temp: Some(30.0),
                    humidity: Some(19.0),
                    error: Some("printer fault: key CF99".into()),
                }],
            }),
        };
        let view = telemetry_from_snapshot("K2", snapshot);
        assert_eq!(view.state.as_deref(), Some("printing"));
        assert_eq!((view.layer, view.layers), (Some(3), Some(9)));
        assert_eq!(view.eta_secs, Some(123));
        assert_eq!(view.nozzle.unwrap().target, 215.0);
        assert!(view.reachable);
        assert_eq!(
            view.message.as_deref(),
            Some("printer fault: errcode 9042, key BX9042")
        );
        assert_eq!(view.exclude_object.unwrap().excluded, vec!["b".to_string()]);
        assert_eq!(view.box_status.unwrap().active_slot.as_deref(), Some("1:0"));
        assert_eq!(view.boxes.len(), 1);
        assert_eq!(view.boxes[0].kind, "cfs");
        assert_eq!(
            view.boxes[0].error.as_deref(),
            Some("printer fault: key CF99")
        );
        assert!(view.sampled_at_ms.is_some());
    }

    #[test]
    fn background_telemetry_never_opens_a_saved_usb_printer() {
        let dir = temp_dir("usb");
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "USB printer".into(),
            link: Link::Usb {
                path: dir.join("absent-port"),
            },
            key: None,
        });
        fleet.save(&dir).unwrap();
        assert!(!fleet_view(&dir).unwrap().printers[0].lan);
        let view = telemetry_view(&dir, "USB printer").unwrap();
        assert!(!view.reachable);
        assert!(view.error.unwrap().contains("explicit connection"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_rejects_parent_paths_and_serves_the_cube() {
        let dir = temp_dir("preview");
        assert!(preview_bytes(&dir, Some("../secret.stl")).is_err());
        let cube = preview_bytes(&dir, None).unwrap();
        assert_eq!(cube.len(), 684);
        assert_eq!(&cube[80..84], &12u32.to_le_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_reads_a_model_from_the_print_lab_folder() {
        let dir = temp_dir("model");
        let models = dir.join(MODELS_DIR);
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("part.stl"), cube_stl()).unwrap();
        let modified = std::fs::metadata(dir.join(MODELS_DIR).join("part.stl"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let listed = list_models(&dir).unwrap();
        assert_eq!(
            listed,
            vec![ModelFile {
                name: "part.stl".into(),
                format: "stl".into(),
                size: Some(684),
                modified: Some(modified),
                split_of: None,
            }]
        );
        // The reply is the file itself, not a JSON string of it.
        let reply = Response::new(preview_bytes(&dir, Some("part.stl")).unwrap());
        let InvokeResponseBody::Raw(sent) = reply.body().unwrap() else {
            panic!("the preview was sent as JSON");
        };
        assert_eq!(sent, cube_stl());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn k2_plus_calibration_defaults_on() {
        use nyx_core::creality::{Bucket, Fingerprint, JobState, Telemetry};
        assert!(is_k2_plus(Some("K2 Plus"), "shop"));
        assert!(is_k2_plus(None, "K2 Plus"));
        assert!(!is_k2_plus(Some("K1 Max"), "corner"));
        // GET /info reports board code F008 for a real K2 Plus.
        assert!(is_k2_plus(Some("F008"), "shop"));
        assert!(is_k2_plus(None, "F008"));
        assert!(telemetry_from_snapshot(
            "F008",
            Snapshot {
                fingerprint: Fingerprint {
                    bucket: Bucket::Moonraker,
                    creality_ws: true,
                    mac: Some("aa:bb:cc:00:11:22".into()),
                    model: Some("F008".into()),
                },
                telemetry: Telemetry {
                    state: JobState::Idle,
                    file: None,
                    progress_pct: None,
                    eta_secs: None,
                    layer: None,
                    layers: None,
                    nozzle: None,
                    bed: None,
                    chamber: None,
                    limits: Default::default(),
                    light: None,
                    fans: Default::default(),
                    speed_pct: None,
                    flow_pct: None,
                    capabilities: Default::default(),
                    message: None,
                    thumbnail: None,
                    nozzle_material_status: None,
                    exclude_object: None,
                    box_status: None,
                },
                cfs: None,
            },
        )
        .k2_plus);
    }

    #[test]
    fn fleet_marks_saved_f008_board_code_as_k2_plus() {
        let dir = temp_dir("fleet-f008");
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "F008".into(),
            link: Link::Lan {
                ip: "192.168.1.178".parse().unwrap(),
                ports: Ports::default(),
            },
            key: None,
        });
        fleet.save(&dir).unwrap();
        let view = fleet_view(&dir).unwrap();
        assert_eq!(view.printers[0].name, "F008");
        assert!(view.printers[0].k2_plus);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A 400 x 40 x 40 mm bar, longer than the K2 Plus.
    fn bar_stl() -> Vec<u8> {
        bar_of(400.0)
    }

    fn bar_of(length: f32) -> Vec<u8> {
        let corner = |i: usize| {
            [
                if i & 1 == 0 { 0.0f32 } else { length },
                if i & 2 == 0 { 0.0 } else { 40.0 },
                if i & 4 == 0 { 0.0 } else { 40.0 },
            ]
        };
        let faces = [
            [0, 2, 3],
            [0, 3, 1],
            [4, 5, 7],
            [4, 7, 6],
            [0, 1, 5],
            [0, 5, 4],
            [2, 6, 7],
            [2, 7, 3],
            [0, 4, 6],
            [0, 6, 2],
            [1, 3, 7],
            [1, 7, 5],
        ];
        let mut out = vec![0u8; 80];
        out.extend((faces.len() as u32).to_le_bytes());
        for face in faces {
            out.extend([0u8; 12]);
            for v in face.into_iter().flat_map(corner) {
                out.extend(v.to_le_bytes());
            }
            out.extend([0u8; 2]);
        }
        out
    }

    /// With no split tool on this computer the button says why. With Python
    /// and the mesh worker's packages, the real worker cuts the bar.
    #[test]
    fn print_lab_split_makes_parts_that_fit_or_says_why() {
        let dir = temp_dir("split");
        let models = dir.join(MODELS_DIR);
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("bar.stl"), bar_stl()).unwrap();
        let real = nyx_core::test_support::mesh_worker::python_with_mesh_packages().is_some();
        match split_named_model(&dir, "bar.stl", None) {
            Ok(got) => {
                assert!(got.parts.len() >= 2, "{}", got.parts.len());
                assert!(!got.purchased);
                for part in &got.parts {
                    assert!(part.path.is_file(), "{}", part.path.display());
                    assert!(part.fits);
                    assert!(part.extents_mm.iter().all(|mm| *mm <= 350.0));
                }
                if real {
                    assert_eq!(got.route, nyx_core::print3d::SplitRoute::ManifoldPlane);
                    assert!(got.connectors >= 1, "connectors={}", got.connectors);
                }
            }
            Err(why) => {
                assert!(!real, "{why}");
                assert!(why.starts_with("Nothing was split: "), "{why}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cuts every model in two and leaves its working files, as the worker does.
    struct TwoParts;

    impl nyx_core::print3d::SplitDrivers for TwoParts {
        fn designer(&mut self, _: &SplitJob) -> Result<Option<SplitOutcome>, String> {
            Ok(None)
        }
        fn orca(&mut self, _: &SplitJob) -> Result<Option<SplitOutcome>, String> {
            Ok(None)
        }
        fn manifold(&mut self, job: &SplitJob) -> Result<Option<SplitOutcome>, String> {
            let out = job.output_dir.join("manifold");
            std::fs::create_dir_all(out.join("_work/cut_00")).unwrap();
            std::fs::write(out.join("_work/cut_00/part_a.stl"), bar_of(150.0)).unwrap();
            let parts = ["part_00.stl", "part_01.stl"].map(|name| {
                let path = out.join(name);
                std::fs::write(&path, bar_of(150.0)).unwrap();
                nyx_core::print3d::SplitPart {
                    path,
                    extents_mm: [150.0, 40.0, 40.0],
                    fits: true,
                }
            });
            Ok(Some(SplitOutcome {
                route: nyx_core::print3d::SplitRoute::ManifoldPlane,
                skipped: Vec::new(),
                parts: parts.into(),
                connectors: 2,
                copilot: None,
                purchased: false,
            }))
        }
        fn easy_slice(&mut self, _: &SplitJob) -> Result<Option<SplitOutcome>, String> {
            Ok(None)
        }
    }

    #[test]
    fn split_uses_the_volume_it_is_given_and_lists_only_the_parts() {
        let dir = temp_dir("split-volume");
        let models = models_folder(&dir).unwrap();
        std::fs::write(models.join("bar.stl"), bar_of(300.0)).unwrap();
        let split = |build| {
            split_named_model_with(&dir, "bar.stl", build, None, |job| {
                nyx_core::print3d::split_oversized(job, &mut TwoParts)
            })
        };
        // Without a volume the K2 Plus in use decides, and the bar fits it.
        assert_eq!(session::build_volume(&dir).unwrap(), [350.0; 3]);
        assert_eq!(
            split(None).unwrap().route,
            nyx_core::print3d::SplitRoute::AlreadyFits
        );

        let got = split(Some([220.0, 220.0, 250.0])).unwrap();
        assert_eq!(got.route, nyx_core::print3d::SplitRoute::ManifoldPlane);
        let listed: Vec<String> = list_models(&dir)
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect();
        assert_eq!(
            listed,
            [
                "bar.stl",
                "splits/bar/manifold/part_00.stl",
                "splits/bar/manifold/part_01.stl"
            ]
        );
        assert_eq!(
            split(Some([220.0, 0.0, 250.0])).unwrap_err(),
            "Printer build volume must have three positive finite dimensions."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_cuts_the_model_in_the_viewport_pose() {
        let dir = temp_dir("split-pose");
        let models = models_folder(&dir).unwrap();
        std::fs::write(models.join("bar.stl"), bar_of(300.0)).unwrap();
        let split = |pose| {
            split_named_model_with(&dir, "bar.stl", None, pose, |job| {
                nyx_core::print3d::split_oversized(job, &mut TwoParts)
            })
            .unwrap()
        };
        assert_eq!(
            split(None).route,
            nyx_core::print3d::SplitRoute::AlreadyFits
        );
        // Scaled to twice its size, the bar no longer fits.
        let doubled = [2., 0., 0., 0., 2., 0., 0., 0., 2., 0., 0., 0.];
        let got = split(Some(doubled));
        assert_eq!(got.route, nyx_core::print3d::SplitRoute::ManifoldPlane);
        assert_eq!(
            got.parts[0].path,
            models.join("splits/bar/manifold/part_00.stl")
        );
        assert_eq!(
            std::fs::read(models.join("bar.stl")).unwrap(),
            bar_of(300.0)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn importing_another_model_with_a_taken_name_keeps_both() {
        let dir = temp_dir("import-twice");
        let src = temp_dir("import-twice-src");
        let import = |folder: &str, name: &str, bytes: &[u8]| {
            let folder = src.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(name), bytes).unwrap();
            import_model(&dir, &folder.join(name)).unwrap().name
        };
        assert_eq!(import("a", "part.stl", b"first"), "part.stl");
        assert_eq!(import("b", "part.stl", b"second"), "part (2).stl");
        assert_eq!(import("a", "part.stl", b"first"), "part.stl");
        assert_eq!(import("b", "part.stl", b"second"), "part (2).stl");
        assert_eq!(preview_bytes(&dir, Some("part.stl")).unwrap(), b"first");
        assert_eq!(
            preview_bytes(&dir, Some("part (2).stl")).unwrap(),
            b"second"
        );
        assert_eq!(list_models(&dir).unwrap().len(), 2);
        #[cfg(unix)]
        {
            assert_eq!(import("a", " lid: v2?.stl", b"x"), "lid_ v2_.stl");
            assert_eq!(import("a", "con.gcode.3mf", b"x"), "con_model.gcode.3mf");
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn split_of_a_missing_model_does_not_download_the_worker() {
        let dir = temp_dir("split-missing");
        let mut downloaded = false;
        let err = split_retrying_missing_worker(&dir, "nope.stl", None, None, || {
            downloaded = true;
            Ok(())
        })
        .unwrap_err();
        assert!(!downloaded);
        assert_eq!(err, "That model isn't in the Print Lab folder.");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_copies_a_model_and_rejects_bad_ext_or_size() {
        let dir = temp_dir("import");
        let src_dir = temp_dir("import-src");
        let good = src_dir.join("part.stl");
        std::fs::write(&good, cube_stl()).unwrap();
        let imported = import_model(&dir, &good).unwrap();
        let modified = std::fs::metadata(dir.join(MODELS_DIR).join("part.stl"))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        assert_eq!(
            imported,
            ModelFile {
                name: "part.stl".into(),
                format: "stl".into(),
                size: Some(684),
                modified: Some(modified),
                split_of: None,
            }
        );
        assert_eq!(
            std::fs::read(dir.join(MODELS_DIR).join("part.stl")).unwrap(),
            cube_stl()
        );
        assert_eq!(
            list_models(&dir).unwrap(),
            vec![ModelFile {
                name: "part.stl".into(),
                format: "stl".into(),
                size: Some(684),
                modified: Some(modified),
                split_of: None,
            }]
        );

        let bad = src_dir.join("notes.txt");
        std::fs::write(&bad, b"not a model").unwrap();
        assert_eq!(
            import_model(&dir, &bad).unwrap_err(),
            "Print Lab opens STL, 3MF, OBJ, GLB and G-code files."
        );

        let huge = src_dir.join("huge.stl");
        std::fs::File::create(&huge)
            .unwrap()
            .set_len(PREVIEW_MAX_BYTES + 1)
            .unwrap();
        assert_eq!(
            import_model(&dir, &huge).unwrap_err(),
            "That model is over 128 MiB."
        );
        assert!(!dir.join(MODELS_DIR).join("huge.stl").exists());
        assert!(!dir.join(MODELS_DIR).join("notes.txt").exists());

        let folder = models_folder(&dir).unwrap();
        assert_eq!(folder, dir.join(MODELS_DIR));
        assert!(folder.is_dir());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&src_dir);
    }

    #[test]
    fn import_artifact_copies_a_chat_model_and_rejects_outside_paths() {
        let dir = temp_dir("artifact-import");
        let attach = dir.join("sessions").join("shell-1").join("attach");
        std::fs::create_dir_all(&attach).unwrap();
        let src = attach.join("part.stl");
        std::fs::write(&src, cube_stl()).unwrap();
        let imported =
            crate::artifacts::import_print_lab_model(&dir, &src.display().to_string()).unwrap();
        assert_eq!(imported.name, "part.stl");
        assert_eq!(imported.format, "stl");
        assert_eq!(
            std::fs::read(dir.join(MODELS_DIR).join("part.stl")).unwrap(),
            cube_stl()
        );

        let outside = dir.join("secret.stl");
        std::fs::write(&outside, cube_stl()).unwrap();
        assert!(
            crate::artifacts::import_print_lab_model(&dir, &outside.display().to_string()).is_err()
        );
        assert!(!dir.join(MODELS_DIR).join("secret.stl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
