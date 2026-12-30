//! Bench and tune the local model on the hardware this computer has.
//!
//! - [`run`] times the model, compares the backends the installed engine
//!   carries, or tries a few launch presets and keeps the fastest.
//! - Every timing lands in [`HISTORY_FILE`].
//! - The first timing on each device and backend fills its row in
//!   [`CALIBRATION_FILE`], which scales the catalog's speed estimates.
//! - A kept preset ([`PRESETS_FILE`]) is applied by the launch planner and
//!   its launch flags are written to [`GOLDEN_FILE`].

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use nyx_core::gguf;
use nyx_core::local_picker::{self, BenchCache, Memory};
use nyx_core::local_profile::{self, Backend, LocalProfile};
use nyx_core::rocm_engine::rocm_dir;
use nyx_core::runtime_download::server_path;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::local_autoconfig::{self as autoconfig, GovState, LaunchArgs, Overrides, Placement};
use super::local_bench::{self, FirstLoadSpeed};
use super::local_sidecar::{self, SidecarPaths};
use super::{
    local, local_engine_ab, local_gov, local_health, local_history, local_spec, local_tune,
};
use crate::device;

pub const HISTORY_FILE: &str = "bench_history.json";
pub const CALIBRATION_FILE: &str = "gpu_calibration.json";
pub const PRESETS_FILE: &str = "profiler_presets.json";
pub const GOLDEN_FILE: &str = "golden_argv.json";

/// Timings kept in the history.
const HISTORY_MAX: usize = 100;
/// Timings Settings shows.
const HISTORY_SHOWN: usize = 8;
/// Presets one tuning run times, the default included.
const TRIALS_MAX: usize = 4;
/// Timed replies per launch; the faster one counts.
const RUNS: usize = 2;
/// Spare memory a larger prompt batch needs.
const LARGE_SPARE_MB: u64 = 2_048;
const MEDIUM_SPARE_MB: u64 = 1_024;
const BATCH_MEDIUM: u32 = 1_024;
/// Below this prefill-to-decode ratio, prompt reading is the weak side.
const WEAK_PREFILL_RATIO: f64 = 10.0;
/// Bounds on how far calibration moves the catalog's estimates.
const SCALE_MIN: f64 = 0.5;
const SCALE_MAX: f64 = 2.0;
const CRASH_WINDOW_MS: u64 = 10 * 60 * 1_000;
/// Failure events this close together are one crash.
const CRASH_GAP_MS: u64 = 15_000;
const CRASH_EVENTS: &[&str] = &[
    "crash",
    "oom",
    "gpu_backend",
    "gpu_backend_unloaded",
    "start_failed",
    "oom_retry",
    "gpu_fallback",
    "vulkan_fallback",
    "fit_fallback",
    "router_off",
    "pair_stopped",
];

// --- Presets ---------------------------------------------------------------

/// A launch preset, described relative to the planner's own launch so each
/// start sizes it again from the memory free then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Standard,
    LargeBatch,
    MediumBatch,
    CompactBatch,
    AllCores,
    PromptCores,
}

impl Preset {
    pub fn label(self) -> &'static str {
        match self {
            Preset::Standard => "Standard",
            Preset::LargeBatch => "Large prompt batch",
            Preset::MediumBatch => "Medium prompt batch",
            Preset::CompactBatch => "Compact prompt batch",
            Preset::AllCores => "All CPU cores",
            Preset::PromptCores => "Faster prompt threads",
        }
    }
}

/// What applying a preset to one launch may use.
pub struct Envelope<'a> {
    pub options: &'a BTreeSet<String>,
    pub profile: &'a LocalProfile,
    pub overrides: &'a Overrides,
    /// An out-of-memory cap holds this model back.
    pub capped: bool,
    /// Memory left after this launch on the side that does the work.
    pub spare_mb: u64,
}

/// Memory `args` leaves free where its batches run.
pub fn spare_mb(
    p: &LocalProfile,
    meta: &gguf::GgufMeta,
    args: &LaunchArgs,
    state: GovState,
    beside_mb: u64,
) -> u64 {
    let (gpu_room, ram_room) = autoconfig::budgets(p, args.backend, state);
    let (gpu, ram) = autoconfig::launch_need_mb(meta, args);
    let used = if args.runs_on_cpu() { ram } else { gpu } + beside_mb;
    let room = if args.runs_on_cpu() {
        ram_room
    } else {
        gpu_room
    };
    room.saturating_sub(used)
}

/// `base` (the planner's untuned launch) running `preset`. `None` when this
/// launch can't take it or it would change nothing.
pub fn apply(preset: Preset, base: &LaunchArgs, env: &Envelope<'_>) -> Option<LaunchArgs> {
    let has = |f: &str| env.options.contains(f);
    let mut next = base.clone();
    next.run.tune = None;
    let batch = next.batch.unwrap_or(local_profile::BATCH_DEFAULT);
    if has("--ubatch-size") {
        next.run.ubatch = Some(local_tune::UBATCH_DEFAULT.min(batch));
    }
    let standard = next.clone();
    let cpu = next.runs_on_cpu();
    let whole = cpu || next.whole_on_gpu();
    let growable = whole
        && !env.capped
        && next
            .batch
            .is_some_and(|b| b >= local_profile::BATCH_DEFAULT)
        && has("--ubatch-size");
    let batch_cores = env.profile.cpu.batch_threads();
    let cores = batch_cores;
    let cpu_works = !next.whole_on_gpu();
    match preset {
        Preset::Standard => return Some(next),
        Preset::LargeBatch => {
            let devices = env.profile.device_plan();
            let dedicated = !cpu
                && !devices.gpus.is_empty()
                && !devices.unified()
                && devices.gpus.iter().all(|g| g.discrete());
            if !growable
                || !dedicated
                || env.spare_mb < LARGE_SPARE_MB
                || batch > local_profile::BATCH_LARGE
            {
                return None;
            }
            next.batch = Some(local_profile::BATCH_LARGE);
            next.run.ubatch = Some(local_profile::UBATCH_LARGE);
        }
        Preset::MediumBatch => {
            if !growable || env.spare_mb < MEDIUM_SPARE_MB || batch > BATCH_MEDIUM {
                return None;
            }
            next.batch = Some(BATCH_MEDIUM);
        }
        Preset::CompactBatch => {
            if !has("--ubatch-size") || batch <= local_tune::UBATCH_SMALL {
                return None;
            }
            next.run.ubatch = Some(local_tune::UBATCH_SMALL);
        }
        Preset::AllCores => {
            if !cpu_works || env.overrides.threads.is_some() || next.threads >= cores {
                return None;
            }
            next.threads = cores;
            next.cpu_threads = next.cpu_threads.max(cores);
        }
        Preset::PromptCores => {
            if !cpu_works
                || env.overrides.threads_batch.is_some()
                || !has("--threads-batch")
                || next.threads_batch.unwrap_or(next.threads) >= batch_cores
            {
                return None;
            }
            next.threads_batch = Some(batch_cores);
        }
    }
    (next != standard).then_some(next)
}

