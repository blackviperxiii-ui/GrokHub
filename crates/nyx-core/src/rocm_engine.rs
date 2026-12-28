//! A second engine for AMD cards, used only where it was measured to be
//! faster. The standard (Vulkan) engine stays in `{config}/bin`; the ROCm one
//! is installed beside it in `{config}/engine-rocm/bin`. A comparison on this
//! computer writes `{config}/engine_choice.json`, and only a comparison ROCm
//! won, for the same card, engines and ROCm install, makes a launch use it.

use std::fs;
use std::path::{Path, PathBuf};

use crate::local_profile::{Gpu, GpuVendor};
use crate::runtime_download::{self as rd, Manifest};

const CHOICE_FILE: &str = "engine_choice.json";

/// How much less time ROCm must need for the same reply to be picked. Less
/// than this is run-to-run noise, not worth an engine that knows fewer models.
const WIN_MARGIN: f64 = 0.05;

/// The config folder of the ROCm engine: [`rd::server_path`] and
/// [`rd::download_engine`] take it in place of the app's own.
pub fn rocm_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("engine-rocm")
}

/// The ROCm engine this computer can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub manifest: Manifest,
    /// Allow-listed `HSA_OVERRIDE_GFX_VERSION`, for a card the build only
    /// supports by running as a compatible one.
    pub gfx_override: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// Nothing to compare: no such engine for this system, or its cards
    /// aren't all AMD.
    NotForThisComputer,
    /// The cards are AMD, but this keeps them on the standard engine.
    Blocked(String),
    Ready(Box<Candidate>),
}

/// Whether the ROCm engine can run on platform `key` with `gpus`. Only
/// discrete cards count; an iGPU beside them neither helps nor blocks.
/// `has_kernels` says whether the installed ROCm supports an architecture.
pub fn check(
    key: &str,
    gpus: &[Gpu],
    has_lib: &dyn Fn(&str) -> bool,
    has_kernels: &dyn Fn(&str) -> bool,
) -> Check {
    let Some(cards) = rd::variant_gpus(key, "rocm").filter(|c| c.measure_first) else {
        return Check::NotForThisComputer;
    };
    let Some((manifest, _)) = rd::variant_for_key(key, "rocm") else {
        return Check::NotForThisComputer;
    };
    let discrete: Vec<&Gpu> = gpus.iter().filter(|g| g.discrete()).collect();
    if discrete.is_empty() || discrete.iter().any(|g| g.vendor != GpuVendor::Amd) {
        return Check::NotForThisComputer;
    }
    let missing: Vec<&str> = manifest
        .needs
        .iter()
        .map(String::as_str)
        .filter(|n| !has_lib(n))
        .collect();
    // Without ROCm there are no kernels to look at; say that, not which lack.
    let kernels = |gfx: &str| !missing.is_empty() || has_kernels(gfx);
    let gfx_override = match gfx_override(&cards, &discrete, &kernels) {
        Ok(v) => v,
        Err(why) => return Check::Blocked(why),
    };
    if !missing.is_empty() {
        return Check::Blocked(format!(
            "ROCm isn't installed (missing {})",
            missing.join(", ")
        ));
    }
    Check::Ready(Box::new(Candidate {
        gfx_override,
        manifest,
    }))
}

/// The override every card in `gpus` runs with on a build with `cards`:
/// `None` when it and the installed ROCm have their kernels, else the
/// allow-listed one they both have.
fn gfx_override(
    cards: &rd::VariantGpus,
    gpus: &[&Gpu],
    has_kernels: &dyn Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    let runs = |gfx: &String| cards.gfx.contains(gfx) && has_kernels(gfx);
    let mut wanted = Vec::new();
    for g in gpus {
        let Some(gfx) = &g.gfx else {
            return Err(format!("the architecture of {} is unknown", g.name));
        };
        let listed = cards.gfx_override.get(gfx);
        if runs(gfx) {
            wanted.push(None);
        } else if let Some(version) =
            listed.filter(|v| override_target(v).is_some_and(|t| runs(&t)))
        {
            wanted.push(Some(version.clone()));
        } else if cards.gfx.contains(gfx) {
            return Err(format!("the installed ROCm has no kernels for {gfx}"));
        } else {
            return Err(format!("the ROCm engine doesn't support {gfx}"));
        }
    }
    // It applies to every card, so they must all want the same one.
    wanted.dedup();
    match wanted.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err("these cards need different ROCm settings".into()),
    }
}

/// [`check`] on this computer.
pub fn check_host(gpus: &[Gpu]) -> Check {
    rd::platform_key().map_or(Check::NotForThisComputer, |key| {
        check(key, gpus, &rd::system_lib_found, &rd::rocm_has_kernels)
    })
}

/// `11.0.0` → `gfx1100`.
fn override_target(version: &str) -> Option<String> {
    let mut parts = version.split('.').map(|p| p.parse::<u32>().ok());
    let (major, minor, step) = (parts.next()??, parts.next()??, parts.next()??);
    crate::gpu_arch::gfx_from_target_version(major * 10_000 + minor * 100 + step)
}

/// One engine's speed on the first reply after a model loads.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Speed {
    pub decode_tok_s: f64,
    #[serde(default)]
    pub prefill_tok_s: Option<f64>,
}

