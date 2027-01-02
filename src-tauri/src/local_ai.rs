//! Settings → Local AI: what Auto picks for this PC (`local_picker::score`),
//! the model files the user added, an optional preferred-model pin (empty =
//! Auto), the Advanced engine tuning, what hardware detection could not see,
//! and the tray's state chip. Auto is the default: when `preferredModel` is
//! set, that installed model force-loads, stays loaded, and replaces online
//! routes until the user returns to Auto.
//!
//! Choices live in `local_ai.json` in the GrokHub config folder, the added
//! files under `ownFiles`, the pin under `preferredModel`. A file from before
//! (with the old Auto / Manual `mode` and a `localModel.selected` pick) is
//! read by [`load`]: a picked model file becomes an added file, a catalog
//! pick goes back to Auto, and tuning saved under Auto is dropped. The
//! `app.json` `localModel` on/off switch is separate: `local_use` owns it, and
//! the typo tidy (`prompt_tidy`) only reads it. The game, idle and battery
//! switches and the app lists go to `local/governor.json`, which the cabin's
//! governor reads.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nyx_agent::route::{
    local_autoconfig, local_gov, local_live, local_perf, local_sidecar, local_task,
};
use nyx_core::local_discover::{self, FoundModel, Source};
use nyx_core::local_governor::{Level, Rules};
use nyx_core::local_picker::{self, BenchCache, Bucket, CpuSimd, Memory, Pick, Profile};
use nyx_core::local_profile::{self as lp, Gpu};
use nyx_core::local_setup::{self as ls, LocalModel};
use serde::{Deserialize, Serialize};

use crate::local_engine::{self, DraftOffer, DraftProgress, EngineInfo};

pub const FILE: &str = "local_ai.json";
pub const HARDWARE_CACHE_FILE: &str = "local-ai-hardware-cache.json";
pub const HARDWARE_CACHE_VERSION: u32 = 1;
pub const HARDWARE_CACHE_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;

const CTX_MIN: u32 = 2_048;
const CTX_MAX: u32 = 131_072;
const NGL_MAX: u32 = 999;
const IDLE_MAX_MIN: u32 = 240;

/// Settings → Local AI → Advanced: engine tuning that applies whenever it's
/// set (blank is Auto), idle unload, and the game app lists. Saved under
/// `manual`. Device and memory-cap rows were removed: the launcher picks the
/// backend, and governor budgets stay fixed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Manual {
    pub ngl: Option<u32>,
    pub ctx: Option<u32>,
    pub threads: Option<u32>,
    /// Prompt-processing threads; may use SMT threads. Unset keeps them at
    /// the performance cores.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads_batch: Option<u32>,
    /// MoE layers whose experts stay in RAM.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n_cpu_moe: Option<u32>,
    /// Split a model across two or more graphics cards; off keeps it on the
    /// biggest one.
    pub split_gpus: bool,
    /// `auto`, `q8` or `q4`.
    pub kv: String,
    /// `auto` (the engine's default), `distribute` or `isolate`. Shown and
    /// used only on machines with several NUMA nodes.
    pub numa: String,
    /// Minutes without a request before the model unloads.
    pub idle_minutes: u32,
    /// Idle unload never fires (`local_perf` gets `u64::MAX`).
    pub never_unload: bool,
    /// Apps that never count as a game, even fullscreen.
    pub allow_apps: Vec<String>,
    /// Apps that always count as a game.
    pub deny_apps: Vec<String>,
}

impl Default for Manual {
    fn default() -> Self {
        Manual {
            ngl: None,
            ctx: None,
            threads: None,
            threads_batch: None,
            n_cpu_moe: None,
            split_gpus: true,
            kv: "auto".into(),
            numa: "auto".into(),
            idle_minutes: 20,
            never_unload: false,
            allow_apps: Vec::new(),
            deny_apps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LocalAiConfig {
    pub pause_for_games: bool,
    pub use_idle_time: bool,
    /// Local AI slows down on battery.
    pub throttle_on_battery: bool,
    /// Switch to a smaller, faster model on disk when measured decode falls
    /// below 2.0 tok/s. Off by default.
    pub auto_switch_too_slow: bool,
    pub manual: Manual,
    /// Model files the user added (`.gguf` paths). Auto scores them on merit
    /// (size, speed) alongside downloaded catalog models.
    pub own_files: Vec<String>,
    /// Third-party model files whose notice the user has read.
    pub notice_seen: Vec<String>,
    /// Catalog id or `.gguf` path to force-load. Empty string is Auto.
    #[serde(default)]
    pub preferred_model: String,
}

impl Default for LocalAiConfig {
    fn default() -> Self {
        LocalAiConfig {
            pause_for_games: true,
            use_idle_time: true,
            throttle_on_battery: true,
            auto_switch_too_slow: false,
            manual: Manual::default(),
            own_files: Vec::new(),
            notice_seen: Vec::new(),
            preferred_model: String::new(),
        }
    }
}

fn one_of(value: &str, allowed: &[&str]) -> String {
    let v = value.trim().to_ascii_lowercase();
    if allowed.contains(&v.as_str()) {
        v
    } else {
        "auto".into()
    }
}

/// Trimmed paths, each once, in order.
fn paths(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in list.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        if !out.iter().any(|o| o == p) {
            out.push(p.to_string());
        }
    }
    out
}

fn app_list(apps: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for app in apps.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(app)) {
            out.push(app.to_string());
        }
    }
    out
}

impl LocalAiConfig {
    /// Every number back in range: `threads` at most the machine's
    /// `max_threads`.
    pub fn clamped(mut self, max_threads: u32) -> Self {
        let m = &mut self.manual;
        m.kv = one_of(&m.kv, &["auto", "q8", "q4"]);
        m.numa = one_of(&m.numa, &["auto", "distribute", "isolate"]);
        m.ngl = m.ngl.map(|n| n.min(NGL_MAX));
        m.ctx = m.ctx.map(|c| c.clamp(CTX_MIN, CTX_MAX));
        m.threads = m.threads.map(|t| t.clamp(1, max_threads.max(1)));
        m.threads_batch = m.threads_batch.map(|t| t.clamp(1, max_threads.max(1)));
        m.idle_minutes = m.idle_minutes.clamp(1, IDLE_MAX_MIN);
        m.allow_apps = app_list(&m.allow_apps);
        m.deny_apps = app_list(&m.deny_apps);
        self.own_files = paths(&self.own_files);
        self.notice_seen = paths(&self.notice_seen);
        self.preferred_model = self.preferred_model.trim().to_string();
        self
    }

    /// Seconds of idle before unload: `u64::MAX` when Never unload is on.
    pub fn idle_unload_secs(&self) -> u64 {
        if self.manual.never_unload {
            u64::MAX
        } else {
            u64::from(self.manual.idle_minutes).saturating_mul(60)
        }
    }

    /// What `local/governor.json` holds for these choices.
    pub fn rules(&self) -> Rules {
        Rules {
            allow: self.manual.allow_apps.clone(),
            deny: self.manual.deny_apps.clone(),
            throttle_on_battery: self.throttle_on_battery,
            pause_for_games: self.pause_for_games,
            use_idle_time: self.use_idle_time,
            ..Rules::default()
        }
    }

    /// The launch overrides Advanced sets; a blank one stays on Auto.
    pub fn overrides(&self) -> local_autoconfig::Overrides {
        let m = &self.manual;
        local_autoconfig::Overrides {
            ngl: m.ngl,
            ctx: m.ctx,
            threads: m.threads,
            threads_batch: m.threads_batch,
            n_cpu_moe: m.n_cpu_moe,
            one_gpu: !m.split_gpus,
            kv: match m.kv.as_str() {
                "q8" => Some(local_autoconfig::KvType::Q8),
                "q4" => Some(local_autoconfig::KvType::Q4),
                _ => None,
            },
            numa: nyx_agent::route::local_load::Numa::parse(&m.numa),
        }
    }
}

