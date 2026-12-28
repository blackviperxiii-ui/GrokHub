//! The on-device model picker: scores every catalog model against this
//! machine's memory, CPU, engine and disk, sorts them into Fast, OK, Slow,
//! Too slow and Won't fit with a plain reason, and pre-selects the tier default.
//! Pure: the hardware probe and the speed test hand their readings here.
//! Auto also scores user-added `.gguf` files ([`AutoFile`] / [`auto_home`])
//! against downloads by the same everyday-first rule.

use crate::local_setup::{disk_needed_mb, local_models, size_label, Hardware, LocalModel};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// RAM left to the OS when a model runs from RAM.
pub const SYSTEM_RESERVE_MB: u64 = 4_096;
/// RAM kept free when a model spills past its budget ("May be slow").
pub const SPILL_RESERVE_MB: u64 = 2_048;
/// Share of Apple unified memory a model may use.
pub const UNIFIED_PERCENT: u64 = 70;
/// The smallest dedicated GPU worth running a model on; below it the RAM budget wins.
pub const MIN_GPU_MB: u64 = 3_072;
/// Above this budget the 31B tier default counts as T5.
pub const T5_BUDGET_MB: u64 = 24_576;
/// Discrete 16 GB+ GPUs routinely report ~16_304 MiB instead of 16_384 MiB.
/// Allow up to 256 MiB of reporting/headroom tolerance on 16 GB+ GPU budgets.
pub const GPU_BUDGET_TOLERANCE_MB: u64 = 256;
pub const GPU_TOLERANCE_FLOOR_MB: u64 = 16_384;

/// Whether `budget` satisfies a model's `min_budget` on `mem`.
/// Applies `±256 MiB` tolerance only on discrete GPUs with `min >= 16_384 MiB`
/// so smaller tier boundaries (e.g. `6_143 < 6_144`) stay strict.
pub fn meets_min_budget(mem: Memory, budget: u64, min: u64) -> bool {
    if mem == Memory::Gpu && min >= GPU_TOLERANCE_FLOOR_MB {
        budget.saturating_add(GPU_BUDGET_TOLERANCE_MB) >= min
    } else {
        budget >= min
    }
}

/// What the CPU can run. llama.cpp's x86 builds need AVX at least; models
/// marked `needs_avx2` need AVX2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CpuSimd {
    Avx2,
    AvxOnly,
    NoAvx,
    Neon,
}

impl CpuSimd {
    pub fn detect() -> Self {
        #[cfg(target_arch = "x86_64")]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                return Self::Avx2;
            }
            if std::arch::is_x86_feature_detected!("avx") {
                return Self::AvxOnly;
            }
            Self::NoAvx
        }
        #[cfg(target_arch = "aarch64")]
        {
            Self::Neon
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            Self::NoAvx
        }
    }
}

/// Where a model's budget comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Memory {
    Gpu,
    Unified,
    System,
}

impl Memory {
    fn words(self) -> &'static str {
        match self {
            Memory::Gpu => "GPU memory",
            Memory::Unified => "unified memory",
            Memory::System => "spare RAM",
        }
    }
}

/// What the picker knows about this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Dedicated GPUs on one backend, VRAM in MiB. iGPUs are left out: they share RAM.
    pub gpus_vram_mb: Vec<u64>,
    /// Apple Silicon: the GPU uses system RAM.
    pub unified: bool,
    pub ram_mb: u64,
    pub free_disk_mb: u64,
    pub simd: CpuSimd,
    /// The llama.cpp build number (`b11602` → 11602); `None` when unknown.
    pub llama_build: Option<u32>,
    /// Best discrete GPU name for lineup reason lines; empty when none.
    pub gpu_name: String,
    /// AMD discrete GPU on Windows: local video isn't supported there yet.
    pub amd_windows: bool,
}

impl Profile {
    /// The wizard's reading. Apple Silicon is unified; the engine is the pinned one.
    pub fn from_hardware(hw: &Hardware, simd: CpuSimd) -> Self {
        let amd_windows = cfg!(windows)
            && hw.vram_mb > 0
            && crate::local_profile::GpuVendor::from_name(&hw.gpu)
                == crate::local_profile::GpuVendor::Amd;
        Profile {
            gpus_vram_mb: if hw.vram_mb > 0 {
                vec![hw.vram_mb]
            } else {
                Vec::new()
            },
            unified: cfg!(all(target_os = "macos", target_arch = "aarch64")) && hw.vram_mb == 0,
            ram_mb: hw.ram_mb,
            free_disk_mb: hw.free_disk_mb,
            simd,
            llama_build: crate::runtime_download::manifest_for_host()
                .and_then(|m| build_number(&m.version)),
            gpu_name: hw.gpu.trim().to_string(),
            amd_windows,
        }
    }

