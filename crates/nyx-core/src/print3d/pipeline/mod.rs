//! Slice models with the engine the person chose: build the job file, run the
//! engine as its own process, and pack what it wrote into one `.gcode.3mf`.
//!
//! - [`job`] builds the plate for engines that can't arrange or import.
//! - [`gcode`] fills in the presets' G-code for engines that don't know the
//!   Bambu family's placeholders.
//! - [`bambu_family`], [`prusa`] and [`cura`] know each engine's command line.
//! - [`sanitize`] validates and repairs slicer-incompatible settings and parses
//!   CLI errors.
//! - [`layers`] writes variable layer heights and color changes into a job.
//! - [`run`] runs it, with progress, stopping and a stand-in screen.
//! - [`pack`] turns bare G-code into the file Print Lab prints from.
//!
//! No slicer source was read or copied for any of this, only the programs'
//! own help, output and files.

mod bambu_family;
mod cura;
mod gcode;
mod job;
mod layers;
mod pack;
mod prusa;
mod run;
pub mod sanitize;
mod settings;

pub use gcode::support_near_model_warning;

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use sanitize::{
    format_readable_error, format_repair_note, parse_slicer_issues, SettingRepair, SlicerIssue,
};

use super::engines::{build, engine, launch::Screen, EngineId};
use super::estimates::{read_estimates, PlateEstimate};
use super::plate::{validate_matrix, PlateMatrix};
use super::profiles::ResolvedProfiles;
use super::slicer::SliceError;

/// How far one slice is, over all of its plates.
pub use super::slice_progress::SliceProgress;

/// One model file of a job.
#[derive(Debug, Clone, PartialEq)]
pub struct JobModel {
    pub path: PathBuf,
    /// The filament it prints with, from 1. `None` keeps what the file says,
    /// or the first filament.
    pub filament: Option<usize>,
    /// Where the person put it on the bed. `None` leaves the file's own place.
    pub transform: Option<PlateMatrix>,
}

impl JobModel {
    fn is_3mf(&self) -> bool {
        self.path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("3mf"))
    }
}

/// What to slice, for any engine.
pub struct SliceJob<'a> {
    pub models: Vec<JobModel>,
    pub profiles: &'a ResolvedProfiles,
    /// `0` slices every plate.
    pub plate: u32,
    /// `None` arranges, unless a single 3MF already has a placement.
    pub arrange: Option<bool>,
    pub orient: bool,
    pub timeout: Duration,
}

impl SliceJob<'_> {
    /// Whether the person laid the models out on the bed.
    fn placed(&self) -> bool {
        self.models.iter().any(|m| m.transform.is_some())
    }

    fn arranges(&self) -> bool {
        if self.placed() {
            return false;
        }
        self.arrange
            .unwrap_or(!matches!(&self.models[..], [only] if only.is_3mf()))
    }
}

/// Completed slice estimates together with any compatibility adjustments made.
#[derive(Debug, Clone)]
pub struct SliceOutcome {
    pub plates: Vec<PlateEstimate>,
    pub repairs: Vec<SettingRepair>,
    pub repair_note: Option<String>,
}

/// Failed slice with both the structured `SliceError` and any raw CLI output.
#[derive(Debug, Clone)]
pub struct SliceFailure {
    pub error: SliceError,
    pub raw_output: Option<String>,
}

impl SliceFailure {
    /// Plain-words error naming the rejected setting and allowed range/values
    /// when known, otherwise `self.error.from_engine(engine_name)`.
    pub fn readable(&self, engine_name: &str) -> String {
        sanitize::format_readable_error(engine_name, &self.error, self.raw_output.as_deref())
    }
}

impl From<SliceError> for SliceFailure {
    fn from(error: SliceError) -> Self {
        Self {
            error,
            raw_output: None,
        }
    }
}

/// The G-code an engine leaves behind.
#[derive(Debug)]
enum Output {
    /// The engine packs its own `.gcode.3mf`.
    Package(PathBuf),
    /// `plate_<n>.gcode` files, to pack with the project they came from.
    Gcode { dir: PathBuf, project: Vec<u8> },
}

/// One engine run.
#[derive(Debug)]
struct Plan {
    args: Vec<OsString>,
    /// Where among `args` the engine takes `--pipe` and a named pipe to write
    /// its progress to.
    pipe_at: Option<usize>,
    output: Output,
    repairs: Vec<SettingRepair>,
}