/// The presets to time for `base`, the default first. Calibration puts the
/// presets for the weaker side of this device ahead.
pub fn candidates(
    base: &LaunchArgs,
    env: &Envelope<'_>,
    calibration: Option<&Calibration>,
) -> Vec<Preset> {
    let weak_prefill = calibration
        .and_then(|c| c.prefill_tok_s.map(|f| f / c.decode_tok_s))
        .is_none_or(|ratio| ratio < WEAK_PREFILL_RATIO);
    let order = if weak_prefill {
        [
            Preset::LargeBatch,
            Preset::MediumBatch,
            Preset::PromptCores,
            Preset::AllCores,
            Preset::CompactBatch,
        ]
    } else {
        [
            Preset::AllCores,
            Preset::CompactBatch,
            Preset::PromptCores,
            Preset::MediumBatch,
            Preset::LargeBatch,
        ]
    };
    let mut out = vec![Preset::Standard];
    for preset in order {
        // The two larger batches measure much the same thing.
        if preset == Preset::MediumBatch && out.contains(&Preset::LargeBatch) {
            continue;
        }
        if out.len() < TRIALS_MAX && apply(preset, base, env).is_some() {
            out.push(preset);
        }
    }
    out
}

// --- Storage ---------------------------------------------------------------

static STORE: Mutex<()> = Mutex::new(());

fn read<T: DeserializeOwned + Default>(dir: &Path, file: &str) -> T {
    std::fs::read_to_string(dir.join(file))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write<T: Serialize>(dir: &Path, file: &str, value: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    nyx_core::work_file::write_private_atomic(&dir.join(file), &bytes)
}

fn update<T: DeserializeOwned + Serialize + Default, R>(
    dir: &Path,
    file: &str,
    f: impl FnOnce(&mut T) -> R,
) -> Result<R, String> {
    let _held = STORE.lock().unwrap_or_else(|e| e.into_inner());
    let mut value = read::<T>(dir, file);
    let out = f(&mut value);
    write(dir, file, &value)?;
    Ok(out)
}

fn store_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("local")
}

/// Where a timing came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    FirstLoad,
    Bench,
    Compare,
    Tune,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Timing {
    pub at_ms: u64,
    pub model: String,
    pub device: String,
    pub backend: String,
    pub decode_tok_s: f64,
    pub prefill_tok_s: Option<f64>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

pub fn history(dir: &Path) -> Vec<Timing> {
    read(dir, HISTORY_FILE)
}

fn record(dir: &Path, timing: Timing) -> Result<(), String> {
    update::<Vec<Timing>, _>(dir, HISTORY_FILE, |all| {
        all.push(timing);
        let over = all.len().saturating_sub(HISTORY_MAX);
        all.drain(..over);
    })
}

/// Keep a one-click bench here and in the speed history the export reads.
fn record_bench(config_dir: &Path, dir: &Path, timing: Timing) -> Result<(), String> {
    let shared = local_history::Run {
        seq: 0,
        ts_ms: timing.at_ms,
        source: local_history::Source::SpeedTest,
        decode_tps: timing.decode_tok_s,
        prefill_tps: timing.prefill_tok_s,
        ttft_ms: None,
        load_ms: None,
        eval_pass_rate: None,
        backend: Some(timing.backend.clone()),
    };
    let model = timing.model.clone();
    record(dir, timing)?;
    let _ = local_history::record(config_dir, &model, shared);
    Ok(())
}

/// The device a launch on `backend` runs on.
fn device_name(p: &LocalProfile, backend: Backend) -> String {
    if backend == Backend::Cpu {
        return "CPU".into();
    }
    let plan = autoconfig::device_label(p, backend);
    if plan == "cpu" {
        return p
            .main_gpu()
            .map_or_else(|| "GPU".into(), |g| g.name.clone());
    }
    plan
}

/// One device and backend's first measured speed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Calibration {
    pub device: String,
    pub backend: String,
    pub model: String,
    pub decode_tok_s: f64,
    pub prefill_tok_s: Option<f64>,
    /// Measured speed over the catalog's estimate; `None` when the two don't
    /// describe the same placement.
    pub scale: Option<f64>,
    pub at_ms: u64,
}

pub fn calibrations(dir: &Path) -> BTreeMap<String, Calibration> {
    read(dir, CALIBRATION_FILE)
}

fn installed_build(dir: &Path) -> Option<u32> {
    dir.parent()
        .and_then(nyx_core::runtime_download::installed_build)
}

fn calibration_key(p: &LocalProfile, backend: Backend, build: Option<u32>) -> String {
    let gpus: Vec<String> = p
        .gpus
        .iter()
        .map(|g| format!("{}:{}:{}", g.name, g.vram_mb, g.driver))
        .collect();
    format!(
        "{}|{}|{}|{}",
        gpus.join("+"),
        device_name(p, backend),
        backend.label(),
        build.unwrap_or(0)
    )
}

