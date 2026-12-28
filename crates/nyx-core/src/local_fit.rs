//! Closed-form local model memory Fit math from real GGUF metadata:
//! planned `-ctk`/`-ctv` KV cache sizing, backend-calibrated compute/graph
//! overhead (including RX 9070 XT Vulkan vs ROCm), honest partial-offload
//! detection, refreshed architecture presets, and a Quant Advisor targeting
//! `ctx >= 16k` within 16 GB VRAM.
//!
//! Pure module: no I/O, no runtime spawning, no network calls.

use crate::gguf::{every_nth_full, GgufMeta};
use crate::local_profile::Backend;

const MIB: u64 = 1_024 * 1_024;

/// Default target context for 16 GB discrete GPUs (RX 9070 XT class).
pub const TARGET_CTX_16GB: u32 = 16_384;

/// Calibrated base runtime/graph workspace for RX 9070 XT Vulkan (RADV/AMDVLK).
pub const VULKAN_9070XT_BASE_GRAPH_MB: u64 = 384;

/// Calibrated base runtime/graph workspace for RX 9070 XT ROCm (HIP + rocBLAS).
pub const ROCM_9070XT_BASE_GRAPH_MB: u64 = 768;

/// Planned llama.cpp KV cache quantization type (`-ctk` / `-ctv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KvQuant {
    F16,
    Bf16,
    #[default]
    Q8_0,
    Q8_1,
    Q5_1,
    Q5_0,
    Q4_1,
    Q4_0,
}

impl KvQuant {
    /// Exact `(blck_size, type_size)` matching [`crate::gguf::ggml_type_layout`].
    pub const fn ggml_layout(self) -> (u64, u64) {
        match self {
            Self::F16 | Self::Bf16 => (1, 2),
            Self::Q8_0 => (32, 34),
            Self::Q8_1 => (32, 36),
            Self::Q5_1 => (32, 24),
            Self::Q5_0 => (32, 22),
            Self::Q4_1 => (32, 20),
            Self::Q4_0 => (32, 18),
        }
    }

    /// Parse a llama.cpp `-ctk` / `-ctv` flag value (case-insensitive).
    pub fn from_flag(flag: &str) -> Option<Self> {
        match flag.trim().to_ascii_lowercase().as_str() {
            "f16" => Some(Self::F16),
            "bf16" => Some(Self::Bf16),
            "q8_0" => Some(Self::Q8_0),
            "q8_1" => Some(Self::Q8_1),
            "q5_1" => Some(Self::Q5_1),
            "q5_0" => Some(Self::Q5_0),
            "q4_1" => Some(Self::Q4_1),
            "q4_0" => Some(Self::Q4_0),
            _ => None,
        }
    }

    /// Canonical llama.cpp flag string.
    pub const fn flag_name(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Bf16 => "bf16",
            Self::Q8_0 => "q8_0",
            Self::Q8_1 => "q8_1",
            Self::Q5_1 => "q5_1",
            Self::Q5_0 => "q5_0",
            Self::Q4_1 => "q4_1",
            Self::Q4_0 => "q4_0",
        }
    }
}

/// Planned K and V cache quantization pair (`-ctk` and `-ctv`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvPlan {
    pub k: KvQuant,
    pub v: KvQuant,
}

impl KvPlan {
    pub const F16: Self = Self {
        k: KvQuant::F16,
        v: KvQuant::F16,
    };
    pub const Q8_0: Self = Self {
        k: KvQuant::Q8_0,
        v: KvQuant::Q8_0,
    };
    pub const Q8K_Q4V: Self = Self {
        k: KvQuant::Q8_0,
        v: KvQuant::Q4_0,
    };
    pub const Q4_0: Self = Self {
        k: KvQuant::Q4_0,
        v: KvQuant::Q4_0,
    };

    pub fn from_flags(ctk: &str, ctv: &str) -> Option<Self> {
        Some(Self {
            k: KvQuant::from_flag(ctk)?,
            v: KvQuant::from_flag(ctv)?,
        })
    }
}

impl Default for KvPlan {
    fn default() -> Self {
        Self::Q8_0
    }
}

