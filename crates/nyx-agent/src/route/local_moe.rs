//! Where a mixture of experts goes when it is bigger than the GPU: attention
//! and the other dense weights stay on the GPU, and as few experts as
//! possible move to RAM. Whole layers move with `--n-cpu-moe`; the layer the
//! free memory ends in is split with an `-ot` pattern, so the room left over
//! holds two or one of its three expert tensors instead of nothing.
//!
//! Also the choice between the launches that fit ([`choose`]): cache type,
//! context, drafter and expert layers all compete for the same GPU memory.

use nyx_core::gguf::GgufMeta;
use nyx_core::local_profile::LocalProfile;

use super::local_autoconfig::{expert_share_mb, KvType, LaunchArgs};

/// How much of the split layer's experts stays on the GPU. The up, gate and
/// down tensors are the same shape, so each is a third of the layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpertPart {
    /// Up and gate on the GPU, down in RAM.
    TwoThirds,
    /// Up on the GPU, the others in RAM.
    OneThird,
}

impl ExpertPart {
    pub(super) fn thirds(self) -> u64 {
        match self {
            ExpertPart::TwoThirds => 2,
            ExpertPart::OneThird => 1,
        }
    }

    /// The largest part of a layer of `layer_mb` that fits in `room_mb`.
    fn fitting(room_mb: u64, layer_mb: u64) -> Option<Self> {
        [ExpertPart::TwoThirds, ExpertPart::OneThird]
            .into_iter()
            .find(|p| layer_mb > 0 && room_mb * 3 >= layer_mb * p.thirds())
    }

    /// The `-ot` value that keeps the rest of `layer`'s experts in RAM.
    /// Models with one merged up and gate tensor keep it in RAM at one third.
    /// Dots are bracketed, not escaped: a router preset file carries this too.
    fn pattern(self, layer: u32) -> String {
        let tensors = match self {
            ExpertPart::TwoThirds => "ffn_down_exps",
            ExpertPart::OneThird => "ffn_(gate|down|gate_up)_exps",
        };
        format!("blk[.]{layer}[.]{tensors}[.]weight=CPU")
    }
}

/// The two expert flags of a launch: `--n-cpu-moe` for the layers wholly in
/// RAM, and the `-ot` value for the split one (the last of `n_cpu_moe`).
pub(super) fn expert_flags(l: &LaunchArgs) -> (Option<u32>, Option<String>) {
    match (l.n_cpu_moe, l.expert_part) {
        (Some(n), Some(part)) if n > 0 => {
            let whole = n - 1;
            ((whole > 0).then_some(whole), Some(part.pattern(whole)))
        }
        (n, _) => (n, None),
    }
}

/// Layers that have experts: leading dense layers have none, though
/// `--n-cpu-moe` counts them.
fn expert_layers(meta: &GgufMeta) -> u64 {
    u64::from(meta.block_count.saturating_sub(meta.first_expert_block)).max(1)
}

/// The fewest `--n-cpu-moe` layers that leave the experts on the GPU within
/// `room_mb`, and the part of the last one that still fits there.
pub(super) fn place_experts(meta: &GgufMeta, room_mb: u64) -> (u32, Option<ExpertPart>) {
    let layers = expert_layers(meta);
    let experts = expert_share_mb(meta);
    let per_layer = (experts / layers).max(1);
    let on_gpu = (room_mb / per_layer).min(layers);
    let in_ram = u32::try_from(layers - on_gpu).unwrap_or(u32::MAX);
    if in_ram == 0 {
        return (0, None);
    }
    let n = meta.first_expert_block.saturating_add(in_ram);
    let left = room_mb.saturating_sub((experts * on_gpu).div_ceil(layers));
    (n, ExpertPart::fitting(left, experts.div_ceil(layers)))
}

/// MB of weights on the GPU with `ngl` of `all` layers there and the experts
/// of the first `n_cpu_moe` in RAM. The engine offloads the last layers, so
/// a layer that isn't on the GPU has no experts there either.
pub(super) fn weights_on_gpu_mb(
    meta: &GgufMeta,
    (ngl, all): (u32, u32),
    n_cpu_moe: u32,
    part: Option<ExpertPart>,
) -> u64 {
    let ngl = ngl.min(all);
    if ngl == 0 {
        return 0;
    }
    let layers = expert_layers(meta);
    let experts = expert_share_mb(meta);
    let first_on_gpu = n_cpu_moe.max(all - ngl);
    let in_ram = u64::from(first_on_gpu.saturating_sub(meta.first_expert_block)).min(layers);
    let split = part
        .filter(|_| first_on_gpu == n_cpu_moe && in_ram > 0)
        .map_or(0, ExpertPart::thirds);
    let on_gpu = experts * (3 * (layers - in_ram) + split) / (3 * layers);
    (meta.file_mb - experts) * u64::from(ngl) / u64::from(all.max(1)) + on_gpu
}

