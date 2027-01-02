//! Tiered auto-config for `llama-server`: from the hardware profile, the
//! model's GGUF header, the governor state and the user's overrides, size the
//! GPU offload (partial `-ngl`, MoE expert offload, multi-GPU split), the
//! context and KV cache, and the thread count. Pure apart from the stored
//! profile and the `autotune.json` record of launches that ran out of memory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nyx_core::gguf::{self, GgufMeta};
use nyx_core::gpu_list;
use nyx_core::local_profile::{self, Backend, Gpu, LocalProfile};
use nyx_core::local_setup::{self, LocalModel};
use serde::{Deserialize, Serialize};

use super::local_load::{self, LoadMode, Numa};
use super::local_moe::{self, ExpertPart};
use super::local_oom::OomReport;
use super::local_spec::{self, DraftArgs};
use super::local_vision::ProjectorRefusal;

/// What the governor allows right now. `Unload` never launches, so it isn't here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GovState {
    RampUp,
    #[default]
    Normal,
    Throttle,
}

impl GovState {
    /// Share of free memory a launch may plan for, in percent.
    fn budget_pct(self) -> u64 {
        match self {
            GovState::RampUp => 90,
            GovState::Normal => 80,
            GovState::Throttle => 50,
        }
    }

    fn ctx_cap_for(self, coding: bool) -> u32 {
        match self {
            GovState::RampUp => u32::MAX,
            GovState::Normal if coding => CODING_CTX_TARGET,
            GovState::Normal => 32_768,
            GovState::Throttle => 8_192,
        }
    }
}

/// KV cache quantization for keys and values. Ladder quality order (best first):
/// [`Self::Q8`] (q8/q8) → [`Self::Q8kQ4v`] (q8 K + q4 V) → [`Self::Q4`] (q4/q4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvType {
    Q8,
    /// q8_0 keys with q4_0 values: middle rung between full q8 and full q4.
    Q8kQ4v,
    Q4,
}

impl KvType {
    /// Bytes per 1,024 cached K+V values (`q8_0` is 34 bytes per 32, `q4_0` 18).
    /// Mixed q8 K + q4 V averages the two sides (same element count each).
    fn bytes_per_1k(self) -> u64 {
        match self {
            KvType::Q8 => 1_088,
            KvType::Q8kQ4v => 832,
            KvType::Q4 => 576,
        }
    }

    pub(super) fn flag_k(self) -> &'static str {
        match self {
            KvType::Q8 | KvType::Q8kQ4v => "q8_0",
            KvType::Q4 => "q4_0",
        }
    }

    pub(super) fn flag_v(self) -> &'static str {
        match self {
            KvType::Q8 => "q8_0",
            KvType::Q8kQ4v | KvType::Q4 => "q4_0",
        }
    }

    /// Plain label for Settings running-model rows.
    pub fn label(self) -> &'static str {
        match self {
            KvType::Q8 => "q8 keys, q8 values",
            KvType::Q8kQ4v => "q8 keys, q4 values",
            KvType::Q4 => "q4 keys, q4 values",
        }
    }

    /// Next lower rung on the OOM ladder (`Q4` stays).
    fn next_rung(self) -> Self {
        match self {
            KvType::Q8 => KvType::Q8kQ4v,
            KvType::Q8kQ4v | KvType::Q4 => KvType::Q4,
        }
    }

    /// Quality rank for ties (higher is better).
    pub(super) fn quality_rank(self) -> u8 {
        match self {
            KvType::Q8 => 2,
            KvType::Q8kQ4v => 1,
            KvType::Q4 => 0,
        }
    }

    /// The worse of two rungs (for caps from a prior OOM tune).
    fn worse(self, other: Self) -> Self {
        if self.quality_rank() <= other.quality_rank() {
            self
        } else {
            other
        }
    }
}

/// Manual values from Settings. Each is clamped to what fits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    pub ngl: Option<u32>,
    pub ctx: Option<u32>,
    pub threads: Option<u32>,
    pub kv: Option<KvType>,
    /// Advanced: prompt-processing threads, up to every logical CPU (SMT).
    pub threads_batch: Option<u32>,
    /// Advanced: MoE layers whose experts stay in RAM.
    pub n_cpu_moe: Option<u32>,
    /// Keep a model on the biggest GPU instead of splitting it across cards.
    pub one_gpu: bool,
    /// Advanced: spread threads over NUMA nodes, on machines with several.
    pub numa: Option<Numa>,
}

/// Where weights and experts sit at runtime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Placement {
    /// Every layer and expert sits on the GPU.
    #[default]
    Gpu,
    /// Partial offload or `--fit on` spanning GPU and RAM.
    Split,
    /// Every layer runs on the CPU (`--device none`).
    Cpu,
}

/// The `llama-server` flags one launch uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchArgs {
    pub backend: Backend,
    /// Launch with `--fit on` first (omits `-ngl` and `--n-cpu-moe`).
    pub fit: bool,
    /// Runtime placement (`Gpu`, `Split`, `Cpu`).
    pub placement: Placement,
    /// Layers on the GPU; `block_count + 1` is every layer plus the output.
    pub ngl: u32,
    pub all_layers: u32,
    /// MoE: layers whose experts stay in RAM (`--n-cpu-moe`).
    pub n_cpu_moe: Option<u32>,
    /// MoE: how much of the last of those layers' experts stays on the GPU
    /// after all (`-ot`). Set only by the computed plan.
    pub expert_part: Option<ExpertPart>,
    /// Exact total MoE expert tensor size in MiB from GGUF (`ffn_*_exps`).
    pub experts_mb: Option<u64>,
    /// Computed `(ngl, n_cpu_moe)` fallback if `--fit on` fails or is benched slow.
    pub fallback_offload: Option<(u32, Option<u32>)>,
    pub ctx: u32,
    pub kv: KvType,
    pub threads: u32,
    /// The threads a CPU-only run of this model takes, which a GPU launch
    /// does not: the CPU is the compute there, not the feeder.
    pub cpu_threads: u32,
    pub threads_batch: Option<u32>,
    /// Logical prompt batch (`--batch-size`); `None` when the engine lacks it.
    pub batch: Option<u32>,
    pub flash_attn: bool,
    /// How the model file is read; see [`LaunchArgs::load_mode`].
    pub load: LoadMode,
    /// SSD table shard path (`--load-mode mmap --lazy-mode on --ple <path>`).
    pub ple: Option<PathBuf>,
    /// Windows ROCm table-row override (`-ot per_layer_token_embd=CPU` + env vars).
    pub rocm_table: bool,
    /// Explicit `--device <id>` (for Vulkan when both iGPU and dGPU exist).
    pub device: Option<String>,
    pub tensor_split: Option<Vec<u64>>,
    /// Speculative decoding, when [`local_spec::plan`] turned it on.
    pub draft: Option<Box<DraftArgs>>,
    /// Keep every GPU out of it (`--device none`): set after the GPU backend
    /// crashed the engine at start. See [`on_cpu`].
    pub cpu_only: bool,
    /// How the engine shares the machine (poll, priority, batch size).
    pub run: super::local_flags::RunFlags,
    /// The vision projector loaded beside the model, for a chat whose newest
    /// message carries a picture (see [`vision_launch_with`]).
    pub projector: Option<Box<ProjectorArgs>>,
}

/// The vision projector half of one launch (`--mmproj`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectorArgs {
    pub file: PathBuf,
    /// What it takes: its file plus the picture encoder's compute buffer
    /// ([`projector_mb`]).
    pub mb: u64,
    /// The engine lists `--no-mmproj-offload`, which keeps it in RAM.
    pub off_gpu_flag: bool,
}

impl ProjectorArgs {
    /// `--mmproj <file>`, kept off the GPU (`--no-mmproj-offload`) when the
    /// model is (`on_cpu`): `--device none` alone doesn't keep it there,
    /// since the picture encoder starts the GPU backend on its own.
    pub fn to_args(&self, on_cpu: bool) -> Vec<String> {
        let mut a = vec!["--mmproj".to_string(), self.file.display().to_string()];
        if on_cpu && self.off_gpu_flag {
            a.push("--no-mmproj-offload".into());
        }
        a
    }
}

impl ProjectorArgs {
    /// It loads on the GPU beside `launch`: with any layer there, and also
    /// beside a CPU launch when the engine can't keep it off (see
    /// [`Self::to_args`]).
    fn loads_on_gpu(&self, launch: &LaunchArgs) -> bool {
        let on_cpu = launch.cpu_only || (!launch.fit && launch.ngl == 0);
        !(on_cpu && self.off_gpu_flag)
    }
}

/// Share added on top of a projector's file for its compute buffer.
pub const PROJECTOR_BUFFER_PCT: u64 = 15;

/// MB a projector file of `bytes` takes once loaded.
pub fn projector_mb(bytes: u64) -> u64 {
    let file = bytes.div_ceil(1024 * 1024);
    file + file * PROJECTOR_BUFFER_PCT / 100
}

impl LaunchArgs {
    /// True only when every layer and every expert sits on the GPU (neither
    /// partial offload nor a `--fit on` split).
    pub fn whole_on_gpu(&self) -> bool {
        !self.cpu_only
            && self.placement == Placement::Gpu
            && self.ngl >= self.all_layers
            && self.n_cpu_moe.is_none()
    }

    /// The planned load mode, where it still holds: a launch cut back since
    /// (layers moved to RAM, a CPU retry) maps the weights again, and an SSD
    /// table always needs the map.
    pub fn load_mode(&self) -> LoadMode {
        match self.load {
            _ if self.ple.is_some() => LoadMode::Mmap,
            LoadMode::NoMmap if self.runs_on_cpu() || self.placement != Placement::Gpu => {
                LoadMode::Auto
            }
            mode => mode,
        }
    }

    /// True when this launch runs on the CPU backend or fell back to it.
    pub fn runs_on_cpu(&self) -> bool {
        self.cpu_only || self.backend == Backend::Cpu
    }

    /// Placement precedence: `--fit on`, else explicit `-ngl`, then
    /// `--n-cpu-moe` and `-ot` for the experts that stay in RAM.
    pub fn to_args(&self) -> Vec<String> {
        let cpu = self.runs_on_cpu();
        let mut a = if self.fit && !cpu {
            vec!["--fit".to_string(), "on".into()]
        } else {
            let ngl = if cpu {
                0
            } else {
                self.ngl.min(self.all_layers)
            };
            vec!["-ngl".to_string(), ngl.to_string()]
        };
        a.extend([
            "-c".into(),
            self.ctx.to_string(),
            "--threads".into(),
            self.threads.to_string(),
            "--cache-type-k".into(),
            self.kv.flag_k().into(),
            "--cache-type-v".into(),
            self.kv.flag_v().into(),
            "--flash-attn".into(),
            if self.flash_attn { "on" } else { "off" }.into(),
        ]);
        // One `-ot`, comma-separated: the engine warns about a repeated flag.
        let mut overrides = Vec::new();
        if !cpu && !self.fit && self.ngl > 0 {
            let (whole, split) = local_moe::expert_flags(self);
            if let Some(n) = whole {
                a.extend(["--n-cpu-moe".into(), n.to_string()]);
            }
            overrides.extend(split);
        }
        if let Some(t) = self.threads_batch {
            a.extend(["--threads-batch".into(), t.to_string()]);
        }
        if let Some(b) = self.batch {
            a.extend(["--batch-size".into(), b.to_string()]);
        }
        if let Some(mode) = self.load_mode().value() {
            a.extend(["--load-mode".into(), mode.into()]);
        }
        if let Some(ple) = &self.ple {
            // SSD table rows stream lazily via mmap + --ple.
            a.extend([
                "--lazy-mode".into(),
                "on".into(),
                "--ple".into(),
                ple.display().to_string(),
            ]);
        }
        if self.rocm_table && !cpu {
            overrides.push("per_layer_token_embd=CPU".into());
        }
        if !overrides.is_empty() {
            a.extend(["-ot".into(), overrides.join(",")]);
        }
        if let Some(split) = self
            .tensor_split
            .as_ref()
            // `--fit on` shares the layers out itself and gives up when a
            // split is set.
            .filter(|_| !cpu && !self.fit && self.ngl > 0)
        {
            let s: Vec<String> = split.iter().map(u64::to_string).collect();
            a.extend(["--split-mode".into(), "layer".into()]);
            a.extend(["--tensor-split".into(), s.join(",")]);
        }
        a.extend(self.run.to_args());
        if let Some(d) = &self.draft {
            a.extend(d.to_args());
        }
        if let Some(v) = &self.projector {
            let on_cpu = cpu || (!self.fit && self.ngl == 0);
            a.extend(v.to_args(on_cpu));
        }
        if cpu {
            // `-ngl 0` alone still lets the GPU take big matmuls; this keeps
            // the engine off every GPU device.
            a.extend(["--device".into(), "none".into()]);
            a = super::local_flags::cpu_args(&a);
        } else if let Some(dev) = &self.device {
            a.extend(["--device".into(), dev.clone()]);
        }
        a.push("--cache-prompt".into());
        a
    }
}

/// Whether relaunching `running` as `next` would change anything that
/// matters: the same flags, or (with every layer on the GPU in both) only
/// the CPU thread counts differ, which a whole-GPU launch barely uses. The
/// prompt cache's cap follows free RAM, and a relaunch to move it would drop
/// the very cache it is for. The load mode follows free RAM too, and is spent
/// once the model is loaded.
pub fn same_launch(running: &LaunchArgs, next: &LaunchArgs) -> bool {
    let mut next = next.clone();
    next.run.slots.cache_ram_mb = running.run.slots.cache_ram_mb;
    next.load = running.load;
    if *running == next {
        return true;
    }
    running.whole_on_gpu()
        && next.whole_on_gpu()
        && LaunchArgs {
            threads: next.threads,
            threads_batch: next.threads_batch,
            ..running.clone()
        } == next
}

/// Exact MoE expert tensor MiB when GGUF parsed them, else `EXPERT_SHARE_PCT` of `file_mb`.
pub(crate) fn expert_share_mb(meta: &GgufMeta) -> u64 {
    if meta.expert_bytes > 0 {
        meta.expert_mb().min(meta.file_mb)
    } else {
        meta.file_mb * EXPERT_SHARE_PCT / 100
    }
}

/// (GPU, RAM) MB one launch takes, for deciding whether a second server
/// fits beside the running one during a warm relaunch.
pub fn launch_need_mb(meta: &GgufMeta, l: &LaunchArgs) -> (u64, u64) {
    let kv = kv_mb_for(meta, l.ctx, l.kv, l.run.seqs());
    let over = overhead_mb(l.ctx);
    if l.cpu_only || l.placement == Placement::Cpu || (!l.fit && l.ngl == 0) {
        return (0, meta.file_mb + kv + over);
    }
    let weights_gpu = if let Some(n) = l.n_cpu_moe {
        local_moe::weights_on_gpu_mb(meta, (l.ngl, l.all_layers), n, l.expert_part)
    } else if l.fit && l.placement == Placement::Split {
        if let Some((fb_ngl, Some(fb_moe))) = l.fallback_offload {
            local_moe::weights_on_gpu_mb(meta, (fb_ngl, l.all_layers), fb_moe, l.expert_part)
        } else {
            meta.file_mb - expert_share_mb(meta)
        }
    } else {
        meta.file_mb * u64::from(l.ngl.min(l.all_layers)) / u64::from(l.all_layers.max(1))
    };
    (weights_gpu + kv + over, meta.file_mb - weights_gpu + 512)
}

