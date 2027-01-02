//! Reversible plate preparation. Every operation writes a separate 3MF.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use quick_xml::events::Event;
use serde::{Deserialize, Serialize};

use super::painted::{attr, broken, open, read_named};
use super::threemf::{read_3mf_bytes, read_stl, write_3mf};

pub const PLATE_ENTRY: &str = "Metadata/grokhub-plate.json";
const MAX_INFLATED: u64 = 256 * 1024 * 1024;

/// Row-vector transform in 3MF order, mapping the source model in millimetres
/// onto the printer bed in millimetres.
pub type PlateMatrix = [f64; 12];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlateInfo {
    pub original: String,
    pub printer: String,
}

pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "grokhub-plate-{}-{}-{n}",
                std::process::id(),
                crate::now_ms()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("Couldn't create a temporary folder: {e}")),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn apply(m: &PlateMatrix, p: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| p[0] * m[i] + p[1] * m[3 + i] + p[2] * m[6 + i] + m[9 + i])
}

pub fn validate_matrix(m: &PlateMatrix) -> Result<(), String> {
    if !m.iter().all(|v| v.is_finite()) {
        return Err("The transform must contain finite numbers.".into());
    }
    let det = m[0] * (m[4] * m[8] - m[5] * m[7]) - m[1] * (m[3] * m[8] - m[5] * m[6])
        + m[2] * (m[3] * m[7] - m[4] * m[6]);
    if !det.is_finite() || det <= 0.0 {
        return Err("The transform must keep the model's size and orientation valid.".into());
    }
    Ok(())
}

fn parse_transform(text: &str) -> Result<PlateMatrix, String> {
    text.split_whitespace()
        .map(|n| n.parse::<f64>().ok().filter(|v| v.is_finite()))
        .collect::<Option<Vec<_>>>()
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| "The 3MF has an invalid build transform.".into())
}

pub(super) fn unit_mm(unit: &str) -> Result<f64, String> {
    match unit {
        "micron" => Ok(0.001),
        "millimeter" => Ok(1.0),
        "centimeter" => Ok(10.0),
        "inch" => Ok(25.4),
        "foot" => Ok(304.8),
        "meter" => Ok(1000.0),
        _ => Err(format!("Unknown 3MF unit: {unit}")),
    }
}

/// Rewrite only the build items, keeping meshes, paint and other package data.
fn transform_3mf(package: &[u8], m: &PlateMatrix) -> Result<Vec<u8>, String> {
    transform_items(package, |_| *m)
}

