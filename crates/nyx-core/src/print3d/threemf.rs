//! Native 3MF and STL I/O. `lib3mf` (MIT, pure Rust, no unsafe) writes 3MF, and
//! [`super::layout`] reads it.
//!
//! `paint_color` decoding/encoding lives in its own module outside this file.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

use base64::Engine as _;
use lib3mf::{BuildItem, Mesh, MetadataEntry, Model, Object, Triangle, Vertex};
use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};

use crate::creality::JobFacts;

use super::layout::Layout;
use super::paint::{HighForm, Paint};
use super::painted::{broken, is_model, open};

/// Inflated size of the model parts read from a file someone asked to open.
const INFLATED_MAX: u64 = 1 << 30;

/// Axis-aligned bounding box in millimeters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoundsMm {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub extents: [f64; 3],
}

/// Simple triangle mesh container for native 3MF writing and STL import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshData {
    pub name: Option<String>,
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[usize; 3]>,
}

/// Summary extracted from a `.3mf` archive.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThreeMfInfo {
    pub unit: String,
    pub object_count: usize,
    pub build_item_count: usize,
    pub vertex_count: usize,
    pub triangle_count: usize,
    /// Everything on the bed, each part where the file puts it.
    pub bounds_mm: Option<BoundsMm>,
    pub metadata: BTreeMap<String, String>,
    pub gcode_entries: Vec<String>,
    pub job_facts: Option<JobFacts>,
}

/// Millimetres in one 3MF `unit`. `None` for a unit the format does not have.
fn unit_to_mm(unit: &str) -> Option<f64> {
    Some(match unit {
        "micron" => 0.001,
        "millimeter" => 1.0,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => return None,
    })
}

/// Read and summarize a `.3mf` file from disk.
pub fn read_3mf(path: &Path) -> Result<ThreeMfInfo, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    read_3mf_bytes(&bytes)
}

/// The box around everything on the bed in a `.3mf`, each part where the file
/// puts it. `inflated_max` caps how much of the archive it unpacks, in bytes.
/// `None` when there is nothing to measure or a part is missing.
pub fn measure_3mf(bytes: &[u8], inflated_max: u64) -> Result<Option<BoundsMm>, String> {
    bounds_mm(&Layout::read(bytes, inflated_max)?)
}

fn bounds_mm(layout: &Layout) -> Result<Option<BoundsMm>, String> {
    let unit = layout.unit();
    let to_mm = unit_to_mm(unit).ok_or_else(|| format!("unknown 3mf unit {unit}"))?;
    Ok(layout.bounds().map(|(min, max)| {
        let [min, max] = [min, max].map(|p| p.map(|v| v * to_mm));
        BoundsMm {
            min,
            max,
            extents: [max[0] - min[0], max[1] - min[1], max[2] - min[2]],
        }
    }))
}

/// The unit a `.3mf` declares, without reading any sliced G-code.
pub fn unit_3mf(bytes: &[u8]) -> Result<String, String> {
    Ok(Layout::read(bytes, 128 * 1024 * 1024)?.unit().to_string())
}

/// Read and summarize a `.3mf` archive from memory.
pub fn read_3mf_bytes(bytes: &[u8]) -> Result<ThreeMfInfo, String> {
    let layout = Layout::read(bytes, INFLATED_MAX)?;
    let bounds_mm = bounds_mm(&layout)?;
    let (vertex_count, triangle_count) = layout.mesh_counts();
    let (gcode_entries, job_facts) = inspect_gcode_entries(bytes);

    Ok(ThreeMfInfo {
        unit: layout.unit().to_string(),
        object_count: layout.object_count(),
        build_item_count: layout.item_count(),
        vertex_count,
        triangle_count,
        bounds_mm,
        metadata: layout.metadata().clone(),
        gcode_entries,
        job_facts,
    })
}

fn inspect_gcode_entries(bytes: &[u8]) -> (Vec<String>, Option<JobFacts>) {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return (Vec::new(), None);
    };
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let Ok(file) = archive.by_index(i) else {
            continue;
        };
        let Ok(name) = file.name() else {
            continue;
        };
        let name = name.into_owned();
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("metadata/plate_") && lower.ends_with(".gcode") {
            entries.push(name);
        }
    }
    entries.sort_by(|a, b| cmp_plate_gcode(a, b));
    let facts = entries.first().and_then(|first| {
        let file = archive.by_name(first).ok()?;
        JobFacts::from_gcode(BufReader::new(file)).ok().flatten()
    });
    (entries, facts)
}

