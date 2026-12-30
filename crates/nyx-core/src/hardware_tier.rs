//! The Auto-Route hardware profiler: reads a [`LocalProfile`] from Windows,
//! macOS or Linux and places the machine on Tier 0–3. The tier sets the
//! local model, the KV cache type, the context ceiling and the bar where a
//! turn goes from the local model to a frontier one. Pure and deterministic:
//! the same machine, bench and engine support always give the same plan.

use crate::local_model_news::params_b;
use crate::local_picker::{meets_min_budget, CpuSimd, Memory, SYSTEM_RESERVE_MB, UNIFIED_PERCENT};
use crate::local_profile::{Backend, Gpu, GpuVendor, LocalProfile, WINDOWS_DEDICATED_PCT};
use crate::local_setup::{is_official_build, use_case, LocalModel, UseCase};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

/// Where the cached profile lives under the config directory.
pub const CACHE_FILE: &str = "local/hardware_tier.json";
/// Raised when the meaning of a cached field changes. 2: the headroom and
/// bench may have come from a smaller card than the one now picked.
pub const CACHE_VERSION: u32 = 2;

const GB: u64 = 1_024;
/// Installed memory below a round size still counts as it within 8%: an
/// 8 GB card or a 16 GB PC reports a little less than its label.
const SIZE_TOLERANCE_PCT: u64 = 92;

fn at_least(mb: u64, gb: u64) -> bool {
    mb >= gb * GB * SIZE_TOLERANCE_PCT / 100
}

/// The four Auto-Route tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HardwareTier {
    /// CPU or iGPU only.
    Tier0,
    /// 4–8 GB of VRAM, or an 8–16 GB Apple Silicon Mac.
    Tier1,
    /// 12–16 GB of VRAM, or a Mac up to 24 GB above Tier 1.
    Tier2,
    /// 24 GB or more of VRAM, or a 32 GB or larger Mac.
    Tier3,
}

/// What a tier promises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TierBand {
    pub model_min_b: u32,
    pub model_max_b: u32,
    pub ctx_min: u32,
    pub ctx_max: u32,
    /// Turns scoring at or above this (0–100) go to a frontier model.
    pub escalation: u8,
}

impl HardwareTier {
    pub fn level(self) -> u8 {
        match self {
            HardwareTier::Tier0 => 0,
            HardwareTier::Tier1 => 1,
            HardwareTier::Tier2 => 2,
            HardwareTier::Tier3 => 3,
        }
    }

    pub fn band(self) -> TierBand {
        let (model_min_b, model_max_b, ctx_min, ctx_max, escalation) = match self {
            HardwareTier::Tier0 => (2, 4, 4_096, 8_192, 35),
            HardwareTier::Tier1 => (4, 12, 8_192, 32_768, 55),
            HardwareTier::Tier2 => (20, 27, 32_768, 131_072, 75),
            HardwareTier::Tier3 => (31, 80, 65_536, 131_072, 85),
        };
        TierBand {
            model_min_b,
            model_max_b,
            ctx_min,
            ctx_max,
            escalation,
        }
    }
}

/// Tier 2 may run a hybrid MoE this large (35B-A3B) with 32 GB of RAM.
const TIER2_MOE_MAX_B: u32 = 35;
/// Tier 3 context on machines with memory well past its floor.
const TIER3_CTX_PLUS: u32 = 262_144;

/// The memory pool a model runs from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pool {
    Vram,
    Unified,
    System,
}

impl Pool {
    fn memory(self) -> Memory {
        match self {
            Pool::Vram => Memory::Gpu,
            Pool::Unified => Memory::Unified,
            Pool::System => Memory::System,
        }
    }
}

/// The accelerator picked for this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub backend: Backend,
    pub pool: Pool,
    /// Installed memory the tier is read from: VRAM, or RAM when unified or CPU-only.
    pub installed_mb: u64,
    pub free_mb: Option<u64>,
}