    /// The usable memory budget and where it comes from: dedicated VRAM (summed
    /// across GPUs), 70% of Apple unified memory, else RAM minus 4 GB.
    pub fn budget(&self) -> (Memory, u64) {
        if self.unified {
            return (Memory::Unified, self.ram_mb * UNIFIED_PERCENT / 100);
        }
        let vram: u64 = self.gpus_vram_mb.iter().sum();
        if vram >= MIN_GPU_MB {
            (Memory::Gpu, vram)
        } else {
            (
                Memory::System,
                self.ram_mb.saturating_sub(SYSTEM_RESERVE_MB),
            )
        }
    }

    /// The most a model may spill into: VRAM plus RAM, less what the OS keeps.
    pub fn capacity(&self) -> u64 {
        let ram = self.ram_mb.saturating_sub(SPILL_RESERVE_MB);
        match self.budget() {
            (Memory::Gpu, vram) => vram + ram,
            _ => ram,
        }
    }
}

/// `b11602` → 11602.
pub fn build_number(version: &str) -> Option<u32> {
    version.trim().strip_prefix('b')?.parse().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Fast,
    Ok,
    Slow,
    TooSlow,
    WontFit,
}

/// One scored catalog model.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub model: &'static LocalModel,
    pub bucket: Bucket,
    pub reason: String,
    /// The tier default. At most one per machine, never an optional model.
    pub preselected: bool,
    /// True when a discrete GPU runs part of the model or routed experts from RAM.
    pub partial_offload: bool,
}

/// Relative paths under the config directory for cached speed measurements.
pub const BENCH_CACHE_FILE: &str = "local/bench_cache_v2.json";
pub const LEGACY_BENCH_CACHE_FILE: &str = "local/bench_cache.json";
pub const LEGACY_BENCH_FILE: &str = "local/bench.json";
/// Versioned machine suffix distinguishes measured CPU/GPU backends from
/// old hardware-only keys that were contaminated by silent CPU fallback.
pub const LOADED_BACKEND_SCOPE: &str = "|loaded-backend-v1=";

fn backend_scoped(machine: &str) -> bool {
    machine
        .rsplit_once(LOADED_BACKEND_SCOPE)
        .is_some_and(|(_, b)| !b.is_empty())
}

fn attributed_backend(machine: &str) -> bool {
    machine
        .rsplit_once(LOADED_BACKEND_SCOPE)
        .is_some_and(|(_, b)| matches!(b, "CPU" | "CUDA" | "ROCm" | "Metal" | "Vulkan" | "SYCL"))
}

/// One measured decode + optional prefill reading, optionally scoped to machine and engine build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchEntry {
    pub decode_tok_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill_tok_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_build: Option<u32>,
}

/// Measured decode/prefill tok/s on this machine (the speed test's cache).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BenchCache {
    entries: BTreeMap<String, BenchEntry>,
    /// How this device's measured speed compares with the catalog's
    /// estimates. Never saved with the entries.
    calibration: Option<f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BenchValue {
    Entry(BenchEntry),
    DecodeOnly(f64),
}

impl Serialize for BenchCache {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.entries.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BenchCache {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = BTreeMap::<String, BenchValue>::deserialize(deserializer)?;
        let entries = raw
            .into_iter()
            .filter_map(|(k, v)| match v {
                BenchValue::Entry(e) if e.decode_tok_s.is_finite() => Some((k, e)),
                BenchValue::DecodeOnly(t) if t.is_finite() => Some((
                    k,
                    BenchEntry {
                        decode_tok_s: t,
                        prefill_tok_s: None,
                        machine: None,
                        engine_build: None,
                    },
                )),
                _ => None,
            })
            .collect();
        Ok(BenchCache {
            entries,
            calibration: None,
        })
    }
}

