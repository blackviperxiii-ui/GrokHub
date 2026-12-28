//! The Slicer tab: pick a bundled Creality printer and presets, then slice a
//! library model as a background job with progress and Stop. The slice itself
//! is the agent tool's ([`nyx_agent::slice_print_lab_models`]).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use nyx_core::creality::SelfTest;
use nyx_core::print3d::profiles::{
    brim_by_default, CrealityProfiles, FilamentChoice, Purpose, Tuning, DEFAULT_MACHINE,
};
use nyx_core::print3d::slicer;
use serde::{Deserialize, Serialize};
use tauri::State;

use super::{library, plate, require_print_lab};
use crate::{bg_runs, off_main, ShellState};

/// Stop is always there, so this only ends a slicer that hangs.
const TIMEOUT: Duration = Duration::from_secs(60 * 60);
const MAX_FILAMENTS: usize = 16;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlicerCatalog {
    default_machine: &'static str,
    slicer_installed: bool,
    printers: Vec<PrinterModel>,
}

#[derive(Debug, Serialize)]
pub struct PrinterModel {
    model: String,
    /// One exact preset name per nozzle.
    machines: Vec<String>,
}

fn catalog(config: &Path) -> Result<SlicerCatalog, String> {
    let profiles = CrealityProfiles::bundled()?;
    Ok(SlicerCatalog {
        default_machine: DEFAULT_MACHINE,
        slicer_installed: slicer::installed(config),
        printers: profiles
            .models()
            .map(|model| PrinterModel {
                model: model.to_string(),
                machines: profiles.machine_variants(model).map(Into::into).collect(),
            })
            .collect(),
    })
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
pub struct SlicerOptions {
    processes: Vec<String>,
    filaments: Vec<FilamentOption>,
    process: Option<String>,
    filament: Option<String>,
}

fn options(machine: &str) -> Result<SlicerOptions, String> {
    let profiles = CrealityProfiles::bundled()?;
    if !profiles.machines().any(|m| m == machine) {
        return Err(format!("Unknown Creality printer or nozzle: {machine}"));
    }
    let (process, filament) = profiles.starting_presets(machine);
    Ok(SlicerOptions {
        process: process.map(Into::into),
        filament: filament.map(Into::into),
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
    purpose: Purpose,
    supports: bool,
    brim: bool,
    #[serde(default)]
    waste: nyx_core::print3d::WasteReduction,
    /// Download the pinned OrcaSlicer first when it is missing.
    install: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FilamentUse {
    /// The slicer's filament number, from 1.
    number: u16,
    name: Option<String>,
    material: Option<String>,
    color: Option<String>,
    grams: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SliceState {
    /// `percent` is `None` while the slicer gives no number, such as on Windows.
    Running {
        percent: Option<u8>,
        message: String,
    },
    Done {
        saved: String,
        prediction_s: Option<f64>,
        total_grams: Option<f32>,
        filaments: Vec<FilamentUse>,
        /// Whether a K2 Plus levels and calibrates before this print.
        calibration: bool,
    },
    Failed {
        error: String,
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

fn start(config: PathBuf, request: SliceStart) -> Result<SliceView, String> {
    library::library_path(&config, &request.model)?;
    if request.filaments.is_empty() || request.filaments.len() > MAX_FILAMENTS {
        return Err(format!("Pick 1 to {MAX_FILAMENTS} filaments."));
    }
    if !request.install && !slicer::installed(&config) {
        return Err("Download OrcaSlicer to slice this model.".into());
    }
    let names: Vec<&str> = request.filaments.iter().map(|f| f.name.as_str()).collect();
    let advance: Vec<Option<f64>> = request
        .filaments
        .iter()
        .map(|f| f.pressure_advance)
        .collect();
    let mut profiles =
        CrealityProfiles::bundled()?.resolve(&request.machine, Some(&request.process), &names)?;
    profiles.tune(
        Tuning {
            purpose: request.purpose,
            supports: request.supports,
            brim: request.brim,
            waste: request.waste,
        },
        &advance,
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
    let model = request.model.clone();
    let shared = state.clone();
    let handle = bg_runs::start_job(&format!("Slice {model}"), move |cancel| {
        // A panic must end the job too, or no other model could ever slice.
        let work = AssertUnwindSafe(|| {
            slice(&config, &request, &profiles, &shared, &|| {
                cancel.is_cancelled()
            })
        });
        let result = catch_unwind(work)
            .unwrap_or_else(|_| Err("Slicing crashed. Nothing was saved.".into()));
        let (ended, summary) = match result {
            Ok((done, saved)) => (done, Ok(format!("Saved {saved}"))),
            Err(_) if cancel.is_cancelled() => (SliceState::Stopped, Err(String::new())),
            Err(error) => (
                SliceState::Failed {
                    error: error.clone(),
                },
                Err(error),
            ),
        };
        *lock(&shared) = ended;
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
    request: &SliceStart,
    profiles: &nyx_core::print3d::ResolvedProfiles,
    state: &Mutex<SliceState>,
    stop: &dyn Fn() -> bool,
) -> Result<(SliceState, String), String> {
    let report = |percent: Option<u8>, message: String| {
        *lock(state) = SliceState::Running { percent, message };
    };
    if !slicer::installed(config) {
        plate::install_slicer(config, stop, &mut |percent| {
            report(percent, "Downloading OrcaSlicer".into());
        })?;
    }
    report(None, "Starting OrcaSlicer".into());
    let job = nyx_agent::PrintLabSlice {
        models: vec![&request.model],
        profiles,
        plate: 0,
        arrange: None,
        orient: None,
        timeout: TIMEOUT,
    };
    let done = nyx_agent::slice_print_lab_models(
        config,
        &slicer::cli_path(config),
        &job,
        stop,
        &mut |p| report(Some(p.percent), p.message),
    )?;
    // The print start decides from the filaments the file uses, not from every
    // one that was picked.
    let materials: Vec<&str> = done
        .filaments
        .iter()
        .filter_map(|f| f.material.as_deref())
        .collect();
    let measured = done.filaments.iter().any(|f| {
        let picked = request.filaments.get(usize::from(f.tool));
        picked.is_some_and(|c| c.pressure_advance.is_some())
    });
    let calibration = SelfTest::for_job(&materials, measured) == SelfTest::On;
    let filaments = done
        .filaments
        .into_iter()
        .map(|f| FilamentUse {
            number: u16::from(f.tool) + 1,
            name: request
                .filaments
                .get(usize::from(f.tool))
                .map(|c| c.name.clone()),
            material: f.material,
            color: f.color,
            grams: f.grams,
        })
        .collect();
    Ok((
        SliceState::Done {
            saved: done.saved.clone(),
            prediction_s: done.prediction_s,
            total_grams: done.total_grams,
            filaments,
            calibration,
        },
        done.saved,
    ))
}

#[tauri::command]
pub(crate) async fn print_lab_slicer_catalog(
    state: State<'_, ShellState>,
) -> Result<SlicerCatalog, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || catalog(&dir)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_slicer_options(machine: String) -> Result<SlicerOptions, String> {
    require_print_lab()?;
    off_main(move || options(&machine)).await?
}

#[tauri::command]
pub(crate) async fn print_lab_slice_start(
    state: State<'_, ShellState>,
    request: SliceStart,
) -> Result<SliceView, String> {
    require_print_lab()?;
    let dir = state.config_dir.clone();
    off_main(move || start(dir, request)).await?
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
