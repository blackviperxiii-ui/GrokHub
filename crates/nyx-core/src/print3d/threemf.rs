//! Native 3MF and STL I/O. `lib3mf` (MIT, pure Rust, no unsafe) writes 3MF, and
//! [`super::layout`] reads it.
//!
//! `paint_color` decoding/encoding lives in its own module outside this file.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::Path;

use lib3mf::{BuildItem, Mesh, MetadataEntry, Model, Object, Triangle, Vertex};
use serde::{Deserialize, Serialize};

use crate::creality::JobFacts;

use super::layout::Layout;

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
    entries.sort();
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
    entries.sort();
    let Some((_, index)) = entries.first() else {
        return Ok(None);
    };
    let result = {
        let file = archive
            .by_index(*index)
            .map_err(super::painted::broken)?;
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
