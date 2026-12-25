//! Print Lab IPC: the saved Creality fleet, one printer's telemetry, preview
//! meshes under the config folder, the filament ledger, oversized-model split,
//! and Blender status for Fleet. Fleet shapes come from [`nyx_core::creality`];
//! this module does not speak a printer protocol.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use nyx_core::creality::{Cfs, Fleet, Link, Snapshot, Telemetry};
use nyx_core::print3d::{split_on_host, SplitJob, SplitOutcome, K2_PLUS_BUILD_MM};
use nyx_core::proc_util::{capture_cancellable, command, CaptureOutcome};
use nyx_core::runtime_download::find_on_path;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{capabilities, ShellState};

pub const MODELS_DIR: &str = "print-lab";
pub const LEDGER_FILE: &str = "print-lab-filament.json";
const PREVIEW_MAX_BYTES: u64 = 32 * 1024 * 1024;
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
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryView {
    pub name: String,
    pub reachable: bool,
    pub error: Option<String>,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFile {
    pub name: String,
    pub format: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewAsset {
    pub name: String,
    pub format: String,
    pub bytes_base64: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilamentSpool {
    pub id: String,
    pub material: String,
    pub color: String,
    pub grams: f32,
    pub printer: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilamentLedger {
    #[serde(default)]
    pub spools: Vec<FilamentSpool>,
}

fn require_print_lab() -> Result<(), String> {
    capabilities::needs(capabilities::current().print_lab, "Print Lab")
}

fn link_label(link: &Link) -> String {
    match link {
        Link::Lan { ip, .. } => ip.to_string(),
        Link::Usb { path } => path.display().to_string(),
    }
}

fn is_k2_plus(model: Option<&str>, name: &str) -> bool {
    let hay = format!("{} {}", model.unwrap_or(""), name).to_ascii_lowercase();
    hay.contains("k2 plus") || hay.contains("k2plus")
}

pub fn fleet_view(config_dir: &Path) -> Result<FleetView, String> {
    let fleet = Fleet::load(config_dir)?;
    let printers = fleet
        .known(config_dir)
        .into_iter()
        .map(|(name, target)| FleetCard {
            k2_plus: is_k2_plus(None, &name),
            link: link_label(&target.link),
            lan: matches!(&target.link, Link::Lan { .. }),
            name,
        })
        .collect();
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
            })
        })
        .collect()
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
        thumbnail,
        ..
    } = snap.telemetry;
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
        Ok(snap) => Ok(telemetry_from_snapshot(&found, snap)),
        Err(error) => Ok(unreachable(&found, k2_plus, error)),
    }
}

fn models_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(MODELS_DIR)
}

pub(crate) fn format_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    MODEL_EXTS.iter().copied().find(|allowed| *allowed == ext)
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
        return Err("Print Lab opens STL, 3MF, OBJ and GLB files.".into());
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
        files.push(ModelFile {
            name: name.to_string(),
            format: format.to_string(),
        });
    }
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

/// Read a regular model with a hard cap even if it grows during the read.
pub(crate) fn read_model_bytes(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path).map_err(|_| "Couldn't read the model.")?;
    if !meta.is_file() || meta.len() > PREVIEW_MAX_BYTES {
        return Err("That model is not a regular file under 32 MiB.".into());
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
        return Err("That model is too large to preview.".into());
    }
    Ok(bytes)
}

pub fn preview_asset(config_dir: &Path, name: Option<&str>) -> Result<PreviewAsset, String> {
    let (file_name, format, bytes) = match name.map(str::trim).filter(|n| !n.is_empty()) {
        None => ("cube.stl".to_string(), "stl".to_string(), cube_stl()),
        Some(name) => {
            let path = safe_model_path(config_dir, name)?;
            let format = format_of(&path)
                .ok_or_else(|| "Print Lab opens STL, 3MF, OBJ and GLB files.".to_string())?
                .to_string();
            let bytes = read_model_bytes(&path)?;
            (name.to_string(), format, bytes)
        }
    };
    Ok(PreviewAsset {
        name: file_name,
        format,
        bytes_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

pub fn filament_ledger(config_dir: &Path) -> Result<FilamentLedger, String> {
    match std::fs::read_to_string(config_dir.join(LEDGER_FILE)) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|_| "The filament ledger can't be read.".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FilamentLedger::default()),
        Err(e) => Err(format!("The filament ledger can't be read: {e}")),
    }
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
) -> Result<PreviewAsset, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || preview_asset(&dir, name.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub(crate) async fn print_lab_filament(
    state: State<'_, ShellState>,
) -> Result<FilamentLedger, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || filament_ledger(&dir))
        .await
        .map_err(|e| e.to_string())?
}

