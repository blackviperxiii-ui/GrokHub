//! The Slicer tab: pick a printer and presets, then slice a
//! library model as a background job with progress and Stop. The slice itself
//! is the agent tool's ([`nyx_agent::slice_print_lab_models`]).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use nyx_core::creality::SelfTest;
use nyx_core::print3d::engines::{self, detect::Host, jobs::Step, EngineId};
use nyx_core::print3d::plate::{validate_matrix, PlateMatrix};
use nyx_core::print3d::profiles::{
    brim_by_default, settings_catalog, BuildVolume, FilamentChoice, Overrides, ProfileRegistry,
    Purpose, SettingKey, Tuning,
};
use nyx_core::print3d::safety::{self, FilamentFacts};
use nyx_core::print3d::session;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use super::{library, require_print_lab, SLICE_EVENT};
use crate::{bg_runs, off_main, slicer_engines, ShellState};

/// Stop is always there, so this only ends a slicer that hangs.
const TIMEOUT: Duration = Duration::from_secs(60 * 60);
const MAX_FILAMENTS: usize = 16;
const MAX_MODELS: usize = 64;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicerCatalog {
    default_machine: String,
    /// Preset files of other vendors that couldn't be read, and why.
    problems: Vec<String>,
    /// Every setting, in its eight groups, with what each one takes.
    settings: serde_json::Value,
    /// The slicer chosen in Settings.
    slicer: &'static str,
    slicer_installed: bool,
    /// Why that slicer can't be used here, and what to do instead.
    slicer_problem: Option<String>,
    printers: Vec<PrinterModel>,
}

#[derive(Debug, Serialize)]
pub struct PrinterModel {
    model: String,
    /// One exact preset name per nozzle.
    machines: Vec<String>,
}

fn installed(config: &Path, id: EngineId) -> bool {
    Host::current().is_some_and(|host| engines::resolve(config, &host, id).is_some())
}

fn unavailable(config: &Path, id: EngineId) -> Option<String> {
    engines::unavailable(config, &Host::current()?, id)
}

fn catalog(config: &Path) -> Result<SlicerCatalog, String> {
    let profiles = ProfileRegistry::load(config)?;
    let engine = engines::default_engine(config);
    Ok(SlicerCatalog {
        default_machine: session::machine_in_use(config, &profiles),
        problems: profiles.problems().to_vec(),
        settings: settings_catalog(),
        slicer: engines::engine(engine).name,
        slicer_installed: installed(config, engine),
        slicer_problem: unavailable(config, engine),
        printers: profiles
            .models()
            .map(|model| PrinterModel {
                model: model.to_string(),
                machines: profiles.machine_variants(model).map(Into::into).collect(),
            })
            .collect(),
    })
}

/// The catalog the Slicer tab opens with. The tab keeps the printer it is
/// given, so a saved printer's model has to be known first.
fn opening_catalog(config: &Path) -> Result<SlicerCatalog, String> {
    nyx_core::print3d::profiles::learn_models(config);
    catalog(config)
}

#[derive(Debug, Serialize)]
pub struct FilamentOption {
    name: String,
    material: String,
    /// Whether this material starts with a brim.
    brim: bool,
}

/// The presets that fit one printer and nozzle. `process` and `filament` are
/// where the pickers start; `None` when the vendor's default doesn't fit.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicerOptions {
    processes: Vec<String>,
    filaments: Vec<FilamentOption>,
    process: Option<String>,
    filament: Option<String>,
    volume: Option<BuildVolume>,
    /// Whether every slot feeds from a CFS, whatever it is called.
    has_cfs: bool,
}