pub fn calibration(dir: &Path, p: &LocalProfile, backend: Backend) -> Option<Calibration> {
    calibrations(dir).remove(&calibration_key(p, backend, installed_build(dir)))
}

fn scale_for(
    p: &LocalProfile,
    backend: Backend,
    placement: Placement,
    model: &Path,
    decode: f64,
) -> Option<f64> {
    let m = autoconfig::catalog_model_for(model)?;
    let picker = p.picker_profile(None);
    let fits = match picker.budget().0 {
        Memory::Gpu | Memory::Unified => backend != Backend::Cpu && placement == Placement::Gpu,
        Memory::System => backend == Backend::Cpu,
    };
    if !fits || local_picker::is_partial_offload(&picker, m) {
        return None;
    }
    let est = local_picker::speed_here(&picker, m, None);
    (est > 0.0 && decode.is_finite() && decode > 0.0)
        .then(|| (decode / est).clamp(SCALE_MIN, SCALE_MAX))
}

/// Fill this device's calibration row once. A row without a scale gives way
/// to a later reading that has one.
fn calibrate(dir: &Path, run: &Measured<'_>, source_draft: bool) -> Result<(), String> {
    if source_draft {
        return Ok(());
    }
    let key = calibration_key(run.profile, run.backend, installed_build(dir));
    let scale = scale_for(
        run.profile,
        run.backend,
        run.placement,
        run.model,
        run.speed.decode_tok_s,
    );
    let held = calibrations(dir).remove(&key);
    if held.is_some_and(|c| c.scale.is_some() || scale.is_none()) {
        return Ok(());
    }
    let row = Calibration {
        device: device_name(run.profile, run.backend),
        backend: run.backend.label().into(),
        model: model_name(run.model),
        decode_tok_s: run.speed.decode_tok_s,
        prefill_tok_s: run.speed.prefill_tok_s,
        scale,
        at_ms: nyx_core::now_ms(),
    };
    update::<BTreeMap<String, Calibration>, _>(dir, CALIBRATION_FILE, |all| {
        all.insert(key, row);
    })
}

struct Measured<'a> {
    profile: &'a LocalProfile,
    backend: Backend,
    placement: Placement,
    model: &'a Path,
    speed: FirstLoadSpeed,
}

impl Measured<'_> {
    fn timing(&self, source: Source, preset: Option<Preset>) -> Timing {
        Timing {
            at_ms: nyx_core::now_ms(),
            model: model_name(self.model),
            device: device_name(self.profile, self.backend),
            backend: self.backend.label().into(),
            decode_tok_s: self.speed.decode_tok_s,
            prefill_tok_s: self.speed.prefill_tok_s,
            source,
            preset: preset.map(|p| p.label().into()),
        }
    }
}

/// The first-load bench's reading on this device.
pub(super) fn note_first_load(
    config_dir: &Path,
    p: &LocalProfile,
    backend: Backend,
    model: &Path,
    speed: FirstLoadSpeed,
) {
    if backend != Backend::Cpu && autoconfig::backend_failed(p, backend) {
        return;
    }
    let Some(loaded) = local_sidecar::loaded().filter(|l| l.model == model) else {
        return;
    };
    let Some(launch) = loaded.launch.as_ref() else {
        return;
    };
    let dir = store_dir(config_dir);
    let run = Measured {
        profile: p,
        backend,
        placement: placement_on(launch, backend),
        model,
        speed,
    };
    let _ = record(&dir, run.timing(Source::FirstLoad, None));
    let _ = calibrate(&dir, &run, launch.draft.is_some());
}

fn placement_on(launch: &LaunchArgs, backend: Backend) -> Placement {
    if backend == Backend::Cpu {
        Placement::Cpu
    } else if running_backend(launch) == backend && launch.whole_on_gpu() {
        Placement::Gpu
    } else {
        Placement::Split
    }
}

fn running_backend(l: &LaunchArgs) -> Backend {
    if l.cpu_only || (!l.fit && l.ngl == 0) {
        Backend::Cpu
    } else {
        l.backend
    }
}