/// What a token costs a mixture of experts launched as `l`; a `--fit on`
/// launch is judged by its computed placement.
fn launch_cost(meta: &GgufMeta, l: &LaunchArgs, ram_cost: f64) -> f64 {
    let (ngl, n) = l.fallback_offload.unwrap_or((l.ngl, l.n_cpu_moe));
    let layers = (ngl, l.all_layers);
    local_moe::token_cost(meta, layers, n.unwrap_or(0), l.expert_part, ram_cost)
}

/// MB of RAM the engine's prompt cache may grow to for launch `l`: from what
/// `state` lets a launch use of the RAM free now, minus what `l` itself loads
/// there, its drafter and projector (`beside_mb`) included. A GPU without its
/// own memory (Apple Silicon, an integrated GPU) takes its share from the
/// same RAM.
pub fn prompt_cache_mb(
    p: &LocalProfile,
    meta: &GgufMeta,
    l: &LaunchArgs,
    state: GovState,
    beside_mb: u64,
) -> u64 {
    let (gpu, ram) = launch_need_mb(meta, l);
    let need = if gpu_shares_ram(p) {
        gpu + ram + beside_mb
    } else if gpu == 0 {
        ram + beside_mb
    } else {
        ram
    };
    super::local_flags::cache_ram_mb(budgets(p, Backend::Cpu, state).1, need)
}

/// RAM a warm relaunch, or a sidecar beside the chat model, leaves to the OS
/// on top of both.
pub const BESIDE_RAM_RESERVE_MB: u64 = 2_048;

/// A launch needing `need` (GPU, RAM) MB fits in what is free `now`, with a
/// 10% margin; an unknown reading never fits.
pub fn fits_beside(now: FreeNow, need: (u64, u64)) -> bool {
    let room = |free: Option<u64>, want: u64, reserve: u64| {
        want == 0 || free.is_some_and(|f| f >= want + want / 10 + reserve)
    };
    room(now.vram_free_mb, need.0, 0) && room(now.ram_free_mb, need.1, BESIDE_RAM_RESERVE_MB)
}

/// `prev` with every GPU left out: no layers or experts on a GPU, no split.
/// A drafter stays with its model, in RAM too.
pub fn on_cpu(prev: &LaunchArgs) -> LaunchArgs {
    LaunchArgs {
        backend: Backend::Cpu,
        fit: false,
        placement: Placement::Cpu,
        ngl: 0,
        n_cpu_moe: None,
        expert_part: None,
        fallback_offload: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: prev.draft.as_ref().map(|d| {
            Box::new(DraftArgs {
                on_gpu: false,
                ..(**d).clone()
            })
        }),
        cpu_only: true,
        // The weights just moved into RAM: let the system page them.
        load: LoadMode::Auto,
        threads: prev.cpu_threads,
        batch: prev.batch.map(|b| b.min(local_profile::BATCH_DEFAULT)),
        run: super::local_flags::RunFlags {
            slots: super::local_flags::Slots {
                // The weights just moved into the RAM the cache was sized from.
                cache_ram_mb: prev.run.slots.cache_ram_mb.map(|_| 0),
                match_chat: prev.run.slots.match_chat,
                ..run_with_slots(1).slots
            },
            numa: prev.run.numa,
            family: prev.run.family.clone(),
            grown: prev.run.grown,
            ..Default::default()
        },
        ..prev.clone()
    }
}

/// Drop `--fit on` to the computed explicit `-ngl` / `--n-cpu-moe` fallback.
/// The engine fits by default, so the explicit plan turns fitting off.
pub fn fallback_from_fit(prev: &LaunchArgs) -> LaunchArgs {
    let (ngl, n_cpu_moe) = prev.fallback_offload.unwrap_or(if prev.cpu_only {
        (0, None)
    } else {
        (prev.ngl, prev.n_cpu_moe)
    });
    let ngl = ngl.min(prev.all_layers);
    let placement = if prev.cpu_only || ngl == 0 {
        Placement::Cpu
    } else if ngl < prev.all_layers || n_cpu_moe.is_some() {
        Placement::Split
    } else {
        Placement::Gpu
    };
    let mut run = prev.run.clone();
    run.fit_off = true;
    LaunchArgs {
        fit: false,
        placement,
        ngl,
        n_cpu_moe: n_cpu_moe.filter(|_| ngl > 0),
        fallback_offload: None,
        run,
        ..prev.clone()
    }
}

/// The speed test is timing the gaming setup at idle (see `local_spec`).
static GAMING_TEST: AtomicBool = AtomicBool::new(false);

/// Plan launches as a game would see them, for the gaming speed test.
pub fn set_gaming_test(on: bool) {
    GAMING_TEST.store(on, Ordering::SeqCst);
}

pub(super) fn gaming_test() -> bool {
    GAMING_TEST.load(Ordering::SeqCst)
}

/// [`on_cpu`] for Gaming mode: half the threads (at least two), so the
/// game keeps the GPU and most of the CPU.
pub fn gaming_launch(prev: &LaunchArgs) -> LaunchArgs {
    gaming_launch_in(prev, GovState::Normal, None)
}

/// [`gaming_launch`] aware of the governor `state` that built `prev` and any
/// explicit `threads` override: under [`GovState::Throttle`], `prev.cpu_threads`
/// was already halved by [`launch_threads`], so it is not halved a second time.
pub fn gaming_launch_in(
    prev: &LaunchArgs,
    state: GovState,
    pinned_threads: Option<u32>,
) -> LaunchArgs {
    let threads = if let Some(t) = pinned_threads {
        t.max(1)
    } else if state == GovState::Throttle {
        prev.cpu_threads.max(2).min(prev.cpu_threads.max(1))
    } else {
        (prev.cpu_threads / 2).max(2).min(prev.cpu_threads.max(1))
    };
    LaunchArgs {
        threads,
        threads_batch: prev.threads_batch.map(|t| {
            if state == GovState::Throttle {
                t
            } else {
                (t / 2).max(threads).min(t)
            }
        }),
        ..on_cpu(prev)
    }
}

/// Most cores a CPU-only launch takes while the machine is in use: past four,
/// decode runs into memory bandwidth, so the rest stay with the app.
const CPU_ONLY_FULL_CORES: u32 = 4;

/// Threads for a launch on `p_cores` physical cores. With a GPU doing the
/// work the CPU only feeds it, so it takes half of them. A CPU-only launch is
/// the compute, and decode speed scales with its threads (about 7.5, 14, 19
/// and 24 tok/s on 1 to 4 cores of a small model), so it takes every core up
/// to four and three quarters of the rest.
pub fn launch_threads(p_cores: u32, state: GovState, cpu_only: bool) -> u32 {
    let p_cores = p_cores.max(1);
    let normal = if !cpu_only {
        p_cores / 2
    } else if p_cores <= CPU_ONLY_FULL_CORES {
        p_cores
    } else {
        p_cores * 3 / 4
    };
    match state {
        GovState::RampUp => p_cores,
        GovState::Normal => normal.max(1),
        GovState::Throttle if cpu_only => (normal / 2).max(1),
        GovState::Throttle => (p_cores / 4).max(1),
    }
}

/// Context sizes tried, biggest first.
const CTX_STEPS: [u32; 6] = [131_072, 65_536, 32_768, 16_384, 8_192, 4_096];
/// Target context window for local coding models in [`GovState::Normal`].
pub const CODING_CTX_TARGET: u32 = 65_536;
/// Minimum context target to hold the system prompt, tool schemas, reply
/// reserve, and initial conversation headroom when the model and memory allow.
pub const PROMPT_FLOOR_CTX: u32 = 16_384;
/// The smallest context worth keeping q8 KV for; below it q4 buys room.
const Q8_FLOOR_CTX: u32 = 8_192;
/// Share of MoE weights that are experts (and may stay in RAM).
pub(crate) const EXPERT_SHARE_PCT: u64 = 80;
/// RAM left to the OS when nothing better is known.
const RAM_RESERVE_MB: u64 = 4_096;

/// Compute buffers grow with context.
pub fn overhead_mb(ctx: u32) -> u64 {
    512 + u64::from(ctx) / 128
}

/// KV cache MB for one sequence; see [`kv_mb_for`].
pub fn kv_mb(meta: &GgufMeta, ctx: u32, kv: KvType) -> u64 {
    kv_mb_for(meta, ctx, kv, 1)
}

/// The engine's default micro-batch, which a sliding-window cache adds room for.
const DEFAULT_UBATCH: u32 = 512;

/// Cells a sliding-window layer keeps for `seqs` sequences in one unified
/// cache: the window per sequence plus a micro-batch, padded to 256 as
/// llama.cpp sizes it, and never more than the context.
pub fn swa_cells(window: u32, seqs: u32, ctx: u32) -> u64 {
    let want = u64::from(window) * u64::from(seqs.max(1)) + u64::from(DEFAULT_UBATCH);
    want.div_ceil(256).saturating_mul(256).min(u64::from(ctx))
}

/// KV cache MB for `ctx` tokens shared by `seqs` slots: full-attention
/// layers hold the whole context, sliding-window layers only their window.
pub fn kv_mb_for(meta: &GgufMeta, ctx: u32, kv: KvType, seqs: u32) -> u64 {
    let cells = swa_cells(meta.sliding_window, seqs, ctx);
    let values = meta.kv_values(u64::from(ctx), cells);
    values / 1_024 * kv.bytes_per_1k() / (1_024 * 1_024)
}

/// (GPU, RAM) memory a launch may plan for in `state`.
pub fn budgets(p: &LocalProfile, backend: Backend, state: GovState) -> (u64, u64) {
    let pct = state.budget_pct();
    let plan = p.device_plan();
    let ram_free = p
        .free_ram_mb
        .unwrap_or_else(|| p.ram_mb.saturating_sub(RAM_RESERVE_MB));
    if backend == Backend::Cpu {
        return (0, ram_free * pct / 100);
    }
    if plan.gpus.is_empty() {
        // An iGPU (Vulkan or SYCL) offloads into shared RAM; give it half the
        // budget so the driver's shared-memory cap still fits.
        if !p.gpus.iter().any(|g| g.integrated) {
            return (0, ram_free * pct / 100);
        }
        let half = ram_free * pct / 100 / 2;
        return (half, half);
    }
    let gpu_free: u64 = plan
        .gpus
        .iter()
        .map(|g| g.free_vram_mb.unwrap_or(g.vram_mb))
        .sum();
    // Unified memory is one pool: what the GPU takes, RAM doesn't have.
    let ram = if plan.unified() {
        0
    } else {
        ram_free * pct / 100
    };
    (gpu_free * pct / 100, ram)
}

fn ctx_steps(
    meta: &GgufMeta,
    state: GovState,
    want: Option<u32>,
    coding: bool,
    tier: Option<u32>,
) -> impl Iterator<Item = u32> + use<> {
    let model_max = if meta.context_length > 0 {
        meta.context_length
    } else {
        PROMPT_FLOOR_CTX
    };
    let state_cap = match (tier, state) {
        (Some(t), GovState::Throttle) => t.min(state.ctx_cap_for(coding)),
        (Some(t), _) => t,
        (None, _) => state.ctx_cap_for(coding),
    };
    let cap = state_cap.min(model_max).min(want.unwrap_or(u32::MAX));
    let plus = tier.filter(|t| *t >= 262_144).map(|_| 262_144);
    plus.into_iter()
        .chain(CTX_STEPS)
        .filter(move |c| *c <= cap.max(4_096))
}

/// What a launch loads beside the model: the drafter it must load with,
/// the MB of a vision projector (0 without one), and whether the model
/// serves coding turns (which raise the Normal target context to 64K).
#[derive(Clone, Default)]
struct Beside<'a> {
    drafter: Option<&'a GgufMeta>,
    mtp: bool,
    projector_mb: u64,
    coding: bool,
    catalog: Option<&'a LocalModel>,
    ple: Option<PathBuf>,
    /// The hardware tier's context ceiling ([`super::hardware_profiler`]).
    tier_ctx: Option<u32>,
    /// Prompt tokens per second this model measured on this machine and
    /// backend ([`measured_prefill`]).
    prefill: Option<u32>,
    /// The family writes long replies, so a whole-GPU launch may take the
    /// coding context when that costs no cache quality.
    long_output: bool,
}

/// MB one model (or drafter) takes at `ctx`: its file, KV cache and buffers.
fn need_mb(meta: &GgufMeta, ctx: u32, kv: KvType, seqs: u32) -> u64 {
    meta.file_mb + kv_mb_for(meta, ctx, kv, seqs) + overhead_mb(ctx)
}

/// MB the drafter in `reserve` takes beside the model at `ctx`.
fn reserve_mb(reserve: Option<&GgufMeta>, ctx: u32, kv: KvType, seqs: u32) -> u64 {
    reserve.map_or(0, |d| need_mb(d, ctx, kv, seqs))
}

impl Beside<'_> {
    fn mb(&self, meta: &GgufMeta, ctx: u32, kv: KvType, seqs: u32) -> u64 {
        let draft = if self.mtp {
            local_spec::mtp_need_mb(meta, self.drafter, ctx, seqs)
        } else {
            reserve_mb(self.drafter, ctx, kv, seqs)
        };
        draft + self.projector_mb
    }
}

/// Whether the model, its KV and what loads beside it fit `total_mb`, at
/// the slots `slots(ctx)` gives.
fn fits(
    meta: &GgufMeta,
    beside: &Beside<'_>,
    ctx: u32,
    kv: KvType,
    total_mb: u64,
    slots: &dyn Fn(u32) -> u32,
) -> bool {
    let seqs = slots(ctx);
    need_mb(meta, ctx, kv, seqs) + beside.mb(meta, ctx, kv, seqs) <= total_mb
}

/// Context past this splits KV across GPU and RAM badly; partial offload stops here.
const PARTIAL_CTX_CAP: u32 = 16_384;
/// CPU-only launches keep prompt processing short.
const CPU_CTX_CAP: u32 = 8_192;

/// Seconds a context grown past the fixed caps may take to fill at the
/// measured prefill speed. The speed comes from a short prompt and falls as
/// the context fills, so this stays well under the tier's own budget.
const GROWN_FILL_S: u32 = 120;
/// The furthest measured prefill grows a CPU-only context.
const GROWN_CPU_CTX: u32 = 32_768;
/// The furthest measured prefill grows a partly offloaded context.
const GROWN_PARTIAL_CTX: u32 = 65_536;
/// Share of the memory budget a grown context may take, in percent.
const GROWN_ROOM_PCT: u64 = 90;
/// A grown context may make each token of a split model this much dearer.
const GROWN_COST: f64 = 1.5;

/// The longest context `prefill` tokens per second fill in [`GROWN_FILL_S`].
fn fillable_ctx(prefill: u32, on_gpu: bool) -> u32 {
    let most = if on_gpu {
        GROWN_PARTIAL_CTX
    } else {
        GROWN_CPU_CTX
    };
    let fillable = prefill.saturating_mul(GROWN_FILL_S).min(most);
    CTX_STEPS.into_iter().find(|c| *c <= fillable).unwrap_or(0)
}

