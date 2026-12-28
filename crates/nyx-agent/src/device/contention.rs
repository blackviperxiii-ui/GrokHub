//! What other apps are doing with this machine, read every second by the
//! contention watch (`route::contention`). Each platform fills a [`Reading`];
//! anything it can't see stays unknown. The parse and mapping halves of every
//! adapter build under test on every platform.

use nyx_core::local_profile::{PowerInfo, Thermal};

#[cfg(target_os = "linux")]
mod gamemode;
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(any(target_os = "linux", windows, test))]
mod nvml;
#[cfg(any(windows, test))]
mod windows;

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
const MIB: u64 = 1024 * 1024;

/// One memory pool: dedicated VRAM, unified memory, or system RAM.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pool {
    pub total_mb: u64,
    /// Free right now, across every process.
    pub free_mb: u64,
    /// What the local model's own processes hold, when the OS says.
    pub own_mb: Option<u64>,
}

impl Pool {
    #[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
    fn new(total_mb: u64, used_mb: u64, own_mb: Option<u64>) -> Option<Self> {
        let used = used_mb.min(total_mb);
        (total_mb > 0).then_some(Self {
            total_mb,
            free_mb: total_mb - used,
            own_mb: own_mb.map(|o| o.min(used)),
        })
    }
}

/// One look at the machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    /// GPU memory: dedicated VRAM, or the Metal working set on unified memory.
    pub gpu: Option<Pool>,
    /// The GPU pool and RAM are the same memory.
    pub unified: bool,
    pub ram: Option<Pool>,
    /// GPU busy percent from apps other than the local model.
    pub gpu_pct: Option<u8>,
    /// A fullscreen app of another process owns the screen.
    pub fullscreen: bool,
    /// A game is running.
    pub game: bool,
    /// A slicer or renderer is working hard right now.
    pub heavy_app: bool,
    pub thermal: Thermal,
    pub power: Option<PowerInfo>,
}

/// The local model's own side of a reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Own {
    /// The managed `llama-server`.
    pub pid: Option<u32>,
    /// The model is answering a request now.
    pub busy: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppKind {
    Game,
    Heavy,
    /// The local model's engine.
    Engine,
}

/// Slicers and renderers that use the whole CPU or GPU while they work.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
const HEAVY_APPS: &[&str] = &[
    "3dsmax",
    "adobe media encoder",
    "ameencoder",
    "bambu-studio",
    "bambustudio",
    "blender",
    "chitubox",
    "cinema 4d",
    "compressor",
    "crealityprint",
    "cura",
    "curaengine",
    "davinci resolve",
    "ffmpeg",
    "final cut pro",
    "handbrake",
    "handbrakecli",
    "houdini",
    "husk",
    "keyshot",
    "lycheeslicer",
    "maya",
    "mayabatch",
    "orca-slicer",
    "orcaslicer",
    "prusa-slicer",
    "prusaslicer",
    "resolve",
    "slic3r",
    "superslicer",
    "ultimaker-cura",
    "vray",
];

/// A process name without its folder, `.exe` or case.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn app_name(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = base.trim().to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// What a process is, by its executable's name or path.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn app_kind(path: &str) -> Option<AppKind> {
    let name = app_name(path);
    if name.starts_with("llama-server") || name == "llama-bench" {
        return Some(AppKind::Engine);
    }
    let lower = path.to_ascii_lowercase().replace('\\', "/");
    if lower.contains("/steamapps/common/") {
        return Some(AppKind::Game);
    }
    HEAVY_APPS
        .contains(&name.as_str())
        .then_some(AppKind::Heavy)
}

/// GPU percent an app of the heavy list, or the whole GPU, shows at work.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
const HEAVY_GPU_PCT: u8 = 30;
/// Whole-machine CPU percent at which a listed heavy app is at work.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
const HEAVY_CPU_PCT: u8 = 50;

/// A listed slicer or renderer is present and the machine is working hard
/// outside the local model.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn heavy_at_work(present: bool, gpu_pct: Option<u8>, cpu_pct: Option<u8>, own: Own) -> bool {
    present
        && (gpu_pct.is_some_and(|g| g >= HEAVY_GPU_PCT)
            || (!own.busy && cpu_pct.is_some_and(|c| c >= HEAVY_CPU_PCT)))
}

/// GPU percent left for other apps. A reading that can't leave out the local
/// model says nothing while the model is answering.
#[cfg(any(target_os = "linux", target_os = "macos", windows, test))]
fn external_pct(total: Option<u8>, own_pct: Option<u8>, own: Own) -> Option<u8> {
    let total = total?;
    match own_pct {
        Some(mine) => Some(nyx_core::local_governor::external_gpu(total, mine)),
        None if own.busy => None,
        None => Some(total),
    }
}

/// Heat from one sensor in °C against its own critical point, or the usual
/// one for the part when the sensor names none.
#[cfg(any(target_os = "linux", windows, test))]
fn thermal_from_c(temp_c: i32, crit_c: i32) -> Thermal {
    if !(1..=150).contains(&temp_c) || crit_c < 60 {
        Thermal::Unknown
    } else if temp_c >= crit_c {
        Thermal::Critical
    } else if temp_c >= crit_c - 5 {
        Thermal::Serious
    } else if temp_c >= crit_c - 15 {
        Thermal::Fair
    } else {
        Thermal::Nominal
    }
}

#[cfg(any(target_os = "linux", windows, test))]
const GPU_CRIT_C: i32 = 93;

#[cfg(target_os = "linux")]
pub use linux::Probe;
#[cfg(target_os = "macos")]
pub use macos::Probe;
#[cfg(windows)]
pub use windows::Probe;

/// Platforms without a reader report nothing.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[derive(Default)]
pub struct Probe;

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
impl Probe {
    pub fn read(&mut self, _own: Own) -> Reading {
        Reading::default()
    }
}

#[cfg(test)]
#[path = "contention/tests.rs"]
mod tests;
