//! Fit planner for the on-device orchestrator + worker pair.
//!
//! Budget: `orchestrator_gpu_weights + KV + worker_weights + KV + 1 GB ≤ VRAM`.
//! MoE expert offload (`--n-cpu-moe`) is allowed for the orchestrator; dense
//! layer spill (`ngl < all_layers`) is never allowed (that is the ~2 tok/s
//! case). KV sizing is hybrid-aware via [`autoconfig::kv_mb_for`]. When
//! choosing among installed workers, prefer a hybrid-attention ~4B model.

use std::path::{Path, PathBuf};

use nyx_core::gguf::GgufMeta;
use nyx_core::local_pair_bench::{self as pb, Check, Decision};
use nyx_core::local_profile::Backend;

use super::local_autoconfig::{self as autoconfig, KvType, LaunchArgs, Placement};
use super::local_pair::MARGIN_MB;

/// Preferred worker parameter band (billions), used to rank ~4B hybrids first.
pub const PREFER_WORKER_B_MIN: f64 = 2.5;
pub const PREFER_WORKER_B_MAX: f64 = 5.5;

/// One installed model the planner may pick as the worker.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerCand {
    pub id: String,
    pub file: PathBuf,
    pub meta: GgufMeta,
}

/// A pair that fits under the VRAM equation.
#[derive(Debug, Clone, PartialEq)]
pub struct PairPlan {
    pub worker: WorkerCand,
    pub orch_n_cpu_moe: Option<u32>,
    pub orch_kv: KvType,
    pub worker_kv: KvType,
    pub orch_ctx: u32,
    pub worker_ctx: u32,
    /// GPU MB for orchestrator weights + KV + overhead (experts in RAM omitted).
    pub orch_gpu_mb: u64,
    /// GPU MB for worker weights + KV + overhead.
    pub worker_gpu_mb: u64,
    pub margin_mb: u64,
    pub decision: Decision,
    pub reason: String,
    pub key: Option<String>,
}

impl WorkerCand {
    fn clone_meta(&self) -> Self {
        Self {
            id: self.id.clone(),
            file: self.file.clone(),
            meta: self.meta.clone(),
        }
    }
}

/// Rough parameter count in billions from the GGUF shape (embedding × layers).
pub fn params_b(meta: &GgufMeta) -> f64 {
    let emb = f64::from(meta.embedding_length.max(1));
    let layers = f64::from(meta.block_count.max(1));
    // Dense transformer rough: 12 * L * d² parameters; MoE active params are lower
    // but file size already encodes experts — prefer file-based band when large.
    let dense = 12.0 * layers * emb * emb / 1e9;
    if meta.is_moe() {
        // Active params ≈ dense non-expert + one expert; file_mb is a better band cue.
        (meta.file_mb as f64 / 1_024.0).clamp(0.5, dense.max(1.0))
    } else {
        dense
    }
}

/// Whether this model looks like a hybrid-attention ~4B worker.
pub fn prefer_worker(meta: &GgufMeta) -> bool {
    let b = params_b(meta);
    let hybrid = meta.full_attention_interval > 0 || meta.sliding_window > 0;
    hybrid && (PREFER_WORKER_B_MIN..=PREFER_WORKER_B_MAX).contains(&b)
}

fn worker_rank(cand: &WorkerCand) -> (u8, i64, u8, u64) {
    let meta = &cand.meta;
    let preferred = prefer_worker(meta) as u8;
    let band = {
        let b = params_b(meta);
        let mid = 4.0;
        -((b - mid).abs() * 1000.0) as i64
    };
    // Prefer Q8/Q6 when VRAM still fits (plan filters by GPU MB first).
    let quant = super::local_worker::quant_pref(&file_name(&cand.file));
    // Prefer smaller file when tied.
    (preferred, band, quant, u64::MAX - meta.file_mb)
}

/// Launch args used only to size GPU/RAM need for the orchestrator.
pub fn orch_launch(meta: &GgufMeta, ctx: u32, kv: KvType, n_cpu_moe: Option<u32>) -> LaunchArgs {
    let all = meta.block_count.saturating_add(1).max(1);
    LaunchArgs {
        backend: Backend::Cuda,
        fit: false,
        placement: if n_cpu_moe.is_some() {
            Placement::Split
        } else {
            Placement::Gpu
        },
        ngl: all,
        all_layers: all,
        n_cpu_moe,
        expert_part: None,
        experts_mb: meta.is_moe().then(|| meta.expert_mb()),
        fallback_offload: None,
        ctx,
        kv,
        threads: 8,
        cpu_threads: 8,
        threads_batch: None,
        flash_attn: true,
        load: Default::default(),
        ple: None,
        rocm_table: false,
        device: None,
        tensor_split: None,
        draft: None,
        cpu_only: false,
        run: Default::default(),
        projector: None,
        batch: None,
    }
}

