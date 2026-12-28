//! Which GPU backends have failed on this machine. A backend that crashed at
//! load, or measured far slower than the CPU would, is skipped for a while:
//! the planner then takes the next backend the engine carries, and the CPU
//! last. The record is keyed by GPU, driver and engine build, so a new card,
//! driver or engine tries it again, and it expires on its own.

use std::collections::BTreeMap;
use std::path::Path;

use nyx_core::local_profile::{Backend, LocalProfile};
use serde::{Deserialize, Serialize};

pub const FILE: &str = "backend_verdicts.json";

/// How long a failure is remembered; a flaky GPU gets another try after it.
pub const EXPIRES_MS: u64 = 14 * 24 * 60 * 60 * 1000;

/// A first-load decode speed under this share of the CPU's estimate marks a
/// whole-GPU backend as failed.
pub const SLOWER_THAN_CPU_PCT: f64 = 50.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Verdict {
    pub why: String,
    pub at_ms: u64,
}

/// `{gpus}|{driver}|b{build}|{backend}` for the backend on this machine.
pub fn key(p: &LocalProfile, build: Option<u32>, backend: Backend) -> String {
    let plan = p.device_plan();
    // The GPUs the backend would run on; an iGPU-only machine has no plan.
    let gpus: Vec<_> = if plan.gpus.is_empty() {
        p.gpus.iter().collect()
    } else {
        plan.gpus.iter().collect()
    };
    let names = gpus
        .iter()
        .map(|g| g.name.as_str())
        .collect::<Vec<_>>()
        .join("+");
    let driver = gpus
        .first()
        .map(|g| g.driver.as_str())
        .filter(|d| !d.is_empty())
        .unwrap_or("-");
    let build = build.map_or_else(|| "-".to_string(), |b| b.to_string());
    format!("{names}|{driver}|b{build}|{}", backend.label())
}

pub fn load(dir: &Path) -> BTreeMap<String, Verdict> {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Whether `key` failed and the failure hasn't expired by `now_ms`.
pub fn failed(dir: &Path, key: &str, now_ms: u64) -> bool {
    load(dir)
        .get(key)
        .is_some_and(|v| now_ms.saturating_sub(v.at_ms) < EXPIRES_MS)
}

/// Remember that `key` failed.
pub fn mark_failed(dir: &Path, key: &str, why: &str, now_ms: u64) -> Result<(), String> {
    let mut all = load(dir);
    all.retain(|_, v| now_ms.saturating_sub(v.at_ms) < EXPIRES_MS);
    all.insert(
        key.to_string(),
        Verdict {
            why: why.to_string(),
            at_ms: now_ms,
        },
    );
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&all).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(FILE), json).map_err(|e| e.to_string())
}

/// Give `key` another try before its failure expires.
pub fn forget(dir: &Path, key: &str) {
    let mut all = load(dir);
    if all.remove(key).is_some()
        && let Ok(json) = serde_json::to_string_pretty(&all)
    {
        let _ = std::fs::write(dir.join(FILE), json);
    }
}

/// The reason a measured whole-GPU decode speed fails the speed test, or
/// `None`: it is under [`SLOWER_THAN_CPU_PCT`] of what the CPU is estimated to
/// do for the same model.
pub fn too_slow_for_a_gpu(
    backend: Backend,
    measured_tok_s: f64,
    cpu_est_tok_s: u32,
) -> Option<String> {
    if backend == Backend::Cpu || cpu_est_tok_s == 0 {
        return None;
    }
    let floor = f64::from(cpu_est_tok_s) * SLOWER_THAN_CPU_PCT / 100.0;
    (measured_tok_s < floor).then(|| {
        format!(
            "{} measured {measured_tok_s:.1} tok/s, under half the CPU's {cpu_est_tok_s}",
            backend.label()
        )
    })
}

#[cfg(test)]
#[path = "local_backend_tests.rs"]
mod tests;
