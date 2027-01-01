//! Creality Print, OrcaSlicer and Bambu Studio. They share a project format and
//! many flags, but each trusts and ignores different parts of both. What is
//! written here was seen on Creality Print 7.3.3, OrcaSlicer 2.5.4 and Bambu
//! Studio 02.09.

use std::ffi::OsString;
use std::fs;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::super::engines::{detect, EngineId, CREALITY_CLI};
use super::super::profiles::{ColorChange, ResolvedProfiles};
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
fn creality_application(program: &Path) -> &'static str {
    match detect::version_on_disk(program) {
        Some((major, ..)) if major >= 8 => "Creality_Print V8.0.0.0",
        _ => "Creality_Print V7.0.0.0",
    }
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
        let profiles =
            sanitize::sanitize_profiles(EngineId::CrealityPrint, job.profiles, &mut repairs);
        let job = &SliceJob {
            models: job.models.clone(),
            profiles: &profiles,
            ..*job
        };
        let project = project_for_engine(
            EngineId::CrealityPrint,
            job,
            creality_application(program),
            &mut repairs,
        )?;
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