/// The longest context past `base` that measured prefill allows a launch off
/// the GPU or split across it, at the same KV type. It leaves a tenth of the
/// memory over and keeps most of the model where `base` put it.
fn grown_ctx(
    p: &LocalProfile,
    meta: &GgufMeta,
    beside: &Beside<'_>,
    steps: &[u32],
    (gpu_mb, ram_mb): (u64, u64),
    (base, kv): (u32, KvType),
    slots: &dyn Fn(u32) -> u32,
) -> u32 {
    let Some(prefill) = beside.prefill else {
        return base;
    };
    let limit = fillable_ctx(prefill, gpu_mb > 0);
    let all = meta.block_count + 1;
    let place = |ctx: u32| {
        let seqs = slots(ctx);
        let left = gpu_mb.saturating_sub(beside.mb(meta, ctx, kv, seqs));
        let (ngl, n, part) = offload(meta, left, ctx, kv, seqs);
        let cost = local_moe::token_cost(
            meta,
            (ngl, all),
            n.unwrap_or(0),
            part,
            local_moe::ram_cost(p),
        );
        (ngl, cost)
    };
    let (base_ngl, base_cost) = place(base);
    let room = (gpu_mb + ram_mb) * GROWN_ROOM_PCT / 100;
    steps
        .iter()
        .copied()
        .filter(|c| *c > base && *c <= limit)
        .find(|c| {
            if !fits(meta, beside, *c, kv, room, slots) {
                return false;
            }
            if gpu_mb == 0 {
                return true;
            }
            let seqs = slots(*c);
            let held =
                kv_mb_for(meta, *c, kv, seqs) + overhead_mb(*c) + beside.mb(meta, *c, kv, seqs);
            let (ngl, cost) = place(*c);
            held <= gpu_mb / 2
                && ngl > 0
                && ngl * 4 >= base_ngl * 3
                && (!meta.is_moe() || cost <= base_cost * GROWN_COST)
        })
        .unwrap_or(base)
}

/// The largest context (and KV type) whose plan fits `limit` MB. Ladder:
/// q8/q8, then q8 K + q4 V, then q4/q4 last. Prefer a higher-quality rung that
/// reaches the floor over a lower rung with more context.
fn pick_ctx(
    meta: &GgufMeta,
    beside: &Beside<'_>,
    steps: &[u32],
    limit: u64,
    floor: u32,
    kv: Option<KvType>,
    slots: &dyn Fn(u32) -> u32,
) -> Option<(u32, KvType)> {
    let largest = |kv: KvType| {
        steps
            .iter()
            .copied()
            .find(|c| fits(meta, beside, *c, kv, limit, slots))
    };
    if let Some(kv) = kv {
        return largest(kv).map(|c| (c, kv));
    }
    let q8 = largest(KvType::Q8);
    let hybrid = largest(KvType::Q8kQ4v);
    let q4 = largest(KvType::Q4);
    if let Some(c) = q8.filter(|c| *c >= floor) {
        return Some((c, KvType::Q8));
    }
    if let Some(c) = hybrid.filter(|c| *c >= floor) {
        return Some((c, KvType::Q8kQ4v));
    }
    if let Some(c) = q4.filter(|c| *c >= floor) {
        return Some((c, KvType::Q4));
    }
    // Nothing reaches the floor: largest context wins; quality breaks ties.
    [q8, hybrid, q4]
        .into_iter()
        .zip([KvType::Q8, KvType::Q8kQ4v, KvType::Q4])
        .filter_map(|(c, kv)| c.map(|c| (c, kv)))
        .max_by_key(|(c, kv)| (*c, kv.quality_rank()))
}

/// The launch for this machine, model and state. The whole model on the GPU
/// wins over a longer context; past that, the longest context that fits.
/// `reserve` is the drafter the model must load with: its file, KV and
/// buffers come out of the room first, so the context shrinks before the
/// drafter is left out.
pub fn autoconfig(
    p: &LocalProfile,
    meta: &GgufMeta,
    backend: Backend,
    state: GovState,
    o: &Overrides,
    reserve: Option<&GgufMeta>,
) -> LaunchArgs {
    autoconfig_beside(
        p,
        meta,
        backend,
        state,
        o,
        Beside {
            drafter: reserve,
            mtp: false,
            projector_mb: 0,
            coding: false,
            catalog: None,
            ..Beside::default()
        },
    )
}

/// [`autoconfig`] for coding models: raises the Normal cap to 64K and allows
/// q4 KV (and single-slot allocation) when needed to fit 64K on 16 GB cards.
pub fn autoconfig_coding(
    p: &LocalProfile,
    meta: &GgufMeta,
    backend: Backend,
    state: GovState,
    o: &Overrides,
    reserve: Option<&GgufMeta>,
) -> LaunchArgs {
    autoconfig_beside(
        p,
        meta,
        backend,
        state,
        o,
        Beside {
            drafter: reserve,
            mtp: false,
            projector_mb: 0,
            coding: true,
            catalog: None,
            ..Beside::default()
        },
    )
}

/// [`autoconfig`] with what loads beside the model: a vision projector
/// comes out of the room like the drafter, on the GPU beside a whole model.
fn autoconfig_beside(
    p: &LocalProfile,
    meta: &GgufMeta,
    backend: Backend,
    state: GovState,
    o: &Overrides,
    beside: Beside<'_>,
) -> LaunchArgs {
    let reserve = beside.drafter;
    let (mut gpu_mb, ram_mb) = budgets(p, backend, state);
    if gpu_mb > 0 && (reserve.is_some() || beside.mtp) {
        // A pair must leave this much over (see `local_spec::fits`).
        gpu_mb = gpu_mb
            .saturating_sub(nyx_core::local_draft::ROOM_MARGIN_MB)
            .max(1);
    }
    let tier = beside.tier_ctx.filter(|_| o.ctx.is_none());
    let steps: Vec<u32> = ctx_steps(meta, state, o.ctx, beside.coding, tier).collect();
    let base_floor = Q8_FLOOR_CTX
        .min(meta.context_length.max(4_096))
        .min(o.ctx.or(tier).unwrap_or(u32::MAX).max(4_096));
    let cap_top = steps.first().copied().unwrap_or(4_096);
    let floor = if beside.coding {
        CODING_CTX_TARGET.min(cap_top).max(4_096)
    } else {
        base_floor
    };
    let on_cpu = gpu_mb == 0;
    let slots = |ctx: u32| super::local_flags::slot_count(state, ctx, on_cpu);
    let mut full = (gpu_mb > 0)
        .then(|| pick_ctx(meta, &beside, &steps, gpu_mb, floor, o.kv, &slots))
        .flatten();
    let mut single_slot = false;
    let single = (beside.coding && gpu_mb > 0 && full.map_or(0, |(c, _)| c) < floor)
        .then(|| pick_ctx(meta, &beside, &steps, gpu_mb, floor, o.kv, &|_| 1))
        .flatten();
    if let Some((c1, kv1)) = single.filter(|(c1, _)| *c1 > full.map_or(0, |(c, _)| c)) {
        full = Some((c1, kv1));
        single_slot = true;
    }
    // A model split across GPU and RAM can't run its drafter, so a pair
    // takes a shorter context to stay whole on the GPU.
    let full = full.filter(|(c, _)| *c >= base_floor || reserve.is_some() || beside.mtp);
    let cap = if gpu_mb > 0 {
        PARTIAL_CTX_CAP
    } else {
        CPU_CTX_CAP
    };
    let capped: Vec<u32> = steps.iter().copied().filter(|c| *c <= cap).collect();
    // A mixture of experts trades its context and cache against the experts
    // left on the GPU; a dense model takes the longest context.
    let (ctx, kv) = full
        .or_else(|| {
            (gpu_mb > 0 && meta.is_moe())
                .then(|| {
                    let cost = local_moe::ram_cost(p);
                    moe_grid(meta, &beside, &capped, (gpu_mb, ram_mb), o.kv, &slots, cost)
                })
                .and_then(|points| local_moe::choose(&points, PROMPT_FLOOR_CTX.min(cap_top)))
                .map(|p| (p.ctx, p.kv))
        })
        .or_else(|| pick_ctx(meta, &beside, &capped, gpu_mb + ram_mb, floor, o.kv, &slots))
        .unwrap_or((4_096, o.kv.unwrap_or(KvType::Q4)));
    let grows = full.is_none()
        && beside.prefill.is_some()
        && state != GovState::Throttle
        && o.ngl.is_none()
        && o.n_cpu_moe.is_none();
    let ctx = if grows {
        let most = fillable_ctx(beside.prefill.unwrap_or(0), gpu_mb > 0);
        // A low tier ceiling was set before this model's speed was known.
        let lifted = tier.map(|t| t.max(most.min(state.ctx_cap_for(beside.coding))));
        let wider: Vec<u32> = ctx_steps(meta, state, o.ctx, beside.coding, lifted).collect();
        grown_ctx(
            p,
            meta,
            &beside,
            &wider,
            (gpu_mb, ram_mb),
            (ctx, kv),
            &slots,
        )
    } else if full.is_some() && beside.long_output && !beside.coding && !single_slot {
        let wider: Vec<u32> = ctx_steps(meta, state, o.ctx, true, tier).collect();
        pick_ctx(meta, &beside, &wider, gpu_mb, floor, Some(kv), &slots)
            .map_or(ctx, |(c, _)| c.max(ctx))
    } else {
        ctx
    };
    let grown = full.is_none() && ctx > cap;
    let all_layers = meta.block_count + 1;
    let seqs = if single_slot && full.is_some() {
        1
    } else {
        slots(ctx)
    };
    // The drafter (and a projector) sit on the GPU beside a whole model, so
    // the layers get what they leave.
    let gpu_left = gpu_mb.saturating_sub(beside.mb(meta, ctx, kv, seqs));
    let (computed_ngl, computed_n_cpu_moe, computed_part) = offload(meta, gpu_left, ctx, kv, seqs);
    // Windows driver-reported free VRAM may include shared memory. Use the
    // explicit offload calculated from the OS dedicated-memory budget instead.
    // Precedence: automatic fit, then explicit layers, then expert placement.
    // Either manual placement turns automatic fitting off.
    let windows_dedicated = p.os == "windows" && p.gpus.iter().any(|g| g.discrete());
    let manual_moe = o
        .n_cpu_moe
        .filter(|_| meta.is_moe() && gpu_mb > 0)
        .map(|n| n.min(meta.block_count));
    let fit = !windows_dedicated
        && gpu_mb > 0
        && o.ngl.is_none()
        && manual_moe.is_none()
        && (beside.catalog.is_some_and(|m| m.fit) || (meta.is_moe() && meta.file_mb > gpu_mb));
    let (ngl, n_cpu_moe, fallback_offload, placement) = if fit {
        let p = if computed_n_cpu_moe.is_some() || computed_ngl < all_layers {
            Placement::Split
        } else {
            Placement::Gpu
        };
        (
            all_layers,
            None,
            Some((computed_ngl, computed_n_cpu_moe)),
            p,
        )
    } else {
        let ngl = match (o.ngl, manual_moe) {
            (Some(n), _) => n.min(all_layers),
            // The user placed the experts; the remaining weights go to the GPU.
            (None, Some(_)) => all_layers,
            (None, None) => computed_ngl,
        };
        let moe = match manual_moe {
            Some(_) if ngl == 0 => None,
            Some(n) => Some(n),
            None => computed_n_cpu_moe,
        };
        let p = if ngl == 0 {
            Placement::Cpu
        } else if ngl < all_layers || moe.is_some_and(|n| n > 0 || manual_moe.is_none()) {
            Placement::Split
        } else {
            Placement::Gpu
        };
        (ngl, moe, None, p)
    };
    let ple = beside.ple.clone().or_else(|| {
        beside
            .catalog
            .and_then(|m| m.disk_shard())
            .map(|s| PathBuf::from(s.file))
    });
    let rocm_table = p.os == "windows" && backend == Backend::Rocm && ple.is_some();
    let experts_mb = (meta.expert_bytes > 0).then(|| meta.expert_mb().min(meta.file_mb));
    let pick = |cpu_only: bool| {
        o.threads
            .map_or(launch_threads(p.cpu.p_cores, state, cpu_only), |t| {
                t.clamp(1, p.cpu.logical.max(1))
            })
    };
    let threads = pick(placement == Placement::Cpu);
    let cpu_threads = pick(true);
    let batch_threads = p.cpu.batch_threads();
    // The engine uses --threads for prompt batches when --threads-batch is
    // unset, so a manual --threads above the core count needs a cap too.
    let threads_batch = match o.threads_batch {
        Some(t) => Some(t.clamp(1, p.cpu.logical.max(1))),
        None if state == GovState::RampUp => Some(batch_threads),
        None if threads > batch_threads || cpu_threads > batch_threads => Some(batch_threads),
        None => None,
    };
    let batch = p.batch_size(backend);
    let mut run = run_with_slots(seqs);
    run.fit_off = manual_moe.is_some() && ngl > 0;
    run.grown = grown;
    if batch < local_profile::BATCH_DEFAULT {
        run.ubatch = Some(batch);
    }
    let mut args = LaunchArgs {
        backend,
        fit,
        placement,
        ngl,
        all_layers,
        n_cpu_moe,
        // On a `--fit on` launch it belongs to the fallback; the user's own
        // layer count is taken as it is.
        expert_part: computed_part.filter(|_| o.ngl.is_none() && manual_moe.is_none()),
        experts_mb,
        fallback_offload,
        ctx,
        kv,
        threads,
        cpu_threads,
        threads_batch,
        batch: Some(batch),
        // llama.cpp refuses a quantized V cache without flash attention, and
        // the CPU backend runs it too.
        flash_attn: true,
        load: LoadMode::Auto,
        ple,
        rocm_table,
        device: None,
        // A card with no free reading counts its whole VRAM; a full card
        // keeps its 0 unless every card is full.
        tensor_split: p.device_plan().tensor_split,
        draft: None,
        cpu_only: false,
        run,
        projector: None,
    };
    args.load = load_for(p, meta, &args, state, beside.mb(meta, ctx, kv, seqs));
    args
}

/// Whether the GPU a launch runs on has no memory of its own (Apple Silicon,
/// an AMD or Intel integrated GPU), so what it takes comes out of RAM.
fn gpu_shares_ram(p: &LocalProfile) -> bool {
    p.device_plan().gpus.iter().all(|g| g.unified)
}

/// The load mode for `l`, with `beside_mb` loaded next to the model.
fn load_for(
    p: &LocalProfile,
    meta: &GgufMeta,
    l: &LaunchArgs,
    state: GovState,
    beside_mb: u64,
) -> LoadMode {
    let (gpu, mut need_ram_mb) = launch_need_mb(meta, l);
    if l.backend == Backend::Metal || gpu_shares_ram(p) {
        need_ram_mb += gpu;
    }
    local_load::plan(local_load::LoadPlan {
        windows: p.os == "windows",
        backend: l.backend,
        placement: l.placement,
        need_ram_mb: need_ram_mb + beside_mb,
        lock_mb: need_mb(meta, l.ctx, l.kv, l.run.seqs()) + beside_mb,
        ram_mb: p.ram_mb,
        free_ram_mb: p.free_ram_mb,
        shared: state == GovState::Throttle,
    })
}

