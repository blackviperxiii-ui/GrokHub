//! Build the 3MF an engine slices: the models on the plate, which filament each
//! one uses, and the chosen presets.
//!
//! Some engines can't import several models, arrange them, or take presets
//! beside a 3MF (Creality Print has no flag for any of it), so the file has to
//! say everything. The layout was worked out from files the slicers saved and
//! from what their command lines accept.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Write};

use quick_xml::escape::escape;
use serde_json::{json, Map, Value};

use super::super::engines::EngineId;
use super::super::layout::{main_entry, Layout};
use super::super::painted::{attr, broken, open, read_named, Painted};
use super::super::plate::{apply, transform_items, unit_mm, PlateMatrix, Scratch};
use super::super::profiles::{BuildVolume, ResolvedProfiles};
use super::super::threemf::{read_obj, read_stl, write_3mf, MeshData};
use super::sanitize::{self, SettingRepair};
use super::settings::{plain, text};
use super::{invalid, layers, SliceError, SliceJob};

pub(super) const PARTS: &str = "Metadata/model_settings.config";
pub(super) const PROJECT_SETTINGS: &str = "Metadata/project_settings.config";
const TYPES: &str = "[Content_Types].xml";
/// Inflated bytes read from one job file.
pub(super) const MAX_INFLATED: u64 = 1024 * 1024 * 1024;
/// Space between models, and between models and the prime tower.
const GAP: f64 = 6.0;
/// The brim around the prime tower.
const TOWER_BRIM: f64 = 3.0;
/// Colors for filaments whose preset names none, so slots stay apart.
const COLORS: [&str; 8] = [
    "#F2754E", "#2F80ED", "#27AE60", "#F2C94C", "#9B51E0", "#56CCF2", "#828282", "#EB5757",
];
/// Keys that describe a preset rather than set anything. OrcaSlicer drops the
/// settings after a `renamed_from` or a filament's `bed_type`, without a word.
pub(super) const PRESET_ONLY: [&str; 17] = [
    "name",
    "type",
    "from",
    "instantiation",
    "setting_id",
    "inherits",
    "renamed_from",
    "bed_type",
    "compatible_printers",
    "compatible_printers_condition",
    "compatible_prints",
    "compatible_prints_condition",
    "description",
    "filament_id",
    "url",
    "is_custom_defined",
    "version",
];

type Point = [f64; 3];
type Bounds = (Point, Point);

/// A plate ready to slice.
pub(super) struct Project {
    pub package: Vec<u8>,
    /// The color of each filament.
    pub colors: Vec<String>,
}

