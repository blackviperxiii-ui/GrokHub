//! Hardware profile v2 for on-device models: every GPU (vendor, VRAM,
//! integrated or unified), CPU cores and SIMD, RAM, power and thermal state,
//! and free disk. Probes sit behind traits so each OS plugs in its own readers
//! and tests plug in mocked machines; every field has a conservative default
//! when a reader finds nothing. The parsers here are pure.

use crate::gpu_arch;
use crate::local_picker::{self, CpuSimd};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Apple,
    Other,
}

impl GpuVendor {
    /// PCI vendor id as sysfs writes it (`0x10de`).
    pub fn from_pci_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "0x10de" => GpuVendor::Nvidia,
            "0x1002" | "0x1022" => GpuVendor::Amd,
            "0x8086" => GpuVendor::Intel,
            "0x106b" => GpuVendor::Apple,
            _ => GpuVendor::Other,
        }
    }

    pub fn from_name(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        if n.contains("nvidia") || n.contains("geforce") || n.contains("quadro") {
            GpuVendor::Nvidia
        } else if n.contains("amd") || n.contains("radeon") {
            GpuVendor::Amd
        } else if n.contains("intel") {
            GpuVendor::Intel
        } else if n.contains("apple") {
            GpuVendor::Apple
        } else {
            GpuVendor::Other
        }
    }
}

/// One GPU. VRAM in MiB; zero when the reader couldn't tell.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Gpu {
    pub vendor: GpuVendor,
    pub name: String,
    pub vram_mb: u64,
    pub free_vram_mb: Option<u64>,
    /// An iGPU: it shares system RAM, so the RAM budget covers it.
    pub integrated: bool,
    /// Apple Silicon: one pool of unified memory.
    pub unified: bool,
    pub driver: String,
    /// PCI device id (`0x7550`), when the reader knows it.
    #[serde(default)]
    pub device_id: Option<String>,
    /// AMD architecture (`gfx1100`) of a discrete card, when known.
    #[serde(default)]
    pub gfx: Option<String>,
}

impl Gpu {
    /// A dedicated card (not an iGPU and not Apple unified memory).
    pub fn discrete(&self) -> bool {
        !self.integrated && !self.unified
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuInfo {
    pub logical: u32,
    pub physical: u32,
    /// Performance cores (all physical cores on a non-hybrid CPU).
    pub p_cores: u32,
    pub e_cores: u32,
    pub simd: CpuSimd,
}

impl Default for CpuInfo {
    fn default() -> Self {
        CpuInfo {
            logical: 2,
            physical: 2,
            p_cores: 2,
            e_cores: 0,
            simd: CpuSimd::detect(),
        }
    }
}

impl CpuInfo {
    /// Hybrid CPUs list efficiency threads apart (Intel `cpu_atom`, Apple perflevel1).
    pub fn new(logical: u32, physical: u32, e_cores: u32, simd: CpuSimd) -> Self {
        let physical = physical.max(1);
        CpuInfo {
            logical: logical.max(physical),
            physical,
            p_cores: physical.saturating_sub(e_cores).max(1),
            e_cores: e_cores.min(physical.saturating_sub(1)),
            simd,
        }
    }
}

/// Battery and power source. Unknown reads as a desktop on AC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerInfo {
    pub battery: bool,
    pub on_ac: bool,
    pub percent: Option<u8>,
    pub power_saver: bool,
}

impl Default for PowerInfo {
    fn default() -> Self {
        PowerInfo {
            battery: false,
            on_ac: true,
            percent: None,
            power_saver: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Thermal {
    #[default]
    Unknown,
    Nominal,
    Fair,
    Serious,
    Critical,
}

/// Storage class behind the local models folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiskKind {
    Nvme,
    Ssd,
    Hdd,
    #[default]
    Unknown,
}

impl DiskKind {
    pub fn label(self) -> &'static str {
        match self {
            DiskKind::Nvme => "NVMe",
            DiskKind::Ssd => "SSD",
            DiskKind::Hdd => "HDD",
            DiskKind::Unknown => "Unknown",
        }
    }
}

/// Measured sequential and random read throughput (MB/s) on a model file.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiskReadProbe {
    pub seq_mb_s: f64,
    pub rand_mb_s: f64,
}

/// Everything the auto-config, the picker and the governor read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProfile {
    pub os: &'static str,
    pub arch: &'static str,
    pub gpus: Vec<Gpu>,
    pub cpu: CpuInfo,
    pub ram_mb: u64,
    pub free_ram_mb: Option<u64>,
    pub power: PowerInfo,
    pub thermal: Thermal,
    pub free_disk_mb: u64,
    pub disk_kind: DiskKind,
    pub ram_speed_mhz: Option<u32>,
}

pub trait GpuProbe {
    fn gpus(&self) -> Vec<Gpu>;
}

pub trait CpuProbe {
    fn cpu(&self) -> CpuInfo;
}