/// Backend used to calibrate runtime/graph compute overhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FitBackend {
    #[default]
    Vulkan,
    Rocm,
    Cuda,
    Metal,
    Sycl,
    Cpu,
}

impl From<Backend> for FitBackend {
    fn from(b: Backend) -> Self {
        match b {
            Backend::Vulkan => Self::Vulkan,
            Backend::Rocm => Self::Rocm,
            Backend::Cuda => Self::Cuda,
            Backend::Metal => Self::Metal,
            Backend::Sycl => Self::Sycl,
            Backend::Cpu => Self::Cpu,
        }
    }
}

/// Effective sliding-window ring-buffer cells across `seqs` parallel slots.
pub fn swa_cells(sliding_window: u32, seqs: u32, ctx: u32, ubatch: u32) -> u64 {
    if sliding_window == 0 {
        return 0;
    }
    let per_slot =
        (u64::from(sliding_window).saturating_add(u64::from(ubatch))).min(u64::from(ctx));
    per_slot.saturating_mul(u64::from(seqs.max(1)))
}

/// Exact planned KV cache bytes `(k_bytes, v_bytes)` using GGML block sizes
/// for `-ctk` and `-ctv` independently.
pub fn kv_bytes_split(
    meta: &GgufMeta,
    ctx: u32,
    seqs: u32,
    ubatch: u32,
    plan: KvPlan,
) -> (u64, u64) {
    let slots = u64::from(seqs.max(1));
    let per_slot_swa = if meta.sliding_window > 0 {
        (u64::from(meta.sliding_window).saturating_add(u64::from(ubatch))).min(u64::from(ctx))
    } else {
        0
    };
    let (k_per_slot, v_per_slot) = meta.kv_values_split(u64::from(ctx), per_slot_swa);
    let k_vals = k_per_slot.saturating_mul(slots);
    let v_vals = v_per_slot.saturating_mul(slots);
    let (blck_k, size_k) = plan.k.ggml_layout();
    let (blck_v, size_v) = plan.v.ggml_layout();
    let k_bytes = k_vals.div_ceil(blck_k).saturating_mul(size_k);
    let v_bytes = v_vals.div_ceil(blck_v).saturating_mul(size_v);
    (k_bytes, v_bytes)
}

/// Planned KV cache memory `(k_mb, v_mb)` rounded up to whole MiB.
pub fn kv_mb_split(meta: &GgufMeta, ctx: u32, seqs: u32, ubatch: u32, plan: KvPlan) -> (u64, u64) {
    let (kb, vb) = kv_bytes_split(meta, ctx, seqs, ubatch, plan);
    (kb.div_ceil(MIB), vb.div_ceil(MIB))
}

/// Total planned KV cache memory in MiB (`k_mb + v_mb`).
pub fn kv_mb(meta: &GgufMeta, ctx: u32, seqs: u32, ubatch: u32, plan: KvPlan) -> u64 {
    let (km, vm) = kv_mb_split(meta, ctx, seqs, ubatch, plan);
    km.saturating_add(vm)
}

/// Backend-calibrated graph & compute workspace overhead in MiB.
///
/// Reflects measured RX 9070 XT (gfx1201) differences between Vulkan (lean
/// RADV/AMDVLK compute pipelines) and ROCm (HIP runtime + rocBLAS/hipBLASLt
/// workspaces and larger MoE batched-GEMM scratchpools).
pub fn graph_overhead_mb(meta: &GgufMeta, ctx: u32, ubatch: u32, backend: FitBackend) -> u64 {
    let base = match backend {
        FitBackend::Vulkan => VULKAN_9070XT_BASE_GRAPH_MB,
        FitBackend::Rocm => ROCM_9070XT_BASE_GRAPH_MB,
        FitBackend::Cuda => 512,
        FitBackend::Metal => 384,
        FitBackend::Sycl => 576,
        FitBackend::Cpu => 256,
    };
    let ub = u64::from(ubatch.clamp(64, 4_096));
    let embd = u64::from(meta.embedding_length.max(1_024));
    let act_mb = ub.saturating_mul(embd).saturating_mul(24).div_ceil(MIB);
    let ctx_scratch_mb = u64::from(ctx) / 128;
    let moe_scratch_mb = if meta.is_moe() {
        let base_moe =
            96u64.saturating_add(u64::from(meta.expert_used_count.max(2)).saturating_mul(8));
        if backend == FitBackend::Rocm {
            base_moe.saturating_mul(5) / 4
        } else {
            base_moe
        }
    } else {
        0
    };
    base.saturating_add(act_mb)
        .saturating_add(ctx_scratch_mb)
        .saturating_add(moe_scratch_mb)
}