/// How to drive one engine. Everything it does happens in its own process.
trait SliceEngine: Sync {
    /// Write the job files into `dir` and say how to run `program` on them.
    fn plan(&self, job: &SliceJob<'_>, program: &Path, dir: &Path) -> Result<Plan, SliceError>;

    /// Progress from one line of the engine's output.
    fn progress(&self, _line: &str) -> Option<SliceProgress> {
        None
    }
}

fn adapter(id: EngineId) -> &'static dyn SliceEngine {
    match id {
        EngineId::CrealityPrint => &bambu_family::CrealityPrint,
        EngineId::PrusaSlicer => &prusa::PrusaSlicer,
        EngineId::BambuStudio => &bambu_family::BambuStudio,
        EngineId::CuraEngine => &cura::CuraEngine,
        EngineId::OrcaSlicer => &bambu_family::OrcaSlicer,
    }
}

/// The items of a 3MF that print, plate by plate.
pub(super) fn plates(
    layout: &super::layout::Layout,
    settings: Option<&str>,
) -> Result<Vec<Vec<usize>>, String> {
    job::plates(layout, settings).map_err(|e| e.to_string())
}

/// The components of a 3MF that never print: its object, and the part of it.
pub(super) fn helper_parts(settings: &str) -> Result<HashSet<(String, String)>, String> {
    job::helper_parts(settings)
}

fn invalid(why: impl Into<String>) -> SliceError {
    SliceError::InvalidRequest(why.into())
}

/// Refuse a job with more filaments than an engine can take from here.
fn simple_job(name: &str, job: &SliceJob<'_>) -> Result<(), SliceError> {
    let count = job.profiles.filaments.len();
    if count > 1 {
        return Err(invalid(format!(
            "{name} prints with one filament from Print Lab, and this job has {count}. Choose Creality Print, Bambu Studio or OrcaSlicer in Settings"
        )));
    }
    if job.orient {
        return Err(invalid(format!("{name} {NO_ORIENT}")));
    }
    if job.profiles.adaptive_layers == Some(true) {
        return Err(invalid(format!(
            "{name} can't vary the layer height from Print Lab. Turn that off, or choose OrcaSlicer in Settings"
        )));
    }
    Ok(())
}

const NO_ORIENT: &str = "requires an explicit placement. Apply Auto-Orient in Print Lab first";

/// Slice `job` with `program` and write the result to `output`, a
/// `.gcode.3mf`. `dir` is the job's own folder. It holds the models too: a
/// Flatpak sees nothing else.
/// `cancelled` stops the engine with everything it started.
pub fn slice(
    id: EngineId,
    program: &Path,
    job: &SliceJob<'_>,
    dir: &Path,
    output: &Path,
    cancelled: &dyn Fn() -> bool,
    on: &mut dyn FnMut(SliceProgress),
) -> Result<Vec<PlateEstimate>, SliceError> {
    slice_detailed(id, program, job, dir, output, cancelled, on)
        .map(|done| done.plates)
        .map_err(|failed| failed.error)
}