/// Worker launch: whole model on GPU at [`super::local_pair::WORKER_CTX`].
pub fn worker_launch(meta: &GgufMeta, ctx: u32, kv: KvType) -> LaunchArgs {
    let all = meta.block_count.saturating_add(1).max(1);
    LaunchArgs {
        n_cpu_moe: None,
        expert_part: None,
        experts_mb: None,
        placement: Placement::Gpu,
        ngl: all,
        all_layers: all,
        ctx,
        kv,
        ..orch_launch(meta, ctx, kv, None)
    }
}

/// GPU MB the orchestrator takes at `launch` (weights on GPU + KV + overhead).
pub fn orch_gpu_mb(meta: &GgufMeta, launch: &LaunchArgs) -> u64 {
    autoconfig::launch_need_mb(meta, launch).0
}

/// GPU MB the worker takes when fully on GPU.
pub fn worker_gpu_mb(meta: &GgufMeta, launch: &LaunchArgs) -> u64 {
    autoconfig::launch_need_mb(meta, launch).0
}

/// Whether `launch` would spill dense layers off the GPU.
pub fn dense_spill(meta: &GgufMeta, launch: &LaunchArgs) -> bool {
    if meta.is_moe() {
        // MoE may park experts in RAM; dense blocks must stay on GPU.
        launch.ngl < launch.all_layers
            || launch
                .fallback_offload
                .is_some_and(|(n, _)| n < launch.all_layers)
    } else {
        launch.ngl < launch.all_layers
            || launch.fit && launch.placement == Placement::Split
            || launch
                .fallback_offload
                .is_some_and(|(n, _)| n < launch.all_layers)
    }
}

/// Total VRAM the pair needs: orch GPU + worker GPU + margin.
pub fn pair_vram_mb(orch_gpu: u64, worker_gpu: u64) -> u64 {
    orch_gpu
        .saturating_add(worker_gpu)
        .saturating_add(MARGIN_MB)
}

/// Try KV ladder q8 → q8k/q4v → q4 for the worker (and optionally orch).
fn kv_ladder() -> [KvType; 3] {
    [KvType::Q8, KvType::Q8kQ4v, KvType::Q4]
}

/// At most this share of MoE layers may park experts in RAM, so the GPU still
/// holds a useful expert share (about 21 of 40 on a 16 GB desktop). Going
/// further would fit an 8 GB laptop by leaving only dense layers on GPU.
fn max_cpu_moe(block_count: u32) -> u32 {
    (block_count * 3) / 4
}