impl BenchCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Every cached reading, keyed as stored.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &BenchEntry)> {
        self.entries.iter().map(|(k, e)| (k.as_str(), e))
    }

    pub fn scoped_key(machine: &str, model_id: &str, engine_build: Option<u32>) -> String {
        match engine_build {
            Some(b) => format!("{machine}::{model_id}::b{b}"),
            None => format!("{machine}::{model_id}"),
        }
    }

    pub fn insert(&mut self, model_id: String, decode_tok_s: f64) {
        self.entries.insert(
            model_id,
            BenchEntry {
                decode_tok_s,
                prefill_tok_s: None,
                machine: None,
                engine_build: None,
            },
        );
    }

    pub fn insert_entry(&mut self, key: String, entry: BenchEntry) {
        self.entries.insert(key, entry);
    }

    pub fn insert_measured(
        &mut self,
        machine: &str,
        model_id: &str,
        engine_build: Option<u32>,
        decode_tok_s: f64,
        prefill_tok_s: Option<f64>,
    ) {
        let key = Self::scoped_key(machine, model_id, engine_build);
        self.entries.insert(
            key,
            BenchEntry {
                decode_tok_s,
                prefill_tok_s,
                machine: Some(machine.to_string()),
                engine_build,
            },
        );
    }

    pub fn has_bench(&self, machine: &str, model_id: &str, engine_build: Option<u32>) -> bool {
        self.entries
            .contains_key(&Self::scoped_key(machine, model_id, engine_build))
    }

    /// Best matching entry for `model_id`, checking exact un-scoped key first,
    /// then any scoped `{machine}::{model_id}(::b{build})?` entry.
    pub fn entry(&self, model_id: &str) -> Option<&BenchEntry> {
        if let Some(exact) = self.entries.get(model_id) {
            return Some(exact);
        }
        let suffix_bare = format!("::{model_id}");
        let needle_build = format!("::{model_id}::b");
        self.entries
            .iter()
            .filter(|(k, _)| k.ends_with(&suffix_bare) || k.contains(&needle_build))
            .max_by_key(|(_, e)| e.engine_build.unwrap_or(0))
            .map(|(_, e)| e)
    }

    /// Entry matching `(machine, model_id, engine_build)` when given, falling back
    /// to machine-scoped or bare `model_id` entries.
    pub fn resolve(
        &self,
        model_id: &str,
        machine: Option<&str>,
        engine_build: Option<u32>,
    ) -> Option<&BenchEntry> {
        if let Some(m) = machine {
            if backend_scoped(m) && !attributed_backend(m) {
                return None;
            }
            if let Some(e) = self
                .entries
                .get(&Self::scoped_key(m, model_id, engine_build))
            {
                return Some(e);
            }
            if engine_build.is_some()
                && let Some(e) = self.entries.get(&Self::scoped_key(m, model_id, None))
            {
                return Some(e);
            }
            if backend_scoped(m) {
                return None; // never borrow a different or unverified backend
            }
        }
        self.entry(model_id)
    }

    /// This cache scaling the catalog's estimates for unmeasured models by
    /// `factor` (1.0 leaves them as published).
    pub fn with_calibration(mut self, factor: f64) -> Self {
        self.calibration = (factor.is_finite() && factor > 0.0).then_some(factor);
        self
    }

    /// The factor [`Self::with_calibration`] set, for `m` on `p`. A model
    /// split between the GPU and RAM keeps the catalog's estimate.
    pub fn calibration_for(&self, p: &Profile, m: &LocalModel) -> f64 {
        self.calibration
            .filter(|_| !is_partial_offload(p, m))
            .unwrap_or(1.0)
    }

    /// [`speed_here`], calibrated by this device when `m` is unmeasured.
    pub fn speed(&self, p: &Profile, m: &LocalModel) -> f64 {
        self.get(m.id)
            .unwrap_or_else(|| speed_here(p, m, None) * self.calibration_for(p, m))
    }

    /// The catalog's estimate for `m` on `p`, calibrated and rounded.
    pub fn estimate(&self, p: &Profile, m: &LocalModel, est: u32) -> u32 {
        match self.calibration_for(p, m) {
            1.0 => est,
            f => (f64::from(est) * f).round() as u32,
        }
    }

    pub fn get(&self, model_id: &str) -> Option<f64> {
        self.entry(model_id).map(|e| e.decode_tok_s)
    }

    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(text)
    }

    /// Loads cached measurements from disk, migrating legacy decode-only files
    /// in memory without deleting them.
    pub fn load(config_dir: &Path) -> Self {
        let mut out = Self::new();
        for rel in [LEGACY_BENCH_FILE, LEGACY_BENCH_CACHE_FILE, BENCH_CACHE_FILE] {
            let p = config_dir.join(rel);
            if let Ok(text) = std::fs::read_to_string(p)
                && let Ok(parsed) = Self::from_json(&text)
            {
                for (k, v) in parsed.entries {
                    out.entries.insert(k, v);
                }
            }
        }
        out
    }

    /// [`Self::load`], less every measurement taken on another machine. An
    /// entry with no machine (an older file) is kept: its origin is unknown.
    pub fn load_for(config_dir: &Path, machine: &str) -> Self {
        Self::load(config_dir).for_machine(machine)
    }

    /// Evidence for one exact, verified engine/backend. An unmarked build
    /// or an unknown backend has no trustworthy timings.
    pub fn for_verified_engine(mut self, machine: &str, build: u32) -> Self {
        if !attributed_backend(machine) {
            return Self::new();
        }
        self.entries.retain(|_, entry| {
            entry.machine.as_deref() == Some(machine) && entry.engine_build == Some(build)
        });
        self
    }

    /// The entries measured on `machine`, plus the ones with no machine.
    pub fn for_machine(mut self, machine: &str) -> Self {
        self.entries.retain(|_, e| {
            if backend_scoped(machine) {
                attributed_backend(machine) && e.machine.as_deref() == Some(machine)
            } else {
                e.machine.as_deref().is_none_or(|m| m == machine)
            }
        });
        self
    }

    /// Drop unverifiable legacy measurements when writing the new scoped
    /// cache. We cannot infer which historical GPU-labeled rows ran on CPU.
    pub fn prune_unattributed(&mut self) {
        self.entries
            .retain(|_, e| e.machine.as_deref().is_some_and(attributed_backend));
    }

    /// Saves the cache atomically under `local/bench_cache_v2.json` without
    /// deleting any legacy file.
    pub fn save(&self, config_dir: &Path) -> Result<(), String> {
        let path = config_dir.join(BENCH_CACHE_FILE);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(())
    }
}