/// Like [`slice`], also returning compatibility repairs or raw slicer output.
pub fn slice_detailed(
    id: EngineId,
    program: &Path,
    job: &SliceJob<'_>,
    dir: &Path,
    output: &Path,
    cancelled: &dyn Fn() -> bool,
    on: &mut dyn FnMut(SliceProgress),
) -> Result<SliceOutcome, SliceFailure> {
    slice_on_detailed(
        &Screen::current(),
        id,
        program,
        job,
        dir,
        output,
        cancelled,
        on,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn slice_on(
    screen: &Screen,
    id: EngineId,
    program: &Path,
    job: &SliceJob<'_>,
    dir: &Path,
    output: &Path,
    cancelled: &dyn Fn() -> bool,
    on: &mut dyn FnMut(SliceProgress),
) -> Result<Vec<PlateEstimate>, SliceError> {
    slice_on_detailed(screen, id, program, job, dir, output, cancelled, on)
        .map(|done| done.plates)
        .map_err(|failed| failed.error)
}

#[allow(clippy::too_many_arguments)]
fn slice_on_detailed(
    screen: &Screen,
    id: EngineId,
    program: &Path,
    job: &SliceJob<'_>,
    dir: &Path,
    output: &Path,
    cancelled: &dyn Fn() -> bool,
    on: &mut dyn FnMut(SliceProgress),
) -> Result<SliceOutcome, SliceFailure> {
    if let Some(why) = build::refusal(id, program) {
        return Err(SliceError::Refused(why).into());
    }
    if job.models.is_empty() {
        return Err(invalid("pick a model to slice").into());
    }
    if job.profiles.filaments.is_empty() {
        return Err(invalid("pick a filament").into());
    }
    let filaments = job.profiles.filaments.len();
    if let Some(n) = job
        .models
        .iter()
        .filter_map(|m| m.filament)
        .find(|n| *n == 0 || *n > filaments)
    {
        return Err(invalid(format!(
            "filament {n} is not in this job, which has {filaments}"
        ))
        .into());
    }
    for matrix in job.models.iter().filter_map(|m| m.transform.as_ref()) {
        validate_matrix(matrix).map_err(invalid)?;
    }
    // The engines split lists of files at semicolons.
    if !dir.is_absolute() || dir.to_str().is_none_or(|s| s.contains(';')) {
        return Err(invalid("the job folder needs a path without semicolons").into());
    }
    fs::create_dir_all(dir).map_err(|e| invalid(format!("create the job folder: {e}")))?;
    let engine_name = engine(id).name;
    let adapter = adapter(id);
    let mut plan = adapter.plan(job, program, dir)?;
    let mut repairs = std::mem::take(&mut plan.repairs);
    if cancelled() {
        return Err(SliceError::Cancelled.into());
    }
    let first_run = run::Run {
        id,
        program,
        dir,
        timeout: job.timeout,
        screen,
    };
    let final_output = match first_run.engine(adapter, &plan, cancelled, on) {
        Ok(()) => plan.output,
        Err(first_failure) => {
            if cancelled()
                || matches!(
                    first_failure.error,
                    SliceError::Cancelled
                        | SliceError::TimedOut
                        | SliceError::SpawnFailed(_)
                        | SliceError::Refused(_)
                )
            {
                return Err(SliceFailure {
                    error: first_failure.error,
                    raw_output: first_failure.raw_output,
                });
            }
            let combined = format!(
                "{}\n{}",
                first_failure.raw_output.as_deref().unwrap_or(""),
                first_failure.error.from_engine(engine_name)
            );
            if !sanitize::is_param_validation_failure(first_failure.exit_code, &combined) {
                return Err(SliceFailure {
                    error: first_failure.error,
                    raw_output: first_failure.raw_output,
                });
            }
            match retry_once(
                screen,
                id,
                adapter,
                program,
                job,
                dir,
                &combined,
                &mut repairs,
                cancelled,
                on,
            ) {
                Some(Ok(out)) => out,
                Some(Err(retry_failure)) => {
                    return Err(SliceFailure {
                        error: retry_failure.error,
                        raw_output: retry_failure.raw_output.or(first_failure.raw_output),
                    });
                }
                None => {
                    return Err(SliceFailure {
                        error: first_failure.error,
                        raw_output: first_failure.raw_output,
                    });
                }
            }
        }
    };
    let package = match final_output {
        Output::Package(path) => {
            if !path.is_file() {
                return Err(SliceError::MissingOutput(path).into());
            }
            path
        }
        Output::Gcode { dir: from, project } => {
            if id == EngineId::CrealityPrint {
                bambu_family::cool_bed(job.profiles, &from)?;
            }
            let path = dir.join("packed.gcode.3mf");
            pack::pack(&project, &from, job.profiles, &path)?;
            path
        }
    };
    let mut plates = read_estimates(&package).map_err(SliceError::InvalidOutput)?;
    for plate in &mut plates {
        plate.cost = plate.cost.or_else(|| cost(plate, job.profiles));
    }
    if plates.is_empty() {
        return Err(SliceError::InvalidOutput(format!("{engine_name} wrote no G-code")).into());
    }
    if cancelled() {
        return Err(SliceError::Cancelled.into());
    }
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| invalid(format!("create the output folder: {e}")))?;
    }
    fs::copy(&package, output)
        .map_err(|e| SliceError::InvalidOutput(format!("save {}: {e}", output.display())))?;
    let mut repair_note = sanitize::format_repair_note(&repairs);
    if let Ok(bytes) = fs::read(&package) {
        if let Ok(Some((_name, raw))) = super::painted::extract_plate_gcode(&bytes) {
            if let Ok(text) = String::from_utf8(raw) {
                if let Some(warning) = support_near_model_warning(&text) {
                    repair_note = Some(match repair_note {
                        Some(existing) => format!("{existing} {warning}"),
                        None => warning,
                    });
                }
            }
        }
    }
    Ok(SliceOutcome {
        plates,
        repairs,
        repair_note,
    })
}