pub fn path(config_dir: &Path) -> PathBuf {
    config_dir.join(FILE)
}

/// A missing or broken file gives the defaults. A file from before the
/// model picker went away is read as [`from_old`] says.
pub fn load(config_dir: &Path) -> LocalAiConfig {
    let Some(raw) = std::fs::read_to_string(path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
    else {
        return LocalAiConfig::default();
    };
    let config = serde_json::from_value(raw.clone()).unwrap_or_default();
    from_old(&raw, config)
}

/// The old page had an Auto / Manual `mode` and a model pick
/// (`localModel.selected`). A picked model file becomes an added file; a
/// catalog pick goes back to Auto. Tuning only counted under Manual, so
/// tuning saved under Auto is dropped rather than switched on now.
fn from_old(raw: &serde_json::Value, mut config: LocalAiConfig) -> LocalAiConfig {
    let pick = raw
        .get("localModel")
        .and_then(|m| m.get("selected"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let is_file = Path::new(pick)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"));
    if is_file && !config.own_files.iter().any(|f| f == pick) {
        config.own_files.push(pick.to_string());
    }
    if raw.get("mode").and_then(serde_json::Value::as_str) == Some("auto") {
        let m = &mut config.manual;
        (m.ngl, m.ctx, m.threads, m.kv) = (None, None, None, "auto".into());
    }
    config
}

static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Last preferred-model load failure shown in Settings until Auto or a retry.
static MANUAL_LOAD_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn take_manual_load_error() -> Option<String> {
    MANUAL_LOAD_ERROR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn set_manual_load_error(err: Option<String>) {
    *MANUAL_LOAD_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = err;
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    let dir = path.parent().ok_or("no folder for the settings file")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp.{}.{seq}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Hands Advanced choices to the live engine: launch overrides and the idle
/// unload timeout (`local_perf` for the next start, the running sidecar at once).
/// A preferred model keeps Keep loaded on across restarts of this process.
pub fn apply(config: &LocalAiConfig) {
    local_autoconfig::set_overrides(config.overrides());
    local_perf::set_ctx_override(config.manual.ctx.map(u64::from));
    let secs = config.idle_unload_secs();
    local_perf::set_idle_unload_secs(Some(secs));
    local_sidecar::set_idle_unload_secs(secs);
    local_sidecar::set_auto_switch_too_slow(config.auto_switch_too_slow);
    if !config.preferred_model.trim().is_empty() {
        local_sidecar::set_keep_loaded(true);
    }
}

fn save_locked(config_dir: &Path, config: &LocalAiConfig) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    write(&path(config_dir), &raw)?;
    let gov = config_dir.join("local").join("governor.json");
    let mut rules = config.rules();
    // The shell has no Unload row; keep the cabin's choice from the file.
    if let Ok(text) = std::fs::read_to_string(&gov) {
        rules.unload_for_games = Rules::from_json(&text).unload_for_games;
    }
    let rules = serde_json::to_string_pretty(&rules).map_err(|e| e.to_string())?;
    write(&gov, &rules)?;
    apply(config);
    Ok(())
}

/// Saves the choices and the governor's rules, and applies the overrides.
pub fn save(config_dir: &Path, config: &LocalAiConfig) -> Result<(), String> {
    let _held = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    save_locked(config_dir, config)
}

/// Which reader found the GPUs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuReader {
    NvidiaSmi,
    /// Linux DRM or the Windows display-adapter registry.
    Platform,
    Vulkan,
    None,
}

/// One hardware read. `None` is a reading that failed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub gpus: Vec<Gpu>,
    pub reader: GpuReader,
    pub unified: bool,
    pub ram_mb: Option<u64>,
    pub free_disk_mb: Option<u64>,
    pub simd: CpuSimd,
    pub llama_build: Option<u32>,
    pub disk_kind: lp::DiskKind,
    pub ram_speed_mhz: Option<u32>,
}

/// Stable GPU identity fields used to detect hardware/driver changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuFingerprint {
    pub name: String,
    pub driver: String,
    pub vram_mb: u64,
}

/// Cheap hardware fingerprint stored alongside the cached machine profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareFingerprint {
    pub gpus: Vec<GpuFingerprint>,
    pub ram_mb: Option<u64>,
}

impl HardwareFingerprint {
    pub fn from_gpus_ram(gpus: &[Gpu], ram_mb: Option<u64>) -> Self {
        Self {
            gpus: gpus
                .iter()
                .map(|g| GpuFingerprint {
                    name: g.name.clone(),
                    driver: g.driver.clone(),
                    vram_mb: g.vram_mb,
                })
                .collect(),
            ram_mb,
        }
    }

    pub fn from_machine(machine: &Machine) -> Self {
        Self::from_gpus_ram(&machine.gpus, machine.ram_mb)
    }
}

/// On-disk + in-memory cached hardware profile so opening Local AI doesn't rescan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedHardware {
    pub version: u32,
    pub scanned_at_ms: u64,
    pub fingerprint: HardwareFingerprint,
    pub machine: Machine,
}

static HARDWARE_MEM_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedHardware>>> = OnceLock::new();
static BG_RESCANS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn mem_cache() -> &'static Mutex<HashMap<PathBuf, CachedHardware>> {
    HARDWARE_MEM_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bg_rescans() -> &'static Mutex<HashSet<PathBuf>> {
    BG_RESCANS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn hardware_cache_path(config_dir: &Path) -> PathBuf {
    config_dir.join(HARDWARE_CACHE_FILE)
}

fn read_disk_cache(config_dir: &Path) -> Option<CachedHardware> {
    let raw = std::fs::read_to_string(hardware_cache_path(config_dir)).ok()?;
    let cached: CachedHardware = serde_json::from_str(&raw).ok()?;
    (cached.version == HARDWARE_CACHE_VERSION).then_some(cached)
}