impl FromIterator<(String, f64)> for BenchCache {
    fn from_iter<T: IntoIterator<Item = (String, f64)>>(iter: T) -> Self {
        let mut cache = BenchCache::new();
        for (k, v) in iter {
            cache.insert(k, v);
        }
        cache
    }
}

impl FromIterator<(String, BenchEntry)> for BenchCache {
    fn from_iter<T: IntoIterator<Item = (String, BenchEntry)>>(iter: T) -> Self {
        BenchCache {
            entries: iter.into_iter().collect(),
            calibration: None,
        }
    }
}

impl<const N: usize> From<[(String, f64); N]> for BenchCache {
    fn from(items: [(String, f64); N]) -> Self {
        items.into_iter().collect()
    }
}

impl<const N: usize> From<[(String, BenchEntry); N]> for BenchCache {
    fn from(items: [(String, BenchEntry); N]) -> Self {
        items.into_iter().collect()
    }
}

/// Whether `m` spills weights or routed experts from a discrete GPU into RAM on `p`.
pub fn is_partial_offload(p: &Profile, m: &LocalModel) -> bool {
    let (mem, budget) = p.budget();
    if mem != Memory::Gpu {
        return false;
    }
    let mem_need = if !m.shards.is_empty() || m.kind == crate::local_setup::ModelKind::Big {
        m.mem_mb.unwrap_or(m.run_mb)
    } else {
        m.run_mb
    };
    let min_misses = m
        .min_budget
        .gpu
        .is_some_and(|min| !meets_min_budget(mem, budget, min));
    min_misses || mem_need > budget.saturating_add(GPU_BUDGET_TOLERANCE_MB)
}

/// Every catalog model but the drafters, scored for `p`, biggest first.
pub fn score(p: &Profile, catalog: &'static [LocalModel], bench: &BenchCache) -> Vec<Pick> {
    let mut picks: Vec<Pick> = catalog
        .iter()
        .filter(|m| m.is_chat())
        .map(|m| {
            let (bucket, reason) =
                rate_calibrated(p, m, bench.entry(m.id), bench.calibration_for(p, m));
            let partial_offload = bucket != Bucket::WontFit && is_partial_offload(p, m);
            Pick {
                model: m,
                bucket,
                reason,
                preselected: false,
                partial_offload,
            }
        })
        .collect();
    let best = recommended_default(&picks, quick_floor(p), |m| bench.speed(p, m));
    if let Some(top) = picks.iter_mut().find(|x| Some(x.model.id) == best) {
        top.preselected = true;
    }
    picks
}

/// A default this fast counts as quick here, by where it runs (tok/s).
pub const QUICK_GPU_TOK_S: f64 = 30.0;
pub const QUICK_UNIFIED_TOK_S: f64 = 20.0;
pub const QUICK_CPU_TOK_S: f64 = 8.0;
/// A default at least this capable (`local_skills` quality) can carry
/// everyday chat on its own.
pub const CAPABLE_QUALITY: u8 = 50;
/// How much speed counts against capability when the default is picked:
/// `quality x tok/s ^ SPEED_WEIGHT`. Under 1, so a much faster model must
/// still be close in quality; high enough that a fast MoE beats a slower
/// dense model one size up.
pub const SPEED_WEIGHT: f64 = 0.75;

/// Generation speed for `m` on `p`: the speed test's reading, else the
/// catalog's estimate for where it runs.
pub fn speed_here(p: &Profile, m: &LocalModel, measured: Option<f64>) -> f64 {
    if let Some(t) = measured {
        return t;
    }
    let (mem, _) = p.budget();
    f64::from(match mem {
        Memory::Gpu => m.tok_s.gpu,
        Memory::Unified => m.tok_s.unified,
        Memory::System => m.tok_s.cpu,
    })
}

/// The tok/s a default should reach on `p` to count as quick.
pub fn quick_floor(p: &Profile) -> f64 {
    match p.budget().0 {
        Memory::Gpu => QUICK_GPU_TOK_S,
        Memory::Unified => QUICK_UNIFIED_TOK_S,
        Memory::System => QUICK_CPU_TOK_S,
    }
}

