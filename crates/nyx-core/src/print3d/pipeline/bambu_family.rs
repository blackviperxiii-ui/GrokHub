//! Creality Print, OrcaSlicer and Bambu Studio. They share a project format and
//! many flags, but each trusts and ignores different parts of both. What is
//! written here was seen on Creality Print 7.3.3, OrcaSlicer 2.5.4 and Bambu
//! Studio 02.09.

use std::ffi::OsString;
use std::fs;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::super::engines::{detect, CREALITY_CLI};
use super::super::profiles::{ColorChange, ResolvedProfiles};
use super::super::slicer::{build_cli_args, SliceRequest};
use super::gcode::{render, Names, Part};
use super::job::project;
use super::layers;
use super::settings::{plain, text, Settings};
use super::{invalid, JobModel, Output, Plan, SliceEngine, SliceError, SliceJob, NO_ORIENT};

fn args(list: &[&str]) -> Vec<OsString> {
    list.iter().map(OsString::from).collect()
}

fn make(dir: &Path) -> Result<(), SliceError> {
    fs::create_dir_all(dir).map_err(|e| invalid(e.to_string()))
}

fn save(path: &Path, bytes: &[u8]) -> Result<(), SliceError> {
    fs::write(path, bytes).map_err(|e| invalid(e.to_string()))
}

/// Its command line has no flags to arrange, orient, assign
/// filaments or pack a 3MF, so the job file says all of it.
pub(super) struct CrealityPrint;

/// The name and version a Creality Print project carries. With any other name
/// it moves every model to the middle and joins the plates without a word, and
/// it calls older versions unsupported.
const CREALITY_PROJECT: &str = "Creality_Print V7.0.0.0";

impl SliceEngine for CrealityPrint {
    fn plan(&self, job: &SliceJob<'_>, _program: &Path, dir: &Path) -> Result<Plan, SliceError> {
        if job.orient {
            return Err(invalid(format!("Creality Print {NO_ORIENT}")));
        }
        let project = project(job, CREALITY_PROJECT)?;
        let (input, out) = (dir.join("job.3mf"), dir.join("out"));
        make(&out)?;
        save(&input, &project.package)?;
        // `--cli` comes first: without it the window opens. Without
        // `--need-gcode-file` it slices and then deletes the G-code.
        let mut args = args(&[
            CREALITY_CLI,
            "--slice",
            &job.plate.to_string(),
            "--need-gcode-file",
        ]);
        args.push("--outputdir".into());
        args.push(out.clone().into());
        args.push("--datadir".into());
        args.push(dir.join("data").into());
        args.push(input.into());
        Ok(Plan {
            args,
            pipe_at: Some(1),
            output: Output::Gcode {
                dir: out,
                project: project.package,
            },
        })
    }
}

pub(super) struct OrcaSlicer;

/// `--strict` came with 2.5, and older versions stop at a flag they don't know.
fn takes_strict(program: &Path) -> bool {
    detect::version_on_disk(program).is_some_and(|version| version >= (2, 5))
}

/// `--strict` turns the warning about missing supports into a failed slice.
/// With supports turned off, the person already chose to print without them.
fn builds_supports(profiles: &ResolvedProfiles) -> bool {
    text(&profiles.process, "enable_support").is_some_and(|on| on == "1")
}