fn options(config: &Path, machine: &str) -> Result<SlicerOptions, String> {
    let profiles = ProfileRegistry::load(config)?;
    if !profiles.machines().any(|m| m == machine) {
        return Err(format!("Unknown printer or nozzle: {machine}"));
    }
    let (process, filament) = profiles.starting_presets(machine);
    Ok(SlicerOptions {
        process: process.map(Into::into),
        filament: filament.map(Into::into),
        volume: profiles.build_volume(machine),
        has_cfs: profiles.capabilities(machine)?.has_cfs,
        processes: profiles
            .compatible_processes(machine)
            .map(Into::into)
            .collect(),
        filaments: profiles
            .compatible_filaments(machine)
            .map(|name| {
                let material = profiles.material(name).unwrap_or_default();
                FilamentOption {
                    name: name.to_string(),
                    material: material.to_string(),
                    brim: brim_by_default(material),
                }
            })
            .collect(),
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SliceStart {
    model: String,
    machine: String,
    process: String,
    /// In the model's filament order.
    filaments: Vec<FilamentChoice>,
    printer: Option<String>,
    purpose: Purpose,
    supports: bool,
    brim: bool,
    #[serde(default)]
    waste: nyx_core::print3d::WasteReduction,
    /// Download the slicer first when it is missing.
    install: bool,
    /// The models as laid out on the plate. Empty slices `model` alone.
    #[serde(default)]
    layout: Vec<PlacedModel>,
    #[serde(default)]
    overrides: Overrides,
    /// Cap outer wall speed at 80 mm/s without raising slower profiles (Quality chip).
    #[serde(default)]
    quality_speed_cap: bool,
    /// The printer slot each filament goes to, in the same order.
    #[serde(default)]
    slots: Vec<String>,
    /// The material the printer reports in each of them, empty when unknown.
    #[serde(default)]
    loaded: Vec<String>,
    /// Whether the person picked those slots, so sending keeps them.
    #[serde(default)]
    keep_slots: bool,
    /// Turn off the calibration before the print.
    #[serde(default)]
    skip_calibration: bool,
    /// Optional AI review id to link accepted decisions to the sliced job.
    #[serde(default)]
    review_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PlacedModel {
    model: String,
    matrix: PlateMatrix,
    /// From 1. `None` keeps what the file says.
    #[serde(default)]
    filament: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FilamentUse {
    /// The slicer's filament number, from 1.
    number: u16,
    name: Option<String>,
    material: Option<String>,
    color: Option<String>,
    grams: Option<f32>,
    #[serde(rename = "lengthM")]
    length_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    slot: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SliceState {
    /// `percent` is `None` while the slicer gives no number.
    Running {
        percent: Option<u8>,
        message: String,
    },
    Done {
        /// The slicer's name.
        slicer: &'static str,
        /// The new file's name in the library, and where that is.
        saved: String,
        path: PathBuf,
        prediction_s: Option<f64>,
        /// One count per plate, where the slicer gives it.
        layers: Vec<u32>,
        total_grams: Option<f32>,
        /// In the currency of the filament presets' prices.
        cost: Option<f64>,
        filaments: Vec<FilamentUse>,
        /// Whether the printer levels and calibrates before this print.
        calibration: bool,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        keep_slots: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        repair_note: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        repairs: Vec<nyx_core::print3d::pipeline::SettingRepair>,
    },
    Failed {
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        details: Option<String>,
    },
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SliceView {
    id: u64,
    model: String,
    #[serde(flatten)]
    state: SliceState,
}

struct Job {
    id: u64,
    model: String,
    state: Arc<Mutex<SliceState>>,
}

/// The newest slice, kept so the tab can be closed and opened again.
static JOB: Mutex<Option<Job>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn view(job: &Job) -> SliceView {
    SliceView {
        id: job.id,
        model: job.model.clone(),
        state: lock(&job.state).clone(),
    }
}

fn status() -> Option<SliceView> {
    lock(&JOB).as_ref().map(view)
}

/// Tells the window how the newest slice is doing.
type Observer = Box<dyn Fn(&SliceView) + Send>;

fn start(config: PathBuf, request: SliceStart, observer: Observer) -> Result<SliceView, String> {
    library::library_path(&config, &request.model)?;
    if request.filaments.is_empty() || request.filaments.len() > MAX_FILAMENTS {
        return Err(format!("Pick 1 to {MAX_FILAMENTS} filaments."));
    }
    if request.layout.len() > MAX_MODELS {
        return Err(format!("Put at most {MAX_MODELS} models on one plate."));
    }
    for placed in &request.layout {
        library::library_path(&config, &placed.model)?;
        validate_matrix(&placed.matrix)?;
        if placed
            .filament
            .is_some_and(|n| n == 0 || n > request.filaments.len())
        {
            return Err(format!("Pick a filament for {}.", placed.model));
        }
    }
    if request.slots.len() > request.filaments.len()
        || request.slots.iter().any(|slot| slot.chars().count() > 32)
    {
        return Err("Give each filament one short slot name.".into());
    }
    let engine = engines::default_engine(&config);
    if let Some(why) = unavailable(&config, engine) {
        return Err(why);
    }
    if !request.install && !installed(&config, engine) {
        let name = engines::engine(engine).name;
        return Err(format!("Download {name} to slice this model."));
    }
    let names: Vec<&str> = request.filaments.iter().map(|f| f.name.as_str()).collect();
    let selected: Vec<_> = request
        .filaments
        .iter()
        .enumerate()
        .map(|(n, f)| session::SessionFilament {
            name: f.name.clone(),
            spool_id: f.spool_id.clone(),
            pressure_advance: f.pressure_advance,
            loaded: request.loaded.get(n).cloned(),
            ..Default::default()
        })
        .collect();
    let ledger = if selected.iter().any(|f| f.spool_id.is_some()) {
        nyx_core::print_ledger::load(&config)?
    } else {
        Default::default()
    };
    let registry = ProfileRegistry::load(&config)?;
    let mut preset = registry.resolve(&request.machine, Some(&request.process), &names)?;
    let recall = session::calibrated_tune(
        &mut preset,
        Tuning {
            purpose: request.purpose,
            supports: request.supports,
            brim: request.brim,
            waste: request.waste,
        },
        engine,
        request.printer.as_deref(),
        &selected,
        &ledger,
    )?;
    safety::correct_presets(&mut preset);
    if request.quality_speed_cap {
        preset.apply_quality_speed_cap();
    }
    let mut profiles = preset.clone();
    session::apply_for_engine(&mut profiles, engine, &request.overrides)?;
    for (key, value) in &request.overrides.0 {
        session::engine_takes(engine, *key, value)?;
    }
    let known = |list: &[String], n: usize| {
        list.get(n)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let filaments: Vec<FilamentFacts> = (0..request.filaments.len())
        .map(|n| FilamentFacts {
            slot: known(&request.slots, n),
            loaded: known(&request.loaded, n),
            ..FilamentFacts::default()
        })
        .collect();
    super::state::cancel_active_review(&config);
    let placed: Vec<session::PlacedModel> = request
        .layout
        .iter()
        .map(|p| session::PlacedModel {
            model: p.model.clone(),
            matrix: p.matrix,
            filament: p.filament,
        })
        .collect();
    let bed = registry.build_volume(&request.machine).map(|v| v.size);
    let clearance = nyx_core::print3d::layer1_clearance_mm(profiles.nozzle(), 5.0, 0.15);
    let analysis = session::analysis_or_compute(
        &config,
        &request.machine,
        &request.model,
        &placed,
        &|name| library::library_path(&config, name),
        bed,
        clearance,
    );
    let model_names: Vec<&str> = if placed.is_empty() {
        vec![request.model.as_str()]
    } else {
        placed.iter().map(|p| p.model.as_str()).collect()
    };
    if nyx_core::print3d::pip_detect::is_pip(model_names.iter().copied(), analysis.as_ref()) {
        let supports_forced = request
            .overrides
            .0
            .get(&SettingKey::Supports)
            .is_some_and(|v| v.is_on());
        let brim_forced = request.overrides.0.contains_key(&SettingKey::BrimType);
        profiles.apply_pip_profile(
            supports_forced,
            brim_forced,
            nyx_core::print3d::profiles::EngineTarget::pinned(engine),
        );
    }
    let capabilities = registry.capabilities(&request.machine)?;
    let job = safety::Job {
        preset: &preset,
        profiles: &profiles,
        filaments: &filaments,
        capabilities: &capabilities,
        analysis: analysis.as_ref(),
    };
    safety::refuse(&job.check())?;
    let has_measured_pa = recall.measured_pa
        || selected
            .iter()
            .any(|f| f.pressure_advance.is_some());
    nyx_core::print3d::ai_review::validate_final_overrides(
        engine,
        &capabilities,
        &preset,
        &request.overrides,
        &filaments,
        has_measured_pa,
        analysis.as_ref(),
        request.brim,
    )?;

    let mut current = lock(&JOB);
    if current
        .as_ref()
        .is_some_and(|job| matches!(*lock(&job.state), SliceState::Running { .. }))
    {
        return Err("Another model is slicing. Stop it or wait for it to finish.".into());
    }
    let state = Arc::new(Mutex::new(SliceState::Running {
        percent: None,
        message: "Starting".into(),
    }));
    let model = request
        .layout
        .first()
        .map_or(&request.model, |placed| &placed.model)
        .clone();
    let shared = state.clone();
    let handle = bg_runs::start_job(&format!("Slice {model}"), move |cancel| {
        // `start` keeps `JOB` locked until this job is in it, so `status` is
        // never about the slice before.
        let set = |state: SliceState| {
            *lock(&shared) = state;
            if let Some(job) = status() {
                observer(&job);
            }
        };
        // A panic must end the job too, or no other model could ever slice.
        let work = AssertUnwindSafe(|| {
            slice(&config, engine, &request, &profiles, &set, &|| {
                cancel.is_cancelled()
            })
        });
        let result = catch_unwind(work)
            .unwrap_or_else(|_| Err("Slicing crashed. Nothing was saved.".into()));
        let (ended, summary) = match result {
            Ok((done, saved)) => (done, Ok(format!("Saved {saved}"))),
            Err(_) if cancel.is_cancelled() => (SliceState::Stopped, Err(String::new())),
            Err(problem) => (
                SliceState::Failed {
                    error: problem.message.clone(),
                    details: problem.details,
                },
                Err(problem.message),
            ),
        };
        set(ended);
        summary
    })?;
    let job = Job {
        id: handle.id(),
        model,
        state,
    };
    let started = view(&job);
    *current = Some(job);
    Ok(started)
}

fn slice(
    config: &Path,
    engine: EngineId,
    request: &SliceStart,
    profiles: &nyx_core::print3d::ResolvedProfiles,
    set: &dyn Fn(SliceState),
    stop: &dyn Fn() -> bool,
) -> Result<(SliceState, String), nyx_agent::PrintLabSliceProblem> {
    let report = |percent: Option<u8>, message: String| {
        set(SliceState::Running { percent, message });
    };
    let (engine, program) = ensure_slice_engine(config, engine, &report, stop)?;
    let name = engines::engine(engine).name;
    report(None, format!("Starting {name}"));
    let models = if request.layout.is_empty() {
        vec![(request.model.as_str(), None)]
    } else {
        request
            .layout
            .iter()
            .map(|p| (p.model.as_str(), p.filament))
            .collect()
    };
    let job = nyx_agent::PrintLabSlice {
        engine,
        program: &program,
        models,
        transforms: request.layout.iter().map(|p| p.matrix).collect(),
        profiles,
        plate: 0,
        arrange: (!request.layout.is_empty()).then_some(false),
        orient: false,
        timeout: TIMEOUT,
    };
    let done = nyx_agent::slice_print_lab_models(config, &job, stop, &mut |p| {
        report(Some(p.percent), p.message)
    })?;
    if let Some(review_id) = request.review_id.as_deref() {
        let _ = nyx_core::print_ledger::link_ai_review_to_job(config, review_id, &done.saved);
    }
    // The print start decides from the filaments the file uses, not from every
    // one that was picked.
    let materials: Vec<&str> = done
        .filaments
        .iter()
        .filter_map(|f| f.need.material.as_deref())
        .collect();
    let measured = done
        .filaments
        .iter()
        .any(|f| profiles.measured_pa(usize::from(f.need.tool)));
    // The printer skips it for a file with a measured value, whatever was chosen.
    let chosen = request.overrides.0.get(&SettingKey::Calibration);
    let opt_out = request.skip_calibration || measured || chosen.is_some_and(|v| !v.is_on());
    let calibration = SelfTest::for_job(&materials, opt_out) == SelfTest::On;
    let filaments = done
        .filaments
        .into_iter()
        .map(|f| FilamentUse {
            number: u16::from(f.need.tool) + 1,
            name: request
                .filaments
                .get(usize::from(f.need.tool))
                .map(|c| c.name.clone()),
            material: f.need.material,
            color: f.need.color,
            grams: f.need.grams,
            length_m: f.length_mm.map(|mm| mm / 1000.0),
            slot: request.slots.get(usize::from(f.need.tool)).cloned(),
        })
        .collect();
    Ok((
        SliceState::Done {
            slicer: done.engine,
            path: done.path,
            saved: done.saved.clone(),
            prediction_s: done.prediction_s,
            layers: done.plates.iter().filter_map(|p| p.layers).collect(),
            total_grams: done.total_grams,
            cost: done.cost,
            filaments,
            calibration,
            keep_slots: request.keep_slots,
            repair_note: done.repair_note,
            repairs: done.repairs,
        },
        done.saved,
    ))
}

/// The program `engine` slices with. Creality Print is installed in the
/// background when it is the choice and missing; only a real install failure
/// falls back to OrcaSlicer, with a one-line plain notice.
fn ensure_slice_engine(
    config: &Path,
    engine: EngineId,
    report: &dyn Fn(Option<u8>, String),
    stop: &dyn Fn() -> bool,
) -> Result<(EngineId, PathBuf), nyx_agent::PrintLabSliceProblem> {
    let install = |id: EngineId| {
        let name = engines::engine(id).name;
        let label = if id == EngineId::CrealityPrint {
            format!(
                "Creality Print {}",
                engines::engine(id)
                    .version()
                    .split('.')
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(".")
            )
        } else {
            name.to_string()
        };
        slicer_engines::ensure_installed(config, id, stop, &mut |step| {
            let (percent, message) = install_step(step, &label);
            report(percent, message);
        })
    };
    match install(engine) {
        Ok(program) => Ok((engine, program)),
        Err(why) if engine == EngineId::CrealityPrint => {
            report(
                None,
                "Couldn't install Creality Print, slicing with OrcaSlicer for now".into(),
            );
            match install(EngineId::OrcaSlicer) {
                Ok(program) => Ok((EngineId::OrcaSlicer, program)),
                Err(_) => Err(why.into()),
            }
        }
        Err(why) => Err(why.into()),
    }
}

fn install_step(step: &Step, name: &str) -> (Option<u8>, String) {
    match step {
        Step::Resolving => (None, format!("Looking up {name}")),
        Step::Downloading { done, total } => {
            let percent = total
                .filter(|total| *total > 0)
                .map(|total| (done.min(&total) * 100 / total) as u8);
            (percent, format!("{name} is installing…"))
        }
        Step::Verifying | Step::Unpacking | Step::Checking | Step::Removing => {
            (None, format!("{name} is installing…"))
        }
    }
}

#[tauri::command]
pub(crate) async fn print_lab_slicer_catalog(
    state: State<'_, ShellState>,
) -> Result<SlicerCatalog, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || opening_catalog(&dir)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_slicer_options(
    state: State<'_, ShellState>,
    machine: String,
) -> Result<SlicerOptions, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || options(&dir, &machine)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_slice_start(
    app: AppHandle,
    state: State<'_, ShellState>,
    request: SliceStart,
) -> Result<SliceView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    let observer = Box::new(move |job: &SliceView| {
        let _ = app.emit(SLICE_EVENT, job);
    });
    off_main(move || start(dir, request, observer)).await?
}

/// The newest slice of this run of the app, or `None` before the first one.
#[tauri::command]
pub(crate) async fn print_lab_slice_status() -> Result<Option<SliceView>, String> {
    require_print_lab()?;
    Ok(status())
}

#[tauri::command]
pub(crate) async fn print_lab_slice_cancel(id: u64) -> Result<(), String> {
    require_print_lab()?;
    // A slice that just ended has nothing left to stop.
    if status().is_some_and(|job| job.id == id) {
        bg_runs::cancel_run(id);
    }
    Ok(())
}

#[cfg(test)]
#[path = "slice_tests.rs"]
mod tests;