/// How much longer the CPU takes to read a weight from RAM than the GPU
/// from its own memory. A graphics card's memory is roughly ten times faster
/// than system RAM; where both share one pool only the processor differs.
pub(super) fn ram_cost(p: &LocalProfile) -> f64 {
    let shared = p.device_plan().unified() || p.gpus.iter().all(|g| g.integrated || g.unified);
    if shared {
        2.0
    } else {
        8.0
    }
}

/// Weights read for one token, in GPU-read MB (lower is faster): only the
/// experts in use are read, and what sits in RAM counts [`ram_cost`] times.
pub(super) fn token_cost(
    meta: &GgufMeta,
    layers: (u32, u32),
    n_cpu_moe: u32,
    part: Option<ExpertPart>,
    ram_cost: f64,
) -> f64 {
    let count = meta.expert_count.max(1);
    let used = match meta.expert_used_count {
        0 => (count / 16).max(1),
        n => n.min(count),
    };
    let active = f64::from(used) / f64::from(count);
    let experts = expert_share_mb(meta);
    let dense = meta.file_mb - experts;
    let dense_gpu = dense * u64::from(layers.0.min(layers.1)) / u64::from(layers.1.max(1));
    let experts_gpu = weights_on_gpu_mb(meta, layers, n_cpu_moe, part).saturating_sub(dense_gpu);
    let read = |dense: u64, experts: u64| dense as f64 + experts as f64 * active;
    read(dense_gpu, experts_gpu)
        + ram_cost * read(dense - dense_gpu, experts.saturating_sub(experts_gpu))
}

/// One launch that fits: what it gives (context, cache quality) and what a
/// token costs there. The weight file is fixed by the picked model, so the
/// quantization weighed here is the cache's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Point {
    pub ctx: u32,
    pub kv: KvType,
    pub draft: bool,
    /// [`token_cost`], over the drafter's measured gain when it has one.
    pub cost: f64,
}

impl Point {
    /// At least as good on every count and better on one.
    fn dominates(&self, other: &Point) -> bool {
        let (a, b) = (self.kv.quality_rank(), other.kv.quality_rank());
        self.ctx >= other.ctx
            && a >= b
            && self.cost <= other.cost
            && (self.ctx > other.ctx || a > b || self.cost < other.cost)
    }
}

/// The points no other point beats on every count.
pub(super) fn pareto(points: &[Point]) -> Vec<Point> {
    points
        .iter()
        .filter(|p| !points.iter().any(|q| q.dominates(p)))
        .copied()
        .collect()
}

/// How much faster a launch must be to give up cache quality or context.
const WORTH_QUALITY: f64 = 1.25;
/// How much faster to give up the context a chat needs (`floor`).
const WORTH_FLOOR: f64 = 2.0;

/// The Pareto-optimal point to launch: the best cache and longest context at
/// `floor` or above, unless a cheaper one is faster by enough to notice.
pub(super) fn choose(points: &[Point], floor: u32) -> Option<Point> {
    let mut front = pareto(points);
    front.sort_by_key(|p| std::cmp::Reverse((p.ctx >= floor, p.kv.quality_rank(), p.ctx)));
    front.into_iter().reduce(|best, p| {
        let worth = if best.ctx >= floor && p.ctx < floor {
            WORTH_FLOOR
        } else {
            WORTH_QUALITY
        };
        if p.cost * worth <= best.cost {
            p
        } else {
            best
        }
    })
}

/// Whether a drafter the speed test kept is still worth its memory: the test
/// runs the model alone in the same room, so it can't see the experts that
/// come back to the GPU without the drafter.
pub(super) fn draft_pays(pair: Point, alone: Point) -> bool {
    !alone.dominates(&pair)
}

#[cfg(test)]
#[path = "local_moe_tests.rs"]
mod tests;
