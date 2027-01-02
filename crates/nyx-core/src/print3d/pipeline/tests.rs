use super::*;
use crate::print3d::plate::Scratch;
use crate::print3d::profiles::{ProfileRegistry, Purpose, Tuning};
use serde_json::json;

const K2: &str = "Creality K2 Plus 0.4 nozzle";

/// A box as an ASCII STL, one corner at the origin.
fn cuboid(size: [f64; 3]) -> String {
    let [x, y, z] = size;
    let v = [
        [0.0, 0.0, 0.0],
        [x, 0.0, 0.0],
        [0.0, y, 0.0],
        [x, y, 0.0],
        [0.0, 0.0, z],
        [x, 0.0, z],
        [0.0, y, z],
        [x, y, z],
    ];
    let mut out = String::from("solid box\n");
    for t in [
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
    ] {
        out.push_str("facet normal 0 0 0\nouter loop\n");
        for n in t {
            let [a, b, c] = v[n];
            out.push_str(&format!("vertex {a} {b} {c}\n"));
        }
        out.push_str("endloop\nendfacet\n");
    }
    out + "endsolid box\n"
}

fn profiles(machine: &str, filaments: usize) -> ResolvedProfiles {
    starting(&ProfileRegistry::bundled().unwrap(), machine, filaments)
}

fn starting(catalog: &ProfileRegistry, machine: &str, filaments: usize) -> ResolvedProfiles {
    let (process, filament) = catalog.starting_presets(machine);
    // Some printers name starting presets the catalog doesn't have.
    let process = process.or_else(|| {
        let mut fits = catalog.compatible_processes(machine);
        fits.find(|name| name.starts_with("0.20mm"))
    });
    let filament = filament.or_else(|| {
        let mut fits = catalog.compatible_filaments(machine);
        fits.find(|name| name.contains("PLA"))
    });
    catalog
        .resolve(machine, process, &vec![filament.unwrap(); filaments])
        .unwrap()
}

const HYPER: &str = "Hyper PLA @K2 Plus-all";
const GENERIC: &str = "Generic PLA @K2 Plus-all";

/// A folder with box STLs in it, and a job for them on a K2 Plus.
struct Bench {
    scratch: Scratch,
    profiles: ResolvedProfiles,
    models: Vec<JobModel>,
}

impl Bench {
    fn new(filaments: &[&str], boxes: &[[f64; 3]]) -> Self {
        let catalog = ProfileRegistry::bundled().unwrap();
        let (process, _) = catalog.starting_presets(K2);
        let mut bench = Self {
            scratch: Scratch::new().unwrap(),
            profiles: catalog.resolve(K2, process, filaments).unwrap(),
            models: Vec::new(),
        };
        for (n, size) in boxes.iter().enumerate() {
            bench.add(&format!("box {n}.stl"), cuboid(*size).as_bytes());
        }
        bench
    }

    fn add(&mut self, name: &str, bytes: &[u8]) {
        let path = self.scratch.0.join(name);
        fs::write(&path, bytes).unwrap();
        self.models.push(JobModel {
            path,
            filament: None,
            transform: None,
        });
    }

    fn job(&self) -> SliceJob<'_> {
        SliceJob {
            models: self.models.clone(),
            profiles: &self.profiles,
            plate: 0,
            arrange: None,
            orient: false,
            timeout: Duration::from_secs(20),
        }
    }

    /// The command line for `id`, with the job's folder written as `DIR`.
    fn args(&self, id: EngineId, job: &SliceJob<'_>) -> Vec<String> {
        let dir = self.scratch.0.join("job");
        fs::create_dir_all(&dir).unwrap();
        let plan = adapter(id).plan(job, Path::new("engine"), &dir).unwrap();
        let dir = dir.to_str().unwrap();
        let models = self.scratch.0.to_str().unwrap();
        plan.args
            .iter()
            .map(|a| {
                a.to_str()
                    .unwrap()
                    .replace(dir, "DIR")
                    .replace(models, "MODELS")
                    // The same on Windows.
                    .replace('\\', "/")
            })
            .collect()
    }

    fn refusal(&self, id: EngineId, job: &SliceJob<'_>) -> String {
        let dir = self.scratch.0.join("refused");
        fs::create_dir_all(&dir).unwrap();
        let plan = adapter(id).plan(job, Path::new("engine"), &dir);
        plan.unwrap_err().from_engine(engine(id).name)
    }
}

fn entry(package: &[u8], name: &str) -> Option<String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    let mut text = String::new();
    let mut file = archive.by_name(name).ok()?;
    file.read_to_string(&mut text).unwrap();
    Some(text)
}

const CORE: &str = "http://schemas.microsoft.com/3dmanufacturing/core/2015/02";
const RELS: &str = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#;

/// A saved project: boxes of 10 mm at `places`, painted with `paint`.
fn saved_project(places: &[[f64; 2]], paint: &str, parts: Option<&str>) -> Vec<u8> {
    use std::io::Write;
    let stl = cuboid([10.0; 3]);
    let points: Vec<&str> = stl
        .lines()
        .filter_map(|l| l.strip_prefix("vertex "))
        .collect();
    let vertices: String = points
        .iter()
        .map(|p| {
            let [x, y, z] = p.split(' ').collect::<Vec<_>>()[..] else {
                unreachable!()
            };
            format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#)
        })
        .collect();
    let triangles: String = (0..points.len() / 3)
        .map(|n| {
            let paint = if n == 0 { paint } else { "" };
            let n = n * 3;
            format!(
                r#"<triangle v1="{n}" v2="{}" v3="{}"{paint}/>"#,
                n + 1,
                n + 2
            )
        })
        .collect();
    let (mut objects, mut items) = (String::new(), String::new());
    for (n, [x, y]) in places.iter().enumerate() {
        let id = n + 1;
        objects += &format!(
            r#"<object id="{id}" type="model"><mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh></object>"#
        );
        items += &format!(
            r#"<item objectid="{id}" transform="1 0 0 0 1 0 0 0 1 {x} {y} 0" printable="1"/>"#
        );
    }
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><model unit="millimeter" xmlns="{CORE}"><metadata name="Application">SomeSlicer-1.2</metadata><metadata name="Title">Keep me</metadata><resources>{objects}</resources><build>{items}</build></model>"#
    );
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut files = vec![
        ("[Content_Types].xml", "<Types></Types>"),
        ("_rels/.rels", RELS),
        ("3D/3dmodel.model", &model),
        ("Metadata/plate_1.gcode", "G1 X0 ; an old slice"),
        ("Metadata/slice_info.config", "<config/>"),
        (
            "Metadata/project_settings.config",
            r##"{"filament_colour":["#112233","#445566"],"layer_height":"0.5","wipe_tower_x":["12"]}"##,
        ),
    ];
    files.extend(parts.map(|p| ("Metadata/model_settings.config", p)));
    for (name, text) in files {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// `package` with `name` holding `text`.
fn repack(package: &[u8], name: &str, text: &str) -> Vec<u8> {
    use std::io::Write;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package)).unwrap();
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let file = archive.by_index_raw(index).unwrap();
        if file.name().unwrap() != name {
            out.raw_copy_file(file).unwrap();
        }
    }
    out.start_file(name, zip::write::SimpleFileOptions::default())
        .unwrap();
    out.write_all(text.as_bytes()).unwrap();
    out.finish().unwrap().into_inner()
}

/// `model_settings.config` with one object on each plate, printed with
/// filaments 1, 2 and so on.
fn plates_of_one(count: usize) -> String {
    let mut out = String::from("<config>");
    for id in 1..=count {
        out += &format!(
            r#"<object id="{id}"><metadata key="name" value="part {id}"/><metadata key="extruder" value="{id}"/></object>"#
        );
    }
    for id in 1..=count {
        out += &format!(
            r#"<plate><metadata key="plater_id" value="{id}"/><metadata key="plater_name" value=""/><metadata key="locked" value="false"/><model_instance><metadata key="object_id" value="{id}"/><metadata key="instance_id" value="0"/></model_instance></plate>"#
        );
    }
    out + "</config>"
}