fn lower_extension(path: &std::path::Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn stem(path: &std::path::Path) -> String {
    let stem = path.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

/// The job as a project of the Bambu family. `application` is the program the
/// file says it comes from: each engine trusts plates and positions only from
/// names it knows.
#[cfg(test)]
pub(super) fn project(job: &SliceJob<'_>, application: &str) -> Result<Project, SliceError> {
    let engine = if application.starts_with("Creality") {
        EngineId::CrealityPrint
    } else if application.starts_with("Bambu") {
        EngineId::BambuStudio
    } else {
        EngineId::OrcaSlicer
    };
    project_for_engine(engine, job, application, &mut Vec::new())
}

pub(super) fn project_for_engine(
    engine: EngineId,
    job: &SliceJob<'_>,
    application: &str,
    repairs: &mut Vec<SettingRepair>,
) -> Result<Project, SliceError> {
    let bed = bed(job.profiles)?;
    let filaments = job.profiles.filaments.len();
    let (package, parts, saved, made) = match &job.models[..] {
        [only] if lower_extension(&only.path) == "3mf" => {
            let package = fs::read(&only.path).map_err(|e| invalid(e.to_string()))?;
            let mut budget = MAX_INFLATED;
            let mut archive = open(&package).map_err(invalid)?;
            let mut read = |name| read_named(&mut archive, name, &mut budget).map_err(invalid);
            let parts = read(PARTS)?;
            let saved = read(PROJECT_SETTINGS)?.and_then(|s| serde_json::from_str(&s).ok());
            check_filaments(&package, parts.as_deref(), only.filament, filaments)?;
            check_prusa_project(&package)?;
            let package = match only.transform {
                Some(matrix) => transform_items(&package, |_| matrix).map_err(invalid)?,
                None => package,
            };
            (package, parts, saved, None)
        }
        _ => {
            let loaded = meshes(job)?;
            let owners: Vec<_> = loaded
                .iter()
                .map(|(mesh, filament)| (mesh.name.clone().unwrap_or_default(), *filament))
                .collect();
            let shapes: Vec<_> = loaded.into_iter().map(|(mesh, _)| mesh).collect();
            (plain_3mf(&shapes)?, None, None, Some(owners))
        }
    };
    let plates = parts
        .as_deref()
        .map_or(Ok(1), plate_count)
        .map_err(invalid)?;
    if job.plate > plates {
        return Err(invalid(format!(
            "plate {} is not in this file, which has {plates}",
            job.plate
        )));
    }
    let mut settings = project_settings(job.profiles, saved.as_ref());
    sanitize::sanitize_map(engine, &mut settings, true, repairs);
    let package = if plates > 1 {
        // The other plates sit beside the bed, so nothing here may move.
        if job.placed() {
            return Err(invalid(format!(
                "this file has {plates} plates of its own. Reset its place on the plate to keep them"
            )));
        }
        if job.arrange == Some(true) || job.orient {
            return Err(invalid(format!(
                "this file has {plates} plates of its own. Leave arranging and orienting off to keep them"
            )));
        }
        package
    } else {
        let layout = Layout::read(&package, MAX_INFLATED).map_err(invalid)?;
        let printed = printed_items(&layout, parts.as_deref())?;
        let all = item_bounds(&layout)?;
        let bounds: Vec<Bounds> = printed.iter().map(|n| all[*n]).collect();
        let gap = gap(job.profiles);
        let mut moves = moves(job, &bounds, &bed, gap).map_err(invalid)?;
        if filaments > 1 {
            let side = tower_side(&settings, filaments);
            let placed: Vec<_> = bounds
                .iter()
                .zip(&moves)
                .map(|(b, m)| moved(b, m))
                .collect();
            let mut corner = beside(&around(&placed), side, gap + TOWER_BRIM, &bed);
            if corner.is_none() && job.arranges() {
                // No room around the middle, so the tower gets a place in a row.
                let room = side + 2.0 * TOWER_BRIM;
                let mut all = bounds.clone();
                all.push(([0.0; 3], [room, room, 0.0]));
                if let Ok(mut packed) = place(&all, &bed, true, gap) {
                    corner = packed
                        .pop()
                        .map(|at| [at[0] + TOWER_BRIM, at[1] + TOWER_BRIM]);
                    moves = packed;
                }
            }
            if let Some([x, y]) = corner {
                for (key, value) in [
                    ("wipe_tower_x", json!([format!("{x:.3}")])),
                    ("wipe_tower_y", json!([format!("{y:.3}")])),
                    // Turned, it would stand on the other side of that corner.
                    ("wipe_tower_rotation_angle", json!("0")),
                    ("prime_tower_width", json!(plain(side))),
                ] {
                    settings.insert(key.into(), value);
                }
            }
        }
        if moves.iter().all(|m| *m == [0.0; 3]) {
            package
        } else {
            // What doesn't print stays where the person parked it.
            let mut by = vec![[0.0; 3]; all.len()];
            for (n, by_n) in printed.iter().zip(moves) {
                by[*n] = by_n;
            }
            transform_items(&package, |n| shift(by[n])).map_err(invalid)?
        }
    };
    let parts = match parts {
        Some(parts) => {
            let (cleaned, _) =
                sanitize::sanitize_model_settings_xml(engine, &parts, repairs).map_err(invalid)?;
            cleaned
        }
        None => {
            let layout = Layout::read(&package, MAX_INFLATED).map_err(invalid)?;
            let objects: Vec<&str> = layout.item_objects().collect();
            let owners = made.unwrap_or_else(|| {
                let model = &job.models[0];
                let owner = (stem(&model.path), model.filament.unwrap_or(1));
                vec![owner; objects.len()]
            });
            model_settings(&objects, &owners)
        }
    };
    let settings = serde_json::to_vec_pretty(&settings).map_err(|e| invalid(e.to_string()))?;
    let mut files = vec![(PARTS, parts.into_bytes()), (PROJECT_SETTINGS, settings)];
    files.extend(layers::files(job.profiles, &package).map_err(invalid)?);
    let without = layers::turned_off(job.profiles);
    let package = assemble(&package, application, &files, &without).map_err(invalid)?;
    Ok(Project {
        package,
        colors: colors(job.profiles, saved.as_ref()),
    })
}

/// The job as plain shapes on the plate, for an engine that reads nothing else.
pub(super) fn shapes(job: &SliceJob<'_>) -> Result<Vec<MeshData>, SliceError> {
    if job.plate > 1 {
        return Err(invalid("this slicer works on one plate at a time"));
    }
    let mut meshes: Vec<MeshData> = meshes(job)?.into_iter().map(|(mesh, _)| mesh).collect();
    let bounds: Vec<Bounds> = meshes
        .iter()
        .map(|m| bounds_of(&m.vertices))
        .collect::<Option<_>>()
        .ok_or_else(|| invalid("a model has no shape"))?;
    let bed = bed(job.profiles)?;
    let moves = moves(job, &bounds, &bed, gap(job.profiles)).map_err(invalid)?;
    for (mesh, by) in meshes.iter_mut().zip(moves) {
        for vertex in &mut mesh.vertices {
            *vertex = add(*vertex, by);
        }
    }
    Ok(meshes)
}

/// The box around every shape.
pub(super) fn bounds(meshes: &[MeshData]) -> Option<Bounds> {
    let all: Option<Vec<_>> = meshes.iter().map(|m| bounds_of(&m.vertices)).collect();
    all.map(|all| around(&all))
}

/// Plain shapes as a 3MF with nothing but geometry.
pub(super) fn plain_3mf(meshes: &[MeshData]) -> Result<Vec<u8>, SliceError> {
    let scratch = Scratch::new().map_err(invalid)?;
    let path = scratch.0.join("plate.3mf");
    write_3mf(&path, meshes, &BTreeMap::new()).map_err(invalid)?;
    fs::read(&path).map_err(|e| invalid(e.to_string()))
}

fn bed(profiles: &ResolvedProfiles) -> Result<BuildVolume, SliceError> {
    profiles
        .build_volume()
        .ok_or_else(|| invalid("this printer has no build volume"))
}

/// Every model of the job as shapes and the filament of each, from 1. The
/// parts of a 3MF stay where they are.
fn meshes(job: &SliceJob<'_>) -> Result<Vec<(MeshData, usize)>, SliceError> {
    let mut out = Vec::new();
    for model in &job.models {
        let name = stem(&model.path);
        let loaded = match lower_extension(&model.path).as_str() {
            "stl" => vec![read_stl(&model.path).map_err(invalid)?],
            "obj" => vec![read_obj(&model.path).map_err(invalid)?],
            "3mf" => flatten(&fs::read(&model.path).map_err(|e| invalid(e.to_string()))?)?,
            _ => {
                return Err(invalid(format!(
                    "{name}: only STL, OBJ and 3MF files can be sliced"
                )))
            }
        };
        for mesh in loaded {
            let mut mesh = weld(&mesh);
            if mesh.triangles.is_empty() {
                return Err(invalid(format!("{name} has no shape")));
            }
            if let Some(matrix) = &model.transform {
                for vertex in &mut mesh.vertices {
                    *vertex = apply(matrix, *vertex);
                }
                if !mesh.vertices.iter().flatten().all(|v| v.is_finite()) {
                    return Err(invalid(format!("{name} has invalid coordinates")));
                }
            }
            mesh.name = Some(name.clone());
            out.push((mesh, model.filament.unwrap_or(1)));
        }
    }
    Ok(out)
}

/// The parts on a 3MF's bed as plain shapes. What a plain shape can't carry
/// stops the slice, so nothing goes missing from the print unnoticed.
fn flatten(package: &[u8]) -> Result<Vec<MeshData>, SliceError> {
    check_prusa_project(package)?;
    let mut archive = open(package).map_err(invalid)?;
    let mut budget = MAX_INFLATED;
    let parts = read_named(&mut archive, PARTS, &mut budget).map_err(invalid)?;
    if let Some(parts) = &parts {
        if plate_count(parts).map_err(invalid)? > 1 {
            return Err(invalid(
                "a 3MF with several plates has to be sliced alone, with Creality Print or OrcaSlicer",
            ));
        }
        if parts.contains("subtype=\"") && has_helper_parts(parts).map_err(invalid)? {
            return Err(invalid(
                "a 3MF with modifier or support parts has to be sliced alone, with Creality Print, Bambu Studio or OrcaSlicer",
            ));
        }
    }
    let summary = Painted::read_summary(package).map_err(invalid)?;
    if summary.has_paint_color
        || summary
            .filaments
            .iter()
            .any(|f| f.from_paint && f.index > 1)
    {
        return Err(invalid(
            "a painted or multicolor 3MF has to be sliced alone, with Creality Print, Bambu Studio or OrcaSlicer",
        ));
    }
    let layout = Layout::read_with(package, MAX_INFLATED, true).map_err(invalid)?;
    let unit = unit_mm(layout.unit()).map_err(invalid)?;
    let mut items = layout.item_triangles().map_err(invalid)?;
    let printed = printed_items(&layout, parts.as_deref())?;
    Ok(printed
        .into_iter()
        .map(|n| std::mem::take(&mut items[n]))
        .map(|faces| MeshData {
            name: None,
            triangles: (0..faces.len())
                .map(|n| [n * 3, n * 3 + 1, n * 3 + 2])
                .collect(),
            vertices: faces
                .into_iter()
                .flatten()
                .map(|p| p.map(|v| v * unit))
                .collect(),
        })
        .collect())
}

/// Join corners that share a point. An STL repeats them for every triangle,
/// and a 3MF written that way reads as loose triangles, not a solid.
fn weld(mesh: &MeshData) -> MeshData {
    let mut seen: HashMap<[u64; 3], usize> = HashMap::with_capacity(mesh.vertices.len() / 4);
    let mut out = MeshData {
        name: None,
        vertices: Vec::new(),
        triangles: Vec::with_capacity(mesh.triangles.len()),
    };
    for triangle in &mesh.triangles {
        let corners = triangle.map(|n| {
            // `+ 0.0` turns -0 into 0, which is the same place.
            let point = mesh.vertices[n].map(|v| v + 0.0);
            *seen.entry(point.map(f64::to_bits)).or_insert_with(|| {
                out.vertices.push(point);
                out.vertices.len() - 1
            })
        });
        let [a, b, c] = corners;
        if a != b && b != c && a != c {
            out.triangles.push(corners);
        }
    }
    out
}

/// Refuse a 3MF that prints with filaments the job doesn't have: engines fall
/// back to the first one, or crash.
fn check_filaments(
    package: &[u8],
    parts: Option<&str>,
    chosen: Option<usize>,
    filaments: usize,
) -> Result<(), SliceError> {
    if chosen.is_some() && parts.is_some() {
        return Err(invalid(
            "this 3MF already says which filament each part uses, so leave its filament out",
        ));
    }
    let summary = Painted::read_summary(package).map_err(invalid)?;
    // A palette may hold more colors than the model uses.
    let used = summary.filaments.iter().filter(|f| f.from_paint);
    let most = used.map(|f| usize::from(f.index)).max().unwrap_or(1);
    if most > filaments {
        return Err(invalid(format!(
            "this 3MF uses filament {most}, and the job has {filaments}. Add the missing filaments, in the file's order"
        )));
    }
    Ok(())
}

/// Refuse a PrusaSlicer project whose parts need more than their shapes. It
/// keeps that in a file of its own, which no engine here reads.
fn check_prusa_project(package: &[u8]) -> Result<(), SliceError> {
    let mut archive = open(package).map_err(invalid)?;
    let mut budget = MAX_INFLATED;
    let mut read = |name: &str| read_named(&mut archive, name, &mut budget).map_err(invalid);
    let Some(parts) = read("Metadata/Slic3r_PE_model.config")? else {
        return Ok(());
    };
    let mut more = false;
    each_tag(&parts, |tag| {
        let value = attr(tag, "value")?;
        more |= match (attr(tag, "key")?.as_deref(), value.as_deref()) {
            (Some("extruder"), Some(n)) => !matches!(n, "0" | "1"),
            (Some("volume_type"), Some(kind)) => kind != "ModelPart",
            (Some("modifier"), Some(on)) => on != "0",
            _ => false,
        };
        Ok(())
    })
    .map_err(invalid)?;
    if !more {
        let model = read(&main_entry(package).map_err(invalid)?)?.unwrap_or_default();
        more = model.contains("mmu_segmentation=\"");
    }
    if more {
        return Err(invalid(
            "this PrusaSlicer project has painted colors, modifiers or a second filament, which only PrusaSlicer reads. Export its parts as STL files and pick a filament for each",
        ));
    }
    Ok(())
}

/// The build items that print: those the file doesn't switch off, and with a
/// list of what is on the plate, only those on it.
pub(super) fn printed_items(
    layout: &Layout,
    parts: Option<&str>,
) -> Result<Vec<usize>, SliceError> {
    let listed = parts.map_or(Ok(HashMap::new()), on_plate);
    let listed = listed.map_err(invalid)?;
    let mut copies: HashMap<&str, usize> = HashMap::new();
    let items: Vec<(usize, bool)> = layout
        .item_objects()
        .zip(layout.item_printable())
        .enumerate()
        .filter_map(|(n, (object, printable))| {
            let copy = copies.entry(object).or_default();
            let here = listed.contains_key(&(object.to_string(), *copy));
            *copy += 1;
            printable.then_some((n, here))
        })
        .collect();
    // A list that names nothing here is about some other file.
    let any = items.iter().any(|(_, here)| *here);
    let printed: Vec<usize> = items
        .into_iter()
        .filter(|(_, here)| *here || !any)
        .map(|(n, _)| n)
        .collect();
    if printed.is_empty() {
        return Err(invalid("the 3MF has nothing on the plate that prints"));
    }
    Ok(printed)
}

/// [`printed_items`] of each plate that has any.
pub(super) fn plates(layout: &Layout, parts: Option<&str>) -> Result<Vec<Vec<usize>>, SliceError> {
    let printed = printed_items(layout, parts)?;
    let listed = parts.map_or(Ok(HashMap::new()), on_plate);
    let listed = listed.map_err(invalid)?;
    let mut copies: HashMap<&str, usize> = HashMap::new();
    let mut plates: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (n, object) in layout.item_objects().enumerate() {
        let copy = copies.entry(object).or_default();
        let plate = listed.get(&(object.to_string(), *copy)).copied();
        *copy += 1;
        if printed.contains(&n) {
            plates.entry(plate.unwrap_or_default()).or_default().push(n);
        }
    }
    Ok(plates.into_values().collect())
}

/// Modifiers, support blockers and the like: the object and the part of it.
pub(super) fn helper_parts(parts: &str) -> Result<HashSet<(String, String)>, String> {
    let mut found = HashSet::new();
    let mut object = String::new();
    each_tag(parts, |tag| {
        let id = || Ok::<_, String>(attr(tag, "id")?.unwrap_or_default().into_owned());
        match tag.local_name().as_ref() {
            "object" => object = id()?,
            "part" if attr(tag, "subtype")?.is_some_and(|kind| kind != "normal_part") => {
                found.insert((object.clone(), id()?));
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(found)
}

/// The objects a project lists on its plates, each with the number of its copy
/// and of its plate.
fn on_plate(parts: &str) -> Result<HashMap<(String, usize), usize>, String> {
    let mut found = HashMap::new();
    let mut object = None;
    let mut plate = 0;
    each_tag(parts, |tag| {
        match tag.local_name().as_ref() {
            "plate" => plate += 1,
            "model_instance" => object = None,
            _ => {}
        }
        match attr(tag, "key")?.as_deref() {
            Some("object_id") => object = attr(tag, "value")?.map(|id| id.into_owned()),
            Some("instance_id") => {
                let copy = attr(tag, "value")?.and_then(|n| n.parse().ok());
                found.extend(object.take().zip(copy).map(|at| (at, plate)));
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(found)
}

fn plate_count(parts: &str) -> Result<u32, String> {
    let mut count = 0;
    each_tag(parts, |tag| {
        count += u32::from(tag.local_name().as_ref() == "plate");
        Ok(())
    })?;
    Ok(count.max(1))
}

fn has_helper_parts(parts: &str) -> Result<bool, String> {
    let mut found = false;
    each_tag(parts, |tag| {
        found |= attr(tag, "subtype")?.is_some_and(|kind| kind != "normal_part");
        Ok(())
    })?;
    Ok(found)
}

fn each_tag(
    xml: &str,
    mut on: impl FnMut(&quick_xml::events::BytesStart<'_>) -> Result<(), String>,
) -> Result<(), String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Start(tag) | Event::Empty(tag) => on(&tag)?,
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn bounds_of(points: &[Point]) -> Option<Bounds> {
    let mut out = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for p in points {
        for i in 0..3 {
            out.0[i] = out.0[i].min(p[i]);
            out.1[i] = out.1[i].max(p[i]);
        }
    }
    out.0[0].is_finite().then_some(out)
}

fn around(all: &[Bounds]) -> Bounds {
    let corners: Vec<Point> = all.iter().flat_map(|b| [b.0, b.1]).collect();
    bounds_of(&corners).unwrap_or_default()
}

fn item_bounds(layout: &Layout) -> Result<Vec<Bounds>, SliceError> {
    let unit = unit_mm(layout.unit()).map_err(invalid)?;
    let bounds = layout
        .item_bounds()
        .filter(|b| !b.is_empty())
        .ok_or_else(|| invalid("the 3MF has nothing on the plate"))?;
    Ok(bounds
        .into_iter()
        .map(|(a, b)| (a.map(|v| v * unit), b.map(|v| v * unit)))
        .collect())
}

fn add(p: Point, by: Point) -> Point {
    [p[0] + by[0], p[1] + by[1], p[2] + by[2]]
}

fn moved(b: &Bounds, by: &Point) -> Bounds {
    (add(b.0, *by), add(b.1, *by))
}

fn shift([x, y, z]: Point) -> PlateMatrix {
    [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, x, y, z]
}

/// Room between models: a brim around each needs its own.
fn gap(profiles: &ResolvedProfiles) -> f64 {
    let brim = match text(&profiles.process, "brim_type").as_deref() {
        Some("outer_only" | "outer_and_inner") => text(&profiles.process, "brim_width"),
        _ => None,
    };
    let brim = brim.and_then(|w| w.parse::<f64>().ok()).unwrap_or(0.0);
    GAP + 2.0 * brim.max(0.0)
}

/// A layout the person made stays exactly where they put it, or is refused.
fn moves(
    job: &SliceJob<'_>,
    bounds: &[Bounds],
    bed: &BuildVolume,
    gap: f64,
) -> Result<Vec<Point>, String> {
    if !job.placed() {
        return place(bounds, bed, job.arranges(), gap);
    }
    const CLOSE: f64 = 0.05;
    let low = [bed.min[0], bed.min[1], 0.0];
    for (min, max) in bounds {
        if (0..3).any(|i| min[i] < low[i] - CLOSE || max[i] > low[i] + bed.size[i] + CLOSE) {
            return Err(
                "a model is outside the build volume. Move it back onto the plate or arrange the models"
                    .into(),
            );
        }
    }
    Ok(vec![[0.0; 3]; bounds.len()])
}

/// How far to move each model so all of them stand on the bed. Without
/// `arrange` they keep their places, moving together only if they are off it.
fn place(
    bounds: &[Bounds],
    bed: &BuildVolume,
    arrange: bool,
    gap: f64,
) -> Result<Vec<Point>, String> {
    // Rounding in a file mustn't count as standing off the bed.
    const CLOSE: f64 = 0.01;
    let [width, depth, height] = bed.size;
    let too_big = |what: &str, (min, max): &Bounds| {
        let size = [0, 1, 2].map(|i| max[i] - min[i]);
        (size[0] > width + CLOSE || size[1] > depth + CLOSE || size[2] > height + CLOSE).then(
            || {
                format!(
                    "{what} {:.1} x {:.1} x {:.1} mm and this printer holds {width} x {depth} x {height} mm",
                    size[0], size[1], size[2]
                )
            },
        )
    };
    if let Some(why) = bounds.iter().find_map(|b| too_big("a model is", b)) {
        return Err(why);
    }
    let middle = [bed.min[0] + width / 2.0, bed.min[1] + depth / 2.0];
    if !arrange {
        let (min, max) = around(bounds);
        if let Some(why) = too_big("the models together take", &(min, max)) {
            return Err(format!("{why}. Turn arranging on"));
        }
        let on_bed = (0..2)
            .all(|i| min[i] >= bed.min[i] - CLOSE && max[i] <= bed.min[i] + bed.size[i] + CLOSE);
        let across = |i: usize| match on_bed {
            true => 0.0,
            false => middle[i] - (min[i] + max[i]) / 2.0,
        };
        let down = if min[2].abs() <= CLOSE { 0.0 } else { -min[2] };
        return Ok(vec![[across(0), across(1), down]; bounds.len()]);
    }
    // Rows of models, deepest first, then the whole block to the middle.
    let mut order: Vec<usize> = (0..bounds.len()).collect();
    let size = |n: usize, i: usize| bounds[n].1[i] - bounds[n].0[i];
    order.sort_by(|a, b| size(*b, 1).total_cmp(&size(*a, 1)));
    let mut corners = vec![[0.0; 2]; bounds.len()];
    let (mut x, mut y, mut row, mut widest) = (0.0, 0.0, 0.0, 0.0f64);
    for &n in &order {
        if x > 0.0 && x + size(n, 0) > width + CLOSE {
            x = 0.0;
            y += row + gap;
            row = 0.0;
        }
        corners[n] = [x, y];
        x += size(n, 0) + gap;
        row = f64::max(row, size(n, 1));
        widest = widest.max(x - gap);
    }
    if y + row > depth + CLOSE {
        return Err("the models don't fit on one plate. Slice fewer at a time".into());
    }
    let start = [middle[0] - widest / 2.0, middle[1] - (y + row) / 2.0];
    Ok(bounds
        .iter()
        .zip(corners)
        .map(|((min, _), at)| {
            [
                start[0] + at[0] - min[0],
                start[1] + at[1] - min[1],
                -min[2],
            ]
        })
        .collect())
}

/// How wide and deep a prime tower to make room for. The slicers size it by
/// what each layer primes: some as a square, some as deep as its width needs.
/// Presets ask for widths up to 180 mm, which few beds have beside a model.
fn tower_side(settings: &Map<String, Value>, filaments: usize) -> f64 {
    let number = |key: &str| text(settings, key).and_then(|v| v.parse::<f64>().ok());
    let flushed = settings
        .get("flush_volumes_matrix")
        .and_then(Value::as_array);
    let flushed = flushed.into_iter().flatten();
    let flushed = flushed.filter_map(|v| v.as_str()?.parse::<f64>().ok());
    let flushed = match text(settings, "purge_in_prime_tower").as_deref() {
        Some("0") => 0.0,
        _ => flushed.fold(0.0, f64::max),
    };
    let each = number("prime_volume").unwrap_or(45.0) + flushed;
    let layer = number("layer_height").filter(|h| *h > 0.0).unwrap_or(0.2);
    let square = (each * filaments as f64 / layer).sqrt();
    let width = number("prime_tower_width").unwrap_or(40.0).min(40.0);
    (width.max(square) + 1.0).ceil()
}

/// Where a tower of `side` stands clear of the models and inside the bed. Its
/// preset place is a fixed one, and no engine slices a model that stands there.
fn beside((min, max): &Bounds, side: f64, gap: f64, bed: &BuildVolume) -> Option<[f64; 2]> {
    let end = [bed.min[0] + bed.size[0], bed.min[1] + bed.size[1]];
    let block = side + gap + TOWER_BRIM;
    let along = |i: usize| {
        let last = end[i] - side - TOWER_BRIM;
        min[i].clamp(bed.min[i] + TOWER_BRIM, last.max(bed.min[i] + TOWER_BRIM))
    };
    if max[0] + block <= end[0] {
        Some([max[0] + gap, along(1)])
    } else if min[0] - block >= bed.min[0] {
        Some([min[0] - gap - side, along(1)])
    } else if max[1] + block <= end[1] {
        Some([along(0), max[1] + gap])
    } else if min[1] - block >= bed.min[1] {
        Some([along(0), min[1] - gap - side])
    } else {
        None
    }
}

/// The colors of the job's filaments: the file's own, the preset's, or one
/// that tells the slots apart.
pub(super) fn colors(
    profiles: &ResolvedProfiles,
    saved: Option<&Map<String, Value>>,
) -> Vec<String> {
    let saved = saved
        .and_then(|s| s.get("filament_colour")?.as_array())
        .cloned()
        .unwrap_or_default();
    let is_color = |c: &str| c.len() > 3 && c.starts_with('#');
    let preset = |f| text(f, "default_filament_colour").or_else(|| text(f, "filament_colour"));
    profiles
        .filaments
        .iter()
        .enumerate()
        .map(|(n, filament)| {
            let saved = saved.get(n).and_then(Value::as_str).map(str::to_string);
            saved
                .filter(|c| is_color(c))
                .or_else(|| preset(filament).filter(|c| is_color(c)))
                .unwrap_or_else(|| COLORS[n % COLORS.len()].into())
        })
        .collect()
}

/// Every chosen preset as one project: filament keys hold a value per slot.
fn project_settings(
    profiles: &ResolvedProfiles,
    saved: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut out = Map::new();
    let sets = |key: &str| !PRESET_ONLY.contains(&key);
    for profile in [&profiles.machine, &profiles.process] {
        out.extend(
            profile
                .iter()
                .filter(|(key, _)| sets(key))
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    let filaments = &profiles.filaments;
    let keys = filaments.iter().flat_map(Map::keys).filter(|key| sets(key));
    for key in keys {
        // Never copy one spool's calibration into an unmeasured slot. A
        // project requires an entry per filament, even with PA disabled.
        let of = |f: &Map<String, Value>| match f.get(key)? {
            Value::Array(list) => list.first().cloned(),
            value => Some(value.clone()),
        };
        let fallback = match key.as_str() {
            "pressure_advance"
            | "enable_pressure_advance"
            | "adaptive_pressure_advance"
            | "filament_max_volumetric_speed" => json!("0"),
            // Creality Print 8 uses default_flush_multiplier; keep a sane fill
            // when a multi-slot project copies the key across filaments.
            "default_flush_multiplier" | "flush_multiplier" => json!("1"),
            "filament_notes" => json!(""),
            "filament_flow_ratio" => json!("1"),
            "filament_shrink" | "filament_shrinkage_compensation_z" => json!("100%"),
            _ => filaments.iter().find_map(of).unwrap_or(json!("")),
        };
        let slots: Vec<Value> = filaments
            .iter()
            .map(|f| of(f).unwrap_or_else(|| fallback.clone()))
            .collect();
        out.insert(key.clone(), Value::Array(slots));
    }
    let count = filaments.len();
    let name = |profile| text(profile, "name").unwrap_or_default();
    let names: Vec<String> = filaments.iter().map(name).collect();
    let flush = |n: usize| if n / count == n % count { "0" } else { "280" };
    let flush: Vec<&str> = (0..count * count).map(flush).collect();
    for (key, value) in [
        // No `name`: with the usual one, engines put their own presets' values
        // back over the job's for some printers.
        ("from", json!("project")),
        ("printer_settings_id", json!(name(&profiles.machine))),
        ("print_settings_id", json!(name(&profiles.process))),
        ("filament_settings_id", json!(names)),
        ("filament_colour", json!(colors(profiles, saved))),
        ("flush_volumes_matrix", json!(flush)),
        ("flush_volumes_vector", json!(vec!["140"; count * 2])),
    ] {
        out.insert(key.into(), value);
    }
    // Engines assume the cool plate, and refuse a filament that can't use it.
    let cool = |f: &Map<String, Value>| text(f, "cool_plate_temp").as_deref() != Some("0");
    if !filaments.iter().all(cool) {
        out.insert("curr_bed_type".into(), json!("High Temp Plate"));
    }
    // What the person set up for this plate, and no preset knows.
    let Some(saved) = saved else { return out };
    for key in ["wipe_tower_x", "wipe_tower_y", "curr_bed_type"] {
        if let Some(value) = saved.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    for (key, len) in [
        ("flush_volumes_matrix", count * count),
        ("flush_volumes_vector", count * 2),
    ] {
        if let Some(value) = saved
            .get(key)
            .filter(|v| v.as_array().is_some_and(|a| a.len() == len))
        {
            out.insert(key.into(), value.clone());
        }
    }
    out
}

/// Which filament each object uses, and which objects stand on the plate.
fn model_settings(objects: &[&str], owners: &[(String, usize)]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    let mut placed: BTreeMap<&str, usize> = BTreeMap::new();
    let mut on_plate = String::new();
    for (object, (name, filament)) in objects.iter().zip(owners) {
        let id = escape(*object);
        let copies = placed.entry(object).or_default();
        if *copies == 0 {
            out.push_str(&format!(
                "  <object id=\"{id}\">\n    <metadata key=\"name\" value=\"{}\"/>\n    <metadata key=\"extruder\" value=\"{filament}\"/>\n  </object>\n",
                escape(name.as_str())
            ));
        }
        on_plate.push_str(&format!(
            "    <model_instance>\n      <metadata key=\"object_id\" value=\"{id}\"/>\n      <metadata key=\"instance_id\" value=\"{copies}\"/>\n    </model_instance>\n"
        ));
        *copies += 1;
    }
    out.push_str("  <plate>\n    <metadata key=\"plater_id\" value=\"1\"/>\n    <metadata key=\"plater_name\" value=\"\"/>\n    <metadata key=\"locked\" value=\"false\"/>\n");
    out.push_str(&on_plate);
    out.push_str("  </plate>\n</config>\n");
    out
}

/// `xml`'s head with these notes about the file in place of its own.
fn say_application(xml: &str, application: &str) -> Result<String, String> {
    let head = xml.find("<resources").unwrap_or(xml.len());
    let (head, rest) = xml.split_at(head);
    let old = regex::Regex::new(
        r#"(?s)<metadata\s[^>]*name="(?:Application|BambuStudio:3mfVersion)"[^>]*?(?:/>|>.*?</metadata>)\s*"#,
    )
    .map_err(|e| e.to_string())?;
    let head = old.replace_all(head, "");
    let model = head
        .find("<model")
        .ok_or_else(|| broken("it has no model"))?;
    let after = head[model..]
        .find('>')
        .map(|end| model + end + 1)
        .ok_or_else(|| broken("it has no model"))?;
    Ok(format!(
        "{}<metadata name=\"Application\">{}</metadata><metadata name=\"BambuStudio:3mfVersion\">1</metadata>{}{rest}",
        &head[..after],
        escape(application),
        &head[after..],
    ))
}

/// Copy a package with new settings, and leave out `without` and anything from
/// an old slice.
fn assemble(
    package: &[u8],
    application: &str,
    files: &[(&str, Vec<u8>)],
    without: &[&str],
) -> Result<Vec<u8>, String> {
    let main = main_entry(package)?;
    let mut archive = open(package)?;
    let mut budget = MAX_INFLATED;
    let model =
        read_named(&mut archive, &main, &mut budget)?.ok_or_else(|| broken("it has no model"))?;
    let model = say_application(&model, application)?;
    let types = read_named(&mut archive, TYPES, &mut budget)?.unwrap_or_default();
    let types = if types.contains("Extension=\"gcode\"") {
        types
    } else {
        let gcode = "<Default Extension=\"gcode\" ContentType=\"text/x.gcode\"/></Types>";
        types.replace("</Types>", gcode)
    };
    let options = zip::write::SimpleFileOptions::default();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(package.len())));
    let put = |out: &mut zip::ZipWriter<_>, name: &str, bytes: &[u8]| {
        out.start_file(name, options).map_err(broken)?;
        out.write_all(bytes).map_err(broken)
    };
    put(&mut out, TYPES, types.as_bytes())?;
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).map_err(broken)?;
        let name = file.name().map_err(broken)?.into_owned();
        let lower = name.to_ascii_lowercase();
        let from_a_slice = lower.starts_with("metadata/")
            && (lower.ends_with(".gcode")
                || lower.ends_with(".gcode.md5")
                || lower == "metadata/slice_info.config");
        let foreign_config = lower.starts_with("metadata/")
            && lower.ends_with(".config")
            && lower != PARTS.to_ascii_lowercase()
            && lower != PROJECT_SETTINGS.to_ascii_lowercase();
        let ours = files.iter().any(|(ours, _)| *ours == name);
        let dropped = without.iter().any(|gone| gone.eq_ignore_ascii_case(&name));
        if from_a_slice
            || foreign_config
            || dropped
            || ours
            || [TYPES, &main].contains(&name.as_str())
        {
            continue;
        }
        out.raw_copy_file(file).map_err(broken)?;
    }
    put(&mut out, &main, model.as_bytes())?;
    for (name, bytes) in files {
        put(&mut out, name, bytes)?;
    }
    Ok(out.finish().map_err(broken)?.into_inner())
}
