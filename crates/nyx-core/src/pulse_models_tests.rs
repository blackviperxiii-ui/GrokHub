use super::*;
use std::io::{Cursor, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::print3d::threemf::profile_3mf;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "grokhub-pulse-models-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(crate::paths::plain_path(&path.canonicalize().unwrap()))
    }

    fn write(&self, parts: &[&str], bytes: &[u8]) -> PathBuf {
        let path = parts.iter().fold(self.0.clone(), |p, part| p.join(part));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cuboid(origin: [f64; 3], size: [f64; 3]) -> Vec<TriangleMm> {
    let v = |i: usize| {
        [0, 1, 2].map(|axis| origin[axis] + if i >> axis & 1 == 1 { size[axis] } else { 0.0 })
    };
    [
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
    .map(|f| f.map(v))
    .to_vec()
}

fn stl(tris: &[TriangleMm]) -> Vec<u8> {
    let mut out = vec![0u8; 80];
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for t in tris {
        out.extend_from_slice(&[0u8; 12]);
        for p in t {
            for c in p {
                out.extend_from_slice(&(*c as f32).to_le_bytes());
            }
        }
        out.extend_from_slice(&[0u8; 2]);
    }
    out
}

fn cube(size: f64) -> Vec<u8> {
    stl(&cuboid([0.0; 3], [size; 3]))
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nplate-one";
const PNG2: &[u8] = b"\x89PNG\r\n\x1a\nplate-two";

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn mesh_xml(id: usize, paints: [&str; 2]) -> String {
    format!(
        r#"<object id="{id}"><mesh><vertices>
        <vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/>
        <vertex x="10" y="10" z="0"/><vertex x="0" y="10" z="0"/>
        </vertices><triangles>
        <triangle v1="0" v2="1" v3="2" {}/>
        <triangle v1="0" v2="2" v3="3" {}/>
        </triangles></mesh></object>"#,
        paints[0], paints[1]
    )
}

fn model(metadata: &str, paints: [&str; 2]) -> String {
    format!(
        r#"<model unit="millimeter">{metadata}<resources>{}</resources><build><item objectid="1"/></build></model>"#,
        mesh_xml(1, paints)
    )
}

#[test]
fn multi_part_folders_become_one_pack_and_loose_downloads_stay_separate() {
    let t = Temp::new();
    let body = t.write(&["Downloads", "robot", "body.stl"], &cube(10.0));
    let head = t.write(&["Downloads", "robot", "parts", "head.STL"], &cube(20.0));
    let loose1 = t.write(&["Downloads", "loose.stl"], &cube(30.0));
    let loose2 = t.write(&["Downloads", "other.stl"], &cube(40.0));
    let single = t.write(&["Library", "single", "only.stl"], &cube(50.0));
    let a = t.write(&["Library", "house", "a.stl"], &cube(60.0));
    let b = t.write(&["Library", "house", "b.stl"], &cube(70.0));
    t.write(&["Downloads", "notes.txt"], b"not a model");

    let mut index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    let report = index
        .scan(Some(&t.0.join("Downloads")), &[t.0.join("Library")])
        .unwrap();
    assert_eq!(report.processed, 7);
    assert_eq!(report.cached, 0);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.entries.len(), 5);

    let mut packs = Vec::new();
    let mut singles = Vec::new();
    for entry in report.entries {
        match entry {
            ModelEntry::Pack {
                name,
                folder,
                models,
            } => {
                assert_eq!(folder.file_name().unwrap().to_str().unwrap(), name);
                packs.push((name, models.into_iter().map(|m| m.path).collect::<Vec<_>>()));
            }
            ModelEntry::Single { model } => singles.push(model.path),
        }
    }
    packs.sort();
    singles.sort();
    let mut expected_robot = vec![body, head];
    expected_robot.sort();
    assert_eq!(
        packs,
        vec![
            ("house".to_string(), vec![a, b]),
            ("robot".to_string(), expected_robot)
        ]
    );
    let mut expected = vec![loose1, loose2, single];
    expected.sort();
    assert_eq!(singles, expected);
}

#[test]
fn blake3_profiles_survive_restart_and_change_only_with_content() {
    let t = Temp::new();
    let db_path = t.0.join(DB_FILE);
    let downloads = t.0.join("Downloads");
    let first = t.write(&["Downloads", "first.stl"], &cube(10.0));
    let mut index = ModelIndex::open(&db_path).unwrap();
    let report = index.scan(Some(&downloads), &[]).unwrap();
    assert_eq!((report.processed, report.cached), (1, 0));
    let saved = index.models().unwrap();
    assert_eq!(
        saved[0].hash,
        blake3::hash(&cube(10.0)).to_hex().to_string()
    );
    assert_eq!(saved[0].hash.len(), 64);
    drop(index);

    // Mark the stored profile so a reparse would be visible after reopening.
    let conn = Connection::open(&db_path).unwrap();
    let mut marked = saved[0].profile.clone();
    marked.error = Some("stored profile".into());
    conn.execute(
        "UPDATE pulse_model_profiles SET profile = ?1",
        params![serde_json::to_string(&marked).unwrap()],
    )
    .unwrap();
    drop(conn);

    let copy = t.write(&["Downloads", "copy.stl"], &cube(10.0));
    let mut index = ModelIndex::open(&db_path).unwrap();
    assert_eq!(index.models().unwrap()[0].profile, marked);
    let report = index.scan(Some(&downloads), &[]).unwrap();
    assert_eq!((report.processed, report.cached), (0, 2));
    let models = index.models().unwrap();
    assert_eq!(models[0].path, copy);
    assert_eq!(models[0].hash, models[1].hash);
    assert!(models.iter().all(|m| m.profile == marked));

    // Same byte length, different content.
    fs::write(&first, cube(20.0)).unwrap();
    let report = index.scan(Some(&downloads), &[]).unwrap();
    assert_eq!((report.processed, report.cached), (1, 1));
    let changed = index
        .models()
        .unwrap()
        .into_iter()
        .find(|m| m.path == first)
        .unwrap();
    assert_ne!(changed.hash, saved[0].hash);
    assert_eq!(
        changed.profile.geometry.unwrap().bounds.extents,
        [20.0, 20.0, 20.0]
    );

    fs::remove_file(&first).unwrap();
    fs::remove_file(&copy).unwrap();
    let report = index.scan(Some(&downloads), &[]).unwrap();
    assert!(report.entries.is_empty());
    let count: i64 = index
        .conn
        .query_row("SELECT count(*) FROM pulse_model_profiles", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn blake3_matches_the_standard_empty_input_vector() {
    let t = Temp::new();
    t.write(&["Downloads", "empty.stl"], b"");
    let mut index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    index.scan(Some(&t.0.join("Downloads")), &[]).unwrap();
    let models = index.models().unwrap();
    assert_eq!(
        models[0].hash,
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    );
    assert!(models[0].profile.geometry.is_none());
    let report = index.scan(Some(&t.0.join("Downloads")), &[]).unwrap();
    assert_eq!((report.processed, report.cached), (0, 1));
}

#[test]
fn configured_folders_are_read_from_the_config_directory() {
    let t = Temp::new();
    let file = t.write(&["Library", "configured.stl"], &cube(10.0));
    let config = PulseModelsConfig {
        folders: vec![t.0.join("Library")],
    };
    fs::write(t.0.join(CONFIG_FILE), serde_json::to_vec(&config).unwrap()).unwrap();
    let report = ModelIndex::scan_configured_in(&t.0, Some(&t.0.join("Downloads"))).unwrap();
    assert_eq!(report.processed, 1);
    assert!(matches!(
        report.entries.as_slice(),
        [ModelEntry::Single { model }] if model.path == file
    ));
    assert!(t.0.join(DB_FILE).is_file());
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_not_followed() {
    let t = Temp::new();
    let outside = t.write(&["outside", "hidden.stl"], &cube(10.0));
    fs::create_dir_all(t.0.join("Downloads")).unwrap();
    std::os::unix::fs::symlink(&outside, t.0.join("Downloads").join("link.stl")).unwrap();
    std::os::unix::fs::symlink(t.0.join("outside"), t.0.join("Downloads").join("linked")).unwrap();
    let (files, errors) = model_drop::scan_folders(Some(&t.0.join("Downloads")), &[]);
    assert!(files.is_empty());
    assert!(errors.is_empty());
}

#[test]
fn threemf_metadata_plate_thumbnails_and_paint_are_persisted() {
    let t = Temp::new();
    let main = r#"<model unit="centimeter" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">
      <metadata name="Title">Robot &amp; stand</metadata>
      <metadata name="Designer">Designer A</metadata>
      <metadata name="Description"><![CDATA[Two <parts>]]></metadata>
      <metadata name="Application">OrcaSlicer-2.3</metadata>
      <metadata name="ProfileTitle">0.20 mm Standard</metadata>
      <resources><object id="2"><components>
        <component p:path="/3D/Objects/part.model" objectid="1" transform="2 0 0 0 1 0 0 0 1 0 0 0"/>
      </components></object></resources>
      <build><item objectid="2" transform="1 0 0 0 1 0 0 0 1 5 0 0"/></build>
    </model>"#;
    let part = format!(
        "<model><resources>{}</resources></model>",
        mesh_xml(1, [r#"paint_color="4""#, r#"paint_color="8""#])
    );
    let bytes = archive(&[
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Target="/3D/3dmodel.model" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#,
        ),
        ("3D/3dmodel.model", main.as_bytes()),
        ("3D/Objects/part.model", part.as_bytes()),
        ("Metadata/plate_2.png", PNG2),
        ("Metadata/plate_1.png", PNG),
        ("Metadata/plate_1_small.png", PNG),
    ]);
    t.write(&["Downloads", "robot.3mf"], &bytes);
    let db_path = t.0.join(DB_FILE);
    let mut index = ModelIndex::open(&db_path).unwrap();
    index.scan(Some(&t.0.join("Downloads")), &[]).unwrap();
    drop(index);
    let index = ModelIndex::open(&db_path).unwrap();
    let models = index.models().unwrap();
    let profile = &models[0].profile;
    assert_eq!(profile.error, None);
    let meta = profile.metadata.as_ref().unwrap();
    assert_eq!(meta.title.as_deref(), Some("Robot & stand"));
    assert_eq!(meta.designer.as_deref(), Some("Designer A"));
    assert_eq!(meta.description.as_deref(), Some("Two <parts>"));
    assert_eq!(meta.application.as_deref(), Some("OrcaSlicer-2.3"));
    assert_eq!(meta.profile_title.as_deref(), Some("0.20 mm Standard"));
    assert_eq!(meta.thumbnails.len(), 2);
    assert_eq!(meta.thumbnails[0].entry, "Metadata/plate_1.png");
    assert_eq!(meta.thumbnails[0].plate, Some(1));
    assert_eq!(meta.thumbnails[0].data, PNG);
    assert_eq!(meta.thumbnails[1].plate, Some(2));
    assert_eq!(meta.thumbnails[1].data, PNG2);
    assert!(meta.colors.painted);
    assert!(meta.colors.multicolor);
    assert_eq!(meta.colors.painted_triangles, 2);
    assert_eq!(meta.colors.filaments, vec![1, 2]);
    let bounds = &profile.geometry.as_ref().unwrap().bounds;
    assert_eq!(bounds.min, [50.0, 0.0, 0.0]);
    assert_eq!(bounds.max, [250.0, 100.0, 0.0]);
}

#[test]
fn threemf_reads_slicer_settings_and_distinguishes_single_colour() {
    let plain = model("", ["", ""]);
    let bytes = archive(&[
        ("3D/3dmodel.model", plain.as_bytes()),
        (
            "Metadata/project_settings.config",
            br#"{"ProfileTitle":"Bambu PLA Basic"}"#,
        ),
        (
            "_rels/.rels",
            br#"<Relationships><Relationship Target="/Auxiliaries/cover.png" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/></Relationships>"#,
        ),
        ("Auxiliaries/cover.png", PNG),
    ]);
    let profile = profile_3mf(&bytes).unwrap();
    assert_eq!(profile.profile_title.as_deref(), Some("Bambu PLA Basic"));
    assert_eq!(profile.title, None);
    assert_eq!(profile.thumbnails[0].entry, "Auxiliaries/cover.png");
    assert!(!profile.colors.painted);
    assert!(!profile.colors.multicolor);

    let single = model("", [r#"paint_color="8""#, r#"paint_color="8""#]);
    let profile = profile_3mf(&archive(&[("3D/3dmodel.model", single.as_bytes())])).unwrap();
    assert!(profile.colors.painted);
    assert!(!profile.colors.multicolor);
    assert_eq!(profile.colors.filaments, vec![2]);

    // One triangle split between filaments 1 and 2.
    let split = model("", [r#"paint_color="481""#, r#"paint_color="4""#]);
    let profile = profile_3mf(&archive(&[("3D/3dmodel.model", split.as_bytes())])).unwrap();
    assert!(profile.colors.multicolor);
    assert_eq!(profile.colors.painted_triangles, 2);

    let fixture = include_bytes!("../data/test_painted_3mf/bambu-studio.3mf");
    let profile = profile_3mf(fixture).unwrap();
    assert_eq!(
        profile.application.as_deref(),
        Some("BambuStudio-02.06.00.51")
    );
    assert!(profile.colors.painted);
    assert!(profile.colors.multicolor);
}

#[test]
fn threemf_rejects_archive_path_traversal_and_absolute_paths() {
    let t = Temp::new();
    let xml = model("", ["", ""]);
    for bad in [
        "../outside.png",
        "Metadata/../../outside.png",
        "..\\outside.png",
        "/outside.png",
        "C:/outside.png",
        "%2e%2e/outside.png",
    ] {
        let bytes = archive(&[("3D/3dmodel.model", xml.as_bytes()), (bad, PNG)]);
        let error = profile_3mf(&bytes).unwrap_err();
        assert!(error.contains("unsafe archive path"), "{bad}: {error}");

        t.write(&["Downloads", "bad.3mf"], &bytes);
        let mut index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
        index.scan(Some(&t.0.join("Downloads")), &[]).unwrap();
        let saved = index.models().unwrap();
        assert!(saved[0].profile.metadata.is_none(), "{bad}");
        assert!(saved[0].profile.geometry.is_none(), "{bad}");
        assert!(saved[0]
            .profile
            .error
            .as_deref()
            .unwrap()
            .contains("unsafe archive path"));
    }
    assert!(!t.0.join("outside.png").exists());
}

#[test]
fn threemf_rejects_unsafe_internal_references_and_symlinks() {
    let component = r#"<model xmlns:p="p"><resources><object id="1"><components>
      <component objectid="2" p:path="/../outside.model"/>
      </components></object></resources><build><item objectid="1"/></build></model>"#;
    let error = profile_3mf(&archive(&[("3D/3dmodel.model", component.as_bytes())])).unwrap_err();
    assert!(error.contains("unsafe archive path"), "{error}");

    let xml = model("", ["", ""]);
    let rels = br#"<Relationships><Relationship Target="../outside.png" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/></Relationships>"#;
    let error = profile_3mf(&archive(&[
        ("3D/3dmodel.model", xml.as_bytes()),
        ("_rels/.rels", rels),
    ]))
    .unwrap_err();
    assert!(error.contains("unsafe archive path"), "{error}");

    let settings = br#"<config><plate><metadata key="thumbnail_file" value="../../outside.png"/></plate></config>"#;
    let error = profile_3mf(&archive(&[
        ("3D/3dmodel.model", xml.as_bytes()),
        ("Metadata/model_settings.config", settings),
    ]))
    .unwrap_err();
    assert!(error.contains("unsafe archive path"), "{error}");

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("3D/3dmodel.model", options).unwrap();
    zip.write_all(xml.as_bytes()).unwrap();
    zip.add_symlink("Metadata/plate_1.png", "../outside.png", options)
        .unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    let error = profile_3mf(&bytes).unwrap_err();
    assert!(error.contains("symbolic link"), "{error}");
}

#[test]
fn geometry_reports_build_volume_fit_shells_and_flat_base() {
    let small = analyze(&cuboid([0.0; 3], [20.0, 10.0, 5.0])).unwrap();
    assert_eq!(small.bounds.extents, [20.0, 10.0, 5.0]);
    assert!(small.fits_small_resin);
    assert_eq!(small.shells, 1);
    assert_eq!(small.triangles, 12);
    assert!((small.volume_cm3 - 1.0).abs() < 1e-9);
    assert!((small.tris_per_cm3.unwrap() - 12.0).abs() < 1e-9);
    assert_eq!(small.detail, DetailClass::FunctionalFdm);
    assert!(small.flat_base);
    assert_eq!(small.base_area_mm2, 200.0);
    assert!(!small.has_overhangs);

    let rotated = analyze(&cuboid([0.0; 3], [60.0, 120.0, 150.0])).unwrap();
    assert!(rotated.fits_small_resin);
    let large = analyze(&cuboid([0.0; 3], [350.0, 350.0, 350.0])).unwrap();
    assert_eq!(large.bounds.extents, [350.0; 3]);
    assert!(!large.fits_small_resin);
    let too_large = analyze(&cuboid([0.0; 3], [350.1, 10.0, 10.0])).unwrap();
    assert!(!too_large.fits_small_resin);

    let mut two = cuboid([0.0; 3], [10.0; 3]);
    two.extend(cuboid([20.0, 0.0, 0.0], [10.0; 3]));
    let two = analyze(&two).unwrap();
    assert_eq!(two.shells, 2);
    assert!((two.volume_cm3 - 2.0).abs() < 1e-9);
}

#[test]
fn geometry_detects_overhangs_and_dense_miniatures() {
    let mut tris = cuboid([0.0; 3], [10.0; 3]);
    // A separate slab above the base has an unsupported underside.
    tris.extend(cuboid([0.0, 0.0, 20.0], [10.0, 10.0, 2.0]));
    let g = analyze(&tris).unwrap();
    assert!(g.flat_base);
    assert!(g.has_overhangs);
    assert_eq!(g.base_area_mm2, 100.0);
    assert_eq!(g.overhang_area_mm2, 100.0);

    // Subdivide every face of a 2 mm cube into 16 triangles.
    fn midpoint(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
        [0, 1, 2].map(|i| (a[i] + b[i]) / 2.0)
    }
    let mut dense = cuboid([0.0; 3], [2.0; 3]);
    for _ in 0..2 {
        dense = dense
            .into_iter()
            .flat_map(|[a, b, c]| {
                let (ab, bc, ca) = (midpoint(a, b), midpoint(b, c), midpoint(c, a));
                [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]
            })
            .collect();
    }
    let dense = analyze(&dense).unwrap();
    assert_eq!(dense.triangles, 192);
    assert_eq!(dense.shells, 1);
    assert!((dense.tris_per_cm3.unwrap() - 24_000.0).abs() < 1e-6);
    assert_eq!(dense.detail, DetailClass::ResinMiniature);

    let tetra = analyze(&[
        [[0.0, 0.0, 0.0], [0.0, 10.0, 10.0], [10.0, 0.0, 10.0]],
        [[0.0, 0.0, 0.0], [10.0, 0.0, 10.0], [10.0, 10.0, 10.0]],
    ])
    .unwrap();
    assert!(!tetra.flat_base);
    assert!(analyze(&[]).is_err());
    assert!(analyze(&[[[f64::NAN, 0.0, 0.0]; 3]]).is_err());
}

#[test]
fn background_scans_skip_unchanged_files_and_detect_rewrites() {
    let t = Temp::new();
    let downloads = t.0.join("Downloads");
    let file = t.write(&["Downloads", "part.stl"], &cube(10.0));
    // Let filesystem timestamps settle so the scan can record them.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let first = ModelIndex::scan_configured_in(&t.0, Some(&downloads)).unwrap();
    assert_eq!((first.processed, first.cached), (1, 0));

    let index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    let stamps: i64 = index
        .conn
        .query_row("SELECT count(*) FROM pulse_model_stamps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stamps, 1);
    // A sentinel hash reveals whether the next scan reads the file again.
    index
        .conn
        .execute_batch(
            "INSERT INTO pulse_model_profiles (hash, format, profile)
                 SELECT 'sentinel', format, profile FROM pulse_model_profiles;
             UPDATE pulse_model_files SET hash = 'sentinel';",
        )
        .unwrap();
    drop(index);

    let second = ModelIndex::scan_configured_in(&t.0, Some(&downloads)).unwrap();
    assert_eq!((second.processed, second.cached), (0, 1));
    let index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    assert_eq!(index.models().unwrap()[0].hash, "sentinel");
    drop(index);

    let original_time = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, cube(20.0)).unwrap();
    #[cfg(unix)]
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(original_time)
        .unwrap();
    #[cfg(not(unix))]
    let _ = original_time;

    let third = ModelIndex::scan_configured_in(&t.0, Some(&downloads)).unwrap();
    assert_eq!((third.processed, third.cached), (1, 0));
    let index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    let saved = index.models().unwrap();
    assert_eq!(
        saved[0].hash,
        blake3::hash(&cube(20.0)).to_hex().to_string()
    );
    assert_eq!(
        saved[0].profile.geometry.as_ref().unwrap().bounds.extents,
        [20.0, 20.0, 20.0]
    );

    // Profiles from an older version are extracted again.
    index
        .conn
        .execute("DELETE FROM pulse_model_version", [])
        .unwrap();
    drop(index);
    let upgraded = ModelIndex::scan_configured_in(&t.0, Some(&downloads)).unwrap();
    assert_eq!((upgraded.processed, upgraded.cached), (1, 0));

    fs::remove_file(&file).unwrap();
    let empty = ModelIndex::scan_configured_in(&t.0, Some(&downloads)).unwrap();
    assert!(empty.entries.is_empty());
    let index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    let stamps: i64 = index
        .conn
        .query_row("SELECT count(*) FROM pulse_model_stamps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stamps, 0);
}

#[test]
fn mesh_parsers_stop_at_the_triangle_limit() {
    let obj = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1 2 3 4\n";
    assert_eq!(
        model_drop::parse_obj_limited(obj, 2)
            .unwrap()
            .unwrap()
            .tris
            .len(),
        2
    );
    assert_eq!(
        model_drop::parse_obj_limited(obj, 1).unwrap_err(),
        "the model has too many triangles to profile"
    );
    let negative = "v 0 0 0\nv 1 0 0\nv 1 1 0\nf -3/1 invalid -2 -1\n";
    assert_eq!(
        model_drop::parse_obj(negative).unwrap().tris,
        vec![[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]]
    );

    let binary = cube(10.0);
    assert_eq!(
        model_drop::parse_stl_limited(&binary, 12)
            .unwrap()
            .unwrap()
            .tris
            .len(),
        12
    );
    assert_eq!(
        model_drop::parse_stl_limited(&binary, 11).unwrap_err(),
        "the model has too many triangles to profile"
    );
    let ascii = "solid t\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 0 1\nendsolid t\n";
    assert_eq!(
        model_drop::parse_stl_limited(ascii.as_bytes(), 2)
            .unwrap()
            .unwrap()
            .tris
            .len(),
        2
    );
    assert_eq!(
        model_drop::parse_stl_limited(ascii.as_bytes(), 1).unwrap_err(),
        "the model has too many triangles to profile"
    );
}

#[test]
fn threemf_resolves_unpainted_filaments_for_each_object() {
    let main = r#"<model xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">
      <resources>
        <object id="10"><components><component p:path="/3D/Objects/parts.model" objectid="1"/></components></object>
        <object id="20"><components><component p:path="/3D/Objects/parts.model" objectid="2"/></components></object>
      </resources>
      <build><item objectid="10"/><item objectid="20"/></build>
    </model>"#;
    let parts = format!(
        "<model><resources>{}{}</resources></model>",
        mesh_xml(1, [r#"paint_color="8""#, r#"paint_color="8""#]),
        mesh_xml(2, ["", ""])
    );
    let settings = |second: u16| {
        format!(
            r#"<config>
              <object id="10"><metadata key="extruder" value="1"/></object>
              <object id="20"><metadata key="extruder" value="{second}"/></object>
            </config>"#
        )
    };
    let parse = |settings: &str| {
        profile_3mf(&archive(&[
            ("3D/3dmodel.model", main.as_bytes()),
            ("3D/Objects/parts.model", parts.as_bytes()),
            ("Metadata/model_settings.config", settings.as_bytes()),
        ]))
        .unwrap()
        .colors
    };

    let same = parse(&settings(2));
    assert_eq!(same.filaments, vec![2]);
    assert!(same.painted);
    assert!(!same.multicolor);
    assert_eq!(same.painted_triangles, 2);

    let different = parse(&settings(3));
    assert_eq!(different.filaments, vec![2, 3]);
    assert!(different.multicolor);

    let overridden = parse(
        r#"<config>
          <object id="10"><metadata key="extruder" value="1"/></object>
          <object id="20"><metadata key="extruder" value="3"/>
            <part id="2"><metadata key="extruder" value="2"/></part>
          </object>
        </config>"#,
    );
    assert_eq!(overridden.filaments, vec![2]);
    assert!(!overridden.multicolor);
}

#[test]
fn visual_tags_persist_by_content_hash_for_stl_obj_and_glb() {
    use crate::pulse_models::visual::*;
    use std::collections::HashSet;

    let t = Temp::new();
    let db_path = t.0.join(DB_FILE);
    let downloads = t.0.join("Downloads");
    let glb = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "Z2xURgIAAAC4AgAA9AEAAEpTT057ImFzc2V0Ijp7InZlcnNpb24iOiIyLjAifSwic2NlbmUiOjAsInNjZW5lcyI6W3sibm9kZXMiOlswXX1dLCJub2RlcyI6W3sibWVzaCI6MH1dLCJtZXNoZXMiOlt7InByaW1pdGl2ZXMiOlt7ImF0dHJpYnV0ZXMiOnsiUE9TSVRJT04iOjB9LCJpbmRpY2VzIjoxfV19XSwiYnVmZmVycyI6W3siYnl0ZUxlbmd0aCI6MTY4fV0sImJ1ZmZlclZpZXdzIjpbeyJidWZmZXIiOjAsImJ5dGVPZmZzZXQiOjAsImJ5dGVMZW5ndGgiOjk2LCJ0YXJnZXQiOjM0OTYyfSx7ImJ1ZmZlciI6MCwiYnl0ZU9mZnNldCI6OTYsImJ5dGVMZW5ndGgiOjcyLCJ0YXJnZXQiOjM0OTYzfV0sImFjY2Vzc29ycyI6W3siYnVmZmVyVmlldyI6MCwiY29tcG9uZW50VHlwZSI6NTEyNiwiY291bnQiOjgsInR5cGUiOiJWRUMzIiwibWluIjpbMCwwLDBdLCJtYXgiOlswLjAyLDAuMDMsMC4wMV19LHsiYnVmZmVyVmlldyI6MSwiY29tcG9uZW50VHlwZSI6NTEyMywiY291bnQiOjM2LCJ0eXBlIjoiU0NBTEFSIn1dfSAgIKgAAABCSU4AAAAAAAAAAAAAAAAAAAAAAAAAAAAK1yM8AAAAAI/C9TwAAAAAAAAAAI/C9TwK1yM8CtejPAAAAAAAAAAACtejPAAAAAAK1yM8CtejPI/C9TwAAAAACtejPI/C9TwK1yM8AAABAAMAAAADAAIABAAGAAcABAAHAAUAAAAEAAUAAAAFAAEAAgADAAcAAgAHAAYAAAACAAYAAAAGAAQAAQAFAAcAAQAHAAMA",
    ).unwrap();
    let a = t.write(&["Downloads", "part1.stl"], &cube(10.0));
    t.write(
        &["Downloads", "part2.obj"],
        b"v 0 0 0\nv 20 0 0\nv 20 10 0\nv 0 10 5\nf 1 2 3\nf 1 3 4\n",
    );
    t.write(&["Downloads", "part3.glb"], &glb);
    let sheet = decode_png("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGM4saABiBggFAA2jgehQDT1/wAAAABJRU5ErkJggg==").unwrap();
    let mut index = ModelIndex::open(&db_path).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    let models = index.models().unwrap();
    assert_eq!(
        models.iter().map(|m| m.format.as_str()).collect::<Vec<_>>(),
        vec!["stl", "obj", "glb"]
    );

    let skip = HashSet::new();
    for format in ["stl", "obj", "glb"] {
        let job = index.next_visual(&skip, false).unwrap().unwrap();
        assert_eq!(job.kind, PendingKind::Render);
        assert_eq!(job.model.format, format);
        let geometry = RenderGeometry {
            size: [0.02, 0.01, 0.03],
            triangles: 12,
            meshes: 1,
        };
        index
            .save_render(&job.model, &sheet, &sheet, Some(&geometry))
            .unwrap();
    }
    assert!(index.next_visual(&skip, false).unwrap().is_none());

    let first = &models[0];
    assert_eq!(index.tag_visual(first, &mut |_, _| Ok(None)).unwrap(), None);
    assert!(index
        .tag_visual(first, &mut |_, _| VisualTags::parse("not json").map(Some))
        .is_err());
    assert_eq!(index.visual(&first.hash).unwrap().tags, None);
    assert_eq!(
        index.visual(&first.hash).unwrap().contact_sheet,
        Some(sheet.clone())
    );

    let reply = r#"```json
{"subject":"mounting bracket","style":"minimalist","purpose":"functional","print_technology":"fdm","tags":["bracket","Bracket","mount"]}
```"#;
    let mut calls = 0;
    for _ in 0..3 {
        let job = index.next_visual(&skip, true).unwrap().unwrap();
        assert_eq!(job.kind, PendingKind::Tag);
        let tags = index
            .tag_visual(&job.model, &mut |image, prompt| {
                calls += 1;
                assert_eq!(image, sheet.as_slice());
                assert!(prompt.contains("\"folder\":\"Downloads\""));
                assert!(prompt.contains("\"triangles\""));
                assert!(!prompt.contains(t.0.to_str().unwrap()));
                VisualTags::parse(reply).map(Some)
            })
            .unwrap()
            .unwrap();
        assert_eq!(tags.subject, "mounting bracket");
        assert_eq!(tags.purpose, Purpose::Functional);
        assert_eq!(tags.print_technology, PrintTechnology::Fdm);
        assert_eq!(tags.tags, vec!["bracket", "mount"]);
    }
    assert_eq!(calls, 3);
    drop(index);

    // Renaming and restoring identical content reuses the permanent cache.
    fs::rename(&a, downloads.join("renamed.stl")).unwrap();
    let mut index = ModelIndex::open(&db_path).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    assert!(index.next_visual(&skip, true).unwrap().is_none());
    fs::remove_file(downloads.join("renamed.stl")).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    fs::write(&a, cube(10.0)).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    let restored = index.indexed_path(&a).unwrap().unwrap();
    let cached = index
        .tag_visual(&restored, &mut |_, _| {
            panic!("unchanged model was tagged again")
        })
        .unwrap()
        .unwrap();
    assert_eq!(cached.subject, "mounting bracket");

    // Changed content gets a new hash and needs a new render and new tags.
    fs::write(&a, cube(12.0)).unwrap();
    assert!(index.model_bytes(&restored).is_err());
    index.scan(Some(&downloads), &[]).unwrap();
    let changed = index.next_visual(&skip, true).unwrap().unwrap();
    assert_eq!(changed.kind, PendingKind::Render);
    assert_ne!(changed.model.hash, restored.hash);
    assert_eq!(index.visual(&changed.model.hash).unwrap().tags, None);
    assert_eq!(index.visual_tags().unwrap().len(), 3);
}

#[test]
fn rich_3mf_metadata_skips_visual_tagging_and_invalid_replies_are_rejected() {
    use crate::pulse_models::visual::*;
    let t = Temp::new();
    let rich = model(
        r#"<metadata name="Title">Desk organizer</metadata>"#,
        ["", ""],
    );
    let plain = model("", ["", ""]);
    t.write(
        &["Downloads", "rich.3mf"],
        &archive(&[("3D/3dmodel.model", rich.as_bytes())]),
    );
    t.write(
        &["Downloads", "plain.3mf"],
        &archive(&[("3D/3dmodel.model", plain.as_bytes())]),
    );
    let mut index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    index.scan(Some(&t.0.join("Downloads")), &[]).unwrap();
    for m in index.models().unwrap() {
        let expected = m.path.file_name().unwrap() == "plain.3mf";
        assert_eq!(needs_tags(&m), expected);
        if !expected {
            assert_eq!(
                index
                    .tag_visual(&m, &mut |_, _| panic!(
                        "rich metadata needs no vision model"
                    ))
                    .unwrap(),
                None
            );
        }
    }
    for bad in [
        "",
        "{}",
        r#"{"subject":"","style":"modern","purpose":"functional","print_technology":"fdm","tags":[]}"#,
        r#"{"subject":"cup","style":"modern","purpose":"unknown","print_technology":"fdm","tags":[]}"#,
    ] {
        assert!(VisualTags::parse(bad).is_err(), "{bad}");
    }
    assert!(decode_png("data:image/png;base64,AAAA").is_err());
    assert!(decode_png("data:image/svg+xml;base64,AAAA").is_err());
}

#[test]
fn the_index_is_wal_with_a_five_second_wait() {
    let t = Temp::new();
    let index = ModelIndex::open(&t.0.join(DB_FILE)).unwrap();
    let mode: String = index
        .conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let wait: i64 = index
        .conn
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert_eq!((mode.as_str(), wait), ("wal", 5000));
}

/// Several windows can scan the same new index at once.
#[test]
fn scans_that_race_on_one_index_all_succeed() {
    let t = Temp::new();
    for n in 1..=4 {
        t.write(&["Downloads", &format!("c{n}.stl")], &cube(f64::from(n)));
    }
    let (db, downloads) = (t.0.join(DB_FILE), t.0.join("Downloads"));
    let start = std::sync::Barrier::new(6);
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                start.wait();
                for _ in 0..5 {
                    let mut index = ModelIndex::open(&db).unwrap();
                    let report = index.scan(Some(&downloads), &[]).unwrap();
                    assert_eq!(report.errors, Vec::<String>::new());
                }
            });
        }
    });
    assert_eq!(ModelIndex::open(&db).unwrap().models().unwrap().len(), 4);
}