pub trait MemoryProbe {
    fn ram_mb(&self) -> Option<u64>;
    fn free_ram_mb(&self) -> Option<u64>;
    fn free_disk_mb(&self) -> Option<u64>;
    fn disk_kind(&self) -> DiskKind {
        DiskKind::Unknown
    }
    fn ram_speed_mhz(&self) -> Option<u32> {
        None
    }
}

pub trait PowerProbe {
    fn power(&self) -> Option<PowerInfo>;
}

pub trait ThermalProbe {
    fn thermal(&self) -> Thermal;
}

/// The readers for one machine. GPU readers run in order (NVML or
/// `nvidia-smi`, then DRM / DXGI, then Vulkan); the first that finds a
/// discrete GPU wins (Vulkan reads no VRAM), else the first that finds any. DRM
/// skips NVIDIA, so a hybrid laptop without `nvidia-smi` still reaches Vulkan
/// for its card.
pub struct Probes<'a> {
    pub gpu: &'a [&'a dyn GpuProbe],
    pub cpu: &'a dyn CpuProbe,
    pub memory: &'a dyn MemoryProbe,
    pub power: &'a dyn PowerProbe,
    pub thermal: &'a dyn ThermalProbe,
}

pub fn profile(p: &Probes) -> LocalProfile {
    let mut first = Vec::new();
    let mut gpus = None;
    for found in p.gpu.iter().map(|g| g.gpus()) {
        if found.iter().any(|g| g.discrete()) {
            gpus = Some(found);
            break;
        }
        if first.is_empty() {
            first = found;
        }
    }
    let gpus = gpus.unwrap_or(first);
    LocalProfile {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        gpus,
        cpu: p.cpu.cpu(),
        ram_mb: p.memory.ram_mb().unwrap_or(0),
        free_ram_mb: p.memory.free_ram_mb(),
        power: p.power.power().unwrap_or_default(),
        thermal: p.thermal.thermal(),
        free_disk_mb: p.memory.free_disk_mb().unwrap_or(0),
        disk_kind: p.memory.disk_kind(),
        ram_speed_mhz: p.memory.ram_speed_mhz(),
    }
}

/// The GPUs a model runs on, and how layers split across them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePlan {
    pub gpus: Vec<Gpu>,
    /// `--tensor-split` weights (free VRAM per GPU) when two or more share the work.
    pub tensor_split: Option<Vec<u64>>,
}

impl DevicePlan {
    pub fn vram_mb(&self) -> u64 {
        self.gpus.iter().map(|g| g.vram_mb).sum()
    }

    pub fn unified(&self) -> bool {
        self.gpus.iter().any(|g| g.unified)
    }
}

/// Share of a dedicated GPU's VRAM one process keeps in dedicated memory on
/// Windows; past it the driver moves the rest to shared system memory. An
/// RX 9070 XT held 13,406 of 16,304 MiB (docs/audits/local-runtime-measured-2026-12.md).
pub const WINDOWS_DEDICATED_PCT: u64 = 82;

/// Logical prompt batch a launch starts with.
pub const BATCH_DEFAULT: u32 = 512;
/// Logical prompt batch on a dedicated GPU with little free memory.
pub const BATCH_SMALL: u32 = 256;
/// Logical and physical prompt batches tried on a dedicated GPU in Ramp-up.
pub const BATCH_LARGE: u32 = 2_048;
pub const UBATCH_LARGE: u32 = 1_024;

impl CpuInfo {
    /// Prompt-processing threads without SMT: one per performance core.
    pub fn batch_threads(&self) -> u32 {
        self.physical.min(self.p_cores).max(1)
    }
}

impl LocalProfile {
    /// The starting batch for this machine's installed memory, independent
    /// of what is free right now, so tuning records keep one key.
    pub fn base_batch(&self, backend: Backend) -> u32 {
        if backend == Backend::Cpu {
            return BATCH_DEFAULT;
        }
        let plan = self.device_plan();
        if plan.gpus.is_empty() || plan.unified() {
            return BATCH_DEFAULT;
        }
        let total: u64 = plan.gpus.iter().map(|g| g.vram_mb).sum();
        if total < 4_096 {
            BATCH_SMALL
        } else {
            BATCH_DEFAULT
        }
    }

    /// The starting batch for the memory free now.
    pub fn batch_size(&self, backend: Backend) -> u32 {
        let base = self.base_batch(backend);
        let plan = self.device_plan();
        if backend != Backend::Cpu
            && !plan.gpus.is_empty()
            && !plan.unified()
            && self.gpu_room_mb() < 4_096
        {
            BATCH_SMALL
        } else {
            base
        }
    }

    /// Whether a dedicated GPU has room to try a larger prompt batch after
    /// `used_mb` of weights, cache and buffers.
    pub fn large_batch_fits(&self, backend: Backend, used_mb: u64) -> bool {
        let plan = self.device_plan();
        backend != Backend::Cpu
            && !plan.gpus.is_empty()
            && !plan.unified()
            && plan.gpus.iter().all(|g| g.discrete())
            && self.gpu_room_mb() >= 12_288
            && self.gpu_room_mb().saturating_sub(used_mb) >= 2_048
    }