/// Write one or more triangle meshes to a `.3mf` file using `lib3mf`.
pub fn write_3mf(
    path: &Path,
    meshes: &[MeshData],
    metadata: &BTreeMap<String, String>,
) -> Result<(), String> {
    if meshes.is_empty() {
        return Err("cannot write a 3mf file with no meshes".into());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        }
    }
    let mut model = Model::new();
    for (k, v) in metadata {
        model
            .metadata
            .push(MetadataEntry::new(k.clone(), v.clone()));
    }
    for (idx, src) in meshes.iter().enumerate() {
        let mut mesh = Mesh::new();
        mesh.vertices.reserve(src.vertices.len());
        for v in &src.vertices {
            mesh.vertices.push(Vertex::new(v[0], v[1], v[2]));
        }
        mesh.triangles.reserve(src.triangles.len());
        for t in &src.triangles {
            if t[0] >= src.vertices.len()
                || t[1] >= src.vertices.len()
                || t[2] >= src.vertices.len()
            {
                return Err(format!("triangle index out of range in mesh {}", idx + 1));
            }
            mesh.triangles.push(Triangle::new(t[0], t[1], t[2]));
        }
        let id = idx + 1;
        let mut obj = Object::new(id);
        obj.name = src.name.clone();
        obj.mesh = Some(mesh);
        model.resources.objects.push(obj);
        model.build.items.push(BuildItem::new(id));
    }
    model
        .write_to_file(path)
        .map_err(|e| format!("write 3mf {}: {e}", path.display()))
}

/// Parse a binary or ASCII STL file into [`MeshData`].
pub fn read_stl(path: &Path) -> Result<MeshData, String> {
    let bytes = fs::read(path).map_err(|e| format!("read stl {}: {e}", path.display()))?;
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty());
    if is_binary_stl(&bytes) {
        parse_binary_stl(&bytes, name)
    } else {
        let text = std::str::from_utf8(&bytes).map_err(|e| format!("invalid ascii stl: {e}"))?;
        parse_ascii_stl(text, name)
    }
}

/// Read the shape in a Wavefront OBJ file. Its materials are left out.
pub fn read_obj(path: &Path) -> Result<MeshData, String> {
    let text = fs::read(path).map_err(|e| format!("read obj {}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&text);
    // A long line can go on after a backslash.
    let text = text.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut mesh = MeshData {
        name: path.file_stem().map(|s| s.to_string_lossy().into_owned()),
        vertices: Vec::new(),
        triangles: Vec::new(),
    };
    for (n, line) in text.lines().enumerate() {
        let bad = |what: &str| format!("invalid obj, line {}: {what}", n + 1);
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let mut point = [0.0; 3];
                for value in &mut point {
                    *value = words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .filter(|v: &f64| v.is_finite())
                        .ok_or_else(|| bad("a point is not three numbers"))?;
                }
                mesh.vertices.push(point);
            }
            Some("f") => {
                let known = mesh.vertices.len();
                let corners = words
                    .map(|word| {
                        // `7/1/3`: the point, then its texture and normal.
                        // Counted from 1, or back from the newest when negative.
                        let index: i64 = word.split('/').next()?.parse().ok()?;
                        let index = match index {
                            1.. => usize::try_from(index).ok()? - 1,
                            _ => known.checked_sub(usize::try_from(index.unsigned_abs()).ok()?)?,
                        };
                        (index < known).then_some(index)
                    })
                    .collect::<Option<Vec<_>>>()
                    .filter(|corners| corners.len() >= 3)
                    .ok_or_else(|| bad("a face names a missing point"))?;
                let triangles = fill_face(&mesh.vertices, corners);
                let triangles = triangles.ok_or_else(|| bad("a face crosses itself"))?;
                mesh.triangles.extend(triangles);
            }
            _ => {}
        }
    }
    if mesh.triangles.is_empty() {
        return Err("the obj has no faces".into());
    }
    Ok(mesh)
}