/// Split a Print Lab model that exceeds the K2 Plus build volume.
#[tauri::command]
pub(crate) async fn print_lab_split(
    state: State<'_, ShellState>,
    name: String,
) -> Result<SplitOutcome, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    tauri::async_runtime::spawn_blocking(move || split_named_model(&dir, &name))
        .await
        .map_err(|e| e.to_string())?
}

/// Headless Blender preview shots for Print Lab. Empty until a runner writes images.
#[tauri::command]
pub(crate) async fn print_lab_blender_previews(
    name: Option<String>,
) -> Result<serde_json::Value, String> {
    require_print_lab()?;
    let _ = name;
    Ok(serde_json::json!({
        "shots": [],
        "note": "Headless Blender previews appear here after a Workbench or Cycles render. Split and connector previews appear after a split result. Nyx Agent never buys Cleave."
    }))
}

/// Fleet Detected tools: Blender version, idle bridge, and whether Cleave is already installed.
#[tauri::command]
pub(crate) async fn blender_status() -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(blender_status_payload)
        .await
        .map_err(|e| e.to_string())?
}

pub fn split_named_model(config_dir: &Path, name: &str) -> Result<SplitOutcome, String> {
    let input = safe_model_path(config_dir, name)?;
    if !input.is_file() {
        return Err("That model isn't in the Print Lab folder.".into());
    }
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model");
    let output_dir = models_dir(config_dir).join("splits").join(stem);
    let mut job = SplitJob::k2_plus(input, output_dir, config_dir.to_path_buf());
    job.build_volume_mm = K2_PLUS_BUILD_MM;
    split_on_host(&job)
}

fn blender_status_payload() -> Result<serde_json::Value, String> {
    let Some(blender) = find_on_path("blender") else {
        return Ok(serde_json::json!({
            "found": false,
            "note": "Blender is not installed on this computer."
        }));
    };
    let mut cmd = command(&blender);
    cmd.arg("--version");
    let captured = match capture_cancellable(&mut cmd, Duration::from_secs(15), 1 << 16, || false) {
        CaptureOutcome::Completed(c) if c.success => c,
        _ => {
            return Ok(serde_json::json!({
                "found": false,
                "note": "Blender is not installed on this computer."
            }));
        }
    };
    let version = blender_version_from_cli(&captured.stdout).unwrap_or_default();
    if version.is_empty() {
        return Ok(serde_json::json!({
            "found": false,
            "note": "Blender is not installed on this computer."
        }));
    }
    let (bridge, cleave_installed) = bridge_status_from_disk();
    Ok(serde_json::json!({
        "found": true,
        "addon": "nyx_agent_bridge",
        "version": version,
        "bridge": bridge,
        "cleaveInstalled": cleave_installed
    }))
}

fn blender_version_from_cli(stdout: &str) -> Option<String> {
    for line in stdout.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Blender ") else {
            continue;
        };
        let version = rest.split_whitespace().next().unwrap_or("").trim();
        if version.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return Some(version.to_string());
        }
    }
    None
}