    /// VRAM a model can count on in dedicated memory: the plan's GPUs, free
    /// where read and their size where not, capped on Windows at
    /// [`WINDOWS_DEDICATED_PCT`] of each card. Zero on unified memory or
    /// with no dedicated GPU.
    pub fn gpu_room_mb(&self) -> u64 {
        let plan = self.device_plan();
        if plan.unified() {
            return 0;
        }
        plan.gpus
            .iter()
            .map(|g| {
                let free = g.free_vram_mb.unwrap_or(g.vram_mb);
                if self.os == "windows" {
                    free.min(g.vram_mb * WINDOWS_DEDICATED_PCT / 100)
                } else {
                    free
                }
            })
            .sum()
    }

    /// The GPU to show: the discrete one with the most VRAM, else the first.
    /// Probe order isn't a ranking (an APU can be `card0`).
    pub fn main_gpu(&self) -> Option<&Gpu> {
        self.gpus
            .iter()
            .filter(|g| !g.integrated)
            .max_by_key(|g| g.vram_mb)
            .or_else(|| self.gpus.first())
    }

    /// Discrete GPUs of the vendor with the most VRAM (one backend), else the
    /// Apple unified GPU. iGPUs are left out: they share RAM.
    pub fn device_plan(&self) -> DevicePlan {
        let discrete: Vec<&Gpu> = self.gpus.iter().filter(|g| g.discrete()).collect();
        let vendor = [
            GpuVendor::Nvidia,
            GpuVendor::Amd,
            GpuVendor::Intel,
            GpuVendor::Other,
        ]
        .into_iter()
        .enumerate()
        .filter(|(_, v)| discrete.iter().any(|g| g.vendor == *v))
        .max_by_key(|(idx, v)| {
            let vram = discrete
                .iter()
                .filter(|g| g.vendor == *v)
                .map(|g| g.vram_mb)
                .sum::<u64>();
            (vram, std::cmp::Reverse(*idx))
        })
        .map(|(_, v)| v);
        let gpus: Vec<Gpu> = match vendor {
            Some(v) => discrete
                .into_iter()
                .filter(|g| g.vendor == v)
                .cloned()
                .collect(),
            None => self.gpus.iter().filter(|g| g.unified).cloned().collect(),
        };
        let tensor_split = (gpus.len() > 1)
            .then(|| {
                gpus.iter()
                    .map(|g| g.free_vram_mb.filter(|&m| m > 0).unwrap_or(g.vram_mb))
                    .collect::<Vec<_>>()
            })
            .filter(|weights| weights.iter().sum::<u64>() > 0);
        DevicePlan { gpus, tensor_split }
    }

    /// What the model picker reads.
    pub fn picker_profile(&self, llama_build: Option<u32>) -> local_picker::Profile {
        let plan = self.device_plan();
        let main = self.main_gpu();
        let amd_windows = self.os == "windows"
            && main.is_some_and(|g| g.vendor == GpuVendor::Amd && g.discrete() && g.vram_mb > 0);
        local_picker::Profile {
            gpus_vram_mb: if plan.unified() {
                Vec::new()
            } else {
                plan.gpus.iter().map(|g| g.vram_mb).collect()
            },
            unified: plan.unified(),
            ram_mb: self.ram_mb,
            free_disk_mb: self.free_disk_mb,
            simd: self.cpu.simd,
            llama_build,
            gpu_name: main.map(|g| g.name.clone()).unwrap_or_default(),
            amd_windows,
        }
    }
}

/// llama.cpp backends, most preferred first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Backend {
    Cuda,
    Rocm,
    Metal,
    Vulkan,
    Sycl,
    Cpu,
}

pub const BACKEND_ORDER: [Backend; 6] = [
    Backend::Cuda,
    Backend::Rocm,
    Backend::Metal,
    Backend::Vulkan,
    Backend::Sycl,
    Backend::Cpu,
];

impl Backend {
    /// The ggml library name part (`libggml-cuda.so`, `ggml-hip.dll`).
    fn lib_tag(self) -> &'static str {
        match self {
            Backend::Cuda => "cuda",
            Backend::Rocm => "hip",
            Backend::Metal => "metal",
            Backend::Vulkan => "vulkan",
            Backend::Sycl => "sycl",
            Backend::Cpu => "cpu",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Backend::Cuda => "CUDA",
            Backend::Rocm => "ROCm",
            Backend::Metal => "Metal",
            Backend::Vulkan => "Vulkan",
            Backend::Sycl => "SYCL",
            Backend::Cpu => "CPU",
        }
    }

    fn runs_on(self, g: &Gpu) -> bool {
        match self {
            Backend::Cuda => g.vendor == GpuVendor::Nvidia,
            Backend::Rocm => g.vendor == GpuVendor::Amd && !g.integrated,
            Backend::Metal => g.vendor == GpuVendor::Apple,
            Backend::Vulkan => g.vendor != GpuVendor::Apple,
            Backend::Sycl => g.vendor == GpuVendor::Intel,
            Backend::Cpu => true,
        }
    }
}

