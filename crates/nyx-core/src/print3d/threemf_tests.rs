use std::io::{Cursor, Write};

use super::threemf::read_3mf_bytes;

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
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model {attrs} xmlns="{CORE}"><resources>{objects}</resources><build>{items}</build></model>"#
    );
    let mut bytes = Vec::new();
    let mut zip = zip::ZipWriter::new(Cursor::new(&mut bytes));
    for (name, body) in [
        ("[Content_Types].xml", TYPES),
        ("_rels/.rels", RELS),
        ("3D/3dmodel.model", &model),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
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
