//! Native 3MF and STL I/O backed by `lib3mf` (MIT, pure Rust, no unsafe).
//!
//! `paint_color` decoding/encoding lives in its own module outside this file.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufReader, Cursor, Read};
use std::path::Path;

use lib3mf::{
    BuildItem, Mesh, MetadataEntry, Model, Object, ParserConfig, SpecConformance, Triangle, Vertex,
};
use serde::{Deserialize, Serialize};

use crate::creality::JobFacts;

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
    pub bounds_mm: Option<BoundsMm>,
    pub metadata: BTreeMap<String, String>,
    pub gcode_entries: Vec<String>,
    pub job_facts: Option<JobFacts>,
}

/// Millimetres in one 3MF `unit`. `None` for a unit the format does not have.
pub(crate) fn unit_to_mm(unit: &str) -> Option<f64> {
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

/// Read and summarize a `.3mf` archive from memory.
pub fn read_3mf_bytes(bytes: &[u8]) -> Result<ThreeMfInfo, String> {
    let config =
        ParserConfig::with_all_extensions().with_spec_conformance(SpecConformance::Lenient);
    let model = lib3mf::parser::parse_3mf_with_config(Cursor::new(bytes), config.clone())
        .map_err(|e| format!("parse 3mf: {e}"))?;

    let mut vertex_count = 0usize;
    let mut triangle_count = 0usize;
    let mut min_pt = [f64::INFINITY; 3];
    let mut max_pt = [f64::NEG_INFINITY; 3];

    accumulate_meshes(
        &model,
        &mut vertex_count,
        &mut triangle_count,
        &mut min_pt,
        &mut max_pt,
    );
    if vertex_count == 0 {
        accumulate_sub_models(
            bytes,
            &config,
            &mut vertex_count,
            &mut triangle_count,
            &mut min_pt,
            &mut max_pt,
        );
    }

    let to_mm =
        unit_to_mm(&model.unit).ok_or_else(|| format!("unknown 3mf unit {}", model.unit))?;
    let [min_pt, max_pt] = [min_pt, max_pt].map(|p| p.map(|v| v * to_mm));
    let bounds_mm = (vertex_count > 0 && min_pt[0].is_finite()).then(|| BoundsMm {
        min: min_pt,
        max: max_pt,
        extents: [
            max_pt[0] - min_pt[0],
            max_pt[1] - min_pt[1],
            max_pt[2] - min_pt[2],
        ],
    });

    let mut metadata = BTreeMap::new();
    for entry in &model.metadata {
        metadata.insert(entry.name.clone(), entry.value.clone());
    }

    let (gcode_entries, job_facts) = inspect_gcode_entries(bytes);

    Ok(ThreeMfInfo {
        unit: model.unit,
        object_count: model.resources.objects.len(),
        build_item_count: model.build.items.len(),
        vertex_count,
        triangle_count,
        bounds_mm,
        metadata,
        gcode_entries,
        job_facts,
    })
}

fn accumulate_meshes(
    model: &Model,
    vertex_count: &mut usize,
    triangle_count: &mut usize,
    min_pt: &mut [f64; 3],
    max_pt: &mut [f64; 3],
) {
    for obj in &model.resources.objects {
        if let Some(mesh) = &obj.mesh {
            *vertex_count += mesh.vertices.len();
            *triangle_count += mesh.triangles.len();
            for v in &mesh.vertices {
                min_pt[0] = min_pt[0].min(v.x);
                min_pt[1] = min_pt[1].min(v.y);
                min_pt[2] = min_pt[2].min(v.z);
                max_pt[0] = max_pt[0].max(v.x);
                max_pt[1] = max_pt[1].max(v.y);
                max_pt[2] = max_pt[2].max(v.z);
            }
        }
    }
}

fn accumulate_sub_models(
    bytes: &[u8],
    config: &ParserConfig,
    vertex_count: &mut usize,
    triangle_count: &mut usize,
    min_pt: &mut [f64; 3],
    max_pt: &mut [f64; 3],
) {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return;
    };
    for i in 0..archive.len() {
        let Ok(mut file) = archive.by_index(i) else {
            continue;
        };
        let Ok(name) = file.name() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !(lower.starts_with("3d/objects/") && lower.ends_with(".model")) {
            continue;
        }
        let mut xml = String::new();
        if file.read_to_string(&mut xml).is_err() {
            continue;
        }
        if let Ok(sub) = lib3mf::parser::parse_model_xml_with_config(&xml, config.clone()) {
            accumulate_meshes(&sub, vertex_count, triangle_count, min_pt, max_pt);
        }
    }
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