/// Small everyday chat: catalog `speed_tier` instant/fast, or tagged
/// `chat_quick`. Bigger rows stay for step-up, not Auto home.
fn everyday_model(m: &LocalModel) -> bool {
    matches!(m.speed_tier, Some("instant") | Some("fast"))
        || m.best_for.iter().copied().any(|t| t == "chat_quick")
}

/// The recommended everyday model: small and fast first, then capable.
/// Among the Recommended rows the app may pick (never an optional one),
/// keep those that are quick here (`floor` tok/s), then those tagged as
/// everyday chat when any are, then those capable enough, when any are,
/// then take the best `quality x speed ^ SPEED_WEIGHT`; a tie goes to the
/// faster. The router steps up to a more capable model on disk when a task
/// needs it, so the default doesn't have to be the biggest that fits.
#[derive(Clone, Copy)]
struct DefaultCandidate {
    id: &'static str,
    speed: f64,
    quality: u8,
    official: bool,
    everyday: bool,
}

fn narrow_candidates(
    from: Vec<DefaultCandidate>,
    keep: impl Fn(&DefaultCandidate) -> bool,
) -> Vec<DefaultCandidate> {
    let kept: Vec<_> = from.iter().copied().filter(&keep).collect();
    if kept.is_empty() {
        from
    } else {
        kept
    }
}

fn recommended_default(
    picks: &[Pick],
    floor: f64,
    speed: impl Fn(&LocalModel) -> f64,
) -> Option<&'static str> {
    let pool = picks
        .iter()
        .filter(|x| matches!(x.bucket, Bucket::Fast | Bucket::Ok) && !x.model.optional)
        .map(|x| DefaultCandidate {
            id: x.model.id,
            speed: speed(x.model),
            quality: crate::local_skills::resolved(x.model).quality,
            official: crate::local_setup::is_official_build(x.model),
            everyday: everyday_model(x.model),
        })
        .collect();
    best_default(pool, floor)
}

