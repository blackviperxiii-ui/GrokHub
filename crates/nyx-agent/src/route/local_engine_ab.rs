//! Vulkan or ROCm on an AMD card, decided by timing both on this computer
//! (see [`nyx_core::rocm_engine`]). The standard engine is what runs until a
//! comparison here finds ROCm faster, and again whenever ROCm fails.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use nyx_core::local_profile::{Backend, GpuVendor, LocalProfile};
use nyx_core::rocm_engine::{self as re, Candidate, Check, Comparison, Speed};
use nyx_core::runtime_download as rd;

use super::local_sidecar::{self, Sidecar, SidecarPaths};
use super::{local_autoconfig as autoconfig, local_bench, local_gov, local_health, local_spec};

/// Timed replies per engine; the middle one counts.
const RUNS: usize = 3;

const HSA_OVERRIDE: &str = "HSA_OVERRIDE_GFX_VERSION";

/// Models that only started on the standard engine since the app opened.
static REFUSED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn refused(model: &Path) -> bool {
    let list = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    list.iter().any(|m| m == model)
}

/// The app's config folder and whether `binary` is its ROCm engine. `None`
/// for an engine from `PATH` or the environment.
fn managed(binary: &Path) -> Option<(PathBuf, bool)> {
    let dir = binary.parent()?.parent()?;
    if rd::server_path(dir) != binary {
        return None;
    }
    match dir.parent() {
        Some(config) if re::rocm_dir(config) == dir => Some((config.to_path_buf(), true)),
        _ => Some((dir.to_path_buf(), false)),
    }
}

/// The oldest engine build that knows the model in `model`.
fn min_build(model: &Path) -> u32 {
    autoconfig::catalog_model_for(model)
        .and_then(|m| m.min_llama_build)
        .unwrap_or(0)
}

fn setup(config_dir: &Path, p: &LocalProfile, c: &Candidate) -> String {
    re::setup_key(&p.gpus, rd::marked_build(config_dir), &c.manifest)
}

/// The engine for `model`: `standard`, or the ROCm one when the comparison on
/// this computer picked it and it hasn't failed since.
pub fn pick(config_dir: &Path, standard: PathBuf, model: &Path) -> PathBuf {
    if !re::choice_path(config_dir).is_file() || standard != rd::server_path(config_dir) {
        return standard;
    }
    let Some(p) = autoconfig::launch_profile() else {
        return standard;
    };
    if refused(model) || autoconfig::backend_failed(&p, Backend::Rocm) {
        return standard;
    }
    let check = re::check_host(&p.gpus);
    let Check::Ready(c) = &check else {
        return standard;
    };
    let setup = setup(config_dir, &p, c);
    re::chosen(config_dir, &check, &setup, min_build(model)).unwrap_or(standard)
}

/// `paths` with the engine [`pick`] gives its model now.
pub(super) fn repick(paths: &SidecarPaths) -> SidecarPaths {
    let binary = match managed(&paths.binary) {
        Some((config, _)) => pick(&config, rd::server_path(&config), &paths.model),
        None => paths.binary.clone(),
    };
    SidecarPaths {
        binary,
        model: paths.model.clone(),
    }
}

/// `start` on the engine [`pick`] gives; a ROCm engine that doesn't start the
/// model on the GPU is replaced by the standard one.
pub(super) fn start_on_pick(
    paths: &SidecarPaths,
    start: impl Fn(&SidecarPaths) -> Result<Sidecar, String>,
) -> Result<Sidecar, String> {
    // Without the hardware read, `repick` can't know a kept choice holds.
    let kept = managed(&paths.binary).is_some_and(|(c, _)| re::choice_path(&c).is_file());
    if kept && !autoconfig::has_profile() {
        crate::device::read_now();
    }
    let picked = repick(paths);
    let Some((config, true)) = managed(&picked.binary) else {
        return start(&picked);
    };
    let why = match start(&picked) {
        Ok(side) => {
            let failed = autoconfig::launch_profile()
                .is_some_and(|p| autoconfig::backend_failed(&p, Backend::Rocm));
            if !failed {
                return Ok(side);
            }
            side.stop();
            "its GPU backend failed".to_string()
        }
        Err(e) => e,
    };
    let standard = start(&SidecarPaths {
        binary: rd::server_path(&config),
        model: picked.model.clone(),
    });
    if standard.is_ok() {
        local_health::log("rocm_engine_off", Some(&why));
        REFUSED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(picked.model);
        local_sidecar::clear_paths_cache();
    }
    standard
}

