//! The live side of [`nyx_core::hardware_tier`]: at startup it reuses the
//! plan cached for this hardware or builds a new one, then times a short
//! prompt-processing and generation micro-benchmark once per hardware setup.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nyx_core::hardware_tier::{self as tier, EngineSupport, HardwarePlan, MicroBench};
use nyx_core::local_draft::Quiet;
use nyx_core::local_profile::{engine_backends, Backend, LocalProfile};
use nyx_core::local_setup::{local_models, model_by_id, LocalModel};

use super::local_sidecar::{self, SidecarPaths};
use super::{local_autoconfig as autoconfig, local_bench, local_flags, local_gov, local_health};

/// How long the micro-benchmark keeps timing.
const BENCH_FOR: Duration = Duration::from_secs(10);
/// Idle time before the micro-benchmark starts on its own.
const SETTLE: Duration = Duration::from_secs(20);
const MAX_TRIES: u8 = 2;
const YIELDED: &str = "a reply needs the model";
/// Longest one measurement may take on a slow CPU.
const MEASURE_SECS: u64 = 60;

struct Live {
    path: PathBuf,
    profile: LocalProfile,
    backends: Vec<Backend>,
    plan: HardwarePlan,
    since: Instant,
    tries: u8,
    running: bool,
    reprobe_due: bool,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
#[cfg(test)]
pub(super) static TEST_LOCK: Mutex<()> = Mutex::new(());
/// The micro-benchmark is running.
static BENCHING: AtomicBool = AtomicBool::new(false);

/// Whether the micro-benchmark is running. The caller holds the speed test
/// gate while this is set.
pub(super) fn benching() -> bool {
    BENCHING.load(Ordering::SeqCst)
}

struct Benching {
    /// This run started an engine of its own.
    private: bool,
}

impl Benching {
    fn start() -> Self {
        BENCHING.store(true, Ordering::SeqCst);
        Benching { private: false }
    }
}

impl Drop for Benching {
    fn drop(&mut self) {
        if self.private {
            super::local_spec::forget_running();
        }
        BENCHING.store(false, Ordering::SeqCst);
    }
}

fn live() -> MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a llama.cpp build's `--help` says it supports. Unknown support
/// (no help text) keeps the defaults.
pub fn support_from_help(help: &str) -> EngineSupport {
    let options = local_flags::parse_options(help);
    if options.is_empty() {
        return EngineSupport::default();
    }
    let has = |a: &str, b: &str| options.contains(a) || options.contains(b);
    let q8 = |flag: &str, short: &str| {
        help.lines()
            .skip_while(|l| {
                !(l.trim_start().starts_with(short) || l.trim_start().starts_with(flag))
            })
            .take(4)
            .any(|l| l.contains("q8_0"))
    };
    EngineSupport {
        q8_kv: has("--cache-type-k", "-ctk")
            && has("--cache-type-v", "-ctv")
            && has("--flash-attn", "-fa")
            && q8("--cache-type-k", "-ctk,")
            && q8("--cache-type-v", "-ctv,"),
        fit: has("--fit", "-fit"),
    }
}

fn backends_beside(binary: &Path) -> Vec<Backend> {
    let files: Vec<String> = binary
        .parent()
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let names: Vec<&str> = files.iter().map(String::as_str).collect();
    let found = engine_backends(&names);
    // A statically linked engine lists no backend library beside it.
    if found.iter().all(|b| *b == Backend::Cpu) {
        Vec::new()
    } else {
        found
    }
}

/// The plan for `profile`, reusing the cached bench and headroom while the
/// hardware is the same, and saving the result.
pub fn load_or_build(
    path: &Path,
    profile: &LocalProfile,
    backends: &[Backend],
    engine: EngineSupport,
) -> HardwarePlan {
    let pool = tier::detect(profile, backends).pool;
    let cached = tier::load_cached(path, profile).filter(|c| c.pool == pool);
    let (bench, headroom) = match cached {
        Some(c) => (c.bench, Some(c.headroom_mb)),
        None => (None, None),
    };
    let plan = tier::plan(profile, backends, local_models(), engine, bench, headroom);
    let _ = tier::save_cached(path, &plan);
    let thresholds_path = path.with_file_name("route_thresholds.json");
    let _ = nyx_core::route_telemetry::sync_thresholds_for_hardware(&thresholds_path, &plan);
    plan
}

/// Profiles this machine once its hardware is read.
pub fn start(config_dir: &Path, profile: &LocalProfile) {
    let profile = &LocalProfile {
        gpus: autoconfig::launch_gpus(profile.gpus.clone()),
        ..profile.clone()
    };
    let binary = local_sidecar::find_binary(config_dir);
    let (engine, backends) = match &binary {
        Some(b) => (
            support_from_help(&local_flags::help_text(b)),
            backends_beside(b),
        ),
        None => (EngineSupport::default(), Vec::new()),
    };
    let path = config_dir.join(tier::CACHE_FILE);
    let plan = load_or_build(&path, profile, &backends, engine);
    super::telemetry::refresh_thresholds_cache(config_dir, &plan);
    tier::set_live_model(plan.model_id.as_deref().and_then(model_by_id));
    log(config_dir, &plan);
    *live() = Some(Live {
        path,
        profile: profile.clone(),
        backends,
        plan,
        since: Instant::now(),
        tries: 0,
        running: false,
        reprobe_due: false,
    });
}

fn log(config_dir: &Path, plan: &HardwarePlan) {
    let detail = format!(
        "tier {} on {}: {}, {} {} context, escalation {}",
        plan.tier.level(),
        plan.backend,
        plan.model_id.as_deref().unwrap_or("no local model"),
        plan.kv.arg(),
        plan.ctx_ceiling,
        plan.escalation
    );
    local_health::log_to(config_dir, "hardware_tier", Some(&detail), None);
}

#[cfg(test)]
thread_local! {
    static PLAN_FOR_TESTS: std::cell::RefCell<Option<HardwarePlan>> =
        const { std::cell::RefCell::new(None) };
}

/// Drop a plan an earlier test left in this process.
#[cfg(test)]
pub(crate) fn forget_live_for_tests() {
    *live() = None;
}

/// Test hook: [`current`] and [`escalation_bar`] read this plan.
#[cfg(test)]
pub(crate) struct PlanForTests;

#[cfg(test)]
impl PlanForTests {
    pub(crate) fn set(plan: HardwarePlan) -> Self {
        PLAN_FOR_TESTS.with(|p| *p.borrow_mut() = Some(plan));
        Self
    }
}

#[cfg(test)]
impl Drop for PlanForTests {
    fn drop(&mut self) {
        PLAN_FOR_TESTS.with(|p| *p.borrow_mut() = None);
    }
}

pub fn current() -> Option<HardwarePlan> {
    #[cfg(test)]
    if let Some(plan) = PLAN_FOR_TESTS.with(|p| p.borrow().clone()) {
        return Some(plan);
    }
    live().as_ref().map(|l| l.plan.clone())
}

pub fn tier() -> Option<tier::HardwareTier> {
    live().as_ref().map(|l| l.plan.tier)
}

pub fn ctx_ceiling() -> Option<u32> {
    live().as_ref().map(|l| l.plan.ctx_ceiling)
}

pub fn escalation_bar() -> Option<u8> {
    current().map(|p| p.escalation)
}

/// Normalized `<os>/<backend>` string for routing telemetry.
pub fn os_backend() -> String {
    match live().as_ref() {
        Some(l) => nyx_core::route_telemetry::format_os_backend(l.profile.os, &l.plan.backend),
        None => nyx_core::route_telemetry::format_os_backend(std::env::consts::OS, "cpu"),
    }
}

/// Requests a silent micro-benchmark re-probe on the next quiet tick and
/// refreshes the tier plan once measured.
pub fn request_reprobe() {
    if let Some(l) = live().as_mut() {
        l.reprobe_due = true;
        l.tries = 0;
        l.since = Instant::now().checked_sub(SETTLE).unwrap_or(l.since);
    }
}

/// The catalog model for this machine's tier.
pub fn model() -> Option<&'static LocalModel> {
    tier::live_model()
}