/// Inputs for a closed-form fit estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FitRequest {
    /// Raw reported GPU VRAM in MiB (e.g. `16_304` on RX 9070 XT 16 GB).
    pub vram_mb: u64,
    /// Spillable system RAM in MiB.
    pub ram_mb: u64,
    pub ctx: u32,
    pub seqs: u32,
    pub ubatch: u32,
    pub kv_plan: KvPlan,
    pub backend: FitBackend,
    /// Optional multimodal projector (`mmproj`) footprint in MiB.
    pub projector_mb: u64,
    /// Optional OS/desktop VRAM reserve subtracted from `vram_mb`.
    pub desktop_reserve_mb: u64,
}

impl FitRequest {
    /// Helper for an RX 9070 XT 16 GB host reporting `16_304 MiB` VRAM.
    pub fn for_rx_9070_xt(backend: FitBackend, ctx: u32, kv_plan: KvPlan) -> Self {
        Self {
            vram_mb: 16_304,
            ram_mb: 59_392,
            ctx,
            seqs: 1,
            ubatch: 512,
            kv_plan,
            backend,
            projector_mb: 0,
            desktop_reserve_mb: 0,
        }
    }
}

/// Placement verdict returned by [`estimate_fit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OffloadPlan {
    FullGpu,
    PartialOffload {
        gpu_layers: u32,
        total_layers: u32,
        cpu_moe_layers: u32,
    },
    CpuOnly,
    WontFit,
}

/// Closed-form memory breakdown and honest placement verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FitEstimate {
    pub weights_mb: u64,
    pub dense_mb: u64,
    pub expert_mb: u64,
    pub kv_k_mb: u64,
    pub kv_v_mb: u64,
    pub kv_mb: u64,
    pub graph_mb: u64,
    pub projector_mb: u64,
    pub total_mb: u64,
    pub usable_vram_mb: u64,
    pub gpu_resident_mb: u64,
    pub ram_spill_mb: u64,
    pub offload: OffloadPlan,
    pub partial_offload: bool,
    pub fits_vram: bool,
    pub fits_total: bool,
    pub summary: String,
}