/// `cache` with this device's calibration. The loaded backend's row wins;
/// else the most preferred calibrated backend for this hardware.
pub(super) fn calibrated(
    config_dir: &Path,
    cache: BenchCache,
    loaded: Option<Backend>,
) -> BenchCache {
    let dir = store_dir(config_dir);
    if !dir.join(CALIBRATION_FILE).is_file() {
        return cache;
    }
    let Some(p) = autoconfig::launch_profile() else {
        return cache;
    };
    let all = calibrations(&dir);
    let build = installed_build(&dir);
    let scale = |b: Backend| {
        all.get(&calibration_key(&p, b, build))
            .and_then(|c| c.scale)
    };
    let found = match loaded {
        Some(b) => scale(b),
        None => local_profile::BACKEND_ORDER
            .into_iter()
            .filter(|b| !autoconfig::backend_failed(&p, *b))
            .find_map(scale),
    };
    match found {
        Some(f) => cache.with_calibration(f.clamp(SCALE_MIN, SCALE_MAX)),
        None => cache,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trial {
    pub preset: String,
    pub decode_tok_s: Option<f64>,
    pub prefill_tok_s: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub preset: Preset,
    pub model: String,
    pub device: String,
    pub backend: String,
    pub decode_tok_s: f64,
    pub prefill_tok_s: Option<f64>,
    /// Time saved against the default on a typical reply, in percent.
    pub gain_pct: f64,
    pub trials: Vec<Trial>,
    pub golden_argv: Vec<String>,
    pub at_ms: u64,
}

fn preset_key(key: &str, args: &LaunchArgs, dir: &Path) -> String {
    let key = if running_backend(args) == Backend::Cpu {
        autoconfig::key_for_backend(key, Backend::Cpu).unwrap_or_else(|| key.to_string())
    } else {
        key.to_string()
    };
    format!("{key}|engine{}", installed_build(dir).unwrap_or(0))
}

fn saved_presets(dir: &Path) -> BTreeMap<String, Saved> {
    read(dir, PRESETS_FILE)
}

/// The launch flags of `l`, with file paths cut to their names.
pub fn golden_argv(l: &LaunchArgs) -> Vec<String> {
    l.to_args()
        .into_iter()
        .map(|a| {
            let path = Path::new(&a);
            let absolute = path.is_absolute() || a.starts_with('/') || a.get(1..3) == Some(":\\");
            if absolute {
                a.rsplit(['/', '\\']).next().unwrap_or(&a).to_string()
            } else {
                a
            }
        })
        .collect()
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn pin_for_test(plan: &autoconfig::Planned, preset: Preset) {
    let (base, key, dir) = plan;
    let saved = Saved {
        preset,
        model: "tiny".into(),
        device: "Test GPU".into(),
        backend: running_backend(base).label().into(),
        decode_tok_s: 40.0,
        prefill_tok_s: Some(800.0),
        gain_pct: 10.0,
        trials: Vec::new(),
        golden_argv: golden_argv(base),
        at_ms: 0,
    };
    save_preset(dir, &preset_key(key, base, dir), saved).unwrap();
}

fn save_preset(dir: &Path, key: &str, saved: Saved) -> Result<(), String> {
    let golden = serde_json::json!({
        "model": saved.model,
        "device": saved.device,
        "backend": saved.backend,
        "preset": saved.preset.label(),
        "args": saved.golden_argv,
    });
    update::<BTreeMap<String, Saved>, _>(dir, PRESETS_FILE, |all| {
        all.insert(key.to_string(), saved);
    })?;
    write(dir, GOLDEN_FILE, &golden)
}

// --- Launch planning hook ----------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Forced {
    pub backend: Option<Backend>,
    pub preset: Option<Preset>,
}

thread_local! {
    static FORCED: Cell<Forced> = const { Cell::new(Forced { backend: None, preset: None }) };
    static MEASURING: Cell<bool> = const { Cell::new(false) };
}

/// Plans launches on this thread with `forced` until dropped.
struct Forcing(PhantomData<*const ()>);

impl Forcing {
    fn hold(forced: Forced) -> Self {
        FORCED.with(|f| f.set(forced));
        MEASURING.with(|m| m.set(true));
        Forcing(PhantomData)
    }
}

impl Drop for Forcing {
    fn drop(&mut self) {
        FORCED.with(|f| f.set(Forced::default()));
        MEASURING.with(|m| m.set(false));
    }
}

/// This thread is starting a launch the profiler times.
pub(super) fn measuring() -> bool {
    MEASURING.with(Cell::get)
}

/// This thread is starting one of the profiler's trial launches.
pub(super) fn trial() -> bool {
    FORCED.with(|f| {
        let f = f.get();
        f.backend.is_some() || f.preset.is_some()
    })
}

pub(super) fn forced_backend() -> Option<Backend> {
    FORCED.with(|f| f.get().backend)
}

/// The launch with the preset this thread is trying, else the one kept for
/// this model and device. `None` leaves the planner's own tuning.
pub(super) fn planned(
    dir: &Path,
    key: &str,
    base: &LaunchArgs,
    env: &Envelope<'_>,
) -> Option<LaunchArgs> {
    let forced = FORCED.with(|f| f.get());
    if let Some(preset) = forced.preset {
        return apply(preset, base, env).or_else(|| apply(Preset::Standard, base, env));
    }
    if !dir.join(PRESETS_FILE).is_file() {
        return None;
    }
    let saved = saved_presets(dir).remove(&preset_key(key, base, dir))?;
    apply(saved.preset, base, env).or_else(|| apply(Preset::Standard, base, env))
}

// --- Crash count ---------------------------------------------------------------

/// Crashes in the ten minutes before `now_ms`.
pub fn recent_crashes(events: &[local_health::Event], now_ms: u64) -> u32 {
    let mut count = 0;
    let mut last: Option<u64> = None;
    for e in events {
        if e.ts_ms > now_ms
            || now_ms - e.ts_ms > CRASH_WINDOW_MS
            || !CRASH_EVENTS.contains(&e.event.as_str())
        {
            continue;
        }
        if last.is_none_or(|l| e.ts_ms.saturating_sub(l) > CRASH_GAP_MS) {
            count += 1;
        }
        last = Some(e.ts_ms);
    }
    count
}

// --- Runs --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Bench,
    Compare,
    Tune,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Detecting,
    Calibrating,
    Timing,
    Saving,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub mode: Mode,
    pub phase: Phase,
    pub step: usize,
    pub steps: usize,
    pub label: String,
}

static JOB: Mutex<Option<Progress>> = Mutex::new(None);
/// The engine and model the running measurement works on.
static JOB_PATHS: Mutex<Option<SidecarPaths>> = Mutex::new(None);
static BUSY_JOB: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);

struct JobGuard;

impl JobGuard {
    fn start(mode: Mode) -> Result<Self, String> {
        if BUSY_JOB.swap(true, Ordering::SeqCst) {
            return Err("Another speed measurement is running.".into());
        }
        CANCEL.store(false, Ordering::SeqCst);
        progress(
            mode,
            Phase::Detecting,
            0,
            0,
            "Reading this computer's hardware",
        );
        Ok(JobGuard)
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        *JOB.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *JOB_PATHS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        CANCEL.store(false, Ordering::SeqCst);
        BUSY_JOB.store(false, Ordering::SeqCst);
    }
}

fn progress(mode: Mode, phase: Phase, step: usize, steps: usize, label: impl Into<String>) {
    if BUSY_JOB.load(Ordering::SeqCst) {
        *JOB.lock().unwrap_or_else(|e| e.into_inner()) = Some(Progress {
            mode,
            phase,
            step,
            steps,
            label: label.into(),
        });
    }
}