static CACHE_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_cache(config_dir: &Path, entry: &CachedHardware) {
    {
        let mut guard = mem_cache().lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(config_dir.to_path_buf(), entry.clone());
    }
    let _ = std::fs::create_dir_all(config_dir);
    let path = hardware_cache_path(config_dir);
    if let Ok(json) = serde_json::to_string_pretty(entry) {
        let seq = CACHE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = config_dir.join(format!(
            "{HARDWARE_CACHE_FILE}.{}.{seq}.tmp",
            std::process::id()
        ));
        if std::fs::write(&tmp, &json).is_err() || std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn load_cached_hardware(config_dir: &Path) -> Option<CachedHardware> {
    if let Some(hit) = mem_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(config_dir)
        .filter(|c| c.version == HARDWARE_CACHE_VERSION)
        .cloned()
    {
        return Some(hit);
    }
    let disk = read_disk_cache(config_dir)?;
    mem_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(config_dir.to_path_buf(), disk.clone());
    Some(disk)
}

/// The GPUs of a fresh cached hardware profile, without scanning.
pub(crate) fn cached_gpus(config_dir: &Path) -> Option<Vec<Gpu>> {
    load_cached_hardware(config_dir)
        .filter(|c| nyx_core::now_ms().saturating_sub(c.scanned_at_ms) < HARDWARE_CACHE_TTL_MS)
        .map(|c| c.machine.gpus)
}

/// Drops both in-memory and on-disk cached hardware for `config_dir`.
pub fn invalidate_hardware_cache(config_dir: &Path) {
    mem_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(config_dir);
    let _ = std::fs::remove_file(hardware_cache_path(config_dir));
}

/// Invalidates the hardware cache when an error indicates VRAM exhaustion or a
/// model-load failure that may stem from a stale GPU/driver profile.
pub fn maybe_invalidate_on_load_error(config_dir: &Path, err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    let vram_or_load = lower.contains("vram")
        || lower.contains("out of memory")
        || lower.contains("not enough memory")
        || lower.contains("oom")
        || lower.contains("cudamalloc")
        || lower.contains("failed to load")
        || lower.contains("vulkan");
    if vram_or_load {
        invalidate_hardware_cache(config_dir);
        true
    } else {
        false
    }
}

/// Returns a cached [`Machine`] immediately if present, scheduling a non-blocking
/// background refresh once per `config_dir` when older than [`HARDWARE_CACHE_TTL_MS`].
pub(crate) fn cached_machine_with(
    config_dir: &Path,
    now_ms: u64,
    mut full_scan: impl FnMut() -> Machine,
    mut schedule_bg: impl FnMut(),
) -> Machine {
    if let Some(cached) = load_cached_hardware(config_dir) {
        if now_ms.saturating_sub(cached.scanned_at_ms) >= HARDWARE_CACHE_TTL_MS {
            let mut active = bg_rescans().lock().unwrap_or_else(|e| e.into_inner());
            if active.insert(config_dir.to_path_buf()) {
                drop(active);
                schedule_bg();
            }
        }
        return cached.machine;
    }
    let machine = full_scan();
    let entry = CachedHardware {
        version: HARDWARE_CACHE_VERSION,
        scanned_at_ms: now_ms,
        fingerprint: HardwareFingerprint::from_machine(&machine),
        machine: machine.clone(),
    };
    write_cache(config_dir, &entry);
    machine
}

/// Reads cached hardware profile from memory/disk or scans once on cache miss.
pub fn cached_machine(config_dir: &Path) -> Machine {
    cached_machine_with(
        config_dir,
        nyx_core::now_ms(),
        || read_machine(config_dir),
        || {
            let dir_bg = config_dir.to_path_buf();
            std::thread::spawn(move || {
                let _ = force_rescan_machine(&dir_bg);
                bg_rescans()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&dir_bg);
            });
        },
    )
}

/// Forces an immediate full hardware rescan and updates both caches.
pub fn force_rescan_machine(config_dir: &Path) -> Machine {
    let machine = read_machine(config_dir);
    let entry = CachedHardware {
        version: HARDWARE_CACHE_VERSION,
        scanned_at_ms: nyx_core::now_ms(),
        fingerprint: HardwareFingerprint::from_machine(&machine),
        machine: machine.clone(),
    };
    write_cache(config_dir, &entry);
    machine
}

/// Checks whether the cache is missing, expired, or has a different fingerprint;
/// runs `full_scan` only when needed. Returns `true` if a rescan ran.
pub(crate) fn check_fingerprint_with(
    config_dir: &Path,
    now_ms: u64,
    read_fp: impl FnOnce() -> HardwareFingerprint,
    full_scan: impl FnOnce() -> Machine,
) -> bool {
    let Some(cached) = load_cached_hardware(config_dir) else {
        let machine = full_scan();
        let entry = CachedHardware {
            version: HARDWARE_CACHE_VERSION,
            scanned_at_ms: now_ms,
            fingerprint: HardwareFingerprint::from_machine(&machine),
            machine,
        };
        write_cache(config_dir, &entry);
        return true;
    };
    let stale = now_ms.saturating_sub(cached.scanned_at_ms) >= HARDWARE_CACHE_TTL_MS;
    if !stale && read_fp() == cached.fingerprint {
        return false;
    }
    let machine = full_scan();
    let entry = CachedHardware {
        version: HARDWARE_CACHE_VERSION,
        scanned_at_ms: now_ms,
        fingerprint: HardwareFingerprint::from_machine(&machine),
        machine,
    };
    write_cache(config_dir, &entry);
    true
}

fn read_cheap_fingerprint() -> HardwareFingerprint {
    let unified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let gpus = if unified { Vec::new() } else { read_gpus().0 };
    HardwareFingerprint::from_gpus_ram(&gpus, ram_mb())
}

/// Runs the lightweight startup fingerprint check off the UI thread.
pub fn check_fingerprint_at_startup(config_dir: &Path) -> bool {
    check_fingerprint_with(
        config_dir,
        nyx_core::now_ms(),
        read_cheap_fingerprint,
        || read_machine(config_dir),
    )
}

impl Machine {
    /// The picker's view: the graphics cards a launch uses. Integrated GPUs
    /// share RAM and are left out; a disk that couldn't be read never hides a
    /// model.
    pub fn profile(&self) -> Profile {
        let gpus = local_autoconfig::launch_gpus(self.gpus.clone());
        let plan = nyx_core::gpu_list::plan_discrete(&gpus);
        let discrete: Vec<&Gpu> = plan.iter().filter(|g| g.vram_mb > 0).collect();
        let main = discrete.iter().copied().max_by_key(|g| g.vram_mb);
        let amd_windows = cfg!(windows) && main.is_some_and(|g| g.vendor == lp::GpuVendor::Amd);
        Profile {
            gpus_vram_mb: discrete.iter().map(|g| g.vram_mb).collect(),
            unified: self.unified,
            ram_mb: self.ram_mb.unwrap_or(0),
            free_disk_mb: self.free_disk_mb.unwrap_or(u64::MAX),
            simd: self.simd,
            llama_build: self.llama_build,
            gpu_name: main.map(|g| g.name.clone()).unwrap_or_default(),
            amd_windows,
        }
    }
}

/// The speed tests' machine key for this reading, the same one the engine
/// files its first-load measurement under: the live hardware profile's when
/// there is one, else the one this reading gives.
pub fn bench_machine_key(m: &Machine) -> String {
    bench_key_from(
        m,
        nyx_agent::route::local_autoconfig::launch_profile().as_ref(),
    )
}

fn bench_key_from(m: &Machine, live: Option<&lp::LocalProfile>) -> String {
    if let Some(p) = live {
        return nyx_agent::route::local_bench::machine_key_for_profile(p);
    }
    let main = m.gpus.iter().max_by_key(|g| g.vram_mb);
    nyx_agent::route::local_bench::machine_key(
        main.map_or("cpu", |g| g.name.as_str()),
        m.gpus.iter().map(|g| g.vram_mb).sum(),
        m.ram_mb.unwrap_or(0),
        m.disk_kind,
    )
}

/// What detection couldn't see, in words. `env` reads environment variables.
pub fn limits(m: &Machine, os: &str, env: &dyn Fn(&str) -> Option<String>) -> Vec<String> {
    let mut out = Vec::new();
    let blind_card = m
        .gpus
        .iter()
        .find(|g| !g.integrated && !g.unified && g.vram_mb == 0);
    match (m.reader, blind_card) {
        _ if m.unified => {}
        (GpuReader::None, _) => out.push(
            "No GPU reader found (nvidia-smi, the OS display list, or vulkaninfo), so models are sized for RAM.".into(),
        ),
        (GpuReader::Vulkan, Some(g)) => out.push(format!(
            "Vulkan found {} but can't read its memory, so models are sized for RAM.",
            g.name
        )),
        _ => {}
    }
    if m.ram_mb.is_none() {
        out.push("RAM couldn't be read, so every model is sized as if there were none.".into());
    }
    if m.free_disk_mb.is_none() {
        out.push("Free disk space couldn't be read, so models aren't checked against it.".into());
    }
    let wayland = env("XDG_SESSION_TYPE").is_some_and(|s| s.eq_ignore_ascii_case("wayland"));
    let compositor = env("HYPRLAND_INSTANCE_SIGNATURE").is_some() || env("SWAYSOCK").is_some();
    if os == "linux" && wayland && !compositor {
        out.push(format!(
            "On Wayland {} can't see which app is fullscreen, so Pause while gaming only \
             sees games it can detect.",
            nyx_core::brand::product_name()
        ));
    }
    out
}

fn bucket_name(b: Bucket) -> &'static str {
    match b {
        Bucket::Fast => "fast",
        Bucket::Ok => "ok",
        Bucket::Slow => "slow",
        Bucket::TooSlow => "tooSlow",
        Bucket::WontFit => "wontFit",
    }
}