/// Keeps the first micro-benchmark result for this hardware, or replaces it
/// when a silent re-probe was requested.
pub(super) fn record(config_dir: &Path, bench: MicroBench) {
    if model_by_id(&bench.model_id).is_none()
        || !live()
            .as_ref()
            .is_some_and(|l| l.plan.bench.is_none() || l.reprobe_due)
    {
        return;
    }
    // The engine may have been installed since startup.
    let found = local_sidecar::find_binary(config_dir).map(|b| {
        (
            backends_beside(&b),
            support_from_help(&local_flags::help_text(&b)),
        )
    });
    let plan = {
        let mut guard = live();
        let Some(l) = guard
            .as_mut()
            .filter(|l| l.plan.bench.is_none() || l.reprobe_due)
        else {
            return;
        };
        let mut engine = l.plan.engine;
        if let Some((backends, support)) = found {
            l.backends = backends;
            engine = support;
        }
        let headroom = (tier::detect(&l.profile, &l.backends).pool == l.plan.pool)
            .then_some(l.plan.headroom_mb);
        l.plan = tier::plan(
            &l.profile,
            &l.backends,
            local_models(),
            engine,
            Some(bench),
            headroom,
        );
        l.reprobe_due = false;
        let _ = tier::save_cached(&l.path, &l.plan);
        l.plan.clone()
    };
    tier::set_live_model(plan.model_id.as_deref().and_then(model_by_id));
    log(config_dir, &plan);
}