/// A measurement is running.
pub(super) fn running() -> bool {
    BUSY_JOB.load(Ordering::SeqCst)
}

/// Ask the running measurement to stop after its current step.
pub fn cancel() {
    if BUSY_JOB.load(Ordering::SeqCst) {
        CANCEL.store(true, Ordering::SeqCst);
    }
}

enum Miss {
    Stopped,
    Failed(String),
}

/// One timed launch.
struct Timed {
    launch: LaunchArgs,
    backend: Backend,
    speed: FirstLoadSpeed,
    /// VRAM left once it was loaded.
    free_vram_mb: Option<u64>,
}

trait Timer {
    fn time(&mut self, binary: &Path, forced: Forced) -> Result<Timed, Miss>;
}

fn interrupted() -> bool {
    CANCEL.load(Ordering::SeqCst)
        || local_sidecar::speed_test_wanted_back()
        || local_gov::gpu_contended()
        || local_gov::paused()
        || !local::switched_on()
}

struct Engine<'a> {
    model: &'a Path,
    profile: &'a LocalProfile,
}

fn fastest(mut time: impl FnMut() -> Result<FirstLoadSpeed, Miss>) -> Result<FirstLoadSpeed, Miss> {
    let mut best: Option<FirstLoadSpeed> = None;
    for _ in 0..RUNS {
        let s = time()?;
        if best.is_none_or(|b| cost(s) < cost(b)) {
            best = Some(s);
        }
    }
    best.ok_or_else(|| Miss::Failed("no reply was timed".into()))
}

impl Timer for Engine<'_> {
    fn time(&mut self, binary: &Path, forced: Forced) -> Result<Timed, Miss> {
        if interrupted() {
            return Err(Miss::Stopped);
        }
        let _forcing = Forcing::hold(forced);
        let paths = SidecarPaths {
            binary: binary.to_path_buf(),
            model: self.model.to_path_buf(),
        };
        let (want, key, dir) = autoconfig::launch_for(&paths.binary, &paths.model)
            .map_err(Miss::Failed)?
            .ok_or_else(|| Miss::Failed("this model's header couldn't be read".into()))?;
        let backend = running_backend(&want);
        let caps_before = autoconfig::load_tuned(&dir);
        let healthy: Vec<Backend> = local_profile::BACKEND_ORDER
            .into_iter()
            .filter(|b| *b != Backend::Cpu && !autoconfig::backend_failed(self.profile, *b))
            .collect();
        let had_notice = local_sidecar::gpu_notice().is_some();
        let tried = (|| {
            let side = local_sidecar::start_engine(&paths).map_err(Miss::Failed)?;
            let launch = side
                .launch()
                .cloned()
                .ok_or_else(|| Miss::Failed("the model started without a plan".into()))?;
            let same = if forced.preset.is_some() {
                same_knobs(&want, &launch)
            } else {
                running_backend(&launch) == backend
            };
            if !same {
                return Err(Miss::Failed(
                    "the engine had to change these settings to start".into(),
                ));
            }
            let speed = fastest(|| {
                if interrupted() {
                    return Err(Miss::Stopped);
                }
                let s = local_bench::measure_uncached(&side.base_url(), &side.token, side.routed())
                    .map_err(Miss::Failed)?;
                let on = side.verify_backend();
                if let Some(why) = ran_elsewhere(backend, on, forced.backend.is_some()) {
                    return Err(Miss::Failed(why));
                }
                Ok(s)
            })?;
            let free_vram_mb = (backend != Backend::Cpu)
                .then(|| autoconfig::free_now().vram_free_mb)
                .flatten();
            side.stop();
            Ok(Timed {
                launch,
                backend,
                speed,
                free_vram_mb,
            })
        })();
        // A trial run says nothing about the launch users run.
        restore_caps(&dir, &key, &caps_before);
        for b in healthy {
            if autoconfig::backend_failed(self.profile, b) {
                autoconfig::forget_backend_failed(self.profile, b);
            }
        }
        if !had_notice {
            local_sidecar::clear_gpu_notice();
        }
        tried
    }
}

/// Why a timing can't count for `want`. An unnamed backend counts for the
/// engine's own pick and for the CPU, whose launch turns the GPUs off.
fn ran_elsewhere(want: Backend, on: Option<Backend>, forced: bool) -> Option<String> {
    match on {
        Some(b) if b == want => None,
        None if !forced || want == Backend::Cpu => None,
        on => Some(format!(
            "the model ran on {} instead of {}",
            on.map_or("an unknown backend", Backend::label),
            want.label()
        )),
    }
}

fn same_knobs(a: &LaunchArgs, b: &LaunchArgs) -> bool {
    running_backend(a) == running_backend(b)
        && a.batch == b.batch
        && a.run.ubatch == b.run.ubatch
        && a.threads == b.threads
        && a.threads_batch == b.threads_batch
}

fn restore_caps(dir: &Path, key: &str, before: &BTreeMap<String, autoconfig::Tuned>) {
    let mut after = autoconfig::load_tuned(dir);
    let mut changed = false;
    for k in [
        Some(key.to_string()),
        autoconfig::key_for_backend(key, Backend::Cpu),
    ]
    .into_iter()
    .flatten()
    {
        if after.get(&k) != before.get(&k) {
            changed = true;
            match before.get(&k) {
                Some(t) => after.insert(k, t.clone()),
                None => after.remove(&k),
            };
        }
    }
    if changed {
        let _ = write(dir, autoconfig::AUTOTUNE_FILE, &after);
    }
}

/// Seconds one typical reply takes: a 768-token prompt and 128 tokens out.
fn cost(s: FirstLoadSpeed) -> f64 {
    let decode = 128.0 / s.decode_tok_s.max(f64::MIN_POSITIVE);
    let prefill = s
        .prefill_tok_s
        .filter(|p| p.is_finite() && *p > 0.0)
        .map_or(0.0, |p| 768.0 / p);
    decode + prefill
}