/// The backends an installed engine carries, from the files next to
/// `llama-server`. The CPU backend is always there.
pub fn engine_backends(files: &[&str]) -> Vec<Backend> {
    BACKEND_ORDER
        .into_iter()
        .filter(|b| {
            *b == Backend::Cpu
                || files.iter().any(|f| {
                    let f = f.to_ascii_lowercase();
                    f.contains(&format!("ggml-{}", b.lib_tag()))
                })
        })
        .collect()
}

/// The most preferred backend the engine carries, that runs on this
/// machine's GPUs and whose speed test passed; else the CPU.
pub fn choose_backend(
    p: &LocalProfile,
    available: &[Backend],
    bench_ok: &dyn Fn(Backend) -> bool,
) -> Backend {
    let plan = p.device_plan();
    // An iGPU-only machine may still offload through Vulkan or SYCL.
    let targets: Vec<&Gpu> = if plan.gpus.is_empty() {
        p.gpus.iter().collect()
    } else {
        plan.gpus.iter().collect()
    };
    BACKEND_ORDER
        .into_iter()
        .filter(|b| *b != Backend::Cpu)
        .find(|b| {
            available.contains(b)
                && !targets.is_empty()
                && targets.iter().all(|g| b.runs_on(g))
                && bench_ok(*b)
        })
        .unwrap_or(Backend::Cpu)
}

/// `nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version
/// --format=csv,noheader,nounits`: one GPU per line.
pub fn parse_nvidia_smi_all(text: &str) -> Vec<Gpu> {
    text.lines()
        .filter_map(|l| {
            let cols: Vec<&str> = l.split(',').map(str::trim).collect();
            let [name, total, free, driver] = cols[..] else {
                return None;
            };
            let vram_mb: u64 = total.parse().ok()?;
            (!name.is_empty()).then(|| Gpu {
                vendor: GpuVendor::Nvidia,
                name: name.into(),
                vram_mb,
                free_vram_mb: free.parse().ok(),
                integrated: false,
                unified: false,
                driver: driver.into(),
                device_id: None,
                gfx: None,
            })
        })
        .collect()
}

/// One `/sys/class/drm/cardN/device` as read from sysfs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrmCard {
    /// `vendor` (`0x1002`).
    pub vendor: String,
    /// `DRIVER=` from `uevent` (`amdgpu`, `i915`, `xe`).
    pub driver: String,
    /// `mem_info_vram_total` (amdgpu) bytes.
    pub vram_total: Option<u64>,
    /// `mem_info_vram_used` bytes.
    pub vram_used: Option<u64>,
    /// Intel discrete local memory bytes (`lmem_total_bytes` on i915, `tile0/vram0/size` on xe).
    pub lmem_total: Option<u64>,
    /// PCI `device` id (`0x164e`).
    pub device: String,
    /// The model as `pci.ids` names it (`Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]`).
    pub pci_name: Option<String>,
    /// The kernel's `gfx_target_version` for this device (`110001`).
    pub gfx_target_version: Option<u32>,
}

/// AMD below this much VRAM is an APU's carve-out, not a card, when the
/// device id isn't one [`amd_apu_codename`] knows.
pub const APU_CARVEOUT_MAX_MB: u64 = 2_048;

/// AMD APU graphics by PCI device id. A BIOS can carve 4 GB or more out of RAM
/// for these, so VRAM size alone can't tell them from a card.
pub fn amd_apu_codename(device: &str) -> Option<&'static str> {
    let id = device.trim().trim_start_matches("0x").to_ascii_lowercase();
    Some(match id.as_str() {
        "15dd" | "15d8" => "Raven",
        "1636" | "1638" | "164c" | "15e7" => "Renoir",
        "163f" => "Van Gogh",
        "1681" => "Rembrandt",
        "164e" => "Raphael",
        "13c0" => "Granite Ridge",
        "1506" => "Mendocino",
        "15bf" | "15c8" => "Phoenix",
        "150e" => "Strix Point",
        "1586" => "Strix Halo",
        "1114" => "Krackan Point",
        _ => return None,
    })
}

/// The device's line in a `pci.ids` file: `vendor` and `device` are the sysfs
/// ids (`0x1002`, `0x7550`). Subsystem lines are skipped.
pub fn pci_ids_name(text: &str, vendor: &str, device: &str) -> Option<String> {
    let norm = |id: &str| id.trim().trim_start_matches("0x").to_ascii_lowercase();
    let (vendor, device) = (norm(vendor), norm(device));
    let mut in_vendor = false;
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            if in_vendor {
                return None;
            }
            in_vendor = line.split_whitespace().next() == Some(vendor.as_str());
            continue;
        }
        if !in_vendor || line.starts_with("\t\t") {
            continue;
        }
        let rest = line.trim_start();
        if let Some((id, name)) = rest.split_once(char::is_whitespace) {
            if id.eq_ignore_ascii_case(&device) {
                return Some(name.trim().to_string()).filter(|n| !n.is_empty());
            }
        }
    }
    None
}