/// The backends that drive a vendor's GPUs outside macOS, best first.
fn backends_for(vendor: GpuVendor) -> &'static [Backend] {
    match vendor {
        // Engines without CUDA still drive an NVIDIA card through Vulkan.
        GpuVendor::Nvidia => &[Backend::Cuda, Backend::Vulkan],
        GpuVendor::Amd => &[Backend::Rocm, Backend::Vulkan],
        GpuVendor::Intel => &[Backend::Vulkan, Backend::Sycl],
        GpuVendor::Apple | GpuVendor::Other => &[Backend::Vulkan],
    }
}

/// Picks the accelerator: Metal on a Mac, then the discrete cards of the
/// vendor with the most VRAM, then a unified-memory APU with 16 GB of RAM or
/// more, then CPU only. A launch also prefers discrete cards to an APU
/// ([`LocalProfile::device_plan`]). `engine` is what the installed llama.cpp
/// carries; empty assumes every backend. iGPUs are treated as CPU-only
/// because they share system RAM.
pub fn detect(p: &LocalProfile, engine: &[Backend]) -> Detected {
    let has = |b: Backend| engine.is_empty() || engine.contains(&b);
    let pick = |vendor| backends_for(vendor).iter().copied().find(|b| has(*b));
    let mac = p.os == "macos";
    if mac
        && has(Backend::Metal)
        && let Some(g) = p
            .gpus
            .iter()
            .find(|g| g.unified || g.vendor == GpuVendor::Apple)
    {
        return Detected {
            backend: Backend::Metal,
            pool: Pool::Unified,
            installed_mb: p.ram_mb,
            free_mb: g.free_vram_mb.or(p.free_ram_mb),
        };
    }
    // Ties go to the earlier vendor, as in `gpu_list::plan_discrete`.
    let discrete = [
        GpuVendor::Nvidia,
        GpuVendor::Amd,
        GpuVendor::Intel,
        GpuVendor::Other,
    ]
    .into_iter()
    .enumerate()
    .filter_map(|(rank, vendor)| {
        let cards: Vec<&Gpu> = p
            .gpus
            .iter()
            .filter(|g| g.discrete() && g.vendor == vendor && at_least(g.vram_mb, 4))
            .collect();
        if cards.is_empty() {
            return None;
        }
        let found = Detected {
            backend: pick(vendor)?,
            pool: Pool::Vram,
            installed_mb: cards.iter().map(|g| g.vram_mb).sum(),
            free_mb: cards.iter().map(|g| g.free_vram_mb).sum::<Option<u64>>(),
        };
        Some((rank, found))
    })
    .max_by_key(|(rank, d)| (d.installed_mb, Reverse(*rank)));
    if let Some((_, found)) = discrete {
        return found;
    }
    if !mac
        && at_least(p.ram_mb, 16)
        && let Some(backend) = p
            .gpus
            .iter()
            .filter(|g| g.unified)
            .find_map(|g| pick(g.vendor))
    {
        return Detected {
            backend,
            pool: Pool::Unified,
            installed_mb: p.ram_mb,
            // An APU's own free VRAM is only the part the firmware set aside.
            free_mb: p.free_ram_mb,
        };
    }
    Detected {
        backend: Backend::Cpu,
        pool: Pool::System,
        installed_mb: p.ram_mb,
        free_mb: p.free_ram_mb,
    }
}

/// The tier for the detected accelerator's installed memory.
pub fn classify(d: &Detected) -> HardwareTier {
    let mb = d.installed_mb;
    match d.pool {
        Pool::System => HardwareTier::Tier0,
        Pool::Vram if at_least(mb, 24) => HardwareTier::Tier3,
        Pool::Vram if at_least(mb, 12) => HardwareTier::Tier2,
        Pool::Vram if at_least(mb, 4) => HardwareTier::Tier1,
        Pool::Vram => HardwareTier::Tier0,
        Pool::Unified if at_least(mb, 32) => HardwareTier::Tier3,
        // 16 GB sits on the shared Tier 1/Tier 2 edge and stays on Tier 1,
        // whose models fit its usable share.
        Pool::Unified if mb > 16 * GB => HardwareTier::Tier2,
        Pool::Unified if at_least(mb, 8) => HardwareTier::Tier1,
        Pool::Unified => HardwareTier::Tier0,
    }
}