impl SliceEngine for OrcaSlicer {
    fn plan(&self, job: &SliceJob<'_>, program: &Path, dir: &Path) -> Result<Plan, SliceError> {
        let profiles = ResolvedProfiles {
            machine: within_limits(&job.profiles.machine),
            ..job.profiles.clone()
        };
        let job = &SliceJob {
            models: job.models.clone(),
            profiles: &profiles,
            ..*job
        };
        let mut request = SliceRequest {
            output_3mf: "sliced.gcode.3mf".into(),
            output_dir: Some(dir.join("out")),
            plate: job.plate,
            arrange: Some(job.arranges()),
            orient: job.orient.then_some(true),
            strict: takes_strict(program) && builds_supports(job.profiles),
            ..SliceRequest::default()
        };
        make(&dir.join("out"))?;
        if let Some(bands) = profiles.color_changes.as_ref().filter(|b| !b.is_empty()) {
            let path = dir.join("color-changes.json");
            save(&path, &color_changes(bands)?)?;
            request.custom_gcodes = Some(path);
        }
        if job.placed()
            || profiles.adaptive_layers == Some(true)
            || (job.models.iter().any(JobModel::is_3mf)
                && !layers::turned_off(&profiles).is_empty())
            || job.models.iter().any(|m| m.filament.is_some())
        {
            // It takes a filament per STL only, so any mix goes into a project.
            let project = project(job, "OrcaSlicer-2.5.4")?;
            let input = dir.join("job.3mf");
            save(&input, &project.package)?;
            // The models already stand where the prime tower leaves them room.
            request.arrange = Some(job.orient);
            request.datadir = Some(dir.join("data"));
            request.inputs = vec![input];
        } else {
            request.inputs = job.models.iter().map(|m| m.path.clone()).collect();
            job.profiles
                .prepare_slice(&mut request, &dir.join("profiles"))
                .map_err(invalid)?;
        }
        Ok(Plan {
            args: build_cli_args(&request)?,
            pipe_at: Some(0),
            output: Output::Package(dir.join("out/sliced.gcode.3mf")),
        })
    }
}

/// The heights to change filament at, as OrcaSlicer's `--load-custom-gcodes`
/// reads them. Seen on 2.5.4: without the mode, or with the type as a number,
/// it slices on without a single change.
fn color_changes(bands: &[ColorChange]) -> Result<Vec<u8>, SliceError> {
    let changes: Vec<Value> = bands
        .iter()
        .map(|change| {
            json!({
                "print_z": change.z,
                "type": "ToolChange",
                "extruder": change.filament,
                "color": "",
                "extra": "",
            })
        })
        .collect();
    serde_json::to_vec(&json!({"mode": "MultiAsSingle", "gcodes": changes}))
        .map_err(|e| invalid(e.to_string()))
}

pub(super) struct BambuStudio;

/// It trusts plates, positions and presets only from its own projects, and
/// calls much older ones unsupported.
const BAMBU_PROJECT: &str = "BambuStudio-02.00.00.00";

impl SliceEngine for BambuStudio {
    fn plan(&self, job: &SliceJob<'_>, _program: &Path, dir: &Path) -> Result<Plan, SliceError> {
        let mut process = job.profiles.process.clone();
        let settings = Settings::new(job.profiles)?;
        for (key, value) in &mut process {
            // It reads `105%` as 105 mm.
            if key.ends_with("line_width") && value.as_str().is_some_and(|v| v.ends_with('%')) {
                *value = json!(plain(settings.width(key)));
            }
        }
        for key in [
            "wall_filament",
            "sparse_infill_filament",
            "solid_infill_filament",
        ] {
            // Here 1 prints everything with the first filament, and 0 leaves
            // it to each part. The other two slicers read 1 as "each part".
            if text(&process, key).as_deref() == Some("1") {
                process.insert(key.into(), json!("0"));
            }
        }
        let profiles = ResolvedProfiles {
            machine: bambu_machine(&job.profiles.machine),
            process,
            filaments: bambu_filaments(job)?,
            ..job.profiles.clone()
        };
        let job = SliceJob {
            models: job.models.clone(),
            profiles: &profiles,
            ..*job
        };
        let project = project(&job, BAMBU_PROJECT)?;
        let (input, out) = (dir.join("job.3mf"), dir.join("out"));
        make(&out)?;
        save(&input, &project.package)?;
        // It crashes without filament files, whatever the project says.
        let mut files = Vec::new();
        for (n, (filament, color)) in profiles.filaments.iter().zip(project.colors).enumerate() {
            let mut filament = filament.clone();
            filament.insert("filament_colour".into(), json!([color]));
            let path = dir.join(format!("filament-{n}.json"));
            let data = serde_json::to_vec_pretty(&filament).map_err(|e| invalid(e.to_string()))?;
            save(&path, &data)?;
            files.push(path.to_string_lossy().into_owned());
        }
        let place: &[&str] = if job.orient {
            &["--orient=1", "--arrange=1"]
        } else {
            &["--arrange=0"]
        };
        let mut args = args(&["--slice", &job.plate.to_string()]);
        args.extend(place.iter().map(OsString::from));
        // The project's version is a fixed one, which may be ahead of a build.
        args.push("--allow-newer-file=1".into());
        args.push("--load-filaments".into());
        args.push(files.join(";").into());
        args.push("--datadir".into());
        args.push(dir.join("data").into());
        args.push("--outputdir".into());
        args.push(out.clone().into());
        args.push("--export-3mf".into());
        args.push("sliced.gcode.3mf".into());
        args.push(input.into());
        Ok(Plan {
            args,
            pipe_at: Some(0),
            output: Output::Package(out.join("sliced.gcode.3mf")),
        })
    }
}