/// Engine flags with `n` slots (unified KV past one); [`planned`] keeps only
/// the flags the engine lists.
pub fn run_with_slots(n: u32) -> super::local_flags::RunFlags {
    super::local_flags::RunFlags {
        slots: super::local_flags::Slots {
            parallel: Some(n),
            kv_unified: Some(n > 1),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Every cache type and context of a mixture of experts that fits the GPU
/// and RAM together, each with the fewest expert layers in RAM it can run
/// with (more would only be slower) and what a token then costs.
fn moe_grid(
    meta: &GgufMeta,
    beside: &Beside<'_>,
    steps: &[u32],
    (gpu_mb, ram_mb): (u64, u64),
    kv: Option<KvType>,
    slots: &dyn Fn(u32) -> u32,
    ram_cost: f64,
) -> Vec<local_moe::Point> {
    let all = meta.block_count + 1;
    let mut out = Vec::new();
    for kv in [KvType::Q8, KvType::Q8kQ4v, KvType::Q4]
        .into_iter()
        .filter(|k| kv.is_none_or(|want| want == *k))
    {
        for &ctx in steps {
            if !fits(meta, beside, ctx, kv, gpu_mb + ram_mb, slots) {
                continue;
            }
            let seqs = slots(ctx);
            let left = gpu_mb.saturating_sub(beside.mb(meta, ctx, kv, seqs));
            let (ngl, n, part) = offload(meta, left, ctx, kv, seqs);
            out.push(local_moe::Point {
                ctx,
                kv,
                draft: beside.drafter.is_some() || beside.mtp,
                cost: local_moe::token_cost(meta, (ngl, all), n.unwrap_or(0), part, ram_cost),
            });
        }
    }
    out
}

/// `-ngl`, `--n-cpu-moe` and the split layer's part for the GPU memory left
/// after KV and buffers.
fn offload(
    meta: &GgufMeta,
    gpu_mb: u64,
    ctx: u32,
    kv: KvType,
    seqs: u32,
) -> (u32, Option<u32>, Option<ExpertPart>) {
    let all = meta.block_count + 1;
    let blocks = u64::from(meta.block_count.max(1));
    let room = gpu_mb.saturating_sub(kv_mb_for(meta, ctx, kv, seqs) + overhead_mb(ctx));
    if gpu_mb == 0 {
        return (0, None, None);
    }
    if room >= meta.file_mb {
        return (all, None, None);
    }
    if meta.is_moe() {
        let dense = meta.file_mb - expert_share_mb(meta);
        if room >= dense {
            let (n, part) = local_moe::place_experts(meta, room - dense);
            return (all, Some(n), part);
        }
    }
    let per_layer = (meta.file_mb / blocks).max(1);
    let n = (room / per_layer).min(u64::from(all));
    (u32::try_from(n).unwrap_or(0), None, None)
}

/// Load-log lines that mean the launch ran out of memory. A refused memory
/// lock says so too, but the engine carries on without it.
pub fn oom_in_log(log: &str) -> bool {
    let l = log.to_ascii_lowercase();
    let keys = [
        "out of memory",
        "failed to allocate",
        "unable to allocate",
        "cudamalloc failed",
        "hipmalloc failed",
        "erroroutofdevicememory",
        "erroroutofhostmemory",
        "bad_alloc",
        "bad allocation",
        "insufficient memory",
        "outofmemory",
        "out_of_memory",
        "out_of_device_memory",
        "out_of_host_memory",
        "cudaerrormemoryallocation",
        "hiperrormemoryallocation",
        "cannot allocate memory",
        "not enough memory",
        "insufficientmemory",
    ];
    l.lines()
        .filter(|line| !line.contains("failed to mlock") && !line.contains("failed to virtuallock"))
        .any(|line| keys.iter().any(|k| line.contains(k)))
}

/// Out-of-memory retries before dropping to a smaller model.
pub const MAX_OOM_RETRIES: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retry {
    Again(Box<LaunchArgs>),
    SmallerModel,
}

/// The last try for a mixture of experts: every expert in RAM and half its
/// layers on the CPU. Slow, but its few active experts keep it usable, where
/// a dense model split like that is not. `None` when this isn't less than
/// what `prev` already put on the GPU.
fn partial_cpu(prev: &LaunchArgs) -> Option<LaunchArgs> {
    let moe = prev.experts_mb.is_some() || prev.n_cpu_moe.is_some();
    if !moe || prev.runs_on_cpu() || (!prev.fit && prev.ngl < 2) {
        return None;
    }
    let mut next = fallback_from_fit(prev);
    next.ngl = (next.ngl / 2).max(1);
    next.n_cpu_moe = Some(prev.all_layers.saturating_sub(1));
    next.expert_part = None;
    next.placement = Placement::Split;
    next.ctx = prev.ctx.min(CPU_CTX_CAP);
    next.draft = None;
    Some(next)
}

/// A mixture of experts with whole layers on the CPU, not only experts in RAM.
pub(super) fn is_partial_cpu(l: &LaunchArgs) -> bool {
    !l.fit && !l.runs_on_cpu() && l.ngl > 0 && l.ngl < l.all_layers && l.n_cpu_moe.is_some()
}

/// After the `attempt`th out-of-memory failure, which the engine's log told
/// as `oom`: shed a draft model first, drop `--fit on`, shrink large context
/// windows, then step down GPU layers (for MoE, step more layers' experts
/// into RAM, by what the failed allocation asked for). After
/// [`MAX_OOM_RETRIES`] times a mixture of experts tries once more partly on
/// the CPU; then a smaller model is asked for.
pub fn after_oom(prev: &LaunchArgs, attempt: u8, oom: &OomReport) -> Retry {
    // Memory is tighter than planned: the next try locks none of it.
    let mut unlocked = prev.clone();
    if prev.load == LoadMode::Locked {
        unlocked.load = LoadMode::Auto;
    }
    let prev = &unlocked;
    if attempt > MAX_OOM_RETRIES {
        // Moving more of the model to RAM can't help when RAM ran out.
        return partial_cpu(prev)
            .filter(|_| attempt == MAX_OOM_RETRIES + 1 && !oom.host)
            .map_or(Retry::SmallerModel, |l| Retry::Again(Box::new(l)));
    }
    // A larger prompt batch is the cheapest thing to give back.
    if prev.batch.is_some_and(|b| b > local_profile::BATCH_DEFAULT)
        || prev
            .run
            .ubatch
            .is_some_and(|u| u > local_profile::BATCH_DEFAULT)
    {
        let mut next = prev.clone();
        next.batch = prev.batch.map(|b| b.min(local_profile::BATCH_DEFAULT));
        next.run.ubatch = prev.run.ubatch.map(|u| u.min(local_profile::BATCH_DEFAULT));
        next.run.tune = None;
        return Retry::Again(Box::new(next));
    }
    if prev.draft.is_some() {
        return Retry::Again(Box::new(LaunchArgs {
            draft: None,
            ..prev.clone()
        }));
    }
    if prev.fit {
        return Retry::Again(Box::new(fallback_from_fit(prev)));
    }
    if prev.ctx > PARTIAL_CTX_CAP {
        return Retry::Again(Box::new(LaunchArgs {
            ctx: (prev.ctx / 2).max(4_096),
            kv: prev.kv.next_rung(),
            ..prev.clone()
        }));
    }
    if prev.ngl == 0 || oom.host {
        if prev.ctx > 4_096 || prev.kv != KvType::Q4 {
            return Retry::Again(Box::new(LaunchArgs {
                ctx: (prev.ctx / 2).max(4_096),
                kv: prev.kv.next_rung(),
                ..prev.clone()
            }));
        }
        return Retry::SmallerModel;
    }
    let blocks = prev.all_layers.saturating_sub(1);
    let whole_moe = prev.experts_mb.is_some() && prev.ngl >= prev.all_layers;
    // Experts of a layer that isn't on the GPU are in RAM already.
    let off_gpu = prev.all_layers.saturating_sub(prev.ngl);
    let in_ram = prev
        .n_cpu_moe
        .map(|n| n.max(off_gpu))
        .or(whole_moe.then_some(0));
    if let Some(n) = in_ram.filter(|n| *n < blocks) {
        return Retry::Again(Box::new(LaunchArgs {
            n_cpu_moe: Some((n + oom.expert_layers(prev.experts_mb, blocks)).min(blocks)),
            expert_part: None,
            placement: Placement::Split,
            ..prev.clone()
        }));
    }
    let ngl = (prev.ngl * 9 / 10).min(prev.ngl - 1);
    let placement = if ngl == 0 {
        Placement::Cpu
    } else if ngl < prev.all_layers {
        Placement::Split
    } else {
        Placement::Gpu
    };
    Retry::Again(Box::new(LaunchArgs {
        ngl,
        // The experts stay in RAM: back on the GPU they would take far more
        // than the layers just given up.
        n_cpu_moe: prev.n_cpu_moe.filter(|_| ngl > 0),
        expert_part: None,
        placement,
        ..prev.clone()
    }))
}

/// The next smaller catalog model to chat with (never an optional one).
pub fn next_smaller(id: &str) -> Option<&'static LocalModel> {
    let models = local_setup::local_models();
    let at = models.iter().position(|m| m.id == id)?;
    models[at + 1..].iter().find(|m| !m.optional && m.is_chat())
}

/// One launch that ran after backing off, kept per model + device + driver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tuned {
    pub ngl: u32,
    #[serde(default)]
    pub n_cpu_moe: Option<u32>,
    pub ctx: u32,
    pub kv: KvType,
    /// The GPU backend crashed the engine here, so it runs on the CPU.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cpu_only: bool,
    /// Clean starts at these caps since they were set or last grew.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub clean: u8,
    /// Logical prompt batch of the launch that recovered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<u32>,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Clean starts at a memory cap before it grows back a step.
pub const GROW_AFTER_CLEAN: u8 = 2;

/// The caps one step looser: a tenth more layers on the GPU (or a tenth
/// fewer layers' experts in RAM) and twice the context. `None` once nothing
/// is capped any more, and the record can go.
pub fn grow(t: &Tuned, all_layers: u32) -> Option<Tuned> {
    let step = (all_layers / 10).max(1);
    let blocks = all_layers.saturating_sub(1);
    let ctx_max = CTX_STEPS[0];
    let next = Tuned {
        ngl: (t.ngl + step).min(all_layers),
        n_cpu_moe: t
            .n_cpu_moe
            .and_then(|n| n.checked_sub((blocks / 10).max(1)))
            .filter(|n| *n > 0),
        ctx: t.ctx.saturating_mul(2).min(ctx_max),
        kv: t.kv,
        cpu_only: false,
        clean: 0,
        batch: t.batch,
    };
    let free = next.ngl >= all_layers && next.n_cpu_moe.is_none() && next.ctx >= ctx_max;
    (!free).then_some(next)
}

/// A start ran clean at `key`'s stored caps: after [`GROW_AFTER_CLEAN`] of
/// them the caps grow a step, so one bad night doesn't cap a model for good.
/// A CPU-only record (the GPU backend crashed) stays.
pub fn clean_start(dir: &Path, key: &str, all_layers: u32) -> Result<(), String> {
    let mut all = load_tuned(dir);
    let Some(t) = all.get_mut(key).filter(|t| !t.cpu_only) else {
        return Ok(());
    };
    t.clean = t.clean.saturating_add(1);
    if t.clean >= GROW_AFTER_CLEAN {
        match grow(t, all_layers) {
            Some(next) => *t = next,
            None => {
                all.remove(key);
            }
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(AUTOTUNE_FILE), json).map_err(|e| e.to_string())
}

pub const AUTOTUNE_FILE: &str = "autotune.json";

/// The GPUs a launch runs on (`cpu` without one), for per-device records.
pub fn device_label(p: &LocalProfile, backend: Backend) -> String {
    let plan = p.device_plan();
    if plan.gpus.is_empty() || backend == Backend::Cpu {
        "cpu".to_string()
    } else {
        plan.gpus
            .iter()
            .map(|g| g.name.as_str())
            .collect::<Vec<_>>()
            .join("+")
    }
}

pub fn tune_key(model: &Path, model_bytes: u64, p: &LocalProfile, backend: Backend) -> String {
    format!(
        "{}|b{}",
        legacy_tune_key(model, model_bytes, p, backend),
        p.base_batch(backend)
    )
}

/// The key before batches were part of it.
fn legacy_tune_key(model: &Path, model_bytes: u64, p: &LocalProfile, backend: Backend) -> String {
    let plan = p.device_plan();
    let device = device_label(p, backend);
    let driver = plan
        .gpus
        .first()
        .map(|g| g.driver.as_str())
        .filter(|d| !d.is_empty())
        .unwrap_or("-");
    let file = model
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!("{file}:{model_bytes}|{device}|{}|{driver}", backend.label())
}

/// Carry an earlier memory cap over to the key that includes the batch, so
/// an upgrade doesn't forget that this model ran out of memory.
fn migrate_tuned(dir: &Path, legacy: &str, key: &str) {
    let mut all = load_tuned(dir);
    if let Some(old) = all.remove(legacy) {
        all.entry(key.to_string()).or_insert(old);
        if let Ok(json) = serde_json::to_string_pretty(&all) {
            let _ = std::fs::write(dir.join(AUTOTUNE_FILE), json);
        }
    }
}

/// Rewrite a tuning key (or a performance key built on it) for the backend
/// that actually loaded the model. Returns `None` for keys of another shape.
pub(crate) fn key_for_backend(key: &str, backend: Backend) -> Option<String> {
    let (prefix, rest) = match key.strip_prefix(super::local_tune::LOADED_KEY_PREFIX) {
        Some(rest) => (super::local_tune::LOADED_KEY_PREFIX, rest),
        None => ("", key),
    };
    let parts: Vec<&str> = rest.splitn(5, '|').collect();
    if parts.len() < 4 {
        return None;
    }
    let known = [
        Backend::Cuda,
        Backend::Rocm,
        Backend::Metal,
        Backend::Vulkan,
        Backend::Sycl,
        Backend::Cpu,
    ];
    if !known.iter().any(|b| b.label() == parts[2]) {
        return None;
    }
    let device = if backend == Backend::Cpu {
        "cpu".to_string()
    } else if parts[1] == "cpu" {
        launch_profile().map_or_else(|| parts[1].to_string(), |p| device_label(&p, backend))
    } else {
        parts[1].to_string()
    };
    let mut out = format!(
        "{prefix}{}|{device}|{}|{}",
        parts[0],
        backend.label(),
        parts[3]
    );
    if let Some(mode) = parts.get(4) {
        out.push('|');
        let (batch, rest) = match mode.split_once('|') {
            Some((batch, rest)) => (batch, Some(rest)),
            None => (*mode, None),
        };
        let target = if batch == "b256" || batch == "b512" {
            if backend == Backend::Cpu {
                Some(local_profile::BATCH_DEFAULT)
            } else {
                launch_profile().map(|p| p.base_batch(backend))
            }
        } else {
            None
        };
        match target {
            Some(b) => out.push_str(&format!("b{b}")),
            None => out.push_str(batch),
        }
        if let Some(rest) = rest {
            out.push('|');
            out.push_str(rest);
        }
    }
    Some(out)
}

/// Whether a tuning key names `backend` on a GPU.
pub(crate) fn key_is_gpu_backend(key: &str, backend: Backend) -> bool {
    let rest = key
        .strip_prefix(super::local_tune::LOADED_KEY_PREFIX)
        .unwrap_or(key);
    let parts: Vec<&str> = rest.splitn(5, '|').collect();
    parts.len() >= 4 && backend != Backend::Cpu && parts[2] == backend.label()
}

pub fn load_tuned(dir: &Path) -> BTreeMap<String, Tuned> {
    let all: BTreeMap<String, Tuned> = std::fs::read_to_string(dir.join(AUTOTUNE_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    // Older builds saved a CPU fallback under the GPU key it started from.
    let mut out = BTreeMap::new();
    let mut moved = Vec::new();
    for (key, t) in all {
        let gpu = [
            Backend::Cuda,
            Backend::Rocm,
            Backend::Metal,
            Backend::Vulkan,
            Backend::Sycl,
        ]
        .into_iter()
        .any(|b| key_is_gpu_backend(&key, b));
        match key_for_backend(&key, Backend::Cpu).filter(|_| t.cpu_only && gpu) {
            Some(cpu) => moved.push((cpu, t)),
            None => {
                out.insert(key, t);
            }
        }
    }
    for (key, t) in moved {
        out.entry(key).or_insert(t);
    }
    out
}

/// The engine planned on `planned` but loaded the model on the CPU: move the
/// records saved under `planned` to the CPU. `whole_backend` is true when the
/// backend library itself didn't load, so every model ran on the CPU.
pub(crate) fn relabel_cpu_tuning(dir: &Path, key: &str, planned: Backend, whole_backend: bool) {
    if planned == Backend::Cpu {
        return;
    }
    let model = key.split('|').next().unwrap_or(key);
    let matches = |k: &str| {
        let rest = k
            .strip_prefix(super::local_tune::LOADED_KEY_PREFIX)
            .unwrap_or(k);
        key_is_gpu_backend(k, planned) && (whole_backend || rest.split('|').next() == Some(model))
    };
    let all = load_tuned(dir);
    let mut out = BTreeMap::new();
    let mut moved = Vec::new();
    for (k, mut t) in all {
        if matches(&k)
            && let Some(cpu) = key_for_backend(&k, Backend::Cpu)
        {
            t.cpu_only = true;
            t.ngl = 0;
            t.n_cpu_moe = None;
            moved.push((cpu, t));
        } else {
            out.insert(k, t);
        }
    }
    if !moved.is_empty() {
        for (k, t) in moved {
            out.entry(k).or_insert(t);
        }
        if let Ok(json) = serde_json::to_string_pretty(&out) {
            let _ = std::fs::write(dir.join(AUTOTUNE_FILE), json);
        }
    }
    super::local_tune::relabel_cpu(dir, &matches);
}

pub fn save_tuned(dir: &Path, key: &str, t: &Tuned) -> Result<(), String> {
    let mut all = load_tuned(dir);
    all.insert(key.to_string(), t.clone());
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(AUTOTUNE_FILE), json).map_err(|e| e.to_string())
}

/// A stored launch caps the fresh plan: never more layers or context than ran.
pub fn apply_tuned(mut args: LaunchArgs, t: &Tuned) -> LaunchArgs {
    if let Some(b) = t.batch {
        args.batch = args.batch.map(|a| a.min(b.max(1)));
        if let Some(a) = args.batch {
            args.run.ubatch = args.run.ubatch.map(|u| u.min(a));
        }
    }
    if t.cpu_only {
        return on_cpu(&LaunchArgs {
            ctx: args.ctx.min(t.ctx),
            ..args
        });
    }
    let ngl = args.ngl.min(t.ngl).min(args.all_layers);
    let ctx = args.ctx.min(t.ctx);
    // A prior OOM tune caps quality: never climb above what ran.
    let kv = args.kv.worse(t.kv);
    let n_cpu_moe = match (args.n_cpu_moe, t.n_cpu_moe) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (None, Some(b)) if args.ngl >= t.ngl => Some(b),
        (a, _) => a,
    };
    // The record says how many layers ran, not that a part more did.
    let expert_part = args.expert_part.filter(|_| t.n_cpu_moe.is_none());
    let has_cap = ngl < args.all_layers || n_cpu_moe.is_some();
    let fit = args.fit && !has_cap;
    let placement = if args.cpu_only || (!fit && ngl == 0) {
        Placement::Cpu
    } else if has_cap || (fit && args.placement == Placement::Split) {
        Placement::Split
    } else {
        Placement::Gpu
    };
    let fallback_offload = if fit { args.fallback_offload } else { None };
    if args.fit && !fit {
        args.run.fit_off = true;
    }
    LaunchArgs {
        fit,
        placement,
        ngl,
        ctx,
        kv,
        n_cpu_moe,
        expert_part,
        fallback_offload,
        ..args
    }
}

struct Live {
    profile: Option<LocalProfile>,
    tune_dir: Option<PathBuf>,
    state: GovState,
    overrides: Overrides,
    /// The cabin's live free-memory read, taken at every launch.
    free_probe: Option<Arc<dyn Fn() -> FreeNow + Send + Sync>>,
    /// The same read for each card, for a plan across several.
    card_probe: Option<CardProbe>,
    /// Free VRAM once the running model was resident (MB): what is left with
    /// our own model loaded, so only someone else's use counts as a drop.
    launch_free_vram_mb: Option<u64>,
    /// Free memory just before the running launch started.
    before_launch: FreeNow,
    /// What the running model itself takes (before launch minus resident),
    /// added back when planning what a fresh start would get.
    own: FreeNow,
}

/// Free memory right now, from the cabin's probe (`nvidia-smi`, the OS).
/// `None` where a reading isn't available; the hardware profile's value then stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FreeNow {
    /// Free VRAM across the discrete GPUs the plan uses.
    pub vram_free_mb: Option<u64>,
    pub ram_free_mb: Option<u64>,
}

/// The cabin's live free-memory read. Each launch (and relaunch after a
/// governor level change) plans against what is free *now*, so a game that
/// took GPU memory leaves the model with fewer layers on the GPU and a
/// shorter context instead of an out-of-memory start, and the next launch
/// after the game ends grows back.
pub fn set_free_probe(probe: Arc<dyn Fn() -> FreeNow + Send + Sync>) {
    if let Ok(mut l) = live().lock() {
        l.free_probe = Some(probe);
    }
}

/// Free VRAM (MB) of each of the given cards, `None` when one can't be read.
type CardProbe = Arc<dyn Fn(&[Gpu]) -> Option<Vec<u64>> + Send + Sync>;

/// The live read of each card on its own, for a plan across several. The sum
/// in [`FreeNow`] can't say which of them a game is using.
pub fn set_card_probe(probe: CardProbe) {
    if let Ok(mut l) = live().lock() {
        l.card_probe = Some(probe);
    }
}

/// The profile with its free memory replaced by a live reading. Free VRAM
/// goes to the plan's GPUs in proportion to their size.
pub fn with_free_now(p: LocalProfile, now: FreeNow) -> LocalProfile {
    with_free_cards(p, now, None)
}

/// [`with_free_now`], with what each card of the plan has free when known.
fn with_free_cards(mut p: LocalProfile, now: FreeNow, cards: Option<&[u64]>) -> LocalProfile {
    if let Some(vram) = now.vram_free_mb {
        let plan = p.device_plan().gpus;
        let shares = gpu_list::share_free(&plan, vram, cards);
        for g in p.gpus.iter_mut() {
            if let Some((_, share)) = plan
                .iter()
                .zip(&shares)
                .find(|(pg, _)| pg.name == g.name && pg.vram_mb == g.vram_mb)
            {
                g.free_vram_mb = Some(*share);
            }
        }
    }
    if let Some(ram) = now.ram_free_mb {
        p.free_ram_mb = Some(ram);
    }
    p
}

/// Free VRAM fell well under what the running launch was sized for (a game
/// loaded): the model should relaunch into what is left.
pub fn vram_dropped(launch_free_mb: u64, now_free_mb: u64) -> bool {
    now_free_mb.saturating_mul(100) < launch_free_mb.saturating_mul(VRAM_DROP_PCT)
}

/// A relaunch is worth it once free VRAM is under this share of the launch's.
pub const VRAM_DROP_PCT: u64 = 70;

/// The sidecar is up with the model loaded: free VRAM now is the baseline a
/// later drop is measured against (the model's own memory is already gone
/// from it, so loading it never reads as a game taking the GPU).
pub fn mark_resident() {
    let probe = live().lock().ok().and_then(|l| l.free_probe.clone());
    let now = probe.map(|f| f()).unwrap_or_default();
    if let Ok(mut l) = live().lock() {
        l.launch_free_vram_mb = now.vram_free_mb;
        l.own = taken(l.before_launch, now);
    }
}

/// A warm relaunch retired the old server: free VRAM now is the new
/// baseline (the old model's memory came back), the new model's own use stays.
pub fn refresh_resident() {
    let probe = live().lock().ok().and_then(|l| l.free_probe.clone());
    let now = probe.map(|f| f().vram_free_mb).unwrap_or_default();
    if let Ok(mut l) = live().lock() {
        l.launch_free_vram_mb = now;
    }
}

/// Memory a launch took: free before it minus free once it was resident.
pub fn taken(before: FreeNow, resident: FreeNow) -> FreeNow {
    let diff = |b: Option<u64>, r: Option<u64>| Some(b?.saturating_sub(r?));
    FreeNow {
        vram_free_mb: diff(before.vram_free_mb, resident.vram_free_mb),
        ram_free_mb: diff(before.ram_free_mb, resident.ram_free_mb),
    }
}

/// `now` with the running model's own memory added back: what a fresh start
/// of it would see.
pub fn with_own(now: FreeNow, own: FreeNow) -> FreeNow {
    let add = |n: Option<u64>, o: Option<u64>| n.map(|n| n + o.unwrap_or(0));
    FreeNow {
        vram_free_mb: add(now.vram_free_mb, own.vram_free_mb),
        ram_free_mb: add(now.ram_free_mb, own.ram_free_mb),
    }
}

/// Free memory now, from the probe (both `None` without one).
pub fn free_now() -> FreeNow {
    let probe = live().lock().ok().and_then(|l| l.free_probe.clone());
    probe.map(|f| f()).unwrap_or_default()
}

/// Tests: forget the probe and the baseline, so no later test plans against
/// a fake reading.
#[cfg(test)]
pub(crate) fn reset_free_probe() {
    if let Ok(mut l) = live().lock() {
        l.free_probe = None;
        l.card_probe = None;
        l.launch_free_vram_mb = None;
        l.before_launch = FreeNow::default();
        l.own = FreeNow::default();
    }
}

/// A launch is starting (or the model left): no baseline until the new
/// model is resident, so the last model's reading never judges this one.
pub fn clear_resident() {
    let probe = live().lock().ok().and_then(|l| l.free_probe.clone());
    let before = probe.map(|f| f()).unwrap_or_default();
    if let Ok(mut l) = live().lock() {
        l.launch_free_vram_mb = None;
        l.before_launch = before;
        l.own = FreeNow::default();
    }
}

/// Under Throttle: free VRAM now is well under what was free once the model
/// was resident, so the governor should restart the model into the smaller room.
pub fn vram_dropped_since_launch() -> bool {
    let (probe, launched) = {
        let Ok(l) = live().lock() else {
            return false;
        };
        (l.free_probe.clone(), l.launch_free_vram_mb)
    };
    match (probe, launched) {
        (Some(probe), Some(launched)) => probe()
            .vram_free_mb
            .is_some_and(|now| vram_dropped(launched, now)),
        _ => false,
    }
}

fn live() -> &'static Mutex<Live> {
    static L: OnceLock<Mutex<Live>> = OnceLock::new();
    L.get_or_init(|| {
        Mutex::new(Live {
            profile: None,
            tune_dir: None,
            state: GovState::Normal,
            overrides: Overrides::default(),
            free_probe: None,
            card_probe: None,
            launch_free_vram_mb: None,
            before_launch: FreeNow::default(),
            own: FreeNow::default(),
        })
    })
}

/// The cabin's hardware read, and where `autotune.json` lives.
pub fn set_profile(p: LocalProfile, tune_dir: PathBuf) {
    if let Ok(mut l) = live().lock() {
        l.profile = Some(p);
        l.tune_dir = Some(tune_dir);
    }
}

/// Tests: forget the hardware read.
#[cfg(test)]
pub(crate) fn forget_profile() {
    if let Ok(mut l) = live().lock() {
        l.profile = None;
        l.tune_dir = None;
    }
}

/// `gpus` as a launch of the engine `binary` uses them: without the
/// discrete cards that engine can't drive, and only the biggest one when the
/// user turned splitting off.
fn usable_gpus(gpus: Vec<Gpu>, binary: Option<&Path>, one_gpu: bool) -> Vec<Gpu> {
    if gpus.iter().filter(|g| g.discrete()).count() < 2 {
        return gpus;
    }
    let files = binary.map(engine_files).unwrap_or_default();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let gpus = gpu_list::for_engine(gpus, &local_profile::engine_backends(&files));
    if one_gpu {
        gpu_list::one_discrete(gpus)
    } else {
        gpus
    }
}

/// `gpus` as the installed engine and the saved settings use them. For the
/// model picker, which reads the hardware on its own.
pub fn launch_gpus(gpus: Vec<Gpu>) -> Vec<Gpu> {
    if gpus.iter().filter(|g| g.discrete()).count() < 2 {
        return gpus;
    }
    let one_gpu = live().lock().is_ok_and(|l| l.overrides.one_gpu);
    usable_gpus(gpus, installed_engine().as_deref(), one_gpu)
}

/// Whether the installed engine could split a model across two or more of
/// `gpus`, whatever the user chose.
pub fn can_split(gpus: Vec<Gpu>) -> bool {
    let usable = usable_gpus(gpus, installed_engine().as_deref(), false);
    gpu_list::plan_discrete(&usable).len() > 1
}

fn installed_engine() -> Option<PathBuf> {
    let dir = tune_dir()?;
    nyx_core::runtime_download::find_engine(dir.parent()?)
}

/// [`profile`] with the GPUs a launch uses ([`launch_gpus`]), for planning
/// and for the keys of records about launches. [`profile`] lists every GPU.
pub fn launch_profile() -> Option<LocalProfile> {
    let mut p = profile()?;
    p.gpus = launch_gpus(p.gpus);
    Some(p)
}

/// The GPUs a launch runs on now, in plan order.
pub(crate) fn launch_gpus_now() -> Vec<Gpu> {
    launch_profile().map_or_else(Vec::new, |p| p.device_plan().gpus)
}

/// The cabin's hardware read, once it has one.
pub fn profile() -> Option<LocalProfile> {
    live().lock().ok()?.profile.clone()
}

pub fn set_state(s: GovState) {
    if let Ok(mut l) = live().lock() {
        l.state = s;
    }
}

/// The hardware has been read, so [`profile`] has it.
pub(super) fn has_profile() -> bool {
    live().lock().is_ok_and(|l| l.profile.is_some())
}

/// The governor state launches plan in.
pub fn state() -> GovState {
    live().lock().map(|l| l.state).unwrap_or_default()
}

pub fn set_overrides(o: Overrides) {
    if let Ok(mut l) = live().lock() {
        l.overrides = o;
    }
}

/// Files next to `llama-server`, for [`local_profile::engine_backends`].
fn engine_files(binary: &Path) -> Vec<String> {
    binary
        .parent()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|it| {
            it.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// A model that can't run on this computer at all, as a start reports it.
pub const NO_FIT: &str = "this model is too big for this computer";

/// The least memory the model needs: its file and the shortest context at q4.
/// `Some((need_mb, have_mb))` when that is more than the GPU memory and RAM
/// the computer has in total (not just free right now), so no setting or
/// closing of other apps could make it run. A mixture-of-experts model, or
/// one with its embeddings kept on disk, can run past its memory, so it is
/// never counted here.
pub fn too_big_for_machine(p: &LocalProfile, meta: &GgufMeta, on_disk: bool) -> Option<(u64, u64)> {
    let weights_mb = if meta.is_moe() {
        let experts = expert_share_mb(meta);
        let active = (experts.saturating_mul(2) / u64::from(meta.expert_count.max(2))).max(1);
        meta.file_mb.saturating_sub(experts) + active
    } else if on_disk {
        meta.file_mb / 2
    } else {
        meta.file_mb
    };
    let need = weights_mb + kv_mb_for(meta, 4_096, KvType::Q4, 1) + overhead_mb(4_096);
    let plan = p.device_plan();
    let have = if plan.unified() {
        p.ram_mb.max(plan.vram_mb())
    } else {
        p.ram_mb + plan.vram_mb()
    };
    (need > have).then_some((need, have))
}

/// [`NO_FIT`] with the numbers, in GB.
pub fn no_fit_message((need_mb, have_mb): (u64, u64)) -> String {
    let gb = |mb: u64| (mb + 512) / 1_024;
    let have = gb(have_mb);
    let need = gb(need_mb).max(if need_mb > have_mb { have + 1 } else { 0 });
    format!(
        "{NO_FIT}: it needs about {need} GB and this computer has {have} GB of memory; pick a smaller model"
    )
}

/// A planned launch, its `autotune.json` key and folder.
pub type Planned = (LaunchArgs, String, PathBuf);

/// The planned launch for `model` once the cabin has read the hardware;
/// `Ok(None)` (the one-shot `local_perf` defaults) before that or when the
/// GGUF header can't be read. Also returns the `autotune.json` key and
/// folder. A model whose drafter doesn't fit beside it plans alone.
pub fn launch_for(binary: &Path, model: &Path) -> Result<Option<Planned>, String> {
    launch_with(binary, model, None)
}

/// [`launch_for`] planned against `free` instead of the probe's reading.
pub fn launch_with(
    binary: &Path,
    model: &Path,
    free: Option<FreeNow>,
) -> Result<Option<Planned>, String> {
    let Some(Planning {
        args,
        plan,
        key,
        dir,
        too_big,
        ..
    }) = planned(binary, model, free)
    else {
        return Ok(None);
    };
    if let Some(sizes) = too_big {
        return Err(no_fit_message(sizes));
    }
    local_spec::launched(&plan, &dir);
    Ok(Some((args, key, dir)))
}

/// The context window [`launch_for`] would give `model`, without starting it.
/// `None` before the hardware is read or when the header can't be;
/// `Some(None)` when the model can't fit this computer at all.
pub(super) fn planned_window(binary: &Path, model: &Path) -> Option<Option<u64>> {
    launch_ceiling(binary, model).map(|c| c.map(|c| c.ctx))
}

/// What a launch of one model gets, known before it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ceiling {
    /// The context the launch runs with.
    pub ctx: u64,
    pub placement: Placement,
    pub backend: Backend,
    /// Measured prompt tokens per second on this machine and backend.
    pub prefill_tok_s: Option<f64>,
}

/// The context [`launch_for`] gives `model` as a fresh start, with the
/// running model's own memory counted as free. `None` before the hardware
/// is read or when the header can't be; `Some(None)` when the model can't
/// fit this computer at all.
pub fn launch_ceiling(binary: &Path, model: &Path) -> Option<Option<Ceiling>> {
    let p = planned(binary, model, Some(replan_free()))?;
    Some(
        p.too_big
            .is_none()
            .then(|| ceiling_of(&p.dir, model, &p.args)),
    )
}

/// [`launch_ceiling`] for a launch with the model's vision projector.
pub fn vision_ceiling(binary: &Path, model: &Path) -> Option<Ceiling> {
    let projector = projector_args(binary, model).ok()?;
    let p = planned_as(binary, model, Some(replan_free()), false, Some(&projector))?;
    (p.too_big.is_none() && p.projector_fits).then(|| ceiling_of(&p.dir, model, &p.args))
}

/// The [`Ceiling`] of `model` launched as `l`.
pub(super) fn ceiling_of(dir: &Path, model: &Path, l: &LaunchArgs) -> Ceiling {
    let backend = if l.cpu_only { Backend::Cpu } else { l.backend };
    Ceiling {
        ctx: u64::from(l.ctx),
        placement: l.placement,
        backend,
        prefill_tok_s: measured_prefill(dir, model, backend),
    }
}

/// Prompt tokens per second the first-load bench measured for `model` on
/// this machine under `backend`: the installed engine build's, else the
/// newest. `dir` is the tune folder.
fn measured_prefill(dir: &Path, model: &Path, backend: Backend) -> Option<f64> {
    use nyx_core::local_picker::BenchCache;
    let config = dir.parent()?;
    let cache = BenchCache::load(config);
    if cache.is_empty() {
        return None;
    }
    let p = launch_profile()?;
    let gpu = p.gpus.iter().max_by_key(|g| g.vram_mb);
    let want = super::local_bench::machine_key_for_backend(
        gpu.map_or("cpu", |g| g.name.as_str()),
        p.gpus.iter().map(|g| g.vram_mb).sum(),
        p.ram_mb,
        p.disk_kind,
        Some(backend),
    );
    let id = catalog_model_for(model).map_or_else(
        || {
            model
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
        },
        |m| m.id.to_string(),
    );
    let build = nyx_core::runtime_download::installed_build(config);
    cache
        .entries()
        .filter_map(|(stored, e)| {
            let machine = e.machine.as_deref()?;
            let (_, hw) = machine.strip_prefix("exact-engine-v1:")?.split_once('|')?;
            let speed = e.prefill_tok_s.filter(|s| s.is_finite() && *s >= 1.0)?;
            (hw == want && stored == BenchCache::scoped_key(machine, &id, e.engine_build))
                .then_some((
                    (build.is_some() && e.engine_build == build, e.engine_build),
                    speed,
                ))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, speed)| speed)
}

/// Where a vision launch that didn't fit was sized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pool {
    Vram,
    Ram,
}

/// A vision launch that didn't fit, for the hold that keeps the planner from
/// reloading into the same refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PairRefusal {
    /// VRAM when the launch planned the model on a GPU, else RAM.
    pub pool: Pool,
    /// What that pool had free at the refusal (the launch's own live read,
    /// taken after the previous server stopped); `None` without a reading.
    pub free_mb: Option<u64>,
    /// The governor state the launch planned in.
    pub state: GovState,
    /// The launch planned the model on a GPU (an iGPU too).
    pub on_gpu: bool,
}