/// Do `matrix(n)` to the n-th build item, from 0, in millimetres.
pub(super) fn transform_items(
    package: &[u8],
    matrix: impl Fn(usize) -> PlateMatrix,
) -> Result<Vec<u8>, String> {
    let info = read_3mf_bytes(package)?;
    let unit = unit_mm(&info.unit)?;
    let main = super::layout::main_entry(package)?;
    let mut archive = open(package)?;
    let mut budget = MAX_INFLATED;
    let xml = read_named(&mut archive, &main, &mut budget)?
        .ok_or_else(|| "The 3MF has no model.".to_string())?;
    let text = xml.strip_prefix('\u{feff}').unwrap_or(&xml);
    let skipped = xml.len() - text.len();
    let mut reader = quick_xml::Reader::from_str(text);
    let mut out = String::with_capacity(xml.len());
    let mut copied = 0;
    let mut depth = 0usize;
    let mut in_build = false;
    let mut items = 0;
    loop {
        let start = skipped + reader.buffer_position() as usize;
        let event = reader.read_event().map_err(broken)?;
        let end = skipped + reader.buffer_position() as usize;
        match &event {
            Event::Start(tag) | Event::Empty(tag) => {
                let empty = matches!(event, Event::Empty(_));
                if depth == 1 && tag.local_name().as_ref() == "build" && !empty {
                    in_build = true;
                }
                if in_build && depth == 2 && tag.local_name().as_ref() == "item" {
                    let inner = match attr(tag, "transform")? {
                        Some(t) => parse_transform(&t)?,
                        None => [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.],
                    };
                    let mut local = matrix(items);
                    for v in &mut local[9..] {
                        *v /= unit;
                    }
                    let mut combined = [0.0; 12];
                    for row in 0..4 {
                        for col in 0..3 {
                            combined[row * 3 + col] = (0..3)
                                .map(|k| inner[row * 3 + k] * local[k * 3 + col])
                                .sum::<f64>()
                                + if row == 3 { local[9 + col] } else { 0.0 };
                        }
                    }
                    if !combined.iter().all(|v| v.is_finite()) {
                        return Err("The transformed model has invalid coordinates.".into());
                    }
                    let value = combined
                        .iter()
                        .map(|v| v.to_string())
                        .collect::<Vec<_>>()
                        .join(" ");
                    out.push_str(&xml[copied..start]);
                    out.push('<');
                    out.push_str(tag.name().as_ref());
                    for a in tag.attributes() {
                        let a = a.map_err(broken)?;
                        if a.key.as_ref() != "transform" {
                            out.push_str(&format!(
                                " {}=\"{}\"",
                                a.key.as_ref(),
                                a.value.replace('"', "&quot;")
                            ));
                        }
                    }
                    out.push_str(&format!(" transform=\"{value}\""));
                    out.push_str(if empty { "/>" } else { ">" });
                    copied = end;
                    items += 1;
                }
                if !empty {
                    depth += 1;
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                if depth == 1 {
                    in_build = false;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if items == 0 {
        return Err("The 3MF has no objects on the build plate.".into());
    }
    out.push_str(&xml[copied..]);
    rewrite(package, Some((&main, out.as_bytes())), None)
}

/// Copy a package, replacing its main model or its plate information.
fn rewrite(
    package: &[u8],
    main: Option<(&str, &[u8])>,
    info: Option<&PlateInfo>,
) -> Result<Vec<u8>, String> {
    let mut archive = open(package)?;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(package.len())));
    let mut options = None;
    for i in 0..archive.len() {
        let file = archive.by_index_raw(i).map_err(broken)?;
        let name = file.name().map_err(broken)?.into_owned();
        options.get_or_insert(file.options());
        let lower = name.to_ascii_lowercase();
        // A prepared copy has not been sliced; old G-code would print the previous shape.
        if lower.starts_with("metadata/")
            && (lower.ends_with(".gcode") || lower.ends_with(".gcode.md5"))
        {
            continue;
        }
        if info.is_some() && name == PLATE_ENTRY {
            continue;
        }
        match main {
            Some((entry, bytes)) if entry == name => {
                let opts = file.options();
                drop(file);
                out.start_file(name, opts).map_err(broken)?;
                out.write_all(bytes).map_err(broken)?;
            }
            _ => out.raw_copy_file(file).map_err(broken)?,
        }
    }
    if let Some(info) = info {
        let opts = options.ok_or_else(|| "The 3MF is empty.".to_string())?;
        out.start_file(PLATE_ENTRY, opts).map_err(broken)?;
        out.write_all(&serde_json::to_vec(info).map_err(|e| e.to_string())?)
            .map_err(broken)?;
    }
    Ok(out.finish().map_err(broken)?.into_inner())
}

pub fn read_info(package: &[u8]) -> Option<PlateInfo> {
    let mut archive = open(package).ok()?;
    let mut budget = 64 * 1024;
    let text = read_named(&mut archive, PLATE_ENTRY, &mut budget).ok()??;
    serde_json::from_str(&text).ok()
}

pub fn mark_copy(package: &[u8], info: &PlateInfo) -> Result<Vec<u8>, String> {
    let measured = read_3mf_bytes(package)?;
    if measured.triangle_count == 0 || measured.bounds_mm.is_none() {
        return Err("The prepared copy has no geometry.".into());
    }
    rewrite(package, None, Some(info))
}

/// Create a transformed 3MF in memory. OBJ and GLB geometry is supplied by the
/// viewport as an already transformed binary STL; STL and 3MF are read here.
pub fn transformed_copy(
    source: &Path,
    matrix: &PlateMatrix,
    rendered_stl: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    validate_matrix(matrix)?;
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext == "3mf" {
        let bytes = fs::read(source).map_err(|e| e.to_string())?;
        return transform_3mf(&bytes, matrix);
    }
    let scratch = Scratch::new()?;
    let mut mesh = match ext.as_str() {
        "stl" => {
            let mut mesh = read_stl(source)?;
            for v in &mut mesh.vertices {
                *v = apply(matrix, *v);
            }
            mesh
        }
        "obj" | "glb" => {
            let bytes = rendered_stl.ok_or_else(|| {
                "This model needs its preview geometry to save a copy.".to_string()
            })?;
            let path = scratch.0.join("rendered.stl");
            fs::write(&path, bytes).map_err(|e| e.to_string())?;
            read_stl(&path)?
        }
        _ => return Err("Print Lab opens STL, 3MF, OBJ and GLB files.".into()),
    };
    if !mesh.vertices.iter().flatten().all(|v| v.is_finite()) {
        return Err("The transformed model has invalid coordinates.".into());
    }
    mesh.name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_string);
    let output = scratch.0.join("transformed.3mf");
    write_3mf(&output, &[mesh], &BTreeMap::new())?;
    fs::read(output).map_err(|e| e.to_string())
}

/// The model in `source` under `matrix`, in its own format: a binary STL
/// for an STL and a 3MF for a 3MF.
pub(super) fn posed_bytes(source: &Path, matrix: &PlateMatrix) -> Result<Vec<u8>, String> {
    let is_stl = source
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("stl"));
    if !is_stl {
        return transformed_copy(source, matrix, None);
    }
    validate_matrix(matrix)?;
    let mesh = read_stl(source)?;
    let mut out = vec![0u8; 80];
    out.extend((mesh.triangles.len() as u32).to_le_bytes());
    for triangle in &mesh.triangles {
        out.extend([0u8; 12]);
        for corner in triangle {
            for value in apply(matrix, mesh.vertices[*corner]) {
                let value = value as f32;
                if !value.is_finite() {
                    return Err("The transformed model has invalid coordinates.".into());
                }
                out.extend(value.to_le_bytes());
            }
        }
        out.extend([0u8; 2]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    const STL: &str = "solid part
facet normal 0 0 1
outer loop
vertex 0 0 0
vertex 10 0 0
vertex 0 20 0
endloop
endfacet
facet normal 0 0 1
outer loop
vertex 0 0 0
vertex 10 0 0
vertex 0 0 30
endloop
endfacet
endsolid part
";

    fn assert_bounds(bytes: &[u8], min: [f64; 3], max: [f64; 3]) {
        let b = read_3mf_bytes(bytes).unwrap().bounds_mm.unwrap();
        for i in 0..3 {
            assert!((b.min[i] - min[i]).abs() < 0.001, "min: {:?}", b.min);
            assert!((b.max[i] - max[i]).abs() < 0.001, "max: {:?}", b.max);
        }
    }

    fn entry(bytes: &[u8], name: &str) -> Option<String> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut file = archive.by_name(name).ok()?;
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        Some(text)
    }

    fn package(unit: &str) -> Vec<u8> {
        let model = format!(
            r#"<?xml version="1.0"?><model unit="{unit}" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1" type="model"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="2" z="0"/><vertex x="0" y="0" z="3"/></vertices><triangles><triangle v1="0" v2="1" v3="2" paint_color="4"/><triangle v1="0" v2="1" v3="3"/></triangles></mesh></object></resources><build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 2 0 0" printable="1"/></build></model>"#
        );
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in [
            (
                "_rels/.rels",
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#,
            ),
            ("3D/3dmodel.model", model.as_str()),
            ("Metadata/plate_1.gcode", "G1 X0 Y0"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn transforms_stl_into_a_separate_3mf() {
        let dir = Scratch::new().unwrap();
        let source = dir.0.join("part.stl");
        fs::write(&source, STL).unwrap();
        // Scale X by 2, turn X toward Y, and move to (100, 50, 0).
        let m = [0., 2., 0., -1., 0., 0., 0., 0., 3., 100., 50., 0.];
        let out = transformed_copy(&source, &m, None).unwrap();
        assert_bounds(&out, [80., 50., 0.], [100., 70., 90.]);
        assert_eq!(fs::read_to_string(&source).unwrap(), STL);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn transforms_3mf_units_and_preserves_paint() {
        let dir = Scratch::new().unwrap();
        let source = dir.0.join("part.3mf");
        let original = package("inch");
        fs::write(&source, &original).unwrap();
        let m = [2., 0., 0., 0., 1., 0., 0., 0., 1., 10., 20., 0.];
        let out = transformed_copy(&source, &m, None).unwrap();
        assert_bounds(&out, [111.6, 20., 0.], [162.4, 70.8, 76.2]);
        let xml = entry(&out, "3D/3dmodel.model").unwrap();
        assert!(xml.contains(r#"paint_color="4""#));
        assert!(xml.contains(r#"printable="1""#));
        assert!(entry(&out, "Metadata/plate_1.gcode").is_none());

        let info = PlateInfo {
            original: "part.3mf".into(),
            printer: "Creality K2 Plus 0.4 nozzle".into(),
        };
        let marked = mark_copy(&out, &info).unwrap();
        let marked = mark_copy(&marked, &info).unwrap();
        assert_eq!(read_info(&marked), Some(info));
        assert_eq!(fs::read(&source).unwrap(), original);
    }

    #[test]
    fn accepts_rendered_geometry_and_rejects_invalid_transforms() {
        let dir = Scratch::new().unwrap();
        let source = dir.0.join("part.obj");
        fs::write(&source, "original obj").unwrap();
        let identity = [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.];
        let out = transformed_copy(&source, &identity, Some(STL.as_bytes())).unwrap();
        assert_bounds(&out, [0., 0., 0.], [10., 20., 30.]);
        assert!(transformed_copy(&source, &identity, None).is_err());
        let mut singular = identity;
        singular[0] = 0.;
        assert!(transformed_copy(&source, &singular, Some(STL.as_bytes())).is_err());
        singular[0] = f64::NAN;
        assert!(validate_matrix(&singular).is_err());
        assert_eq!(fs::read_to_string(&source).unwrap(), "original obj");
    }

    #[cfg(unix)]
    #[test]
    fn slicer_preparation_uses_disposable_inputs_and_new_outputs() {
        use crate::print3d::slicer::{self, PlateOperation, SliceRequest};
        use crate::print3d::threemf::MeshData;
        use std::os::unix::fs::PermissionsExt;
        let dir = Scratch::new().unwrap();
        let source = dir.0.join("part.3mf");
        let mesh = MeshData {
            name: None,
            vertices: vec![[0., 0., 0.], [10., 0., 0.], [0., 20., 0.], [0., 0., 30.]],
            triangles: vec![[0, 1, 2], [0, 1, 3]],
        };
        write_3mf(&source, &[mesh], &BTreeMap::new()).unwrap();
        let original = fs::read(&source).unwrap();
        let binary = dir.0.join("fake-slicer");
        fs::write(
            &binary,
            r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
out = args[args.index("--outputdir") + 1]
name = args[args.index("--export-3mf") + 1]
inputs = args[args.index("--") + 1:]
with open(os.path.join(out, "args.json"), "w") as f:
    json.dump(args, f)
if os.path.exists(os.path.join(os.path.dirname(__file__), "fail")):
    with open(os.path.join(out, "result.json"), "w") as f:
        json.dump({"return_code": 1, "error_string": "cannot arrange"}, f)
with open(inputs[0], "rb") as f:
    data = f.read()
with open(inputs[0], "ab") as f:
    f.write(b"changed by slicer")
with open(os.path.join(out, name), "wb") as f:
    f.write(data)
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();

        for (i, operation, expected) in [
            (1, PlateOperation::Arrange, "--arrange=1"),
            (2, PlateOperation::ConvertUnit, "--convert-unit"),
        ] {
            let out = dir.0.join(format!("out-{i}"));
            let req = SliceRequest {
                inputs: vec![source.clone()],
                output_3mf: out.join("result.3mf"),
                output_dir: Some(out.clone()),
                ..SliceRequest::default()
            };
            let result = slicer::prepare_copy(&binary, &req, operation, || false).unwrap();
            assert_eq!(result.output_3mf, out.join("result.3mf"));
            assert_eq!(result.info.triangle_count, 2);
            let args: Vec<String> =
                serde_json::from_slice(&fs::read(out.join("args.json")).unwrap()).unwrap();
            assert!(args.iter().any(|a| a == expected), "{args:?}");
            assert!(!args.iter().any(|a| a.starts_with("--slice")), "{args:?}");
            assert_ne!(args.last().unwrap(), source.to_str().unwrap());
            assert_eq!(fs::read(&source).unwrap(), original);
            assert!(matches!(
                slicer::prepare_copy(&binary, &req, operation, || false),
                Err(slicer::SliceError::InvalidRequest(_))
            ));
            assert_eq!(fs::read(&result.output_3mf).unwrap(), original);
        }

        fs::write(dir.0.join("fail"), "").unwrap();
        let out = dir.0.join("failed");
        let req = SliceRequest {
            inputs: vec![source.clone()],
            output_3mf: out.join("result.3mf"),
            output_dir: Some(out),
            ..SliceRequest::default()
        };
        let err =
            slicer::prepare_copy(&binary, &req, PlateOperation::Arrange, || false).unwrap_err();
        assert_eq!(
            err,
            slicer::SliceError::Failed {
                detail: "cannot arrange".into()
            }
        );
        assert_eq!(fs::read(&source).unwrap(), original);
    }

    #[test]
    fn every_printer_model_has_its_own_build_volume() {
        let profiles = super::super::profiles::ProfileRegistry::bundled().unwrap();
        let volumes = profiles.build_volumes();
        let size = |machine: &str| volumes.iter().find(|v| v.machine == machine).unwrap().size;
        assert_eq!(size("Creality K2 Plus 0.4 nozzle"), [350., 350., 350.]);
        assert_eq!(size("Creality Ender-3 V2 0.4 nozzle"), [220., 220., 250.]);
    }
}