/// Smallest `--n-cpu-moe` that lets the pair fit, or `None` if all-on-GPU fits.
fn moe_offload_for(
    orch: &GgufMeta,
    orch_ctx: u32,
    orch_kv: KvType,
    worker_gpu: u64,
    vram_mb: u64,
    ram_mb: u64,
) -> Option<Option<u32>> {
    if !orch.is_moe() {
        let launch = orch_launch(orch, orch_ctx, orch_kv, None);
        if dense_spill(orch, &launch) {
            return None;
        }
        let g = orch_gpu_mb(orch, &launch);
        let (_, ram_need) = autoconfig::launch_need_mb(orch, &launch);
        return (pair_vram_mb(g, worker_gpu) <= vram_mb && ram_need <= ram_mb).then_some(None);
    }
    // Try no offload first, then increasing CPU expert layers (capped).
    let max_n = max_cpu_moe(orch.block_count);
    for n in 0..=max_n {
        let moe = (n > 0).then_some(n);
        let launch = orch_launch(orch, orch_ctx, orch_kv, moe);
        if dense_spill(orch, &launch) {
            continue;
        }
        let g = orch_gpu_mb(orch, &launch);
        let (_, ram_need) = autoconfig::launch_need_mb(orch, &launch);
        if pair_vram_mb(g, worker_gpu) <= vram_mb && ram_need <= ram_mb {
            return Some(moe);
        }
    }
    None
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Plan a pair from the orchestrator meta, installed workers, and VRAM/RAM.
///
/// `verdict` is the stored keep flag for the chosen pair when known.
/// `device` + orchestrator file name build the verdict key with the worker file.
pub fn plan(
    orch: &GgufMeta,
    orch_file: &str,
    orch_ctx: u32,
    workers: &[WorkerCand],
    vram_mb: u64,
    ram_mb: u64,
    device: &str,
    verdict_for: &dyn Fn(&str) -> Option<bool>,
) -> Result<PairPlan, Decision> {
    if vram_mb == 0 {
        return Err(Decision::RoleSplit(
            "no GPU memory to share between both models",
        ));
    }
    let mut ranked: Vec<&WorkerCand> = workers.iter().collect();
    ranked.sort_by_key(|a| std::cmp::Reverse(worker_rank(a)));

    let mut last_dense = false;
    for w in ranked {
        let w_file = file_name(&w.file);
        let key = pb::verdict_key(device, orch_file, &w_file);
        let verdict = verdict_for(&key);
        if verdict == Some(false) {
            continue;
        }
        for &worker_kv in &kv_ladder() {
            let w_launch = worker_launch(&w.meta, super::local_pair::WORKER_CTX as u32, worker_kv);
            let w_gpu = worker_gpu_mb(&w.meta, &w_launch);
            for &orch_kv in &kv_ladder() {
                match moe_offload_for(orch, orch_ctx, orch_kv, w_gpu, vram_mb, ram_mb) {
                    Some(moe) => {
                        let launch = orch_launch(orch, orch_ctx, orch_kv, moe);
                        if dense_spill(orch, &launch) {
                            last_dense = true;
                            continue;
                        }
                        let o_gpu = orch_gpu_mb(orch, &launch);
                        let decision = pb::decide(Check {
                            fits: true,
                            dense_spill: false,
                            verdict,
                        });
                        let moe_note = match moe {
                            Some(n) => format!(" with {n} expert layers in RAM"),
                            None => String::new(),
                        };
                        let reason = format!(
                            "Pair fit: {} beside the main model{} ({} + {} + {} MB margin ≤ {} MB VRAM; KV {}, {}).",
                            w.id,
                            moe_note,
                            o_gpu,
                            w_gpu,
                            MARGIN_MB,
                            vram_mb,
                            orch_kv.label(),
                            worker_kv.label()
                        );
                        return Ok(PairPlan {
                            worker: w.clone_meta(),
                            orch_n_cpu_moe: moe,
                            orch_kv,
                            worker_kv,
                            orch_ctx,
                            worker_ctx: super::local_pair::WORKER_CTX as u32,
                            orch_gpu_mb: o_gpu,
                            worker_gpu_mb: w_gpu,
                            margin_mb: MARGIN_MB,
                            decision,
                            reason,
                            key: Some(key),
                        });
                    }
                    None => {
                        if !orch.is_moe() {
                            // Dense that can't fit whole on GPU with the worker.
                            let alone = orch_launch(orch, orch_ctx, orch_kv, None);
                            let alone_gpu = orch_gpu_mb(orch, &alone);
                            if alone_gpu > vram_mb || alone.ngl < alone.all_layers {
                                last_dense = true;
                            }
                        }
                    }
                }
            }
        }
    }

    if last_dense || (!orch.is_moe() && orch.file_mb + MARGIN_MB > vram_mb) {
        return Err(Decision::RoleSplit(
            "loading both would spill dense layers off the GPU, which is too slow",
        ));
    }
    Err(Decision::RoleSplit(
        "both models don't fit with 1 GB to spare",
    ))
}

/// Planner reason line for Settings → AI running-model rows.
pub fn decision_line(d: Decision, worker: Option<&str>) -> String {
    match d {
        Decision::On => format!(
            "Worker model: {}, kept beside the main model (pair speed test passed).",
            worker.unwrap_or("on")
        ),
        Decision::NeedsTest => format!(
            "Worker model: {}, loaded for a pair speed test (not timed on this device yet).",
            worker.unwrap_or("pending")
        ),
        Decision::Off(why) => {
            format!("Worker model: off, so helper steps run on the main model, because {why}.")
        }
        Decision::RoleSplit(why) => {
            format!("Worker model: off (role split), so helper steps run on the main model, because {why}.")
        }
    }
}

#[cfg(test)]
#[path = "local_pair_fit_tests.rs"]
mod tests;