/// The preset to keep: the fastest that beats the default by the tuner's
/// margin and leaves VRAM to spare.
fn choose(tried: &[(Preset, Timed)]) -> Option<usize> {
    let (base_preset, base) = tried.first()?;
    if *base_preset != Preset::Standard {
        return None;
    }
    let limit = cost(base.speed) / local_tune::PROMOTE_MARGIN;
    tried
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, (_, t))| {
            cost(t.speed) <= limit
                && t.free_vram_mb
                    .is_none_or(|f| f >= local_tune::HEADROOM_TARGET_MB)
                && (base.speed.prefill_tok_s.is_none() || t.speed.prefill_tok_s.is_some())
        })
        .min_by(|(_, (_, a)), (_, (_, b))| cost(a.speed).total_cmp(&cost(b.speed)))
        .map(|(i, _)| i)
        .or(Some(0))
}

const STOPPED: &str = "Stopped before it finished. Nothing changed.";

fn model_name(model: &Path) -> String {
    autoconfig::catalog_model_for(model)
        .map(|m| m.name.to_string())
        .or_else(|| model.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "local model".into())
}

/// Time the presets `paths` can take and keep the best for this model and device.
fn tune(paths: &SidecarPaths, p: &LocalProfile, timer: &mut dyn Timer) -> Result<Saved, String> {
    let standard = Forced {
        backend: None,
        preset: Some(Preset::Standard),
    };
    let plan = {
        let _forcing = Forcing::hold(standard);
        autoconfig::launch_for(&paths.binary, &paths.model)?
            .ok_or("This model's header couldn't be read, so it can't be tuned.")?
    };
    let (base, key, dir) = &plan;
    let backend = running_backend(base);
    let calibrating = calibration(dir, p, backend).is_none_or(|c| c.scale.is_none());
    progress(
        Mode::Tune,
        if calibrating {
            Phase::Calibrating
        } else {
            Phase::Timing
        },
        1,
        TRIALS_MAX,
        format!(
            "Measuring {} on {}",
            model_name(&paths.model),
            device_name(p, backend)
        ),
    );
    let first = match timer.time(&paths.binary, standard) {
        Ok(t) => t,
        Err(Miss::Stopped) => return Err(STOPPED.into()),
        Err(Miss::Failed(e)) => return Err(format!("Couldn't time the model: {e}")),
    };
    let measure = |t: &Timed, preset| -> Result<(), String> {
        let run = Measured {
            profile: p,
            backend: t.backend,
            placement: placement_on(&t.launch, t.backend),
            model: &paths.model,
            speed: t.speed,
        };
        record(dir, run.timing(Source::Tune, Some(preset)))?;
        calibrate(dir, &run, false)
    };
    measure(&first, Preset::Standard)?;
    let cands = autoconfig::profiler_candidates(
        &paths.binary,
        &paths.model,
        &plan,
        calibration(dir, p, backend).as_ref(),
    )
    .unwrap_or_else(|| vec![Preset::Standard]);
    let mut tried = vec![(Preset::Standard, first)];
    let mut trials = vec![trial_row(Preset::Standard, Some(tried[0].1.speed))];
    let steps = cands.len();
    for (i, preset) in cands.into_iter().enumerate().skip(1) {
        progress(
            Mode::Tune,
            Phase::Timing,
            i + 1,
            steps,
            format!("Trying {}", preset.label().to_lowercase()),
        );
        match timer.time(
            &paths.binary,
            Forced {
                backend: None,
                preset: Some(preset),
            },
        ) {
            Ok(t) if t.backend == backend && !same_knobs(&t.launch, &tried[0].1.launch) => {
                measure(&t, preset)?;
                trials.push(trial_row(preset, Some(t.speed)));
                tried.push((preset, t));
            }
            Ok(_) | Err(Miss::Failed(_)) => trials.push(trial_row(preset, None)),
            Err(Miss::Stopped) => return Err(STOPPED.into()),
        }
    }
    if CANCEL.load(Ordering::SeqCst) {
        return Err(STOPPED.into());
    }
    progress(
        Mode::Tune,
        Phase::Saving,
        steps,
        steps,
        "Saving the best preset",
    );
    let best = choose(&tried).ok_or("Nothing was timed.")?;
    let (preset, won) = &tried[best];
    let base_cost = cost(tried[0].1.speed);
    let saved = Saved {
        preset: *preset,
        model: model_name(&paths.model),
        device: device_name(p, backend),
        backend: backend.label().into(),
        decode_tok_s: won.speed.decode_tok_s,
        prefill_tok_s: won.speed.prefill_tok_s,
        gain_pct: ((1.0 - cost(won.speed) / base_cost) * 100.0).max(0.0),
        trials,
        golden_argv: golden_argv(&won.launch),
        at_ms: nyx_core::now_ms(),
    };
    save_preset(dir, &preset_key(key, base, dir), saved.clone())?;
    Ok(saved)
}

fn trial_row(preset: Preset, speed: Option<FirstLoadSpeed>) -> Trial {
    Trial {
        preset: preset.label().into(),
        decode_tok_s: speed.map(|s| s.decode_tok_s),
        prefill_tok_s: speed.and_then(|s| s.prefill_tok_s),
    }
}

/// Every backend this computer can run the model on, with the engine that
/// carries it. The CPU is always last.
pub fn backends(config_dir: &Path, p: &LocalProfile, binary: &Path) -> Vec<(PathBuf, Backend)> {
    let mut engines = vec![binary.to_path_buf()];
    let standard = server_path(config_dir);
    let rocm = server_path(&rocm_dir(config_dir));
    if binary == standard || binary == rocm {
        for other in [standard, rocm] {
            if other != binary && other.is_file() {
                engines.push(other);
            }
        }
    }
    let mut out: Vec<(PathBuf, Backend)> = Vec::new();
    for engine in engines {
        for b in autoconfig::usable_backends(p, &engine) {
            if b != Backend::Cpu
                && !out.iter().any(|(_, o)| *o == b)
                && !autoconfig::backend_failed(p, b)
            {
                out.push((engine.clone(), b));
            }
        }
    }
    out.push((binary.to_path_buf(), Backend::Cpu));
    out
}

