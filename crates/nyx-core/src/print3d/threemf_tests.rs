use std::io::{Cursor, Write};

use super::plate::Scratch;
use super::split::{split_oversized, HostDrivers, SplitJob, SplitRoute};
use super::threemf::{
    measure_3mf, profile_3mf, read_3mf_bytes, read_3mf_slice_with, read_obj, read_stl, MeshData,
};

const CORE: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#;
const TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#;

/// A box from the origin to `size`, as a 3MF object.
fn solid(id: usize, size: [f64; 3]) -> String {
    let corners: String = (0..8)
        .map(|i| {
            let [x, y, z] = [0, 1, 2].map(|axis| if i >> axis & 1 == 1 { size[axis] } else { 0.0 });
            format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#)
        })
        .collect();
    let faces: String = [
        [0, 2, 1],
        [1, 2, 3],
        [4, 5, 6],
        [5, 7, 6],
        [0, 1, 4],
        [1, 5, 4],
        [2, 6, 3],
        [3, 6, 7],
        [0, 4, 2],
        [2, 4, 6],
        [1, 3, 5],
        [3, 7, 5],
    ]
    .iter()
    .map(|[a, b, c]| format!(r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#))
    .collect();
    format!(
        r#"<object id="{id}" type="model"><mesh><vertices>{corners}</vertices><triangles>{faces}</triangles></mesh></object>"#
    )
}

/// A 3MF package. `attrs` goes on the `model` element.
fn package(attrs: &str, objects: &str, items: &str) -> Vec<u8> {
    package_with(attrs, objects, items, &[])
}

/// A 3MF package with more files in it.
fn package_with(attrs: &str, objects: &str, items: &str, more: &[(&str, &str)]) -> Vec<u8> {
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model {attrs} xmlns="{CORE}"><resources>{objects}</resources><build>{items}</build></model>"#
    );
    let mut bytes = Vec::new();
    let mut zip = zip::ZipWriter::new(Cursor::new(&mut bytes));
    for (name, body) in [
        ("[Content_Types].xml", TYPES),
        ("_rels/.rels", RELS),
        ("3D/3dmodel.model", &model),
    ]
    .iter()
    .chain(more)
    {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    bytes
}

fn extents(package: &[u8]) -> [f64; 3] {
    let info = read_3mf_bytes(package).unwrap();
    info.bounds_mm
        .unwrap()
        .extents
        .map(|v| (v * 1000.0).round() / 1000.0)
}

#[test]
fn the_same_model_has_one_size_in_every_unit() {
    let sized =
        |attrs: &str, size| extents(&package(attrs, &solid(1, size), r#"<item objectid="1"/>"#));
    let in_mm = [609.6, 304.8, 152.4];
    assert_eq!(sized("", in_mm), in_mm);
    assert_eq!(sized(r#"unit="millimeter""#, in_mm), in_mm);
    assert_eq!(sized(r#"unit="inch""#, [24.0, 12.0, 6.0]), in_mm);
    assert_eq!(sized(r#"unit="foot""#, [2.0, 1.0, 0.5]), in_mm);
    assert_eq!(sized(r#"unit="centimeter""#, [60.96, 30.48, 15.24]), in_mm);
    assert_eq!(sized(r#"unit="meter""#, [0.6096, 0.3048, 0.1524]), in_mm);
    assert_eq!(
        sized(r#"unit="micron""#, [609600.0, 304800.0, 152400.0]),
        in_mm
    );
}

/// Two parts painted and saved in Bambu Studio, on plates next to each other.
const TWO_PLATES: &[u8] = include_bytes!("../../data/test_painted_3mf/bambu-studio.3mf");

#[test]
fn a_slicer_project_is_measured_with_every_part_where_it_was_saved() {
    let bounds = read_3mf_bytes(TWO_PLATES).unwrap().bounds_mm.unwrap();
    let rounded = |p: [f64; 3]| p.map(|v| (v * 100.0).round() / 100.0);
    assert_eq!(rounded(bounds.min), [139.18, 110.27, 0.0]);
    assert_eq!(rounded(bounds.max), [455.37, 142.46, 6.36]);
    assert_eq!(rounded(bounds.extents), [316.19, 32.18, 6.36]);
}

#[test]
fn parts_are_turned_and_moved_in_the_order_the_file_nests_them() {
    // A 10 x 20 x 30 box, moved 100 along x inside its object, then the object
    // turned a quarter around z, which takes +x to +y, and moved 5 along x.
    let objects = format!(
        r#"{}<object id="2" type="model"><components><component objectid="1" transform="1 0 0 0 1 0 0 0 1 100 0 0"/></components></object>"#,
        solid(1, [10.0, 20.0, 30.0])
    );
    let items = r#"<item objectid="2" transform="0 1 0 -1 0 0 0 0 1 5 0 0"/>"#;
    let info = read_3mf_bytes(&package("", &objects, items)).unwrap();
    let bounds = info.bounds_mm.unwrap();
    assert_eq!(bounds.min, [-15.0, 100.0, 0.0]);
    assert_eq!(bounds.max, [5.0, 110.0, 30.0]);
}

#[test]
fn a_part_that_is_missing_or_never_ends_gives_no_size() {
    let bounds = |objects: &str, items: &str| {
        read_3mf_bytes(&package("", objects, items))
            .ok()
            .and_then(|info| info.bounds_mm)
    };
    let part = solid(1, [10.0, 10.0, 10.0]);
    assert!(bounds(&part, r#"<item objectid="1"/>"#).is_some());
    assert!(bounds(&part, r#"<item objectid="1"/><item objectid="9"/>"#).is_none());
    let endless = r#"<object id="1" type="model"><components><component objectid="1"/></components></object>"#;
    assert!(bounds(endless, r#"<item objectid="1"/>"#).is_none());
}

#[test]
fn notes_names_and_stray_files_do_not_stop_a_file_from_being_measured() {
    let part = solid(1, [20.0, 10.0, 5.0]);
    let note = "<metadata name=\"Description\"><![CDATA[Nuts & bolts]]></metadata>";
    let named = r#"<object id="2"><components><component objectid="1" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06" p:path="/3D/Objects/Nuts &amp; bolts.model"/></components></object>"#;
    let file = format!(r#"<model xmlns="{CORE}">{note}<resources>{part}</resources></model>"#);
    let long = format!("{}.png", "a".repeat(300));
    let bytes = package_with(
        "",
        named,
        r#"<item objectid="2"/>"#,
        &[
            ("3D/Objects/Nuts & bolts.model", &file),
            ("Metadata/old.model", "<model><resources>"),
            (&long, ""),
        ],
    );
    assert_eq!(extents(&bytes), [20.0, 10.0, 5.0]);
}

#[test]
fn a_file_that_unpacks_past_the_cap_is_not_measured() {
    let spaces = " ".repeat(1 << 20);
    let bytes = package("", &spaces, "");
    assert!(bytes.len() < 100_000, "compressed {}", bytes.len());
    assert!(measure_3mf(&bytes, 1 << 20).is_err_and(|e| e.contains("too large")));
    assert_eq!(measure_3mf(&bytes, 1 << 21), Ok(None));
    let crowded = package("", "", &r#"<item objectid="1"/>"#.repeat(1_000_001));
    assert!(read_3mf_bytes(&crowded).is_err_and(|e| e.contains("too many parts")));
}

#[test]
fn the_split_check_counts_the_space_between_saved_parts() {
    let dir = std::env::temp_dir().join(format!(
        "nyx-threemf-split-{}-{}",
        std::process::id(),
        crate::now_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let route = |name: &str, bytes: &[u8]| {
        let input = dir.join(name);
        std::fs::write(&input, bytes).unwrap();
        let job = SplitJob::new(
            input,
            dir.join("out"),
            dir.join("config"),
            crate::test_support::TEST_BED_MM,
        );
        split_oversized(&job, &mut HostDrivers).unwrap().route
    };
    let part = solid(1, [20.0, 20.0, 20.0]);
    let apart = |x: u32| {
        format!(r#"<item objectid="1"/><item objectid="1" transform="1 0 0 0 1 0 0 0 1 {x} 0 0"/>"#)
    };
    // No tool is set, so a file that needs a split ends at the last route.
    assert_eq!(
        route("close.3mf", &package("", &part, &apart(330))),
        SplitRoute::AlreadyFits
    );
    assert_eq!(
        route("far.3mf", &package("", &part, &apart(331))),
        SplitRoute::CleaveCopilot
    );
    assert_eq!(route("plates.3mf", TWO_PLATES), SplitRoute::AlreadyFits);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_obj_file_is_read_with_its_faces_split_into_triangles() {
    let dir = Scratch::new().unwrap();
    let read = |text: &str| {
        let path = dir.0.join("part.obj");
        std::fs::write(&path, text).unwrap();
        read_obj(&path)
    };
    // A square with texture and normal numbers, then a triangle counted back
    // from the newest point.
    let mesh = read("# part\nmtllib a.mtl\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0.5\nvn 0 0 1\nf 1/1/1 2/2/1 3//1 4\nf -4 -3 -1\n").unwrap();
    assert_eq!(mesh.name.as_deref(), Some("part"));
    assert_eq!(mesh.vertices[3], [0.0, 1.0, 0.5]);
    assert_eq!(mesh.triangles, [[0, 1, 2], [0, 2, 3], [0, 1, 3]]);
    let long = read("v 0 0 0\nv 1 0 0\nv 1 1 0\nf 1 2 \\\n3\n").unwrap();
    assert_eq!(long.triangles, [[0, 1, 2]]);
    assert_eq!(
        read("v 0 0 0\nv 1 0 0\nf 1 2 3\n").unwrap_err(),
        "invalid obj, line 3: a face names a missing point"
    );
    assert_eq!(
        read("v 0 0 0\nv 1 zero 0\n").unwrap_err(),
        "invalid obj, line 2: a point is not three numbers"
    );
}

#[test]
fn an_obj_face_with_a_notch_keeps_its_shape() {
    let dir = Scratch::new().unwrap();
    let read = |points: &[[f64; 3]], face: &str| {
        let path = dir.0.join("face.obj");
        let points: String = points
            .iter()
            .map(|[x, y, z]| format!("v {x} {y} {z}\n"))
            .collect();
        std::fs::write(&path, format!("{points}f {face}\n")).unwrap();
        read_obj(&path)
    };
    // Twice the area each triangle covers, summed as arrows: triangles outside
    // the face or turned over make the plain sum bigger than the arrow's.
    let areas = |mesh: &MeshData| {
        let mut arrow = [0.0; 3];
        let mut plain = 0.0;
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| mesh.vertices[i]);
            let [u, v] = [b, c].map(|p| [p[0] - a[0], p[1] - a[1], p[2] - a[2]]);
            let cross = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            plain += cross.iter().map(|v| v * v).sum::<f64>().sqrt();
            for (sum, part) in arrow.iter_mut().zip(cross) {
                *sum += part;
            }
        }
        (arrow, plain)
    };
    // A U, 3 x 3 with a 1 x 2 notch.
    let u = [
        [0.0, 0.0],
        [3.0, 0.0],
        [3.0, 3.0],
        [2.0, 3.0],
        [2.0, 1.0],
        [1.0, 1.0],
        [1.0, 3.0],
        [0.0, 3.0],
    ];
    let flat = u.map(|[x, y]| [x, y, 0.0]);
    let mesh = read(&flat, "1 2 3 4 5 6 7 8").unwrap();
    assert_eq!(mesh.triangles.len(), 6);
    assert_eq!(areas(&mesh), ([0.0, 0.0, 14.0], 14.0));
    let mesh = read(&flat, "8 7 6 5 4 3 2 1").unwrap();
    assert_eq!(areas(&mesh), ([0.0, 0.0, -14.0], 14.0));
    let upright = u.map(|[x, y]| [x, 5.0, y]);
    let mesh = read(&upright, "4 5 6 7 8 1 2 3").unwrap();
    assert_eq!(areas(&mesh), ([0.0, -14.0, 0.0], 14.0));
    // A square with a square hole, joined by a cut walked both ways.
    let frame = [
        [0.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [4.0, 4.0, 0.0],
        [0.0, 4.0, 0.0],
        [1.0, 1.0, 0.0],
        [1.0, 3.0, 0.0],
        [3.0, 3.0, 0.0],
        [3.0, 1.0, 0.0],
    ];
    let mesh = read(&frame, "1 2 3 4 1 5 6 7 8 5").unwrap();
    assert_eq!(areas(&mesh), ([0.0, 0.0, 24.0], 24.0));
    // Its sides cross, so it has no inside to fill.
    let crossed = [
        [0.0, 0.0, 0.0],
        [4.0, 3.0, 0.0],
        [4.0, 0.0, 0.0],
        [0.0, 2.0, 0.0],
    ];
    assert_eq!(
        read(&crossed, "1 2 3 4").unwrap_err(),
        "invalid obj, line 5: a face crosses itself"
    );
}

fn zip_files(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut zip = zip::ZipWriter::new(Cursor::new(&mut bytes));
    for (name, body) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap();
    bytes
}

fn model_package(more: &[(&str, &[u8])]) -> Vec<u8> {
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" xmlns="{CORE}"><resources>{}</resources><build><item objectid="1"/></build></model>"#,
        solid(1, [10.0, 10.0, 10.0])
    );
    let mut files: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", TYPES.as_bytes()),
        ("_rels/.rels", RELS.as_bytes()),
        ("3D/3dmodel.model", model.as_bytes()),
    ];
    files.extend(more.iter().copied());
    zip_files(&files)
}

#[test]
fn plate_gcode_is_ordered_by_plate_number_not_by_name() {
    let bytes = model_package(&[
        ("Metadata/plate_10.gcode", b";LAYER_CHANGE\n; plate ten\n"),
        ("Metadata/plate_2.gcode", b";LAYER_CHANGE\n; plate two\n"),
        ("Metadata/slice_info.config", b"<config/>"),
    ]);
    let info = read_3mf_bytes(&bytes).unwrap();
    assert_eq!(
        info.gcode_entries,
        ["Metadata/plate_2.gcode", "Metadata/plate_10.gcode"]
    );
    let (gcode, slice_info) = read_3mf_slice_with(&bytes, |reader| {
        let mut text = String::new();
        std::io::Read::read_to_string(reader, &mut text).unwrap();
        text
    })
    .unwrap()
    .unwrap();
    assert!(gcode.contains("plate two"), "{gcode}");
    assert!(!gcode.contains("plate ten"), "{gcode}");
    assert_eq!(slice_info.as_deref(), Some("<config/>"));
}

#[test]
fn mixed_plate_gcode_names_sort_numbered_plates_before_other_names() {
    // Zip order that made the old comparator panic in sort_by.
    let order = [
        "Metadata/plate_7.gcode",
        "Metadata/plate_1.gcode",
        "Metadata/plate_5_backup.gcode",
        "Metadata/plate_8_backup.gcode",
        "Metadata/plate_2_backup.gcode",
        "Metadata/plate_13.gcode",
        "Metadata/plate_4_backup.gcode",
        "Metadata/plate_6.gcode",
        "Metadata/plate_8.gcode",
        "Metadata/plate_9.gcode",
        "Metadata/plate_1_backup.gcode",
        "Metadata/plate_2.gcode",
        "Metadata/plate_10.gcode",
        "Metadata/plate_3.gcode",
        "Metadata/plate_6_backup.gcode",
        "Metadata/plate_4.gcode",
        "Metadata/plate_3_backup.gcode",
        "Metadata/plate_5.gcode",
        "Metadata/plate_11.gcode",
        "Metadata/plate_12.gcode",
        "Metadata/plate_7_backup.gcode",
    ];
    let bodies: Vec<String> = order
        .iter()
        .map(|name| format!(";LAYER_CHANGE\n; {name}\n"))
        .collect();
    let mut files: Vec<(&str, &[u8])> = order
        .iter()
        .zip(bodies.iter())
        .map(|(name, body)| (*name, body.as_bytes()))
        .collect();
    files.push(("Metadata/slice_info.config", b"<config/>"));
    let bytes = model_package(&files);
    let info = read_3mf_bytes(&bytes).unwrap();
    assert_eq!(
        info.gcode_entries,
        [
            "Metadata/plate_1.gcode",
            "Metadata/plate_2.gcode",
            "Metadata/plate_3.gcode",
            "Metadata/plate_4.gcode",
            "Metadata/plate_5.gcode",
            "Metadata/plate_6.gcode",
            "Metadata/plate_7.gcode",
            "Metadata/plate_8.gcode",
            "Metadata/plate_9.gcode",
            "Metadata/plate_10.gcode",
            "Metadata/plate_11.gcode",
            "Metadata/plate_12.gcode",
            "Metadata/plate_13.gcode",
            "Metadata/plate_1_backup.gcode",
            "Metadata/plate_2_backup.gcode",
            "Metadata/plate_3_backup.gcode",
            "Metadata/plate_4_backup.gcode",
            "Metadata/plate_5_backup.gcode",
            "Metadata/plate_6_backup.gcode",
            "Metadata/plate_7_backup.gcode",
            "Metadata/plate_8_backup.gcode",
        ]
    );
    let (gcode, slice_info) = read_3mf_slice_with(&bytes, |reader| {
        let mut text = String::new();
        std::io::Read::read_to_string(reader, &mut text).unwrap();
        text
    })
    .unwrap()
    .unwrap();
    assert!(gcode.contains("Metadata/plate_1.gcode"), "{gcode}");
    assert!(!gcode.contains("backup"), "{gcode}");
    assert_eq!(slice_info.as_deref(), Some("<config/>"));
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

#[test]
fn profile_reads_lowercase_metadata_and_case_variant_thumbnails() {
    let rels = br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/><Relationship Target="/metadata/cover.png" Id="rel1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/></Relationships>"#;
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" xmlns="{CORE}"><resources>{}</resources><build><item objectid="1"/></build></model>"#,
        solid(1, [10.0, 10.0, 10.0])
    );
    let bytes = zip_files(&[
        ("[Content_Types].xml", TYPES.as_bytes()),
        ("_rels/.rels", rels),
        ("3D/3dmodel.model", model.as_bytes()),
        (
            "metadata/model_settings.config",
            br#"<config><metadata key="Title" value="From model"/></config>"#,
        ),
        (
            "metadata/project_settings.config",
            br#"{"ProfileTitle":"From project"}"#,
        ),
        ("Metadata/Cover.PNG", PNG),
    ]);
    let profile = profile_3mf(&bytes).unwrap();
    assert_eq!(profile.title.as_deref(), Some("From model"));
    assert_eq!(profile.profile_title.as_deref(), Some("From project"));
    assert_eq!(profile.thumbnails.len(), 1);
    assert_eq!(profile.thumbnails[0].entry, "Metadata/Cover.PNG");
    assert_eq!(profile.thumbnails[0].data, PNG);
}

fn ascii_triangle(vertices: &str) -> String {
    format!("solid t\nfacet normal 0 0 0\nouter loop\n{vertices}endloop\nendfacet\nendsolid t\n")
}

fn binary_triangle(vertices: [[f32; 3]; 3]) -> Vec<u8> {
    let mut bytes = vec![0u8; 80];
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&[0u8; 12]);
    for vertex in vertices {
        for value in vertex {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&[0u8; 2]);
    bytes
}

#[test]
fn stl_vertices_that_are_not_finite_are_rejected() {
    let dir = Scratch::new().unwrap();
    let read = |name: &str, bytes: &[u8]| {
        let path = dir.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        read_stl(&path)
    };
    let ascii_ok = ascii_triangle("vertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\n");
    assert_eq!(
        read("ok.stl", ascii_ok.as_bytes()).unwrap().triangles.len(),
        1
    );
    let binary_ok = binary_triangle([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    assert_eq!(read("ok-bin.stl", &binary_ok).unwrap().triangles.len(), 1);

    let ascii_nan = ascii_triangle("vertex NaN 0 0\nvertex 1 0 0\nvertex 0 1 0\n");
    assert!(read("nan.stl", ascii_nan.as_bytes()).is_err());
    let ascii_inf = ascii_triangle("vertex inf 0 0\nvertex 1 0 0\nvertex 0 1 0\n");
    assert!(read("inf.stl", ascii_inf.as_bytes()).is_err());

    let binary_nan = binary_triangle([[f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    assert!(read("nan-bin.stl", &binary_nan).is_err());
    let binary_inf = binary_triangle([[f32::INFINITY, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
    assert!(read("inf-bin.stl", &binary_inf).is_err());
}