#[test]
fn loose_models_become_a_plate_with_a_filament_for_each() {
    let mut bench = Bench::new(&[HYPER, GENERIC], &[[20.0; 3], [30.0, 10.0, 5.0]]);
    bench.models[1].filament = Some(2);
    let project = job::project(&bench.job(), "Creality_Print V7.0.0.0").unwrap();
    let model = entry(&project.package, "3D/3dmodel.model").unwrap();
    assert!(model.contains(r#"<metadata name="Application">Creality_Print V7.0.0.0</metadata>"#));
    // One solid each: eight shared corners, not three for every triangle.
    assert_eq!(model.matches("<vertex ").count(), 16);
    // Together 56 mm wide with the 6 mm between them, in the middle of 350.
    assert!(model.contains(r#"<item objectid="1" transform="1 0 0 0 1 0 0 0 1 147 165 0"/>"#));
    assert!(model.contains(r#"<item objectid="2" transform="1 0 0 0 1 0 0 0 1 173 165 0"/>"#));

    let parts = entry(&project.package, "Metadata/model_settings.config").unwrap();
    let parts: String = parts.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(parts.contains(
        r#"<object id="1"> <metadata key="name" value="box 0"/> <metadata key="extruder" value="1"/> </object>"#
    ));
    assert!(parts.contains(
        r#"<object id="2"> <metadata key="name" value="box 1"/> <metadata key="extruder" value="2"/> </object>"#
    ));
    assert_eq!(parts.matches("<model_instance>").count(), 2);

    let settings = entry(&project.package, "Metadata/project_settings.config").unwrap();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
    for (key, value) in [
        ("printer_settings_id", serde_json::json!(K2)),
        ("filament_settings_id", serde_json::json!([HYPER, GENERIC])),
        ("filament_density", serde_json::json!(["1.24", "1.25"])),
        ("filament_colour", serde_json::json!(["#F2754E", "#2F80ED"])),
        (
            "flush_volumes_matrix",
            serde_json::json!(["0", "280", "280", "0"]),
        ),
        ("layer_height", serde_json::json!("0.2")),
        // Beside the models, which end at 203.
        ("wipe_tower_x", serde_json::json!(["212.000"])),
    ] {
        assert_eq!(settings[key], value, "{key}");
    }
    for preset_only in ["name", "inherits", "renamed_from", "compatible_printers"] {
        assert_eq!(settings.get(preset_only), None, "{preset_only}");
    }
}

#[test]
fn a_layout_made_on_the_plate_is_sliced_where_it_stands() {
    let mut bench = Bench::new(&[HYPER, GENERIC], &[[20.0, 10.0, 5.0], [10.0; 3]]);
    // Twice as big, turned a quarter, and moved to (100, 40).
    bench.models[0].transform = Some([0., 2., 0., -2., 0., 0., 0., 0., 2., 100., 40., 0.]);
    bench.models[1].transform = Some([1., 0., 0., 0., 1., 0., 0., 0., 1., 200., 60., 0.]);
    bench.models[1].filament = Some(2);
    let project = job::project(&bench.job(), "Creality_Print V7.0.0.0").unwrap();
    let bounds = crate::print3d::read_3mf_bytes(&project.package)
        .unwrap()
        .bounds_mm
        .unwrap();
    assert_eq!((bounds.min, bounds.max), ([80., 40., 0.], [210., 80., 10.]));
    let parts = entry(&project.package, "Metadata/model_settings.config").unwrap();
    assert!(parts.contains(r#"<metadata key="extruder" value="2"/>"#));
    let shapes = job::shapes(&bench.job()).unwrap();
    assert_eq!(
        job::bounds(&shapes[..1]),
        Some(([80., 40., 0.], [100., 80., 10.]))
    );

    bench.models[1].filament = None;
    let args = bench.args(EngineId::OrcaSlicer, &bench.job());
    assert!(args.contains(&"--arrange=0".to_string()), "{args:?}");
    assert_eq!(args.last().map(String::as_str), Some("DIR/job.3mf"));

    bench.models[1].transform = Some([1., 0., 0., 0., 1., 0., 0., 0., 1., 345., 60., 0.]);
    assert_eq!(
        bench.refusal(EngineId::CrealityPrint, &bench.job()),
        "invalid slice request: a model is outside the build volume. Move it back onto the plate or arrange the models"
    );
}

#[test]
fn a_moved_project_keeps_its_paint() {
    let mut bench = Bench::new(&[HYPER, GENERIC], &[]);
    let parts = plates_of_one(1);
    let saved = saved_project(&[[40.0, 50.0]], r#" paint_color="8""#, Some(&parts));
    bench.add("saved.3mf", &saved);
    bench.models[0].transform = Some([1., 0., 0., 0., 1., 0., 0., 0., 1., 10., 20., 0.]);
    let project = job::project(&bench.job(), "Creality_Print V7.0.0.0").unwrap();
    let model = entry(&project.package, "3D/3dmodel.model").unwrap();
    assert!(model.contains(r#"paint_color="8""#));
    assert!(model.contains(r#"transform="1 0 0 0 1 0 0 0 1 50 70 0""#));

    let mut plates = Bench::new(&[HYPER, GENERIC], &[]);
    let two = saved_project(&[[40.0, 50.0], [460.0, 50.0]], "", Some(&plates_of_one(2)));
    plates.add("plates.3mf", &two);
    plates.models[0].transform = Some([1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.]);
    assert_eq!(
        plates.refusal(EngineId::CrealityPrint, &plates.job()),
        "invalid slice request: this file has 2 plates of its own. Reset its place on the plate to keep them"
    );
}

#[test]
fn a_saved_project_keeps_its_paint_and_places_and_loses_its_old_slice() {
    let mut bench = Bench::new(&[HYPER, GENERIC], &[]);
    let parts = plates_of_one(1);
    let saved = saved_project(&[[40.0, 50.0]], r#" paint_color="8""#, Some(&parts));
    bench.add("saved.3mf", &saved);
    let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
    assert_eq!(project.colors, ["#112233", "#445566"]);
    let model = entry(&project.package, "3D/3dmodel.model").unwrap();
    assert!(model.contains(r#"paint_color="8""#));
    assert!(model.contains(r#"transform="1 0 0 0 1 0 0 0 1 40 50 0""#));
    assert!(model.contains("Keep me") && !model.contains("SomeSlicer"));
    assert_eq!(model.matches("name=\"Application\"").count(), 1);
    assert_eq!(entry(&project.package, "Metadata/plate_1.gcode"), None);
    assert_eq!(entry(&project.package, "Metadata/slice_info.config"), None);
    let kept = entry(&project.package, "Metadata/model_settings.config");
    assert_eq!(kept.as_deref(), Some(parts.as_str()));
    let settings = entry(&project.package, "Metadata/project_settings.config").unwrap();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
    // The chosen presets win over the ones the file was saved with.
    assert_eq!(settings["layer_height"], "0.2");
}

#[test]
fn turning_a_setting_off_takes_what_the_project_saved_of_it() {
    const HEIGHTS: &str = "Metadata/layer_heights_profile.txt";
    const CHANGES: &str = "Metadata/custom_gcode_per_layer.xml";
    let foreign = saved_project(&[[40.0, 50.0]], "", None);
    let foreign = repack(&foreign, HEIGHTS, "object_id=1|0;0.2;10;0.1");
    let foreign = repack(&foreign, CHANGES, "<custom_gcodes_per_layer/>");
    let native_model = entry(&foreign, "3D/3dmodel.model")
        .unwrap()
        .replace("SomeSlicer-1.2", "OrcaSlicer-2.5.4");
    let saved = repack(&foreign, "3D/3dmodel.model", &native_model);
    let kept = |bytes: &[u8], settings: serde_json::Value| {
        let mut bench = Bench::new(&[HYPER], &[]);
        bench.add("saved.3MF", bytes);
        let settings = serde_json::from_value(settings).unwrap();
        bench.profiles.override_settings(&settings).unwrap();
        let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
        let args = bench.args(EngineId::OrcaSlicer, &bench.job());
        (
            entry(&project.package, HEIGHTS).is_some(),
            entry(&project.package, CHANGES).is_some(),
            args.last().unwrap().clone(),
        )
    };
    let model = "MODELS/saved.3MF".to_string();
    let job = "DIR/job.3mf".to_string();
    assert_eq!(kept(&saved, json!({})), (true, true, model));
    assert_eq!(kept(&foreign, json!({})), (true, true, job.clone()));
    let even = kept(&saved, json!({"adaptiveLayers": false}));
    assert_eq!(even, (false, true, job.clone()));
    let plain = kept(&saved, json!({"colorChanges": []}));
    assert_eq!(plain, (true, false, job));
}

#[test]
fn models_that_stand_off_the_bed_move_onto_it_together() {
    let mut bench = Bench::new(&[HYPER], &[]);
    bench.add(
        "far.3mf",
        &saved_project(&[[-30.0, 0.0], [0.0, 0.0]], "", None),
    );
    let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
    let model = entry(&project.package, "3D/3dmodel.model").unwrap();
    // 40 mm across, centered at 175, and still 30 mm apart.
    assert!(
        model.contains(r#"transform="1 0 0 0 1 0 0 0 1 155 170 0""#),
        "{model}"
    );
    assert!(model.contains(r#"transform="1 0 0 0 1 0 0 0 1 185 170 0""#));
    let parts = entry(&project.package, "Metadata/model_settings.config").unwrap();
    assert_eq!(parts.matches("<object id=").count(), 2);
}

#[test]
fn only_what_a_project_prints_counts() {
    // Three boxes: one on the plate, one switched off, one parked beside it.
    let places = [[40.0, 50.0], [80.0, 50.0], [500.0, 50.0]];
    let with = |bytes: &[u8], from: &str, to: &str| {
        let model = entry(bytes, "3D/3dmodel.model").unwrap();
        assert_eq!(model.matches(from).count(), 1);
        repack(bytes, "3D/3dmodel.model", &model.replace(from, to))
    };
    let one_plate = plates_of_one(1);
    let project = with(
        &saved_project(&places, "", Some(&one_plate)),
        r#"80 50 0" printable="1""#,
        r#"80 50 0" printable="0""#,
    );
    let mut bench = Bench::new(&[HYPER], &[]);
    bench.add("spares.3mf", &project);
    let made = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
    let model = entry(&made.package, "3D/3dmodel.model").unwrap();
    // The part keeps the place it was saved in.
    for place in ["40 50 0\"", "80 50 0\"", "500 50 0\""] {
        assert!(model.contains(place), "{place} is not in {model}");
    }
    let shapes = job::shapes(&bench.job()).unwrap();
    assert_eq!(shapes.len(), 1);
    assert_eq!(
        job::bounds(&shapes),
        Some(([40.0, 50.0, 0.0], [50.0, 60.0, 10.0]))
    );
    // With nothing listed, only the switch counts.
    let mut bench = Bench::new(&[HYPER], &[]);
    let project = with(
        &saved_project(&places[..2], "", None),
        r#"40 50 0" printable="1""#,
        r#"40 50 0" printable="0""#,
    );
    bench.add("off.3mf", &project);
    assert_eq!(
        job::bounds(&job::shapes(&bench.job()).unwrap()),
        Some(([80.0, 50.0, 0.0], [90.0, 60.0, 10.0]))
    );
}

#[test]
fn a_prusaslicer_project_with_more_than_shapes_is_refused() {
    let refused = "invalid slice request: this PrusaSlicer project has painted colors, modifiers or a second filament, which only PrusaSlicer reads. Export its parts as STL files and pick a filament for each";
    let parts = |extruder: u8, kind: &str| {
        format!(
            r#"<config><object id="1"><metadata type="object" key="extruder" value="{extruder}"/><volume firstid="0" lastid="11"><metadata type="volume" key="volume_type" value="{kind}"/></volume></object></config>"#
        )
    };
    let project = |paint: &str, parts: &str| {
        let bytes = saved_project(&[[40.0, 50.0]], paint, None);
        repack(&bytes, "Metadata/Slic3r_PE_model.config", parts)
    };
    let slicable = |bytes: &[u8]| {
        let mut bench = Bench::new(&[HYPER], &[]);
        bench.add("prusa.3mf", bytes);
        [EngineId::CrealityPrint, EngineId::PrusaSlicer].map(|id| {
            let dir = bench.scratch.0.join("prusa");
            fs::create_dir_all(&dir).unwrap();
            adapter(id)
                .plan(&bench.job(), Path::new("engine"), &dir)
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    };
    let plain = parts(1, "ModelPart");
    assert_eq!(slicable(&project("", &plain)), [Ok(()), Ok(())]);
    let paint = r#" slic3rpe:mmu_segmentation="8""#;
    for (paint, parts) in [
        ("", parts(2, "ModelPart")),
        ("", parts(1, "SupportBlocker")),
        (paint, plain),
    ] {
        let no = Err(refused.to_string());
        assert_eq!(slicable(&project(paint, &parts)), [no.clone(), no]);
    }
}

/// Every printer heats its bed and nozzle before it prints, also the one whose
/// own G-code leaves the bed to the slicer.
#[test]
fn every_printer_heats_up_before_it_prints() {
    let catalog = ProfileRegistry::bundled().unwrap();
    let part = gcode::Part {
        min: [0.0; 3],
        max: [20.0; 3],
        now_ms: 0,
    };
    let mut added = Vec::new();
    for machine in catalog.machines() {
        let (Some(process), Some(filament)) = (
            catalog.compatible_processes(machine).next(),
            catalog.compatible_filaments(machine).next(),
        ) else {
            continue;
        };
        let profiles = catalog
            .resolve(machine, Some(process), &[filament])
            .unwrap();
        let settings = settings::Settings::new(&profiles).unwrap();
        let own = settings.text("machine_start_gcode").unwrap();
        let own = gcode::render(&own, &gcode::Names::new(&settings, &part)).unwrap();
        let start = settings.heated(&own);
        for ways in [["M190 S", "BED_TEMP="], ["M109 S", "EXTRUDER_TEMP="]] {
            let hot = start.lines().any(|line| {
                let mut after = ways.iter().filter_map(|way| line.split_once(way));
                after.any(|(_, n)| n.starts_with(|c: char| ('1'..='9').contains(&c)))
            });
            assert!(hot, "{machine} has no {ways:?} in\n{start}");
        }
        if start != own {
            added.push((machine.to_string(), start.lines().next().map(String::from)));
        }
    }
    assert_eq!(
        added,
        [(
            "Creality Sermoon D3 Pro 0.4 nozzle".to_string(),
            Some("M190 S100".to_string())
        )]
    );
}

#[test]
fn many_models_fill_rows_without_touching() {
    let bench = Bench::new(&[HYPER], &[[100.0, 60.0, 10.0]; 9]);
    let shapes = job::shapes(&bench.job()).unwrap();
    let boxes: Vec<_> = shapes
        .iter()
        .map(|s| job::bounds(std::slice::from_ref(s)).unwrap())
        .collect();
    for (n, (min, max)) in boxes.iter().enumerate() {
        assert!(min[0] >= 0.0 && min[1] >= 0.0 && max[0] <= 350.0 && max[1] <= 350.0);
        assert_eq!(min[2], 0.0);
        for (other_min, other_max) in &boxes[n + 1..] {
            let apart = |i: usize| min[i] >= other_max[i] + 5.9 || other_min[i] >= max[i] + 5.9;
            assert!(apart(0) || apart(1), "{min:?} {other_min:?}");
        }
    }
    let crowded = Bench::new(&[HYPER], &[[170.0, 170.0, 10.0]; 5]);
    assert_eq!(
        crowded.refusal(EngineId::CrealityPrint, &crowded.job()),
        "invalid slice request: the models don't fit on one plate. Slice fewer at a time"
    );
    let tall = Bench::new(&[HYPER], &[[10.0, 10.0, 400.0]]);
    assert_eq!(
        tall.refusal(EngineId::CrealityPrint, &tall.job()),
        "invalid slice request: a model is 10.0 x 10.0 x 400.0 mm and this printer holds 350 x 350 x 350 mm"
    );
}

#[test]
fn a_job_an_engine_would_get_wrong_is_refused_with_what_to_do() {
    let mut two = Bench::new(&[HYPER, GENERIC], &[[20.0; 3]]);
    assert_eq!(
        two.refusal(EngineId::PrusaSlicer, &two.job()),
        "invalid slice request: PrusaSlicer prints with one filament from Print Lab, and this job has 2. Choose Creality Print, Bambu Studio or OrcaSlicer in Settings"
    );
    let job = SliceJob {
        orient: true,
        ..two.job()
    };
    assert_eq!(
        two.refusal(EngineId::CrealityPrint, &job),
        "invalid slice request: Creality Print requires an explicit placement. Apply Auto-Orient in Print Lab first"
    );
    let painted = saved_project(&[[40.0, 50.0]], r#" paint_color="8""#, None);
    two.add("painted.3mf", &painted);
    assert_eq!(
        two.refusal(EngineId::CrealityPrint, &two.job()),
        "invalid slice request: a painted or multicolor 3MF has to be sliced alone, with Creality Print, Bambu Studio or OrcaSlicer"
    );
    let mut one = Bench::new(&[HYPER], &[]);
    one.add("painted.3mf", &painted);
    assert_eq!(
        one.refusal(EngineId::CrealityPrint, &one.job()),
        "invalid slice request: this 3MF uses filament 2, and the job has 1. Add the missing filaments, in the file's order"
    );
    let mut helper = Bench::new(&[HYPER], &[]);
    let parts =
        r#"<config><object id="1"><part id="1" subtype="modifier_part"/></object></config>"#;
    helper.add(
        "helper.3mf",
        &saved_project(&[[40.0, 50.0]], "", Some(parts)),
    );
    assert_eq!(
        helper.refusal(EngineId::PrusaSlicer, &helper.job()),
        "invalid slice request: a 3MF with modifier or support parts has to be sliced alone, with Creality Print, Bambu Studio or OrcaSlicer"
    );
    let mut plates = Bench::new(&[HYPER, GENERIC], &[]);
    let project = saved_project(&[[40.0, 50.0], [460.0, 50.0]], "", Some(&plates_of_one(2)));
    plates.add("plates.3mf", &project);
    let job = SliceJob {
        arrange: Some(true),
        ..plates.job()
    };
    assert_eq!(
        plates.refusal(EngineId::CrealityPrint, &job),
        "invalid slice request: this file has 2 plates of its own. Leave arranging and orienting off to keep them"
    );
    let job = SliceJob {
        plate: 3,
        ..plates.job()
    };
    assert_eq!(
        plates.refusal(EngineId::CrealityPrint, &job),
        "invalid slice request: plate 3 is not in this file, which has 2"
    );
}

#[test]
fn creality_print_is_told_to_keep_its_gcode() {
    let bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    let job = SliceJob {
        plate: 1,
        ..bench.job()
    };
    assert_eq!(
        bench.args(EngineId::CrealityPrint, &job),
        [
            "--cli",
            "--slice",
            "1",
            "--need-gcode-file",
            "--outputdir",
            "DIR/out",
            "--datadir",
            "DIR/data",
            "DIR/job.3mf"
        ]
    );
}

#[test]
fn orca_is_strict_only_where_it_can_be() {
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    let mut strict = |folder: &str, mark: Option<&str>, supports: &str| {
        let process = &mut bench.profiles.process;
        process.insert("enable_support".into(), serde_json::json!(supports));
        let at = bench.scratch.0.join(folder);
        fs::create_dir_all(&at).unwrap();
        if let Some(mark) = mark {
            fs::write(at.join("version.txt"), mark).unwrap();
        }
        let dir = at.join(format!("job-{supports}"));
        fs::create_dir_all(&dir).unwrap();
        let plan = adapter(EngineId::OrcaSlicer)
            .plan(&bench.job(), &at.join("orca-slicer"), &dir)
            .unwrap();
        plan.args.iter().any(|a| a == "--strict")
    };
    assert!(strict("pinned", Some("v2.5.4\n"), "1"));
    assert!(strict("OrcaSlicer-2.6.0", None, "1"));
    // Older versions stop at a flag they don't know.
    assert!(!strict("OrcaSlicer-2.4.2", None, "1"));
    assert!(!strict("somewhere", None, "1"));
    // Printing without supports was the person's choice.
    assert!(!strict("pinned", Some("v2.5.4\n"), "0"));
}

#[test]
fn orca_takes_the_models_as_they_are_unless_filaments_are_assigned() {
    let mut bench = Bench::new(&[HYPER, GENERIC], &[[20.0; 3]]);
    assert_eq!(
        bench.args(EngineId::OrcaSlicer, &bench.job()),
        [
            "--slice=0",
            "--arrange=1",
            "--datadir",
            "DIR/profiles/orca-data",
            "--load-settings",
            "DIR/profiles/machine.json;DIR/profiles/process.json",
            "--load-filaments",
            "DIR/profiles/filament-0.json;DIR/profiles/filament-1.json",
            "--outputdir",
            "DIR/out",
            "--export-3mf",
            "sliced.gcode.3mf",
            "--",
            "MODELS/box 0.stl"
        ]
    );
    bench.models[0].filament = Some(2);
    let job = SliceJob {
        orient: true,
        ..bench.job()
    };
    for engine in [EngineId::OrcaSlicer, EngineId::BambuStudio] {
        assert!(bench.refusal(engine, &job).contains("Auto-Orient"));
    }
}

#[test]
fn bambu_studio_gets_filaments_it_can_tell_apart() {
    let bench = Bench::new(&[HYPER, HYPER], &[[20.0; 3]]);
    assert_eq!(
        bench.args(EngineId::BambuStudio, &bench.job()),
        [
            "--slice",
            "0",
            "--arrange=0",
            "--allow-newer-file=1",
            "--load-filaments",
            "DIR/filament-0.json;DIR/filament-1.json",
            "--datadir",
            "DIR/data",
            "--outputdir",
            "DIR/out",
            "--export-3mf",
            "sliced.gcode.3mf",
            "DIR/job.3mf"
        ]
    );
    let dir = bench.scratch.0.join("job");
    let read = |n: usize| -> serde_json::Value {
        let file = fs::read(dir.join(format!("filament-{n}.json"))).unwrap();
        serde_json::from_slice(&file).unwrap()
    };
    assert_eq!(read(0)["name"], "Hyper PLA @K2 Plus-all #1");
    assert_eq!(read(1)["name"], "Hyper PLA @K2 Plus-all #2");
    assert_eq!(read(1)["filament_colour"], serde_json::json!(["#2F80ED"]));
    let start = read(1)["filament_start_gcode"][0]
        .as_str()
        .unwrap()
        .to_string();
    assert!(start.contains("{if (layer_num > 0) }"), "{start}");
    let settings = entry(
        &fs::read(dir.join("job.3mf")).unwrap(),
        "Metadata/project_settings.config",
    );
    let settings: serde_json::Value = serde_json::from_str(&settings.unwrap()).unwrap();
    for key in [
        "wall_filament",
        "sparse_infill_filament",
        "solid_infill_filament",
    ] {
        assert_eq!(settings[key], "0", "{key}");
    }
}

#[test]
fn a_missing_filament_key_never_inherits_another_slots_measurement() {
    use crate::print3d::profiles::SettingKey;
    let mut bench = Bench::new(&[HYPER, GENERIC], &[[20.0; 3]]);
    bench
        .profiles
        .tune(Tuning::default(), &[Some(0.036), None])
        .unwrap();
    bench
        .profiles
        .set_filament(0, SettingKey::FilamentFlowRatio, 0.98);
    bench
        .profiles
        .set_filament(0, SettingKey::FilamentShrink, 94.);
    for key in [
        "pressure_advance",
        "enable_pressure_advance",
        "filament_notes",
        "filament_flow_ratio",
        "filament_shrink",
    ] {
        bench.profiles.filaments[1].remove(key);
    }
    let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
    let raw = entry(&project.package, "Metadata/project_settings.config").unwrap();
    let config: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(config["pressure_advance"], json!(["0.036", "0"]));
    assert_eq!(config["enable_pressure_advance"], json!(["1", "0"]));
    assert_eq!(
        config["filament_notes"],
        json!(["manual pressure advance", ""])
    );
    assert_eq!(config["filament_flow_ratio"], json!(["0.98", "1"]));
    assert_eq!(config["filament_shrink"], json!(["94%", "100%"]));
}

#[test]
fn family_profiles_keep_preset_shapes_and_skip_foreign_settings() {
    use crate::print3d::profiles::{Overrides, SettingKey};
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    let profiles = &mut bench.profiles;
    profiles
        .process
        .insert("bridge_speed".into(), json!(["30", "40"]));
    let model = "small_area_infill_flow_compensation_model";
    profiles.process.insert(model.into(), json!("0,0;1,1;"));
    let invalid = [
        "small_area_flow_compensation",
        "bridge_fan_speed",
        "avoid_crossing_walls",
        "min_layer_time",
    ];
    for name in invalid {
        profiles.process.insert(name.into(), json!("1"));
    }
    for measured in [100, 99, 94] {
        let chosen: Overrides = serde_json::from_value(json!({
            "wallGenerator":"arachne", "preciseOuterWall":true, "smallAreaFlow":true,
            "bridgeSpeed":25, "bridgeFlow":0.9, "bridgeFan":83, "minLayerTime":15,
            "reduceCrossingWall":true, "supportOnBuildPlateOnly":true, "filamentFlowRatio":0.98,
            "filamentShrink":measured, "filamentShrinkageZ":measured
        }))
        .unwrap();
        profiles.override_settings(&chosen).unwrap();
        for id in [
            EngineId::OrcaSlicer,
            EngineId::CrealityPrint,
            EngineId::BambuStudio,
        ] {
            let output = sanitize::sanitize_profiles(id, profiles, &mut vec![]);
            let process = &output.process;
            let filament = &output.filaments[0];
            for name in invalid {
                assert!(!process.contains_key(name) && !filament.contains_key(name));
            }
            assert_eq!(process["bridge_speed"], json!(["25", "40"]));
            assert_eq!(process["reduce_crossing_wall"], "1");
            assert_eq!(process["wall_generator"], "arachne");
            assert_eq!(process["precise_outer_wall"], "1");
            assert_eq!(process["support_on_build_plate_only"], "1");
            assert_eq!(process["bridge_flow"], "0.9");
            let bambu = id == EngineId::BambuStudio;
            assert_eq!(process.contains_key(model), !bambu);
            assert_eq!(
                process.contains_key("small_area_infill_flow_compensation"),
                !bambu
            );
            if !bambu {
                assert_eq!(process[model], "0,0;1,1;");
            }
            for (key, value) in [
                ("overhang_fan_speed", "83"),
                ("enable_overhang_bridge_fan", "1"),
                ("slow_down_layer_time", "15"),
                ("filament_flow_ratio", "0.98"),
            ] {
                assert_eq!(
                    settings::text(filament, key).as_deref(),
                    Some(value),
                    "{id:?} {key}"
                );
            }
            // Creality Print 8 has no internal_bridge_fan_speed; sanitize strips it.
            assert_eq!(
                filament.contains_key("internal_bridge_fan_speed"),
                matches!(id, EngineId::OrcaSlicer)
            );
            assert_eq!(
                output.setting(SettingKey::FilamentShrink),
                Some(f64::from(measured).into())
            );
            assert_eq!(
                output.setting(SettingKey::FilamentShrinkageZ),
                (!bambu).then_some(f64::from(measured).into())
            );
        }
    }
}

#[test]
fn measured_sizes_round_trip_through_engine_profiles() {
    use crate::print3d::profiles::{EngineTarget, SettingKey};
    for engine in [
        EngineId::OrcaSlicer,
        EngineId::BambuStudio,
        EngineId::CrealityPrint,
        EngineId::PrusaSlicer,
        EngineId::CuraEngine,
    ] {
        let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        let target = EngineTarget::pinned(engine);
        for measured in [100.0_f64, 99.0, 94.0] {
            let overrides = serde_json::from_value(json!({
                "filamentShrink": measured, "filamentShrinkageZ": measured
            }))
            .unwrap();
            let skipped = bench
                .profiles
                .override_settings_for(target, &overrides)
                .unwrap();
            assert_eq!(skipped.len(), usize::from(engine == EngineId::BambuStudio));
            for key in [SettingKey::FilamentShrink, SettingKey::FilamentShrinkageZ] {
                if engine == EngineId::BambuStudio && key == SettingKey::FilamentShrinkageZ {
                    assert!(bench.profiles.setting_for(target, key).is_none());
                    continue;
                }
                let restored = bench
                    .profiles
                    .setting_for(target, key)
                    .unwrap()
                    .number()
                    .unwrap();
                assert!((restored - measured).abs() < 1e-8, "{engine:?} {key:?}");
            }
        }
    }
}

#[test]
fn prusaslicer_injects_marlin_linear_advance_when_flavor_is_not_klipper() {
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    bench.profiles.tune(Tuning::default(), &[Some(0.042)]).unwrap();
    bench
        .profiles
        .machine
        .insert("gcode_flavor".into(), json!("marlin"));
    bench.args(EngineId::PrusaSlicer, &bench.job());
    let ini = fs::read_to_string(bench.scratch.0.join("job/presets.ini")).unwrap();
    assert!(!ini.contains("pressure_advance ="), "{ini}");
    let filament = ini
        .lines()
        .find(|l| l.starts_with("start_filament_gcode = "))
        .unwrap();
    assert!(
        filament.contains("M900 K0.042"),
        "Marlin printers need M900 in start_filament_gcode, got {filament}"
    );
    assert!(
        !filament.contains("SET_PRESSURE_ADVANCE"),
        "{filament}"
    );
}

#[test]
fn orcaslicer_profile_carries_measured_pressure_advance_keys() {
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    bench.profiles.tune(Tuning::default(), &[Some(0.036)]).unwrap();
    let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
    let raw = entry(&project.package, "Metadata/project_settings.config").unwrap();
    let config: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(config["pressure_advance"], json!(["0.036"]));
    assert_eq!(config["enable_pressure_advance"], json!(["1"]));
    assert_eq!(config["adaptive_pressure_advance"], json!(["0"]));
}

#[test]
fn prusa_omits_excessive_compensation_and_unmeasured_pa() {
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    bench.profiles.tune(Tuning::default(), &[]).unwrap();
    bench
        .profiles
        .override_settings(
            &serde_json::from_value(json!({
                "filamentShrink":89, "filamentShrinkageZ":111
            }))
            .unwrap(),
        )
        .unwrap();
    bench.args(EngineId::PrusaSlicer, &bench.job());
    let ini = fs::read_to_string(bench.scratch.0.join("job/presets.ini")).unwrap();
    assert!(!ini.contains("filament_shrinkage_compensation"));
    assert!(!ini.contains("pressure_advance ="));
}

#[test]
fn prusaslicer_gets_the_presets_in_its_own_words() {
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    let tuning = Tuning {
        purpose: Purpose::Functional,
        supports: true,
        brim: true,
        ..Tuning::default()
    };
    bench.profiles.tune(tuning, &[Some(0.036)]).unwrap();
    bench
        .profiles
        .override_settings(
            &serde_json::from_value(json!({
                "wallGenerator":"arachne", "bridgeFlow":0.85, "bridgeFan":75, "minLayerTime":12,
                "reduceCrossingWall":true, "supportOnBuildPlateOnly":true,
                "filamentShrink":94, "filamentShrinkageZ":99
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(
        bench.args(EngineId::PrusaSlicer, &bench.job()),
        [
            "--export-gcode",
            "--dont-arrange",
            "--load",
            "DIR/presets.ini",
            "--datadir",
            "DIR/data",
            "--output",
            "DIR/out/plate_1.gcode",
            "DIR/job.3mf"
        ]
    );
    let ini = fs::read_to_string(bench.scratch.0.join("job/presets.ini")).unwrap();
    let lines: Vec<&str> = ini.lines().collect();
    for line in [
        "bed_shape = 0x0,350x0,350x350,0x350",
        "gcode_flavor = klipper",
        "use_relative_e_distances = 1",
        "layer_height = 0.2",
        "perimeters = 6",
        "fill_density = 30%",
        "external_perimeter_speed = 100",
        "small_perimeter_speed = 50",
        "support_material = 1",
        "support_material_contact_distance = 0.4",
        "brim_type = outer_only",
        "brim_width = 5",
        "first_layer_temperature = 220",
        "first_layer_bed_temperature = 50",
        "perimeter_generator = arachne",
        "bridge_flow_ratio = 0.85",
        "bridge_fan_speed = 75",
        "slowdown_below_layer_time = 12",
        "avoid_crossing_perimeters = 1",
        "support_material_buildplate_only = 1",
        "filament_shrinkage_compensation_xy = 6",
        "filament_shrinkage_compensation_z = 1",
        "extrusion_multiplier = 0.95",
        "filament_max_volumetric_speed = 23",
        "autoemit_temperature_commands = 0",
        "end_gcode = END_PRINT",
        "filament_notes = \"manual pressure advance\"",
    ] {
        assert!(lines.contains(&line), "{line} is not in\n{ini}");
    }
    // PrusaSlicer ignores a pressure_advance INI key; the measured value must
    // ride in start_filament_gcode as firmware G-code instead.
    assert!(
        !ini.contains("pressure_advance ="),
        "obsolete pressure_advance INI key must not be written:\n{ini}"
    );
    let start = lines
        .iter()
        .find(|l| l.starts_with("start_gcode = "))
        .unwrap();
    assert!(
        start.contains("\\nSTART_PRINT EXTRUDER_TEMP=220 BED_TEMP=50\\n"),
        "{start}"
    );
    let filament = lines
        .iter()
        .find(|l| l.starts_with("start_filament_gcode = "))
        .unwrap();
    assert!(
        filament.ends_with("M104 S220\\nSET_PRESSURE_ADVANCE ADVANCE=0.036\""),
        "{filament}"
    );
}

#[test]
fn curaengine_gets_every_value_twice() {
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    bench
        .profiles
        .override_settings(
            &serde_json::from_value(json!({
                "bridgeFlow":0.85, "bridgeFan":75, "minLayerTime":12, "filamentFlowRatio":0.98,
                "filamentShrink":94, "filamentShrinkageZ":99
            }))
            .unwrap(),
        )
        .unwrap();
    let program = bench.scratch.0.join("cura/CuraEngine");
    let definitions = "share/cura/resources/definitions/fdmprinter.def.json";
    let definitions = program.with_file_name(definitions);
    let dir = bench.scratch.0.join("job");
    let plan = |program: &Path| {
        fs::create_dir_all(&dir).unwrap();
        adapter(EngineId::CuraEngine).plan(&bench.job(), program, &dir)
    };
    fs::create_dir_all(definitions.parent().unwrap()).unwrap();
    fs::write(&program, "").unwrap();
    assert_eq!(
        plan(&program).unwrap_err().to_string(),
        "invalid slice request: CuraEngine's printer definitions weren't found beside it. Install it from Settings, or choose another slicer"
    );
    fs::write(&definitions, "{}").unwrap();
    let args: Vec<String> = plan(&program)
        .unwrap()
        .args
        .iter()
        .map(|a| a.to_str().unwrap().to_string())
        .collect();
    assert_eq!(args[..3], ["slice", "-p", "-j"]);
    let nozzle = args.iter().position(|a| a == "-e0").unwrap();
    let (printer, nozzle) = args.split_at(nozzle);
    for value in [
        "material_diameter=1.75",
        "bridge_settings_enabled=true",
        "bridge_wall_material_flow=85",
        "bridge_skin_material_flow=85",
        "bridge_fan_speed=75",
        "cool_min_layer_time=12",
        "material_flow=98",
        "material_shrinkage_percentage_xy=106.38298",
        "material_shrinkage_percentage_z=101.0101",
        "machine_width=350",
        "mesh_position_x=-175",
        "layer_height=0.2",
        "wall_line_count=2",
        "min_wall_line_width=0.34",
        "infill_line_distance=6",
        "speed_wall_0=200",
        // 23 mm³/s through a 0.45 x 0.2 mm line, not the preset's 270 mm/s.
        "speed_infill=255.55556",
        "material_print_temperature_layer_0=220",
        "material_bed_temperature_layer_0=50",
        "adhesion_type=none",
    ] {
        assert!(printer.iter().any(|a| a == value), "{value}: {printer:?}");
        assert!(nozzle.iter().any(|a| a == value), "{value} for the nozzle");
    }
    let end = args
        .iter()
        .find(|a| a.starts_with("machine_end_gcode="))
        .unwrap();
    assert!(end.ends_with("END_PRINT"), "{end}");
    let output = dir
        .join("out")
        .join("plate_1.gcode")
        .to_str()
        .unwrap()
        .to_string();
    let input = dir.join("job.stl").to_str().unwrap().to_string();
    assert_eq!(
        args[args.len() - 4..],
        ["-o".into(), output, "-l".into(), input]
    );
    // Tree supports read settings nothing else does, and stop without them.
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    for (key, value) in [("enable_support", "1"), ("support_type", "tree(auto)")] {
        bench.profiles.process.insert(key.into(), value.into());
    }
    let made = adapter(EngineId::CuraEngine).plan(&bench.job(), &program, &dir);
    let args = made.unwrap().args;
    for value in [
        "support_structure=tree",
        "support_extruder_nr=0",
        "support_z_seam_away_from_model=true",
        "support_tree_angle=60",
        "support_tree_angle_slow=40",
        "support_tree_tip_diameter=0.84",
        "support_tree_rest_preference=graceful",
    ] {
        let given = args.iter().filter(|a| *a == value).count();
        assert_eq!(given, 2, "{value}");
    }
    // A binary STL: a header, a count, and 50 bytes for each of 12 triangles.
    assert_eq!(fs::read(dir.join("job.stl")).unwrap().len(), 84 + 12 * 50);
}

#[test]
fn a_prime_tower_stands_clear_of_the_models_on_every_printer() {
    let catalog = ProfileRegistry::bundled().unwrap();
    let mut checked = 0;
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3], [30.0, 10.0, 5.0]]);
    bench.models[1].filament = Some(2);
    for machine in catalog.machines().filter(|m| m.contains("0.4 nozzle")) {
        bench.profiles = starting(&catalog, machine, 2);
        let job = bench.job();
        let bed = bench.profiles.build_volume().unwrap();
        let project = job::project(&job, "OrcaSlicer-2.5.4").unwrap();
        let settings = entry(&project.package, "Metadata/project_settings.config").unwrap();
        let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
        let read = |v: &serde_json::Value| v.as_str().unwrap().parse::<f64>().unwrap();
        let tower = [
            read(&settings["wipe_tower_x"][0]),
            read(&settings["wipe_tower_y"][0]),
        ];
        let model = entry(&project.package, "3D/3dmodel.model").unwrap();
        for i in 0..2 {
            assert!(
                tower[i] > bed.min[i] && tower[i] < bed.min[i] + bed.size[i],
                "{machine}"
            );
        }
        for (item, size) in model
            .split("<item ")
            .skip(1)
            .zip([[20.0, 20.0], [30.0, 10.0]])
        {
            let place = item.split("transform=\"").nth(1).unwrap();
            let place: Vec<f64> = place
                .split('"')
                .next()
                .unwrap()
                .split(' ')
                .map(|n| n.parse().unwrap())
                .collect();
            let inside =
                |i: usize| tower[i] > place[9 + i] - 3.0 && tower[i] < place[9 + i] + size[i] + 3.0;
            assert!(
                !(inside(0) && inside(1)),
                "{machine}: {tower:?} in {place:?}"
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 57);
}

#[test]
fn the_plate_is_one_every_filament_may_print_on() {
    let mut bench = Bench::new(&[HYPER, GENERIC], &[[20.0; 3]]);
    let plate = |bench: &Bench| {
        let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
        let settings = entry(&project.package, "Metadata/project_settings.config").unwrap();
        let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
        settings["curr_bed_type"].clone()
    };
    bench.profiles.filaments[1].insert("cool_plate_temp".into(), serde_json::json!(["35"]));
    assert_ne!(plate(&bench), "High Temp Plate");
    bench.profiles.filaments[1].insert("cool_plate_temp".into(), serde_json::json!(["0"]));
    assert_eq!(plate(&bench), "High Temp Plate");
}

#[test]
fn presets_past_an_engines_limits_are_put_in_its_terms() {
    let mut bench = Bench::new(&[HYPER, HYPER], &[[20.0; 3]]);
    let machine = &mut bench.profiles.machine;
    machine.insert(
        "retraction_distances_when_cut".into(),
        serde_json::json!(["30"]),
    );
    let change = "CUT E-{retraction_distances_when_cut[previous_extruder]}";
    machine.insert("change_filament_gcode".into(), serde_json::json!(change));
    machine.insert("gcode_flavor".into(), serde_json::json!("marlin2"));
    machine.insert(
        "machine_end_gcode".into(),
        serde_json::json!("G1 Z{position[2]+3}"),
    );
    bench
        .profiles
        .process
        .insert("line_width".into(), serde_json::json!("105%"));
    let dir = bench.scratch.0.join("job");
    bench.args(EngineId::OrcaSlicer, &bench.job());
    let orca = fs::read(dir.join("profiles/machine.json")).unwrap();
    let orca: serde_json::Value = serde_json::from_slice(&orca).unwrap();
    bench.args(EngineId::BambuStudio, &bench.job());
    let package = fs::read(dir.join("job.3mf")).unwrap();
    let bambu = entry(&package, "Metadata/project_settings.config").unwrap();
    let bambu: serde_json::Value = serde_json::from_str(&bambu).unwrap();
    for settings in [&orca, &bambu] {
        assert_eq!(
            settings["retraction_distances_when_cut"],
            serde_json::json!(["18"])
        );
        assert_eq!(settings["change_filament_gcode"], "CUT E-{30}");
    }
    assert_eq!(orca["gcode_flavor"], "marlin2");
    assert_eq!(bambu["gcode_flavor"], "marlin");
    assert_eq!(bambu["machine_end_gcode"], "G1 Z{max_layer_z+3}");
    assert_eq!(bambu["line_width"], "0.42");
}

#[test]
fn presets_that_write_numbers_their_own_way_are_read() {
    let mut percent = profiles(K2, 1);
    for (written, speed) in [("35", 35.0), ("35%", 30.0)] {
        percent
            .process
            .insert("initial_layer_speed".into(), written.into());
        let settings = settings::Settings::new(&percent).unwrap();
        assert_eq!(settings.first_layer_speed(), speed);
    }
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    let process = &mut bench.profiles.process;
    process.insert("sparse_infill_density".into(), serde_json::json!("40"));
    process.insert("infill_wall_overlap".into(), serde_json::json!("30"));
    let machine = &mut bench.profiles.machine;
    machine.insert("nozzle_diameter".into(), serde_json::json!(["0.6,0.6"]));
    bench.args(EngineId::PrusaSlicer, &bench.job());
    let ini = fs::read_to_string(bench.scratch.0.join("job/presets.ini")).unwrap();
    let lines: Vec<&str> = ini.lines().collect();
    for line in [
        "fill_density = 40%",
        "infill_overlap = 30%",
        "nozzle_diameter = 0.6",
    ] {
        assert!(lines.contains(&line), "{line} is not in\n{ini}");
    }
}

#[test]
fn an_obj_model_is_put_on_the_plate() {
    let mut bench = Bench::new(&[HYPER], &[]);
    let obj = "v 0 0 0\nv 10 0 0\nv 0 10 0\nv 0 0 10\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n";
    bench.add("corner.obj", obj.as_bytes());
    let project = job::project(&bench.job(), "OrcaSlicer-2.5.4").unwrap();
    let model = entry(&project.package, "3D/3dmodel.model").unwrap();
    assert_eq!(model.matches("<vertex ").count(), 4);
    assert_eq!(model.matches("<triangle ").count(), 4);
    assert!(
        model.contains(r#"transform="1 0 0 0 1 0 0 0 1 170 170 0""#),
        "{model}"
    );
}

/// Stand-ins for the engines: shell scripts that are run for real.
#[cfg(target_os = "linux")]
mod fakes {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    fn script(bench: &Bench, body: &str) -> PathBuf {
        let path = bench.scratch.0.join("engine");
        fs::write(
            &path,
            format!("#!/bin/sh\n# Creality_Print V7.3.3.6465\n{body}"),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    const NO_SCREEN: Screen = Screen {
        present: false,
        xvfb: None,
    };

    struct Ran {
        result: Result<Vec<PlateEstimate>, SliceError>,
        output: PathBuf,
        seen: Vec<(u8, String)>,
    }

    fn run(
        bench: &Bench,
        id: EngineId,
        screen: &Screen,
        body: &str,
        stop: &dyn Fn() -> bool,
    ) -> Ran {
        let program = script(bench, body);
        let output = bench.scratch.0.join("library/done.gcode.3mf");
        let mut seen = Vec::new();
        let result = slice_on(
            screen,
            id,
            &program,
            &bench.job(),
            &bench.scratch.0.join("job"),
            &output,
            stop,
            &mut |p| seen.push((p.percent, p.message)),
        );
        Ran {
            result,
            output,
            seen,
        }
    }

    #[test]
    fn an_older_creality_print_is_refused_without_starting_it() {
        let bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        let program = script(&bench, "");
        let started = bench.scratch.0.join("started");
        let body = format!(
            "#!/bin/sh\n# Creality_Print V7.2.1.5476\ntouch '{}'\n",
            started.display()
        );
        fs::write(&program, body).unwrap();
        let id = EngineId::CrealityPrint;
        let job = bench.scratch.0.join("job");
        let output = bench.scratch.0.join("done.gcode.3mf");
        let refused = slice_on(
            &NO_SCREEN,
            id,
            &program,
            &bench.job(),
            &job,
            &output,
            &|| false,
            &mut |_| {},
        )
        .unwrap_err();
        assert_eq!(
            refused.from_engine(engine(id).name),
            "Creality Print 7.2.1.5476 can't slice in the background, and Print Lab won't open its window. It needs 7.3.0 or newer. Install Creality Print 8.0.0 or choose OrcaSlicer under Slicer engines in Settings."
        );
        assert!(!started.exists());
        assert!(!job.exists());
    }

    #[test]
    fn creality_print_slices_a_cold_bed_and_leaves_the_heater_off() {
        let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        let cold = serde_json::from_value(json!({"bedTemp": 0})).unwrap();
        bench.profiles.override_settings(&cold).unwrap();
        let body = r#"
            while [ $# -gt 0 ]; do
                case "$1" in --outputdir) out="$2";; esac
                shift
            done
            printf 'START_PRINT BED_TEMP=0\nM140 S1 ; set bed temperature\nM140 S10\n; filament used [g] = 3.00\n; hot_plate_temp = 1\n; hot_plate_temp_initial_layer = 0\n' > "$out/plate_1.gcode"
            echo '{"return_code":0,"error_string":"Success."}' > "$out/result.json"
        "#;
        let ran = run(&bench, EngineId::CrealityPrint, &NO_SCREEN, body, &|| false);
        ran.result.unwrap();
        let settings = |file: &Path| -> serde_json::Value {
            let package = fs::read(file).unwrap();
            serde_json::from_str(&entry(&package, "Metadata/project_settings.config").unwrap())
                .unwrap()
        };
        // Creality Print refuses a plate whose later layers are at 0.
        let sent = settings(&bench.scratch.0.join("job/job.3mf"));
        assert_eq!(sent["hot_plate_temp"], json!(["1"]));
        assert_eq!(sent["hot_plate_temp_initial_layer"], json!(["0"]));
        assert_eq!(settings(&ran.output)["hot_plate_temp"], json!(["0"]));
        let gcode = entry(&fs::read(&ran.output).unwrap(), "Metadata/plate_1.gcode").unwrap();
        assert!(
            gcode.starts_with(
                "START_PRINT BED_TEMP=0\nM140 S0 ; set bed temperature\nM140 S10\n; filament used [g] = 3.00\n; hot_plate_temp = 0\n; hot_plate_temp_initial_layer = 0\n"
            ),
            "{gcode}"
        );
    }

    #[test]
    fn creality_gcode_is_packed_with_its_estimates_and_progress() {
        let bench = Bench::new(&[HYPER, GENERIC], &[[20.0; 3]]);
        let body = r#"
            while [ $# -gt 0 ]; do
                case "$1" in --outputdir) out="$2";; --pipe) pipe="$2";; esac
                shift
            done
            echo noise > 00000.log
            echo '{"message":"Generating walls","total_percent":40}' > "$pipe"
            printf 'T0\nG1 X1\nT1\n; filament used [mm] = 1000.00, 500.00\n; filament used [g] = 3.00, 1.50\n; total layers count = 7\n; estimated printing time (normal mode) = 1h 2m 3s\n' > "$out/plate_1.gcode"
            printf '; filament used [mm] = 200.00, 0.00\n; filament used [g] = 0.60, 0.00\n; total layers count = 3\n; estimated printing time (normal mode) = 5m 0s\n' > "$out/plate_2.gcode"
            echo '{"return_code":0,"error_string":"Success."}' > "$out/result.json"
        "#;
        let ran = run(&bench, EngineId::CrealityPrint, &NO_SCREEN, body, &|| false);
        let plates = ran.result.unwrap();
        assert_eq!(ran.seen, [(40, "Generating walls".to_string())]);
        assert_eq!(plates.len(), 2);
        assert_eq!(plates[0].prediction_s, Some(3723.0));
        assert_eq!(plates[0].layers, Some(7));
        assert_eq!(plates[0].cost, Some(0.09));
        assert_eq!(plates[0].lengths_mm, [(0, 1000.0), (1, 500.0)].into());
        let used: Vec<_> = plates[0]
            .filaments
            .iter()
            .map(|f| (f.tool, f.material.as_deref(), f.color.as_deref(), f.grams))
            .collect();
        assert_eq!(
            used,
            [
                (0, Some("PLA"), Some("#F2754E"), Some(3.0)),
                (1, Some("PLA"), Some("#2F80ED"), Some(1.5))
            ]
        );
        assert_eq!(plates[1].prediction_s, Some(300.0));
        // What it leaves where it started goes away with the job.
        assert!(bench.scratch.0.join("job/00000.log").exists());
        let package = fs::read(&ran.output).unwrap();
        assert!(entry(&package, "Metadata/plate_1.gcode")
            .unwrap()
            .starts_with("T0\nG1 X1\n"));
        assert!(entry(&package, "3D/3dmodel.model").is_some());
        let info = entry(&package, "Metadata/slice_info.config").unwrap();
        assert!(
            info.contains(
                r##"<filament id="2" type="PLA" color="#2F80ED" used_m="0.5" used_g="1.50"/>"##
            ),
            "{info}"
        );
    }

    #[test]
    fn prusa_reports_from_its_output_and_gets_the_missing_comments() {
        let bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        let body = r#"
            while [ $# -gt 0 ]; do case "$1" in --output) out="$2";; esac; shift; done
            echo '20 => Generating perimeters'
            printf ';LAYER_CHANGE\n;LAYER_CHANGE\n; filament used [mm] = 1000.00\n; filament used [g] = 2.98\n; estimated printing time (normal mode) = 4m 5s\n' > "$out"
        "#;
        let ran = run(&bench, EngineId::PrusaSlicer, &NO_SCREEN, body, &|| false);
        let plates = ran.result.unwrap();
        assert_eq!(ran.seen, [(20, "Generating perimeters".to_string())]);
        assert_eq!(plates[0].layers, Some(2));
        assert_eq!(plates[0].cost, Some(0.06));
        assert_eq!(plates[0].filaments[0].material.as_deref(), Some("PLA"));
        let package = fs::read(&ran.output).unwrap();
        let gcode = entry(&package, "Metadata/plate_1.gcode").unwrap();
        assert!(gcode.contains("\n; filament_type = PLA\n; filament_colour = #F2754E\n"));
        assert_eq!(gcode.matches("filament used [g]").count(), 1);
    }

    #[test]
    fn stopping_ends_the_engine_and_everything_it_started() {
        let bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        let pids = bench.scratch.0.join("pids");
        let body = format!(
            "sleep 60 &\necho \"$$ $!\" > '{0}.new'\nmv '{0}.new' '{0}'\nwait\n",
            pids.display()
        );
        let asked = Cell::new(false);
        let stop = || {
            asked.set(asked.get() || pids.exists());
            asked.get()
        };
        let start = Instant::now();
        let ran = run(&bench, EngineId::CrealityPrint, &NO_SCREEN, &body, &stop);
        assert_eq!(ran.result.unwrap_err().to_string(), "slicing cancelled");
        assert!(start.elapsed() < Duration::from_secs(15));
        assert!(!ran.output.exists());
        for pid in fs::read_to_string(&pids).unwrap().split_whitespace() {
            let running = || {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat"));
                // A zombie has ended; only its parent hasn't noticed.
                stat.is_ok_and(|s| !s.contains(") Z "))
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            while running() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!running(), "{pid} is still running");
        }
    }

    #[test]
    fn a_failure_says_what_the_engine_said() {
        let bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        // It ends well and only its result file tells of the error, among
        // window noise that is there on every run.
        let body = r#"
            while [ $# -gt 0 ]; do case "$1" in --outputdir) out="$2";; esac; shift; done
            echo 'glfw: failed to connect to display' >&2
            echo '{"return_code":-50,"error_string":"No object is fully inside the print volume."}' > "$out/result.json"
        "#;
        let fail = |id, screen: &Screen, body: &str| {
            let ran = run(&bench, id, screen, body, &|| false);
            ran.result.unwrap_err().from_engine(engine(id).name)
        };
        assert_eq!(
            fail(EngineId::CrealityPrint, &NO_SCREEN, body),
            "Creality Print failed: No object is fully inside the print volume."
        );
        fs::remove_file(bench.scratch.0.join("job/out/result.json")).unwrap();
        // The result file has a general sentence; the output names the setting.
        let refused = |output: &str| {
            let body = format!(
                r#"
                while [ $# -gt 0 ]; do case "$1" in --outputdir) out="$2";; esac; shift; done
                printf '{output}\nrun found error, return -18, exit...\n'
                echo '{{"return_code":-18,"error_string":"Invalid values in the 3mf."}}' > "$out/result.json"
                exit 238
                "#
            );
            fail(EngineId::CrealityPrint, &NO_SCREEN, &body)
        };
        assert_eq!(
            refused("gcode_flavor: invalid value marlin2"),
            "Creality Print failed: Invalid values in the 3mf. (gcode_flavor: invalid value marlin2)"
        );
        assert_eq!(
            refused("[time] got error when validate: The prime tower is too close.\\nOther words"),
            "Creality Print failed: Invalid values in the 3mf. (The prime tower is too close.)"
        );
        assert_eq!(
            refused("[time] only for its developers"),
            "Creality Print failed: Invalid values in the 3mf."
        );
        fs::remove_file(bench.scratch.0.join("job/out/result.json")).unwrap();
        assert_eq!(
            fail(
                EngineId::PrusaSlicer,
                &NO_SCREEN,
                "echo 'Loading'; echo 'error: bad infill' >&2; exit 1"
            ),
            "PrusaSlicer failed: error: bad infill"
        );
        // An OrcaSlicer that says nothing still leaves its code.
        assert_eq!(
            fail(EngineId::OrcaSlicer, &NO_SCREEN, "exit 206"),
            "OrcaSlicer failed: no model is fully inside the print volume (code -50)"
        );
        let missing = fail(EngineId::PrusaSlicer, &NO_SCREEN, "exit 0");
        assert!(
            missing.starts_with("PrusaSlicer did not create "),
            "{missing}"
        );
    }

    #[test]
    fn an_engine_that_needs_a_screen_gets_a_hidden_one_or_says_so() {
        let bench = Bench::new(&[HYPER], &[[20.0; 3]]);
        let body = r#"
            if [ -z "$DISPLAY" ]; then echo 'Error: cannot open display' >&2; exit 1; fi
            while [ $# -gt 0 ]; do case "$1" in --output) out="$2";; esac; shift; done
            printf '; filament used [mm] = 10.00\n' > "$out"
        "#;
        // The computer running this test may have a screen of its own.
        let body = format!("[ \"$DISPLAY\" = :hidden ] || DISPLAY=\n{body}");
        let ran = run(&bench, EngineId::PrusaSlicer, &NO_SCREEN, &body, &|| false);
        assert_eq!(
            ran.result.unwrap_err().from_engine("PrusaSlicer"),
            "PrusaSlicer failed: PrusaSlicer seems to need a screen, and this computer has none. Install Xvfb (the `xvfb` package, or `xorg-server-xvfb` on Arch), or choose another slicer in Settings. It said: Error: cannot open display (it ended with code 1)"
        );
        let xvfb = bench.scratch.0.join("xvfb-run");
        fs::write(&xvfb, "#!/bin/sh\nshift\nDISPLAY=:hidden exec \"$@\"\n").unwrap();
        fs::set_permissions(&xvfb, fs::Permissions::from_mode(0o755)).unwrap();
        let screen = Screen {
            present: false,
            xvfb: Some(xvfb),
        };
        let ran = run(&bench, EngineId::PrusaSlicer, &screen, &body, &|| false);
        assert_eq!(ran.result.unwrap()[0].lengths_mm, [(0, 10.0)].into());
    }
}

/// The middle of the box around every outer wall of a print.
fn middle_of_outer_walls(gcode: &str) -> (f64, f64) {
    let mut outer = false;
    let mut x = (f64::INFINITY, f64::NEG_INFINITY);
    let mut y = x;
    for line in gcode.lines() {
        if let Some(kind) = line.strip_prefix(';') {
            let kind = kind.trim();
            if kind.starts_with("TYPE:") || kind.starts_with("FEATURE:") {
                let kind = kind.to_ascii_lowercase();
                outer = kind.contains("outer") || kind.contains("external");
            }
        } else if outer && line.starts_with("G1 ") && line.contains(" E") && !line.contains("E-") {
            for word in line.split_whitespace() {
                let at = |s: &str| s.parse::<f64>().unwrap();
                if let Some(v) = word.strip_prefix('X').map(at) {
                    x = (x.0.min(v), x.1.max(v));
                } else if let Some(v) = word.strip_prefix('Y').map(at) {
                    y = (y.0.min(v), y.1.max(v));
                }
            }
        }
    }
    ((x.0 + x.1) / 2.0, (y.0 + y.1) / 2.0)
}

/// Slices with every real program named in `NYX_TEST_SLICERS`, such as
/// `creality-print=/opt/creality/AppRun;prusa-slicer=/usr/bin/prusa-slicer`.
#[test]
#[ignore = "requires NYX_TEST_SLICERS"]
fn live_engines_slice_two_models() {
    let programs = std::env::var("NYX_TEST_SLICERS").expect("NYX_TEST_SLICERS");
    let machine = std::env::var("NYX_TEST_MACHINE").unwrap_or(K2.into());
    for (id, program) in programs.split(';').map(|p| p.split_once('=').unwrap()) {
        let id: EngineId = serde_json::from_value(id.into()).unwrap();
        let single = matches!(id, EngineId::PrusaSlicer | EngineId::CuraEngine);
        // OrcaSlicer takes loose models itself unless filaments are assigned.
        let loose = single || std::env::var_os("NYX_TEST_LOOSE").is_some();
        let mut profiles = profiles(&machine, if loose { 1 } else { 2 });
        let tuning = Tuning {
            purpose: Purpose::Functional,
            supports: true,
            brim: true,
            ..Tuning::default()
        };
        let measured = (id != EngineId::CuraEngine).then_some(0.036);
        profiles.tune(tuning, &[measured]).unwrap();
        let scratch = Scratch::new().unwrap();
        let mut models = Vec::new();
        for (n, size) in [20.0, 15.0].into_iter().enumerate() {
            let path = scratch.0.join(format!("model-{n}.stl"));
            fs::write(&path, cuboid([size; 3])).unwrap();
            models.push(JobModel {
                path,
                filament: (!loose).then_some(n + 1),
                transform: None,
            });
        }
        let job = SliceJob {
            models,
            profiles: &profiles,
            plate: 0,
            arrange: None,
            orient: false,
            timeout: Duration::from_secs(300),
        };
        let output = scratch.0.join("done.gcode.3mf");
        let mut seen = Vec::new();
        let plates = slice(
            id,
            Path::new(program),
            &job,
            &scratch.0.join("job"),
            &output,
            &|| false,
            &mut |p| seen.push(p.percent),
        )
        .unwrap_or_else(|e| panic!("{}", e.from_engine(engine(id).name)));
        assert_eq!(plates.len(), 1);
        let plate = &plates[0];
        assert!(plate.prediction_s.unwrap() > 60.0);
        assert_eq!(plate.filaments.len(), if loose { 1 } else { 2 });
        // Two solid-walled boxes: a wrong filament diameter or a lost model
        // would weigh a different amount.
        let grams: f32 = plate.filaments.iter().map(|f| f.grams.unwrap()).sum();
        let most = if loose { 12.0 } else { 80.0 };
        assert!((9.0..most).contains(&grams), "{grams}");
        assert!(plate.cost.unwrap() > 0.1);
        assert_eq!(plate.lengths_mm.len(), plate.filaments.len());
        assert!((95..=105).contains(&plate.layers.unwrap()));
        // Where it prints, without the purge lines at the bed's edge.
        let package = fs::read(&output).unwrap();
        let (_, gcode) = crate::print3d::painted::extract_plate_gcode(&package)
            .unwrap()
            .unwrap();
        let gcode = String::from_utf8(gcode).unwrap();
        assert!(gcode.contains("START_PRINT EXTRUDER_TEMP=220 BED_TEMP=50") || machine != K2);
        if machine == K2 {
            match id {
                EngineId::CuraEngine => {
                    assert!(!gcode.contains("SET_PRESSURE_ADVANCE ADVANCE=0.036"))
                }
                _ => assert!(
                    gcode.contains("SET_PRESSURE_ADVANCE ADVANCE=0.036"),
                    "{id:?} must emit measured PA for Klipper"
                ),
            }
        }
        // Print Lab turns calibration off for a measured pressure advance.
        let facts = crate::creality::JobFacts::from_gcode(gcode.as_bytes());
        assert_eq!(facts.unwrap().unwrap().manual_pa, measured.is_some());
        // The tuned process arrived whole: slicers skip what they can't read
        // without a word.
        let walls = match id {
            EngineId::PrusaSlicer => "; perimeters = 6\n",
            EngineId::CuraEngine => "",
            _ => "; wall_loops = 6\n",
        };
        assert!(gcode.contains(walls), "the process was lost");
        let tower = !loose
            && settings::text(&profiles.process, "enable_prime_tower").as_deref() == Some("1");
        assert_eq!(gcode.to_ascii_lowercase().contains("prime tower"), tower);
        let (x, y) = middle_of_outer_walls(&gcode);
        let bed = profiles.build_volume().unwrap();
        // The models stand in the middle, or beside a tower on a small bed.
        let off = [
            x - bed.min[0] - bed.size[0] / 2.0,
            y - bed.min[1] - bed.size[1] / 2.0,
        ];
        let most = if loose || bed.size[0] > 200.0 {
            1.0
        } else {
            bed.size[0] / 2.0
        };
        assert!(off.iter().all(|by| by.abs() < most), "{x}, {y}");
        assert!(!seen.is_empty() || !cfg!(target_os = "linux"));
        if !single {
            live_settings_arrive(id, Path::new(program), &machine);
        }
    }
}

/// Slices a ramp and reads the settings back from the G-code.
fn live_settings_arrive(id: EngineId, program: &Path, machine: &str) {
    let sliced = |filaments: usize, settings: serde_json::Value| {
        let mut profiles = profiles(machine, filaments);
        profiles.tune(Tuning::default(), &[]).unwrap();
        profiles
            .override_settings(&serde_json::from_value(settings).unwrap())
            .unwrap();
        let scratch = Scratch::new().unwrap();
        let path = scratch.0.join("ramp.stl");
        fs::write(&path, ramp()).unwrap();
        let job = SliceJob {
            models: vec![JobModel {
                path,
                filament: None,
                transform: None,
            }],
            profiles: &profiles,
            plate: 0,
            arrange: None,
            orient: false,
            timeout: Duration::from_secs(300),
        };
        let output = scratch.0.join("done.gcode.3mf");
        let work = scratch.0.join("job");
        slice(id, program, &job, &work, &output, &|| false, &mut |_| {})
            .unwrap_or_else(|e| panic!("{}", e.from_engine(engine(id).name)));
        let package = fs::read(&output).unwrap();
        let (_, gcode) = crate::print3d::painted::extract_plate_gcode(&package)
            .unwrap()
            .unwrap();
        String::from_utf8(gcode).unwrap()
    };
    let gcode = sliced(
        1,
        json!({
            "supports": true, "supportStyle": "organic",
            "supportInterfaceLayers": 3, "infill": 100, "infillPattern": "gyroid",
            "elephantFoot": 0.15, "nozzleTemp": 215, "seam": "back",
        }),
    );
    for line in [
        "; support_type = tree(auto)",
        "; support_style = organic",
        "; support_interface_top_layers = 3",
        "; elefant_foot_compensation = 0.15",
        "; nozzle_temperature = 215",
        "; seam_position = back",
    ] {
        assert!(gcode.contains(line), "{line}");
    }

    let gcode = sliced(1, json!({"bedTemp": 0}));
    assert!(gcode.contains("; hot_plate_temp = 0"), "no cold bed");
    let heated = gcode.lines().find(|l| {
        let command = l.split(';').next().unwrap_or("").trim();
        let bed = command
            .strip_prefix("M140 S")
            .or_else(|| command.strip_prefix("M190 S"))
            .or_else(|| command.split_once("BED_TEMP=").map(|(_, t)| t));
        bed.is_some_and(|t| t.split(' ').next() != Some("0"))
    });
    assert_eq!(heated, None, "the cold bed is heated");

    let gcode = sliced(
        2,
        json!({"colorChanges": [{"z": 5, "filament": 2}], "infillPattern": "crosshatch", "ironing": "top"}),
    );
    assert!(gcode.contains("; sparse_infill_pattern = crosshatch"));
    assert!(
        gcode.lines().any(|l| l.trim() == "T1"),
        "no change to filament 2"
    );

    let gcode = sliced(
        1,
        json!({"adaptiveLayers": true, "supports": true, "supportStyle": "normal"}),
    );
    let heights: std::collections::BTreeSet<&str> = gcode
        .lines()
        .filter_map(|l| {
            l.strip_prefix(";HEIGHT:")
                .or(l.strip_prefix("; LAYER_HEIGHT: "))
        })
        .collect();
    assert!(heights.len() > 2, "{heights:?}");
}

/// A 20 mm block whose top slopes from 3 mm up to 12 mm.
fn ramp() -> Vec<u8> {
    let p = [
        [0, 0, 0],
        [20, 0, 0],
        [20, 20, 0],
        [0, 20, 0],
        [0, 0, 3],
        [20, 0, 12],
        [20, 20, 12],
        [0, 20, 3],
    ];
    let quads = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    let mut text = String::from("solid ramp\n");
    for [a, b, c, d] in quads {
        for t in [[a, b, c], [a, c, d]] {
            text.push_str("facet normal 0 0 0\nouter loop\n");
            for n in t {
                let [x, y, z] = p[n];
                text.push_str(&format!("vertex {x} {y} {z}\n"));
            }
            text.push_str("endloop\nendfacet\n");
        }
    }
    text.push_str("endsolid ramp\n");
    text.into_bytes()
}

/// A project with two plates, one part and filament on each.
#[test]
#[ignore = "requires NYX_TEST_SLICERS"]
fn live_engines_keep_a_projects_plates() {
    let programs = std::env::var("NYX_TEST_SLICERS").expect("NYX_TEST_SLICERS");
    for (id, program) in programs.split(';').map(|p| p.split_once('=').unwrap()) {
        let id: EngineId = serde_json::from_value(id.into()).unwrap();
        if matches!(id, EngineId::PrusaSlicer | EngineId::CuraEngine) {
            continue;
        }
        let mut bench = Bench::new(&[HYPER, HYPER], &[]);
        // The second plate stands a fifth of the bed beside the first.
        let places = [[300.0, 50.0], [450.0, 250.0]];
        let project = saved_project(&places, "", Some(&plates_of_one(2)));
        bench.add("plates.3mf", &project);
        let output = bench.scratch.0.join("done.gcode.3mf");
        let job = SliceJob {
            timeout: Duration::from_secs(300),
            ..bench.job()
        };
        let dir = bench.scratch.0.join("job");
        let program = Path::new(program);
        let plates = slice(id, program, &job, &dir, &output, &|| false, &mut |_| {})
            .unwrap_or_else(|e| panic!("{}", e.from_engine(engine(id).name)));
        let tools: Vec<Vec<u8>> = plates
            .iter()
            .map(|p| p.filaments.iter().map(|f| f.tool).collect())
            .collect();
        assert_eq!(tools, [[0], [1]]);
        let package = fs::read(&output).unwrap();
        for (plate, want) in [(1, (305.0, 55.0)), (2, (35.0, 255.0))] {
            let gcode = entry(&package, &format!("Metadata/plate_{plate}.gcode")).unwrap();
            let (x, y) = middle_of_outer_walls(&gcode);
            assert!(
                (x - want.0).abs() < 0.5 && (y - want.1).abs() < 0.5,
                "{plate}: {x}, {y}"
            );
        }
    }
}

/// Bands the AI set in the shared session, all the way to OrcaSlicer's
/// command line.
#[test]
fn a_four_color_banded_job_hands_orcaslicer_its_heights() {
    use crate::print3d::session::Session;
    let registry = ProfileRegistry::bundled().unwrap();
    let mut session = Session::new(&registry, K2);
    let request = json!({"settings": [{"key": "colorChanges", "why": "Four stripes.", "value": [
        {"z": 5.0, "filament": 2}, {"z": 10.4, "filament": 3}, {"z": 15.0, "filament": 4},
    ]}]});
    session
        .tune(&registry, serde_json::from_value(request).unwrap())
        .unwrap();
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    bench.profiles = session.ready(&registry).unwrap();
    let args = bench.args(EngineId::OrcaSlicer, &bench.job());
    let at = args
        .iter()
        .position(|a| a == "--load-custom-gcodes")
        .unwrap();
    assert_eq!(args[at + 1], "DIR/color-changes.json");
    let sent = fs::read(bench.scratch.0.join("job/color-changes.json")).unwrap();
    let sent: serde_json::Value = serde_json::from_slice(&sent).unwrap();
    assert_eq!(
        sent,
        json!({"mode": "MultiAsSingle", "gcodes": [
            {"print_z": 5.0, "type": "ToolChange", "extruder": 2, "color": "", "extra": ""},
            {"print_z": 10.4, "type": "ToolChange", "extruder": 3, "color": "", "extra": ""},
            {"print_z": 15.0, "type": "ToolChange", "extruder": 4, "color": "", "extra": ""},
        ]})
    );
}

#[test]
fn packing_a_sliced_project_replaces_old_gcode_instead_of_duplicating_it() {
    use std::collections::BTreeSet;
    use std::io::Cursor;

    let project = saved_project(&[[0.0, 0.0]], "", None);
    let scratch = Scratch::new().unwrap();
    let from = scratch.0.join("gcode");
    fs::create_dir_all(&from).unwrap();
    fs::write(from.join("plate_1.gcode"), b"G1 X9 ; fresh slice\n").unwrap();
    let output = scratch.0.join("out.gcode.3mf");
    pack::pack(&project, &from, &profiles(K2, 1), &output).unwrap();

    let bytes = fs::read(&output).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let mut names = Vec::new();
    for i in 0..archive.len() {
        names.push(archive.by_index(i).unwrap().name().unwrap().to_string());
    }
    let unique: BTreeSet<_> = names.iter().cloned().collect();
    assert_eq!(names.len(), unique.len(), "duplicate zip names: {names:?}");
    assert_eq!(
        names
            .iter()
            .filter(|n| n.eq_ignore_ascii_case("Metadata/plate_1.gcode"))
            .count(),
        1
    );
    let gcode = entry(&bytes, "Metadata/plate_1.gcode").unwrap();
    assert!(gcode.contains("fresh slice"), "{gcode}");
    assert!(!gcode.contains("an old slice"), "{gcode}");
    let info = entry(&bytes, "Metadata/slice_info.config").unwrap();
    assert!(info.contains("<plate>"), "{info}");
    assert_ne!(info, "<config/>");
    let leftovers: Vec<_> = fs::read_dir(&scratch.0)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|n| n.to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

/// Build a valid 3MF fixture like Creality Print 7.3.4's `Knife 2.3mf`.
fn creality_knife_3mf(cut_distance: &str, multicolor_gcode: bool) -> Vec<u8> {
    use std::io::Write;
    let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
</Types>"#;
    let base = saved_project(&[[130.0, 130.0]], "", None);
    let model = entry(&base, "3D/3dmodel.model")
        .unwrap()
        .replace("SomeSlicer-1.2", "Creality_Print-V7.3.4.6465");
    let start_gcode = if multicolor_gcode {
        "G28\nM190 S50\nM109 S220\n{if multicolor_method}G1 X10{endif}\n"
    } else {
        "G28\nM190 S50\nM109 S220\n"
    };
    let project_cfg = json!({
        "from": "project",
        "printer_settings_id": "Creality K2 0.4 nozzle",
        "print_settings_id": "0.20mm Standard @Creality K2 0.4 nozzle",
        "filament_settings_id": ["Generic PLA @Creality K2-all"],
        "retraction_distances_when_cut": [cut_distance],
        "filament_map_mode": "AutoForSaving",
        "curr_bed_type": "Epoxy Resin Plate",
        "flush_into_skeleton": "1",
        "machine_start_gcode": start_gcode,
    });
    let model_cfg = r#"<?xml version="1.0" encoding="UTF-8"?>
<config>
  <object id="1">
    <metadata key="name" value="Knife"/>
    <metadata key="extruder" value="1"/>
    <metadata type="object" key="wall_loops" value="5"/>
    <part id="1" subtype="normal_part">
      <metadata key="name" value="Knife_part"/>
    </part>
  </object>
  <plate>
    <metadata key="plater_id" value="1"/>
    <metadata key="plater_name" value=""/>
    <metadata key="locked" value="false"/>
    <model_instance>
      <metadata key="object_id" value="1"/>
      <metadata key="instance_id" value="0"/>
    </model_instance>
  </plate>
</config>"#;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in [
        ("[Content_Types].xml", content_types.to_string()),
        ("_rels/.rels", RELS.to_string()),
        ("3D/3dmodel.model", model),
        (
            "Metadata/project_settings.config",
            serde_json::to_string_pretty(&project_cfg).unwrap(),
        ),
        ("Metadata/creality.config", "<creality/>".to_string()),
        ("Metadata/model_settings.config", model_cfg.to_string()),
    ] {
        zip.start_file(name, opts).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn sanitizer_clamps_cut_distances_applies_enum_fallbacks_and_drops_unknown_keys() {
    for (input, want, changed) in [("30", "18", true), ("28", "18", true), ("18", "18", false)] {
        let mut map = serde_json::Map::new();
        map.insert("retraction_distances_when_cut".into(), json!([input]));
        map.insert(
            "change_filament_gcode".into(),
            json!("G1 E-{retraction_distances_when_cut[previous_extruder]}"),
        );
        let mut repairs = Vec::new();
        let did_change =
            sanitize::sanitize_map(EngineId::OrcaSlicer, &mut map, false, &mut repairs);
        assert_eq!(did_change, changed, "input={input}");
        assert_eq!(map["retraction_distances_when_cut"], json!([want]));
        if changed {
            assert_eq!(
                map["change_filament_gcode"],
                json!(format!("G1 E-{{{input}}}"))
            );
            assert_eq!(repairs.len(), 1);
            assert_eq!(
                sanitize::format_repair_note(&repairs).as_deref(),
                Some(
                    format!(
                        "Adjusted 1 setting for the slicer: retraction distance when cut {input} → 18 mm"
                    )
                    .as_str()
                )
            );
        } else {
            assert!(repairs.is_empty());
            assert_eq!(sanitize::format_repair_note(&repairs), None);
        }
    }

    // Multi-extruder profile with distinct per-extruder cut distances keeps each
    // extruder's configured distance in `change_filament_gcode` rather than
    // collapsing every slot to the first out-of-range value.
    let mut multi = serde_json::Map::new();
    multi.insert("retraction_distances_when_cut".into(), json!(["12", "30"]));
    multi.insert(
        "change_filament_gcode".into(),
        json!("G1 E-{retraction_distances_when_cut[previous_extruder]}\nM8200 R E-[retraction_distances_when_cut[previous_extruder]]"),
    );
    let mut multi_repairs = Vec::new();
    assert!(sanitize::sanitize_map(
        EngineId::OrcaSlicer,
        &mut multi,
        false,
        &mut multi_repairs
    ));
    assert_eq!(multi["retraction_distances_when_cut"], json!(["12", "18"]));
    assert_eq!(
        multi["change_filament_gcode"],
        json!("G1 E-{(previous_extruder == 0 ? 12 : 30)}\nM8200 R E-{(previous_extruder == 0 ? 12 : 30)}")
    );
    assert_eq!(
        sanitize::format_repair_note(&multi_repairs).as_deref(),
        Some("Adjusted 1 setting for the slicer: retraction distance when cut 30 → 18 mm")
    );

    let mut map = serde_json::Map::new();
    map.insert("filament_map_mode".into(), json!("AutoForSaving"));
    map.insert("curr_bed_type".into(), json!("Epoxy Resin Plate"));
    map.insert("flush_into_skeleton".into(), json!("1"));
    map.insert("renamed_from".into(), json!("Old Preset"));
    let mut repairs = Vec::new();
    assert!(sanitize::sanitize_map(
        EngineId::OrcaSlicer,
        &mut map,
        true,
        &mut repairs
    ));
    assert_eq!(map["filament_map_mode"], json!("Auto For Flush"));
    assert_eq!(map["curr_bed_type"], json!("High Temp Plate"));
    assert!(!map.contains_key("flush_into_skeleton"));
    assert!(!map.contains_key("renamed_from"));
    let keys: Vec<&str> = repairs.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(
        keys,
        ["flush_into_skeleton", "filament_map_mode", "curr_bed_type"]
    );
}

#[test]
fn passthrough_and_foreign_3mfs_are_both_sanitized_without_touching_originals() {
    // 1. Foreign Creality Print 7.3.4 3MF rebuilds via project(), stripping creality.config
    // and foreign custom G-code while keeping geometry, plates and per-object overrides.
    let knife = creality_knife_3mf("30", true);
    let mut bench = Bench::new(&[HYPER], &[]);
    bench.add("Knife 2.3mf", &knife);
    let dir = bench.scratch.0.join("job-foreign");
    fs::create_dir_all(&dir).unwrap();
    let plan = adapter(EngineId::OrcaSlicer)
        .plan(&bench.job(), Path::new("engine"), &dir)
        .unwrap();
    assert_eq!(fs::read(&bench.models[0].path).unwrap(), knife);
    let rebuilt = fs::read(dir.join("job.3mf")).unwrap();
    assert_eq!(entry(&rebuilt, "Metadata/creality.config"), None);
    let model = entry(&rebuilt, "3D/3dmodel.model").unwrap();
    assert!(model.contains(r#"<metadata name="Application">OrcaSlicer-2.5.4</metadata>"#));
    let parts = entry(&rebuilt, "Metadata/model_settings.config").unwrap();
    assert!(parts.contains(r#"key="wall_loops" value="5""#), "{parts}");
    let settings: serde_json::Value =
        serde_json::from_str(&entry(&rebuilt, "Metadata/project_settings.config").unwrap())
            .unwrap();
    assert!(!settings["machine_start_gcode"]
        .as_str()
        .unwrap_or_default()
        .contains("multicolor_method"));
    assert!(plan
        .repairs
        .iter()
        .any(|r| r.key == "retraction_distances_when_cut"
            && r.old_value == "30"
            && r.new_value == "18 mm"));

    // 2. Native OrcaSlicer 3MF on pass-through path with embedded 30 + AutoForSaving
    // writes a sanitized copy in `dir` and leaves the user's file untouched.
    let mut native = creality_knife_3mf("30", false);
    let orca_model = entry(&native, "3D/3dmodel.model")
        .unwrap()
        .replace("Creality_Print-V7.3.4.6465", "OrcaSlicer-2.5.4");
    native = repack(&native, "3D/3dmodel.model", &orca_model);
    // Remove creality.config so it is a pure native OrcaSlicer 3MF.
    let clean_native = {
        use std::io::Write;
        let mut src = zip::ZipArchive::new(std::io::Cursor::new(&native)).unwrap();
        let mut dst = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for i in 0..src.len() {
            let f = src.by_index_raw(i).unwrap();
            if f.name().unwrap() != "Metadata/creality.config" {
                dst.raw_copy_file(f).unwrap();
            }
        }
        let _ = Write::flush(&mut dst);
        dst.finish().unwrap().into_inner()
    };
    let mut bench2 = Bench::new(&[HYPER], &[]);
    bench2.add("native.3mf", &clean_native);
    let dir2 = bench2.scratch.0.join("job-native");
    fs::create_dir_all(&dir2).unwrap();
    let plan2 = adapter(EngineId::OrcaSlicer)
        .plan(&bench2.job(), Path::new("engine"), &dir2)
        .unwrap();
    assert_eq!(fs::read(&bench2.models[0].path).unwrap(), clean_native);
    let copy = fs::read(dir2.join("sanitized-0.3mf")).unwrap();
    let copy_cfg: serde_json::Value =
        serde_json::from_str(&entry(&copy, "Metadata/project_settings.config").unwrap()).unwrap();
    assert_eq!(copy_cfg["retraction_distances_when_cut"], json!(["18"]));
    assert_eq!(copy_cfg["filament_map_mode"], json!("Auto For Flush"));
    assert!(plan2
        .repairs
        .iter()
        .any(|r| r.key == "retraction_distances_when_cut"));
}

#[test]
fn error_parser_and_last_words_keep_param_and_custom_gcode_detail_lines() {
    let windows_out = "Slic3r::CLI::run found error, exit\nParam values in 3mf/config error:\nretraction_distances_when_cut: 30 not in range [10, 18]\n";
    let words = run::last_words(windows_out).unwrap();
    assert!(
        words.contains("retraction_distances_when_cut: 30 not in range [10, 18]"),
        "{words}"
    );
    let why = run::reason(windows_out).unwrap();
    assert!(
        why.contains("retraction_distances_when_cut: 30 not in range [10, 18]"),
        "{why}"
    );

    let linux_out = "warning: /home/user/Knife 2.3mf: value \"AutoForSaving\" for filament_map_mode is not valid, using \"Auto For Flush\" instead\nParam values in 3mf/config error: \nretraction_distances_when_cut: 30 not in range [10, 18]\nrun found error, return -18, exit...\n";
    let issues = sanitize::parse_slicer_issues(linux_out);
    assert_eq!(
        issues,
        vec![
            sanitize::SlicerIssue::InvalidValue {
                key: "filament_map_mode".into(),
                value: "AutoForSaving".into(),
                fallback: Some("Auto For Flush".into()),
                is_warning: true,
            },
            sanitize::SlicerIssue::OutOfRange {
                key: "retraction_distances_when_cut".into(),
                value: "30".into(),
                min: 10.0,
                max: 18.0,
            },
        ]
    );
    let readable = sanitize::format_readable_error(
        "OrcaSlicer",
        &SliceError::Failed {
            detail: words.clone(),
        },
        Some(linux_out),
    );
    assert_eq!(
        readable,
        "The slicer rejected 'Retraction distance when cut' = 30 mm. It allows 10 to 18 mm."
    );

    let gcode_out = "Failed to generate G-code for invalid custom G-code.\n\nmachine_start_gcode Parsing error at line 4: Not a variable name\n{if multicolor_method}G1 X10{endif}\n    ^\n\nPlease check the custom G-code or use the default custom G-code.\nrun found error, return -100, exit...\n";
    let gcode_words = run::last_words(gcode_out).unwrap();
    assert!(
        gcode_words.contains("machine_start_gcode Parsing error at line 4: Not a variable name"),
        "{gcode_words}"
    );
    assert!(
        gcode_words.contains("{if multicolor_method}G1 X10{endif}"),
        "{gcode_words}"
    );
    let gcode_readable = sanitize::format_readable_error(
        "OrcaSlicer",
        &SliceError::Failed {
            detail: gcode_words,
        },
        Some(gcode_out),
    );
    assert_eq!(
        gcode_readable,
        "The slicer rejected custom G-code in 'Machine start G-code' at line 4: Not a variable name — {if multicolor_method}G1 X10{endif}."
    );
}

#[cfg(target_os = "linux")]
#[test]
fn validation_failure_retries_at_most_once_and_preserves_full_details_when_unrepairable() {
    use std::os::unix::fs::PermissionsExt;
    let screen = Screen {
        present: true,
        xvfb: None,
    };

    // 1. Retry succeeds on the second call once `wall_loops` is clamped into [1, 20].
    let mut bench = Bench::new(&[HYPER], &[[20.0; 3]]);
    bench
        .profiles
        .process
        .insert("wall_loops".into(), json!("99"));
    let calls = bench.scratch.0.join("calls");
    let program = bench.scratch.0.join("orca-retry-ok");
    let script = format!(
        r##"#!/usr/bin/env python3
import json, pathlib, sys, zipfile
calls = pathlib.Path({calls:?})
n = int(calls.read_text()) + 1 if calls.exists() else 1
calls.write_text(str(n))
args = sys.argv[1:]
settings = args[args.index("--load-settings") + 1].split(";")
proc = json.loads(pathlib.Path(settings[1]).read_text())
if int(proc["wall_loops"]) > 20:
    sys.stderr.write("Param values in 3mf/config error:\nwall_loops: " + str(proc["wall_loops"]) + " not in range [1, 20]\n")
    sys.stdout.write("Slic3r::CLI::run found error, exit\n")
    sys.exit(238)
out_dir = pathlib.Path(args[args.index("--outputdir") + 1])
out_file = out_dir / args[args.index("--export-3mf") + 1]
with zipfile.ZipFile(out_file, "w") as z:
    z.writestr("Metadata/plate_1.gcode", "; total layer number: 10\nG1 X1 E1\n")
    z.writestr("Metadata/slice_info.config", '<config><plate><metadata key="index" value="1"/><metadata key="prediction" value="120"/><metadata key="weight" value="2.50"/><filament id="1" type="PLA" color="#F2754E" used_m="0.80" used_g="2.50"/></plate></config>')
"##
    );
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let done = slice_on_detailed(
        &screen,
        EngineId::OrcaSlicer,
        &program,
        &bench.job(),
        &bench.scratch.0.join("job-ok"),
        &bench.scratch.0.join("done.gcode.3mf"),
        &|| false,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(fs::read_to_string(&calls).unwrap(), "2");
    assert_eq!(done.plates.len(), 1);
    assert_eq!(
        done.repair_note.as_deref(),
        Some("Adjusted 1 setting for the slicer: walls 99 → 20")
    );

    // 2. Unrepairable parameter failure retries once (2 total runs, never loops)
    // and surfaces readable error + full raw stderr.
    let calls_fail = bench.scratch.0.join("calls-fail");
    let program_fail = bench.scratch.0.join("orca-retry-fail");
    let fail_script = format!(
        r#"#!/usr/bin/env python3
import pathlib, sys
calls = pathlib.Path({calls_fail:?})
n = int(calls.read_text()) + 1 if calls.exists() else 1
calls.write_text(str(n))
sys.stderr.write("Param values in 3mf/config error:\nretraction_distances_when_cut: 30 not in range [10, 18]\n")
sys.stdout.write("Slic3r::CLI::run found error, exit\n")
sys.exit(238)
"#
    );
    fs::write(&program_fail, fail_script).unwrap();
    fs::set_permissions(&program_fail, fs::Permissions::from_mode(0o755)).unwrap();
    let failed = slice_on_detailed(
        &screen,
        EngineId::OrcaSlicer,
        &program_fail,
        &bench.job(),
        &bench.scratch.0.join("job-fail"),
        &bench.scratch.0.join("never.gcode.3mf"),
        &|| false,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(fs::read_to_string(&calls_fail).unwrap(), "2");
    assert_eq!(
        failed.readable("OrcaSlicer"),
        "The slicer rejected 'Retraction distance when cut' = 30 mm. It allows 10 to 18 mm."
    );
    let raw = failed.raw_output.unwrap();
    assert!(raw.contains("Param values in 3mf/config error:"), "{raw}");
    assert!(
        raw.contains("retraction_distances_when_cut: 30 not in range [10, 18]"),
        "{raw}"
    );
}

/// Real OrcaSlicer 2.5.4 CLI integration test on a Creality Print 7.3.4 K2 0.4
/// 3MF with `retraction_distances_when_cut = 30`, `filament_map_mode = AutoForSaving`,
/// and `{if multicolor_method}` custom G-code. Runs automatically whenever
/// `NYX_TEST_ORCA_BIN` is set or OrcaSlicer is installed on the host.
#[test]
fn orcaslicer_cli_slices_creality_print_73_3mf_with_multicolor_gcode_and_cut_30() {
    let Some(program) = std::env::var_os("NYX_TEST_ORCA_BIN")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            let host = crate::print3d::engines::detect::Host::current()?;
            let cfg = crate::paths::config_dir();
            crate::print3d::engines::resolve(&cfg, &host, EngineId::OrcaSlicer).map(|r| r.path)
        })
    else {
        return;
    };

    for machine in ["Creality K2 0.4 nozzle", K2] {
        let scratch = Scratch::new().unwrap();
        let knife_bytes = creality_knife_3mf("30", true);
        let model_path = scratch.0.join("Knife 2.3mf");
        fs::write(&model_path, &knife_bytes).unwrap();
        let resolved = profiles(machine, 1);
        let job = SliceJob {
            models: vec![JobModel {
                path: model_path.clone(),
                filament: None,
                transform: None,
            }],
            profiles: &resolved,
            plate: 0,
            arrange: None,
            orient: false,
            timeout: Duration::from_secs(180),
        };
        let out = scratch.0.join("Knife 2-sliced.gcode.3mf");
        let outcome = slice_detailed(
            EngineId::OrcaSlicer,
            &program,
            &job,
            &scratch.0.join("job"),
            &out,
            &|| false,
            &mut |_| {},
        )
        .unwrap_or_else(|f| {
            panic!(
                "{machine}: {} ({:?})",
                f.readable("OrcaSlicer"),
                f.raw_output
            )
        });

        assert_eq!(fs::read(&model_path).unwrap(), knife_bytes);
        assert_eq!(outcome.plates.len(), 1);
        assert!(outcome.plates[0].layers.unwrap_or(0) >= 40);
        assert!(outcome.plates[0].prediction_s.unwrap_or(0.0) > 10.0);
        assert!(outcome
            .repairs
            .iter()
            .any(|r| r.key == "retraction_distances_when_cut"
                && r.old_value == "30"
                && r.new_value == "18 mm"));
        assert!(outcome
            .repair_note
            .as_deref()
            .unwrap_or_default()
            .contains("retraction distance when cut 30 → 18 mm"));

        let sliced_bytes = fs::read(&out).unwrap();
        let gcode = entry(&sliced_bytes, "Metadata/plate_1.gcode").unwrap();
        assert!(!gcode.contains("multicolor_method"));
        let layer2 = gcode.split(";LAYER_CHANGE").nth(2).unwrap_or_default();
        let inner = layer2
            .split(";TYPE:Inner wall")
            .nth(1)
            .and_then(|s| s.split(";TYPE:").next())
            .unwrap_or_default();
        let inner_extrusions = inner
            .lines()
            .filter(|l| l.starts_with("G1 ") && l.contains(" E"))
            .count();
        assert_eq!(
            inner_extrusions, 16,
            "{machine}: per-object wall_loops=5 override should produce 4 inner wall loops (16 moves)"
        );
    }
}

#[test]
fn a_managed_creality_print_plans_for_the_version_in_its_folder() {
    let bench = Bench::new(&[HYPER], &[[10.0; 3]]);
    let installs: [(&str, &[u8]); 2] = [
        ("CrealityPrint.AppImage", b"\x7fELF\0\0\0\0AI\x02"),
        (
            "Creality Print.app/Contents/MacOS/CrealityPrint",
            b"\0\0\0\0",
        ),
    ];
    for (folder, stamp) in [("8.0.0-1", "V8.0.0.0"), ("7.3.0-1", "V7.0.0.0")] {
        for (file, body) in installs {
            let program = bench
                .scratch
                .0
                .join("bin/slicers/creality-print")
                .join(folder)
                .join(file);
            fs::create_dir_all(program.parent().unwrap()).unwrap();
            fs::write(&program, body).unwrap();
            let dir = bench.scratch.0.join("managed-plan");
            adapter(EngineId::CrealityPrint)
                .plan(&bench.job(), &program, &dir)
                .unwrap();
            let model = entry(&fs::read(dir.join("job.3mf")).unwrap(), "3D/3dmodel.model").unwrap();
            let want = format!(r#"<metadata name="Application">Creality_Print {stamp}</metadata>"#);
            assert!(model.contains(&want), "{folder}/{file}: {model}");
        }
    }
}

#[test]
fn creality_print_8_plans_print_lab_and_hardened_73_3mf() {
    // Creality Print 8.0 reads the version from the program path / tag and
    // writes Application Creality_Print V8.0.0.0 (V7.0.0.0 is rejected).
    let program = Path::new("CrealityPrint-V8.0.0.7738-x86_64-Release.AppImage");
    let mut bench = Bench::new(&[HYPER, GENERIC], &[[12.0; 3], [10.0; 3]]);
    bench.models[1].filament = Some(2);
    let mut repairs = Vec::new();
    let exported = job::project_for_engine(
        EngineId::CrealityPrint,
        &bench.job(),
        "Creality_Print V8.0.0.0",
        &mut repairs,
    )
    .unwrap();
    let model = entry(&exported.package, "3D/3dmodel.model").unwrap();
    assert!(model.contains(r#"<metadata name="Application">Creality_Print V8.0.0.0</metadata>"#));
    let dir = bench.scratch.0.join("creality-8-plan");
    fs::create_dir_all(&dir).unwrap();
    let plan = adapter(EngineId::CrealityPrint)
        .plan(&bench.job(), program, &dir)
        .unwrap();
    assert_eq!(plan.args[0], "--cli");
    assert!(dir.join("job.3mf").is_file());
    let planned = fs::read(dir.join("job.3mf")).unwrap();
    let planned_model = entry(&planned, "3D/3dmodel.model").unwrap();
    assert!(
        planned_model.contains(r#"<metadata name="Application">Creality_Print V8.0.0.0</metadata>"#),
        "{planned_model}"
    );
    let settings: serde_json::Value =
        serde_json::from_str(&entry(&planned, "Metadata/project_settings.config").unwrap())
            .unwrap();
    assert!(!settings.as_object().unwrap().contains_key("flush_multiplier"));
    assert!(!settings
        .as_object()
        .unwrap()
        .contains_key("adaptive_pressure_advance"));
    assert!(!settings
        .as_object()
        .unwrap()
        .contains_key("internal_bridge_fan_speed"));

    // A Creality Print 7.3.4 3MF with AutoForSaving is accepted for planning;
    // 7.3.4 hardening still maps the enum fallback for Creality Print 8.
    let knife = creality_knife_3mf("18", true);
    let mut foreign = Bench::new(&[HYPER], &[]);
    foreign.add("Knife.3mf", &knife);
    let dir2 = foreign.scratch.0.join("creality-8-knife");
    fs::create_dir_all(&dir2).unwrap();
    let plan2 = adapter(EngineId::CrealityPrint)
        .plan(&foreign.job(), program, &dir2)
        .unwrap();
    assert_eq!(plan2.args[0], "--cli");
    assert!(
        plan2
            .repairs
            .iter()
            .any(|r| r.key == "filament_map_mode" && r.new_value == "Auto For Flush"),
        "Creality 8 plans still apply 7.3.4 filament_map_mode hardening: {:?}",
        plan2.repairs
    );
}

/// Live K2 Plus CFS 4-slot slice on Creality Print 8.0 with Auto-Tune overrides.
#[test]
#[ignore = "requires NYX_TEST_CREALITY_BIN"]
fn live_creality_print_8_k2_plus_four_slot_autotune_slice() {
    let program = PathBuf::from(std::env::var("NYX_TEST_CREALITY_BIN").expect("NYX_TEST_CREALITY_BIN"));
    let filaments = [HYPER, GENERIC, HYPER, GENERIC];
    let mut bench = Bench::new(&filaments, &[[10.0; 3], [8.0; 3], [8.0; 3], [8.0; 3]]);
    for (i, model) in bench.models.iter_mut().enumerate() {
        model.filament = Some(i + 1);
    }
    let tuning = Tuning {
        purpose: Purpose::Functional,
        supports: false,
        brim: true,
        ..Tuning::default()
    };
    // Slot 0 measured PA; others Auto-Tune defaults. Self-test stays on except
    // the measured-PA filament path (job-level Off when any measured PA).
    bench
        .profiles
        .tune(tuning, &[Some(0.042), None, None, None])
        .unwrap();
    bench
        .profiles
        .override_settings_for(
            crate::print3d::profiles::EngineTarget::pinned(EngineId::CrealityPrint),
            &serde_json::from_value(json!({
                "wallGenerator": "arachne",
                "bridgeSpeed": 28,
                "bridgeFan": 80,
                "filamentFlowRatio": 0.97,
                "infill": 15
            }))
            .unwrap(),
        )
        .unwrap();
    let output = bench.scratch.0.join("done.gcode.3mf");
    let work = bench.scratch.0.join("job");
    let plates = slice(
        EngineId::CrealityPrint,
        &program,
        &bench.job(),
        &work,
        &output,
        &|| false,
        &mut |_| {},
    )
    .unwrap_or_else(|e| panic!("{}", e.from_engine(engine(EngineId::CrealityPrint).name)));
    assert_eq!(plates.len(), 1);
    let plate = &plates[0];
    assert_eq!(plate.filaments.len(), 4, "CFS four slots: {plate:?}");
    assert!(plate.prediction_s.unwrap() > 30.0);
    assert_eq!(plate.lengths_mm.len(), 4);
    let package = fs::read(&output).unwrap();
    let (_, gcode) = crate::print3d::painted::extract_plate_gcode(&package)
        .unwrap()
        .unwrap();
    let gcode = String::from_utf8(gcode).unwrap();
    let proof = PathBuf::from("/opt/cursor/artifacts/creality8-four-slot-proof.gcode");
    fs::write(&proof, &gcode).unwrap();
    fs::write(
        "/opt/cursor/artifacts/creality8-four-slot-package.gcode.3mf",
        &package,
    )
    .unwrap();
    eprintln!("wrote proof gcode ({} bytes)", gcode.len());
    for line in gcode.lines().take(40) {
        eprintln!("| {line}");
    }
    assert!(
        gcode.contains("generated by Creality_Print V8."),
        "missing Creality Print 8 header"
    );
    assert!(
        gcode.contains("SET_PRESSURE_ADVANCE ADVANCE=0.042")
            || gcode.contains("; pressure_advance = 0.042"),
        "measured PA override missing"
    );
    assert!(
        gcode.contains("; wall_generator = arachne") || gcode.contains("; wall_generator = Arachne"),
        "wallGenerator override missing"
    );
    assert!(
        gcode.contains("; bridge_speed = 28") || gcode.contains("; bridge_speed = 28,"),
        "bridgeSpeed override missing"
    );
    assert!(
        gcode.contains("; sparse_infill_density = 15%")
            || gcode.contains("; sparse_infill_density = 15"),
        "infill override missing"
    );
    // Multi-slot tool changes prove CFS 4-slot routing; per-slot gram parse
    // for the ledger/Vision path is a separate PR.
    for tool in ["T0", "T1", "T2", "T3"] {
        assert!(
            gcode.lines().any(|l| l.trim() == tool),
            "missing tool change {tool}"
        );
    }
    let facts = crate::creality::JobFacts::from_gcode(gcode.as_bytes())
        .unwrap()
        .unwrap();
    assert!(facts.manual_pa);
    assert_eq!(facts.tools.len(), 4);
}