fn compare(
    config_dir: &Path,
    paths: &SidecarPaths,
    p: &LocalProfile,
    dir: &Path,
    timer: &mut dyn Timer,
) -> Result<(), String> {
    let list = backends(config_dir, p, &paths.binary);
    let steps = list.len();
    let mut timed = 0;
    let mut problem = String::new();
    for (i, (binary, backend)) in list.iter().enumerate() {
        progress(
            Mode::Compare,
            Phase::Timing,
            i + 1,
            steps,
            format!("Timing {}", backend.label()),
        );
        let forced = Forced {
            backend: Some(*backend),
            preset: Some(Preset::Standard),
        };
        match timer.time(binary, forced) {
            Ok(t) if t.backend != *backend => {
                problem = format!("the model couldn't run on {}", backend.label());
            }
            Ok(t) => {
                let run = Measured {
                    profile: p,
                    backend: t.backend,
                    placement: placement_on(&t.launch, t.backend),
                    model: &paths.model,
                    speed: t.speed,
                };
                record(dir, run.timing(Source::Compare, None))?;
                calibrate(dir, &run, false)?;
                timed += 1;
            }
            Err(Miss::Failed(e)) => problem = e,
            Err(Miss::Stopped) => return Err("The comparison stopped early.".into()),
        }
    }
    if timed == 0 {
        return Err(format!("Couldn't time the model: {problem}"));
    }
    Ok(())
}

/// Time the model that is loaded now. `false` when none is.
fn bench_loaded(config_dir: &Path, dir: &Path, p: &LocalProfile) -> Result<bool, String> {
    let Some(loaded) = local_sidecar::loaded() else {
        return Ok(false);
    };
    let busy = local_sidecar::busy();
    let Some(end) = busy.endpoint() else {
        return Ok(false);
    };
    let Some(launch) = loaded.launch.as_ref() else {
        return Err("Restart the local model, then bench it.".into());
    };
    progress(
        Mode::Bench,
        Phase::Timing,
        1,
        1,
        format!("Timing {}", model_name(&loaded.model)),
    );
    let speed = fastest(|| {
        if CANCEL.load(Ordering::SeqCst) {
            return Err(Miss::Stopped);
        }
        local_bench::measure_uncached(&end.base_url, &end.token, end.routed).map_err(Miss::Failed)
    });
    let speed = match speed {
        Ok(s) => s,
        Err(Miss::Stopped) => return Err("Stopped the bench.".into()),
        Err(Miss::Failed(e)) => return Err(format!("Couldn't time the model: {e}")),
    };
    let backend = local_sidecar::confirm_loaded_backend(&end.token)
        .unwrap_or_else(|| running_backend(launch));
    let run = Measured {
        profile: p,
        backend,
        placement: placement_on(launch, backend),
        model: &loaded.model,
        speed,
    };
    record_bench(config_dir, dir, run.timing(Source::Bench, None))?;
    calibrate(dir, &run, launch.draft.is_some())?;
    Ok(true)
}

fn ready(config_dir: &Path) -> Result<(), String> {
    if !local::switched_on() {
        return Err("Turn on Use Local AI on this computer first.".into());
    }
    if local_gov::gpu_contended() {
        return Err("A game is using the GPU. Try again after it.".into());
    }
    if local_gov::paused() {
        return Err(format!(
            "The local model is paused because {}.",
            local_gov::reason()
        ));
    }
    if local_sidecar::engine_installing() {
        return Err("The local engine is installing. Try again when it finishes.".into());
    }
    if local_sidecar::runtime(config_dir) == local_sidecar::Runtime::Loading
        || local_sidecar::in_flight() > 0
    {
        return Err("The local model is busy. Try again when it finishes.".into());
    }
    local_gov::may_start(nyx_core::now_ms())
}

fn current_paths(config_dir: &Path) -> Option<SidecarPaths> {
    let mut paths = local_sidecar::resolve_paths(config_dir)?;
    paths.model = match local_sidecar::loaded() {
        Some(l) if l.model.is_file() => l.model,
        _ => local_spec::timed_model(&paths),
    };
    Some(local_engine_ab::repick(&paths))
}

/// Run one measurement on the current local model.
pub fn run(config_dir: &Path, mode: Mode) -> Result<View, String> {
    let _job = JobGuard::start(mode)?;
    ready(config_dir)?;
    if !autoconfig::has_profile() {
        device::read_now();
    }
    let p = autoconfig::launch_profile().ok_or("Couldn't read this computer's hardware yet.")?;
    let dir = autoconfig::tune_dir().unwrap_or_else(|| store_dir(config_dir));
    let paths = current_paths(config_dir).ok_or("Set up a local engine and model first.")?;
    *JOB_PATHS.lock().unwrap_or_else(|e| e.into_inner()) = Some(paths.clone());
    if mode == Mode::Tune && autoconfig::state() == GovState::Throttle {
        return Err("This computer is busy. Tune the model once it's quieter.".into());
    }
    let was_loaded = local_sidecar::loaded().is_some();
    if mode == Mode::Bench && was_loaded && bench_loaded(config_dir, &dir, &p)? {
        drop(_job);
        return Ok(view(config_dir));
    }
    let done = {
        let _gate = local_sidecar::speed_test_gate();
        ready(config_dir)?;
        let _plain = local_spec::PlainRuns::hold();
        local_sidecar::stop_global();
        let mut engine = Engine {
            model: &paths.model,
            profile: &p,
        };
        let done = match mode {
            Mode::Bench => {
                progress(
                    Mode::Bench,
                    Phase::Timing,
                    1,
                    1,
                    format!("Timing {}", model_name(&paths.model)),
                );
                match engine.time(&paths.binary, Forced::default()) {
                    Ok(t) => {
                        let run = Measured {
                            profile: &p,
                            backend: t.backend,
                            placement: placement_on(&t.launch, t.backend),
                            model: &paths.model,
                            speed: t.speed,
                        };
                        record_bench(config_dir, &dir, run.timing(Source::Bench, None))
                            .and_then(|()| calibrate(&dir, &run, false))
                    }
                    Err(Miss::Stopped) => Err("Stopped the bench.".into()),
                    Err(Miss::Failed(e)) => Err(format!("Couldn't time the model: {e}")),
                }
            }
            Mode::Compare => compare(config_dir, &paths, &p, &dir, &mut engine),
            Mode::Tune => tune(&paths, &p, &mut engine).map(drop),
        };
        local_spec::forget_running();
        done
    };
    if was_loaded && local::switched_on() && !local_gov::gpu_contended() {
        progress(mode, Phase::Saving, 1, 1, "Loading the model again");
        let _ = local_sidecar::ensure_global(config_dir);
    }
    done?;
    drop(_job);
    Ok(view(config_dir))
}