/// Attempt at most one sanitized retry when the slicer rejected parameter values.
/// Returns `None` if no actionable fix could be derived from the slicer output.
#[allow(clippy::too_many_arguments)]
fn retry_once(
    screen: &Screen,
    id: EngineId,
    adapter: &dyn SliceEngine,
    program: &Path,
    job: &SliceJob<'_>,
    dir: &Path,
    combined_output: &str,
    repairs: &mut Vec<SettingRepair>,
    cancelled: &dyn Fn() -> bool,
    on: &mut dyn FnMut(SliceProgress),
) -> Option<Result<Output, run::RunFailure>> {
    let issues = sanitize::parse_slicer_issues(combined_output);
    if issues.is_empty() {
        return None;
    }

    let mut retry_profiles = job.profiles.clone();
    let mut changed = false;
    changed |= sanitize::apply_issue_fixes_to_map(
        id,
        &issues,
        &mut retry_profiles.machine,
        false,
        repairs,
    );
    for filament in &mut retry_profiles.filaments {
        changed |= sanitize::apply_issue_fixes_to_map(id, &issues, filament, false, repairs);
    }
    changed |=
        sanitize::apply_issue_fixes_to_map(id, &issues, &mut retry_profiles.process, true, repairs);

    let retry_inputs_dir = dir.join("retry-inputs");
    let mut retry_models = Vec::with_capacity(job.models.len());
    for (index, model) in job.models.iter().enumerate() {
        if model.is_3mf() {
            if let Ok(bytes) = fs::read(&model.path) {
                let mut model_repairs = Vec::new();
                let fix = |map: &mut serde_json::Map<String, serde_json::Value>,
                           r: &mut Vec<SettingRepair>| {
                    sanitize::apply_issue_fixes_to_map(id, &issues, map, false, r);
                };
                if let Ok(cleaned) = sanitize::rewrite_sanitized_3mf(
                    id,
                    &bytes,
                    false,
                    Some(&fix),
                    &mut model_repairs,
                ) {
                    if !model_repairs.is_empty() || cleaned != bytes {
                        if fs::create_dir_all(&retry_inputs_dir).is_ok() {
                            let copy = retry_inputs_dir.join(format!("model-{index}.3mf"));
                            if fs::write(&copy, &cleaned).is_ok() {
                                for item in model_repairs {
                                    sanitize::record_repair(repairs, item);
                                }
                                changed = true;
                                retry_models.push(JobModel {
                                    path: copy,
                                    ..model.clone()
                                });
                                continue;
                            }
                        }
                    }
                }
            }
        }
        retry_models.push(model.clone());
    }

    if !changed {
        return None;
    }

    let retry_dir = dir.join("retry");
    if let Err(e) = fs::create_dir_all(&retry_dir) {
        return Some(Err(invalid(format!("create retry folder: {e}")).into()));
    }
    let retry_job = SliceJob {
        models: retry_models,
        profiles: &retry_profiles,
        ..*job
    };
    let retry_plan = match adapter.plan(&retry_job, program, &retry_dir) {
        Ok(mut plan) => {
            for item in plan.repairs.drain(..) {
                sanitize::record_repair(repairs, item);
            }
            plan
        }
        Err(err) => return Some(Err(err.into())),
    };
    if cancelled() {
        return Some(Err(SliceError::Cancelled.into()));
    }
    let retry_run = run::Run {
        id,
        program,
        dir: &retry_dir,
        timeout: job.timeout,
        screen,
    };
    Some(
        retry_run
            .engine(adapter, &retry_plan, cancelled, on)
            .map(|()| retry_plan.output),
    )
}

/// What a plate's filament costs, by the presets' price for a kilogram. `None`
/// when one of them has no price or weight.
fn cost(plate: &PlateEstimate, profiles: &ResolvedProfiles) -> Option<f64> {
    let costs = plate.filaments.iter().map(|used| {
        let filament = profiles.filaments.get(usize::from(used.tool))?;
        let price: f64 = settings::text(filament, "filament_cost")?.parse().ok()?;
        let cost = f64::from(used.grams?) * price / 1000.0;
        (price > 0.0).then_some(cost)
    });
    let total: f64 = costs.sum::<Option<f64>>()?;
    (total > 0.0).then_some((total * 100.0).round() / 100.0)
}

#[cfg(test)]
mod tests;
