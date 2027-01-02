//! Creality Print, OrcaSlicer and Bambu Studio. They share a project format and
//! many flags, but each trusts and ignores different parts of both. What is
//! written here was seen on Creality Print 7.3.3, OrcaSlicer 2.5.4 and Bambu
//! Studio 02.09.

use std::ffi::OsString;
use std::fs;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::super::engines::{build, detect, EngineId, CREALITY_CLI};
use super::super::profiles::{ColorChange, ResolvedProfiles, PLATES};
use super::super::slicer::{build_cli_args, SliceRequest};
use super::gcode::{render, Names, Part};
use super::job::project_for_engine;
use super::layers;
use super::sanitize;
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

/// The Application metadata Creality Print trusts for plate placement.
/// `V7.0.0.0` keeps 7.3.x from recentering; Creality Print 8.0 rejects that
/// string as an "unsupported 3MF version", so 8.x uses `V8.0.0.0` (which still
/// keeps the layout). Dashed names like `Creality_Print-V8…` recenter.
/// A copy Print Lab installed keeps its version in the install folder, which
/// only [`build::creality_version`] reads.
fn creality_application(program: &Path) -> &'static str {
    let major = build::creality_version(program)
        .and_then(|version| version.split('.').next()?.parse().ok())
        .or_else(|| Some(detect::version_on_disk(program)?.0));
    match major {
        Some(major) if major >= 8 => "Creality_Print V8.0.0.0",
        _ => "Creality_Print V7.0.0.0",
    }
}

/// The later layers' bed temperature Creality Print is given for a cold bed.
const STAND_IN: &str = "1";

/// Whether the person turned the bed off for this filament: no plate has a
/// temperature left, which no preset does.
fn cold_bed(filament: &Map<String, Value>) -> bool {
    let of = |plate: &str| {
        text(filament, &format!("{plate}_plate_temp"))?
            .parse::<f64>()
            .ok()
    };
    of("hot").is_some() && PLATES.iter().all(|plate| of(plate).unwrap_or(0.0) == 0.0)
}

/// Creality Print reads a plate at 0 as one that can't take the filament. It
/// looks only at the later layers, so those get [`STAND_IN`] and the start
/// G-code keeps its 0. [`cool_bed`] takes the stand-in out again.
fn stand_in_for_cold_bed(profiles: &mut ResolvedProfiles) {
    for filament in profiles.filaments.iter_mut().filter(|f| cold_bed(f)) {
        for plate in PLATES {
            let key = format!("{plate}_plate_temp");
            filament.insert(format!("{key}_initial_layer"), json!(["0"]));
            filament.insert(key, json!([STAND_IN]));
        }
    }
}

/// Turn the stand-in bed temperature in Creality Print's G-code back to 0.
pub(super) fn cool_bed(profiles: &ResolvedProfiles, dir: &Path) -> Result<(), SliceError> {
    let cold: Vec<bool> = profiles.filaments.iter().map(cold_bed).collect();
    if !cold.contains(&true) {
        return Ok(());
    }
    let fail = |e: std::io::Error| SliceError::InvalidOutput(e.to_string());
    for entry in fs::read_dir(dir).map_err(fail)? {
        let path = entry.map_err(fail)?.path();
        if path.extension().is_some_and(|e| e == "gcode") {
            let gcode = fs::read(&path).map_err(fail)?;
            fs::write(&path, cooled(&gcode, &cold)).map_err(fail)?;
        }
    }
    Ok(())
}

fn cooled(gcode: &[u8], cold: &[bool]) -> Vec<u8> {
    let mut out = Vec::with_capacity(gcode.len());
    for line in gcode.split_inclusive(|b| *b == b'\n') {
        let fixed =
            (line.starts_with(b"M140 ") || line.starts_with(b"M190 ") || line.starts_with(b"; "))
                .then(|| std::str::from_utf8(line).ok())
                .flatten()
                .and_then(|line| cooled_line(line, cold));
        out.extend_from_slice(fixed.as_ref().map_or(line, |l| l.as_bytes()));
    }
    out
}