/// Go back to the planner's own settings for the current model.
pub fn reset(config_dir: &Path) -> Result<View, String> {
    if BUSY_JOB.load(Ordering::SeqCst) {
        return Err("Wait for the measurement to finish.".into());
    }
    let dir = autoconfig::tune_dir().unwrap_or_else(|| store_dir(config_dir));
    let model = current_paths(config_dir).map(|p| model_name(&p.model));
    update::<BTreeMap<String, Saved>, _>(&dir, PRESETS_FILE, |all| {
        all.retain(|_, s| Some(&s.model) != model.as_ref());
    })?;
    let _ = std::fs::remove_file(dir.join(GOLDEN_FILE));
    if local_sidecar::loaded().is_some() {
        local_gov::request_restart();
        if local_sidecar::in_flight() == 0 && !local_gov::paused() {
            let _ = local_sidecar::ensure_global(config_dir);
        }
    }
    Ok(view(config_dir))
}

// --- View ----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hardware {
    pub device: String,
    pub vram_mb: u64,
    pub ram_mb: u64,
    pub cores: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedView {
    pub label: String,
    #[serde(flatten)]
    pub saved: Saved,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub model: Option<String>,
    pub hardware: Option<Hardware>,
    /// Backends a comparison would time.
    pub backends: Vec<String>,
    pub history: Vec<Timing>,
    pub comparison: Vec<Timing>,
    pub calibration: Vec<Calibration>,
    pub saved: Option<SavedView>,
    pub crashes_per_10_min: u32,
    pub progress: Option<Progress>,
}

/// The latest timing of `model` on each backend, fastest first.
fn comparison_of(all: &[Timing], model: &str) -> Vec<Timing> {
    let mut latest: BTreeMap<&str, &Timing> = BTreeMap::new();
    for t in all
        .iter()
        .filter(|t| t.model == model && t.source != Source::Tune)
    {
        latest.insert(&t.backend, t);
    }
    let mut out: Vec<Timing> = latest.into_values().cloned().collect();
    out.sort_by(|a, b| b.decode_tok_s.total_cmp(&a.decode_tok_s));
    out
}

/// What Settings shows. Reads saved results only.
pub fn view(config_dir: &Path) -> View {
    let progress = JOB.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let dir = autoconfig::tune_dir().unwrap_or_else(|| store_dir(config_dir));
    let profile = autoconfig::launch_profile();
    let paths = match JOB_PATHS.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        Some(paths) => Some(paths),
        None if progress.is_some() => local_sidecar::resolve_paths(config_dir),
        None => current_paths(config_dir),
    };
    let model = paths.as_ref().map(|p| model_name(&p.model));
    let build = installed_build(&dir);
    let all = history(&dir);
    let mut calibration_rows = Vec::new();
    if let Some(p) = profile.as_ref() {
        let mut table = calibrations(&dir);
        for b in local_profile::BACKEND_ORDER {
            if let Some(row) = table.remove(&calibration_key(p, b, build)) {
                calibration_rows.push(row);
            }
        }
    }
    let saved = match (profile.as_ref(), paths.as_ref()) {
        (Some(p), Some(paths)) => {
            let bytes = gguf::model_bytes(&paths.model);
            let mut table = saved_presets(&dir);
            let planned = autoconfig::planned_backend(p, &paths.binary);
            [planned, Backend::Cpu].into_iter().find_map(|b| {
                let key = autoconfig::tune_key(&paths.model, bytes, p, b);
                table.remove(&format!("{key}|engine{}", build.unwrap_or(0)))
            })
        }
        _ => None,
    };
    View {
        hardware: profile.as_ref().map(|p| Hardware {
            device: p
                .main_gpu()
                .map_or_else(|| "CPU".into(), |g| g.name.clone()),
            vram_mb: p.device_plan().vram_mb(),
            ram_mb: p.ram_mb,
            cores: p.cpu.p_cores,
        }),
        backends: match (profile.as_ref(), paths.as_ref()) {
            (Some(p), Some(paths)) => backends(config_dir, p, &paths.binary)
                .into_iter()
                .map(|(_, b)| b.label().to_string())
                .collect(),
            _ => Vec::new(),
        },
        comparison: model
            .as_deref()
            .map(|m| comparison_of(&all, m))
            .unwrap_or_default(),
        history: all.into_iter().rev().take(HISTORY_SHOWN).collect(),
        calibration: calibration_rows,
        saved: saved.map(|saved| SavedView {
            label: saved.preset.label().into(),
            saved,
        }),
        crashes_per_10_min: recent_crashes(&local_health::read(config_dir), nyx_core::now_ms()),
        model,
        progress,
    }
}

#[cfg(test)]
#[path = "local_profiler_tests.rs"]
mod tests;