/// The recommended everyday model among `models` (all assumed to run well
/// on `p`), by the catalog's speed estimates: the same rule as the
/// picker's pre-selection, for the lineup.
pub fn default_among(p: &Profile, models: &[&'static LocalModel]) -> Option<&'static LocalModel> {
    let pool = models
        .iter()
        .filter(|m| m.is_chat() && !m.optional)
        .map(|m| DefaultCandidate {
            id: m.id,
            speed: speed_here(p, m, None),
            quality: crate::local_skills::resolved(m).quality,
            official: crate::local_setup::is_official_build(m),
            everyday: everyday_model(m),
        })
        .collect();
    let id = best_default(pool, quick_floor(p))?;
    models.iter().copied().find(|m| m.id == id)
}

fn best_default(pool: Vec<DefaultCandidate>, floor: f64) -> Option<&'static str> {
    let pool = narrow_candidates(pool, |r| r.official);
    let pool = narrow_candidates(pool, |r| r.speed >= floor);
    let pool = narrow_candidates(pool, |r| r.everyday);
    let pool = narrow_candidates(pool, |r| r.quality >= CAPABLE_QUALITY);
    let value = |r: &DefaultCandidate| f64::from(r.quality) * r.speed.max(0.0).powf(SPEED_WEIGHT);
    pool.into_iter()
        .max_by(|a, b| {
            value(a)
                .total_cmp(&value(b))
                .then(a.speed.total_cmp(&b.speed))
        })
        .map(|r| r.id)
}

#[cfg(test)]
fn rate(p: &Profile, m: &LocalModel, bench: Option<&BenchEntry>) -> (Bucket, String) {
    rate_calibrated(p, m, bench, 1.0)
}

fn rate_calibrated(
    p: &Profile,
    m: &LocalModel,
    bench: Option<&BenchEntry>,
    calibration: f64,
) -> (Bucket, String) {
    let wont_fit = |why: String| (Bucket::WontFit, why);
    match p.simd {
        CpuSimd::NoAvx => {
            return wont_fit(format!(
                "This CPU has no AVX, so local AI is off and {product} uses the cloud.",
                product = crate::brand::product_name()
            ))
        }
        CpuSimd::AvxOnly if m.needs_avx2 => {
            return wont_fit("Needs AVX2; this CPU has AVX only.".into())
        }
        _ => {}
    }
    if let (Some(need), Some(have)) = (m.min_llama_build, p.llama_build) {
        if have < need {
            return wont_fit(format!(
                "Needs llama.cpp b{need} or newer; this engine is b{have}."
            ));
        }
    }
    // CAD profiles are intended for image-assisted work. Budget the paired
    // projector's disk footprint as well as the model (the row's mem_mb
    // already includes its estimated runtime memory).
    let disk_need = if crate::local_setup::use_case(m.id) == crate::local_setup::UseCase::Cad3d {
        let Some(projector) = m.projector.and_then(crate::local_setup::model_by_id) else {
            return wont_fit("A matching CAD vision projector is unavailable.".into());
        };
        disk_needed_mb(m).saturating_add(crate::local_setup::total_download_mb(projector))
    } else {
        disk_needed_mb(m)
    };
    if p.free_disk_mb < disk_need {
        return wont_fit(format!(
            "Needs {} of free disk; this PC has {}.",
            size_label(disk_need),
            size_label(p.free_disk_mb)
        ));
    }
    let mem_need = if !m.shards.is_empty() || m.kind == crate::local_setup::ModelKind::Big {
        m.mem_mb.unwrap_or(m.run_mb)
    } else {
        m.run_mb
    };
    if p.capacity() < mem_need {
        return wont_fit(format!(
            "Needs {} of memory; this PC has {}.",
            size_label(mem_need),
            size_label(p.capacity())
        ));
    }
    let (mem, budget) = p.budget();
    let (min, est) = match mem {
        Memory::Gpu => (m.min_budget.gpu, m.tok_s.gpu),
        Memory::Unified => (m.min_budget.unified, m.tok_s.unified),
        Memory::System => (m.min_budget.cpu, m.tok_s.cpu),
    };
    let est = if calibration == 1.0 {
        est
    } else {
        (f64::from(est) * calibration).round() as u32
    };
    let optional = if m.optional {
        crate::brand::filled(" Optional: {product} never picks it for you.")
    } else {
        ""
    };
    let measured = bench.map(|e| e.decode_tok_s);
    let prefill = bench.and_then(|e| e.prefill_tok_s);
    let (bucket, mut reason) = match measured {
        Some(t) if t < 2.0 => (
            Bucket::TooSlow,
            format!("About {t:.1} tok/s here, too slow for chat.{optional}"),
        ),
        Some(t) if t < 5.0 => (
            Bucket::Slow,
            format!("About {t:.1} tok/s here, so replies will be slow.{optional}"),
        ),
        Some(t) => match min {
            None => (
                Bucket::Slow,
                format!("Measured {t:.1} tok/s on the CPU here, so it may be slow.{optional}"),
            ),
            Some(min) if !meets_min_budget(mem, budget, min) => (
                Bucket::Slow,
                format!(
                    "Measured {t:.1} tok/s (part runs on the CPU), so it may be slow.{optional}"
                ),
            ),
            Some(_) if t >= quick_floor(p) => (
                Bucket::Fast,
                format!(
                    "Fits in {} of {}, measured {t:.1} tok/s.{optional}",
                    size_label(budget),
                    mem.words()
                ),
            ),
            Some(_) => (
                Bucket::Ok,
                format!(
                    "Fits in {} of {}, measured {t:.1} tok/s.{optional}",
                    size_label(budget),
                    mem.words()
                ),
            ),
        },
        None => {
            if est < 2 {
                (
                    Bucket::TooSlow,
                    format!("About {est} tok/s here, too slow for chat.{optional}"),
                )
            } else {
                match min {
                    None => (
                        Bucket::Slow,
                        format!(
                            "Runs on the CPU here at about {est} tok/s, so it may be slow.{optional}"
                        ),
                    ),
                    Some(min) if !meets_min_budget(mem, budget, min) => {
                        let tail = if mem == Memory::Gpu {
                            "so part of it runs on the CPU and it may be slow"
                        } else {
                            "so it may be slow"
                        };
                        (
                            Bucket::Slow,
                            format!(
                                "Needs {} of {}; this PC has {}, {tail}.{optional}",
                                size_label(min),
                                mem.words(),
                                size_label(budget)
                            ),
                        )
                    }
                    Some(_) if est < 5 => (
                        Bucket::Slow,
                        format!(
                            "Fits in {} of {}, about {est} tok/s, so replies will be slow.{optional}",
                            size_label(budget),
                            mem.words()
                        ),
                    ),
                    Some(_) if f64::from(est) >= quick_floor(p) => (
                        Bucket::Fast,
                        format!(
                            "Fits in {} of {}, about {est} tok/s.{optional}",
                            size_label(budget),
                            mem.words()
                        ),
                    ),
                    Some(_) => (
                        Bucket::Ok,
                        format!(
                            "Fits in {} of {}, about {est} tok/s.{optional}",
                            size_label(budget),
                            mem.words()
                        ),
                    ),
                }
            }
        }
    };
    if prefill.is_some_and(|pf| pf < 100.0) {
        reason.push_str(" Slow with long documents or agent tasks.");
    }
    (bucket, reason)
}

/// The tier default for `p`, scored without a speed test.
pub fn preselected(p: &Profile) -> Option<&'static LocalModel> {
    score(p, local_models(), &BenchCache::new())
        .into_iter()
        .find(|x| x.preselected)
        .map(|x| x.model)
}

