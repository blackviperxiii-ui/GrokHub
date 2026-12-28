//! One list of the computer's GPUs from several readers, and which of them a
//! model runs on. Pure: the readers live in `nyx_agent::device`.

use std::cmp::Reverse;

use crate::local_profile::{Backend, Gpu, GpuVendor};

/// Lowercase words of a GPU name, without trademark marks or the driver a
/// Vulkan name ends in (`(RADV NAVI31)`).
fn words(name: &str) -> Vec<String> {
    let name = name
        .to_ascii_lowercase()
        .replace("(tm)", " ")
        .replace("(r)", " ");
    name.split('(')
        .next()
        .unwrap_or_default()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// The same model of card: by PCI device id when both readers know it, else
/// by name.
fn same_model(a: &Gpu, b: &Gpu) -> bool {
    if a.vendor != b.vendor {
        return false;
    }
    match (&a.device_id, &b.device_id) {
        (Some(x), Some(y)) => x == y,
        _ => {
            let name = words(&a.name);
            !name.is_empty() && name == words(&b.name)
        }
    }
}

/// Every reader's GPUs as one list, best reader first (`nvidia-smi`, the OS,
/// Vulkan). A card a later reader sees again only fills in what the earlier
/// one couldn't tell. A reader that lists a vendor lists all of its cards, so
/// a later one adds a card only when none of that vendor and kind (discrete
/// or integrated) is listed yet: a second Vulkan driver or a leftover
/// registry entry never becomes a second card.
pub fn merge_gpus(readers: Vec<Vec<Gpu>>) -> Vec<Gpu> {
    let mut out: Vec<Gpu> = Vec::new();
    for found in readers {
        let earlier = out.len();
        let mut seen = vec![false; earlier];
        for g in found {
            if let Some(i) = (0..earlier).find(|&i| !seen[i] && same_model(&out[i], &g)) {
                seen[i] = true;
                fill_in(&mut out[i], g);
                continue;
            }
            let listed = out[..earlier]
                .iter()
                .any(|e| e.vendor == g.vendor && e.discrete() == g.discrete());
            // Remote displays and software renderers, next to a real GPU.
            let not_a_card = earlier > 0 && g.vendor == GpuVendor::Other && g.vram_mb == 0;
            if !listed && !not_a_card {
                out.push(g);
            }
        }
    }
    out
}

fn fill_in(have: &mut Gpu, found: Gpu) {
    // A card whose memory the OS couldn't read passes for an iGPU there.
    if have.integrated && have.vram_mb == 0 && found.discrete() {
        have.integrated = false;
    }
    if have.vram_mb == 0 && have.discrete() {
        have.vram_mb = found.vram_mb;
    }
    have.free_vram_mb = have.free_vram_mb.or(found.free_vram_mb);
    have.device_id = have.device_id.take().or(found.device_id);
    have.gfx = have.gfx.take().or(found.gfx);
}

/// The discrete GPUs a model runs on: those of the vendor with the most
/// memory, in list order, since one backend drives them all.
pub fn plan_discrete(gpus: &[Gpu]) -> Vec<Gpu> {
    let total = |v: GpuVendor| -> u64 {
        gpus.iter()
            .filter(|g| g.discrete() && g.vendor == v)
            .map(|g| g.vram_mb)
            .sum()
    };
    let vendor = [
        GpuVendor::Nvidia,
        GpuVendor::Amd,
        GpuVendor::Intel,
        GpuVendor::Other,
    ]
    .into_iter()
    .enumerate()
    .filter(|(_, v)| gpus.iter().any(|g| g.discrete() && g.vendor == *v))
    .max_by_key(|(i, v)| (total(*v), Reverse(*i)))
    .map(|(_, v)| v);
    gpus.iter()
        .filter(|g| g.discrete() && Some(g.vendor) == vendor)
        .cloned()
        .collect()
}

/// `gpus` without the discrete cards none of the engine's `backends` can use,
/// when it can use another: a CUDA engine beside an AMD card plans on the
/// NVIDIA one however big the AMD one is.
pub fn for_engine(gpus: Vec<Gpu>, backends: &[Backend]) -> Vec<Gpu> {
    let runs = |g: &Gpu| backends.iter().any(|b| *b != Backend::Cpu && b.runs_on(g));
    if !gpus.iter().any(|g| g.discrete() && runs(g)) {
        return gpus;
    }
    gpus.into_iter()
        .filter(|g| !g.discrete() || runs(g))
        .collect()
}

/// `gpus` with only the biggest of the discrete cards a model would be split
/// across.
pub fn one_discrete(gpus: Vec<Gpu>) -> Vec<Gpu> {
    let plan = plan_discrete(&gpus);
    let Some(vram) = plan.iter().map(|g| g.vram_mb).max() else {
        return gpus;
    };
    let mut kept = false;
    gpus.into_iter()
        .filter(|g| {
            !g.discrete()
                || (!kept && g.vendor == plan[0].vendor && g.vram_mb == vram && {
                    kept = true;
                    true
                })
        })
        .collect()
}

/// Free VRAM (MB) of the cards in `plan` from a reader's `(total, free)`
/// rows, matched by size. Of same-sized cards the fullest counts first. With
/// no card to match, the free memory of every row.
pub fn free_on(plan: &[Gpu], rows: &[(u64, u64)]) -> Option<u64> {
    let mut left: Vec<(u64, u64)> = rows.to_vec();
    left.sort_by_key(|(_, free)| *free);
    let mut sum = None;
    for g in plan.iter().filter(|g| g.vram_mb > 0) {
        // The two readings may round differently.
        let near = left
            .iter()
            .enumerate()
            .filter(|(_, (total, _))| total.abs_diff(g.vram_mb) <= 256)
            .min_by_key(|(_, (total, _))| total.abs_diff(g.vram_mb))
            .map(|(i, _)| i);
        if let Some(i) = near {
            sum = Some(sum.unwrap_or(0) + left.remove(i).1);
        }
    }
    sum.or_else(|| (!rows.is_empty()).then(|| rows.iter().map(|r| r.1).sum()))
}

#[cfg(test)]
#[path = "gpu_list_tests.rs"]
mod tests;