fn memory_words(mem: Memory) -> &'static str {
    match mem {
        Memory::Gpu => "GPU memory",
        Memory::Unified => "unified memory",
        Memory::System => "spare RAM",
    }
}

/// The catalog speed estimate for `m` on `p`, or the speed test's number.
fn speed(p: &Profile, m: &LocalModel, bench: &BenchCache) -> String {
    if let Some(t) = bench.get(m.id) {
        return format!("{t:.1} tok/s measured");
    }
    let est = match p.budget().0 {
        Memory::Gpu => m.tok_s.gpu,
        Memory::Unified => m.tok_s.unified,
        Memory::System => m.tok_s.cpu,
    };
    let est = bench.estimate(p, m, est);
    format!("about {est} tok/s")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub size: String,
    pub quant: String,
    pub ctx: u32,
    pub tok_s: String,
    pub license: String,
    pub badges: Vec<String>,
    /// Its safety training was removed: the one tag every 18+ path goes by
    /// (`local_setup::file_is_uncensored`). Hermes 4 14B shows it only as the
    /// abliterated build.
    pub uncensored: bool,
    pub bucket: &'static str,
    pub reason: String,
    pub preselected: bool,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRow {
    pub path: String,
    pub name: String,
    pub size: String,
    /// "LM Studio", "Ollama", "Nyx Agent models" or "Model file".
    pub source: &'static str,
    /// Not a file from GrokHub's catalog.
    pub third_party: bool,
    /// Its name says its safety training was removed (every catalog build's does).
    pub abliterated: bool,
    /// Picking it shows the notice first: a third-party file not yet seen.
    pub needs_notice: bool,
    /// Why the GGUF safety scanner blocked this file, if any.
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picker {
    /// Recommended first, then May be slow, then Hidden (shown under Show all).
    pub models: Vec<ModelRow>,
    pub on_this_pc: Vec<FileRow>,
    /// What Auto picks for this PC: the tier default.
    pub selected: String,
}

fn row(p: &Profile, x: &Pick, bench: &BenchCache) -> ModelRow {
    let m = x.model;
    ModelRow {
        id: m.id.into(),
        name: m.name.into(),
        size: ls::size_label(ls::total_download_mb(m)),
        quant: m.quant.into(),
        ctx: m.ctx_default,
        tok_s: speed(p, m, bench),
        license: m.license.into(),
        badges: m.badges.iter().map(|b| b.to_string()).collect(),
        uncensored: m.uncensored(),
        bucket: bucket_name(x.bucket),
        reason: x.reason.clone(),
        preselected: x.preselected,
        optional: m.optional,
    }
}

/// A model file the user found or named.
pub fn file_row(path: &Path, bytes: u64, source: &'static str, seen: &[String]) -> FileRow {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let name = local_discover::ollama_name(path).unwrap_or(name);
    named_file_row(path, name, bytes, source, seen)
}

fn named_file_row(
    path: &Path,
    name: String,
    bytes: u64,
    source: &'static str,
    seen: &[String],
) -> FileRow {
    let third_party = !ls::local_models().iter().any(|m| m.owns_file(&name));
    let abliterated = ls::file_is_uncensored(&name);
    let shown = path.display().to_string();
    FileRow {
        // Every catalog build is abliterated, so a first-time pick of one sees
        // the safety notice once, like any file from outside the catalog.
        needs_notice: (third_party || abliterated) && !seen.contains(&shown),
        path: shown,
        name,
        size: ls::size_label(bytes / (1_024 * 1_024)),
        source,
        third_party,
        abliterated,
        blocked: None,
    }
}

pub(crate) fn file_row_from(f: &FoundModel, seen: &[String]) -> FileRow {
    let source = source_name(f.source);
    let mut r = if f.source == Source::Ollama {
        // Ollama's files are named by their hash.
        named_file_row(&f.path, f.name.clone(), f.bytes, source, seen)
    } else {
        file_row(&f.path, f.bytes, source, seen)
    };
    r.blocked = f
        .blocked
        .as_deref()
        .map(nyx_core::gguf_scan::friendly_scan_reason);
    r
}

/// The models folder keeps its `GrokHub` name on disk; it shows by the brand.
static FOLDER_SOURCE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("{} models", nyx_core::brand::product_name()));

fn source_name(s: Source) -> &'static str {
    match s {
        Source::LmStudio => "LM Studio",
        Source::Ollama => "Ollama",
        Source::Folder => FOLDER_SOURCE.as_str(),
    }
}

/// The picker for `p`: catalog rows by bucket, then the files on this PC.
pub fn picker(
    p: &Profile,
    bench: &BenchCache,
    found: &[FoundModel],
    config: &LocalAiConfig,
) -> Picker {
    let picks = local_picker::score(p, ls::local_models(), bench);
    let mut models: Vec<ModelRow> = Vec::new();
    // In each bucket the defaults come first, then the optional makers.
    for bucket in [
        Bucket::Fast,
        Bucket::Ok,
        Bucket::Slow,
        Bucket::TooSlow,
        Bucket::WontFit,
    ] {
        for optional in [false, true] {
            models.extend(
                picks
                    .iter()
                    .filter(|x| x.bucket == bucket && x.model.optional == optional)
                    .map(|x| row(p, x, bench)),
            );
        }
    }
    let on_this_pc = found
        .iter()
        .map(|f| file_row_from(f, &config.notice_seen))
        .collect();
    let selected = models
        .iter()
        .find(|m| m.preselected)
        .map(|m| m.id.clone())
        .unwrap_or_default();
    Picker {
        models,
        on_this_pc,
        selected,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub tier: String,
    pub model: String,
    pub state: String,
    pub reason: String,
    pub tok_s: String,
    pub memory: String,
}

pub fn state_word(level: Level) -> &'static str {
    match level {
        Level::Unload => "Paused",
        Level::Throttle => "Throttled",
        Level::Normal => "Normal",
        Level::RampUp => "Ramping up",
    }
}

/// The Auto status line's parts. `on` is the Use Local AI switch; `set_up`
/// is false until an engine and a model are on disk.
pub fn status(
    p: &Profile,
    picker: &Picker,
    bench: &BenchCache,
    on: bool,
    set_up: bool,
    level: Level,
    reason: &str,
) -> Status {
    status_for(p, picker, bench, on, set_up, level, reason, None)
}

/// The Auto status line's parts, optionally pinned to the actually loaded or
/// explicitly forced model (`active`) so header and Running now agree.
pub fn status_for(
    p: &Profile,
    picker: &Picker,
    bench: &BenchCache,
    on: bool,
    set_up: bool,
    level: Level,
    reason: &str,
    active: Option<(&str, Option<&ls::LocalModel>)>,
) -> Status {
    let (mem, budget) = p.budget();
    let (model, catalog) = match active {
        Some((name, cat)) => (name.to_string(), cat),
        None => {
            let catalog = ls::model_by_id(&picker.selected);
            let model = match catalog {
                Some(m) => m.name.to_string(),
                None => Path::new(&picker.selected)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "None (cloud only)".into()),
            };
            (model, catalog)
        }
    };
    let (state, reason) = if !on {
        (
            "Off".to_string(),
            "Use Local AI on this computer is off.".to_string(),
        )
    } else if set_up {
        (state_word(level).to_string(), reason.to_string())
    } else {
        (
            "Not set up".to_string(),
            "No local engine or model is installed yet.".to_string(),
        )
    };
    Status {
        tier: local_picker::tier(p).into(),
        model,
        state,
        reason,
        tok_s: catalog.map(|m| speed(p, m, bench)).unwrap_or_default(),
        memory: format!("{} of {}", ls::size_label(budget), memory_words(mem)),
    }
}