/// Triangles that fill a flat face, all turned the way it is. `None` when its
/// sides cross.
fn fill_face(vertices: &[[f64; 3]], mut ring: Vec<usize>) -> Option<Vec<[usize; 3]>> {
    let fan = |ring: &[usize]| -> Vec<_> {
        let pairs = ring[1..].windows(2);
        pairs.map(|pair| [ring[0], pair[0], pair[1]]).collect()
    };
    // Look at the face from the side it is widest from.
    let sides = |axis: usize| [(axis + 1) % 3, (axis + 2) % 3];
    let turn = |[a, b, c]: [usize; 3], [x, y]: [usize; 2]| {
        let [a, b, c] = [vertices[a], vertices[b], vertices[c]];
        (b[x] - a[x]) * (c[y] - a[y]) - (b[y] - a[y]) * (c[x] - a[x])
    };
    let whole = fan(&ring);
    let area = |axis| whole.iter().map(|t| turn(*t, sides(axis))).sum::<f64>();
    let areas = [area(0), area(1), area(2)];
    let axis = (0..3).max_by(|a, b| areas[*a].abs().total_cmp(&areas[*b].abs()))?;
    let least = areas[axis].abs() * 1e-9;
    let turn = |t| turn(t, sides(axis)) * areas[axis].signum();
    if least == 0.0 || whole.iter().all(|t| turn(*t) >= -least) {
        return Some(whole);
    }
    // Cut off one corner after another that has no other point in it. None is
    // turned over, so together they cover the face once.
    let mut filled = Vec::with_capacity(whole.len());
    while ring.len() > 3 {
        let count = ring.len();
        let corner = |at: usize| {
            [
                ring[(at + count - 1) % count],
                ring[at],
                ring[(at + 1) % count],
            ]
        };
        let free = |at: &usize| {
            let [a, b, c] = corner(*at);
            turn([a, b, c]) > least
                && ring.iter().all(|&p| {
                    [a, b, c].iter().any(|&q| vertices[q] == vertices[p])
                        || [[a, b, p], [b, c, p], [c, a, p]]
                            .into_iter()
                            .any(|t| turn(t) < -least)
                })
        };
        let straight = |at: &usize| turn(corner(*at)).abs() <= least;
        let at = (0..count)
            .find(free)
            .or_else(|| (0..count).find(straight))?;
        filled.push(corner(at));
        ring.remove(at);
    }
    let last = [ring[0], ring[1], ring[2]];
    filled.push(last);
    (turn(last) >= -least).then_some(filled)
}

/// Convert an STL file into a native `.3mf` file and return the parsed summary.
pub fn stl_to_3mf(stl: &Path, out_3mf: &Path) -> Result<ThreeMfInfo, String> {
    let mesh = read_stl(stl)?;
    let metadata = BTreeMap::new();
    write_3mf(out_3mf, &[mesh], &metadata)?;
    read_3mf(out_3mf)
}

fn is_binary_stl(bytes: &[u8]) -> bool {
    if bytes.len() < 84 {
        return false;
    }
    let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as u64;
    let expected = 84u64.saturating_add(count.saturating_mul(50));
    expected == bytes.len() as u64
}

fn parse_binary_stl(bytes: &[u8], name: Option<String>) -> Result<MeshData, String> {
    let count = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
    let mut vertices = Vec::with_capacity(count * 3);
    let mut triangles = Vec::with_capacity(count);
    let mut cursor = &bytes[84..];
    let mut rec = [0u8; 50];
    for i in 0..count {
        cursor
            .read_exact(&mut rec)
            .map_err(|e| format!("truncated binary stl at triangle {i}: {e}"))?;
        let base = vertices.len();
        for v_idx in 0..3 {
            let off = 12 + v_idx * 12;
            let x = f32::from_le_bytes([rec[off], rec[off + 1], rec[off + 2], rec[off + 3]]) as f64;
            let y =
                f32::from_le_bytes([rec[off + 4], rec[off + 5], rec[off + 6], rec[off + 7]]) as f64;
            let z = f32::from_le_bytes([rec[off + 8], rec[off + 9], rec[off + 10], rec[off + 11]])
                as f64;
            if ![x, y, z].iter().all(|v| v.is_finite()) {
                return Err("binary stl vertex is not a finite number".into());
            }
            vertices.push([x, y, z]);
        }
        triangles.push([base, base + 1, base + 2]);
    }
    if triangles.is_empty() {
        return Err("binary stl contains no triangles".into());
    }
    Ok(MeshData {
        name,
        vertices,
        triangles,
    })
}

fn parse_ascii_stl(text: &str, name: Option<String>) -> Result<MeshData, String> {
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    let mut face = Vec::with_capacity(3);
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("vertex ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let x: f64 = parts
            .next()
            .ok_or("ascii stl vertex missing x")?
            .parse()
            .map_err(|e| format!("ascii stl vertex x: {e}"))?;
        let y: f64 = parts
            .next()
            .ok_or("ascii stl vertex missing y")?
            .parse()
            .map_err(|e| format!("ascii stl vertex y: {e}"))?;
        let z: f64 = parts
            .next()
            .ok_or("ascii stl vertex missing z")?
            .parse()
            .map_err(|e| format!("ascii stl vertex z: {e}"))?;
        if ![x, y, z].iter().all(|v| v.is_finite()) {
            return Err("ascii stl vertex is not a finite number".into());
        }
        let idx = vertices.len();
        vertices.push([x, y, z]);
        face.push(idx);
        if face.len() == 3 {
            triangles.push([face[0], face[1], face[2]]);
            face.clear();
        }
    }
    if !face.is_empty() {
        return Err("ascii stl ended mid-triangle".into());
    }
    if triangles.is_empty() {
        return Err("ascii stl contains no triangles".into());
    }
    Ok(MeshData {
        name,
        vertices,
        triangles,
    })
}