/// `T0` (cloud only) to `T5`: what this machine can run, from the biggest
/// model the app may pick that runs well here (not the default, which
/// favours speed).
pub fn tier(p: &Profile) -> &'static str {
    let biggest = score(p, local_models(), &BenchCache::new())
        .into_iter()
        .find(|x| matches!(x.bucket, Bucket::Fast | Bucket::Ok) && !x.model.optional)
        .map(|x| x.model);
    match biggest {
        None => "T0",
        Some(m) if m.tier == "T4" && p.budget().1 > T5_BUDGET_MB => "T5",
        Some(m) => m.tier,
    }
}

/// The smallest model to chat with: what the wizard quotes when nothing fits
/// (never an optional one, since nothing picks those for you).
pub fn smallest() -> Option<&'static LocalModel> {
    local_models()
        .iter()
        .rev()
        .find(|m| m.is_chat() && !m.optional)
}

/// A model file Auto can load as home: a download or an added `.gguf`.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoFile {
    pub path: PathBuf,
    /// Catalog row when the file name matches; `None` for a third-party file.
    pub model: Option<&'static LocalModel>,
    /// Exact size on disk, for scoring an added file with no catalog row.
    pub bytes: u64,
    /// Measured tok/s from the speed test, when known (catalog id or path).
    pub measured: Option<f64>,
}

/// A ~3.2 GB file is scored like a 60 tok/s tiny model; smaller files score
/// faster, larger ones slower. Used only when the file has no catalog row.
pub const OWN_REF_MB: f64 = 3_258.0;
pub const OWN_REF_TOK_S: f64 = 60.0;

/// Rough tok/s for an added file from its size on disk.
pub fn own_speed(bytes: u64) -> f64 {
    let mb = (bytes / (1_024 * 1_024)).max(1) as f64;
    (OWN_REF_TOK_S * (OWN_REF_MB / mb)).clamp(1.0, OWN_REF_TOK_S * 2.5)
}

/// An added file runs this many times slower on the CPU than on the GPU: a
/// 7B speed test on an RX 9070 XT ran 108 tok/s on the GPU and 10.8 on the
/// CPU (docs/audits/local-runtime-measured-2026-12.md).
pub const OWN_CPU_DIVISOR: f64 = 10.0;

/// The dedicated VRAM on `p` when a model needing `need_mb` would not fit
/// it and split with the CPU; `None` when it fits or `p` has no such GPU.
fn split_vram(p: &Profile, need_mb: u64) -> Option<u64> {
    match p.budget() {
        (Memory::Gpu, vram) if need_mb > vram => Some(vram),
        _ => None,
    }
}

/// Rough tok/s for an added file on `p`: [`own_speed`], or its GPU/CPU
/// split speed when the file is bigger than the GPU.
pub fn own_speed_on(p: Option<&Profile>, bytes: u64) -> f64 {
    let gpu = own_speed(bytes);
    let mb = bytes / (1_024 * 1_024);
    match p.and_then(|p| split_vram(p, mb)) {
        Some(vram) => {
            let cpu = gpu / OWN_CPU_DIVISOR;
            let (on_gpu, on_cpu) = (vram as f64, (mb - vram) as f64);
            gpu * cpu * mb as f64 / (on_gpu * cpu + on_cpu * gpu)
        }
        None => gpu,
    }
}

fn estimate_speed(m: &LocalModel, measured: Option<f64>, p: Option<&Profile>) -> f64 {
    if let Some(t) = measured.filter(|t| t.is_finite() && *t >= 0.0) {
        return t;
    }
    if let Some(p) = p.filter(|p| split_vram(p, m.run_mb).is_some()) {
        return f64::from(crate::model_lineup::est_tok_s(p, m));
    }
    f64::from(m.tok_s.gpu.max(m.tok_s.unified).max(m.tok_s.cpu))
}