/// One installed model the Settings selector can pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelChoice {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAiView {
    pub config: LocalAiConfig,
    pub status: Status,
    pub picker: Picker,
    pub limits: Vec<String>,
    /// Two or more graphics cards can share a model, so Advanced offers it.
    pub can_split_gpus: bool,
    pub max_threads: u32,
    /// NUMA nodes with CPUs; the NUMA setting shows above 1.
    pub numa_nodes: u32,
    /// Pinned llama.cpp install: Get engine when missing.
    pub engine: EngineInfo,
    /// Catalog draft pair for the selected model, when not on disk yet.
    pub draft_offer: Option<DraftOffer>,
    /// Every catalog model that still needs its draft pair installed.
    pub draft_offers: Vec<DraftOffer>,
    /// In-flight draft download, when one is running.
    pub draft_progress: Option<DraftProgress>,
    /// What runs now: model, where, speed, draft model, unload.
    pub running: Running,
    /// Use Local AI on this computer.
    pub local_use: crate::local_use::LocalUseView,
    /// Tidy typos on this computer.
    pub tidy: crate::prompt_tidy::TidyView,
    /// Installed models for the preferred-model selector.
    pub model_choices: Vec<ModelChoice>,
    /// Short name for the forced-mode chip when preferred is set.
    pub forced_label: Option<String>,
    /// Last failed preferred-model load; cleared on Auto or a good load.
    pub load_error: Option<String>,
    /// One-click fixes for the last model that ran out of memory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_fix: Option<nyx_agent::route::local_oom::Offer>,
    /// Preferred model is loading right now.
    pub loading_model: bool,
    /// Active unload/load step when a model transition is in progress.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loading_step: Option<local_sidecar::LoadStep>,
    /// The GPU backend failed and the model runs on another backend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_notice: Option<local_sidecar::GpuNotice>,
    /// Vulkan or ROCm, and why. Only on a computer that can compare them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_compare: Option<String>,
    /// Actionable recovery buttons for the last load/crash error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crash_advice: Option<nyx_agent::route::local_crash::CrashAdvice>,
    /// Structured Local Doctor report for Settings → Local AI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doctor: Option<DoctorSummary>,
    /// Quiet badge when this weak client borrows a paired host's GPU.
    #[cfg(desktop)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_gpu: Option<crate::hub_join::HostGpuBadge>,
}

/// Serializable summary of [`nyx_agent::route::local_doctor::Report`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorSummary {
    pub verdict: String,
    pub summary: String,
    pub details: nyx_agent::route::local_doctor::DoctorDetails,
    pub facts: Vec<String>,
}

/// The running-model rows and their two controls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Running {
    pub lines: Vec<String>,
    pub loaded: bool,
    pub kept_loaded: bool,
    /// Dynamic: the best model on disk per task.
    pub dynamic: bool,
    pub dynamic_hint: String,
}

/// The Running now line while Use Local AI on this computer is off and no
/// model is loaded: nothing loads with the next reply.
pub const RUNNING_OFF: &str = "Running now: nothing. Local AI is off, so no model loads.";

/// `on` is Use Local AI on this computer. While it is off nothing loads, so
/// the "loads with the next reply" line would be wrong; a model still
/// finishing an answer shows as usual until it stops.
pub fn running(config_dir: &Path, on: bool) -> Running {
    let live = local_live::snapshot(config_dir);
    let lines = if !on && live.model.is_none() {
        vec![RUNNING_OFF.to_string()]
    } else {
        let mut lines = local_live::lines(&live);
        lines.extend(nyx_agent::route::local_pair::rows());
        lines
    };
    Running {
        lines,
        loaded: live.model.is_some(),
        kept_loaded: live.kept_loaded,
        dynamic: local_task::dynamic(config_dir),
        dynamic_hint: local_task::dynamic_row(local_task::dynamic(config_dir))
            .0
            .to_string(),
    }
}

/// Dynamic on or off, then the page again. Turning it on returns a manual
/// pick to Auto so the pin cannot silently override the switch.
pub fn set_dynamic(config_dir: &Path, on: bool) -> Result<LocalAiView, String> {
    set_dynamic_with(config_dir, on, local_sidecar::ensure_preferred, refreshed)
}

fn set_dynamic_with(
    config_dir: &Path,
    on: bool,
    ensure: impl FnOnce(&Path) -> Result<local_sidecar::PreferredEnsure, String>,
    refresh: impl FnOnce(&Path) -> LocalAiView,
) -> Result<LocalAiView, String> {
    if on && !load(config_dir).preferred_model.trim().is_empty() {
        return set_preferred_with(config_dir, "", ensure, refresh);
    }
    local_task::set_dynamic(config_dir, on)?;
    Ok(refresh(config_dir))
}

/// Keep loaded / Let it unload, then the page again.
pub fn set_keep_loaded(config_dir: &Path, on: bool) -> LocalAiView {
    local_sidecar::set_keep_loaded(on);
    refreshed(config_dir)
}

/// Unload now, then the page again.
pub fn unload_now(config_dir: &Path) -> LocalAiView {
    local_sidecar::stop_global();
    refreshed(config_dir)
}

/// Pin `preferred` (catalog id or path) or clear it for Auto. Auto turns
/// Dynamic on and a pin turns it off. A pin force-loads
/// immediately, keeps the model loaded, and turns Local AI on. A failed load
/// keeps the choice and surfaces [`LocalAiView::load_error`] with no online
/// fallback.
pub fn set_preferred(config_dir: &Path, preferred: &str) -> Result<LocalAiView, String> {
    set_preferred_with(
        config_dir,
        preferred,
        local_sidecar::ensure_preferred,
        refreshed,
    )
}

/// Back to Auto, for a pinned model that is being removed.
pub(crate) fn clear_pin(config_dir: &Path) -> Result<(), String> {
    set_preferred_with(config_dir, "", local_sidecar::ensure_preferred, |_| ())
}

/// Added files the model library deleted. A page read before that may still
/// list them.
static DELETED_FILES: std::sync::Mutex<Vec<(PathBuf, PathBuf)>> = std::sync::Mutex::new(Vec::new());

/// Drop the deleted `file` from the added files.
pub(crate) fn forget_file(config_dir: &Path, file: &Path) -> Result<(), String> {
    DELETED_FILES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((config_dir.to_path_buf(), file.to_path_buf()));
    let _held = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = load(config_dir);
    let before = config.own_files.len();
    config.own_files.retain(|f| Path::new(f) != file);
    if config.own_files.len() == before {
        return Ok(());
    }
    save_locked(config_dir, &config)
}

fn set_preferred_with<T>(
    config_dir: &Path,
    preferred: &str,
    ensure: impl FnOnce(&Path) -> Result<local_sidecar::PreferredEnsure, String>,
    refresh: impl FnOnce(&Path) -> T,
) -> Result<T, String> {
    let preferred = preferred.trim().to_string();
    let mut config = load(config_dir).clamped(max_threads());
    let was_pinned = !config.preferred_model.is_empty();
    config.preferred_model = preferred.clone();
    save(config_dir, &config)?;
    // The pin held Keep loaded on; Auto starts without it.
    if was_pinned && preferred.is_empty() {
        local_sidecar::set_keep_loaded(false);
    }
    // Auto lets Dynamic pick per task; a model picked by hand answers every task.
    local_task::set_dynamic(config_dir, preferred.is_empty())?;
    local_sidecar::clear_paths_cache();
    if preferred.is_empty() {
        set_manual_load_error(None);
        return Ok(refresh(config_dir));
    }
    if !crate::local_use::is_on(config_dir) {
        crate::local_use::set(config_dir, true)?;
    }
    local_sidecar::set_keep_loaded(true);
    local_sidecar::clear_refusals();
    match ensure(config_dir) {
        Ok(
            local_sidecar::PreferredEnsure::Loaded | local_sidecar::PreferredEnsure::DeferredBusy,
        ) => {
            set_manual_load_error(None);
        }
        Ok(local_sidecar::PreferredEnsure::Mismatch) => {
            let wanted =
                local_sidecar::preferred_label(config_dir).unwrap_or_else(|| preferred.clone());
            set_manual_load_error(Some(format!(
                "Could not load {wanted}; the active server is not running that model."
            )));
        }
        Err(err) => {
            maybe_invalidate_on_load_error(config_dir, &err);
            set_manual_load_error(Some(err));
        }
    }
    Ok(refresh(config_dir))
}

