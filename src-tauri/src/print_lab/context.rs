//! Read-only snapshot of Print Lab, schema version 1. Unknown values are null.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::{Duration, SystemTime};

use nyx_core::creality::{
    BoxKind, Bucket, Cfs, Fleet, JobState, Link, SlotState, Snapshot, Target, Temp,
};
use nyx_core::print3d::session::{self, SettingState, SlicerSessionState, Source};
use nyx_core::print3d::{painted::Painted, threemf, MeshData};
use serde::{Deserialize, Serialize};

use super::file_cache::FileCache;
use super::{
    check_model_file, format_of, is_k2_plus, library, read_model_bytes, PREVIEW_MAX_BYTES,
};

const PRINTER_WAIT: Duration = Duration::from_secs(4);
const TEXT_MAX: usize = 300;
const LIST_MAX: usize = 32;
const TOPOLOGY_MAX_TRIANGLES: usize = 500_000;
const RESIN_EXTS: &[&str] = &["cxdlp", "cxdlpv4", "ctb"];

/// What the Print Lab page shows. The backend reads everything else itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContextRequest {
    pub model: Option<String>,
    pub printer: Option<String>,
    pub geometry: Option<ViewGeometry>,
    pub resin_file: Option<String>,
}

/// The viewport's measurement, including pose changes that aren't saved yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewGeometry {
    pub size: Bbox,
    pub fits_build_volume: bool,
    /// The viewport moved or turned the model without saving it.
    #[serde(default)]
    pub pose_changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bbox {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextReply {
    pub print_lab_context: PrintLabContext,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrintLabContext {
    pub schema_version: u32,
    pub stage: &'static str,
    pub model: Option<ModelContext>,
    pub printer: Option<PrinterContext>,
    pub cfs: CfsContext,
    pub slice: Option<SliceContext>,
    pub slicer: Option<SlicerView>,
    pub resin: ResinContext,
    pub camera: CameraContext,
    pub allowed_actions: AllowedActions,
}

/// The live slicer setup, with the settings nobody changed as plain values so
/// a message stays short.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicerView {
    /// Settings that come from the AI or the person.
    pub changed_settings: Vec<SettingState>,
    pub unchanged_settings: serde_json::Map<String, serde_json::Value>,
    /// Everything else, with no settings left in it.
    #[serde(flatten)]
    pub session: SlicerSessionState,
}

impl From<SlicerSessionState> for SlicerView {
    fn from(mut session: SlicerSessionState) -> Self {
        let (preset, changed): (Vec<_>, Vec<_>) = std::mem::take(&mut session.settings)
            .into_iter()
            .partition(|s| s.source == Source::Preset);
        let plain = |s: SettingState| {
            let value = serde_json::to_value(s.value?).ok()?;
            Some((s.key.name(), value))
        };
        Self {
            changed_settings: changed,
            unchanged_settings: preset.into_iter().filter_map(plain).collect(),
            session,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelContext {
    pub name: String,
    pub format: String,
    pub bbox_mm: Option<Bbox>,
    pub is_watertight: Option<bool>,
    pub non_manifold_edges: Option<usize>,
    pub units_detected: Option<String>,
    pub fits_build_volume: Option<bool>,
    pub painted_filaments: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PrinterContext {
    pub name: String,
    pub online: bool,
    pub state: Option<&'static str>,
    pub temps: Temps,
    pub progress: Option<Progress>,
    pub errors: Vec<String>,
    pub excluded_objects: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Temps {
    pub nozzle: Option<Heat>,
    pub bed: Option<Heat>,
    pub chamber: Option<Heat>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Heat {
    pub current: f32,
    pub target: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Progress {
    pub file: Option<String>,
    pub file_position_pct: Option<f32>,
    pub time_left_s: Option<u64>,
    pub layer: Option<u32>,
    pub total_layers: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CfsContext {
    pub connected: bool,
    pub units: Vec<CfsUnit>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CfsUnit {
    pub box_id: Option<i64>,
    pub slots: Vec<CfsSlot>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CfsSlot {
    pub slot: String,
    pub material_id: Option<i64>,
    pub state: &'static str,
    pub needs_edit: Option<bool>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub name: Option<String>,
    pub percent: Option<f32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SliceContext {
    pub slicer: Option<String>,
    pub slicer_version: Option<String>,
    pub printer_profile: Option<String>,
    pub prediction_s: Option<u64>,
    pub weight_g: Option<f64>,
    pub flushed_g: Option<f64>,
    pub exclude_object: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResinContext {
    pub file: Option<String>,
    pub format: Option<String>,
    pub layers: Option<u32>,
    pub issues: ResinIssues,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ResinIssues {
    pub islands: Option<u32>,
    pub suction_cups: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CameraContext {
    pub available: bool,
    pub transport: Option<&'static str>,
    pub snapshot_jpeg_attached: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<super::camera::SnapshotInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AllowedActions {
    pub tier0: Vec<&'static str>,
    pub tier1: Vec<&'static str>,
    pub tier2_requires_confirmation: Vec<&'static str>,
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(TEXT_MAX)
        .collect()
}

fn optional(text: &str) -> Option<String> {
    let text = clean(text.trim().trim_matches('"'));
    (!text.is_empty()).then_some(text)
}

fn push_error(errors: &mut Vec<String>, error: &str) {
    if let Some(error) = optional(error) {
        if errors.len() < LIST_MAX && !errors.contains(&error) {
            errors.push(error);
        }
    }
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn fits(size: Bbox, build: [f64; 3]) -> bool {
    [size.x, size.y, size.z]
        .iter()
        .zip(build)
        .all(|(v, max)| *v <= max + 0.001)
}

/// The context for the page. A model or printer that doesn't exist is an error.
pub fn read(config_dir: &Path, request: &ContextRequest) -> Result<ContextReply, String> {
    collect(config_dir, request, true, read_printer)
}

/// The context for a chat turn. A model or printer removed since the page
/// showed it is left out, so the message still carries the rest.
pub(crate) fn for_chat(config_dir: &Path, request: &ContextRequest) -> ContextReply {
    collect(config_dir, request, false, read_printer)
        .unwrap_or_else(|_| assemble(None, None, None, None, ResinContext::default(), false))
}

type PrinterRead = Result<Snapshot, String>;

fn read_printer(target: &Target) -> PrinterRead {
    if matches!(&target.link, Link::Usb { .. }) {
        return Err("USB telemetry needs an explicit connection in Chat.".into());
    }
    let (send, receive) = mpsc::channel();
    let target = target.clone();
    std::thread::Builder::new()
        .name("print-lab-context".into())
        .spawn(move || {
            let _ = send.send(nyx_core::creality::snapshot(&target));
        })
        .map_err(|e| format!("Couldn't read the printer: {e}"))?;
    receive
        .recv_timeout(PRINTER_WAIT)
        .unwrap_or_else(|_| Err("The printer didn't answer in time.".into()))
}

fn collect(
    config_dir: &Path,
    request: &ContextRequest,
    strict: bool,
    printer_read: impl FnOnce(&Target) -> PrinterRead + Send,
) -> Result<ContextReply, String> {
    let mut model = None;
    let mut slice = None;
    let mut resin = ResinContext::default();

    let fleet = match Fleet::load(config_dir) {
        Ok(fleet) => fleet.known(config_dir),
        Err(e) if strict => return Err(e),
        Err(_) => Vec::new(),
    };
    let wanted = request
        .printer
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let chosen = match wanted {
        Some(name) => match fleet.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(found) => Some(found),
            None if strict => return Err("That printer isn't in the saved fleet.".into()),
            None => default_printer(&fleet),
        },
        None => default_printer(&fleet),
    };

    let model_name = request
        .model
        .as_deref()
        .filter(|name| !name.trim().is_empty());
    let model_file = match model_name {
        Some(name) => {
            let checked = library::library_path(config_dir, name)
                .and_then(|path| check_model_file(&path, PREVIEW_MAX_BYTES).map(|()| path));
            match checked {
                Ok(path) => Some((name, path)),
                Err(e) if strict => return Err(e),
                Err(_) => None,
            }
        }
        None => None,
    };

    let printer = std::thread::scope(|scope| {
        let pending =
            chosen.map(|(name, target)| scope.spawn(move || (name, printer_read(target))));
        let measured = match model_file.as_ref() {
            Some((name, path)) => match measure(name, path) {
                Ok(measured) => Some((path, measured)),
                Err(e) if strict => return Err(e),
                Err(_) => None,
            },
            None => None,
        };
        if let Some((path, measured)) = measured {
            let (mut found, embedded) = (*measured).clone();
            let saved = found.bbox_mm;
            found.fits_build_volume = saved
                .zip(session::build_volume(config_dir).ok())
                .map(|(size, build)| fits(size, build));
            if let Some(view) = request.geometry.as_ref().filter(|g| {
                [g.size.x, g.size.y, g.size.z]
                    .iter()
                    .all(|v| v.is_finite() && *v >= 0.0)
            }) {
                found.bbox_mm = Some(Bbox {
                    x: round(view.size.x),
                    y: round(view.size.y),
                    z: round(view.size.z),
                });
                found.fits_build_volume = Some(view.fits_build_volume);
            }
            let pose_changed = request
                .geometry
                .as_ref()
                .is_some_and(|view| view.pose_changed);
            let changed = pose_changed
                || match (saved, found.bbox_mm) {
                    (Some(a), Some(b)) => {
                        (a.x - b.x).abs() > 0.05
                            || (a.y - b.y).abs() > 0.05
                            || (a.z - b.z).abs() > 0.05
                    }
                    _ => false,
                };
            if !changed {
                slice = embedded.or_else(|| find_slice(path));
            }
            resin = find_resin(config_dir, path).unwrap_or_default();
            model = Some(found);
        }
        if let Some(resin_ref) = request
            .resin_file
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            if let Some(found) = super::resin::context_for_file(config_dir, Some(resin_ref)) {
                resin = found;
            }
        } else if resin.file.is_none() {
            if let Some(found) = super::resin::context_for_file(config_dir, None) {
                resin = found;
            }
        }
        Ok(chosen.zip(pending).map(|((name, _), handle)| {
            handle
                .join()
                .unwrap_or_else(|_| (name, Err("Couldn't read the printer.".into())))
        }))
    })?;

    let (printer, snapshot) = match printer {
        Some((name, snapshot)) => (Some(name.clone()), Some(snapshot)),
        None => (None, None),
    };
    let lan = chosen.is_some_and(|(_, target)| matches!(target.link, Link::Lan { .. }));
    let mut reply = assemble(model, printer, snapshot, slice, resin, lan);
    reply.print_lab_context.slicer = session::live(config_dir).map(SlicerView::from);
    if let Some((name, target)) = chosen {
        reply.print_lab_context.camera.snapshot = super::camera::latest(config_dir, name, target);
    }
    Ok(reply)
}

fn default_printer(fleet: &[(String, Target)]) -> Option<&(String, Target)> {
    let lan = |t: &Target| matches!(t.link, Link::Lan { .. });
    fleet
        .iter()
        .find(|(n, t)| lan(t) && is_k2_plus(None, n))
        .or_else(|| fleet.iter().find(|(_, t)| lan(t)))
        .or_else(|| fleet.first())
}

type Measured = (ModelContext, Option<SliceContext>);

/// Measured models, by file. Every chat turn in Print Lab asks for one.
static MODELS: FileCache<Measured> = FileCache::new(16);

fn measure(name: &str, path: &Path) -> Result<Arc<Measured>, String> {
    MODELS.get(path, || {
        Ok(read_model(name, path, &read_model_bytes(path)?))
    })
}

fn read_model(name: &str, path: &Path, bytes: &[u8]) -> Measured {
    let format = format_of(path).unwrap_or("").to_string();
    let mut model = ModelContext {
        name: clean(name),
        format: format.clone(),
        bbox_mm: None,
        is_watertight: None,
        non_manifold_edges: None,
        units_detected: None,
        fits_build_volume: None,
        painted_filaments: Vec::new(),
    };
    let mut embedded = None;
    match format.as_str() {
        "stl" => {
            if let Ok(mesh) = threemf::read_stl(path) {
                measure_mesh(&mut model, &mesh);
            }
        }
        "obj" => {
            if let Ok(text) = std::str::from_utf8(bytes) {
                if let Some(mesh) = read_obj(text) {
                    measure_mesh(&mut model, &mesh);
                }
            }
        }
        "3mf" => {
            if let Ok(Some(bounds)) = threemf::measure_3mf(bytes, 128 * 1024 * 1024) {
                let [x, y, z] = bounds.extents;
                set_size(&mut model, [x, y, z]);
            }
            if let Ok(unit) = threemf::unit_3mf(bytes) {
                model.units_detected = Some(match unit.as_str() {
                    "millimeter" => "mm".to_string(),
                    other => clean(other),
                });
                embedded = sliced_3mf(bytes);
            }
            if let Ok(painted) = Painted::read(bytes) {
                let slots: BTreeSet<u16> = painted
                    .parts
                    .values()
                    .flatten()
                    .filter_map(|triangle| triangle.paint.as_ref())
                    .flat_map(|paint| paint.states())
                    .filter_map(|state| state.slot())
                    .collect();
                model.painted_filaments = slots.into_iter().take(LIST_MAX).collect();
            }
        }
        // GLB is measured by the viewport.
        _ => {}
    }
    (model, embedded)
}

fn set_size(model: &mut ModelContext, size: [f64; 3]) {
    if size.iter().all(|v| v.is_finite()) {
        let size = Bbox {
            x: round(size[0]),
            y: round(size[1]),
            z: round(size[2]),
        };
        model.bbox_mm = Some(size);
    }
}

fn measure_mesh(model: &mut ModelContext, mesh: &MeshData) {
    if mesh.vertices.is_empty() || mesh.vertices.iter().flatten().any(|v| !v.is_finite()) {
        return;
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for v in &mesh.vertices {
        for i in 0..3 {
            min[i] = min[i].min(v[i]);
            max[i] = max[i].max(v[i]);
        }
    }
    set_size(model, [max[0] - min[0], max[1] - min[1], max[2] - min[2]]);
    if mesh.triangles.is_empty() || mesh.triangles.len() > TOPOLOGY_MAX_TRIANGLES {
        return;
    }
    let mut ids: HashMap<[u64; 3], usize> = HashMap::new();
    let welded: Vec<usize> = mesh
        .vertices
        .iter()
        .map(|v| {
            let key = v.map(|n| if n == 0.0 { 0 } else { n.to_bits() });
            let next = ids.len();
            *ids.entry(key).or_insert(next)
        })
        .collect();
    let mut edges: HashMap<(usize, usize), usize> = HashMap::new();
    let mut degenerate = false;
    for triangle in &mesh.triangles {
        let mut corners = [0usize; 3];
        for (i, index) in triangle.iter().enumerate() {
            let Some(id) = welded.get(*index) else {
                return;
            };
            corners[i] = *id;
        }
        if corners[0] == corners[1] || corners[1] == corners[2] || corners[2] == corners[0] {
            degenerate = true;
        }
        for i in 0..3 {
            let (a, b) = (corners[i], corners[(i + 1) % 3]);
            *edges.entry((a.min(b), a.max(b))).or_insert(0) += 1;
        }
    }
    let non_manifold = edges.values().filter(|count| **count > 2).count();
    model.non_manifold_edges = Some(non_manifold);
    model.is_watertight = Some(!degenerate && edges.values().all(|count| *count == 2));
}

fn read_obj(text: &str) -> Option<MeshData> {
    let mut vertices: Vec<[f64; 3]> = Vec::new();
    let mut triangles = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let mut point = [0.0; 3];
                for value in &mut point {
                    *value = words.next()?.parse().ok()?;
                }
                vertices.push(point);
            }
            Some("f") => {
                let mut face = Vec::new();
                for word in words {
                    let index: i64 = word.split('/').next()?.parse().ok()?;
                    let at = if index > 0 {
                        index - 1
                    } else if index < 0 {
                        vertices.len() as i64 + index
                    } else {
                        return None;
                    };
                    let at = usize::try_from(at).ok()?;
                    if at >= vertices.len() {
                        return None;
                    }
                    face.push(at);
                }
                for i in 1..face.len().saturating_sub(1) {
                    triangles.push([face[0], face[i], face[i + 1]]);
                }
            }
            _ => {}
        }
    }
    (!vertices.is_empty()).then_some(MeshData {
        name: None,
        vertices,
        triangles,
    })
}

fn modified(path: &Path) -> Option<SystemTime> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    meta.modified().ok()
}

/// Files saved beside the model under its name, newest first, that aren't
/// older than the model itself.
fn siblings(model: &Path, suffixes: &[&str]) -> Vec<PathBuf> {
    let (Some(dir), Some(stem), Some(file)) = (
        model.parent(),
        model.file_stem().and_then(|s| s.to_str()),
        model.file_name().and_then(|s| s.to_str()),
    ) else {
        return Vec::new();
    };
    let since = modified(model);
    let mut found: Vec<(SystemTime, PathBuf)> = Vec::new();
    for base in [stem, file] {
        for suffix in suffixes {
            let path = dir.join(format!("{base}.{suffix}"));
            if path == model {
                continue;
            }
            if let Some(time) = modified(&path) {
                if since.is_none_or(|since| time >= since) {
                    found.push((time, path));
                }
            }
        }
    }
    found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    found.into_iter().map(|(_, path)| path).collect()
}

const SLICE_MAX: u64 = 128 * 1024 * 1024;

/// Slices found beside a model, by file. `None` is a 3MF with no slice in it.
static SLICES: FileCache<Option<SliceContext>> = FileCache::new(16);

fn find_slice(model: &Path) -> Option<SliceContext> {
    siblings(model, &["gcode.3mf", "gcode"])
        .iter()
        .find_map(|path| SLICES.get(path, || read_slice(path)).ok()?.as_ref().clone())
}

fn read_slice(path: &Path) -> Result<Option<SliceContext>, String> {
    const UNREADABLE: &str = "Couldn't read the slice.";
    let meta = fs::symlink_metadata(path).map_err(|_| UNREADABLE)?;
    if !meta.is_file() || meta.len() > SLICE_MAX {
        return Err(UNREADABLE.into());
    }
    let file = fs::File::open(path).map_err(|_| UNREADABLE)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(UNREADABLE.into());
    }
    let archive = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_ascii_lowercase().ends_with(".3mf"));
    if !archive {
        return Ok(Some(parse_gcode(&mut BufReader::new(file))));
    }
    let mut bytes = Vec::new();
    if file.take(SLICE_MAX + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > SLICE_MAX {
        return Err(UNREADABLE.into());
    }
    Ok(sliced_3mf(&bytes))
}

fn sliced_3mf(bytes: &[u8]) -> Option<SliceContext> {
    let (mut slice, info) = threemf::read_3mf_slice_with(bytes, parse_gcode).ok()??;
    if let Some(info) = info {
        if let Some(v) = xml_metadata(&info, "prediction").and_then(|v| number(&v)) {
            if slice.prediction_s.is_none() && v >= 0.0 {
                slice.prediction_s = Some(v.round() as u64);
            }
        }
        if slice.weight_g.is_none() {
            slice.weight_g = xml_metadata(&info, "weight").and_then(|v| number(&v));
        }
        if slice.flushed_g.is_none() {
            slice.flushed_g = xml_metadata(&info, "flushed_filaments")
                .or_else(|| xml_metadata(&info, "flush_weight"))
                .and_then(|v| number(&v));
        }
    }
    Some(slice)
}

fn xml_metadata(xml: &str, key: &str) -> Option<String> {
    for part in xml.split("<metadata").skip(1) {
        let tag = part.split('>').next().unwrap_or("");
        if xml_attr(tag, "key").as_deref() == Some(key) {
            return xml_attr(tag, "value");
        }
    }
    None
}

fn xml_attr(tag: &str, name: &str) -> Option<String> {
    let pattern = format!(" {name}=");
    let rest = &tag[tag.find(&pattern)? + pattern.len()..];
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let rest = &rest[1..];
    Some(rest[..rest.find(quote)?].to_string())
}

fn number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

fn sum(text: &str) -> Option<f64> {
    let values: Option<Vec<f64>> = text.split([',', ';']).map(number).collect();
    values
        .filter(|v| !v.is_empty())
        .map(|v| round(v.iter().sum()))
}

/// `1d 2h 3m 4s`, or a number of seconds.
fn duration(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(seconds) = number(text) {
        return (seconds >= 0.0).then(|| seconds.round() as u64);
    }
    let mut total = 0.0;
    let mut any = false;
    for word in text.split_whitespace() {
        let unit = word.chars().last()?;
        let scale = match unit {
            'd' => 86400.0,
            'h' => 3600.0,
            'm' => 60.0,
            's' => 1.0,
            _ => return None,
        };
        let value = number(&word[..word.len() - unit.len_utf8()])?;
        if value < 0.0 {
            return None;
        }
        total += value * scale;
        any = true;
    }
    any.then(|| total.round() as u64)
}

fn parse_gcode(reader: &mut dyn BufRead) -> SliceContext {
    let mut slice = SliceContext::default();
    let mut total_weight = None;
    let mut filament_weight = None;
    let mut limited = reader.take(128 * 1024 * 1024);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match limited.read_until(b'\n', &mut raw) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&raw);
        let line = line.trim();
        if let Some(comment) = line.strip_prefix(';') {
            let comment = comment.trim();
            if let Some(generated) = comment.strip_prefix("generated by ") {
                let mut words = generated.split_whitespace();
                slice.slicer = words.next().and_then(optional);
                slice.slicer_version = words.next().and_then(optional);
                continue;
            }
            if let Some(rest) = comment
                .strip_prefix("BambuStudio ")
                .or_else(|| comment.strip_prefix("OrcaSlicer "))
            {
                if slice.slicer.is_none() {
                    slice.slicer = Some(if comment.starts_with("BambuStudio") {
                        "BambuStudio".into()
                    } else {
                        "OrcaSlicer".into()
                    });
                    slice.slicer_version = rest.split_whitespace().next().and_then(optional);
                }
            }
            let Some((key, value)) = comment.split_once('=').or_else(|| comment.split_once(':'))
            else {
                continue;
            };
            let value = value.trim();
            match key.trim().to_ascii_lowercase().as_str() {
                "printer_settings_id" => slice.printer_profile = optional(value),
                "estimated printing time (normal mode)" => {
                    if let Some(seconds) = duration(value) {
                        slice.prediction_s = Some(seconds);
                    }
                }
                "model printing time" => {
                    // Bambu: `; model printing time: 1h 2m; total estimated time: 1h 5m`
                    if slice.prediction_s.is_none() {
                        if let Some((_, total)) = value.split_once("total estimated time:") {
                            slice.prediction_s = duration(total);
                        }
                    }
                }
                "total filament used [g]" => total_weight = sum(value),
                "filament used [g]" => filament_weight = sum(value),
                "flushed filament [g]" | "flush filament [g]" | "total flushed filament [g]" => {
                    slice.flushed_g = sum(value);
                }
                _ => {}
            }
        } else if line.starts_with("EXCLUDE_OBJECT_DEFINE")
            && line["EXCLUDE_OBJECT_DEFINE".len()..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
        {
            slice.exclude_object = true;
        }
    }
    slice.weight_g = total_weight.or(filament_weight);
    slice
}

fn resin_format(file: &str) -> Option<&'static str> {
    let ext = Path::new(file).extension()?.to_str()?.to_ascii_lowercase();
    RESIN_EXTS.iter().copied().find(|allowed| *allowed == ext)
}

fn find_resin(config_dir: &Path, model: &Path) -> Option<ResinContext> {
    let path = siblings(model, RESIN_EXTS).into_iter().next()?;
    let mut ctx = super::resin::context_for_path(config_dir, &path);
    if let Some(file) = ctx.file.as_mut() {
        *file = clean(file);
    }
    Some(ctx)
}

fn heat(temp: Option<Temp>) -> Option<Heat> {
    temp.map(|t| Heat {
        current: t.now,
        target: t.target,
        source: None,
    })
}

fn state_name(state: JobState) -> &'static str {
    match state {
        JobState::Idle => "idle",
        JobState::Preparing => "preparing",
        JobState::Printing => "printing",
        JobState::Paused => "paused",
        JobState::Complete => "complete",
        JobState::Stopped => "stopped",
        JobState::Error => "error",
        JobState::Unknown => "unknown",
    }
}

fn cfs_context(cfs: Option<&Cfs>) -> CfsContext {
    let mut units: Vec<_> = cfs
        .into_iter()
        .flat_map(|c| c.boxes.iter())
        .filter(|unit| unit.kind == BoxKind::Cfs)
        .collect();
    units.sort_by_key(|unit| unit.id);
    units.truncate(8);
    if units.is_empty() {
        return CfsContext {
            connected: false,
            units: vec![CfsUnit {
                box_id: None,
                slots: (0..4)
                    .map(|i| CfsSlot {
                        slot: format!("A{}", i + 1),
                        material_id: None,
                        state: "unknown",
                        needs_edit: None,
                        kind: None,
                        name: None,
                        percent: None,
                    })
                    .collect(),
            }],
        };
    }
    CfsContext {
        connected: true,
        units: units
            .into_iter()
            .enumerate()
            .map(|(index, unit)| {
                let letter = char::from(b'A' + index as u8);
                CfsUnit {
                    box_id: Some(unit.id),
                    slots: (0..4i64)
                        .map(|i| {
                            let label = format!("{letter}{}", i + 1);
                            match unit.slots.iter().find(|s| s.at.slot_id == i) {
                                Some(slot) if slot.state != SlotState::Empty => {
                                    let kind = optional(&slot.material);
                                    let name = optional(&slot.name);
                                    CfsSlot {
                                        slot: label,
                                        material_id: Some(slot.at.slot_id),
                                        state: match slot.state {
                                            SlotState::Rfid => "rfid",
                                            SlotState::Manual => "manual",
                                            SlotState::Empty => "empty",
                                            SlotState::Unread => "unread",
                                        },
                                        needs_edit: Some(
                                            kind.is_none()
                                                || name.is_none()
                                                || slot.unread()
                                                || slot.needs_edit(),
                                        ),
                                        kind,
                                        name,
                                        percent: slot.percent,
                                    }
                                }
                                Some(_) => CfsSlot {
                                    slot: label,
                                    material_id: Some(i),
                                    state: "empty",
                                    needs_edit: Some(false),
                                    kind: None,
                                    name: None,
                                    percent: None,
                                },
                                None => CfsSlot {
                                    slot: label,
                                    material_id: Some(i),
                                    state: "unknown",
                                    needs_edit: None,
                                    kind: None,
                                    name: None,
                                    percent: None,
                                },
                            }
                        })
                        .collect(),
                }
            })
            .collect(),
    }
}

fn assemble(
    model: Option<ModelContext>,
    printer_name: Option<String>,
    snapshot: Option<PrinterRead>,
    slice: Option<SliceContext>,
    mut resin: ResinContext,
    lan: bool,
) -> ContextReply {
    let mut cfs = cfs_context(None);
    let mut camera = CameraContext {
        available: false,
        transport: None,
        snapshot_jpeg_attached: false,
        snapshot: None,
    };
    let mut state = None;
    let mut halot = false;
    let mut objects = false;

    let printer = printer_name.map(|name| {
        let mut printer = PrinterContext {
            name: clean(&name),
            online: false,
            state: None,
            temps: Temps::default(),
            progress: None,
            errors: Vec::new(),
            excluded_objects: Vec::new(),
        };
        match snapshot {
            Some(Ok(snap)) => {
                let t = snap.telemetry;
                halot = snap.fingerprint.bucket == Bucket::Halot;
                state = Some(t.state);
                printer.online = true;
                printer.state = Some(state_name(t.state));
                printer.temps = Temps {
                    nozzle: heat(t.nozzle),
                    bed: heat(t.bed),
                    chamber: heat(t.chamber).map(|mut h| {
                        h.source = Some(snap.fingerprint.bucket.label());
                        h
                    }),
                };
                if let Some(file) = t.file.as_deref() {
                    if let Some(format) = resin_format(file) {
                        let same_file = resin
                            .file
                            .as_deref()
                            .is_some_and(|existing| existing.eq_ignore_ascii_case(file));
                        let issues = if same_file {
                            resin.issues.clone()
                        } else {
                            ResinIssues::default()
                        };
                        let layers = t
                            .layers
                            .or_else(|| same_file.then_some(resin.layers).flatten());
                        resin = ResinContext {
                            file: Some(clean(file)),
                            format: Some(format.to_string()),
                            layers,
                            issues,
                        };
                    }
                }
                if t.state == JobState::Error {
                    push_error(
                        &mut printer.errors,
                        t.message
                            .as_deref()
                            .filter(|m| !m.trim().is_empty())
                            .unwrap_or("The printer reports a fault."),
                    );
                } else if let Some(message) = t.message.as_deref() {
                    if message.to_ascii_lowercase().starts_with("printer fault") {
                        push_error(&mut printer.errors, message);
                    }
                }
                if let Some(error) = t.box_status.as_ref().and_then(|b| b.error.as_deref()) {
                    push_error(&mut printer.errors, error);
                }
                if let Some(found) = snap.cfs.as_ref() {
                    for unit in found.boxes.iter().filter(|u| u.kind == BoxKind::Cfs) {
                        if let Some(error) = unit.error.as_deref() {
                            push_error(&mut printer.errors, error);
                        }
                    }
                }
                if let Some(exclude) = t.exclude_object {
                    objects = !exclude.objects.is_empty();
                    printer.excluded_objects = exclude
                        .excluded
                        .iter()
                        .take(LIST_MAX)
                        .map(|o| clean(o))
                        .collect();
                }
                if t.file.is_some() || t.state.busy() {
                    printer.progress = Some(Progress {
                        file: t.file.as_deref().map(clean),
                        file_position_pct: t.progress_pct,
                        time_left_s: t.eta_secs,
                        layer: t.layer,
                        total_layers: t.layers,
                    });
                }
                cfs = cfs_context(snap.cfs.as_ref());
                if lan && !halot && is_k2_plus(snap.fingerprint.model.as_deref(), &name) {
                    camera.available = true;
                    camera.transport = Some("webrtc");
                }
            }
            Some(Err(error)) => push_error(&mut printer.errors, &error),
            None => {}
        }
        printer
    });

    let stage = if state.is_some_and(JobState::busy) {
        "printing"
    } else if resin.file.is_some() || halot {
        "resin"
    } else if slice.is_some() {
        "sliced"
    } else {
        "prepare"
    };

    let mut actions = AllowedActions {
        tier0: vec!["read_ledger"],
        tier1: vec!["update_ledger"],
        tier2_requires_confirmation: Vec::new(),
    };
    if model.is_some() {
        actions.tier0.push("inspect_mesh");
        actions.tier1.extend([
            "transform_copy",
            "repair_mesh_copy",
            "slice_model",
            "split_model_copy",
        ]);
    }
    if slice.is_some() {
        actions.tier0.push("read_slice");
    }
    if resin.file.is_some() {
        actions.tier0.push("inspect_resin");
    }
    if let Some(state) = state {
        actions.tier0.push("read_printer_telemetry");
        if cfs.connected {
            actions.tier0.push("read_cfs");
        }
        if camera.available {
            actions.tier0.push("camera_snapshot");
        }
        let physical = &mut actions.tier2_requires_confirmation;
        if halot {
            if state.ready() {
                physical.push("upload_resin");
                if resin.file.is_some() {
                    physical.push("start_resin_print");
                }
            } else if state.busy() {
                if state != JobState::Paused {
                    physical.push("pause_print");
                }
                physical.push("cancel_print");
            } else {
                physical.push("cancel_print");
            }
        } else {
            if state.ready() {
                physical.extend([
                    "heat",
                    "home_axes",
                    "load_unload_filament",
                    "start_print",
                    "set_light",
                    "raw_gcode",
                ]);
                if cfs
                    .units
                    .iter()
                    .flat_map(|u| u.slots.iter())
                    .any(|s| s.state == "manual")
                {
                    physical.push("modify_cfs_material");
                }
            } else if state.busy() {
                physical.push(if state == JobState::Paused {
                    "resume_print"
                } else {
                    "pause_print"
                });
                physical.extend(["cancel_print", "set_light"]);
                if objects {
                    physical.push("exclude_object");
                }
            } else {
                // Stopping stays possible when the printer reports a fault.
                physical.push("cancel_print");
            }
        }
    }

    ContextReply {
        print_lab_context: PrintLabContext {
            schema_version: 1,
            stage,
            model,
            printer,
            cfs,
            slice,
            slicer: None,
            resin,
            camera,
            allowed_actions: actions,
        },
    }
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