/// Compute a closed-form memory fit estimate from GGUF metadata and planned flags.
pub fn estimate_fit(meta: &GgufMeta, req: &FitRequest) -> FitEstimate {
    let weights_mb = meta.file_mb;
    let raw_expert_mb = if meta.is_moe() {
        if meta.expert_bytes > 0 {
            meta.expert_mb()
        } else {
            weights_mb.saturating_mul(80) / 100
        }
    } else {
        0
    };
    let expert_mb = raw_expert_mb.min(weights_mb);
    let dense_mb = weights_mb.saturating_sub(expert_mb);
    let (kv_k_mb, kv_v_mb) = kv_mb_split(meta, req.ctx, req.seqs, req.ubatch, req.kv_plan);
    let kv_mb = kv_k_mb.saturating_add(kv_v_mb);
    let graph_mb = graph_overhead_mb(meta, req.ctx, req.ubatch, req.backend);
    let projector_mb = req.projector_mb;
    let total_mb = weights_mb
        .saturating_add(kv_mb)
        .saturating_add(graph_mb)
        .saturating_add(projector_mb);
    let usable_vram_mb = req.vram_mb.saturating_sub(req.desktop_reserve_mb);
    let total_layers = meta.block_count.max(1);

    let (offload, gpu_resident_mb, ram_spill_mb, partial_offload, fits_vram, fits_total, summary) =
        if req.backend == FitBackend::Cpu || usable_vram_mb == 0 {
            if total_mb <= req.ram_mb {
                (
                    OffloadPlan::CpuOnly,
                    0,
                    total_mb,
                    false,
                    false,
                    true,
                    format!("CPU only: {total_mb} MiB in system RAM at {} ctx.", req.ctx),
                )
            } else {
                (
                    OffloadPlan::WontFit,
                    0,
                    total_mb,
                    false,
                    false,
                    false,
                    format!(
                        "Won't fit: needs {total_mb} MiB, only {} MiB RAM available.",
                        req.ram_mb
                    ),
                )
            }
        } else if total_mb <= usable_vram_mb {
            (
                OffloadPlan::FullGpu,
                total_mb,
                0,
                false,
                true,
                true,
                format!(
                    "Full GPU: {total_mb} / {usable_vram_mb} MiB VRAM at {} ctx ({}/{} KV).",
                    req.ctx,
                    req.kv_plan.k.flag_name(),
                    req.kv_plan.v.flag_name()
                ),
            )
        } else if total_mb <= usable_vram_mb.saturating_add(req.ram_mb) {
            let (gpu_layers, cpu_moe_layers, gpu_res) = compute_partial_offload(
                meta,
                weights_mb,
                dense_mb,
                expert_mb,
                kv_mb,
                graph_mb,
                projector_mb,
                usable_vram_mb,
                total_layers,
            );
            let spill = total_mb.saturating_sub(gpu_res);
            let detail = if cpu_moe_layers > 0 {
                format!("{cpu_moe_layers}/{total_layers} MoE expert layers in RAM")
            } else {
                format!("{gpu_layers}/{total_layers} layers on GPU")
            };
            (
                OffloadPlan::PartialOffload {
                    gpu_layers,
                    total_layers,
                    cpu_moe_layers,
                },
                gpu_res,
                spill,
                true,
                false,
                true,
                format!(
                    "Partial offload: {gpu_res} MiB GPU + {spill} MiB RAM ({detail}) at {} ctx.",
                    req.ctx
                ),
            )
        } else {
            (
                OffloadPlan::WontFit,
                usable_vram_mb,
                total_mb.saturating_sub(usable_vram_mb),
                false,
                false,
                false,
                format!(
                    "Won't fit: needs {total_mb} MiB, exceeds {usable_vram_mb} MiB VRAM + {} MiB RAM.",
                    req.ram_mb
                ),
            )
        };

    FitEstimate {
        weights_mb,
        dense_mb,
        expert_mb,
        kv_k_mb,
        kv_v_mb,
        kv_mb,
        graph_mb,
        projector_mb,
        total_mb,
        usable_vram_mb,
        gpu_resident_mb,
        ram_spill_mb,
        offload,
        partial_offload,
        fits_vram,
        fits_total,
        summary,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_partial_offload(
    meta: &GgufMeta,
    weights_mb: u64,
    dense_mb: u64,
    expert_mb: u64,
    kv_mb: u64,
    graph_mb: u64,
    projector_mb: u64,
    usable_vram_mb: u64,
    total_layers: u32,
) -> (u32, u32, u64) {
    let non_weight = kv_mb.saturating_add(graph_mb).saturating_add(projector_mb);
    if meta.is_moe() && expert_mb > 0 {
        let fixed = dense_mb.saturating_add(non_weight);
        if usable_vram_mb >= fixed {
            let room_for_experts = usable_vram_mb.saturating_sub(fixed);
            let total_l = u64::from(total_layers);
            let gpu_exp_layers = room_for_experts
                .saturating_mul(total_l)
                .checked_div(expert_mb)
                .unwrap_or(0)
                .min(total_l.saturating_sub(1));
            let cpu_moe = total_layers.saturating_sub(gpu_exp_layers as u32).max(1);
            let gpu_exp_mb = expert_mb
                .saturating_mul(gpu_exp_layers)
                .checked_div(total_l)
                .unwrap_or(0);
            return (total_layers, cpu_moe, fixed.saturating_add(gpu_exp_mb));
        }
    }
    if usable_vram_mb > non_weight && weights_mb > 0 {
        let room_for_weights = usable_vram_mb.saturating_sub(non_weight);
        let total_l = u64::from(total_layers);
        let gpu_l = room_for_weights
            .saturating_mul(total_l)
            .checked_div(weights_mb)
            .unwrap_or(0)
            .min(total_l.saturating_sub(1));
        let gpu_w_mb = weights_mb
            .saturating_mul(gpu_l)
            .checked_div(total_l)
            .unwrap_or(0);
        return (gpu_l as u32, 0, non_weight.saturating_add(gpu_w_mb));
    }
    (0, 0, non_weight.min(usable_vram_mb))
}

/// One quant rung inside a [`ModelPreset`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuantOption {
    pub quant: &'static str,
    pub file_mb: u64,
    /// Routed-expert payload in MiB (`0` for dense models).
    pub expert_mb: u64,
    /// Higher means better fidelity (used by the Quant Advisor).
    pub quality_rank: u8,
}

/// Refreshed model architecture preset backed by real GGUF shape metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPreset {
    pub id: &'static str,
    pub display_name: &'static str,
    pub target_ctx_16gb: u32,
    pub default_kv_plan: KvPlan,
    pub base_meta: GgufMeta,
    pub quants: &'static [QuantOption],
}