/// Read the first plate's sliced G-code and the package's `slice_info.config`.
/// `None` when the package holds no sliced plate.
pub fn read_3mf_slice_with<T>(
    bytes: &[u8],
    read: impl FnOnce(&mut dyn BufRead) -> T,
) -> Result<Option<(T, Option<String>)>, String> {
    const LIMIT: u64 = 128 * 1024 * 1024;
    let mut archive = super::painted::open(bytes)?;
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i).map_err(super::painted::broken)?;
        let name = file.name().map_err(super::painted::broken)?.into_owned();
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("metadata/plate_") && lower.ends_with(".gcode") {
            entries.push((name, i));
        }
    }
    entries.sort_by(|a, b| cmp_plate_gcode(&a.0, &b.0));
    let Some((_, index)) = entries.first() else {
        return Ok(None);
    };
    let result = {
        let file = archive.by_index(*index).map_err(super::painted::broken)?;
        if file.size() > LIMIT {
            return Err("The sliced G-code is too large to read safely.".into());
        }
        let mut reader = BufReader::new(file.take(LIMIT));
        read(&mut reader)
    };
    let mut budget = 1024 * 1024;
    let info = super::painted::read_named(&mut archive, "Metadata/slice_info.config", &mut budget)
        .ok()
        .flatten();
    Ok(Some((result, info)))
}

const PROFILE_INFLATED_MAX: u64 = 256 * 1024 * 1024;
const PROFILE_ENTRIES_MAX: usize = 10_000;
const THUMBNAIL_MAX: u64 = 4 * 1024 * 1024;
const THUMBNAILS_MAX: usize = 16 * 1024 * 1024;

/// An image embedded in a 3MF, kept in memory and never extracted to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlateThumbnail {
    pub entry: String,
    /// The plate number for `Metadata/plate_<n>.png`; `None` for a package image.
    pub plate: Option<u32>,
    #[serde(with = "thumbnail_bytes")]
    pub data: Vec<u8>,
}

mod thumbnail_bytes {
    use super::*;

    pub fn serialize<S: serde::Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(data))
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreeMfColors {
    pub painted: bool,
    pub multicolor: bool,
    pub painted_triangles: usize,
    /// Filaments used, counted from 1.
    pub filaments: Vec<u16>,
}

/// Metadata, images and colour information of a 3MF.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreeMfProfile {
    pub title: Option<String>,
    pub designer: Option<String>,
    pub description: Option<String>,
    pub application: Option<String>,
    pub profile_title: Option<String>,
    pub thumbnails: Vec<PlateThumbnail>,
    pub colors: ThreeMfColors,
}

/// Read a 3MF's metadata, thumbnails and multicolour flags.
pub fn profile_3mf(bytes: &[u8]) -> Result<ThreeMfProfile, String> {
    profile_3mf_with_mesh(bytes).map(|(profile, _)| profile)
}

pub(crate) type TriangleMm = [[f64; 3]; 3];