/// Why [`vision_fit`] refused a vision launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisionRefusal {
    /// No matching projector to load.
    Projector(ProjectorRefusal),
    /// The model and its projector don't fit together.
    Room(PairRefusal),
}

/// The refusal of a vision launch planned as `a` on `p` (its free memory already
/// `now`) in `state`.
fn refusal_of(p: &LocalProfile, a: &LaunchArgs, state: GovState, now: FreeNow) -> PairRefusal {
    let on_gpu = budgets(p, a.backend, state).0 > 0;
    // A GPU launch with no VRAM reading was sized from a fixed figure that
    // more free RAM doesn't change: no baseline, so it holds until unload.
    let (pool, free_mb) = if on_gpu {
        (Pool::Vram, now.vram_free_mb)
    } else {
        (Pool::Ram, now.ram_free_mb)
    };
    PairRefusal {
        pool,
        free_mb,
        state,
        on_gpu,
    }
}

/// The draft half of [`launch_for`], for the speed test.
pub fn draft_plan(binary: &Path, model: &Path) -> Option<local_spec::Plan> {
    draft_plan_with(binary, model, None)
}

/// [`draft_plan`] planned against `free` instead of the probe's reading.
pub fn draft_plan_with(
    binary: &Path,
    model: &Path,
    free: Option<FreeNow>,
) -> Option<local_spec::Plan> {
    planned(binary, model, free).map(|p| p.plan)
}