/// Memory a model can safely use now, after a reserve for the OS and display.
pub fn headroom_mb(p: &LocalProfile, d: &Detected) -> u64 {
    let free = d.free_mb.unwrap_or(d.installed_mb).min(d.installed_mb);
    match d.pool {
        Pool::Vram => {
            let cap = if p.os == "windows" {
                d.installed_mb * WINDOWS_DEDICATED_PCT / 100
            } else {
                d.installed_mb
            };
            let usable = free.min(cap);
            usable.saturating_sub((d.installed_mb / 10).clamp(256, 2_048))
        }
        Pool::Unified => {
            let cap = d.installed_mb * UNIFIED_PERCENT / 100;
            if d.free_mb.is_some() {
                cap.min(free.saturating_sub(GB))
            } else {
                cap
            }
        }
        Pool::System => {
            let cap = d.installed_mb.saturating_sub(SYSTEM_RESERVE_MB);
            if d.free_mb.is_some() {
                cap.min(free.saturating_sub(GB))
            } else {
                cap
            }
        }
    }
}

/// Prompt processing and token generation measured on one installed model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MicroBench {
    pub model_id: String,
    pub prefill_tok_s: f64,
    pub decode_tok_s: f64,
}

/// What the installed llama.cpp build supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineSupport {
    /// `q8_0` for K and V with flash attention on.
    pub q8_kv: bool,
    /// `--fit on`.
    pub fit: bool,
}

impl Default for EngineSupport {
    fn default() -> Self {
        EngineSupport {
            q8_kv: true,
            fit: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KvQuant {
    #[serde(rename = "q8_0")]
    Q8,
    #[serde(rename = "f16")]
    F16,
}

impl KvQuant {
    pub fn arg(self) -> &'static str {
        match self {
            KvQuant::Q8 => "q8_0",
            KvQuant::F16 => "f16",
        }
    }
}

/// The resolved plan for this machine, as cached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwarePlan {
    pub version: u32,
    pub fingerprint: String,
    pub backend: String,
    pub pool: Pool,
    pub tier: HardwareTier,
    pub headroom_mb: u64,
    pub model_min_b: u32,
    pub model_max_b: u32,
    /// The catalog model for this tier; `None` when none runs here.
    pub model_id: Option<String>,
    pub kv: KvQuant,
    pub ctx_ceiling: u32,
    pub escalation: u8,
    /// llama.cpp `--fit on` guards memory.
    pub fit: bool,
    pub engine: EngineSupport,
    pub bench: Option<MicroBench>,
}

impl HardwarePlan {
    /// The `-ctk` and `-ctv` flags this plan's KV type stands for.
    pub fn kv_flags(&self) -> [&'static str; 4] {
        ["-ctk", self.kv.arg(), "-ctv", self.kv.arg()]
    }

    /// Whether a turn of difficulty `d` (0–1) should go to a frontier model.
    pub fn escalates(&self, d: f64) -> bool {
        escalates(self.escalation, d)
    }
}

static LIVE_MODEL: std::sync::Mutex<Option<&'static LocalModel>> = std::sync::Mutex::new(None);

/// Records this machine's tier model for consumers inside this crate, such
/// as the lineup.
pub fn set_live_model(model: Option<&'static LocalModel>) {
    *LIVE_MODEL.lock().unwrap_or_else(|e| e.into_inner()) = model;
}

pub fn live_model() -> Option<&'static LocalModel> {
    *LIVE_MODEL.lock().unwrap_or_else(|e| e.into_inner())
}

/// `d` in 0–1 reaches the 0–100 `bar`.
pub fn escalates(bar: u8, d: f64) -> bool {
    d * 100.0 >= f64::from(bar)
}

/// Stable identity of the installed hardware; free memory, power and disk
/// are left out so the cache survives ordinary restarts.
pub fn fingerprint(p: &LocalProfile) -> String {
    let mut gpus: Vec<String> = p
        .gpus
        .iter()
        .map(|g| {
            format!(
                "{:?}:{}:{}:{}:{}:{}",
                g.vendor,
                g.name,
                g.vram_mb / 256,
                g.integrated,
                g.unified,
                g.driver
            )
        })
        .collect();
    gpus.sort();
    format!(
        "{}|{}|{}|{}|{}|{:?}|{}",
        p.os,
        p.arch,
        p.ram_mb.div_ceil(GB),
        p.cpu.logical,
        p.cpu.physical,
        p.cpu.simd,
        gpus.join(";")
    )
}