/// The profile and the triangles on the bed. A 3MF whose geometry can't be
/// placed keeps its metadata and returns the geometry error separately.
pub(crate) fn profile_3mf_with_mesh(
    bytes: &[u8],
) -> Result<(ThreeMfProfile, Result<Vec<TriangleMm>, String>), String> {
    let mut archive = open(bytes)?;
    if archive.len() > PROFILE_ENTRIES_MAX {
        return Err(broken("it has too many archive entries"));
    }
    let mut names = Vec::new();
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i).map_err(broken)?;
        let name = file.name().map_err(broken)?.into_owned();
        check_entry_path(&name)?;
        if file.is_symlink() {
            return Err(broken(format!("{name} is a symbolic link")));
        }
        names.push(name);
    }

    let main = super::layout::main_entry(bytes)?;
    check_entry_path(&main)?;
    let mut budget = PROFILE_INFLATED_MAX;
    let mut metadata = BTreeMap::new();
    let mut thumbnail_refs = Vec::new();
    let mut triangle_paints: BTreeMap<Option<String>, usize> = BTreeMap::new();
    let mut color_objects: BTreeMap<ColorObjectId, ColorObject> = BTreeMap::new();
    let mut color_roots: Vec<ColorObjectId> = Vec::new();
    let mut extruders: BTreeMap<(String, Option<String>), u16> = BTreeMap::new();
    let mut slicer_metadata = BTreeMap::new();

    for (i, name) in names.iter().enumerate() {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".rels") {
            let xml = profile_text(&mut archive, i, &mut budget)?;
            walk_xml(&xml, |event| {
                let XmlEvent::Start { tag, local, .. } = event else {
                    return Ok(());
                };
                if local == "Relationship" {
                    if let Some(target) = decoded_attr(tag, "Target")? {
                        if decoded_attr(tag, "TargetMode")?.as_deref() == Some("External") {
                            return Ok(());
                        }
                        let target = check_reference(&target)?;
                        let kind = decoded_attr(tag, "Type")?.unwrap_or_default();
                        if kind.ends_with("/metadata/thumbnail") {
                            thumbnail_refs.push(target);
                        }
                    }
                }
                Ok(())
            })?;
        } else if is_model(name) {
            // Stray model files that nothing refers to are still checked for
            // unsafe references, but only the main model supplies metadata.
            let xml = profile_text(&mut archive, i, &mut budget)?;
            let is_main = *name == main;
            let mut found: Vec<(String, String)> = Vec::new();
            let mut current: Option<(String, String)> = None;
            let mut color_object: ColorObjectId = (name.clone(), String::new());
            let result = walk_xml(&xml, |event| {
                let (tag, local, depth, empty) = match event {
                    XmlEvent::Start {
                        tag,
                        local,
                        depth,
                        empty,
                    } => (tag, local, depth, empty),
                    XmlEvent::Text(text) => {
                        if let Some((_, value)) = &mut current {
                            value.push_str(text);
                        }
                        return Ok(());
                    }
                    XmlEvent::End { local, depth } => {
                        if local == "metadata" && depth == 2 {
                            found.extend(current.take());
                        }
                        if local == "object" {
                            color_object = (name.clone(), String::new());
                        }
                        return Ok(());
                    }
                };
                let mut reference_path = None;
                for attribute in tag.attributes() {
                    let attribute = attribute.map_err(broken)?;
                    let key = attribute.key.local_name();
                    if matches!(local, "component" | "item") && key.as_ref() == "path" {
                        reference_path = Some(check_reference(
                            &unescape(&attribute.value).map_err(broken)?,
                        )?);
                    } else if local == "texture2d" && key.as_ref() == "path" {
                        check_reference(&unescape(&attribute.value).map_err(broken)?)?;
                    }
                }
                match local {
                    "object" => {
                        color_object = (name.clone(), decoded_attr(tag, "id")?.unwrap_or_default());
                        color_objects.entry(color_object.clone()).or_default();
                    }
                    "component" => {
                        if let Some(id) = decoded_attr(tag, "objectid")? {
                            let target = (reference_path.unwrap_or_else(|| name.clone()), id);
                            color_objects
                                .entry(color_object.clone())
                                .or_default()
                                .components
                                .push(target);
                        }
                    }
                    "item" if is_main => {
                        if let Some(id) = decoded_attr(tag, "objectid")? {
                            color_roots.push((reference_path.unwrap_or_else(|| name.clone()), id));
                        }
                    }
                    "triangle" => {
                        let paint =
                            decoded_attr(tag, "paint_color")?.filter(|code| !code.is_empty());
                        *color_objects
                            .entry(color_object.clone())
                            .or_default()
                            .paints
                            .entry(paint.clone())
                            .or_default() += 1;
                        *triangle_paints.entry(paint).or_default() += 1;
                    }
                    "metadata" if is_main && depth == 2 => {
                        if let Some(key) = decoded_attr(tag, "name")? {
                            if empty {
                                found.push((key, String::new()));
                            } else {
                                current = Some((key, String::new()));
                            }
                        }
                    }
                    _ => {}
                }
                Ok(())
            });
            if let Err(e) = result {
                if is_main || e.contains(UNSAFE_PATH) {
                    return Err(e);
                }
            }
            if is_main {
                metadata.extend(found);
            }
        } else if matches!(
            name.to_ascii_lowercase().as_str(),
            "metadata/model_settings.config"
                | "metadata/slice_info.config"
                | "metadata/slic3r_pe_model.config"
        ) {
            let xml = profile_text(&mut archive, i, &mut budget)?;
            let mut object: Option<String> = None;
            let mut part: Option<String> = None;
            let mut pending_metadata: Option<(String, String)> = None;
            let mut values = Vec::new();
            walk_xml(&xml, |event| {
                let (tag, local, empty) = match event {
                    XmlEvent::Start {
                        tag, local, empty, ..
                    } => (tag, local, empty),
                    XmlEvent::Text(text) => {
                        if let Some((_, value)) = &mut pending_metadata {
                            value.push_str(text);
                        }
                        return Ok(());
                    }
                    XmlEvent::End { local, .. } => {
                        match local {
                            "metadata" => values.extend(pending_metadata.take()),
                            "object" => {
                                object = None;
                                part = None;
                            }
                            "part" => part = None,
                            _ => {}
                        }
                        return Ok(());
                    }
                };
                match local {
                    "object" if !empty => object = decoded_attr(tag, "id")?,
                    "part" if !empty => part = decoded_attr(tag, "id")?,
                    "metadata" => {
                        let key = decoded_attr(tag, "key")?;
                        let key = match key {
                            Some(k) => Some(k),
                            None => decoded_attr(tag, "name")?,
                        };
                        if let Some(key) = key {
                            match decoded_attr(tag, "value")? {
                                Some(value) => {
                                    if key == "extruder" {
                                        if let (Some(object), Ok(slot)) =
                                            (&object, value.trim().parse::<u16>())
                                        {
                                            if slot > 0 {
                                                extruders
                                                    .insert((object.clone(), part.clone()), slot);
                                            }
                                        }
                                    } else if matches!(
                                        key.as_str(),
                                        "thumbnail_file" | "thumbnail_no_light_file"
                                    ) && !value.is_empty()
                                    {
                                        thumbnail_refs.push(check_reference(&value)?);
                                    } else if is_profile_key(&key) {
                                        values.push((local_key(&key).to_string(), value));
                                    }
                                }
                                None if !empty && is_profile_key(&key) => {
                                    pending_metadata =
                                        Some((local_key(&key).to_string(), String::new()));
                                }
                                None => {}
                            }
                        }
                    }
                    _ => {}
                }
                Ok(())
            })?;
            for (k, v) in values {
                slicer_metadata.entry(k).or_insert(v);
            }
        } else if name.eq_ignore_ascii_case("Metadata/project_settings.config") {
            let json = profile_text(&mut archive, i, &mut budget)?;
            if let Ok(value) =
                serde_json::from_str::<serde_json::Value>(json.trim_start_matches('\u{feff}'))
            {
                for key in ["ProfileTitle", "profile_title"] {
                    if let Some(title) = value.get(key).and_then(|v| v.as_str()) {
                        slicer_metadata
                            .entry("ProfileTitle".to_string())
                            .or_insert_with(|| title.to_string());
                    }
                }
            }
        }
    }

    let layout = Layout::read_with(bytes, PROFILE_INFLATED_MAX, true)?;
    let get = |key: &str| -> Option<String> {
        let find = |map: &BTreeMap<String, String>| {
            map.get(key)
                .filter(|v| !v.trim().is_empty())
                .or_else(|| {
                    map.iter()
                        .find(|(k, v)| local_key(k) == key && !v.trim().is_empty())
                        .map(|(_, v)| v)
                })
                .map(|v| v.trim().to_string())
        };
        find(&metadata).or_else(|| find(&slicer_metadata))
    };

    if let Some(path) = metadata.get("Thumbnail").filter(|v| !v.trim().is_empty()) {
        thumbnail_refs.push(check_reference(path.trim())?);
    }

    let mut thumbnails = Vec::new();
    let mut total = 0usize;
    let mut plates: Vec<(u32, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(i, name)| plate_number(name).map(|plate| (plate, i)))
        .collect();
    plates.sort_unstable();
    let mut chosen: Vec<(Option<u32>, usize)> =
        plates.into_iter().map(|(p, i)| (Some(p), i)).collect();
    if chosen.is_empty() {
        for reference in thumbnail_refs.iter().map(String::as_str).chain([
            "Metadata/thumbnail.png",
            "Metadata/thumbnail.jpg",
            "3D/3dmodel.png",
        ]) {
            if let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(reference)) {
                if !chosen.iter().any(|(_, c)| *c == i) {
                    chosen.push((None, i));
                }
            }
        }
    }
    for (plate, i) in chosen {
        let file = archive.by_index(i).map_err(broken)?;
        if file.size() > THUMBNAIL_MAX {
            return Err(broken(format!("{} is too large for a thumbnail", names[i])));
        }
        let mut data = Vec::new();
        file.take(THUMBNAIL_MAX + 1)
            .read_to_end(&mut data)
            .map_err(broken)?;
        total += data.len();
        if data.len() as u64 > THUMBNAIL_MAX || total > THUMBNAILS_MAX {
            return Err(broken("its thumbnails are too large"));
        }
        let png = data.starts_with(b"\x89PNG\r\n\x1a\n");
        let jpeg = data.starts_with(&[0xFF, 0xD8, 0xFF]);
        if png || jpeg {
            thumbnails.push(PlateThumbnail {
                entry: names[i].clone(),
                plate,
                data,
            });
        }
    }

    let colors = color_flags(
        &triangle_paints,
        &extruders,
        &color_objects,
        &color_roots,
        &main,
    )?;
    let profile = ThreeMfProfile {
        title: get("Title"),
        designer: get("Designer"),
        description: get("Description"),
        application: get("Application"),
        profile_title: get("ProfileTitle"),
        thumbnails,
        colors,
    };

    let geometry = (|| {
        let unit = layout.unit();
        let scale = unit_to_mm(unit).ok_or_else(|| format!("unknown 3mf unit {unit}"))?;
        let tris = layout.placed_triangles()?;
        Ok(tris
            .into_iter()
            .map(|t| t.map(|p| p.map(|v| v * scale)))
            .collect())
    })();
    Ok((profile, geometry))
}