/// A short display name from a `pci.ids` model: the marketing name in
/// brackets when there is one (`AMD Radeon RX 9070/9070 XT/9070 GRE`), else
/// the codename.
fn pci_display_name(vendor: GpuVendor, pci: &str, integrated: bool) -> String {
    let brand = match vendor {
        GpuVendor::Amd => "AMD",
        GpuVendor::Intel => "Intel",
        _ => "",
    };
    let inner = pci
        .rsplit_once('[')
        .and_then(|(_, r)| r.split_once(']'))
        .map(|(n, _)| n.trim())
        .filter(|n| !n.is_empty());
    match (inner, vendor, integrated) {
        (Some(n), _, _) => format!("{brand} {n}"),
        (None, GpuVendor::Amd, true) => format!("AMD Radeon Graphics ({})", pci.trim()),
        (None, _, _) => format!("{brand} {}", pci.trim()),
    }
}

/// Honest driver label: the kernel module DRM reports, not a version.
fn drm_driver_label(driver: &str) -> String {
    let d = driver.trim();
    if d.is_empty() {
        String::new()
    } else {
        format!("{d} (kernel)")
    }
}

/// The architecture of a discrete AMD card: what the kernel reports, else by
/// PCI id. An iGPU gets none, so nothing picks an engine for it.
fn discrete_gfx(
    vendor: GpuVendor,
    integrated: bool,
    device: &str,
    target_version: Option<u32>,
) -> Option<String> {
    if vendor != GpuVendor::Amd || integrated {
        return None;
    }
    target_version
        .and_then(gpu_arch::gfx_from_target_version)
        .or_else(|| gpu_arch::gfx_from_pci_id(device).map(String::from))
}

/// GPUs from DRM sysfs. NVIDIA cards are skipped: `nvidia-smi` reads them.
pub fn gpus_from_drm(cards: &[DrmCard]) -> Vec<Gpu> {
    const MIB: u64 = 1_024 * 1_024;
    cards
        .iter()
        .filter_map(|c| {
            let vendor = GpuVendor::from_pci_id(&c.vendor);
            let (name, vram_mb, integrated) = match vendor {
                GpuVendor::Amd => {
                    let mb = c.vram_total? / MIB;
                    let codename = amd_apu_codename(&c.device);
                    let apu = codename.is_some()
                        || mb < APU_CARVEOUT_MAX_MB
                        || c.gfx_target_version
                            .and_then(gpu_arch::gfx_from_target_version)
                            .is_some_and(|gfx| gpu_arch::apu_only(&gfx));
                    let fallback = match (codename, apu) {
                        (Some(code), _) => format!("AMD Radeon Graphics ({code})"),
                        (None, true) => "AMD Radeon iGPU".into(),
                        (None, false) => "AMD Radeon GPU".into(),
                    };
                    (fallback, mb, apu)
                }
                GpuVendor::Intel => match c.lmem_total.filter(|b| *b > 0) {
                    Some(b) => ("Intel Arc GPU".into(), b / MIB, false),
                    None => ("Intel iGPU".into(), 0, true),
                },
                _ => return None,
            };
            let name = c
                .pci_name
                .as_deref()
                .map(|p| pci_display_name(vendor, p, integrated))
                .unwrap_or(name);
            Some(Gpu {
                vendor,
                name,
                vram_mb,
                free_vram_mb: c
                    .vram_total
                    .zip(c.vram_used)
                    .map(|(t, u)| t.saturating_sub(u) / MIB)
                    .filter(|_| !integrated),
                integrated,
                unified: false,
                driver: drm_driver_label(&c.driver),
                device_id: gpu_arch::pci_device_id(&c.device),
                gfx: discrete_gfx(vendor, integrated, &c.device, c.gfx_target_version),
            })
        })
        .collect()
}

fn looks_integrated(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    (n.contains("intel") && !n.contains("arc"))
        || n.contains("radeon(tm) graphics")
        || n.contains("radeon graphics")
        || n.contains("microsoft basic")
}