/// Auto's home among `files`: the same everyday-first rule as the
/// recommended default. An added file with no catalog row is scored from
/// its size (smaller → faster) at [`CAPABLE_QUALITY`], so it can beat a
/// slower download. Catalog speed uses the highest published estimate. With
/// a machine profile `p`, a model bigger than its GPU is scored at its
/// GPU/CPU split speed instead, and one that would split under
/// [`crate::model_lineup::PERFORMANCE_FLOOR_TOK_S`] loses to any model that
/// doesn't: Auto never plans a slow split as home. Catalog rows tagged as
/// everyday chat win over a heavier step-up model when both are on disk.
pub fn auto_home_for(p: Option<&Profile>, files: &[AutoFile]) -> Option<PathBuf> {
    if files.is_empty() {
        return None;
    }
    let has_nonempty_chat = files
        .iter()
        .any(|f| f.bytes > 0 && f.model.is_none_or(|m| m.is_chat()));
    let floor = f64::from(crate::model_lineup::PERFORMANCE_FLOOR_TOK_S);
    let pool: Vec<(usize, f64, u8, bool, bool)> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| !has_nonempty_chat || (f.bytes > 0 && f.model.is_none_or(|m| m.is_chat())))
        .map(|(i, f)| {
            let finite_measured = f.measured.filter(|t| t.is_finite() && *t >= 0.0);
            let (speed, quality, need_mb, everyday) = match f.model {
                Some(m) => (
                    estimate_speed(m, finite_measured, p),
                    crate::local_skills::resolved(m).quality,
                    m.run_mb,
                    everyday_model(m),
                ),
                None => {
                    let speed = finite_measured.unwrap_or_else(|| own_speed_on(p, f.bytes));
                    let quality = if finite_measured.is_some() || f.bytes >= 256 * 1_024 * 1_024 {
                        CAPABLE_QUALITY
                    } else {
                        0
                    };
                    (speed, quality, f.bytes / (1_024 * 1_024), false)
                }
            };
            let slow_split = speed < floor && p.is_some_and(|p| split_vram(p, need_mb).is_some());
            (i, speed, quality, slow_split, everyday)
        })
        .collect();
    type Row = (usize, f64, u8, bool, bool);
    let narrowed = |keep: &dyn Fn(&Row) -> bool, from: Vec<Row>| {
        let kept: Vec<_> = from.iter().copied().filter(|r| keep(r)).collect();
        if kept.is_empty() {
            from
        } else {
            kept
        }
    };
    let pool = narrowed(&|r| !r.3, pool);
    let pool = narrowed(&|r| r.4, pool);
    let pool = narrowed(&|r| r.2 >= CAPABLE_QUALITY, pool);
    let value = |r: &Row| f64::from(r.2) * r.1.max(0.0).powf(SPEED_WEIGHT);
    let best = pool
        .into_iter()
        .max_by(|a, b| value(a).total_cmp(&value(b)).then(a.1.total_cmp(&b.1)))?;
    Some(files[best.0].path.clone())
}

/// [`auto_home_for`] with no machine profile.
pub fn auto_home(files: &[AutoFile]) -> Option<PathBuf> {
    auto_home_for(None, files)
}

#[cfg(test)]
#[path = "local_picker_tests.rs"]
mod tests;

#[cfg(test)]
mod optional_slow_tests {
    use super::*;

    #[test]
    fn optional_models_carry_the_optional_note_in_every_slow_branch() {
        let mut opt = *crate::local_setup::model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").unwrap();
        assert!(opt.optional);
        let expected_tail = crate::brand::filled(" Optional: {product} never picks it for you.");

        // Arm 1: `Some(min) if budget < min` -> `Bucket::Slow` with `{optional}` suffix.
        // Capacity = 6 GB VRAM + 32 GB RAM = 38 GB (>= mem_need for a reduced run_mb),
        // while GPU budget = 6 GB (< min_budget.gpu).
        opt.run_mb = 20_000;
        opt.min_budget.gpu = Some(8_192);
        let p_under_min = Profile {
            gpus_vram_mb: vec![6_144],
            unified: false,
            ram_mb: 32_768,
            free_disk_mb: 500_000,
            simd: CpuSimd::Avx2,
            llama_build: Some(13_000),
            gpu_name: String::new(),
            amd_windows: false,
        };
        let bench = BenchEntry {
            decode_tok_s: 12.0,
            prefill_tok_s: None,
            machine: None,
            engine_build: None,
        };
        for m_bench in [None, Some(&bench)] {
            let (b_under, reason_under) = rate(&p_under_min, &opt, m_bench);
            assert_eq!(b_under, Bucket::Slow);
            assert!(reason_under.contains(expected_tail), "got: {reason_under}");
        }

        // Arm 2: `None =>` (`min_budget.cpu == None`) -> `Bucket::Slow` with `{optional}` suffix.
        opt.min_budget.cpu = None;
        opt.tok_s.cpu = 6;
        let p_cpu_no_min = Profile {
            gpus_vram_mb: Vec::new(),
            unified: false,
            ram_mb: 32_768,
            free_disk_mb: 500_000,
            simd: CpuSimd::Avx2,
            llama_build: Some(13_000),
            gpu_name: String::new(),
            amd_windows: false,
        };
        for m_bench in [None, Some(&bench)] {
            let (b_no_min, reason_no_min) = rate(&p_cpu_no_min, &opt, m_bench);
            assert_eq!(b_no_min, Bucket::Slow);
            assert!(
                reason_no_min.contains(expected_tail),
                "got: {reason_no_min}"
            );
        }
    }
}