const UNSAFE_PATH: &str = "unsafe archive path";

fn check_entry_path(name: &str) -> Result<(), String> {
    let unsafe_path = || broken(format!("{UNSAFE_PATH} {name:?}"));
    let check = |path: &str| {
        !path.is_empty()
            && !path.starts_with('/')
            && !path.contains('\\')
            && !path.contains(':')
            && !path.chars().any(char::is_control)
            && !path.split('/').any(|part| part == "..")
    };
    if !check(name) {
        return Err(unsafe_path());
    }
    // Reject encoded traversal as well, since package names may be URI-encoded.
    let mut decoded = name.to_string();
    for _ in 0..3 {
        if !decoded.contains('%') {
            break;
        }
        let bytes = decoded.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hex = |b: u8| (b as char).to_digit(16);
                if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push((a * 16 + b) as u8);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        let next = String::from_utf8_lossy(&out).into_owned();
        if next == decoded {
            break;
        }
        if !check(&next) {
            return Err(unsafe_path());
        }
        decoded = next;
    }
    Ok(())
}

/// OPC references name a package root with one leading slash.
fn check_reference(target: &str) -> Result<String, String> {
    let name = target.strip_prefix('/').unwrap_or(target);
    check_entry_path(name)?;
    Ok(name.to_string())
}