/// Windows: `Name,Bytes,Device` CSV of each display adapter's 64-bit
/// `HardwareInformation.qwMemorySize` (the registry value DXGI reports as
/// dedicated memory; WMI's `AdapterRAM` stops at 4 GB) and its hardware id
/// (`PCI\VEN_1002&DEV_7550`), which may be missing.
pub fn parse_windows_gpus(csv: &str) -> Vec<Gpu> {
    const MIB: u64 = 1_024 * 1_024;
    csv.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.is_empty() || l.to_ascii_lowercase().starts_with("\"name\"") {
                return None;
            }
            let (rest, last) = l.rsplit_once(',')?;
            let unquoted = |s: &str| s.trim().trim_matches('"').trim().to_string();
            let (name, bytes, device) = match unquoted(last).parse::<u64>() {
                Ok(_) => (rest, last, None),
                Err(_) => {
                    let (name, bytes) = rest.rsplit_once(',')?;
                    (name, bytes, gpu_arch::pci_device_id(&unquoted(last)))
                }
            };
            let name = name.trim().trim_matches('"').trim();
            let bytes: u64 = bytes.trim().trim_matches('"').parse().ok()?;
            if name.is_empty() || name.to_ascii_lowercase().contains("microsoft basic") {
                return None;
            }
            let vram_mb = bytes / MIB;
            let integrated = looks_integrated(name) || vram_mb < 1_024;
            let vendor = GpuVendor::from_name(name);
            let gfx = device
                .as_deref()
                .and_then(|d| discrete_gfx(vendor, integrated, d, None));
            Some(Gpu {
                vendor,
                name: name.into(),
                vram_mb: if integrated { 0 } else { vram_mb },
                free_vram_mb: None,
                integrated,
                unified: false,
                driver: String::new(),
                device_id: device,
                gfx,
            })
        })
        .collect()
}

/// `vulkaninfo --summary`: each device's name, vendor and type. Vulkan
/// doesn't report VRAM here, so discrete cards read 0 and the RAM budget
/// decides until a better reader fills it in.
pub fn parse_vulkan_summary(text: &str) -> Vec<Gpu> {
    let mut out = Vec::new();
    let mut cur: Option<Gpu> = None;
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "vendorID" => {
                out.extend(cur.take());
                cur = Some(Gpu {
                    vendor: GpuVendor::from_pci_id(v),
                    name: String::new(),
                    vram_mb: 0,
                    free_vram_mb: None,
                    integrated: false,
                    unified: false,
                    driver: String::new(),
                    device_id: None,
                    gfx: None,
                });
            }
            "deviceID" => {
                if let Some(g) = cur.as_mut() {
                    g.device_id = gpu_arch::pci_device_id(v);
                }
            }
            "deviceName" => {
                if let Some(g) = cur.as_mut() {
                    g.name = v.into();
                }
            }
            "deviceType" => {
                if let Some(g) = cur.as_mut() {
                    g.integrated = v.contains("INTEGRATED");
                    if v.contains("CPU") {
                        // llvmpipe and other software renderers are not GPUs.
                        cur = None;
                    }
                }
            }
            "driverInfo" => {
                if let Some(g) = cur.as_mut() {
                    g.driver = v.into();
                }
            }
            _ => {}
        }
    }
    out.extend(cur);
    out.into_iter().filter(|g| !g.name.is_empty()).collect()
}

/// A `/proc/meminfo` field (`MemAvailable:`) in MiB.
pub fn parse_meminfo_mb(text: &str, key: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(key))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1_024)
}

/// The CPU's SIMD from `/proc/cpuinfo` (`flags` on x86, `Features` on ARM).
pub fn parse_cpuinfo_simd(text: &str) -> CpuSimd {
    let words = |key: &str| -> Option<Vec<String>> {
        let line = text
            .lines()
            .find(|l| l.split(':').next().map(str::trim) == Some(key))?;
        Some(
            line.split_once(':')?
                .1
                .split_whitespace()
                .map(str::to_string)
                .collect(),
        )
    };
    if let Some(f) = words("flags") {
        return if f.iter().any(|w| w == "avx2") {
            CpuSimd::Avx2
        } else if f.iter().any(|w| w == "avx") {
            CpuSimd::AvxOnly
        } else {
            CpuSimd::NoAvx
        };
    }
    match words("Features") {
        Some(f) if f.iter().any(|w| w == "asimd" || w == "neon") => CpuSimd::Neon,
        _ => CpuSimd::detect(),
    }
}

/// A sysfs CPU list (`0-7,16-23`) → how many CPUs it names.
pub fn parse_cpu_list(text: &str) -> u32 {
    text.trim()
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('-') {
            Some((a, b)) => match (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                (Ok(a), Ok(b)) if b >= a => b - a + 1,
                _ => 0,
            },
            None => u32::from(p.trim().parse::<u32>().is_ok()),
        })
        .sum()
}

/// One `/sys/class/power_supply/*`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerSupply {
    /// `type`: `Mains`, `Battery`, `USB`.
    pub kind: String,
    pub online: Option<bool>,
    pub capacity: Option<u8>,
    /// `status`: `Charging`, `Discharging`, `Full`.
    pub status: Option<String>,
}