pub(super) fn bench_of(model_id: &str, s: local_bench::FirstLoadSpeed) -> Option<MicroBench> {
    Some(MicroBench {
        model_id: model_id.to_string(),
        prefill_tok_s: s.prefill_tok_s?,
        decode_tok_s: s.decode_tok_s,
    })
}

fn quiet_enough(q: &Quiet) -> bool {
    q.calm && !q.on_battery && !q.game && q.in_flight == 0 && q.model_idle_secs >= 15
}

/// Starts the micro-benchmark in the background when this hardware has
/// none yet (or a re-probe was requested) and the machine is idle.
pub fn tick(config_dir: &Path, q: &Quiet) {
    if !quiet_enough(q) || super::contention::holds_back() {
        return;
    }
    {
        let mut guard = live();
        let Some(l) = guard.as_mut() else { return };
        if (l.plan.bench.is_some() && !l.reprobe_due)
            || l.running
            || l.tries >= MAX_TRIES
            || l.since.elapsed() < SETTLE
        {
            return;
        }
        l.running = true;
        l.tries += 1;
        // The next try waits about ten minutes.
        l.since = Instant::now() + Duration::from_secs(600);
    }
    let dir = config_dir.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("hardware-bench".into())
        .spawn(move || {
            let result = run_bench(&dir);
            let yielded = result.as_ref().is_err_and(|why| why == YIELDED);
            match result {
                Ok(bench) => record(&dir, bench),
                Err(why) => local_health::log_to(&dir, "hardware_bench_skipped", Some(&why), None),
            }
            if let Some(l) = live().as_mut() {
                l.running = false;
                if yielded {
                    l.tries -= 1;
                }
            }
        });
    if spawned.is_err() {
        if let Some(l) = live().as_mut() {
            l.running = false;
        }
    }
}

/// Launches the bench engine with `--fit on` so llama.cpp sizes the layers
/// to free memory. Where the launcher turned fitting off on purpose
/// (Windows dedicated VRAM, a reserved MTP cache), its plan stays.
pub fn fitted(mut args: autoconfig::LaunchArgs, supported: bool) -> autoconfig::LaunchArgs {
    args.draft = None;
    let gpu = !args.runs_on_cpu() && (args.fit || args.ngl > 0);
    if supported && gpu && !args.run.fit_off && !args.fit {
        args.fallback_offload = Some((args.ngl, args.n_cpu_moe));
        args.fit = true;
        args.ngl = args.all_layers;
        args.n_cpu_moe = None;
    }
    args
}