fn bridge_status_from_disk() -> (String, bool) {
    for path in bridge_status_candidates() {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let bridge = if value.get("bridge").and_then(|v| v.as_str()) == Some("live") {
            "live"
        } else {
            "idle"
        };
        let cleave = value
            .get("cleaveInstalled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        return (bridge.to_string(), cleave);
    }
    ("idle".into(), false)
}

fn bridge_status_candidates() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        roots.push(home.join(".config").join("blender"));
        roots.push(
            home.join("Library")
                .join("Application Support")
                .join("Blender"),
        );
        roots.push(
            home.join("AppData")
                .join("Roaming")
                .join("Blender Foundation")
                .join("Blender"),
        );
    }
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry
                .path()
                .join("config")
                .join("nyx_agent_bridge_status.json");
            if path.is_file() {
                found.push(path);
            }
            let flat = entry.path().join("nyx_agent_bridge_status.json");
            if flat.is_file() {
                found.push(flat);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use nyx_core::creality::{FleetPrinter, Ports};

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
        use nyx_core::creality::{Bucket, Fingerprint, JobState, Limits, Temp};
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
                message: None,
                thumbnail: None,
                nozzle_material_status: None,
            },
            cfs: None,
        };
        let view = telemetry_from_snapshot("K2", snapshot);
        assert_eq!(view.state.as_deref(), Some("printing"));
        assert_eq!((view.layer, view.layers), (Some(3), Some(9)));
        assert_eq!(view.eta_secs, Some(123));
        assert_eq!(view.nozzle.unwrap().target, 215.0);
        assert!(view.reachable);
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
        assert!(preview_asset(&dir, Some("../secret.stl")).is_err());
        let cube = preview_asset(&dir, None).unwrap();
        assert_eq!(cube.name, "cube.stl");
        assert_eq!(cube.format, "stl");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(cube.bytes_base64)
            .unwrap();
        assert_eq!(&bytes[80..84], &12u32.to_le_bytes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_reads_a_model_from_the_print_lab_folder() {
        let dir = temp_dir("model");
        let models = dir.join(MODELS_DIR);
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("part.stl"), cube_stl()).unwrap();
        let listed = list_models(&dir).unwrap();
        assert_eq!(
            listed,
            vec![ModelFile {
                name: "part.stl".into(),
                format: "stl".into()
            }]
        );
        let preview = preview_asset(&dir, Some("part.stl")).unwrap();
        assert_eq!(preview.name, "part.stl");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_filament_ledger_is_empty() {
        let dir = temp_dir("ledger");
        assert!(filament_ledger(&dir).unwrap().spools.is_empty());
        std::fs::write(
            dir.join(LEDGER_FILE),
            r##"{"spools":[{"id":"a","material":"PLA","color":"#112233","grams":800,"printer":"K2 Plus"}]}"##,
        )
        .unwrap();
        let ledger = filament_ledger(&dir).unwrap();
        assert_eq!(ledger.spools[0].material, "PLA");
        assert_eq!(ledger.spools[0].grams, 800.0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn k2_plus_calibration_defaults_on() {
        assert!(is_k2_plus(Some("K2 Plus"), "shop"));
        assert!(is_k2_plus(None, "K2 Plus"));
        assert!(!is_k2_plus(Some("K1 Max"), "corner"));
    }

    #[test]
    fn blender_cli_version_line_is_parsed() {
        assert_eq!(
            blender_version_from_cli("Blender 4.2.3\nbuild date: today\n").as_deref(),
            Some("4.2.3")
        );
        assert_eq!(blender_version_from_cli("not blender"), None);
    }

    #[test]
    fn blender_status_never_offers_a_purchase() {
        let payload = blender_status_payload().unwrap();
        assert!(payload.get("purchased").is_none());
        let text = payload.to_string();
        assert!(!text.to_ascii_lowercase().contains("buy"));
        if payload.get("found") == Some(&serde_json::Value::Bool(false)) {
            assert_eq!(
                payload.get("note").and_then(|v| v.as_str()),
                Some("Blender is not installed on this computer.")
            );
        }
    }

    #[test]
    fn print_lab_split_fits_an_oversized_bar_with_connectors() {
        let dir = temp_dir("split");
        let models = dir.join(MODELS_DIR);
        std::fs::create_dir_all(&models).unwrap();
        let bar = models.join("bar.stl");
        let script = dir.join("make_bar.py");
        std::fs::write(
            &script,
            "import trimesh,sys\ntrimesh.creation.box(extents=[400.0,40.0,40.0]).export(sys.argv[1])\n",
        )
        .unwrap();
        let status = std::process::Command::new("python3")
            .args([script.to_str().unwrap(), bar.to_str().unwrap()])
            .status()
            .unwrap();
        assert!(status.success(), "python3 must write the oversized fixture");
        let got = split_named_model(&dir, "bar.stl").unwrap();
        assert_eq!(got.route, nyx_core::print3d::SplitRoute::ManifoldPlane);
        assert!(got.parts.len() >= 2, "{}", got.parts.len());
        assert!(got.connectors >= 1, "connectors={}", got.connectors);
        assert!(!got.purchased);
        for part in &got.parts {
            assert!(part.path.is_file(), "{}", part.path.display());
            assert!(part.fits);
            assert!(part.extents_mm[0] <= 350.0);
            assert!(part.extents_mm[1] <= 350.0);
            assert!(part.extents_mm[2] <= 350.0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