/// Linux power from `power_supply` plus `/sys/firmware/acpi/platform_profile`.
pub fn power_from_supplies(supplies: &[PowerSupply], platform_profile: Option<&str>) -> PowerInfo {
    let batteries: Vec<&PowerSupply> = supplies.iter().filter(|s| s.kind == "Battery").collect();
    let mains_online = supplies
        .iter()
        .filter(|s| s.kind != "Battery")
        .any(|s| s.online == Some(true));
    let discharging = batteries
        .iter()
        .any(|b| b.status.as_deref() == Some("Discharging"));
    PowerInfo {
        battery: !batteries.is_empty(),
        on_ac: batteries.is_empty() || mains_online || !discharging,
        percent: batteries.iter().filter_map(|b| b.capacity).min(),
        power_saver: platform_profile.map(str::trim) == Some("low-power"),
    }
}

/// Windows `Win32_Battery` CSV (`BatteryStatus,EstimatedChargeRemaining`).
/// No rows is a desktop. Status 1 is discharging; 2 and up are on AC.
pub fn parse_windows_battery(csv: &str) -> PowerInfo {
    let parsed = csv.lines().map(str::trim).find_map(|line| {
        if line.is_empty() {
            return None;
        }
        let mut cols = line.split(',').map(|c| c.trim().trim_matches('"'));
        let status: u32 = cols.next()?.parse().ok()?;
        let percent: Option<u8> = cols.next().and_then(|s| s.parse().ok());
        Some((status, percent))
    });
    let Some((status, percent)) = parsed else {
        return PowerInfo::default();
    };
    PowerInfo {
        battery: true,
        on_ac: status != 1,
        percent,
        power_saver: false,
    }
}

/// Linux `thermal_zone*` readings (`type`, millidegrees C) → the hottest zone's state.
pub fn thermal_from_zones(zones: &[(String, i64)]) -> Thermal {
    let hottest = zones
        .iter()
        .map(|(_, milli)| *milli)
        .filter(|m| (1..150_000).contains(m))
        .max();
    match hottest {
        None => Thermal::Unknown,
        Some(m) if m >= 95_000 => Thermal::Critical,
        Some(m) if m >= 85_000 => Thermal::Serious,
        Some(m) if m >= 75_000 => Thermal::Fair,
        Some(_) => Thermal::Nominal,
    }
}

/// Linux `/sys/block/<dev>/queue/rotational`: `"0\n"` → SSD, `"1\n"` → HDD.
pub fn parse_rotational(text: &str) -> DiskKind {
    match text.trim() {
        "0" => DiskKind::Ssd,
        "1" => DiskKind::Hdd,
        _ => DiskKind::Unknown,
    }
}

/// Base block device name from a Linux `df -P` source (`/dev/nvme0n1p2` → `nvme0n1`,
/// `/dev/sda1` → `sda`, `/dev/mmcblk0p1` → `mmcblk0`).
pub fn linux_block_name(df_source: &str) -> Option<String> {
    let raw = df_source.trim().strip_prefix("/dev/")?;
    let name = raw.rsplit('/').next().unwrap_or(raw);
    if name.starts_with("nvme") || name.starts_with("mmcblk") {
        // nvme0n1p2 -> nvme0n1; mmcblk0p1 -> mmcblk0
        if let Some((base, part)) = name.rsplit_once('p') {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                return Some(base.to_string());
            }
        }
        return Some(name.to_string());
    }
    if name.starts_with("dm-") || name.starts_with("md") {
        return Some(name.to_string());
    }
    let trimmed = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Linux disk class from the block device name and its `queue/rotational` text.
pub fn parse_linux_block_disk(dev_name: &str, rotational: Option<&str>) -> DiskKind {
    let rot = rotational
        .map(parse_rotational)
        .unwrap_or(DiskKind::Unknown);
    if dev_name.trim().starts_with("nvme") && rot != DiskKind::Hdd {
        return DiskKind::Nvme;
    }
    rot
}

/// Windows `Get-PhysicalDisk | Select-Object MediaType,BusType | ConvertTo-Csv -NoTypeInformation`.
pub fn parse_windows_physical_disk(csv: &str) -> DiskKind {
    let mut lines = csv
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("#TYPE"));
    let Some(header) = lines.next() else {
        return DiskKind::Unknown;
    };
    let cols: Vec<String> = header
        .split(',')
        .map(|c| c.trim().trim_matches('"').to_ascii_lowercase())
        .collect();
    let media_idx = cols.iter().position(|c| c == "mediatype");
    let bus_idx = cols.iter().position(|c| c == "bustype");

    let mut best = DiskKind::Unknown;
    let classify = |line: &str, media_idx: Option<usize>, bus_idx: Option<usize>| -> DiskKind {
        let fields: Vec<&str> = line
            .split(',')
            .map(|c| c.trim().trim_matches('"'))
            .collect();
        let bus = bus_idx.and_then(|i| fields.get(i)).copied().unwrap_or("");
        let media = media_idx.and_then(|i| fields.get(i)).copied().unwrap_or("");
        if bus.eq_ignore_ascii_case("nvme") || bus == "17" {
            DiskKind::Nvme
        } else if media.eq_ignore_ascii_case("ssd") || media == "4" {
            DiskKind::Ssd
        } else if media.eq_ignore_ascii_case("hdd") || media == "3" {
            DiskKind::Hdd
        } else {
            DiskKind::Unknown
        }
    };

    if media_idx.is_none() && bus_idx.is_none() {
        // Headerless fallback (`"SSD","NVMe"`).
        return classify(header, Some(0), Some(1));
    }
    for line in lines {
        let k = classify(line, media_idx, bus_idx);
        match (best, k) {
            (_, DiskKind::Nvme) => return DiskKind::Nvme,
            (DiskKind::Unknown | DiskKind::Hdd, DiskKind::Ssd) => best = DiskKind::Ssd,
            (DiskKind::Unknown, DiskKind::Hdd) => best = DiskKind::Hdd,
            _ => {}
        }
    }
    best
}