fn run_bench(config_dir: &Path) -> Result<MicroBench, String> {
    let _gate = local_sidecar::speed_test_gate();
    if !super::local::switched_on() {
        return Err("Local AI is off".into());
    }
    if local_gov::gpu_contended()
        || super::contention::holds_back()
        || local_sidecar::in_flight() > 0
        || super::local_resident::held()
        || local_sidecar::runtime(config_dir) == local_sidecar::Runtime::Loading
    {
        return Err(YIELDED.into());
    }
    let _quiet = super::local_history::Quiet::hold();
    let mut benching = Benching::start();
    if let (Some(end), Some(loaded)) = (local_sidecar::global_endpoint(), local_sidecar::loaded()) {
        let id = autoconfig::catalog_model_for(&loaded.model)
            .ok_or("the loaded model isn't in the catalog")?
            .id;
        if loaded.launch.as_ref().is_some_and(|l| l.draft.is_some()) {
            return Err("the loaded model runs a drafter".into());
        }
        let stop = || {
            local_sidecar::speed_test_wanted_back()
                || end.in_flight.load(std::sync::atomic::Ordering::SeqCst) > 0
        };
        let speed = time_for(BENCH_FOR, &stop, &mut || {
            local_bench::measure_briefly(&end.base_url, &end.token, end.routed, MEASURE_SECS)
        })?;
        local_sidecar::confirm_loaded_backend(&end.token).ok_or("the loaded model changed")?;
        return bench_of(id, speed).ok_or_else(|| "no prompt speed was measured".into());
    }
    if local_sidecar::is_loaded_or_loading() {
        return Err(YIELDED.into());
    }
    let mut paths: SidecarPaths =
        local_sidecar::resolve_paths(config_dir).ok_or("no local model is set up")?;
    let (m, file) = local_sidecar::on_disk(config_dir)
        .into_iter()
        .filter(|(m, _)| model_by_id(m.id).is_some() && m.is_chat())
        .min_by_key(|(m, _)| m.run_mb)
        .ok_or("no catalog model is on disk")?;
    paths.model = file;
    benching.private = true;
    let _plain = super::local_spec::PlainRuns::hold();
    let support = support_from_help(&local_flags::help_text(&paths.binary));
    let side = local_sidecar::start_with(&paths, |a| fitted(a, support.fit))?;
    let speed = time_for(
        BENCH_FOR,
        &local_sidecar::speed_test_wanted_back,
        &mut || {
            local_bench::measure_briefly(&side.base_url(), &side.token, side.routed(), MEASURE_SECS)
        },
    )?;
    side.verify_backend()
        .ok_or("the backend could not be verified")?;
    side.stop();
    bench_of(m.id, speed).ok_or_else(|| "no prompt speed was measured".into())
}

/// Repeats `measure` until `budget` has passed and returns the mean.
pub fn time_for(
    budget: Duration,
    stop: &dyn Fn() -> bool,
    measure: &mut dyn FnMut() -> Result<local_bench::FirstLoadSpeed, String>,
) -> Result<local_bench::FirstLoadSpeed, String> {
    let started = Instant::now();
    let mut runs = Vec::new();
    loop {
        if stop() {
            return Err(YIELDED.into());
        }
        match measure() {
            Ok(s) => runs.push(s),
            Err(e) if runs.is_empty() => return Err(e),
            Err(_) => break,
        }
        if started.elapsed() >= budget || runs.len() >= 8 {
            break;
        }
    }
    let n = runs.len() as f64;
    let decode_tok_s = runs.iter().map(|s| s.decode_tok_s).sum::<f64>() / n;
    let prefill: Vec<f64> = runs.iter().filter_map(|s| s.prefill_tok_s).collect();
    Ok(local_bench::FirstLoadSpeed {
        decode_tok_s,
        prefill_tok_s: (!prefill.is_empty())
            .then(|| prefill.iter().sum::<f64>() / prefill.len() as f64),
    })
}

#[cfg(test)]
#[path = "hardware_profiler_tests.rs"]
mod tests;