fn is_moe(m: &LocalModel) -> bool {
    m.badges.contains(&"moe")
        || m.id.split('-').any(|part| {
            part.strip_prefix('a')
                .and_then(|s| s.strip_suffix('b'))
                .is_some_and(|n| !n.is_empty() && n.parse::<f64>().is_ok())
        })
}

fn size_b(m: &LocalModel) -> Option<f64> {
    params_b(m.id).or_else(|| params_b(m.name))
}

fn catalog_speed(pool: Pool, m: &LocalModel) -> f64 {
    f64::from(match pool {
        Pool::Vram => m.tok_s.gpu,
        Pool::Unified => m.tok_s.unified,
        Pool::System => m.tok_s.cpu,
    })
}

/// Model picks slower than this expected decode step down a size.
const SLOW_DECODE_TOK_S: f64 = 8.0;
/// A context that would take longer than this to fill is halved.
const FILL_BUDGET_S: f64 = 300.0;

struct Room {
    pool: Pool,
    installed_mb: u64,
    headroom_mb: u64,
    spare_ram_mb: u64,
}

fn fits(room: &Room, m: &LocalModel) -> bool {
    let min = match room.pool {
        Pool::Vram => m.min_budget.gpu,
        Pool::Unified => m.min_budget.unified,
        Pool::System => m.min_budget.cpu,
    };
    let budget = match room.pool {
        Pool::Vram => room.installed_mb,
        Pool::Unified => room.installed_mb * UNIFIED_PERCENT / 100,
        Pool::System => room.installed_mb.saturating_sub(SYSTEM_RESERVE_MB),
    };
    if !min.is_some_and(|min| meets_min_budget(room.pool.memory(), budget, min)) {
        return false;
    }
    let need = m.mem_mb.unwrap_or(m.run_mb);
    if need <= room.headroom_mb {
        return true;
    }
    // Routed experts of a hybrid MoE can sit in spare RAM beside a card.
    room.pool == Pool::Vram && is_moe(m) && need <= room.headroom_mb + room.spare_ram_mb
}