impl ModelPreset {
    /// Materialize a [`GgufMeta`] for one quant rung of this preset.
    pub fn meta_for(&self, q: &QuantOption) -> GgufMeta {
        let mut m = self.base_meta.clone();
        m.file_mb = q.file_mb;
        m.expert_bytes = q.expert_mb.saturating_mul(MIB);
        m
    }
}

/// One quant rung scored by [`advise_quants`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantAdvice {
    pub preset_id: &'static str,
    pub quant: &'static str,
    pub quality_rank: u8,
    pub target_ctx: u32,
    pub estimate: FitEstimate,
}

const QWEN4_35B_A3B_QUANTS: &[QuantOption] = &[
    QuantOption {
        quant: "UD-IQ2_XXS",
        file_mb: 11_200,
        expert_mb: 9_300,
        quality_rank: 20,
    },
    QuantOption {
        quant: "UD-IQ3_XS",
        file_mb: 13_100,
        expert_mb: 11_100,
        quality_rank: 45,
    },
    QuantOption {
        quant: "UD-IQ3_S",
        file_mb: 14_400,
        expert_mb: 12_300,
        quality_rank: 60,
    },
    QuantOption {
        quant: "Q4_K_M",
        file_mb: 21_500,
        expert_mb: 18_600,
        quality_rank: 85,
    },
];

const QWEN3_CODER_NEXT_QUANTS: &[QuantOption] = &[
    QuantOption {
        quant: "IQ3_XS",
        file_mb: 12_800,
        expert_mb: 10_800,
        quality_rank: 45,
    },
    QuantOption {
        quant: "UD-IQ3_S",
        file_mb: 14_100,
        expert_mb: 11_900,
        quality_rank: 60,
    },
    QuantOption {
        quant: "Q4_K_M",
        file_mb: 19_800,
        expert_mb: 16_900,
        quality_rank: 85,
    },
    QuantOption {
        quant: "Q6_K",
        file_mb: 27_400,
        expert_mb: 23_600,
        quality_rank: 95,
    },
];

const QWEN38_27B_QUANTS: &[QuantOption] = &[
    QuantOption {
        quant: "IQ3_XS",
        file_mb: 11_600,
        expert_mb: 0,
        quality_rank: 45,
    },
    QuantOption {
        quant: "IQ3_S",
        file_mb: 12_900,
        expert_mb: 0,
        quality_rank: 60,
    },
    QuantOption {
        quant: "Q4_K_M",
        file_mb: 16_200,
        expert_mb: 0,
        quality_rank: 85,
    },
    QuantOption {
        quant: "Q5_K_M",
        file_mb: 19_100,
        expert_mb: 0,
        quality_rank: 92,
    },
];

const GEMMA4_26B_A4B_QUANTS: &[QuantOption] = &[
    QuantOption {
        quant: "IQ3_S",
        file_mb: 12_600,
        expert_mb: 10_400,
        quality_rank: 55,
    },
    QuantOption {
        quant: "Q4_K",
        file_mb: 16_018,
        expert_mb: 13_400,
        quality_rank: 82,
    },
    QuantOption {
        quant: "Q6_K",
        file_mb: 21_200,
        expert_mb: 17_800,
        quality_rank: 95,
    },
];