fn profile_text(
    archive: &mut super::painted::Archive<'_>,
    index: usize,
    budget: &mut u64,
) -> Result<String, String> {
    let file = archive.by_index(index).map_err(broken)?;
    let mut bytes = Vec::new();
    file.take(*budget + 1)
        .read_to_end(&mut bytes)
        .map_err(broken)?;
    *budget = budget
        .checked_sub(bytes.len() as u64)
        .ok_or("The 3MF is too large to read safely.")?;
    String::from_utf8(bytes).map_err(|_| broken("an entry is not UTF-8"))
}

fn decoded_attr(tag: &BytesStart<'_>, name: &str) -> Result<Option<String>, String> {
    match super::painted::attr(tag, name)? {
        Some(value) => Ok(Some(unescape(&value).map_err(broken)?.into_owned())),
        None => Ok(None),
    }
}

enum XmlEvent<'a, 'b> {
    Start {
        tag: &'a BytesStart<'b>,
        local: &'a str,
        depth: usize,
        empty: bool,
    },
    Text(&'a str),
    End {
        local: &'a str,
        depth: usize,
    },
}

fn walk_xml(
    xml: &str,
    mut visit: impl FnMut(XmlEvent<'_, '_>) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = quick_xml::Reader::from_str(xml.trim_start_matches('\u{feff}'));
    let mut depth = 0usize;
    loop {
        match reader.read_event().map_err(broken)? {
            Event::Start(tag) => {
                depth += 1;
                visit(XmlEvent::Start {
                    tag: &tag,
                    local: tag.local_name().as_ref(),
                    depth,
                    empty: false,
                })?;
            }
            Event::Empty(tag) => {
                visit(XmlEvent::Start {
                    tag: &tag,
                    local: tag.local_name().as_ref(),
                    depth: depth + 1,
                    empty: true,
                })?;
            }
            Event::End(tag) => {
                visit(XmlEvent::End {
                    local: tag.local_name().as_ref(),
                    depth,
                })?;
                depth = depth.saturating_sub(1);
            }
            Event::Text(text) => visit(XmlEvent::Text(text.as_ref()))?,
            Event::CData(text) => visit(XmlEvent::Text(text.as_ref()))?,
            Event::GeneralRef(reference) => {
                let raw = format!("&{};", reference.as_ref());
                let value = unescape(&raw).map_err(broken)?;
                visit(XmlEvent::Text(&value))?;
            }
            Event::DocType(_) => return Err(broken("it contains a document type declaration")),
            Event::Eof if depth > 0 => return Err(broken("it is cut short")),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn local_key(key: &str) -> &str {
    key.rsplit(':').next().unwrap_or(key)
}

fn is_profile_key(key: &str) -> bool {
    matches!(
        local_key(key),
        "Title" | "Designer" | "Description" | "Application" | "ProfileTitle"
    )
}

fn plate_number(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let rest = lower.strip_prefix("metadata/plate_")?;
    let (number, ext) = rest.rsplit_once('.')?;
    if !matches!(ext, "png" | "jpg" | "jpeg") {
        return None;
    }
    number.parse().ok()
}

/// Plate index of `Metadata/plate_<n>.gcode`, if the name has one.
fn plate_gcode_index(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    lower
        .strip_prefix("metadata/plate_")?
        .strip_suffix(".gcode")?
        .parse()
        .ok()
}

fn cmp_plate_gcode(a: &str, b: &str) -> std::cmp::Ordering {
    match (plate_gcode_index(a), plate_gcode_index(b)) {
        (Some(left), Some(right)) => left.cmp(&right).then_with(|| a.cmp(b)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

type ColorObjectId = (String, String);

#[derive(Default)]
struct ColorObject {
    paints: BTreeMap<Option<String>, usize>,
    components: Vec<ColorObjectId>,
}

fn color_flags(
    triangles: &BTreeMap<Option<String>, usize>,
    extruders: &BTreeMap<(String, Option<String>), u16>,
    objects: &BTreeMap<ColorObjectId, ColorObject>,
    roots: &[ColorObjectId],
    main: &str,
) -> Result<ThreeMfColors, String> {
    let decode = |form| -> Result<BTreeMap<&str, BTreeSet<u16>>, String> {
        triangles
            .keys()
            .flatten()
            .map(|code| {
                let paint =
                    Paint::decode(code, form).map_err(|e| broken(format!("paint_color: {e}")))?;
                Ok((
                    code.as_str(),
                    paint.states().map(|s| s.slot().unwrap_or(0)).collect(),
                ))
            })
            .collect()
    };
    let decoded = decode(HighForm::Chained).or_else(|e| decode(HighForm::Fixed).map_err(|_| e))?;

    let mut used = BTreeSet::new();
    let mut painted_triangles = 0;
    let mut unpainted = false;
    for (code, count) in triangles {
        match code.as_deref().and_then(|c| decoded.get(c)) {
            Some(states) => {
                let mut any = false;
                for &state in states {
                    if state == 0 {
                        unpainted = true;
                    } else {
                        any = true;
                        used.insert(state);
                    }
                }
                if any {
                    painted_triangles += count;
                }
            }
            None => unpainted = true,
        }
    }

    let needs_default = |code: &Option<String>| match code.as_deref().and_then(|c| decoded.get(c)) {
        Some(states) => states.contains(&0),
        None => true,
    };

    // Each mesh inherits the filament of the part or build object that uses it.
    let fallback_roots: Vec<ColorObjectId>;
    let roots = if roots.is_empty() {
        let children: BTreeSet<&ColorObjectId> =
            objects.values().flat_map(|o| o.components.iter()).collect();
        fallback_roots = objects
            .keys()
            .filter(|k| k.0 == main && !children.contains(k))
            .cloned()
            .collect();
        &fallback_roots
    } else {
        roots
    };
    let mut visited = BTreeSet::new();
    let mut pending: Vec<(ColorObjectId, String, Option<String>)> = roots
        .iter()
        .map(|r| (r.clone(), r.1.clone(), None))
        .collect();
    let mut resolved = false;
    let mut defaults = BTreeSet::new();
    let mut missing_default = false;
    while let Some((id, owner, part)) = pending.pop() {
        if !visited.insert((id.clone(), owner.clone(), part.clone())) {
            continue;
        }
        if visited.len() > 100_000 || pending.len() > 100_000 {
            return Err(broken("it has too many components to profile"));
        }
        let Some(object) = objects.get(&id) else {
            continue;
        };
        if !object.paints.is_empty() {
            resolved = true;
        }
        if object.paints.keys().any(&needs_default) {
            let own = part
                .as_ref()
                .and_then(|p| extruders.get(&(owner.clone(), Some(p.clone()))));
            let direct = extruders.get(&(owner.clone(), Some(id.1.clone())));
            let whole = extruders.get(&(owner.clone(), None));
            match own.or(direct).or(whole) {
                Some(&slot) => {
                    defaults.insert(slot);
                }
                None => missing_default = true,
            }
        }
        for child in &object.components {
            let child_part = match &part {
                Some(p)
                    if extruders.contains_key(&(owner.clone(), Some(p.clone())))
                        || !extruders.contains_key(&(owner.clone(), Some(child.1.clone()))) =>
                {
                    p.clone()
                }
                _ => child.1.clone(),
            };
            if pending.len() >= 100_000 {
                return Err(broken("it has too many components to profile"));
            }
            pending.push((child.clone(), owner.clone(), Some(child_part)));
        }
    }

    if resolved {
        used.extend(defaults);
        if missing_default && painted_triangles > 0 {
            used.insert(1);
        }
    } else if painted_triangles == 0 || unpainted {
        if painted_triangles > 0 && extruders.is_empty() {
            used.insert(1);
        } else {
            used.extend(extruders.values().copied());
        }
    }
    Ok(ThreeMfColors {
        painted: painted_triangles > 0,
        multicolor: used.len() > 1,
        painted_triangles,
        filaments: used.into_iter().collect(),
    })
}