/// What a fresh start of the running model would see free now: the probe's
/// reading with the model's own memory added back.
pub fn replan_free() -> FreeNow {
    with_own(free_now(), own_use())
}

/// What the running model itself takes, as measured once it was resident.
pub fn own_use() -> FreeNow {
    live().lock().map(|l| l.own).unwrap_or_default()
}

/// [`launch_for`] as a fresh start of the running model would plan it (see
/// [`replan_free`]), leaving the drafter's record alone. `None` before the
/// profile is read or when the header can't be.
pub fn replan_for(binary: &Path, model: &Path) -> Option<Planned> {
    planned(binary, model, Some(replan_free())).map(|p| (p.args, p.key, p.dir))
}

/// The second server of a warm relaunch, planned as `next`, fits beside the
/// running one in what is free now. Never with a drafter or a vision
/// projector (their memory isn't counted) or when the header or a reading is
/// missing.
pub fn warm_fits(model: &Path, next: &LaunchArgs) -> bool {
    if next.draft.is_some() || next.projector.is_some() {
        return false;
    }
    let Ok(meta) = gguf::read_meta(model) else {
        return false;
    };
    fits_beside(free_now(), launch_need_mb(&meta, next))
}

/// Where `autotune.json` and the draft verdicts live, once the profile is read.
pub fn tune_dir() -> Option<PathBuf> {
    live().lock().ok()?.tune_dir.clone()
}

/// One planned launch: its args and draft plan, its `autotune.json` key and
/// folder.
struct Planning {
    args: LaunchArgs,
    plan: local_spec::Plan,
    key: String,
    dir: PathBuf,
    /// Planned with a vision projector: whether the model, its drafter and
    /// the projector all fit. `true` without one.
    projector_fits: bool,
    /// Where a vision launch that doesn't fit was sized, for the hold that
    /// keeps a picture turn from tearing down the running model for it again.
    projector_refusal: Option<PairRefusal>,
    /// The model can't fit this computer's total memory: (needed, installed) MB.
    too_big: Option<(u64, u64)>,
}

fn planned(binary: &Path, model: &Path, free: Option<FreeNow>) -> Option<Planning> {
    planned_as(binary, model, free, false, None)
}

/// The hardware or the model's header couldn't be read, so a vision launch
/// has no plan; the caller loads the model without its projector.
pub const VISION_UNPLANNED: &str = "the model couldn't be planned with its vision projector";
/// A vision launch that doesn't fit: the walk tries a smaller model.
pub const PROJECTOR_NO_ROOM: &str =
    "there isn't room for the model and its vision projector together";

/// The vision projector a launch of `model` loads: the catalog's paired file
/// beside the model ([`super::local_vision::projector_for`]), when this
/// engine lists `--mmproj` and has never refused it with this model
/// ([`super::local_vision::refused`]).
pub fn projector_args(binary: &Path, model: &Path) -> Result<ProjectorArgs, ProjectorRefusal> {
    let file = super::local_vision::projector_for(model)?;
    let options = super::local_flags::engine_options(binary);
    if !options.contains("--mmproj") {
        return Err(ProjectorRefusal::EngineTooOld);
    }
    if super::local_vision::refused(binary, model) {
        return Err(ProjectorRefusal::EngineRefused);
    }
    let bytes = std::fs::metadata(&file).map_or(0, |m| m.len());
    Ok(ProjectorArgs {
        file,
        mb: projector_mb(bytes),
        off_gpu_flag: options.contains("--no-mmproj-offload"),
    })
}

/// [`launch_with`] with `model`'s vision projector beside it and its
/// drafter when it fits. A model that doesn't fit with the projector is
/// refused ([`PROJECTOR_NO_ROOM`]): the walk tries a smaller model. So is a
/// projector that isn't the pinned one ([`ProjectorRefusal`]).
pub fn vision_launch_with(
    binary: &Path,
    model: &Path,
    free: Option<FreeNow>,
) -> Result<Option<Planned>, String> {
    let projector = projector_args(binary, model).map_err(|e| e.to_string())?;
    let Some(p) = planned_as(binary, model, free, false, Some(&projector)) else {
        return Ok(None);
    };
    if let Some(sizes) = p.too_big {
        return Err(no_fit_message(sizes));
    }
    if !p.projector_fits {
        return Err(PROJECTOR_NO_ROOM.into());
    }
    super::local_vision::verify_projector(model).map_err(|e| e.to_string())?;
    local_spec::launched(&p.plan, &p.dir);
    Ok(Some((p.args, p.key, p.dir)))
}

/// Whether a vision launch of `model` fits as a fresh start would see
/// memory (`free`), planned as [`vision_launch_with`] would but launching
/// nothing. `Ok` also before the hardware read (the start decides then);
/// `Err` says where it was sized, or why there is no projector to load.
pub fn vision_fit(binary: &Path, model: &Path, free: Option<FreeNow>) -> Result<(), VisionRefusal> {
    let projector = projector_args(binary, model).map_err(VisionRefusal::Projector)?;
    let room =
        planned_as(binary, model, free, false, Some(&projector)).and_then(|p| p.projector_refusal);
    if let Some(room) = room {
        return Err(VisionRefusal::Room(room));
    }
    super::local_vision::verify_projector(model)
        .map(|_| ())
        .map_err(VisionRefusal::Projector)
}

/// [`replan_for`] keeping the running launch's vision projector, so a
/// governor restart with the same plan keeps it loaded. `None` when it no
/// longer fits.
pub fn replan_vision_for(binary: &Path, model: &Path) -> Option<Planned> {
    let projector = projector_args(binary, model).ok()?;
    planned_as(binary, model, Some(replan_free()), false, Some(&projector))
        .filter(|p| p.projector_fits)
        .map(|p| (p.args, p.key, p.dir))
}