const GPT_OSS_20B_QUANTS: &[QuantOption] = &[
    QuantOption {
        quant: "MXFP4",
        file_mb: 11_650,
        expert_mb: 9_500,
        quality_rank: 78,
    },
    QuantOption {
        quant: "Q4_K_M",
        file_mb: 12_300,
        expert_mb: 10_000,
        quality_rank: 84,
    },
    QuantOption {
        quant: "Q8_0",
        file_mb: 19_900,
        expert_mb: 16_500,
        quality_rank: 96,
    },
];

const QWEN36_35B_A3B_QUANTS: &[QuantOption] = &[
    QuantOption {
        quant: "UD-IQ3_S",
        file_mb: 13_044,
        expert_mb: 11_000,
        quality_rank: 60,
    },
    QuantOption {
        quant: "UD-Q4_K_M",
        file_mb: 21_110,
        expert_mb: 18_200,
        quality_rank: 85,
    },
];

/// Refreshed Fit & Quant Advisor presets centered on Qwen4-35B-A3B,
/// Qwen3-Coder-Next, Qwen3.8-27B, Gemma 4 26B-A4B, gpt-oss-20b, plus
/// Qwen3.6-35B-A3B CAD cross-checks.
pub fn refreshed_presets() -> Vec<ModelPreset> {
    vec![
        ModelPreset {
            id: "qwen4-35b-a3b",
            display_name: "Qwen4-35B-A3B",
            target_ctx_16gb: TARGET_CTX_16GB,
            default_kv_plan: KvPlan::Q8_0,
            base_meta: GgufMeta {
                arch: "qwen4moe".into(),
                block_count: 40,
                context_length: 1_048_576,
                embedding_length: 2_048,
                head_count: 16,
                head_count_kv: 2,
                key_length: 256,
                value_length: 256,
                expert_count: 256,
                expert_used_count: 8,
                full_attention_interval: 4,
                rope_dimension_count: 64,
                rope_freq_base: Some(10_000_000),
                ..GgufMeta::default()
            },
            quants: QWEN4_35B_A3B_QUANTS,
        },
        ModelPreset {
            id: "qwen3-coder-next",
            display_name: "Qwen3-Coder-Next",
            target_ctx_16gb: TARGET_CTX_16GB,
            default_kv_plan: KvPlan::Q8_0,
            base_meta: GgufMeta {
                arch: "qwen3next".into(),
                block_count: 48,
                context_length: 262_144,
                embedding_length: 2_048,
                head_count: 16,
                head_count_kv: 4,
                key_length: 128,
                value_length: 128,
                expert_count: 128,
                expert_used_count: 8,
                full_attention_interval: 4,
                rope_dimension_count: 64,
                rope_freq_base: Some(10_000_000),
                ..GgufMeta::default()
            },
            quants: QWEN3_CODER_NEXT_QUANTS,
        },
        ModelPreset {
            id: "qwen3.8-27b",
            display_name: "Qwen3.8-27B",
            target_ctx_16gb: TARGET_CTX_16GB,
            default_kv_plan: KvPlan::Q8K_Q4V,
            base_meta: GgufMeta {
                arch: "qwen35".into(),
                block_count: 64,
                context_length: 262_144,
                embedding_length: 5_120,
                head_count: 40,
                head_count_kv: 8,
                key_length: 128,
                value_length: 128,
                expert_count: 0,
                expert_used_count: 0,
                full_attention_interval: 4,
                rope_dimension_count: 64,
                rope_freq_base: Some(10_000_000),
                ..GgufMeta::default()
            },
            quants: QWEN38_27B_QUANTS,
        },
        ModelPreset {
            id: "gemma-4-26b-a4b",
            display_name: "Gemma 4 26B-A4B",
            target_ctx_16gb: TARGET_CTX_16GB,
            default_kv_plan: KvPlan::Q8_0,
            base_meta: GgufMeta {
                arch: "gemma4".into(),
                block_count: 30,
                context_length: 131_072,
                embedding_length: 2_816,
                head_count: 16,
                head_count_kv: 8,
                key_length: 512,
                value_length: 512,
                key_length_swa: 256,
                value_length_swa: 256,
                sliding_window: 1_024,
                swa_pattern: every_nth_full(6, 30),
                expert_count: 128,
                expert_used_count: 8,
                rope_dimension_count: 256,
                rope_freq_base: Some(1_000_000),
                ..GgufMeta::default()
            },
            quants: GEMMA4_26B_A4B_QUANTS,
        },
        ModelPreset {
            id: "gpt-oss-20b",
            display_name: "gpt-oss-20b",
            target_ctx_16gb: TARGET_CTX_16GB,
            default_kv_plan: KvPlan::Q8_0,
            base_meta: GgufMeta {
                arch: "gptoss".into(),
                block_count: 24,
                context_length: 131_072,
                embedding_length: 2_880,
                head_count: 64,
                head_count_kv: 8,
                key_length: 64,
                value_length: 64,
                sliding_window: 128,
                swa_pattern: every_nth_full(2, 24),
                expert_count: 32,
                expert_used_count: 4,
                rope_dimension_count: 64,
                rope_freq_base: Some(150_000),
                rope_scaling_type: Some("yarn".into()),
                rope_scaling_factor_milli: Some(32_000),
                ..GgufMeta::default()
            },
            quants: GPT_OSS_20B_QUANTS,
        },
        ModelPreset {
            id: "qwen3.6-35b-a3b",
            display_name: "Qwen3.6-35B-A3B",
            target_ctx_16gb: TARGET_CTX_16GB,
            default_kv_plan: KvPlan::Q8_0,
            base_meta: GgufMeta {
                arch: "qwen35moe".into(),
                block_count: 40,
                context_length: 262_144,
                embedding_length: 2_048,
                head_count: 16,
                head_count_kv: 2,
                key_length: 256,
                value_length: 256,
                expert_count: 256,
                expert_used_count: 8,
                full_attention_interval: 4,
                rope_dimension_count: 64,
                rope_freq_base: Some(10_000_000),
                ..GgufMeta::default()
            },
            quants: QWEN36_35B_A3B_QUANTS,
        },
    ]
}