/// The middle run by reply speed, so one slow or lucky run doesn't decide.
pub fn median(mut runs: Vec<Speed>) -> Option<Speed> {
    runs.sort_by(|a, b| a.decode_tok_s.total_cmp(&b.decode_tok_s));
    let middle = runs.len().checked_sub(1)? / 2;
    Some(runs[middle])
}

/// ROCm needs at least [`WIN_MARGIN`] less time than Vulkan for a typical
/// turn: reading 1,000 tokens and writing 256. Reading counts only when both
/// engines reported it.
pub fn rocm_wins(vulkan: Speed, rocm: Speed) -> bool {
    let good = |v: f64| v.is_finite() && v > 0.0;
    if !good(rocm.decode_tok_s) || !good(vulkan.decode_tok_s) {
        return false;
    }
    let reading = match (vulkan.prefill_tok_s, rocm.prefill_tok_s) {
        (Some(v), Some(r)) if good(v) && good(r) => (1_000.0 / v, 1_000.0 / r),
        _ => (0.0, 0.0),
    };
    let v = reading.0 + 256.0 / vulkan.decode_tok_s;
    let r = reading.1 + 256.0 / rocm.decode_tok_s;
    r <= v * (1.0 - WIN_MARGIN)
}

/// What the last comparison on this computer found.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Comparison {
    /// The setup it was measured on ([`setup_key`]).
    pub setup: String,
    /// File name of the model used.
    pub model: String,
    pub at_ms: u64,
    pub vulkan: Speed,
    /// `None` when ROCm couldn't run the model; `problem` says why.
    #[serde(default)]
    pub rocm: Option<Speed>,
    #[serde(default)]
    pub problem: Option<String>,
}

impl Comparison {
    pub fn rocm_wins(&self) -> bool {
        self.rocm.is_some_and(|r| rocm_wins(self.vulkan, r))
    }

    /// The result in one line for people.
    pub fn line(&self) -> String {
        let v = self.vulkan.decode_tok_s;
        match (self.rocm, &self.problem) {
            (Some(r), _) if self.rocm_wins() => format!(
                "Using ROCm: {:.0} tokens/s, Vulkan {v:.0} tokens/s.",
                r.decode_tok_s
            ),
            (Some(r), _) => format!(
                "Using Vulkan: {v:.0} tokens/s, ROCm {:.0} tokens/s.",
                r.decode_tok_s
            ),
            (None, Some(why)) => {
                format!("Using Vulkan: {v:.0} tokens/s. ROCm didn't work: {why}")
            }
            (None, None) => format!("Using Vulkan: {v:.0} tokens/s. ROCm didn't work."),
        }
    }
}

/// Everything a comparison depends on: the cards and their drivers, both
/// engine builds and the installed ROCm. A change to any of them makes an
/// old comparison void.
pub fn setup_key(gpus: &[Gpu], standard: Option<u32>, rocm: &Manifest) -> String {
    let runtime: Vec<String> = rocm
        .needs
        .iter()
        .map(|n| {
            // The versioned file behind the link: `libamdhip64.so.7.2.70200`.
            rd::system_lib_path(n)
                .and_then(|p| p.canonicalize().ok())
                .and_then(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
                .unwrap_or_else(|| n.clone())
        })
        .collect();
    let mut cards: Vec<String> = gpus
        .iter()
        .filter(|g| g.discrete())
        .map(|g| {
            format!(
                "{}/{}/{}",
                g.device_id.as_deref().unwrap_or(&g.name),
                g.gfx.as_deref().unwrap_or("?"),
                g.driver
            )
        })
        .collect();
    cards.sort();
    format!(
        "{}|vulkan {}|rocm {}|{}",
        cards.join(","),
        standard.map_or_else(|| "?".into(), |b| format!("b{b}")),
        rocm.version,
        runtime.join(",")
    )
}

pub fn choice_path(config_dir: &Path) -> PathBuf {
    config_dir.join(CHOICE_FILE)
}

pub fn load(config_dir: &Path) -> Option<Comparison> {
    serde_json::from_str(&fs::read_to_string(choice_path(config_dir)).ok()?).ok()
}

pub fn save(config_dir: &Path, c: &Comparison) -> Result<(), String> {
    let text = serde_json::to_string_pretty(c).map_err(|e| e.to_string())?;
    let path = choice_path(config_dir);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text)
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|e| format!("Couldn't save the engine comparison: {e}"))
}

/// The ROCm engine is installed at the build `manifest` pins.
pub fn installed(config_dir: &Path, manifest: &Manifest) -> bool {
    let dir = rocm_dir(config_dir);
    rd::engine_installed(&dir)
        && rd::installed_variant(&dir).as_deref() == Some("rocm")
        && rd::marked_build(&dir).is_some()
        && rd::marked_build(&dir) == rd::engine_build(&manifest.version)
}

/// The ROCm engine to run a model on, when this computer's own comparison
/// says so. `min_build` is the oldest llama.cpp build that knows the model.
/// `None` means the standard engine.
pub fn chosen(config_dir: &Path, check: &Check, setup: &str, min_build: u32) -> Option<PathBuf> {
    let Check::Ready(candidate) = check else {
        return None;
    };
    let won = load(config_dir).is_some_and(|c| c.setup == setup && c.rocm_wins());
    let knows_model = rd::engine_build(&candidate.manifest.version) >= Some(min_build);
    (won && knows_model && installed(config_dir, &candidate.manifest))
        .then(|| rd::server_path(&rocm_dir(config_dir)))
}

#[cfg(test)]
#[path = "rocm_engine_tests.rs"]
mod tests;