/// The ROCm engine runs a card as another architecture only by the app's
/// allow-list; a value set outside the app is dropped for it. Other engines
/// keep the user's.
pub(super) fn apply_env(cmd: &mut Command, binary: &Path) {
    if !managed(binary).is_some_and(|(_, rocm)| rocm) {
        return;
    }
    cmd.env_remove(HSA_OVERRIDE);
    let gpus = autoconfig::launch_profile()
        .map(|p| p.gpus)
        .unwrap_or_default();
    if let Check::Ready(c) = re::check_host(&gpus)
        && let Some(version) = c.gfx_override
    {
        cmd.env(HSA_OVERRIDE, version);
    }
}

type Fetcher = Box<dyn Fn() -> Box<dyn rd::Fetch> + Send + Sync>;
static FETCHER: OnceLock<Fetcher> = OnceLock::new();

/// How an unattended comparison downloads the ROCm engine. Without it only
/// [`run`] compares.
pub fn set_fetcher(f: Fetcher) {
    let _ = FETCHER.set(f);
}

/// What a comparison needs, or why there can't be one.
struct Ready {
    profile: LocalProfile,
    candidate: Candidate,
    paths: SidecarPaths,
    setup: String,
}

/// `None` when this computer has nothing to compare.
fn prepare(config_dir: &Path) -> Option<Result<Ready, String>> {
    let profile = autoconfig::launch_profile()?;
    let candidate = match re::check_host(&profile.gpus) {
        Check::Ready(c) => *c,
        Check::Blocked(why) => return Some(Err(format!("ROCm can't run here: {why}."))),
        Check::NotForThisComputer => return None,
    };
    let Some(mut paths) = local_sidecar::resolve_paths(config_dir) else {
        return Some(Err("Set up a local model first.".into()));
    };
    if !managed(&paths.binary).is_some_and(|(dir, _)| dir == config_dir) {
        return Some(Err(
            "Only the app's own engine can be compared, and another one is in use.".into(),
        ));
    }
    paths.binary = rd::server_path(config_dir);
    paths.model = local_spec::timed_model(&paths);
    let setup = setup(config_dir, &profile, &candidate);
    Some(Ok(Ready {
        profile,
        candidate,
        paths,
        setup,
    }))
}

fn model_too_new(r: &Ready) -> bool {
    rd::engine_build(&r.candidate.manifest.version) < Some(min_build(&r.paths.model))
}

/// The kept result for this setup. A win without its engine doesn't count:
/// nothing can run it.
fn result(config_dir: &Path, setup: &str, c: &Candidate) -> Option<Comparison> {
    re::load(config_dir)
        .filter(|r| r.setup == setup)
        .filter(|r| !r.rocm_wins() || re::installed(config_dir, &c.manifest))
}

/// This computer could use ROCm and never compared it on its current setup.
pub(super) fn due(config_dir: &Path) -> bool {
    FETCHER.get().is_some()
        && super::local::switched_on()
        && !local_gov::gpu_contended()
        && matches!(prepare(config_dir), Some(Ok(r))
            if !model_too_new(&r)
                && result(config_dir, &r.setup, &r.candidate).is_none())
}

/// [`run`] with the fetcher the app set.
pub(super) fn run_unattended(config_dir: &Path) -> Option<String> {
    let fetch = FETCHER.get()?();
    Some(run(config_dir, &*fetch).unwrap_or_else(|e| e))
}