/// OrcaSlicer and Bambu Studio refuse to retract more than 18 mm before a cut
/// from the command line, though presets they ship ask for more. The printer's
/// own G-code keeps the length it was written for.
fn within_limits(machine: &Map<String, Value>) -> Map<String, Value> {
    const CUT: &str = "retraction_distances_when_cut";
    let mut out = machine.clone();
    let Some(length) = text(machine, CUT) else {
        return out;
    };
    if length.parse::<f64>().is_ok_and(|mm| mm > 18.0) {
        if let Some(gcode) = text(machine, "change_filament_gcode") {
            let gcode = gcode.replace(&format!("{CUT}[previous_extruder]"), &length);
            out.insert("change_filament_gcode".into(), json!(gcode));
        }
        out.insert(CUT.into(), json!(["18"]));
    }
    out
}

/// The printer in words Bambu Studio knows.
fn bambu_machine(machine: &Map<String, Value>) -> Map<String, Value> {
    let mut out = within_limits(machine);
    if text(machine, "gcode_flavor").as_deref() == Some("marlin2") {
        // Marlin 2 still reads the commands of the one before it.
        out.insert("gcode_flavor".into(), json!("marlin"));
    }
    if let Some(end) = text(machine, "machine_end_gcode") {
        // The print ends at its highest layer.
        out.insert(
            "machine_end_gcode".into(),
            json!(end.replace("position[2]", "max_layer_z")),
        );
    }
    out
}

/// The job's filaments with colors, and with start G-code Bambu Studio reads.
/// It knows neither the layer height nor the position there, which Creality's
/// presets use to tell the first layer from the rest; it does know the number
/// of the layer.
fn bambu_filaments(job: &SliceJob<'_>) -> Result<Vec<Map<String, Value>>, SliceError> {
    const FIRST_LAYER: [&str; 3] = [
        "layer_z > first_layer_height",
        "layer_z > initial_layer_print_height",
        "position[2] > first_layer_height",
    ];
    let mut out = job.profiles.filaments.clone();
    let single = out.len() == 1;
    for filament in &mut out {
        let Some(mut start) = text(filament, "filament_start_gcode") else {
            continue;
        };
        if single {
            // It runs once, before the first layer, so nothing is left to ask.
            let settings = Settings::new(job.profiles)?;
            // Filament G-code never asks about the part itself.
            let part = Part {
                min: [0.0; 3],
                max: [0.0; 3],
                now_ms: 0,
            };
            let names = Names::new(&settings, &part);
            start = render(&start, &names).map_err(|why| {
                invalid(format!("the filament's start G-code can't be read: {why}"))
            })?;
        }
        for condition in FIRST_LAYER {
            start = start.replace(condition, "layer_num > 0");
        }
        if start.contains("layer_z") || start.contains("position[") {
            let name = text(filament, "name").unwrap_or_default();
            return Err(invalid(format!(
                "Bambu Studio can't read the start G-code of {name}. Choose another filament, or Creality Print or OrcaSlicer in Settings"
            )));
        }
        filament.insert("filament_start_gcode".into(), json!([start]));
    }
    if !single {
        // Slots with one name count as one filament, which loses the prime
        // tower between two colors of the same preset.
        for (n, filament) in out.iter_mut().enumerate() {
            let name = text(filament, "name").unwrap_or_default();
            filament.insert("name".into(), json!(format!("{name} #{}", n + 1)));
        }
    }
    Ok(out)
}