fn cooled_line(line: &str, cold: &[bool]) -> Option<String> {
    let body = line.trim_end_matches(['\r', '\n']);
    let end = &line[body.len()..];
    let Some(comment) = body.strip_prefix("; ") else {
        let (command, rest) = body.split_once(" S")?;
        let (temp, rest) = rest.split_at(rest.find([' ', ';']).unwrap_or(rest.len()));
        return (temp == STAND_IN).then(|| format!("{command} S0{rest}{end}"));
    };
    let (key, temps) = comment.split_once(" = ")?;
    let plate = key.strip_suffix("_plate_temp")?;
    if !PLATES.contains(&plate) {
        return None;
    }
    let temps: Vec<&str> = temps
        .split(',')
        .enumerate()
        .map(|(n, t)| if cold.get(n) == Some(&true) { "0" } else { t })
        .collect();
    Some(format!("; {key} = {}{end}", temps.join(",")))
}

impl SliceEngine for CrealityPrint {
    fn plan(&self, job: &SliceJob<'_>, program: &Path, dir: &Path) -> Result<Plan, SliceError> {
        if job.orient {
            return Err(invalid(format!("Creality Print {NO_ORIENT}")));
        }
        let mut repairs = Vec::new();
        for model in job.models.iter().filter(|m| m.is_3mf()) {
            let bytes = fs::read(&model.path).map_err(|e| invalid(e.to_string()))?;
            sanitize::inspect_3mf_for_engine(EngineId::CrealityPrint, &bytes, &mut repairs)
                .map_err(invalid)?;
        }
        let application = creality_application(program);
        let mut profiles =
            sanitize::sanitize_profiles(EngineId::CrealityPrint, job.profiles, &mut repairs);
        let mut build = |profiles: &ResolvedProfiles| {
            let job = &SliceJob {
                models: job.models.clone(),
                profiles,
                ..*job
            };
            project_for_engine(EngineId::CrealityPrint, job, application, &mut repairs)
        };
        let project = build(&profiles)?;
        let (input, out) = (dir.join("job.3mf"), dir.join("out"));
        make(&out)?;
        if profiles.filaments.iter().any(cold_bed) {
            stand_in_for_cold_bed(&mut profiles);
            save(&input, &build(&profiles)?.package)?;
        } else {
            save(&input, &project.package)?;
        }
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
            repairs,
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
        if job.orient {
            return Err(invalid(format!("OrcaSlicer {NO_ORIENT}")));
        }
        let mut repairs = Vec::new();
        let mut inspected = Vec::with_capacity(job.models.len());
        for model in &job.models {
            if model.is_3mf() {
                let bytes = fs::read(&model.path).map_err(|e| invalid(e.to_string()))?;
                let status =
                    sanitize::inspect_3mf_for_engine(EngineId::OrcaSlicer, &bytes, &mut repairs)
                        .map_err(invalid)?;
                inspected.push(Some((status, bytes)));
            } else {
                inspected.push(None);
            }
        }
        let profiles =
            sanitize::sanitize_profiles(EngineId::OrcaSlicer, job.profiles, &mut repairs);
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
            strict: takes_strict(program) && builds_supports(job.profiles),
            ..SliceRequest::default()
        };
        make(&dir.join("out"))?;
        if let Some(bands) = profiles.color_changes.as_ref().filter(|b| !b.is_empty()) {
            let path = dir.join("color-changes.json");
            save(&path, &color_changes(bands)?)?;
            request.custom_gcodes = Some(path);
        }
        let single_foreign_3mf = matches!(&job.models[..], [only] if only.is_3mf())
            && inspected
                .first()
                .and_then(Option::as_ref)
                .is_some_and(|(s, _)| s.foreign_config);
        let must_rebuild = job.placed()
            || profiles.adaptive_layers == Some(true)
            || (job.models.iter().any(JobModel::is_3mf)
                && !layers::turned_off(&profiles).is_empty())
            || job.models.iter().any(|m| m.filament.is_some());
        if must_rebuild {
            // It takes a filament per STL only, so any mix goes into a project.
            let project =
                project_for_engine(EngineId::OrcaSlicer, job, "OrcaSlicer-2.5.4", &mut repairs)?;
            let input = dir.join("job.3mf");
            save(&input, &project.package)?;
            // The models already stand where the prime tower leaves them room.
            request.arrange = Some(false);
            request.datadir = Some(dir.join("data"));
            request.inputs = vec![input];
        } else if single_foreign_3mf {
            match project_for_engine(EngineId::OrcaSlicer, job, "OrcaSlicer-2.5.4", &mut repairs) {
                Ok(project) => {
                    let input = dir.join("job.3mf");
                    save(&input, &project.package)?;
                    request.arrange = Some(false);
                    request.datadir = Some(dir.join("data"));
                    request.inputs = vec![input];
                }
                Err(err) if job.arrange == Some(true) => {
                    let Some((_, bytes)) = inspected.first().and_then(Option::as_ref) else {
                        return Err(err);
                    };
                    let cleaned = sanitize::rewrite_sanitized_3mf(
                        EngineId::OrcaSlicer,
                        bytes,
                        true,
                        None,
                        &mut repairs,
                    )
                    .map_err(invalid)?;
                    let copy = dir.join("sanitized-0.3mf");
                    save(&copy, &cleaned)?;
                    request.inputs = vec![copy];
                    job.profiles
                        .prepare_slice(&mut request, &dir.join("profiles"))
                        .map_err(invalid)?;
                }
                Err(err) => return Err(err),
            }
        } else {
            let mut inputs = Vec::with_capacity(job.models.len());
            for (index, (model, entry)) in job.models.iter().zip(inspected).enumerate() {
                if let Some((status, bytes)) = entry {
                    if status.foreign_config || status.needs_embedded_sanitize {
                        let cleaned = sanitize::rewrite_sanitized_3mf(
                            EngineId::OrcaSlicer,
                            &bytes,
                            status.foreign_config,
                            None,
                            &mut repairs,
                        )
                        .map_err(invalid)?;
                        let copy = dir.join(format!("sanitized-{index}.3mf"));
                        save(&copy, &cleaned)?;
                        inputs.push(copy);
                        continue;
                    }
                }
                inputs.push(model.path.clone());
            }
            request.inputs = inputs;
            job.profiles
                .prepare_slice(&mut request, &dir.join("profiles"))
                .map_err(invalid)?;
        }
        Ok(Plan {
            args: build_cli_args(&request)?,
            pipe_at: Some(0),
            output: Output::Package(dir.join("out/sliced.gcode.3mf")),
            repairs,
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
        if job.orient {
            return Err(invalid(format!("Bambu Studio {NO_ORIENT}")));
        }
        let mut repairs = Vec::new();
        for model in job.models.iter().filter(|m| m.is_3mf()) {
            let bytes = fs::read(&model.path).map_err(|e| invalid(e.to_string()))?;
            sanitize::inspect_3mf_for_engine(EngineId::BambuStudio, &bytes, &mut repairs)
                .map_err(invalid)?;
        }
        let sanitized =
            sanitize::sanitize_profiles(EngineId::BambuStudio, job.profiles, &mut repairs);
        let mut process = sanitized.process.clone();
        let settings = Settings::new(&sanitized)?;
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
        let sanitized_job = SliceJob {
            models: job.models.clone(),
            profiles: &sanitized,
            ..*job
        };
        let profiles = ResolvedProfiles {
            machine: bambu_machine(&sanitized.machine),
            process,
            filaments: bambu_filaments(&sanitized_job)?,
            ..sanitized
        };
        let job = SliceJob {
            models: job.models.clone(),
            profiles: &profiles,
            ..*job
        };
        let project = project_for_engine(EngineId::BambuStudio, &job, BAMBU_PROJECT, &mut repairs)?;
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
        let place: &[&str] = &["--arrange=0"];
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
            repairs,
        })
    }
}

/// The printer in words Bambu Studio knows.
fn bambu_machine(machine: &Map<String, Value>) -> Map<String, Value> {
    let mut out = machine.clone();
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