/// Time the model on both engines, downloading the ROCm one if needed, and
/// use the faster from now on. `Ok` is the result in words; `Err` is why
/// nothing was decided.
pub fn run(config_dir: &Path, fetch: &dyn rd::Fetch) -> Result<String, String> {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("The engines are being compared already.".into());
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::SeqCst);
        }
    }
    let _done = Done;
    if autoconfig::launch_profile().is_none() {
        crate::device::read_now();
    }
    let r = prepare(config_dir)
        .unwrap_or_else(|| Err("There is no second engine for this computer's GPU.".into()))?;
    if model_too_new(&r) {
        return Err(format!(
            "This model needs a newer engine than the ROCm one ({}). Pick another model to compare.",
            r.candidate.manifest.version
        ));
    }
    not_now(config_dir)?;
    install(config_dir, &r.candidate, fetch)?;
    // Requests wait until the result is kept, instead of loading a second
    // copy or an engine that is being removed. Both run the model alone.
    let _gate = local_sidecar::speed_test_gate();
    // The download may have taken minutes: a reply may be streaming by now.
    not_now(config_dir)?;
    let _plain = local_spec::PlainRuns::hold();
    let c = compare(config_dir, &r)?;
    re::save(config_dir, &c)?;
    if !c.rocm_wins() {
        // It won't be used, and it takes hundreds of megabytes.
        let _ = std::fs::remove_dir_all(re::rocm_dir(config_dir));
    }
    local_sidecar::clear_paths_cache();
    Ok(c.line())
}

/// Why the model can't be stopped and timed now.
fn not_now(config_dir: &Path) -> Result<(), String> {
    if !super::local::switched_on() {
        return Err("Local AI is off.".into());
    }
    if local_gov::gpu_contended() {
        return Err("A game is using the GPU. Compare the engines after it.".into());
    }
    // A request counts as in flight only once its model has loaded.
    let loading = local_sidecar::runtime(config_dir) == local_sidecar::Runtime::Loading;
    if loading || local_sidecar::in_flight() > 0 {
        return Err("The model is busy with a reply. Compare the engines after it.".into());
    }
    Ok(())
}

/// A start that failed because of what else runs here, not the engine.
fn passing(problem: &str) -> bool {
    use super::local_crash::{classify, CrashKind};
    problem.contains("background picture")
        || classify(problem, "", None, false).kind == CrashKind::PortConflict
}

fn install(config_dir: &Path, c: &Candidate, fetch: &dyn rd::Fetch) -> Result<(), String> {
    if re::installed(config_dir, &c.manifest) {
        return Ok(());
    }
    let dir = re::rocm_dir(config_dir);
    match rd::download_engine(&dir, &c.manifest, fetch, &Default::default(), &mut |_| {}) {
        rd::Outcome::Done { .. } => Ok(()),
        rd::Outcome::Failed(e) => Err(format!("Couldn't get the ROCm engine: {e}")),
        rd::Outcome::BadChecksum => {
            Err("The ROCm engine download didn't match its checksum, so it was deleted.".into())
        }
        rd::Outcome::Paused { .. } | rd::Outcome::Cancelled => {
            Err("The ROCm engine download stopped.".into())
        }
    }
}

/// Why an engine has no speed.
enum Miss {
    /// A reply is waiting for the model.
    WantedBack,
    Failed(String),
}

fn compare(config_dir: &Path, r: &Ready) -> Result<Comparison, String> {
    local_sidecar::stop_global();
    // An old failure would plan the CPU; this is ROCm's next try.
    autoconfig::forget_backend_failed(&r.profile, Backend::Rocm);
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).clear();

    let wanted_back = || "The comparison stopped for a reply. Try it again later.".to_string();
    let vulkan = match speed(&r.paths, Backend::Vulkan) {
        Ok(s) => s,
        Err(Miss::WantedBack) => return Err(wanted_back()),
        Err(Miss::Failed(e)) => return Err(format!("Couldn't time the Vulkan engine: {e}")),
    };
    let rocm_paths = SidecarPaths {
        binary: rd::server_path(&re::rocm_dir(config_dir)),
        model: r.paths.model.clone(),
    };
    let (rocm, problem) = match speed(&rocm_paths, Backend::Rocm) {
        Ok(s) => (Some(s), None),
        Err(Miss::WantedBack) => return Err(wanted_back()),
        Err(Miss::Failed(e)) => {
            // The result keeps ROCm off by itself. A remembered failure would
            // warn about the GPU on the standard engine's next start.
            autoconfig::forget_backend_failed(&r.profile, Backend::Rocm);
            local_sidecar::clear_gpu_notice();
            if passing(&e) {
                return Err(format!("Couldn't time the ROCm engine: {e}"));
            }
            (None, Some(e))
        }
    };
    // A game that started meanwhile slowed the runs or moved them to the CPU.
    if local_gov::gpu_contended() {
        return Err("A game started using the GPU. Compare the engines after it.".into());
    }
    Ok(Comparison {
        setup: r.setup.clone(),
        model: r
            .paths
            .model
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        at_ms: nyx_core::now_ms(),
        vulkan,
        rocm,
        problem,
    })
}