/// Builds the plan. `headroom` overrides the live reading when a cached
/// one is reused.
pub fn plan(
    p: &LocalProfile,
    engine_backends: &[Backend],
    catalog: &[LocalModel],
    engine: EngineSupport,
    bench: Option<MicroBench>,
    headroom: Option<u64>,
) -> HardwarePlan {
    let d = detect(p, engine_backends);
    let tier = classify(&d);
    let band = tier.band();
    let headroom_mb = headroom.unwrap_or_else(|| headroom_mb(p, &d));
    let spare_ram_mb = if d.pool == Pool::Vram {
        p.ram_mb.saturating_sub(SYSTEM_RESERVE_MB).min(p.ram_mb / 2)
    } else {
        0
    };
    let room = Room {
        pool: d.pool,
        installed_mb: d.installed_mb,
        headroom_mb,
        spare_ram_mb,
    };
    let hybrid_ok = tier == HardwareTier::Tier2 && at_least(p.ram_mb, 32);
    let scale = bench
        .as_ref()
        .and_then(|b| {
            let m = catalog.iter().find(|m| m.id == b.model_id)?;
            let est = catalog_speed(d.pool, m);
            (est > 0.0 && b.decode_tok_s > 0.0).then_some(b.decode_tok_s / est)
        })
        .unwrap_or(1.0);
    let speed = |m: &LocalModel| match &bench {
        Some(b) if b.model_id == m.id => b.decode_tok_s,
        _ => catalog_speed(d.pool, m) * scale,
    };

    let mut candidates: Vec<(&LocalModel, f64)> = catalog
        .iter()
        .filter(|m| m.is_chat() && m.offered && !m.optional)
        .filter(|m| matches!(use_case(m.id), UseCase::GeneralChat | UseCase::Reasoning))
        .filter(|m| match p.cpu.simd {
            CpuSimd::NoAvx => false,
            CpuSimd::AvxOnly => !m.needs_avx2,
            CpuSimd::Avx2 | CpuSimd::Neon => true,
        })
        .filter_map(|m| size_b(m).map(|b| (m, b)))
        .filter(|(m, b)| {
            *b <= f64::from(band.model_max_b)
                || (hybrid_ok && is_moe(m) && *b <= f64::from(TIER2_MOE_MAX_B))
        })
        .filter(|(m, _)| fits(&room, m))
        .collect();
    candidates.sort_by(|(a, ab), (b, bb)| {
        bb.total_cmp(ab)
            .then(is_official_build(b).cmp(&is_official_build(a)))
            .then(b.run_mb.cmp(&a.run_mb))
            .then(a.id.cmp(b.id))
    });
    let chosen = match &bench {
        Some(_) => candidates
            .iter()
            .find(|(m, _)| speed(m) >= SLOW_DECODE_TOK_S)
            .or(candidates.last()),
        None => candidates.first(),
    }
    .copied();

    let kv = if engine.q8_kv {
        KvQuant::Q8
    } else {
        KvQuant::F16
    };
    let top = if tier == HardwareTier::Tier3
        && ((d.pool == Pool::Vram && at_least(d.installed_mb, 48))
            || (d.pool == Pool::Unified && at_least(d.installed_mb, 64)))
    {
        TIER3_CTX_PLUS
    } else {
        band.ctx_max
    };
    let mut ctx = top;
    if let Some((m, b)) = chosen {
        let need = m.mem_mb.unwrap_or(m.run_mb);
        let left = if need > headroom_mb {
            (headroom_mb + spare_ram_mb).saturating_sub(need) / 2
        } else {
            headroom_mb - need
        };
        // Rough q8_0 KV bytes per token per billion parameters; newer hybrid
        // MoE models keep far less cache than dense ones.
        let per_b = if is_moe(m) { 512.0 } else { 2_048.0 };
        let width = if kv == KvQuant::F16 { 2.0 } else { 1.0 };
        let per_tok = (b.max(1.0) * per_b * width) as u64;
        while ctx > band.ctx_min {
            let extra = u64::from(ctx.saturating_sub(m.ctx_default));
            if extra * per_tok / (1_024 * 1_024) <= left {
                break;
            }
            ctx /= 2;
        }
    } else {
        ctx = band.ctx_min;
    }
    if let Some(b) = &bench {
        while ctx > band.ctx_min
            && b.prefill_tok_s > 0.0
            && f64::from(ctx) / b.prefill_tok_s > FILL_BUDGET_S
        {
            ctx /= 2;
        }
    }

    HardwarePlan {
        version: CACHE_VERSION,
        fingerprint: fingerprint(p),
        backend: d.backend.label().to_string(),
        pool: d.pool,
        tier,
        headroom_mb,
        model_min_b: band.model_min_b,
        model_max_b: if hybrid_ok {
            TIER2_MOE_MAX_B
        } else {
            band.model_max_b
        },
        model_id: chosen.map(|(m, _)| m.id.to_string()),
        kv,
        ctx_ceiling: ctx,
        escalation: band.escalation,
        fit: engine.fit,
        engine,
        bench,
    }
}

/// The cached plan for this hardware, or `None` when missing, stale or
/// from other hardware.
pub fn load_cached(path: &std::path::Path, p: &LocalProfile) -> Option<HardwarePlan> {
    let text = std::fs::read_to_string(path).ok()?;
    let cached: HardwarePlan = serde_json::from_str(&text).ok()?;
    (cached.version == CACHE_VERSION && cached.fingerprint == fingerprint(p)).then_some(cached)
}

pub fn save_cached(path: &std::path::Path, plan: &HardwarePlan) -> Result<(), String> {
    let text = serde_json::to_string_pretty(plan).map_err(|e| e.to_string())?;
    crate::pulse_writer::write_atomic(path, &text)
}

#[cfg(test)]
#[path = "hardware_tier_tests.rs"]
mod tests;