/// Lookup one refreshed preset by id.
pub fn preset_by_id(id: &str) -> Option<ModelPreset> {
    refreshed_presets().into_iter().find(|p| p.id == id)
}

/// Score every quant rung of `preset` for a given host and planned KV flags.
pub fn advise_quants(
    preset: &ModelPreset,
    vram_mb: u64,
    ram_mb: u64,
    backend: FitBackend,
    target_ctx: u32,
    kv_plan: KvPlan,
) -> Vec<QuantAdvice> {
    let ctx = target_ctx.max(preset.target_ctx_16gb);
    let req = FitRequest {
        vram_mb,
        ram_mb,
        ctx,
        seqs: 1,
        ubatch: 512,
        kv_plan,
        backend,
        projector_mb: 0,
        desktop_reserve_mb: 0,
    };
    preset
        .quants
        .iter()
        .map(|q| QuantAdvice {
            preset_id: preset.id,
            quant: q.quant,
            quality_rank: q.quality_rank,
            target_ctx: ctx,
            estimate: estimate_fit(&preset.meta_for(q), &req),
        })
        .collect()
}

/// Select the highest-quality quant rung that fits completely on GPU at
/// `ctx >= min_ctx.max(preset.target_ctx_16gb)`. If none fits fully in VRAM,
/// returns the highest-quality partial-offload rung with `partial_offload == true`.
pub fn recommend_quant(
    preset: &ModelPreset,
    vram_mb: u64,
    ram_mb: u64,
    backend: FitBackend,
    min_ctx: u32,
    kv_plan: KvPlan,
) -> Option<QuantAdvice> {
    let all = advise_quants(preset, vram_mb, ram_mb, backend, min_ctx, kv_plan);
    all.iter()
        .filter(|a| a.estimate.offload == OffloadPlan::FullGpu)
        .max_by_key(|a| a.quality_rank)
        .cloned()
        .or_else(|| {
            all.into_iter()
                .filter(|a| a.estimate.partial_offload)
                .max_by_key(|a| a.quality_rank)
        })
}

#[cfg(test)]
#[path = "local_fit_tests.rs"]
mod tests;