/// The median of [`RUNS`] timed replies on the engine in `paths`, only when
/// the model really ran on `backend`.
fn speed(paths: &SidecarPaths, backend: Backend) -> Result<Speed, Miss> {
    if local_sidecar::speed_test_wanted_back() {
        return Err(Miss::WantedBack);
    }
    let side = local_sidecar::start_engine(paths).map_err(Miss::Failed)?;
    let mut runs = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        if local_sidecar::speed_test_wanted_back() {
            return Err(Miss::WantedBack);
        }
        let s = local_bench::measure_uncached(&side.base_url(), &side.token, side.routed())
            .map_err(Miss::Failed)?;
        // A router loads the model on its first request, so look after one.
        let on = side.verify_backend();
        if on != Some(backend) {
            return Err(Miss::Failed(format!(
                "the model ran on {} instead of {}.",
                on.map_or("an unknown backend", Backend::label),
                backend.label()
            )));
        }
        runs.push(Speed {
            decode_tok_s: s.decode_tok_s,
            prefill_tok_s: s.prefill_tok_s,
        });
    }
    side.stop();
    re::median(runs).ok_or_else(|| Miss::Failed("no reply was timed.".into()))
}

const NOT_COMPARED: &str = "Using Vulkan. ROCm hasn't been compared yet.";

/// Which engine this computer uses and why, for Settings. `None` when it
/// can't compare engines.
pub fn view(config_dir: &Path) -> Option<String> {
    let r = prepare(config_dir)?.ok()?;
    Some(status(
        config_dir,
        &r.profile,
        &r.setup,
        &r.candidate,
        Some(&r.paths.model),
    ))
}

fn status(
    config_dir: &Path,
    p: &LocalProfile,
    setup: &str,
    candidate: &Candidate,
    model: Option<&Path>,
) -> String {
    let Some(c) = result(config_dir, setup, candidate) else {
        return NOT_COMPARED.into();
    };
    let build = rd::engine_build(&candidate.manifest.version);
    if c.rocm_wins() && model.is_some_and(|m| build < Some(min_build(m))) {
        return "Using Vulkan: this model needs a newer engine than the ROCm one.".into();
    }
    let failed = model.is_some_and(refused) || autoconfig::backend_failed(p, Backend::Rocm);
    if c.rocm_wins() && failed {
        return "Using Vulkan: ROCm was faster but failed later.".into();
    }
    c.line()
}

/// The self-check's lines: each AMD card's architecture and where the ROCm
/// engine stands.
pub fn facts(config_dir: &Path) -> Vec<String> {
    let Some(p) = autoconfig::launch_profile() else {
        return Vec::new();
    };
    let mut out: Vec<String> = p
        .gpus
        .iter()
        .filter(|g| g.vendor == GpuVendor::Amd && g.discrete())
        .map(|g| {
            format!(
                "GPU {}: architecture {}, PCI id {}.",
                g.name,
                g.gfx.as_deref().unwrap_or("unknown"),
                g.device_id.as_deref().unwrap_or("unknown")
            )
        })
        .collect();
    match re::check_host(&p.gpus) {
        Check::NotForThisComputer => {}
        Check::Blocked(why) => out.push(format!("ROCm engine: not used, because {why}.")),
        Check::Ready(c) => {
            let setup = setup(config_dir, &p, &c);
            let model = local_sidecar::find_model(config_dir);
            out.push(format!(
                "ROCm engine: {}",
                status(config_dir, &p, &setup, &c, model.as_deref())
            ));
        }
    }
    out
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
#[path = "local_engine_ab_tests.rs"]
mod tests;