/// macOS `diskutil info <path>` output.
pub fn parse_macos_diskutil(text: &str) -> DiskKind {
    let mut solid_state: Option<bool> = None;
    let mut nvme_bus = false;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_ascii_lowercase();
        if key == "solid state" {
            if val == "yes" {
                solid_state = Some(true);
            } else if val == "no" {
                solid_state = Some(false);
            }
        } else if key == "protocol"
            && (val.contains("nvme") || val.contains("pci-express") || val.contains("apple fabric"))
        {
            nvme_bus = true;
        }
    }
    if solid_state == Some(false) {
        DiskKind::Hdd
    } else if nvme_bus {
        DiskKind::Nvme
    } else if solid_state == Some(true) {
        DiskKind::Ssd
    } else {
        DiskKind::Unknown
    }
}

/// Windows `Get-CimInstance Win32_PhysicalMemory | Select-Object ConfiguredClockSpeed | ConvertTo-Csv -NoTypeInformation`.
pub fn parse_windows_ram_speed_mhz(csv: &str) -> Option<u32> {
    csv.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("#TYPE"))
        .filter_map(|line| {
            let col = line.split(',').next()?.trim().trim_matches('"');
            col.parse::<u32>().ok()
        })
        .filter(|&mhz| mhz > 0)
        .max()
}

/// Two-second read-only probe of a model file (1s sequential + 1s random 4 KiB
/// reads), opening the file directly without invoking any OS shell handler.
pub fn probe_model_file_read(path: &std::path::Path) -> Option<DiskReadProbe> {
    use std::io::{Read, Seek, SeekFrom};
    use std::time::{Duration, Instant};

    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }

    const SEQ_BUDGET: Duration = Duration::from_secs(1);
    const RAND_BUDGET: Duration = Duration::from_secs(1);
    const SEQ_CHUNK: usize = 256 * 1024;
    const RAND_CHUNK: usize = 4 * 1024;

    let mut seq_buf = vec![0u8; SEQ_CHUNK.min(len as usize).max(1)];
    let seq_start = Instant::now();
    let mut seq_bytes = 0u64;
    while seq_start.elapsed() < SEQ_BUDGET {
        match file.read(&mut seq_buf) {
            Ok(0) => {
                if seq_bytes == 0 {
                    break;
                }
                if file.seek(SeekFrom::Start(0)).is_err() {
                    break;
                }
                // Small file already read end-to-end; avoid spinning unnecessarily.
                if len < (SEQ_CHUNK as u64) * 4 {
                    break;
                }
            }
            Ok(n) => seq_bytes += n as u64,
            Err(_) => break,
        }
    }
    let seq_secs = seq_start.elapsed().as_secs_f64().max(1e-6);

    let rand_size = RAND_CHUNK.min(len as usize).max(1);
    let mut rand_buf = vec![0u8; rand_size];
    let max_offset = len.saturating_sub(rand_size as u64);
    let rand_start = Instant::now();
    let mut rand_bytes = 0u64;
    let mut rng: u64 = 0x9e37_79b9_7f4a_7c15;
    let max_iters = if len < (SEQ_CHUNK as u64) * 4 {
        32
    } else {
        u64::MAX
    };
    let mut iters = 0u64;
    while rand_start.elapsed() < RAND_BUDGET && iters < max_iters {
        iters += 1;
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let offset = if max_offset == 0 {
            0
        } else {
            ((rng >> 16) % (max_offset + 1)) & !4095u64
        };
        if file.seek(SeekFrom::Start(offset)).is_err() {
            break;
        }
        match file.read(&mut rand_buf) {
            Ok(0) => break,
            Ok(n) => rand_bytes += n as u64,
            Err(_) => break,
        }
    }
    let rand_secs = rand_start.elapsed().as_secs_f64().max(1e-6);

    let mib = 1024.0 * 1024.0;
    Some(DiskReadProbe {
        seq_mb_s: (seq_bytes as f64 / mib) / seq_secs,
        rand_mb_s: (rand_bytes as f64 / mib) / rand_secs,
    })
}

#[cfg(test)]
#[path = "local_profile_tests.rs"]
mod tests;