/// The ids of the models in `on_disk` that can load a vision projector on
/// this engine ([`projector_args`]), for the swap planner.
pub fn vision_view(binary: &Path, on_disk: &[(&'static LocalModel, PathBuf)]) -> Vec<&'static str> {
    on_disk
        .iter()
        .filter(|(_, path)| projector_args(binary, path).is_ok())
        .map(|(m, _)| m.id)
        .collect()
}

/// The GPU backends `binary` carries that run on `p`.
pub(super) fn usable_backends(p: &LocalProfile, binary: &Path) -> Vec<Backend> {
    let files = engine_files(binary);
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let available = local_profile::engine_backends(&files);
    let first = backend_for(p, binary);
    // Only Vulkan can be pinned beside the engine's own pick.
    let mut out: Vec<Backend> = [first, Backend::Vulkan]
        .into_iter()
        .filter(|b| {
            *b != Backend::Cpu
                && available.contains(b)
                && local_profile::choose_backend(p, &[*b], &|_| true) == *b
        })
        .collect();
    out.dedup();
    out
}

/// [`backend_for`] for the profiler's view.
pub(super) fn planned_backend(p: &LocalProfile, binary: &Path) -> Backend {
    backend_for(p, binary)
}

/// The presets the profiler may try on `model` now.
pub(super) fn profiler_candidates(
    binary: &Path,
    model: &Path,
    (base, key, dir): &Planned,
    calibration: Option<&super::local_profiler::Calibration>,
) -> Option<Vec<super::local_profiler::Preset>> {
    let (p, state, overrides, card_probe) = {
        let l = live().lock().ok()?;
        (
            l.profile.clone()?,
            l.state,
            l.overrides.clone(),
            l.card_probe.clone(),
        )
    };
    let p = LocalProfile {
        gpus: usable_gpus(p.gpus, Some(binary), overrides.one_gpu),
        ..p
    };
    let plan = p.device_plan().gpus;
    let cards = card_probe
        .filter(|_| plan.len() > 1)
        .and_then(|read| read(&plan));
    let p = with_free_cards(p, free_now(), cards.as_deref());
    #[cfg(windows)]
    let p = crate::device::windows_vram::limit_profile(p);
    let meta = gguf::read_meta(model).ok()?;
    let options = super::local_flags::engine_options(binary);
    let env = super::local_profiler::Envelope {
        options: &options,
        profile: &p,
        overrides: &overrides,
        capped: load_tuned(dir).contains_key(key),
        spare_mb: super::local_profiler::spare_mb(&p, &meta, base, state, 0),
    };
    Some(super::local_profiler::candidates(base, &env, calibration))
}

/// The backend a launch of `binary` uses on `p`.
fn backend_for(p: &LocalProfile, binary: &Path) -> Backend {
    let files = engine_files(binary);
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let available = local_profile::engine_backends(&files);
    let dir = tune_dir();
    let build = dir
        .as_deref()
        .and_then(Path::parent)
        .and_then(nyx_core::runtime_download::installed_build);
    let now = nyx_core::now_ms();
    // A backend that crashed or tested far slower than the CPU is skipped
    // (see `local_backend`), so the next one the engine carries is chosen.
    local_profile::choose_backend(p, &available, &|b| {
        dir.as_deref().is_none_or(|d| {
            !super::local_backend::failed(d, &super::local_backend::key(p, build, b), now)
        })
    })
}

/// The backend and placement of the start that is running now, and whether
/// it is a dense split ([`dense_split`]).
static LAST_START: Mutex<Option<(Backend, Placement, bool)>> = Mutex::new(None);

/// Record the launch that just came up, for [`note_slow_gpu`] and
/// [`note_slow_split`].
pub fn note_started(l: &LaunchArgs) {
    note_grown(l);
    if let Ok(mut last) = LAST_START.lock() {
        *last = Some((l.backend, l.placement, dense_split(l)));
    }
}

static GROWN_CTX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn note_grown(l: &LaunchArgs) {
    let ctx = if l.run.grown { l.ctx } else { 0 };
    GROWN_CTX.store(ctx, std::sync::atomic::Ordering::Relaxed);
}

/// The context measured prefill grew the running launch to; 0 when it runs
/// within the usual caps.
pub fn grown_ctx_now() -> u64 {
    u64::from(GROWN_CTX.load(std::sync::atomic::Ordering::Relaxed))
}

/// The tuning tag under the backend that loaded. Never score an arm whose
/// flags no longer match after planning/recovery.
pub(crate) fn observed_tune_tag(
    l: &LaunchArgs,
    backend: Backend,
    routed: bool,
) -> Option<super::local_tune::Tag> {
    let tag = l.run.tune.as_deref()?;
    let expected = if l.cpu_only || (!l.fit && l.ngl == 0) {
        Backend::Cpu
    } else {
        l.backend
    };
    if !(tag.routed == routed
        && tag.arm.slots == l.run.seqs()
        && tag.arm.draft == l.draft.is_some()
        && tag.arm.ubatch == l.run.ubatch.unwrap_or(super::local_tune::UBATCH_DEFAULT))
    {
        return None;
    }
    let mut tag = tag.clone();
    if backend != expected {
        tag.key = key_for_backend(&tag.key, backend)?;
    }
    Some(tag)
}

pub(crate) fn note_started_loaded(l: &LaunchArgs, backend: Backend) {
    note_grown(l);
    let placement = if backend == Backend::Cpu {
        Placement::Cpu
    } else if l.backend == backend {
        l.placement
    } else {
        Placement::Split // actual layer distribution is unknown
    };
    let dense = l.backend == backend && backend != Backend::Cpu && dense_split(l);
    if let Ok(mut last) = LAST_START.lock() {
        *last = Some((backend, placement, dense));
    }
}

/// A dense model with some layers on the CPU: every token waits on the CPU
/// part. A mixture of experts with its experts in RAM isn't one.
pub fn dense_split(l: &LaunchArgs) -> bool {
    l.placement == Placement::Split && l.experts_mb.is_none() && l.n_cpu_moe.is_none()
}

/// After the first-load bench: a dense split that decoded under
/// [`super::local_live::SLOW_TOK_S`], for the health log. Nothing is swapped:
/// a pinned model stays where it is.
pub fn note_slow_split(model: &Path, decode_tok_s: f64) -> Option<String> {
    let (_, _, dense) = (*LAST_START.lock().ok()?)?;
    slow_split_reason(dense, model, decode_tok_s)
}

fn slow_split_reason(dense: bool, model: &Path, decode_tok_s: f64) -> Option<String> {
    if !dense || decode_tok_s >= super::local_live::SLOW_TOK_S {
        return None;
    }
    let name = model.file_name()?.to_string_lossy();
    Some(format!(
        "{name} is split between the GPU and the CPU and decoded {decode_tok_s:.1} tok/s"
    ))
}

/// After the first-load bench: when the model ran wholly on a GPU backend and
/// decoded under half of what the catalog says the CPU does, remember that
/// backend as failed so the next start plans on the next one, then the CPU.
/// Returns the reason it recorded.
pub fn note_slow_gpu(model: &Path, decode_tok_s: f64) -> Option<String> {
    let (backend, placement, _) = (*LAST_START.lock().ok()?)?;
    if placement != Placement::Gpu {
        return None;
    }
    let cpu_est = catalog_model_for(model)?.tok_s.cpu;
    let why = super::local_backend::too_slow_for_a_gpu(backend, decode_tok_s, cpu_est)?;
    let p = launch_profile()?;
    note_backend_failed(&p, backend, &why);
    Some(why)
}

/// The Vulkan device to select when another GPU backend failed, so the
/// engine doesn't pick the failed backend again.
pub(crate) fn vulkan_device(binary: &Path) -> String {
    let devices = super::local_flags::list_devices_text(binary);
    let gpus = profile().map(|p| p.gpus).unwrap_or_default();
    if let Some(d) = super::local_flags::vulkan_dgpu_device(&gpus, &devices) {
        return d;
    }
    let parsed = super::local_flags::parse_vulkan_devices(&devices);
    let hardware: Vec<_> = parsed
        .iter()
        .filter(|(_, desc)| {
            let d = desc.to_ascii_lowercase();
            !(d.contains("llvmpipe") || d.contains("lavapipe") || d.contains("swiftshader"))
        })
        .collect();
    hardware
        .iter()
        .find(|(_, desc)| gpus.iter().any(|g| !g.integrated && desc.contains(&g.name)))
        .or_else(|| hardware.first())
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| "Vulkan0".to_string())
}

/// Whether `binary` carries a Vulkan backend that hasn't failed recently.
pub(crate) fn vulkan_available(binary: &Path) -> bool {
    let files = engine_files(binary);
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    if !local_profile::engine_backends(&files).contains(&Backend::Vulkan) {
        return false;
    }
    match (launch_profile(), tune_dir()) {
        (Some(p), Some(dir)) => {
            let build = dir
                .parent()
                .and_then(nyx_core::runtime_download::installed_build);
            !super::local_backend::failed(
                &dir,
                &super::local_backend::key(&p, build, Backend::Vulkan),
                nyx_core::now_ms(),
            )
        }
        _ => true,
    }
}

/// `prev` on Vulkan, pinned to a Vulkan device.
pub(crate) fn on_vulkan(prev: &LaunchArgs, binary: &Path) -> LaunchArgs {
    let mut next = prev.clone();
    next.backend = Backend::Vulkan;
    next.rocm_table = false;
    next.tensor_split = None;
    next.device = Some(vulkan_device(binary));
    next.run.tune = None;
    next
}

/// Remember that `backend` failed on this machine and engine, so the next
/// launch plans on the next backend. `Cpu` has no verdict. Best effort.
pub fn note_backend_failed(p: &LocalProfile, backend: Backend, why: &str) {
    if backend == Backend::Cpu {
        return;
    }
    if let Some((dir, key)) = backend_key(p, backend) {
        let _ = super::local_backend::mark_failed(&dir, &key, why, nyx_core::now_ms());
    }
}

/// Where `backend`'s verdict on this machine is kept, and its key.
fn backend_key(p: &LocalProfile, backend: Backend) -> Option<(PathBuf, String)> {
    let dir = tune_dir()?;
    let build = dir
        .parent()
        .and_then(nyx_core::runtime_download::installed_build);
    let key = super::local_backend::key(p, build, backend);
    Some((dir, key))
}

/// `backend` failed on this machine lately, so launches skip it.
pub(super) fn backend_failed(p: &LocalProfile, backend: Backend) -> bool {
    backend_key(p, backend)
        .is_some_and(|(dir, key)| super::local_backend::failed(&dir, &key, nyx_core::now_ms()))
}

/// Let `backend` be tried again before its failure expires.
pub(super) fn forget_backend_failed(p: &LocalProfile, backend: Backend) {
    if let Some((dir, key)) = backend_key(p, backend) {
        super::local_backend::forget(&dir, &key);
    }
}

/// [`draft_plan`] for `model` in the gaming setup, whether a game runs or not.
pub fn gaming_draft_plan(binary: &Path, model: &Path) -> Option<local_spec::Plan> {
    planned_as(binary, model, None, true, None).map(|p| p.plan)
}

/// [`planned`]; `gaming` plans the gaming setup even with no game running,
/// and `projector` plans the vision projector beside the model.
fn planned_as(
    binary: &Path,
    model: &Path,
    free: Option<FreeNow>,
    gaming: bool,
    projector: Option<&ProjectorArgs>,
) -> Option<Planning> {
    let (p, dir, state, o, probe, card_probe) = {
        let l = live().lock().ok()?;
        (
            l.profile.clone()?,
            l.tune_dir.clone()?,
            l.state,
            l.overrides.clone(),
            l.free_probe.clone(),
            l.card_probe.clone(),
        )
    };
    let p = LocalProfile {
        gpus: usable_gpus(p.gpus, Some(binary), o.one_gpu),
        ..p
    };
    // Plan against the memory free right now, not the probe's at setup.
    let now = free.unwrap_or_else(|| probe.as_ref().map(|f| f()).unwrap_or_default());
    let plan = p.device_plan().gpus;
    let cards = card_probe
        .filter(|_| plan.len() > 1)
        .and_then(|read| read(&plan));
    let p = with_free_cards(p, now, cards.as_deref());
    #[cfg(windows)]
    let p = crate::device::windows_vram::limit_profile(p);
    let mut meta = gguf::read_meta(model).ok()?;
    let backend =
        super::local_profiler::forced_backend().unwrap_or_else(|| backend_for(&p, binary));
    let bytes = gguf::model_bytes(model);
    let key = tune_key(model, bytes, &p, backend);
    migrate_tuned(&dir, &legacy_tune_key(model, bytes, &p, backend), &key);
    if backend != Backend::Cpu {
        // Earlier CPU fallbacks saved under a GPU key now load as CPU records.
        migrate_tuned(
            &dir,
            &legacy_tune_key(model, bytes, &p, Backend::Cpu),
            &tune_key(model, bytes, &p, Backend::Cpu),
        );
    }
    let flags = local_spec::help_flags(binary);
    let projector_mb = projector.map_or(0, |v| v.mb);
    let coding = is_coding_model(model);
    let family = super::local_flags::family_profile(model);
    let catalog = catalog_model_for(model);
    if let Some(cat) = catalog {
        let disk_shard_mb = cat
            .shards
            .iter()
            .filter(|s| s.place == local_setup::ShardPlace::Disk)
            .map(|s| s.bytes)
            .sum::<u64>()
            / (1_024 * 1_024);
        if disk_shard_mb > 0 && meta.file_mb > disk_shard_mb {
            meta.file_mb -= disk_shard_mb;
        }
    }
    let ple = catalog.and_then(|m| m.disk_shard()).map(|s| {
        model
            .parent()
            .map_or_else(|| PathBuf::from(s.file), |d| d.join(s.file))
    });
    let in_game =
        gaming || gaming_test() || super::local_scale::gaming_reason(super::local_gov::reason());
    let prefill = (!in_game)
        .then(|| measured_prefill(&dir, model, backend))
        .flatten()
        .map(|s| s as u32);
    let launch = |args: &LaunchArgs, device: &str, pairing: local_spec::Pairing| {
        local_spec::plan_with(
            &local_spec::Launch {
                flags: &flags,
                model,
                meta: &meta,
                profile: &p,
                state,
                args,
                tune_dir: &dir,
                device,
            },
            pairing,
        )
    };
    // The launch's args and draft plan. A paired model is sized with room
    // for its drafter, and for the vision projector when it loads one;
    // `alone` sizes and plans the model without its drafter, saying why.
    let size = |alone: Option<&local_spec::Plan>| {
        let pairing_on = |device: &str| match alone {
            Some(off) => local_spec::Pairing::Unpaired(off.clone()),
            None => local_spec::pairing(&flags, model, &meta, &dir, device),
        };
        // The verdict is kept under the launch's own tune key.
        let pairing = pairing_on(&key);
        let beside = Beside {
            drafter: pairing.reserve(),
            mtp: pairing.is_mtp(),
            projector_mb,
            coding,
            catalog,
            ple: ple.clone(),
            tier_ctx: super::hardware_profiler::ctx_ceiling(),
            prefill,
            long_output: !in_game
                && family
                    .as_deref()
                    .is_some_and(super::local_flags::long_output),
        };
        let args = autoconfig_beside(&p, &meta, backend, state, &o, beside);
        let mut args = match load_tuned(&dir).get(&key) {
            // A pair never splits, so a layer cap from an older back-off
            // would keep its drafter off on every launch: only its context
            // and KV caps count.
            Some(t) if pairing.reserve().is_some() => apply_tuned(
                args,
                &Tuned {
                    ngl: u32::MAX,
                    n_cpu_moe: None,
                    ..t.clone()
                },
            ),
            Some(t) => apply_tuned(args, t),
            None => args,
        };
        if pairing.is_mtp() && args.ngl > 0 && !args.cpu_only {
            if args.fit {
                args = fallback_from_fit(&args);
            }
            // Auto-fit may spend the headroom that was reserved for the MTP
            // cache and drafter. Lock the already-sized target placement.
            args.run.fit_off = true;
        }
        if args.backend == Backend::Vulkan && !args.cpu_only {
            let devices = super::local_flags::list_devices_text(binary);
            // A split launch gets all its cards from the engine's list when
            // it starts (`local_flags::pin_launch`).
            args.device = args
                .tensor_split
                .is_none()
                .then(|| super::local_flags::vulkan_dgpu_device(&p.gpus, &devices))
                .flatten();
            let files = engine_files(binary);
            let files: Vec<&str> = files.iter().map(String::as_str).collect();
            let other_gpu = local_profile::engine_backends(&files)
                .into_iter()
                .any(|b| !matches!(b, Backend::Cpu | Backend::Vulkan));
            if args.device.is_none() && args.tensor_split.is_none() && other_gpu {
                args.device = Some(vulkan_device(binary));
            }
        }
        // The drafter's room check counts the projector too.
        args.projector = projector.cloned().map(Box::new);
        let mut plan = launch(&args, &key, pairing);
        args.draft = plan.draft.clone().map(Box::new);
        // Gaming mode: a game holds the GPU, so the model runs on the CPU
        // with half the threads and the game keeps its frame rate. Its
        // drafter joins on the CPU too, with its own speed test there.
        if in_game {
            let pairing = pairing_on(local_spec::GAMING_DEVICE);
            // The pair moves to RAM: size the context for the RAM budget
            // with the drafter in it, so the context shrinks before the tier
            // does.
            if let Some(d) = pairing.reserve() {
                // Keep a quantized rung when gaming re-sizes for RAM.
                let pin_kv = match args.kv {
                    KvType::Q4 => Some(KvType::Q4),
                    KvType::Q8kQ4v => Some(KvType::Q8kQ4v),
                    KvType::Q8 => None,
                };
                let capped = Overrides {
                    ctx: Some(args.ctx),
                    kv: o.kv.or(pin_kv),
                    ..o.clone()
                };
                let beside = Beside {
                    drafter: Some(d),
                    mtp: pairing.is_mtp(),
                    projector_mb,
                    coding,
                    catalog,
                    ple: ple.clone(),
                    tier_ctx: super::hardware_profiler::ctx_ceiling(),
                    prefill: None,
                    long_output: false,
                };
                let ram = autoconfig_beside(&p, &meta, Backend::Cpu, state, &capped, beside);
                args.ctx = ram.ctx;
                args.kv = ram.kv;
            }
            args = gaming_launch_in(&args, state, o.threads);
            plan = launch(&args, local_spec::GAMING_DEVICE, pairing);
            args.draft = plan.draft.clone().map(Box::new);
        }
        (args, plan)
    };
    let (mut args, mut plan) = size(None);
    // A drafter that doesn't fit beside the model stays off: the model is
    // sized and starts alone, and Settings says why.
    use nyx_core::local_draft::Decision;
    if plan.decision == Decision::Off(local_spec::DRAFT_NO_ROOM) {
        let on_gpu = budgets(&p, args.backend, state).0 > 0;
        let why = if on_gpu && o.ngl.is_some_and(|n| n < args.all_layers) {
            local_spec::DRAFT_OVERRIDE
        } else {
            local_spec::DRAFT_NO_ROOM
        };
        let off = local_spec::Plan {
            decision: Decision::Off(why),
            draft: None,
            ..plan
        };
        (args, plan) = size(Some(&off));
    } else if matches!(plan.decision, Decision::NeedsTest | Decision::Held(_)) {
        // Until the speed test measures the pair, the model has the room to
        // itself.
        (args, plan) = size(Some(&plan));
    } else if plan.decision == Decision::On
        && meta.is_moe()
        && args.placement == Placement::Split
        && !local_spec::forced()
    {
        // The drafter pushed experts into RAM, which can cost more than its
        // guesses save.
        let off = local_spec::Plan {
            decision: Decision::Off(local_spec::DRAFT_COSTS_EXPERTS),
            draft: None,
            ..plan.clone()
        };
        let alone = size(Some(&off));
        let point = |a: &LaunchArgs, gain: f64| local_moe::Point {
            ctx: a.ctx,
            kv: a.kv,
            draft: a.draft.is_some(),
            cost: launch_cost(&meta, a, local_moe::ram_cost(&p)) / gain,
        };
        let gain = plan
            .key
            .as_deref()
            .and_then(|k| local_spec::measured_gain(&dir, k))
            .unwrap_or(1.0);
        if !local_moe::draft_pays(point(&args, gain), point(&alone.0, 1.0)) {
            (args, plan) = alone;
        }
    }
    let options = super::local_flags::engine_options(binary);
    if !options.contains("-ot") {
        args.expert_part = None;
    }
    // A tuned or gaming launch may have cut the context or left the GPU:
    // never more slots than memory was planned for, nor than now fit.
    let on_cpu = args.cpu_only || (!args.fit && args.ngl == 0);
    let n = args
        .run
        .seqs()
        .min(super::local_flags::slot_count(state, args.ctx, on_cpu));
    let slots = super::local_flags::slots(&options, n, 0);
    let shared = state == GovState::Throttle;
    // Kept up under Throttle, it shares the machine: no spinning threads,
    // low priority, and short GPU submissions so other apps' frames wait less.
    let mtp_fit_off = args.run.fit_off;
    let grown = args.run.grown;
    args.run = if state == GovState::Throttle {
        let on_gpu = !args.cpu_only && (args.fit || args.ngl > 0);
        super::local_flags::shared(&options, args.backend, on_gpu)
    } else {
        Default::default()
    };
    args.run.slots = slots;
    args.run.grown = grown;
    args.run.numa = local_load::numa(o.numa, nyx_core::local_sysmem::numa_nodes(), &options);
    // The engine defaults to fit on, even for unset arguments in an explicit
    // launch. Do not let it undo the Windows dedicated-budget plan.
    args.run.fit_off = (mtp_fit_off || (p.os == "windows" && p.gpus.iter().any(|g| g.discrete())))
        && options.contains("--fit");
    if !options.contains("--batch-size") {
        args.batch = None;
    }
    let capped = load_tuned(&dir).contains_key(&key);
    let (gpu_used, _) = launch_need_mb(&meta, &args);
    let projector_used = args.projector.as_ref().map_or(0, |v| v.mb);
    let draft_used = args.draft.as_ref().map_or(0, |d| {
        d.model
            .as_deref()
            .map_or(0, |m| gguf::model_bytes(m).div_ceil(1024 * 1024))
    });
    let large = state == GovState::RampUp
        && !capped
        && args.whole_on_gpu()
        && args
            .batch
            .is_some_and(|b| b >= local_profile::BATCH_DEFAULT)
        && options.contains("--ubatch-size")
        && p.large_batch_fits(args.backend, gpu_used + projector_used + draft_used);
    let profiled = (!shared && !in_game)
        .then(|| {
            let env = super::local_profiler::Envelope {
                options: &options,
                profile: &p,
                overrides: &o,
                capped,
                spare_mb: super::local_profiler::spare_mb(
                    &p,
                    &meta,
                    &args,
                    state,
                    projector_used + draft_used,
                ),
            };
            super::local_profiler::planned(&dir, &key, &args, &env)
        })
        .flatten();
    if let Some(next) = profiled {
        args = next;
    } else if !shared {
        tune(
            &mut args,
            &options,
            &dir,
            &key,
            state,
            &p,
            (binary, model),
            large,
        );
    }
    if let Some(b) = args.batch {
        if args
            .run
            .ubatch
            .is_some_and(|u| u > local_profile::BATCH_DEFAULT)
            && large
        {
            args.batch = Some(local_profile::BATCH_LARGE);
        } else if b < local_profile::BATCH_DEFAULT && options.contains("--ubatch-size") {
            args.run.ubatch = Some(args.run.ubatch.map_or(b, |u| u.min(b)));
        }
    }
    args.run.draft_tools = args.draft.is_some() && local_spec::tools_verified(&plan, &dir);
    if let Some(family) = &family {
        args.run.family = super::local_flags::family_flags(
            family,
            &options,
            args.ctx,
            coding,
            args.projector.is_some(),
        );
    }
    // Tuned caps and gaming moved weights since the launch was sized. A game
    // needs its RAM back, so nothing is locked beside it.
    let load_state = if in_game { GovState::Throttle } else { state };
    args.load = load_for(&p, &meta, &args, load_state, projector_used + draft_used);
    // The prompt cache gets RAM last, from what the final launch leaves.
    if args.run.slots.cache_ram_mb.is_some() {
        let beside = projector_used + draft_used;
        args.run.slots.cache_ram_mb = Some(prompt_cache_mb(&p, &meta, &args, state, beside));
    }
    // With a projector, the whole launch must fit what the state allows. A
    // pair with a drafter file passed its own room check above, the
    // projector counted; a model alone (or with its own heads) is checked
    // here. A projector that loads on the GPU must also fit in GPU memory
    // by itself: spare RAM is no room for it there.
    let projector_fits = projector.is_none_or(|v| {
        let (gpu, _) = budgets(&p, backend, state);
        if v.loads_on_gpu(&args) && gpu > 0 && v.mb > gpu {
            return false;
        }
        args.draft.as_ref().is_some_and(|d| d.model.is_some()) || {
            let (gpu, ram) = budgets(&p, args.backend, state);
            let seqs = args.run.seqs();
            need_mb(&meta, args.ctx, args.kv, seqs) + projector_mb <= gpu + ram
        }
    });
    let projector_refusal = (!projector_fits).then(|| refusal_of(&p, &args, state, now));
    let too_big = too_big_for_machine(&p, &meta, ple.is_some());
    Some(Planning {
        args,
        plan,
        key,
        dir,
        projector_fits,
        projector_refusal,
        too_big,
    })
}

/// Runs the auto-tune arm for this device × model × mode on `args` (see
/// [`super::local_tune`]); Throttle launches are never tuned.
#[allow(clippy::too_many_arguments)]
fn tune(
    args: &mut LaunchArgs,
    options: &std::collections::BTreeSet<String>,
    dir: &Path,
    key: &str,
    state: GovState,
    p: &LocalProfile,
    (binary, model): (&Path, &Path),
    large: bool,
) {
    use super::local_tune::{self as t, Arm};
    let limit = args.batch.unwrap_or(t::UBATCH_DEFAULT);
    let base = Arm {
        slots: args.run.seqs(),
        draft: args.draft.is_some(),
        ubatch: args.run.ubatch.unwrap_or(t::UBATCH_DEFAULT).min(limit),
    };
    let mut cands = t::candidates(base, options.contains("--ubatch-size"));
    cands.retain(|c| c.ubatch <= limit);
    // Only a dedicated GPU in Ramp-up with spare memory tries the larger
    // batch; the tuner promotes it once it measures faster.
    if large {
        cands.push(Arm {
            slots: base.slots,
            draft: base.draft,
            ubatch: local_profile::UBATCH_LARGE,
        });
    }
    let engine = dir
        .parent()
        .and_then(nyx_core::runtime_download::installed_build);
    // Compare arms within the same config envelope. Slots and microbatch
    // intentionally vary; different memory/compute settings do not share scores.
    let embed = (options.contains("--models-preset")
        && super::local_preset::can_preserve_placement(args))
    .then(|| super::local_preset::models_dir_for(model))
    .flatten()
    .and_then(super::local_preset::discover_embedding_model)
    .filter(|file| file != model);
    let routed = embed.is_some();
    let fingerprint = |path: &Path| {
        let metadata = std::fs::metadata(path).ok()?;
        let mtime = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some((metadata.len(), mtime.as_nanos()))
    };
    let engine_file = fingerprint(binary);
    let model_file = fingerprint(model);
    let embed_file = embed.as_deref().and_then(fingerprint);
    let draft = args.draft.as_deref().map(|d| {
        (
            d.kind.spec_type(),
            d.on_gpu,
            d.model.as_deref().and_then(fingerprint),
        )
    });
    let projector = args.projector.as_deref().and_then(|v| fingerprint(&v.file));
    let scope = format!(
        "{state:?}|{engine:?}:{engine_file:?}:{model_file:?}:{routed}:{embed_file:?}:{draft:?}:{projector:?}|{}:{}:{}|{}:{:?}:{:?}:{}:{:?}:{:?}:{}:{}:{:?}",
        p.os,
        p.arch,
        p.cpu.p_cores,
        args.ctx,
        args.kv,
        args.placement,
        args.ngl,
        args.n_cpu_moe,
        args.device
            .as_ref()
            .map(|_| super::local_flags::devices::stable_device_identity(p)),
        args.fit,
        args.threads,
        args.threads_batch,
    );
    // Added only when set, so what other launches learned keeps its key.
    let scope = match args.expert_part.filter(|_| !args.fit) {
        Some(part) => format!("{scope}|{part:?}"),
        None => scope,
    };
    let scope = match args.run.numa {
        Some(numa) => format!("{scope}|{numa:?}"),
        None => scope,
    };
    let key = t::performance_key(key, &scope);
    // Only the explicitly long request class reliably predicts heavy
    // prefill on a new process. Absence of a request (e.g. a prewarm),
    // or a general hard task without a long prompt, keeps the default.
    let work = matches!(
        super::local_task::current_kind(),
        Some(nyx_core::local_skills::TaskKind::Long),
    )
    .then_some(t::Workload::LongPrefill);
    let arm = t::current_for(dir, &key, &cands, base, work);
    if arm.slots != base.slots {
        args.run.slots = super::local_flags::slots(options, arm.slots, 0);
    }
    if options.contains("--ubatch-size") {
        args.run.ubatch = Some(arm.ubatch);
    }
    args.run.tune = Some(Box::new(t::Tag {
        key,
        routed,
        arm,
        base,
        cands,
    }));
}

/// Whether `model`'s catalog entry serves coding turns.
pub fn is_coding_model(model: &Path) -> bool {
    catalog_model_for(model)
        .is_some_and(|m| local_setup::use_case(m.id) == local_setup::UseCase::Coding)
}

/// Resolve device pins for the process that is about to start, including
/// unplanned fallbacks and the router child that runs a draft model.
pub(crate) fn pin_launch(
    binary: &Path,
    args: &mut Vec<String>,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    options: &std::collections::BTreeSet<String>,
) -> super::local_flags::devices::DevicePin {
    super::local_flags::devices::pin_launch(binary, args, launch, bare_cpu, options)
}

/// The catalog row for a model file, for [`next_smaller`].
pub fn catalog_model_for(model: &Path) -> Option<&'static LocalModel> {
    let name = model.file_name()?.to_str()?;
    local_setup::local_models()
        .iter()
        .find(|m| m.matches_entry_file(name))
}

#[cfg(test)]
#[path = "local_autoconfig_tests.rs"]
pub(crate) mod tests;