#[path = "local_ai_memory_fix.rs"]
mod memory_fix;
pub use memory_fix::apply_memory_fix;

#[cfg(unix)]
fn run(cmd: &str, args: &[&str]) -> Option<String> {
    nyx_agent::device::run(cmd, args)
}

pub(crate) fn read_gpus() -> (Vec<Gpu>, GpuReader) {
    let (gpus, source) = nyx_agent::device::read_gpus();
    let reader = match source {
        nyx_agent::device::GpuSource::NvidiaSmi => GpuReader::NvidiaSmi,
        nyx_agent::device::GpuSource::Platform => GpuReader::Platform,
        nyx_agent::device::GpuSource::Vulkan => GpuReader::Vulkan,
        nyx_agent::device::GpuSource::None => GpuReader::None,
    };
    (gpus, reader)
}

#[cfg(target_os = "linux")]
fn ram_mb() -> Option<u64> {
    ls::parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(target_os = "macos")]
fn ram_mb() -> Option<u64> {
    ls::parse_memsize_bytes(&run("sysctl", &["-n", "hw.memsize"])?)
}

#[cfg(windows)]
fn ram_mb() -> Option<u64> {
    nyx_agent::device::ram_mb()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn ram_mb() -> Option<u64> {
    None
}

#[cfg(unix)]
pub(crate) fn free_disk_mb(dir: &Path) -> Option<u64> {
    ls::parse_df_avail_mb(&run("df", &["-Pk", &dir.to_string_lossy()])?)
}

#[cfg(windows)]
pub(crate) fn free_disk_mb(dir: &Path) -> Option<u64> {
    nyx_agent::device::free_disk_mb(dir)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn free_disk_mb(_dir: &Path) -> Option<u64> {
    None
}

pub(crate) fn models_dir() -> Option<PathBuf> {
    Some(
        nyx_core::paths::user_home()?
            .join(nyx_core::brand::INTERNAL_ID)
            .join("models"),
    )
}

/// The nearest folder that exists, for the free-space read.
pub(crate) fn existing(dir: &Path) -> PathBuf {
    dir.ancestors()
        .find(|d| d.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Reads this machine: GPUs (`nvidia-smi`, else DRM / Windows registry, else
/// Vulkan), RAM, free disk under the models folder, SIMD and the pinned
/// engine build. Runs commands.
pub fn read_machine(config_dir: &Path) -> Machine {
    let unified = cfg!(all(target_os = "macos", target_arch = "aarch64"));
    let (gpus, reader) = if unified {
        (Vec::new(), GpuReader::None)
    } else {
        read_gpus()
    };
    let disk_dir = models_dir().unwrap_or_else(|| config_dir.join("models"));
    let disk_existing = existing(&disk_dir);
    Machine {
        gpus,
        reader,
        unified,
        ram_mb: ram_mb(),
        free_disk_mb: free_disk_mb(&disk_existing),
        simd: CpuSimd::detect(),
        llama_build: nyx_core::runtime_download::manifest_for_host()
            .and_then(|m| local_picker::build_number(&m.version)),
        disk_kind: nyx_agent::device::disk_kind(&disk_existing),
        ram_speed_mhz: nyx_agent::device::ram_speed_mhz(),
    }
}

/// The folders this app keeps downloaded models in.
pub(crate) fn model_dirs(config_dir: &Path) -> Vec<PathBuf> {
    [models_dir(), Some(config_dir.join("models"))]
        .into_iter()
        .flatten()
        .collect()
}

fn found_models(config_dir: &Path) -> Vec<FoundModel> {
    let Some(home) = nyx_core::paths::user_home() else {
        return Vec::new();
    };
    // Files an older scanner moved aside come back when today's scan passes;
    // the rest stay in quarantine with today's reason.
    let kept = local_sidecar::restore_quarantined(config_dir).kept;
    let ollama = std::env::var("OLLAMA_MODELS").ok();
    let dirs = model_dirs(config_dir);
    let mut out: Vec<FoundModel> = local_discover::discover(&home, ollama.as_deref(), &dirs)
        .into_iter()
        // Drafters and vision projectors pair with a model; they aren't one
        // to chat with, and loading one as the model stops the engine.
        .filter(|f| !local_sidecar::helper_gguf(&f.path))
        .collect();
    for f in &mut out {
        if let Some(why) = &f.blocked
            && let Some(root) = dirs.iter().find(|d| f.path.starts_with(d))
            && let Ok(q) = nyx_core::gguf_scan::quarantine(&f.path, root)
        {
            f.blocked = Some(format!("{why} Moved to quarantine."));
            f.path = q;
        }
    }
    for root in &dirs {
        let qdir = root.join("quarantine");
        let Ok(entries) = std::fs::read_dir(&qdir) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            if !p.is_file()
                || !p
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
            {
                continue;
            }
            if out.iter().any(|f| f.path == p) {
                continue;
            }
            let bytes = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let why = kept
                .iter()
                .find(|(k, _)| *k == p)
                .map(|(_, why)| why.clone())
                .or_else(|| {
                    nyx_core::gguf_scan::scan_file(&p)
                        .err()
                        .map(|w| nyx_core::gguf_scan::friendly_scan_reason(&w))
                })
                .unwrap_or_else(|| "This quarantined model file failed the safety check.".into());
            out.push(FoundModel {
                name,
                path: p,
                bytes,
                source: Source::Folder,
                sha256: None,
                blocked: Some(why),
                vision: false,
            });
        }
    }
    out
}

pub fn max_threads() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
}

/// The added files each config dir's page was last shown: a save merges
/// against it, so a file added elsewhere meanwhile (a library download)
/// isn't dropped by a page that never showed it.
static SHOWN_FILES: std::sync::Mutex<Vec<(PathBuf, Vec<String>)>> =
    std::sync::Mutex::new(Vec::new());

fn note_shown(config_dir: &Path, files: &[String]) {
    let mut shown = SHOWN_FILES.lock().unwrap_or_else(|e| e.into_inner());
    shown.retain(|(dir, _)| dir != config_dir);
    shown.push((config_dir.to_path_buf(), files.to_vec()));
}

/// `page` with the added files the page never saw put back: in the saved
/// file now, but not in what the page was last shown.
fn with_files_added_since(config_dir: &Path, mut page: LocalAiConfig) -> LocalAiConfig {
    let deleted = DELETED_FILES.lock().unwrap_or_else(|e| e.into_inner());
    page.own_files.retain(|f| {
        let f = Path::new(f);
        f.exists()
            || !deleted
                .iter()
                .any(|(dir, gone)| dir == config_dir && gone == f)
    });
    drop(deleted);
    let shown = SHOWN_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, seen)) = shown.iter().find(|(dir, _)| dir == config_dir) else {
        return page;
    };
    for f in load(config_dir).own_files {
        if !seen.contains(&f) && !page.own_files.contains(&f) {
            page.own_files.push(f);
        }
    }
    page
}

/// Everything the page shows. Uses the cached hardware profile when fresh.
pub fn view(config_dir: &Path) -> LocalAiView {
    let machine = cached_machine(config_dir);
    view_for_machine(config_dir, &machine)
}

/// Re-runs the full hardware scan, updates the cache, and rebuilds the view.
pub fn rescan(config_dir: &Path) -> LocalAiView {
    let machine = force_rescan_machine(config_dir);
    let v = view_for_machine(config_dir, &machine);
    refresh_tray(&v.status);
    v
}

fn view_for_machine(config_dir: &Path, machine: &Machine) -> LocalAiView {
    let found = found_models(config_dir);
    let set_up = local_sidecar::resolve_paths(config_dir).is_some();
    view_with(
        config_dir,
        machine,
        &found,
        local_engine::engine_info(config_dir),
        set_up,
        |selected| local_engine::draft_offer(config_dir, selected),
        local_engine::draft_offers(config_dir),
    )
}

fn view_with(
    config_dir: &Path,
    machine: &Machine,
    found: &[FoundModel],
    engine: EngineInfo,
    set_up: bool,
    draft_offer: impl FnOnce(&str) -> Option<DraftOffer>,
    draft_offers: Vec<DraftOffer>,
) -> LocalAiView {
    let config = load(config_dir).clamped(max_threads());
    note_shown(config_dir, &config.own_files);
    // A restart must still honor Advanced: apply before the page is painted.
    apply(&config);
    let p = machine.profile();
    let bench =
        nyx_agent::route::local_bench::verified_cache(config_dir, &bench_machine_key(machine));
    let picker = picker(&p, &bench, found, &config);
    let live = local_live::snapshot(config_dir);
    let loaded_catalog =
        local_sidecar::loaded().and_then(|l| nyx_agent::route::local_swap::catalog_for(&l.model));
    let forced_label = local_sidecar::preferred_label(config_dir);
    // A pin whose files aren't all on disk claims no speed and says why.
    let pin_problem = local_sidecar::pin_state(config_dir).problem();
    let forced_catalog = (!config.preferred_model.trim().is_empty() && pin_problem.is_none())
        .then(|| config.preferred_model.trim())
        .and_then(|id| {
            ls::model_by_id(id).or_else(|| {
                local_sidecar::resolve_preferred_file(config_dir)
                    .and_then(|p| nyx_agent::route::local_swap::catalog_for(&p))
            })
        });
    let active_display: Option<(String, Option<&ls::LocalModel>)> = live
        .model
        .clone()
        .map(|name| (name, loaded_catalog))
        .or_else(|| forced_label.clone().map(|name| (name, forced_catalog)));
    let mut status = status_for(
        &p,
        &picker,
        &bench,
        crate::local_use::is_on(config_dir),
        set_up,
        local_gov::level(),
        local_gov::reason(),
        active_display
            .as_ref()
            .map(|(name, cat)| (name.as_str(), *cat)),
    );
    if let Some(problem) = pin_problem
        .as_ref()
        .filter(|_| !set_up && status.state != "Off")
    {
        let mut c = problem.chars();
        let first: String = c
            .next()
            .map(|f| f.to_uppercase().collect())
            .unwrap_or_default();
        status.reason = format!("{first}{}.", c.as_str());
    }
    if let Some(notice) = local_gov::notice().filter(|_| set_up && status.state != "Off") {
        status.reason = format!("{}. {notice}", status.reason);
    }
    let draft_offer = draft_offer(picker.selected.as_str());
    let env = |k: &str| std::env::var(k).ok();
    let model_choices = local_sidecar::model_choices(config_dir)
        .into_iter()
        .map(|c| ModelChoice {
            id: c.id,
            name: c.name,
        })
        .collect();
    let loading_step = local_sidecar::load_step();
    let loading_model = matches!(
        local_sidecar::runtime(config_dir),
        local_sidecar::Runtime::Loading
    ) || loading_step.is_some();
    let start_error = || match local_sidecar::runtime(config_dir) {
        local_sidecar::Runtime::Error(why) => Some(why),
        _ => None,
    };
    let pinned = !config.preferred_model.trim().is_empty();
    let load_error = if pinned {
        pin_problem
            .or_else(take_manual_load_error)
            .or_else(start_error)
    } else if crate::local_use::is_on(config_dir) && !local_gov::paused() {
        start_error()
    } else {
        None
    };
    let memory_fix = crate::local_use::is_on(config_dir)
        .then(|| nyx_agent::route::local_oom::offer(config_dir))
        .flatten();
    let doc_report = nyx_agent::route::local_doctor::diagnose(config_dir);
    let vk_hint = doc_report
        .details
        .vulkan_missing_hint
        .as_deref()
        .map(|pkg| format!("Install {pkg} and rescan to run local models on your GPU."));
    let is_moe = forced_catalog
        .or(loaded_catalog)
        .is_some_and(|m| m.badges.contains(&"moe"));
    let crash_advice = load_error.as_deref().map(|err| {
        let log = local_sidecar::latest_server_log(config_dir);
        let advice = nyx_agent::route::local_crash::classify(err, &log, vk_hint.as_deref(), is_moe)
            .for_setup(pinned, local_engine::standard_engine(config_dir).is_some());
        memory_fix::crash_advice(advice, memory_fix.as_ref())
    });
    let doctor_verdict = match &doc_report.verdict {
        nyx_agent::route::local_doctor::Verdict::Ready => "ready",
        nyx_agent::route::local_doctor::Verdict::Loading => "loading",
        nyx_agent::route::local_doctor::Verdict::Off => "off",
        nyx_agent::route::local_doctor::Verdict::NoEngine => "noEngine",
        nyx_agent::route::local_doctor::Verdict::NoModel => "noModel",
        nyx_agent::route::local_doctor::Verdict::Paused(_) => "paused",
        nyx_agent::route::local_doctor::Verdict::Breaker(_) => "breaker",
        nyx_agent::route::local_doctor::Verdict::Degraded(_) => "degraded",
        nyx_agent::route::local_doctor::Verdict::StartFailed(_) => "startFailed",
    }
    .to_string();
    let doctor = Some(DoctorSummary {
        verdict: doctor_verdict,
        summary: doc_report.summary(),
        details: doc_report.details,
        facts: doc_report.facts,
    });
    LocalAiView {
        limits: limits(machine, std::env::consts::OS, &env),
        can_split_gpus: local_autoconfig::can_split(machine.gpus.clone()),
        engine,
        draft_offer,
        draft_offers,
        draft_progress: local_engine::draft_progress(),
        running: running(config_dir, crate::local_use::is_on(config_dir)),
        local_use: crate::local_use::view(config_dir),
        tidy: crate::prompt_tidy::view(config_dir),
        config,
        status,
        picker,
        max_threads: max_threads(),
        numa_nodes: nyx_core::local_sysmem::numa_nodes(),
        model_choices,
        forced_label,
        load_error,
        memory_fix,
        loading_model,
        loading_step,
        gpu_notice: local_sidecar::gpu_notice(),
        engine_compare: nyx_agent::route::local_engine_ab::view(config_dir),
        crash_advice,
        doctor,
        #[cfg(desktop)]
        host_gpu: crate::hub_join::current_host_gpu_badge(),
    }
}

/// "Add a model file": the path must be a `.gguf` that exists, or an Ollama
/// model. Any part of a split model adds its first part.
pub fn model_file(path: &str, seen: &[String]) -> Result<FileRow, String> {
    let path = PathBuf::from(path.trim());
    let path = nyx_core::gguf::split_shard_paths(&path)
        .and_then(|all| all.into_iter().next())
        .filter(|first| first.is_file())
        .unwrap_or(path);
    let gguf = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
        || local_discover::is_ollama_model(&path);
    if !gguf {
        return Err("Pick a .gguf model file.".into());
    }
    let meta = std::fs::metadata(&path).map_err(|_| format!("{} isn't there.", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} isn't a file.", path.display()));
    }
    if let Err(why) = nyx_core::gguf_scan::scan_file(&path) {
        let moved = models_dir()
            .filter(|d| path.starts_with(d))
            .is_some_and(|root| nyx_core::gguf_scan::quarantine(&path, &root).is_ok());
        return Err(if moved {
            format!("{why} Moved it to quarantine.")
        } else {
            why
        });
    }
    let bytes = nyx_core::gguf::model_bytes(&path).max(meta.len());
    Ok(file_row(&path, bytes, "Model file", seen))
}

/// The speed test: the model with and without its draft model.
pub fn speed_test(config_dir: &Path) -> Result<String, String> {
    // The bench switches the router's local route on; while the switch is
    // off it would load the model the user turned off.
    if !crate::local_use::is_on(config_dir) {
        return Err(SPEED_TEST_LOCAL_OFF.into());
    }
    if local_sidecar::resolve_paths(config_dir).is_none() {
        return Err("Set up a local engine and model first, then run the speed test.".into());
    }
    let result = nyx_agent::route::local_bench::run_for_ui();
    if let Err(err) = &result {
        maybe_invalidate_on_load_error(config_dir, err);
    }
    result
}

/// Time the model on the Vulkan and the ROCm engine and use the faster.
pub fn compare_engines(config_dir: &Path) -> Result<String, String> {
    if !crate::local_use::is_on(config_dir) {
        return Err(
            "Turn on Use Local AI on this computer first, then compare the engines.".into(),
        );
    }
    nyx_agent::route::local_engine_ab::run(config_dir, &crate::local_engine::HttpEngineFetch)
}

/// Why the speed test won't run while Use Local AI on this computer is off.
pub const SPEED_TEST_LOCAL_OFF: &str =
    "Turn on Use Local AI on this computer first, then run the speed test.";

/// Saves the page's choices, clamped, and reads the page again.
pub fn save_view(config_dir: &Path, config: LocalAiConfig) -> Result<LocalAiView, String> {
    save_view_with(config_dir, config, true, refreshed, |dir| {
        let key = bench_machine_key(&cached_machine(dir));
        nyx_agent::route::local_bench::switch_if_measured_slow(dir, &key);
    })
}

/// [`save_view`] for a crash-card fix: the model then starts again with the
/// saved choices. The pin and Dynamic stay as they are.
pub fn save_and_reload(config_dir: &Path, config: LocalAiConfig) -> Result<LocalAiView, String> {
    save_and_reload_with(
        config_dir,
        config,
        local_sidecar::ensure_preferred,
        local_sidecar::ensure_global,
        refreshed,
    )
}

fn save_and_reload_with(
    config_dir: &Path,
    config: LocalAiConfig,
    ensure: impl FnOnce(&Path) -> Result<local_sidecar::PreferredEnsure, String>,
    ensure_auto: impl FnOnce(&Path) -> Result<(), String>,
    refresh: impl FnOnce(&Path) -> LocalAiView,
) -> Result<LocalAiView, String> {
    store_page(config_dir, config)?;
    // The breaker guards automatic starts; this one was asked for.
    local_gov::reset_breaker();
    if local_sidecar::in_flight() > local_sidecar::background_in_flight() {
        local_gov::request_restart();
    } else {
        local_sidecar::stop_global();
    }
    nyx_agent::route::local::clear_start_error();
    let pinned = load(config_dir).preferred_model.trim().to_string();
    if !pinned.is_empty() {
        return set_preferred_with(config_dir, &pinned, ensure, refresh);
    }
    if !crate::local_use::is_on(config_dir) {
        return Ok(refresh(config_dir));
    }
    local_sidecar::clear_paths_cache();
    local_sidecar::clear_refusals();
    match ensure_auto(config_dir) {
        // A failed start is on the page; a refusal to start is not.
        Err(err)
            if !matches!(
                local_sidecar::runtime(config_dir),
                local_sidecar::Runtime::Error(_)
            ) =>
        {
            Err(err)
        }
        _ => Ok(refresh(config_dir)),
    }
}

/// Writes the page's choices. Only [`set_preferred`] changes the pin, so a
/// page read before the pin changed can't undo that.
fn store_page(config_dir: &Path, config: LocalAiConfig) -> Result<(), String> {
    let _held = SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut config = with_files_added_since(config_dir, config);
    config.preferred_model = load(config_dir).preferred_model;
    save_locked(config_dir, &config.clamped(max_threads()))
}

fn save_view_with(
    config_dir: &Path,
    config: LocalAiConfig,
    watch_model_change: bool,
    refresh: impl FnOnce(&Path) -> LocalAiView,
    switch_if_slow: impl FnOnce(&Path),
) -> Result<LocalAiView, String> {
    let before = watch_model_change.then(|| local_sidecar::find_model(config_dir));
    let switch_on = config.auto_switch_too_slow && !load(config_dir).auto_switch_too_slow;
    store_page(config_dir, config)?;
    if switch_on {
        switch_if_slow(config_dir);
    }
    // A newly added (or removed) model file loads on the next request, not
    // after a restart.
    if let Some(before) = before
        && local_sidecar::find_model(config_dir) != before
    {
        local_sidecar::stop_global();
    }
    Ok(refresh(config_dir))
}

#[cfg(test)]
pub(crate) fn view_isolated(config_dir: &Path) -> LocalAiView {
    let machine = Machine {
        gpus: Vec::new(),
        reader: GpuReader::None,
        unified: false,
        ram_mb: Some(16_384),
        free_disk_mb: Some(100_000),
        simd: CpuSimd::Avx2,
        llama_build: None,
        disk_kind: lp::DiskKind::Unknown,
        ram_speed_mhz: None,
    };
    let engine = EngineInfo {
        state: "missing".into(),
        version: String::new(),
        size_label: String::new(),
        hint: String::new(),
        button: String::new(),
        progress: None,
        error: None,
        needs_update: false,
        outdated: false,
    };
    view_with(
        config_dir,
        &machine,
        &[],
        engine,
        false,
        |_| None,
        Vec::new(),
    )
}

#[cfg(test)]
pub(crate) fn save_view_isolated(
    config_dir: &Path,
    config: LocalAiConfig,
) -> Result<LocalAiView, String> {
    save_view_isolated_with(config_dir, config, |_| {})
}

#[cfg(test)]
pub(crate) fn save_view_isolated_with(
    config_dir: &Path,
    config: LocalAiConfig,
    switch_if_slow: impl FnOnce(&Path),
) -> Result<LocalAiView, String> {
    save_view_with(config_dir, config, false, view_isolated, switch_if_slow)
}

/// Reset Advanced: the tuning and app lists go back to the defaults; the
/// switches, the added files and the notices already read stay.
pub fn reset(config_dir: &Path) -> Result<LocalAiView, String> {
    let old = load(config_dir);
    let config = LocalAiConfig {
        manual: Manual::default(),
        ..old
    };
    save_view(config_dir, config)
}

/// "Add a model file", against the notices already read.
pub fn check_file(config_dir: &Path, path: &str) -> Result<FileRow, String> {
    model_file(path, &load(config_dir).notice_seen)
}

/// [`view`], with the tray chip updated to match.
pub fn refreshed(config_dir: &Path) -> LocalAiView {
    let v = view(config_dir);
    refresh_tray(&v.status);
    v
}

#[cfg(desktop)]
static TRAY_ITEM: std::sync::OnceLock<tauri::menu::MenuItem<tauri::Wry>> =
    std::sync::OnceLock::new();

/// The tray chip's line.
pub fn tray_label(status: &Status) -> String {
    format!("Local AI: {}", status.state)
}

pub const TRAY_CHECKING: &str = "Local AI: checking…";

/// Keeps the tray's state line so a save can update it, and verifies the
/// hardware fingerprint once at startup off the main thread.
#[cfg(desktop)]
pub fn start_tray(item: tauri::menu::MenuItem<tauri::Wry>, config_dir: PathBuf) {
    if TRAY_ITEM.set(item).is_ok() {
        std::thread::spawn(move || {
            check_fingerprint_at_startup(&config_dir);
            refreshed(&config_dir);
        });
    }
}

#[cfg(desktop)]
fn refresh_tray(status: &Status) {
    if let Some(item) = TRAY_ITEM.get() {
        let _ = item.set_text(tray_label(status));
    }
}

/// Phones have no tray.
#[cfg(mobile)]
fn refresh_tray(_status: &Status) {}

#[cfg(test)]
#[path = "local_ai_tests.rs"]
mod tests;
