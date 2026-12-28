//! Pinned llama.cpp `llama-server` download for this OS/arch into `{config}/bin`.
//! Starts when the user turns Local AI on (or presses Get engine): resumable
//! `.part` files, SHA-256 check, safe archive extract. Linux and Windows get
//! the Vulkan build (x86_64 and ARM64), which uses the GPU and falls back to
//! the CPU backend when no Vulkan driver loads. Apple Silicon gets the Metal
//! build; Intel Macs get llama.cpp's CPU build.

use crate::model_download::{self, sha256_file, Control, Progress};
use crate::ssrf::runtime_download_url_ok;
use flate2::read::GzDecoder;
use serde::Deserialize;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const MANIFEST_JSON: &str = include_str!("../data/runtime_engine.json");

#[derive(Debug, Clone, Deserialize)]
struct ManifestFile {
    version: String,
    platforms: std::collections::BTreeMap<String, PlatformAsset>,
    /// Faster, larger builds offered on top of the standard one (`cuda`).
    #[serde(default)]
    variants: std::collections::BTreeMap<String, VariantFile>,
}

/// One optional build for one platform: a main archive with `llama-server`,
/// then runtime archives installed beside it (the CUDA runtime).
#[derive(Debug, Clone, Deserialize)]
struct VariantFile {
    platform: String,
    backend: String,
    /// Lowest NVIDIA driver (major version) the build runs on.
    #[serde(default)]
    min_driver: u32,
    /// Libraries the GPU backend loads that no archive ships, so the
    /// computer must have them (`hipblas.dll` from the AMD HIP SDK).
    #[serde(default)]
    needs: Vec<String>,
    #[serde(flatten)]
    gpus: VariantGpus,
    assets: Vec<PlatformAsset>,
}

/// Which AMD cards a ROCm build runs on.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct VariantGpus {
    /// Architectures (`gfx1100`) the build carries kernels for.
    #[serde(default)]
    pub gfx: Vec<String>,
    /// The only `HSA_OVERRIDE_GFX_VERSION` values the app sets: an
    /// architecture the build lacks → the compatible one it runs as.
    #[serde(default)]
    pub gfx_override: std::collections::BTreeMap<String, String>,
    /// Never the default build: it runs only on a computer where a speed
    /// comparison found it faster ([`crate::rocm_engine`]).
    #[serde(default)]
    pub measure_first: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PlatformAsset {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub format: String,
    /// When set, this platform stays on a different pin than the file-level
    /// [`ManifestFile::version`] (Intel Macs keep b12977; b13368 dropped x64).
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    /// The archive that carries `llama-server`.
    pub asset: PlatformAsset,
    pub platform_key: String,
    /// More archives whose libraries go next to the server (CUDA runtime).
    pub extras: Vec<PlatformAsset>,
    /// `None` for the standard build, `Some("cuda")` for a faster one.
    pub variant: Option<String>,
    /// Libraries the build needs from the computer (see [`system_lib_found`]).
    pub needs: Vec<String>,
}

impl Manifest {
    /// Every archive, the server's first.
    pub fn assets(&self) -> impl Iterator<Item = &PlatformAsset> {
        std::iter::once(&self.asset).chain(self.extras.iter())
    }

    /// Bytes for the whole install.
    pub fn total_size(&self) -> u64 {
        self.assets().map(|a| a.size).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    TarGz,
    /// The speech engine's archives.
    TarBz2,
    Zip,
    /// Single-file Linux AppImage executable (e.g. OrcaSlicer).
    AppImage,
}

impl PlatformAsset {
    pub fn archive_format(&self) -> Option<ArchiveFormat> {
        match self.format.as_str() {
            "tar.gz" => Some(ArchiveFormat::TarGz),
            "tar.bz2" => Some(ArchiveFormat::TarBz2),
            "zip" => Some(ArchiveFormat::Zip),
            "appimage" => Some(ArchiveFormat::AppImage),
            _ => None,
        }
    }

    pub fn source_host(&self) -> Option<&str> {
        self.url
            .strip_prefix("https://")
            .and_then(|r| r.split(['/', '?', '#']).next())
    }

    pub fn archive_file_name(&self) -> String {
        self.url
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("engine-archive")
            .to_string()
    }
}

/// Key for this machine (`linux-x86_64`, `windows-aarch64`, …).
pub fn platform_key() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("windows", "aarch64") => Some("windows-aarch64"),
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("macos", "x86_64") => Some("macos-x86_64"),
        _ => None,
    }
}

fn parse_manifest() -> Result<ManifestFile, String> {
    serde_json::from_str(MANIFEST_JSON).map_err(|e| format!("engine manifest: {e}"))
}

/// Pinned release + asset for this host, when one exists in the manifest.
pub fn manifest_for_host() -> Option<Manifest> {
    let key = platform_key()?;
    manifest_for_key(key)
}

/// The pinned URL is HTTPS on the allowlist. Offline only refuses the
/// download itself ([`download_engine`]), not knowing which engine is pinned.
fn pinned_url_ok(url: &str) -> Option<()> {
    match runtime_download_url_ok(url) {
        Err(e) if !crate::offline::is_refusal(&e) => None,
        _ => Some(()),
    }
}

pub fn manifest_for_key(key: &str) -> Option<Manifest> {
    let file = parse_manifest().ok()?;
    let asset = file.platforms.get(key)?.clone();
    asset.archive_format()?;
    pinned_url_ok(&asset.url)?;
    let version = asset
        .version
        .clone()
        .unwrap_or_else(|| file.version.clone());
    Some(Manifest {
        version,
        asset,
        platform_key: key.to_string(),
        extras: Vec::new(),
        variant: None,
        needs: Vec::new(),
    })
}

/// The faster `backend` build (`cuda`) for platform `key`, with the lowest
/// driver it runs on.
pub fn variant_for_key(key: &str, backend: &str) -> Option<(Manifest, u32)> {
    let file = parse_manifest().ok()?;
    let v = file
        .variants
        .values()
        .find(|v| v.platform == key && v.backend == backend)?;
    for a in &v.assets {
        a.archive_format()?;
        pinned_url_ok(&a.url)?;
    }
    let (asset, extras) = v.assets.split_first()?;
    let version = asset
        .version
        .clone()
        .unwrap_or_else(|| file.version.clone());
    Some((
        Manifest {
            version,
            asset: asset.clone(),
            platform_key: key.to_string(),
            extras: extras.to_vec(),
            variant: Some(v.backend.clone()),
            needs: v.needs.clone(),
        },
        v.min_driver,
    ))
}

/// The cards the `backend` build for platform `key` runs on.
pub fn variant_gpus(key: &str, backend: &str) -> Option<VariantGpus> {
    parse_manifest()
        .ok()?
        .variants
        .into_values()
        .find(|v| v.platform == key && v.backend == backend)
        .map(|v| v.gpus)
}

/// The faster build for this machine: CUDA when an NVIDIA GPU has a new
/// enough driver, else ROCm when a discrete AMD card is one the ROCm build
/// targets and `rocm_ready` holds (HIP libs + Tensile library + target
/// `gfx` kernels). A build is skipped when `has_lib` doesn't find a library it
/// [`Manifest::needs`]: without them its GPU backend never loads and every
/// model runs on the CPU, while the standard (Vulkan) build uses the GPU.
/// A [`VariantGpus::measure_first`] build is never offered here.
pub fn faster_engine_for_checked(
    key: &str,
    gpus: &[crate::local_profile::Gpu],
    has_lib: &dyn Fn(&str) -> bool,
    rocm_ready: bool,
) -> Option<Manifest> {
    use crate::local_profile::GpuVendor;
    let cuda = variant_for_key(key, "cuda").filter(|(_, min_driver)| {
        gpus.iter()
            .any(|g| g.vendor == GpuVendor::Nvidia && driver_major(&g.driver) >= Some(*min_driver))
    });
    let rocm = || {
        if !rocm_ready {
            return None;
        }
        let cards = variant_gpus(key, "rocm").filter(|c| !c.measure_first)?;
        variant_for_key(key, "rocm").filter(|_| {
            gpus.iter().any(|g| {
                g.vendor == GpuVendor::Amd
                    && !g.integrated
                    && match &g.gfx {
                        Some(gfx) => cards.gfx.contains(gfx),
                        None => rocm_targets(&g.name),
                    }
            })
        })
    };
    let loads = |(m, _): &(Manifest, u32)| m.needs.iter().all(|n| has_lib(n));
    cuda.filter(loads)
        .or_else(|| rocm().filter(loads))
        .map(|(m, _)| m)
}

/// The faster build for this machine without running the host ROCm Tensile probe.
pub fn faster_engine_for(
    key: &str,
    gpus: &[crate::local_profile::Gpu],
    has_lib: &dyn Fn(&str) -> bool,
) -> Option<Manifest> {
    faster_engine_for_checked(key, gpus, has_lib, true)
}

/// AMD cards the pinned ROCm build has kernels for, by name, for a card whose
/// architecture is unknown: RDNA1 and newer, so
/// Radeon RX 5000 through 9000 and Radeon Pro W6000/W7000. Polaris (RX 400
/// and 500) and Vega stay on the Vulkan engine.
fn rocm_targets(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let model = |prefix: &str, first: &[u8]| {
        up.match_indices(prefix).any(|(i, _)| {
            let rest = up[i + prefix.len()..].trim_start();
            let digits: Vec<u8> = rest.bytes().take_while(u8::is_ascii_digit).collect();
            digits.len() == 4 && first.contains(&digits[0])
        })
    };
    model("RX", b"5679") || model("PRO W", b"67")
}

pub fn faster_engine_for_host(gpus: &[crate::local_profile::Gpu]) -> Option<Manifest> {
    let key = platform_key()?;
    let rocm_ready = probe_rocm(gpus).ready;
    faster_engine_for_checked(key, gpus, &system_lib_found, rocm_ready)
}

/// Result of probing the Vulkan loader and ICD manifests before download or start.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VulkanProbe {
    pub loader_found: bool,
    pub icd_files: Vec<String>,
    pub missing_package_hint: Option<String>,
    pub ready: bool,
}

/// Parse `ID` and `ID_LIKE` from `/etc/os-release` text (quotes stripped).
pub fn parse_os_release(text: &str) -> (String, String) {
    let mut id = String::new();
    let mut id_like = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("ID=") {
            id = rest.trim_matches(['"', '\'']).to_ascii_lowercase();
        } else if let Some(rest) = line.strip_prefix("ID_LIKE=") {
            id_like = rest.trim_matches(['"', '\'']).to_ascii_lowercase();
        }
    }
    (id, id_like)
}

/// Recommend the missing Vulkan loader/ICD package for the detected OS, distro,
/// and GPU vendor.
pub fn missing_vulkan_package(
    os: &str,
    distro_id: &str,
    distro_like: &str,
    vendor: crate::local_profile::GpuVendor,
    loader_found: bool,
) -> Option<String> {
    use crate::local_profile::GpuVendor;
    match os {
        "linux" => {
            let id = distro_id.trim().to_ascii_lowercase();
            let like = distro_like.trim().to_ascii_lowercase();
            let is_arch = matches!(
                id.as_str(),
                "cachyos" | "arch" | "manjaro" | "endeavouros" | "garuda" | "artix"
            ) || like.split_whitespace().any(|t| t == "arch");
            let is_debian = matches!(id.as_str(), "debian" | "ubuntu" | "pop" | "linuxmint")
                || like
                    .split_whitespace()
                    .any(|t| matches!(t, "debian" | "ubuntu"));
            let is_fedora = matches!(id.as_str(), "fedora" | "rhel" | "centos" | "bazzite")
                || like
                    .split_whitespace()
                    .any(|t| matches!(t, "fedora" | "rhel"));
            let is_suse = id.contains("suse") || like.contains("suse");
            let mut pkgs: Vec<&str> = Vec::new();
            if is_arch {
                if !loader_found {
                    pkgs.push("vulkan-icd-loader");
                }
                match vendor {
                    GpuVendor::Amd => pkgs.push("vulkan-radeon"),
                    GpuVendor::Intel => pkgs.push("vulkan-intel"),
                    GpuVendor::Nvidia => pkgs.push("nvidia-utils"),
                    _ if loader_found => pkgs.push("vulkan-icd-loader"),
                    _ => {}
                }
            } else if is_debian {
                if !loader_found {
                    pkgs.push("libvulkan1");
                }
                if vendor == GpuVendor::Nvidia {
                    if loader_found {
                        pkgs.push("libvulkan1");
                    }
                } else {
                    pkgs.push("mesa-vulkan-drivers");
                }
            } else if is_fedora {
                if !loader_found {
                    pkgs.push("vulkan-loader");
                }
                if vendor == GpuVendor::Nvidia {
                    if loader_found {
                        pkgs.push("vulkan-loader");
                    }
                } else {
                    pkgs.push("mesa-vulkan-drivers");
                }
            } else if is_suse {
                if !loader_found {
                    pkgs.push("libvulkan1");
                }
                match vendor {
                    GpuVendor::Amd => pkgs.push("libvulkan_radeon"),
                    GpuVendor::Intel => pkgs.push("libvulkan_intel"),
                    _ if loader_found => pkgs.push("libvulkan1"),
                    _ => {}
                }
            } else {
                return Some("vulkan-icd-loader and your GPU's Vulkan ICD package".into());
            }
            if pkgs.is_empty() {
                None
            } else {
                Some(pkgs.join(" "))
            }
        }
        "windows" => (!loader_found)
            .then(|| "reinstall or update your graphics driver to restore vulkan-1.dll".into()),
        _ => None,
    }
}

fn is_software_icd(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("lvp_icd") || lower.contains("llvmpipe") || lower.contains("swiftshader")
}

/// Pure Vulkan readiness evaluation given OS, distro, GPUs, loader status, and ICD filenames.
pub fn probe_vulkan_with(
    os: &str,
    distro_id: &str,
    distro_like: &str,
    gpus: &[crate::local_profile::Gpu],
    loader_found: bool,
    icd_files: Vec<String>,
) -> VulkanProbe {
    let vendor = gpus
        .iter()
        .find(|g| g.discrete())
        .or_else(|| gpus.first())
        .map(|g| g.vendor)
        .unwrap_or(crate::local_profile::GpuVendor::Other);
    let has_hw_icd = icd_files.iter().any(|f| !is_software_icd(f));
    let ready = match os {
        "linux" => {
            loader_found
                && if !gpus.is_empty() {
                    has_hw_icd
                } else {
                    !icd_files.is_empty()
                }
        }
        "windows" => loader_found,
        "macos" => true,
        _ => loader_found,
    };
    let missing_package_hint = if ready {
        None
    } else {
        missing_vulkan_package(os, distro_id, distro_like, vendor, loader_found)
    };
    VulkanProbe {
        loader_found,
        icd_files,
        missing_package_hint,
        ready,
    }
}

/// Human-readable message explaining what Vulkan package or driver is missing.
pub fn vulkan_missing_message(probe: &VulkanProbe) -> Option<String> {
    if probe.ready {
        return None;
    }
    let what = match (probe.loader_found, probe.icd_files.is_empty()) {
        (false, _) => "Vulkan loader is missing on this computer.",
        (true, true) => "No Vulkan ICD driver manifest was found on this computer.",
        (true, false) => "Only a software Vulkan ICD was found; your GPU driver ICD is missing.",
    };
    Some(match probe.missing_package_hint.as_deref() {
        Some(hint) if hint.starts_with("reinstall") => {
            format!("{what} Please {hint} and rescan to run local models on your GPU.")
        }
        Some(pkg) => format!(
            "{what} Install {pkg} and rescan to run local models on your GPU."
        ),
        None => format!("{what} Install your GPU's Vulkan driver and rescan."),
    })
}

/// Probe the host OS for a Vulkan loader and ICD manifest files.
pub fn probe_vulkan(gpus: &[crate::local_profile::Gpu]) -> VulkanProbe {
    let os = std::env::consts::OS;
    if os == "windows" {
        let loader_found = system_lib_found("vulkan-1.dll");
        return probe_vulkan_with(os, "", "", gpus, loader_found, Vec::new());
    }
    if os == "macos" {
        let loader_found = system_lib_found("libvulkan.1.dylib")
            || Path::new("/opt/homebrew/lib/libvulkan.1.dylib").is_file()
            || Path::new("/usr/local/lib/libvulkan.1.dylib").is_file();
        return probe_vulkan_with(os, "", "", gpus, loader_found, Vec::new());
    }
    let (distro_id, distro_like) = fs::read_to_string("/etc/os-release")
        .map(|s| parse_os_release(&s))
        .unwrap_or_default();
    let mut lib_dirs = system_lib_dirs();
    for d in [
        "/usr/lib",
        "/usr/lib64",
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/lib/x86_64-linux-gnu",
        "/lib64",
    ] {
        lib_dirs.push(PathBuf::from(d));
    }
    let loader_found = lib_dirs
        .iter()
        .any(|d| d.join("libvulkan.so.1").exists() || d.join("libvulkan.so").exists());

    let mut icd_files = Vec::new();
    for env_key in ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"] {
        if let Some(list) = std::env::var_os(env_key) {
            for p in std::env::split_paths(&list) {
                if p.is_file() {
                    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                        let s = name.to_string();
                        if !icd_files.contains(&s) {
                            icd_files.push(s);
                        }
                    }
                }
            }
        }
    }
    for dir in [
        "/usr/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
    ] {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        let s = name.to_string();
                        if !icd_files.contains(&s) {
                            icd_files.push(s);
                        }
                    }
                }
            }
        }
    }
    icd_files.sort();
    probe_vulkan_with(os, &distro_id, &distro_like, gpus, loader_found, icd_files)
}

/// Result of probing HIP/ROCm runtime libraries, target `gfx` arch, and Tensile kernels.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RocmProbe {
    pub hip_path: Option<String>,
    pub gfx_arch: Option<String>,
    pub has_hip_libs: bool,
    pub has_tensile_library: bool,
    pub has_arch_kernels: bool,
    pub ready: bool,
    pub fallback_reason: Option<String>,
}

/// Pure ROCm readiness check verifying HIP libs, Tensile library presence, and
/// target `gfx` arch kernel coverage. Falls back to Vulkan when any requirement is missing.
pub fn probe_rocm_with(
    hip_path: Option<&str>,
    gfx_arch: Option<&str>,
    has_hip_libs: bool,
    tensile_files: &[String],
) -> RocmProbe {
    let has_tensile_library = tensile_files.iter().any(|f| {
        let lower = f.to_ascii_lowercase();
        lower.starts_with("tensilelibrary")
            || lower.contains("kernels.so")
            || lower.ends_with(".co")
            || lower.ends_with(".dat")
            || lower.ends_with(".hsaco")
    });
    let has_arch_kernels = match gfx_arch {
        Some(arch) => {
            let needle = arch.trim().to_ascii_lowercase();
            tensile_files
                .iter()
                .any(|f| f.to_ascii_lowercase().contains(&needle))
        }
        None => has_tensile_library,
    };
    let ready = has_hip_libs && has_tensile_library && (gfx_arch.is_none() || has_arch_kernels);
    let fallback_reason = if !has_hip_libs {
        Some("ROCm/HIP runtime libraries were not found; using Vulkan instead.".into())
    } else if !has_tensile_library {
        Some("rocBLAS Tensile library is missing from the HIP/ROCm install; using Vulkan instead.".into())
    } else {
        gfx_arch.filter(|_| !has_arch_kernels).map(|arch| {
            format!(
                "HIP/ROCm install lacks {arch} kernels in the Tensile library; using Vulkan instead."
            )
        })
    };
    RocmProbe {
        hip_path: hip_path.map(str::to_string),
        gfx_arch: gfx_arch.map(|s| s.to_ascii_lowercase()),
        has_hip_libs,
        has_tensile_library,
        has_arch_kernels,
        ready,
        fallback_reason,
    }
}

/// Probe the host for HIP/ROCm path, HIP libraries, and Tensile kernels for
/// the first discrete AMD card in `gpus` whose `gfx` arch is known.
pub fn probe_rocm(gpus: &[crate::local_profile::Gpu]) -> RocmProbe {
    let arch = gpus
        .iter()
        .filter(|g| g.discrete())
        .find_map(|g| g.gfx.as_deref());
    probe_rocm_for(arch)
}

/// The installed ROCm has rocBLAS kernels for `arch` (`gfx1100`).
pub fn rocm_has_kernels(arch: &str) -> bool {
    probe_rocm_for(Some(arch)).has_arch_kernels
}

fn probe_rocm_for(gfx_arch: Option<&str>) -> RocmProbe {
    let mut hip_candidates: Vec<PathBuf> = Vec::new();
    for var in ["HIP_PATH", "ROCM_PATH"] {
        if let Some(p) = std::env::var_os(var) {
            hip_candidates.push(PathBuf::from(p));
        }
    }
    if cfg!(unix) {
        hip_candidates.push(PathBuf::from("/opt/rocm"));
    } else if cfg!(windows) {
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let rocm_root = PathBuf::from(pf).join("AMD").join("ROCm");
            if let Ok(rd) = fs::read_dir(&rocm_root) {
                let mut versions: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                versions.sort();
                versions.reverse();
                hip_candidates.extend(versions);
            }
        }
    }
    let hip_dir = hip_candidates.into_iter().find(|p| p.is_dir());
    let hip_path = hip_dir.as_ref().map(|p| p.display().to_string());

    let needed_libs: &[&str] = if cfg!(windows) {
        &["hipblas.dll", "rocblas.dll"]
    } else {
        &["libhipblas.so", "librocblas.so"]
    };
    let mut lib_search = system_lib_dirs();
    if let Some(ref d) = hip_dir {
        lib_search.push(d.join("lib"));
        lib_search.push(d.join("bin"));
    }
    let has_hip_libs = needed_libs.iter().all(|name| {
        lib_search.iter().any(|dir| {
            if dir.join(name).exists() {
                return true;
            }
            fs::read_dir(dir).ok().is_some_and(|rd| {
                rd.flatten().any(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|f| f == *name || f.starts_with(&format!("{name}.")))
                })
            })
        })
    });

    let mut tensile_dirs: Vec<PathBuf> = Vec::new();
    if let Some(ref d) = hip_dir {
        tensile_dirs.push(d.join("lib").join("rocblas").join("library"));
        tensile_dirs.push(d.join("bin").join("rocblas").join("library"));
        tensile_dirs.push(d.join("rocblas").join("library"));
    }
    for dir in &lib_search {
        tensile_dirs.push(dir.join("rocblas").join("library"));
    }
    let mut tensile_files: Vec<String> = Vec::new();
    for tdir in tensile_dirs {
        if let Ok(rd) = fs::read_dir(&tdir) {
            for entry in rd.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    let s = name.to_string();
                    if !tensile_files.contains(&s) {
                        tensile_files.push(s);
                    }
                }
            }
        }
    }
    probe_rocm_with(
        hip_path.as_deref(),
        gfx_arch,
        has_hip_libs,
        &tensile_files,
    )
}

/// Pinned version string for the current host platform, if any.
pub fn pinned_version_for_host() -> Option<String> {
    manifest_for_host().map(|m| m.version)
}

/// Display name for the installed engine backend variant (`"cuda"`, `"rocm"`,
/// `"vulkan"`, `"metal"`, or `"cpu"`), or `None` when not installed.
pub fn installed_variant_display(config_dir: &Path) -> Option<String> {
    if !server_path(config_dir).is_file() {
        return None;
    }
    if let Some(v) = own_engine_variant(config_dir).filter(|s| !s.is_empty()) {
        return Some(v);
    }
    let default = match platform_key() {
        Some("macos-aarch64") => "metal",
        Some("macos-x86_64") => "cpu",
        Some(_) => "vulkan",
        None => "cpu",
    };
    Some(default.to_string())
}

/// Folders the system loader searches for a library the engine's GPU
/// backend imports, after the engine's own folder: `System32` then `PATH`
/// on Windows, `LD_LIBRARY_PATH` elsewhere, then on Linux the folders in
/// `/etc/ld.so.conf` and the default ones. The engine's own folder doesn't
/// count: installing a build clears its libraries.
fn system_lib_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let search = if cfg!(windows) {
        if let Some(root) = std::env::var_os("SystemRoot") {
            dirs.push(PathBuf::from(root).join("System32"));
        }
        "PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    if let Some(list) = std::env::var_os(search) {
        dirs.extend(std::env::split_paths(&list));
    }
    if cfg!(target_os = "linux") {
        dirs.extend(ld_so_conf_dirs(Path::new("/etc/ld.so.conf"), 4));
        dirs.extend(["/lib64", "/usr/lib64", "/lib", "/usr/lib"].map(PathBuf::from));
    }
    dirs
}

/// Library folders a loader config names, following `include` lines (whose
/// file name may hold one `*`) at most `depth` files deep.
fn ld_so_conf_dirs(conf: &Path, depth: u8) -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string(conf) else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some(pattern) = line
            .strip_prefix("include")
            .filter(|r| r.starts_with(char::is_whitespace))
        else {
            if line.starts_with('/') {
                dirs.push(PathBuf::from(line));
            }
            continue;
        };
        if depth == 0 {
            continue;
        }
        for pattern in pattern.split_whitespace() {
            let path = conf.parent().unwrap_or(Path::new("/")).join(pattern);
            for file in glob_file_name(&path) {
                dirs.extend(ld_so_conf_dirs(&file, depth - 1));
            }
        }
    }
    dirs
}

/// The files `path` names, where its last part may hold one `*`, in order.
fn glob_file_name(path: &Path) -> Vec<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let Some((start, end)) = name.split_once('*') else {
        return vec![path.to_path_buf()];
    };
    let mut files: Vec<PathBuf> = path
        .parent()
        .and_then(|dir| fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.len() >= start.len() + end.len() && n.starts_with(start) && n.ends_with(end)
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}

/// `name` (`hipblas.dll`) is where the loader finds it on this computer.
pub fn system_lib_found(name: &str) -> bool {
    system_lib_path(name).is_some()
}

/// The file the loader finds for `name` on this computer.
pub fn system_lib_path(name: &str) -> Option<PathBuf> {
    find_in_dirs(system_lib_dirs(), name)
}

/// Libraries the installed build in `{config}/bin` needs that `has_lib`
/// doesn't find, so its GPU backend can't load. Empty for the standard
/// build or no install.
fn missing_libs_for(config_dir: &Path, key: &str, has_lib: &dyn Fn(&str) -> bool) -> Vec<String> {
    if !server_path(config_dir).is_file() {
        return Vec::new();
    }
    let Some((m, _)) = own_engine_variant(config_dir).and_then(|v| variant_for_key(key, &v)) else {
        return Vec::new();
    };
    m.needs.into_iter().filter(|n| !has_lib(n)).collect()
}

/// [`missing_libs_for`] on this host. A build with missing libraries runs
/// every model on the CPU, so the app replaces it with the one
/// [`selected_manifest_for_host`] picks now.
pub fn missing_engine_libs(config_dir: &Path) -> Vec<String> {
    platform_key()
        .map(|key| missing_libs_for(config_dir, key, &system_lib_found))
        .unwrap_or_default()
}

/// Quiet status note for a selected engine variant (`"cuda"`, `"rocm"`).
pub fn engine_variant_note(variant: Option<&str>) -> Option<&'static str> {
    match variant {
        Some("cuda") => Some("Using CUDA engine for NVIDIA GPU"),
        Some("rocm") => Some("Using ROCm engine for AMD GPU"),
        _ => None,
    }
}

/// Automatically choose the faster CUDA/ROCm engine build for `key` when the
/// hardware probe qualifies and the computer has what it [`Manifest::needs`],
/// falling back to the standard manifest otherwise, along with the quiet
/// status note (no modal or Settings prompt).
pub fn selected_manifest_for(
    key: &str,
    gpus: &[crate::local_profile::Gpu],
    has_lib: &dyn Fn(&str) -> bool,
) -> Option<(Manifest, Option<&'static str>)> {
    if let Some(m) = faster_engine_for(key, gpus, has_lib) {
        let note = engine_variant_note(m.variant.as_deref());
        return Some((m, note));
    }
    manifest_for_key(key).map(|m| (m, None))
}

/// [`selected_manifest_for`] for this host platform.
pub fn selected_manifest_for_host(
    gpus: &[crate::local_profile::Gpu],
) -> Option<(Manifest, Option<&'static str>)> {
    selected_manifest_for(platform_key()?, gpus, &system_lib_found)
}

/// `560.94` → 560. `None` when the driver version is unknown.
fn driver_major(v: &str) -> Option<u32> {
    v.trim().split('.').next()?.parse().ok()
}

const ENGINE_MARK: &str = "engine.json";

#[derive(serde::Serialize, Deserialize)]
struct EngineMark {
    version: String,
    #[serde(default)]
    variant: Option<String>,
}

/// Which build sits in `{config}/bin`: `Some("cuda")` for the faster one,
/// `None` for the standard build or an install from before this was kept.
pub fn installed_variant(config_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(bin_dir(config_dir).join(ENGINE_MARK)).ok()?;
    serde_json::from_str::<EngineMark>(&text).ok()?.variant
}

/// Bytes already downloaded toward `manifest`, over all its archives.
pub fn partial_total(bin: &Path, manifest: &Manifest) -> Option<u64> {
    let n: u64 = manifest
        .assets()
        .filter_map(|a| partial_bytes(bin, a))
        .sum();
    (n > 0).then_some(n)
}

/// Every platform entry must be HTTPS and on the GitHub allowlist.
pub fn validate_manifest_urls() -> Result<(), String> {
    let file = parse_manifest()?;
    let variants = file
        .variants
        .iter()
        .flat_map(|(key, v)| v.assets.iter().map(move |a| (key, a)));
    for (key, asset) in file.platforms.iter().chain(variants) {
        runtime_download_url_ok(&asset.url).map_err(|e| format!("{key}: {e}"))?;
        if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{key}: sha256 must be 64 hex digits"));
        }
        if asset.archive_format().is_none() {
            return Err(format!("{key}: unknown archive format {}", asset.format));
        }
    }
    for (key, v) in &file.variants {
        if !file.platforms.contains_key(&v.platform) {
            return Err(format!("{key}: no standard build for {}", v.platform));
        }
        if v.assets.is_empty() {
            return Err(format!("{key}: no archives"));
        }
        let os = v.platform.split('-').next().unwrap_or_default();
        if let Some(bad) = v
            .needs
            .iter()
            .find(|n| n.contains(['/', '\\']) || !lib_for_os(n, os))
        {
            return Err(format!(
                "{key}: needs {bad}, which isn't a {os} library name"
            ));
        }
    }
    Ok(())
}

pub fn server_binary_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

pub fn bin_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("bin")
}

pub fn server_path(config_dir: &Path) -> PathBuf {
    bin_dir(config_dir).join(server_binary_name())
}

pub fn part_path_for_asset(bin: &Path, asset: &PlatformAsset) -> PathBuf {
    bin.join(format!("{}.part", asset.archive_file_name()))
}

pub fn partial_bytes(bin: &Path, asset: &PlatformAsset) -> Option<u64> {
    fs::metadata(part_path_for_asset(bin, asset))
        .ok()
        .map(|md| md.len())
        .filter(|n| *n > 0)
}

/// The app's own engine is in `{config}/bin` and its mark doesn't name a
/// build below [`ENGINE_FLOOR`]; an older one is downloaded again.
pub fn engine_installed(config_dir: &Path) -> bool {
    server_path(config_dir).is_file()
        && installed_version(config_dir).is_none_or(|v| engine_ok(&v).is_ok())
}

fn installed_version(config_dir: &Path) -> Option<String> {
    let text = fs::read_to_string(bin_dir(config_dir).join(ENGINE_MARK)).ok()?;
    Some(serde_json::from_str::<EngineMark>(&text).ok()?.version)
}

/// Build provenance from a real managed install marker, never the build
/// offered by the manifest when the executable's build is unknown.
pub fn marked_build(config_dir: &Path) -> Option<u32> {
    installed_version(config_dir).and_then(|v| engine_build(&v))
}

/// Build number of the installed engine under `config_dir` (from its mark
/// file, falling back to the host manifest's pinned build).
pub fn installed_build(config_dir: &Path) -> Option<u32> {
    installed_version(config_dir)
        .and_then(|v| engine_build(&v))
        .or_else(|| manifest_for_host().and_then(|m| engine_build(&m.version)))
}

fn read_mark(config_dir: &Path) -> Option<EngineMark> {
    let text = fs::read_to_string(bin_dir(config_dir).join(ENGINE_MARK)).ok()?;
    serde_json::from_str(&text).ok()
}

/// The build of the app's own engine, from `engine.json` or, for an unmarked
/// binary, from running it with `--version`.
pub fn own_engine_build(config_dir: &Path) -> Option<u32> {
    let binary = server_path(config_dir);
    if !binary.is_file() {
        return None;
    }
    if let Some(build) = installed_version(config_dir).and_then(|v| engine_build(&v)) {
        return Some(build);
    }
    type Probe = (Seen, u64, u64);
    static PROBED: std::sync::Mutex<Vec<(Probe, Option<u32>)>> = std::sync::Mutex::new(Vec::new());
    let md = fs::metadata(&binary).ok()?;
    #[cfg(unix)]
    let (ino, changed) = {
        use std::os::unix::fs::MetadataExt;
        (
            md.ino(),
            (md.ctime() as u64)
                .wrapping_mul(1_000_000_000)
                .wrapping_add(md.ctime_nsec() as u64),
        )
    };
    #[cfg(not(unix))]
    let (ino, changed) = (0, 0);
    let key: Probe = ((binary.clone(), md.len(), md.modified().ok()), ino, changed);
    let mut probed = PROBED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, build)) = probed.iter().find(|(k, _)| *k == key) {
        return *build;
    }
    let build = engine_build_for(&binary);
    probed.retain(|(k, _)| k.0 .0 != binary);
    probed.push((key, build));
    build
}

/// True when `{config}/bin` has the app's own `llama-server` below `pinned`
/// (a `bNNNNN` tag). PATH/env engines are left alone. Used to
/// background-upgrade without blocking chat.
pub fn own_engine_below_pin(config_dir: &Path, pinned: &str) -> bool {
    let Some(want) = engine_build(pinned) else {
        return false;
    };
    own_engine_build(config_dir).is_some_and(|have| have < want)
}

fn backend_name(variant: Option<&str>) -> Option<&str> {
    match variant {
        None | Some("") | Some("vulkan") | Some("metal") => None,
        other => other,
    }
}

/// The backend recorded for the app's own engine. Unmarked installs are
/// identified by the backend libraries beside the binary.
fn own_engine_variant(config_dir: &Path) -> Option<String> {
    if let Some(mark) = read_mark(config_dir) {
        return mark.variant;
    }
    let bin = bin_dir(config_dir);
    for (backend, names) in [
        ("rocm", ["ggml-hip", "ggml-rocm"]),
        ("cuda", ["ggml-cuda", "ggml-cuda"]),
    ] {
        let found = fs::read_dir(&bin)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                let path = entry.path();
                is_runtime_lib(&path)
                    && entry.file_name().to_str().is_some_and(|n| {
                        let n = n.strip_prefix("lib").unwrap_or(n);
                        names.iter().any(|name| n.starts_with(name))
                    })
            });
        if found {
            return Some(backend.to_string());
        }
    }
    None
}

/// True when the app's own engine was built for a different backend than
/// the one selected for this host.
pub fn own_engine_variant_mismatch(config_dir: &Path, manifest: &Manifest) -> bool {
    server_path(config_dir).is_file()
        && backend_name(own_engine_variant(config_dir).as_deref())
            != backend_name(manifest.variant.as_deref())
}

/// The replacement for the installed engine. A ROCm install whose host
/// libraries are missing falls back to the standard Vulkan build.
pub fn replacement_manifest(
    config_dir: &Path,
    selected: (Manifest, Option<&'static str>),
) -> (Manifest, Option<&'static str>) {
    replacement_manifest_with(config_dir, selected, &system_lib_found)
}

fn replacement_manifest_with(
    config_dir: &Path,
    selected: (Manifest, Option<&'static str>),
    has_lib: &dyn Fn(&str) -> bool,
) -> (Manifest, Option<&'static str>) {
    let key = &selected.0.platform_key;
    if server_path(config_dir).is_file()
        && own_engine_variant(config_dir).as_deref() == Some("rocm")
        && variant_for_key(key, "rocm").is_some_and(|(m, _)| m.needs.iter().any(|n| !has_lib(n)))
    {
        if let Some(vulkan) = manifest_for_key(key) {
            return (vulkan, None);
        }
    }
    selected
}

/// `llama-server` is available from env, `{config}/bin`, or `PATH`.
pub fn engine_binary_available(config_dir: &Path) -> bool {
    find_engine(config_dir).is_some()
}

/// The engine to run: `NYX_LLAMA_SERVER` / `GROKHUB_LLAMA_SERVER`, the app's own in
/// `{config}/bin`, then `PATH`. An engine from env or `PATH` is skipped when
/// its `--version` is below [`ENGINE_FLOOR`] (see [`refused_engine`]).
pub fn find_engine(config_dir: &Path) -> Option<PathBuf> {
    crate::brand::env_var_os_compat("NYX_LLAMA_SERVER", "GROKHUB_LLAMA_SERVER")
        .map(PathBuf::from)
        .filter(|p| p.is_file() && outside_engine_ok(p))
        .or_else(|| engine_installed(config_dir).then(|| server_path(config_dir)))
        .or_else(|| find_on_path(server_binary_name()).filter(|p| outside_engine_ok(p)))
}

/// Query the executable the launcher will actually select (environment,
/// managed install, or PATH). A manifest pin or stale install marker is
/// not evidence that this executable supports a newer model.
pub fn selected_engine_build(config_dir: &Path) -> Option<u32> {
    engine_build_for(&find_engine(config_dir)?)
}

fn engine_build_for(binary: &Path) -> Option<u32> {
    engine_build(&version_output(binary)?)
}

/// Oldest llama.cpp build the app runs: older builds load model files unsafely.
pub const ENGINE_FLOOR: u32 = 11_996;

/// `Ok` when `version` (a `bNNNNN` tag or `llama-server --version` output)
/// names build [`ENGINE_FLOOR`] or newer.
pub fn engine_ok(version: &str) -> Result<(), String> {
    match engine_build(version) {
        Some(b) if b >= ENGINE_FLOOR => Ok(()),
        Some(b) => Err(format!(
            "This llama.cpp build is b{b}; the app needs b{ENGINE_FLOOR} or newer for safe model loading."
        )),
        None => Err(format!(
            "This llama.cpp build doesn't say its version; the app needs b{ENGINE_FLOOR} or newer for safe model loading."
        )),
    }
}

/// The build number in a `bNNNNN` tag or in `--version` output, which reads
/// `version: 12963 (abc1234)` or `version: ... (build 12963, commit abc1234)`.
pub fn engine_build(text: &str) -> Option<u32> {
    let text = text.trim();
    if let Some(n) = text.strip_prefix('b').and_then(|n| n.parse().ok()) {
        return Some(n);
    }
    if let Some((_, rest)) = text.split_once("(build ") {
        return rest
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok();
    }
    let line = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("version: "))?;
    line.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

type Seen = (PathBuf, u64, Option<std::time::SystemTime>);
static CHECKED: std::sync::Mutex<Vec<(Seen, Result<(), String>)>> =
    std::sync::Mutex::new(Vec::new());
static REFUSED: std::sync::Mutex<Option<(PathBuf, String)>> = std::sync::Mutex::new(None);

/// The last engine from env or `PATH` skipped for its version, and why.
pub fn refused_engine() -> Option<(PathBuf, String)> {
    REFUSED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn outside_engine_ok(binary: &Path) -> bool {
    let out = check_engine(binary);
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    match out {
        Ok(()) => {
            if refused.as_ref().is_some_and(|(p, _)| p == binary) {
                *refused = None;
            }
            true
        }
        Err(why) => {
            *refused = Some((binary.to_path_buf(), why));
            false
        }
    }
}

/// Runs `binary --version` once per file (path, size and mtime) and checks
/// the build against [`ENGINE_FLOOR`].
pub fn check_engine(binary: &Path) -> Result<(), String> {
    let md = fs::metadata(binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let seen: Seen = (binary.to_path_buf(), md.len(), md.modified().ok());
    let mut checked = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, out)) = checked.iter().find(|(s, _)| *s == seen) {
        return out.clone();
    }
    let out = engine_ok(&version_output(binary).unwrap_or_default());
    checked.retain(|(s, _)| s.0 != seen.0);
    checked.push((seen, out.clone()));
    out
}

/// stdout and stderr of `binary --version` (llama.cpp prints it on stderr),
/// or `None` when it can't start or runs past ten seconds.
fn version_output(binary: &Path) -> Option<String> {
    use std::process::Stdio;
    let mut cmd = crate::proc_util::command(binary);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ];
    for pipe in pipes.into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.take(64 * 1024).read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }
    let limit = std::time::Duration::from_secs(10);
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < limit => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    for _ in 0..2 {
        let buf = rx
            .recv_timeout(limit.saturating_sub(start.elapsed()))
            .ok()?;
        text.push_str(&String::from_utf8_lossy(&buf));
        text.push('\n');
    }
    Some(text)
}

/// Bytes source for [`download_engine`].
pub trait Fetch {
    fn open(&self, url: &str, offset: u64) -> Result<model_download::Opened, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done { bytes: u64, server: PathBuf },
    Paused { done: u64 },
    Cancelled,
    BadChecksum,
    Failed(String),
}

const CHUNK: usize = 256 * 1024;

/// Download every pinned archive, verify each, extract `llama-server` (+ libs)
/// into `config_dir/bin`. The libraries already there are replaced, so a
/// switch between the standard and the CUDA build leaves no stale backend.
pub fn download_engine(
    config_dir: &Path,
    manifest: &Manifest,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Outcome {
    if let Err(e) = crate::offline::refuse() {
        return Outcome::Failed(e);
    }
    let bin = bin_dir(config_dir);
    if let Err(e) = fs::create_dir_all(&bin) {
        return Outcome::Failed(format!("Couldn't create {}: {e}", bin.display()));
    }
    let total = manifest.total_size();
    let mut base = 0u64;
    let mut parts = Vec::new();
    for asset in manifest.assets() {
        let mut each = |p: Progress| {
            on(match p {
                Progress::Bytes { done, .. } => Progress::Bytes {
                    done: base + done,
                    total: Some(total),
                },
                other => other,
            })
        };
        match fetch_asset(&bin, asset, fetch, ctl, &mut each) {
            Ok(part) => parts.push(part),
            Err(Outcome::Paused { done }) => return Outcome::Paused { done: base + done },
            Err(out) => return out,
        }
        base += asset.size;
    }
    let remove_parts = |parts: &[PathBuf]| {
        for p in parts {
            let _ = fs::remove_file(p);
        }
    };
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    // A linked bin folder keeps its staging folder on the same filesystem.
    let staging_parent = if fs::symlink_metadata(&bin).is_ok_and(|m| m.file_type().is_symlink()) {
        fs::canonicalize(&bin)
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| config_dir.to_path_buf())
    } else {
        config_dir.to_path_buf()
    };
    let staging = loop {
        let candidate = staging_parent.join(format!(
            ".engine-extract-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                remove_parts(&parts);
                return Outcome::Failed(format!("Couldn't create {}: {e}", candidate.display()));
            }
        }
    };
    let mut keep_backup = false;
    let result = (|| {
        let mut trees = Vec::new();
        for (i, (asset, part)) in manifest.assets().zip(&parts).enumerate() {
            let fmt = asset
                .archive_format()
                .ok_or_else(|| "unknown engine archive format".to_string())?;
            let tree = staging.join(i.to_string());
            extract_archive(part, fmt, &tree)?;
            trees.push(tree);
        }
        let server_src = find_server_in_tree(&trees[0], server_binary_name())
            .ok_or_else(|| "The engine archive did not contain llama-server.".to_string())?;
        let ready = staging.join("ready");
        let dest_new = ready.join(server_binary_name());
        install_server_and_libs(&server_src, &dest_new)?;
        for tree in &trees[1..] {
            install_libs_from_tree(tree, &ready)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest_new, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("Couldn't set permissions on {}: {e}", dest_new.display()))?;
        }
        let mark = EngineMark {
            version: manifest.version.clone(),
            variant: manifest.variant.clone(),
        };
        let mark_path = ready.join(ENGINE_MARK);
        let text = serde_json::to_string(&mark)
            .map_err(|e| format!("Couldn't write {ENGINE_MARK}: {e}"))?;
        fs::write(&mark_path, text)
            .map_err(|e| format!("Couldn't write {}: {e}", bin.join(ENGINE_MARK).display()))?;
        static SWAP: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _swap = SWAP.lock().unwrap_or_else(|e| e.into_inner());
        swap_engine(&bin, &ready, &staging.join("backup"), &mut |from, to| {
            fs::rename(from, to)
        })
        .map_err(|e| {
            keep_backup = e.keep_backup;
            e.message
        })
    })();
    remove_parts(&parts);
    if !keep_backup {
        let _ = fs::remove_dir_all(&staging);
    }
    match result {
        Ok(()) => Outcome::Done {
            bytes: total,
            server: server_path(config_dir),
        },
        Err(e) => Outcome::Failed(e),
    }
}

struct SwapError {
    message: String,
    keep_backup: bool,
}

enum Moved {
    Saved(std::ffi::OsString),
    Installed(std::ffi::OsString),
}

/// Replace only the engine's files: `{config}/bin` also holds other tools.
fn swap_engine(
    bin: &Path,
    ready: &Path,
    backup: &Path,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), SwapError> {
    let unchanged = |message: String| SwapError {
        message,
        keep_backup: false,
    };
    let names = |dir: &Path| -> Result<Vec<std::ffi::OsString>, SwapError> {
        let entries = fs::read_dir(dir)
            .and_then(|it| {
                it.map(|e| e.map(|e| e.file_name()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| unchanged(format!("Couldn't read {}: {e}", dir.display())))?;
        Ok(entries)
    };
    let mut incoming = names(ready)?;
    // The marker goes in last, after the binary and its libraries.
    incoming.sort_by_key(|n| {
        if n == ENGINE_MARK {
            2
        } else if n == server_binary_name() {
            1
        } else {
            0
        }
    });
    let mut outgoing = Vec::new();
    for name in names(bin)? {
        let path = bin.join(&name);
        let engine_file = name == server_binary_name() || name == ENGINE_MARK;
        let old_lib = path.is_file() && is_runtime_lib(&path);
        if engine_file || old_lib || incoming.contains(&name) {
            let md = fs::symlink_metadata(&path)
                .map_err(|e| unchanged(format!("Couldn't read {}: {e}", path.display())))?;
            if md.is_dir() {
                return Err(unchanged(format!(
                    "Couldn't write {}: it is a folder.",
                    path.display()
                )));
            }
            outgoing.push(name);
        }
    }
    fs::create_dir(backup)
        .map_err(|e| unchanged(format!("Couldn't create {}: {e}", backup.display())))?;

    let mut moved = Vec::new();
    let mut apply = || -> Result<(), String> {
        for name in &outgoing {
            let from = bin.join(name);
            rename(&from, &backup.join(name))
                .map_err(|e| format!("Couldn't move {}: {e}", from.display()))?;
            moved.push(Moved::Saved(name.clone()));
        }
        for name in &incoming {
            let to = bin.join(name);
            rename(&ready.join(name), &to)
                .map_err(|e| format!("Couldn't install {}: {e}", to.display()))?;
            moved.push(Moved::Installed(name.clone()));
        }
        Ok(())
    };
    let Err(mut message) = apply() else {
        return Ok(());
    };
    let mut keep_backup = false;
    for change in moved.iter().rev() {
        let restored = match change {
            Moved::Installed(name) => fs::remove_file(bin.join(name)),
            Moved::Saved(name) => fs::rename(backup.join(name), bin.join(name)),
        };
        if let Err(e) = restored {
            keep_backup = true;
            message.push_str(&format!("; couldn't restore the previous engine: {e}"));
        }
    }
    if keep_backup {
        message.push_str(&format!("; previous files are in {}", backup.display()));
    }
    Err(SwapError {
        message,
        keep_backup,
    })
}

/// Download one archive into its `.part` file and check its SHA-256. A part
/// that is already whole is only checked, never asked for again.
pub(crate) fn fetch_asset(
    bin: &Path,
    asset: &PlatformAsset,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<PathBuf, Outcome> {
    let want = asset.sha256.to_ascii_lowercase();
    let part = part_path_for_asset(bin, asset);
    let have = partial_bytes(bin, asset).unwrap_or(0);
    if asset.size > 0 && have >= asset.size {
        on(Progress::Bytes {
            done: have,
            total: Some(asset.size),
        });
    } else {
        stream_asset(asset, &part, have, fetch, ctl, on)?;
    }
    on(Progress::Verifying);
    match sha256_file(&part) {
        Ok(got) if got == want => Ok(part),
        Ok(_) => {
            let _ = fs::remove_file(&part);
            Err(Outcome::BadChecksum)
        }
        Err(e) => Err(Outcome::Failed(format!(
            "Couldn't check {}: {e}",
            part.display()
        ))),
    }
}

fn stream_asset(
    asset: &PlatformAsset,
    part: &Path,
    have: u64,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<u64, Outcome> {
    let (mut body, start, total) = fetch
        .open(&asset.url, have)
        .map_err(|e| Outcome::Failed(format!("Couldn't download the engine: {e}")))?;
    let mut out = if start == 0 {
        File::create(part)
    } else {
        OpenOptions::new().append(true).open(part)
    }
    .map_err(|e| Outcome::Failed(format!("Couldn't write {}: {e}", part.display())))?;
    let mut done = start;
    on(Progress::Bytes { done, total });
    let mut buf = vec![0u8; CHUNK];
    loop {
        if ctl.paused() {
            return Err(Outcome::Paused { done });
        }
        if ctl.cancelled() {
            drop(out);
            let _ = fs::remove_file(part);
            return Err(Outcome::Cancelled);
        }
        let n = match body.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(Outcome::Failed(format!("The engine download stopped: {e}"))),
        };
        out.write_all(&buf[..n])
            .map_err(|e| Outcome::Failed(format!("Couldn't write {}: {e}", part.display())))?;
        done += n as u64;
        on(Progress::Bytes { done, total });
    }
    out.flush()
        .map_err(|e| Outcome::Failed(format!("Couldn't write {}: {e}", part.display())))?;
    if total.is_some_and(|t| done < t) {
        return Err(Outcome::Failed(format!(
            "The engine download ended early ({done} of {} bytes).",
            total.unwrap_or(0)
        )));
    }
    Ok(done)
}

/// Copy every runtime library anywhere under `tree` into `bin` (a runtime
/// archive may keep them in a top folder of its own).
fn install_libs_from_tree(tree: &Path, bin: &Path) -> Result<(), String> {
    let mut stack = vec![tree.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() && is_runtime_lib(&path) {
                let name = entry.file_name();
                fs::copy(&path, bin.join(&name))
                    .map_err(|e| format!("copy {}: {e}", name.to_string_lossy()))?;
            }
        }
    }
    Ok(())
}

fn install_server_and_libs(server_src: &Path, dest_new: &Path) -> Result<(), String> {
    let parent = server_src
        .parent()
        .ok_or_else(|| "engine layout is invalid".to_string())?;
    if let Some(dir) = dest_new.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::copy(server_src, dest_new).map_err(|e| format!("copy llama-server: {e}"))?;
    for entry in fs::read_dir(parent).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if !is_runtime_lib(&path) {
            continue;
        }
        let name = entry.file_name();
        let label = name.to_string_lossy();
        let into = dest_new
            .parent()
            .ok_or_else(|| "engine layout is invalid".to_string())?
            .join(&name);
        fs::copy(&path, &into).map_err(|e| format!("copy {label}: {e}"))?;
    }
    Ok(())
}

fn is_runtime_lib(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    lib_for_os(name, std::env::consts::OS)
}

/// The engine's shared libraries: `.dll` on Windows, `.dylib` on macOS
/// (the server finds them through `@loader_path`), `.so*` elsewhere.
fn lib_for_os(name: &str, os: &str) -> bool {
    match os {
        "windows" => name.ends_with(".dll"),
        "macos" => name.ends_with(".dylib"),
        _ => name.contains(".so"),
    }
}

fn find_server_in_tree(root: &Path, name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|n| n == name) {
                return Some(path);
            }
        }
    }
    None
}

fn safe_join(base: &Path, entry: &Path) -> Option<PathBuf> {
    if entry.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some(base.join(entry))
}

pub(crate) fn extract_archive(
    archive: &Path,
    fmt: ArchiveFormat,
    into: &Path,
) -> Result<(), String> {
    fs::create_dir_all(into).map_err(|e| e.to_string())?;
    match fmt {
        ArchiveFormat::TarGz => extract_tar_gz(archive, into),
        ArchiveFormat::TarBz2 => {
            let file = File::open(archive).map_err(|e| e.to_string())?;
            extract_tar(bzip2::read::BzDecoder::new(file), into)
        }
        ArchiveFormat::Zip => extract_zip(archive, into),
        ArchiveFormat::AppImage => {
            let name = archive
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new("app.AppImage"));
            let dest = into.join(name);
            fs::copy(archive, &dest).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dest, fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
    }
}

/// Linux builds ship `libllama.so.0 -> libllama.so.0.6.0` symlinks. Each
/// link becomes a copy of its target (a bare name in the same folder), so
/// nothing points outside the extract folder and the loader finds real files.
fn extract_tar_gz(archive: &Path, into: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| e.to_string())?;
    extract_tar(GzDecoder::new(file), into)
}

fn extract_tar(decoder: impl Read, into: &Path) -> Result<(), String> {
    let mut tar = tar::Archive::new(decoder);
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    for entry in tar.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path().map_err(|e| e.to_string())?;
        let Some(dest) = safe_join(into, path.as_ref()) else {
            return Err("engine archive path escapes the extract folder".into());
        };
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            let target = entry
                .link_name()
                .map_err(|e| e.to_string())?
                .and_then(|t| t.file_name().map(|n| n.to_string_lossy().into_owned()));
            if let Some(name) = target {
                links.push((dest, name));
            }
        } else if kind.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else if !kind.is_file() {
            continue;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }
    copy_links(&links)
}

/// Copy each link's target over it; a chain resolves over a few passes.
fn copy_links(links: &[(PathBuf, String)]) -> Result<(), String> {
    let mut left: Vec<&(PathBuf, String)> = links.iter().collect();
    while !left.is_empty() {
        let before = left.len();
        left.retain(|(dest, name)| {
            let Some(src) = dest.parent().map(|d| d.join(name)) else {
                return false;
            };
            if !src.is_file() {
                return true;
            }
            fs::copy(&src, dest).is_err()
        });
        if left.len() == before {
            let names: Vec<String> = left.iter().map(|(_, n)| n.clone()).collect();
            return Err(format!(
                "the engine archive links to files it doesn't contain: {}",
                names.join(", ")
            ));
        }
    }
    Ok(())
}

fn extract_zip(archive: &Path, into: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        let enclosed = entry
            .enclosed_name()
            .ok_or_else(|| "engine archive path escapes the extract folder".to_string())?;
        let dest = into.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Find `llama-server` on `PATH` when env/config installs are absent.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    find_in_dirs(std::env::split_paths(&paths), name)
}

/// The first `dir/name` that is a file. An empty or relative entry would mean
/// whatever folder Nyx Agent was started from, so only absolute folders count.
fn find_in_dirs(dirs: impl IntoIterator<Item = PathBuf>, name: &str) -> Option<PathBuf> {
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::Mutex;

    #[test]
    fn offline_only_still_shows_the_pinned_engine() {
        let _off = crate::offline::force_for_thread(true);
        assert_eq!(
            manifest_for_key("linux-x86_64").map(|m| m.version),
            Some("b13695".to_string())
        );
        assert_eq!(
            variant_for_key("linux-x86_64", "cuda").map(|(m, _)| m.version),
            Some("b13695".to_string())
        );
        // Downloading it is still refused.
        let m = manifest_for_key("linux-x86_64").unwrap();
        let dir = std::env::temp_dir().join(format!("gh-rt-offline-{}", std::process::id()));
        let srv = FakeServer::new(b"never sent");
        let out = download_engine(&dir, &m, &srv, &Control::default(), &mut |_| {});
        assert_eq!(
            out,
            Outcome::Failed(crate::offline::OFFLINE_MSG.to_string())
        );
        assert!(srv.urls.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn manifest_parses_and_every_url_is_https_and_allowlisted() {
        validate_manifest_urls().expect("manifest");
        let m = manifest_for_key("linux-x86_64").expect("linux asset");
        assert_eq!(m.version, "b13695");
        assert!(m.asset.url.starts_with("https://github.com/"));
        assert_eq!(m.asset.size, 29_510_294);
        // x86_64 gets the Vulkan build (GPU when a driver loads, CPU otherwise).
        assert_eq!(
            m.asset.archive_file_name(),
            "llama-b13695-bin-ubuntu-vulkan-x64.tar.gz"
        );
        let w = manifest_for_key("windows-x86_64").expect("windows asset");
        assert_eq!(
            w.asset.archive_file_name(),
            "llama-b13695-bin-win-vulkan-x64.zip"
        );
        assert_eq!(w.asset.size, 31_177_365);
        // Arm gets the Vulkan builds too; Apple Silicon gets Metal; Intel Mac
        // stays on b12977 (no macos-x64 asset since b13368).
        let names: Vec<String> = [
            "linux-aarch64",
            "windows-aarch64",
            "macos-aarch64",
            "macos-x86_64",
        ]
        .iter()
        .map(|k| manifest_for_key(k).expect(k).asset.archive_file_name())
        .collect();
        assert_eq!(
            names,
            [
                "llama-b13695-bin-ubuntu-vulkan-arm64.tar.gz",
                "llama-b13695-bin-win-vulkan-arm64.zip",
                "llama-b13695-bin-macos-arm64.tar.gz",
                "llama-b12977-bin-macos-x64.tar.gz",
            ]
        );
    }

    #[test]
    fn every_platform_and_variant_is_pinned_to_the_b13695_release_files() {
        for (key, version, file) in [
            (
                "windows-x86_64",
                "b13695",
                "llama-b13695-bin-win-vulkan-x64.zip",
            ),
            (
                "windows-aarch64",
                "b13695",
                "llama-b13695-bin-win-vulkan-arm64.zip",
            ),
            (
                "linux-x86_64",
                "b13695",
                "llama-b13695-bin-ubuntu-vulkan-x64.tar.gz",
            ),
            (
                "linux-aarch64",
                "b13695",
                "llama-b13695-bin-ubuntu-vulkan-arm64.tar.gz",
            ),
            (
                "macos-aarch64",
                "b13695",
                "llama-b13695-bin-macos-arm64.tar.gz",
            ),
            (
                "macos-x86_64",
                "b12977",
                "llama-b12977-bin-macos-x64.tar.gz",
            ),
        ] {
            let m = manifest_for_key(key).expect(key);
            assert_eq!(m.version, version, "{key}");
            assert_eq!(m.asset.archive_file_name(), file, "{key}");
            assert_eq!(
                m.asset.url,
                format!("https://github.com/ggml-org/llama.cpp/releases/download/{version}/{file}")
            );
        }
        for (key, backend, files) in [
            (
                "windows-x86_64",
                "cuda",
                vec![
                    "llama-b13695-bin-win-cuda-12.4-x64.zip",
                    "cudart-llama-bin-win-cuda-12.4-x64.zip",
                ],
            ),
            (
                "linux-x86_64",
                "cuda",
                vec![
                    "llama-b13695-bin-ubuntu-cuda-12.8-x64.tar.gz",
                    "cudart-llama-b13695-bin-ubuntu-cuda-12.8-x64.tar.gz",
                ],
            ),
            (
                "windows-x86_64",
                "rocm",
                vec!["llama-b13695-bin-win-rocm-10.0-x64.zip"],
            ),
        ] {
            let (m, _) = variant_for_key(key, backend).expect(backend);
            assert_eq!(m.version, "b13695", "{key} {backend}");
            let names: Vec<String> = m.assets().map(|a| a.archive_file_name()).collect();
            assert_eq!(names, files, "{key} {backend}");
        }
    }

    #[test]
    fn intel_mac_keeps_an_explicit_b12977_pin() {
        let m = manifest_for_key("macos-x86_64").expect("macos-x86_64");
        assert_eq!(m.version, "b12977");
        assert_eq!(m.asset.version.as_deref(), Some("b12977"));
        assert_eq!(m.asset.size, 12_780_508);
        assert_eq!(
            m.asset.sha256,
            "3c8fd1a9910907f13bb47481499222bad2ad47d23772347cb1c16663ace83a0f"
        );
        let global = parse_manifest().expect("manifest").version;
        assert_eq!(global, "b13695");
        assert_ne!(m.version, global);
    }

    #[test]
    fn own_engine_below_pin_detects_an_older_mark() {
        let dir = tmp("below-pin");
        fs::create_dir_all(bin_dir(&dir)).unwrap();
        fs::write(server_path(&dir), b"x").unwrap();
        assert!(
            !own_engine_below_pin(&dir, "b13368"),
            "an unmarked binary that reports no version is left alone"
        );
        let mark = |v: &str| {
            fs::write(
                bin_dir(&dir).join(ENGINE_MARK),
                format!("{{\"version\":\"{v}\"}}"),
            )
            .unwrap()
        };
        mark("b12977");
        assert!(own_engine_below_pin(&dir, "b13368"));
        assert!(!own_engine_below_pin(&dir, "b12977"));
        mark("b13368");
        assert!(!own_engine_below_pin(&dir, "b13368"));
        mark("b11995");
        assert!(own_engine_below_pin(&dir, "b13368"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn engines_below_b11996_are_refused_with_a_plain_reason() {
        assert_eq!(ENGINE_FLOOR, 11_996);
        assert_eq!(
            engine_ok("b11995"),
            Err("This llama.cpp build is b11995; the app needs b11996 or newer for safe model loading.".to_string())
        );
        assert_eq!(engine_ok("b11996"), Ok(()));
        assert_eq!(engine_ok("b13368"), Ok(()));
        assert_eq!(
            engine_ok(&manifest_for_host().map_or("b13368".into(), |m| m.version)),
            Ok(())
        );
        // What `llama-server --version` prints, old and new layouts.
        assert_eq!(
            engine_ok("version: 0.0.12963 (build 12963, commit 1a2b3c4)\nbuilt with GNU 13.3.0 for Linux x86_64"),
            Ok(())
        );
        assert_eq!(
            engine_ok("\nversion: 4040 (7e1f2a3)\nbuilt with cc for x86_64-linux-gnu"),
            Err("This llama.cpp build is b4040; the app needs b11996 or newer for safe model loading.".to_string())
        );
        assert_eq!(
            engine_ok(""),
            Err("This llama.cpp build doesn't say its version; the app needs b11996 or newer for safe model loading.".to_string())
        );
    }

    #[test]
    fn an_own_engine_marked_below_the_floor_counts_as_not_installed() {
        let dir = tmp("old-engine");
        fs::create_dir_all(bin_dir(&dir)).unwrap();
        fs::write(server_path(&dir), b"x").unwrap();
        assert!(engine_installed(&dir), "an engine with no mark is kept");
        let mark = |v: &str| {
            fs::write(
                bin_dir(&dir).join(ENGINE_MARK),
                format!("{{\"version\":\"{v}\"}}"),
            )
            .unwrap()
        };
        mark("b11602");
        assert!(!engine_installed(&dir));
        assert_eq!(find_engine(&dir).filter(|p| p.starts_with(&dir)), None);
        mark("b13368");
        assert!(engine_installed(&dir));
        assert!(find_engine(&dir).is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    fn fake_engine(dir: &Path, stderr_line: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(dir).unwrap();
        let p = dir.join("llama-server");
        fs::write(
            &p,
            format!("#!/bin/sh\necho '{stderr_line}' >&2\necho 'built with cc for x86_64' >&2\n"),
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn an_outside_engine_is_checked_by_its_version_output() {
        let old = fake_engine(&tmp("outside-old"), "version: 1 (build 11995, commit abc)");
        assert_eq!(
            check_engine(&old),
            Err("This llama.cpp build is b11995; the app needs b11996 or newer for safe model loading.".to_string())
        );
        assert!(!outside_engine_ok(&old));
        assert_eq!(
            refused_engine(),
            Some((old.clone(), "This llama.cpp build is b11995; the app needs b11996 or newer for safe model loading.".to_string()))
        );
        let new = fake_engine(&tmp("outside-new"), "version: 1 (build 12963, commit abc)");
        assert_eq!(check_engine(&new), Ok(()));
        // Updated in place to a new enough build, it's no longer skipped.
        fake_engine(
            old.parent().unwrap(),
            "version: 1 (build 12963, commit abc)",
        );
        assert!(outside_engine_ok(&old));
        assert_eq!(refused_engine(), None);
        let _ = fs::remove_dir_all(old.parent().unwrap());
        let _ = fs::remove_dir_all(new.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn actual_engine_build_uses_executable_output_not_an_install_mark() {
        let dir = tmp("replacement-engine-build");
        let binary = fake_engine(&dir, "version: 1 (build 13559, commit abc)");
        assert_eq!(engine_build_for(&binary), Some(13_559));
        fake_engine(&dir, "version: 1 (build 13560, commit abc)");
        assert_eq!(engine_build_for(&binary), Some(13_560));
        fake_engine(&dir, "unknown");
        assert_eq!(engine_build_for(&binary), None);
        assert_eq!(engine_build_for(&dir.join("missing")), None);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn every_supported_os_and_arch_has_a_pinned_engine() {
        let file = parse_manifest().expect("manifest");
        for key in [
            "linux-x86_64",
            "linux-aarch64",
            "windows-x86_64",
            "windows-aarch64",
            "macos-aarch64",
            "macos-x86_64",
        ] {
            assert!(file.platforms.contains_key(key), "{key} has no engine");
            assert!(manifest_for_key(key).is_some(), "{key} is not usable");
        }
        if let Some(key) = platform_key() {
            assert!(manifest_for_key(key).is_some(), "this host: {key}");
        }
    }

    #[test]
    fn each_os_installs_its_own_kind_of_library() {
        assert!(lib_for_os("libggml-metal.0.28.0.dylib", "macos"));
        assert!(lib_for_os("libllama.0.dylib", "macos"));
        assert!(!lib_for_os("llama-server", "macos"));
        assert!(!lib_for_os("LICENSE", "macos"));
        assert!(lib_for_os("ggml-vulkan.dll", "windows"));
        assert!(!lib_for_os("libggml.dylib", "windows"));
        assert!(lib_for_os("libggml-vulkan.so", "linux"));
        assert!(lib_for_os("libllama.so.0.8.0", "linux"));
        assert!(!lib_for_os("ggml.dll", "linux"));
    }

    struct FakeServer {
        body: Vec<u8>,
        /// Other archives by URL; anything else gets `body`.
        more: Vec<(String, Vec<u8>)>,
        ranges: bool,
        opens: Mutex<Vec<u64>>,
        urls: Mutex<Vec<String>>,
    }

    impl FakeServer {
        fn new(body: &[u8]) -> Self {
            Self {
                body: body.to_vec(),
                more: Vec::new(),
                ranges: true,
                opens: Mutex::new(Vec::new()),
                urls: Mutex::new(Vec::new()),
            }
        }
    }

    impl Fetch for FakeServer {
        fn open(&self, url: &str, offset: u64) -> Result<model_download::Opened, String> {
            self.opens.lock().unwrap().push(offset);
            self.urls.lock().unwrap().push(url.to_string());
            let body = self
                .more
                .iter()
                .find(|(u, _)| u == url)
                .map(|(_, b)| b)
                .unwrap_or(&self.body);
            let start = if self.ranges { offset as usize } else { 0 };
            let total = Some(body.len() as u64);
            Ok((
                Box::new(Cursor::new(body[start..].to_vec())),
                start as u64,
                total,
            ))
        }
    }

    fn tiny_zip_with_server() -> Vec<u8> {
        let name = server_binary_name();
        let mut buf = Vec::new();
        {
            use std::io::Write;
            use zip::write::SimpleFileOptions;
            use zip::write::ZipWriter;
            use zip::CompressionMethod;
            let mut zip = ZipWriter::new(std::io::Cursor::new(&mut buf));
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file(format!("bin/{name}"), options).unwrap();
            zip.write_all(b"fake-server").unwrap();
            if cfg!(windows) {
                zip.start_file("bin/ggml.dll", options).unwrap();
                zip.write_all(b"fake-dll").unwrap();
            }
            zip.finish().unwrap();
        }
        buf
    }

    fn tiny_tgz_with_server() -> Vec<u8> {
        let mut inner = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut inner);
            let data = b"fake-server";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, server_binary_name(), &data[..])
                .unwrap();
            builder.finish().unwrap();
        }
        let mut enc = Vec::new();
        {
            use std::io::Write;
            let mut gz = flate2::write::GzEncoder::new(&mut enc, flate2::Compression::default());
            gz.write_all(&inner).unwrap();
            gz.finish().unwrap();
        }
        enc
    }

    fn tgz_with_lib_links() -> Vec<u8> {
        let mut inner = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut inner);
            let mut file = |name: &str, data: &[u8]| {
                let mut h = tar::Header::new_gnu();
                h.set_size(data.len() as u64);
                h.set_mode(0o755);
                h.set_cksum();
                builder
                    .append_data(&mut h, format!("llama-b0/{name}"), data)
                    .unwrap();
            };
            file(server_binary_name(), b"fake-server");
            file("libllama.so.0.6.0", b"real-lib");
            // Links listed before and after their targets, as release tarballs do.
            for (link, target) in [
                ("libllama.so", "libllama.so.0"),
                ("libllama.so.0", "libllama.so.0.6.0"),
            ] {
                let mut h = tar::Header::new_gnu();
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                h.set_cksum();
                builder
                    .append_link(&mut h, format!("llama-b0/{link}"), target)
                    .unwrap();
            }
            builder.finish().unwrap();
        }
        let mut enc = Vec::new();
        {
            use std::io::Write;
            let mut gz = flate2::write::GzEncoder::new(&mut enc, flate2::Compression::default());
            gz.write_all(&inner).unwrap();
            gz.finish().unwrap();
        }
        enc
    }

    #[test]
    fn linked_libraries_install_as_real_files_not_empty_ones() {
        let body = tgz_with_lib_links();
        let dir = tmp("links");
        let cfg = dir.join("cfg");
        let manifest = test_manifest(&body, ArchiveFormat::TarGz);
        let out = download_engine(
            &cfg,
            &manifest,
            &FakeServer::new(&body),
            &Control::default(),
            &mut |_| {},
        );
        assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        if !cfg!(windows) {
            for name in ["libllama.so", "libllama.so.0", "libllama.so.0.6.0"] {
                assert_eq!(
                    fs::read(bin_dir(&cfg).join(name)).unwrap(),
                    b"real-lib",
                    "{name}"
                );
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_to_a_missing_file_fails_the_install() {
        let dir = tmp("deadlink");
        fs::create_dir_all(&dir).unwrap();
        let err = copy_links(&[(dir.join("libx.so.0"), "libx.so.0.1".into())]).unwrap_err();
        assert_eq!(
            err,
            "the engine archive links to files it doesn't contain: libx.so.0.1"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn test_manifest(body: &[u8], fmt: ArchiveFormat) -> Manifest {
        let format = match fmt {
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::TarBz2 => "tar.bz2",
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::AppImage => "appimage",
        };
        Manifest {
            version: "test".into(),
            platform_key: "test".into(),
            asset: PlatformAsset {
                url: "https://github.com/ggml-org/llama.cpp/releases/download/b0/fake.bin".into(),
                size: body.len() as u64,
                sha256: model_download::sha256_hex(body),
                format: format.into(),
                version: None,
            },
            extras: Vec::new(),
            variant: None,
            needs: Vec::new(),
        }
    }

    /// A tar.gz of `(path, bytes)` files.
    fn tgz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut inner = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut inner);
            for (name, data) in files {
                let mut h = tar::Header::new_gnu();
                h.set_size(data.len() as u64);
                h.set_mode(0o755);
                h.set_cksum();
                builder.append_data(&mut h, name, *data).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut enc = Vec::new();
        {
            use std::io::Write;
            let mut gz = flate2::write::GzEncoder::new(&mut enc, flate2::Compression::default());
            gz.write_all(&inner).unwrap();
            gz.finish().unwrap();
        }
        enc
    }

    fn lib(stem: &str) -> String {
        if cfg!(windows) {
            format!("{stem}.dll")
        } else if cfg!(target_os = "macos") {
            format!("lib{stem}.dylib")
        } else {
            format!("lib{stem}.so")
        }
    }

    fn asset_for(name: &str, body: &[u8]) -> PlatformAsset {
        PlatformAsset {
            url: format!("https://github.com/ggml-org/llama.cpp/releases/download/b0/{name}"),
            size: body.len() as u64,
            sha256: model_download::sha256_hex(body),
            format: "tar.gz".into(),
            version: None,
        }
    }

    /// The CUDA build's shape: the server archive, then a runtime archive
    /// whose libraries sit in a folder of their own.
    fn cuda_like() -> (Manifest, FakeServer) {
        let server = server_binary_name();
        let main = tgz(&[
            (&format!("llama-b0/{server}"), b"cuda-server"),
            (&format!("llama-b0/{}", lib("ggml-cuda")), b"cuda-backend"),
        ]);
        let rt = tgz(&[(&format!("cudart-b0/{}", lib("cudart")), b"cuda-runtime")]);
        let main_asset = asset_for("main.tar.gz", &main);
        let rt_asset = asset_for("cudart.tar.gz", &rt);
        let mut srv = FakeServer::new(&main);
        srv.more.push((rt_asset.url.clone(), rt));
        let m = Manifest {
            version: "b0".into(),
            platform_key: "test".into(),
            asset: main_asset,
            extras: vec![rt_asset],
            variant: Some("cuda".into()),
            needs: Vec::new(),
        };
        (m, srv)
    }

    #[test]
    fn the_cuda_build_installs_its_runtime_beside_the_server_and_drops_the_old_backend() {
        let dir = tmp("cuda");
        let cfg = dir.join("cfg");
        fs::create_dir_all(bin_dir(&cfg)).unwrap();
        let old = bin_dir(&cfg).join(lib("ggml-vulkan"));
        fs::write(&old, b"old-backend").unwrap();
        let (m, srv) = cuda_like();
        let mut seen = Vec::new();
        let out = download_engine(&cfg, &m, &srv, &Control::default(), &mut |p| {
            if let Progress::Bytes { done, total } = p {
                seen.push((done, total));
            }
        });
        assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        let bin = bin_dir(&cfg);
        assert_eq!(fs::read(server_path(&cfg)).unwrap(), b"cuda-server");
        assert_eq!(
            fs::read(bin.join(lib("ggml-cuda"))).unwrap(),
            b"cuda-backend"
        );
        assert_eq!(fs::read(bin.join(lib("cudart"))).unwrap(), b"cuda-runtime");
        assert!(!old.exists(), "a stale backend would load beside CUDA");
        assert_eq!(installed_variant(&cfg).as_deref(), Some("cuda"));
        // Progress counts the whole install, and only goes up.
        let total = m.total_size();
        assert!(seen.iter().all(|(_, t)| *t == Some(total)), "{seen:?}");
        assert_eq!(seen.last().map(|(d, _)| *d), Some(total));
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "{seen:?}");
        assert!(partial_total(&bin, &m).is_none(), "parts are cleaned up");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_whole_archive_is_not_asked_for_again_on_resume() {
        let dir = tmp("cuda-resume");
        let cfg = dir.join("cfg");
        let (m, srv) = cuda_like();
        let bin = bin_dir(&cfg);
        fs::create_dir_all(&bin).unwrap();
        // The first archive finished before a pause.
        fs::write(part_path_for_asset(&bin, &m.asset), &srv.body).unwrap();
        assert_eq!(partial_total(&bin, &m), Some(m.asset.size));
        let out = download_engine(&cfg, &m, &srv, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        assert_eq!(*srv.urls.lock().unwrap(), vec![m.extras[0].url.clone()]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_standard_build_marks_no_variant() {
        let body = tiny_tgz_with_server();
        let dir = tmp("plain-mark");
        let cfg = dir.join("cfg");
        let m = test_manifest(&body, ArchiveFormat::TarGz);
        let out = download_engine(
            &cfg,
            &m,
            &FakeServer::new(&body),
            &Control::default(),
            &mut |_| {},
        );
        assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        assert_eq!(installed_variant(&cfg), None);
        let _ = fs::remove_dir_all(&dir);
    }

    fn gpu(vendor: crate::local_profile::GpuVendor, driver: &str) -> crate::local_profile::Gpu {
        crate::local_profile::Gpu {
            vendor,
            name: "card".into(),
            vram_mb: 8192,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: driver.into(),
            device_id: None,
            gfx: None,
        }
    }

    /// A computer with the AMD HIP SDK's libraries on its loader path.
    fn hip_sdk(_: &str) -> bool {
        true
    }

    /// A computer with only the GPU driver.
    fn driver_only(_: &str) -> bool {
        false
    }

    #[test]
    fn the_cuda_build_is_offered_only_for_an_nvidia_card_with_a_new_enough_driver() {
        use crate::local_profile::GpuVendor::*;
        for key in ["windows-x86_64", "linux-x86_64"] {
            let m = faster_engine_for(key, &[gpu(Nvidia, "560.94")], &driver_only).expect(key);
            assert_eq!(m.variant.as_deref(), Some("cuda"));
            assert_eq!(m.extras.len(), 1, "{key}: the CUDA runtime comes with it");
            assert!(
                m.total_size() > 400 * 1024 * 1024,
                "{key}: it is a big download"
            );
            assert!(faster_engine_for(key, &[gpu(Amd, "24.10")], &driver_only).is_none());
            assert!(faster_engine_for(key, &[gpu(Nvidia, "470.256")], &driver_only).is_none());
            assert!(faster_engine_for(key, &[gpu(Nvidia, "")], &driver_only).is_none());
            assert!(faster_engine_for(key, &[], &driver_only).is_none());
        }
        // An NVIDIA card next to an iGPU still counts.
        assert!(faster_engine_for(
            "linux-x86_64",
            &[gpu(Intel, "xe"), gpu(Nvidia, "575.64")],
            &driver_only
        )
        .is_some());
        // No CUDA build is pinned for ARM or Macs.
        for key in [
            "linux-aarch64",
            "windows-aarch64",
            "macos-aarch64",
            "macos-x86_64",
        ] {
            assert!(
                faster_engine_for(key, &[gpu(Nvidia, "560.94")], &driver_only).is_none(),
                "{key}"
            );
        }
    }

    #[test]
    fn the_rocm_build_is_offered_only_on_windows_for_a_recent_discrete_radeon() {
        use crate::local_profile::GpuVendor::*;
        let amd = |name: &str, integrated: bool| crate::local_profile::Gpu {
            name: name.into(),
            integrated,
            ..gpu(Amd, "32.0.21001.9024")
        };
        for name in [
            "AMD Radeon RX 5700 XT",
            "AMD Radeon RX 6600",
            "AMD Radeon RX 7900 XTX",
            "AMD Radeon RX 9070 XT",
            "AMD Radeon PRO W7900",
            "Radeon RX6800",
        ] {
            let m = faster_engine_for("windows-x86_64", &[amd(name, false)], &hip_sdk).expect(name);
            assert_eq!(m.variant.as_deref(), Some("rocm"), "{name}");
            assert!(
                m.extras.is_empty(),
                "{name}: the HIP runtime ships in the zip"
            );
            // Without the HIP SDK the ROCm backend can't load, so the
            // standard Vulkan build is the one that uses the card.
            assert_eq!(
                faster_engine_for("windows-x86_64", &[amd(name, false)], &driver_only),
                None,
                "{name}"
            );
        }
        for name in [
            "AMD Radeon RX 580",
            "AMD Radeon RX 480",
            "Radeon RX Vega 64",
            "AMD Radeon VII",
            "AMD Radeon 780M Graphics",
        ] {
            assert_eq!(
                faster_engine_for("windows-x86_64", &[amd(name, false)], &hip_sdk),
                None,
                "{name}"
            );
        }
        // An iGPU shares system RAM, so the standard engine already covers it.
        assert_eq!(
            faster_engine_for(
                "windows-x86_64",
                &[amd("AMD Radeon RX 7600", true)],
                &hip_sdk
            ),
            None
        );
        // Linux's ROCm build runs only where a comparison found it faster.
        assert_eq!(
            faster_engine_for(
                "linux-x86_64",
                &[amd("AMD Radeon RX 7900 XTX", false)],
                &hip_sdk
            ),
            None
        );
        // With both cards, NVIDIA's CUDA build wins.
        let both = [amd("AMD Radeon RX 7900 XTX", false), gpu(Nvidia, "560.94")];
        assert_eq!(
            faster_engine_for("windows-x86_64", &both, &hip_sdk).and_then(|m| m.variant),
            Some("cuda".into())
        );
    }

    #[test]
    fn a_known_architecture_decides_the_windows_rocm_build_over_the_name() {
        use crate::local_profile::GpuVendor::Amd;
        let card = |name: &str, gfx: &str| crate::local_profile::Gpu {
            name: name.into(),
            gfx: Some(gfx.into()),
            ..gpu(Amd, "")
        };
        let variant =
            |g| faster_engine_for("windows-x86_64", &[g], &hip_sdk).and_then(|m| m.variant);
        // A name the list doesn't know, on an architecture the build has.
        assert_eq!(
            variant(card("AMD Radeon Graphics Card", "gfx1201")),
            Some("rocm".into())
        );
        // A name that looks right, on one it lacks.
        assert_eq!(variant(card("AMD Radeon RX 7900 XTX", "gfx1300")), None);
    }

    #[test]
    fn the_linux_rocm_build_is_pinned_with_what_it_needs() {
        let (m, _) = variant_for_key("linux-x86_64", "rocm").expect("rocm");
        assert_eq!(m.version, "b13468");
        assert_eq!(
            m.asset.archive_file_name(),
            "llama-b13468-bin-ubuntu-rocm-10.0-x64.tar.gz"
        );
        assert_eq!(
            m.needs,
            ["libamdhip64.so.7", "libhipblas.so.3", "librocblas.so.5"]
        );
        assert!(m.extras.is_empty());
        assert!(variant_gpus("linux-x86_64", "rocm").unwrap().measure_first);
        let windows = variant_gpus("windows-x86_64", "rocm").unwrap();
        assert!(!windows.measure_first);
        assert_eq!(variant_gpus("linux-aarch64", "rocm"), None);
    }

    #[test]
    fn loader_folders_come_from_the_config_and_its_includes() {
        let dir = tmp("ldconf");
        fs::create_dir_all(dir.join("conf.d")).unwrap();
        fs::write(
            dir.join("ld.so.conf"),
            "# comment\ninclude conf.d/*.conf\n/opt/first/lib # note\nincluded/not/a/dir\n",
        )
        .unwrap();
        fs::write(dir.join("conf.d/b.conf"), "/opt/b/lib\n").unwrap();
        fs::write(dir.join("conf.d/a.conf"), "/opt/a/lib\n/opt/a/lib64\n").unwrap();
        fs::write(dir.join("conf.d/skip.txt"), "/opt/skip\n").unwrap();
        // A config that includes itself ends.
        fs::write(dir.join("loop.conf"), "/opt/loop\ninclude loop.conf\n").unwrap();
        assert_eq!(
            ld_so_conf_dirs(&dir.join("ld.so.conf"), 4),
            ["/opt/a/lib", "/opt/a/lib64", "/opt/b/lib", "/opt/first/lib"].map(PathBuf::from)
        );
        assert_eq!(ld_so_conf_dirs(&dir.join("loop.conf"), 2).len(), 3);
        assert!(ld_so_conf_dirs(&dir.join("missing"), 4).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    fn tmp(label: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("grokhub-runtime-dl-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn bad_checksum_deletes_part_and_installs_nothing() {
        let body = tiny_tgz_with_server();
        let dir = tmp("badsum");
        let cfg = dir.join("cfg");
        let mut manifest = test_manifest(&body, ArchiveFormat::TarGz);
        manifest.asset.sha256 = "0".repeat(64);
        let srv = FakeServer::new(&body);
        let out = download_engine(&cfg, &manifest, &srv, &Control::default(), &mut |_| {});
        assert_eq!(out, Outcome::BadChecksum);
        assert!(!server_path(&cfg).exists());
        assert!(partial_bytes(&bin_dir(&cfg), &manifest.asset).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_from_partial_works() {
        let body = tiny_tgz_with_server();
        let dir = tmp("resume");
        let cfg = dir.join("cfg");
        let manifest = test_manifest(&body, ArchiveFormat::TarGz);
        let part = part_path_for_asset(&bin_dir(&cfg), &manifest.asset);
        fs::create_dir_all(part.parent().unwrap()).unwrap();
        fs::write(&part, &body[..20]).unwrap();
        let srv = FakeServer::new(&body);
        let out = download_engine(&cfg, &manifest, &srv, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        assert!(server_path(&cfg).is_file());
        assert_eq!(*srv.opens.lock().unwrap(), vec![20]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_extract_installs_server_and_dll_on_windows_layout() {
        let body = tiny_zip_with_server();
        let dir = tmp("zip");
        let cfg = dir.join("cfg");
        let manifest = test_manifest(&body, ArchiveFormat::Zip);
        let out = download_engine(
            &cfg,
            &manifest,
            &FakeServer::new(&body),
            &Control::default(),
            &mut |_| {},
        );
        assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        assert!(server_path(&cfg).is_file());
        if cfg!(windows) {
            let dll = bin_dir(&cfg).join("ggml.dll");
            assert!(dll.is_file(), "dll beside server");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_allowlisted_url_is_rejected() {
        assert!(runtime_download_url_ok("https://evil.example/x").is_err());
        assert!(runtime_download_url_ok("http://github.com/x").is_err());
    }

    #[test]
    fn find_on_path_finds_an_executable_name() {
        let dir = tmp("path");
        fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("llama-server");
        fs::write(&bin, b"x").unwrap();
        let prev = std::env::var_os("PATH");
        unsafe { std::env::set_var("PATH", &dir) };
        assert_eq!(find_on_path("llama-server").unwrap(), bin);
        match prev {
            Some(p) => unsafe { std::env::set_var("PATH", p) },
            None => unsafe { std::env::remove_var("PATH") },
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_relative_or_empty_path_entry_never_finds_the_engine() {
        // Tests run from the crate folder, so `src/lib.rs` exists relative to it.
        let dir = tmp("path-rel");
        fs::create_dir_all(&dir).unwrap();
        let dirs = || [PathBuf::new(), PathBuf::from("."), PathBuf::from("src")];
        assert!(Path::new("src").join("lib.rs").is_file());
        assert_eq!(find_in_dirs(dirs(), "lib.rs"), None);
        let lib = dir.join("lib.rs");
        fs::write(&lib, b"x").unwrap();
        assert_eq!(
            find_in_dirs(dirs().into_iter().chain([dir.clone()]), "lib.rs"),
            Some(lib)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn selected_manifest_auto_picks_cuda_or_rocm_with_quiet_note() {
        use crate::local_profile::GpuVendor::*;
        let (cuda_m, cuda_note) =
            selected_manifest_for("linux-x86_64", &[gpu(Nvidia, "560.94")], &driver_only)
                .expect("cuda");
        assert_eq!(cuda_m.variant.as_deref(), Some("cuda"));
        assert_eq!(cuda_note, Some("Using CUDA engine for NVIDIA GPU"));

        let amd = crate::local_profile::Gpu {
            name: "AMD Radeon RX 9070 XT".into(),
            integrated: false,
            ..gpu(Amd, "32.0.21001.9024")
        };
        let (rocm_m, rocm_note) =
            selected_manifest_for("windows-x86_64", std::slice::from_ref(&amd), &hip_sdk)
                .expect("rocm");
        assert_eq!(rocm_m.variant.as_deref(), Some("rocm"));
        assert_eq!(rocm_note, Some("Using ROCm engine for AMD GPU"));

        // The same card with only the driver gets the Vulkan build.
        let (vk_m, vk_note) =
            selected_manifest_for("windows-x86_64", &[amd], &driver_only).expect("vulkan");
        assert_eq!(vk_m.variant, None);
        assert_eq!(vk_note, None);
        assert_eq!(
            vk_m.asset.archive_file_name(),
            manifest_for_key("windows-x86_64")
                .expect("default Windows runtime")
                .asset
                .archive_file_name()
        );

        let (std_m, std_note) =
            selected_manifest_for("linux-x86_64", &[gpu(Intel, "xe")], &driver_only)
                .expect("standard");
        assert_eq!(std_m.variant, None);
        assert_eq!(std_note, None);
    }

    #[test]
    fn the_windows_rocm_build_declares_the_hip_sdk_libraries_its_zip_leaves_out() {
        // ggml-hip.dll in the pinned win-rocm zip imports hipblas.dll (which
        // loads rocblas.dll); the zip ships amdhip64 but neither of those.
        let (m, _) = variant_for_key("windows-x86_64", "rocm").expect("rocm");
        assert_eq!(m.needs, vec!["hipblas.dll", "rocblas.dll"]);
        let (cuda, _) = variant_for_key("windows-x86_64", "cuda").expect("cuda");
        assert!(cuda.needs.is_empty(), "the CUDA runtime ships beside it");
        assert_eq!(
            manifest_for_key("windows-x86_64").expect("std").needs,
            Vec::<String>::new()
        );
        validate_manifest_urls().expect("manifest");
    }

    #[test]
    fn an_installed_rocm_build_without_the_hip_sdk_reports_what_it_lacks() {
        let dir = tmp("missing-libs");
        let cfg = dir.join("cfg");
        let bin = bin_dir(&cfg);
        fs::create_dir_all(&bin).unwrap();
        let mark = |variant: &str| {
            fs::write(
                bin.join(ENGINE_MARK),
                format!(r#"{{"version":"b13368","variant":{variant}}}"#),
            )
            .unwrap()
        };
        mark(r#""rocm""#);
        // No server: nothing installed, nothing to replace.
        assert!(missing_libs_for(&cfg, "windows-x86_64", &driver_only).is_empty());
        fs::write(server_path(&cfg), b"x").unwrap();
        assert_eq!(
            missing_libs_for(&cfg, "windows-x86_64", &driver_only),
            vec!["hipblas.dll", "rocblas.dll"]
        );
        assert_eq!(
            missing_libs_for(&cfg, "windows-x86_64", &|n: &str| n == "hipblas.dll"),
            vec!["rocblas.dll"]
        );
        assert!(missing_libs_for(&cfg, "windows-x86_64", &hip_sdk).is_empty());
        mark(r#""cuda""#);
        assert!(missing_libs_for(&cfg, "windows-x86_64", &driver_only).is_empty());
        mark("null");
        assert!(missing_libs_for(&cfg, "windows-x86_64", &driver_only).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_library_on_the_loader_path_is_found() {
        let dir = tmp("syslib");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("hipblas.dll"), b"x").unwrap();
        let var = if cfg!(windows) {
            "PATH"
        } else {
            "LD_LIBRARY_PATH"
        };
        let prev = std::env::var_os(var);
        unsafe { std::env::set_var(var, &dir) };
        let found = (
            system_lib_found("hipblas.dll"),
            system_lib_found("rocblas.dll"),
        );
        match prev {
            Some(p) => unsafe { std::env::set_var(var, p) },
            None => unsafe { std::env::remove_var(var) },
        }
        assert_eq!(found, (true, false));
        let _ = fs::remove_dir_all(&dir);
    }

    fn seed_old_engine(cfg: &Path) {
        fs::create_dir_all(bin_dir(cfg)).unwrap();
        fs::write(server_path(cfg), b"old-server").unwrap();
        fs::write(bin_dir(cfg).join(lib("ggml-vulkan")), b"old-vulkan").unwrap();
        fs::write(
            bin_dir(cfg).join(ENGINE_MARK),
            br#"{"version":"b12977","variant":null}"#,
        )
        .unwrap();
    }

    fn assert_old_engine(cfg: &Path) {
        assert_eq!(fs::read(server_path(cfg)).unwrap(), b"old-server");
        assert_eq!(
            fs::read(bin_dir(cfg).join(lib("ggml-vulkan"))).unwrap(),
            b"old-vulkan"
        );
        assert_eq!(
            fs::read(bin_dir(cfg).join(ENGINE_MARK)).unwrap(),
            br#"{"version":"b12977","variant":null}"#
        );
        assert!(!bin_dir(cfg).join(lib("ggml-cuda")).exists());
        assert!(!bin_dir(cfg).join(lib("cudart")).exists());
    }

    #[cfg(unix)]
    #[test]
    fn marked_and_unmarked_old_engines_upgrade_to_the_pin() {
        for marked in [true, false] {
            let dir = tmp(if marked {
                "upgrade-marked"
            } else {
                "upgrade-unmarked"
            });
            let cfg = dir.join("cfg");
            fake_engine(&bin_dir(&cfg), "version: 12977 (abc)");
            if marked {
                fs::write(bin_dir(&cfg).join(ENGINE_MARK), r#"{"version":"b12977"}"#).unwrap();
            }
            assert!(own_engine_below_pin(&cfg, "b13695"));
            let body = tgz(&[(server_binary_name(), b"new-server")]);
            let mut m = test_manifest(&body, ArchiveFormat::TarGz);
            m.version = "b13695".into();
            let out = download_engine(
                &cfg,
                &m,
                &FakeServer::new(&body),
                &Control::default(),
                &mut |_| {},
            );
            assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
            assert_eq!(fs::read(server_path(&cfg)).unwrap(), b"new-server");
            assert_eq!(marked_build(&cfg), Some(13695));
            assert!(!own_engine_below_pin(&cfg, "b13695"));
            let _ = fs::remove_dir_all(dir);
        }

        let dir = tmp("unmarked-current");
        fake_engine(&bin_dir(&dir), "version: 13695 (abc)");
        assert!(!own_engine_below_pin(&dir, "b13695"));
        fake_engine(&bin_dir(&dir), "version: 13700 (abc)");
        assert!(!own_engine_below_pin(&dir, "b13695"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn mismatched_vulkan_and_rocm_engines_are_replaced() {
        use crate::local_profile::GpuVendor::Amd;
        let dir = tmp("variant-switch");
        let cfg = dir.join("cfg");
        let amd = crate::local_profile::Gpu {
            name: "AMD Radeon RX 9070 XT".into(),
            ..gpu(Amd, "32.0.21001.9024")
        };
        let rocm =
            selected_manifest_for("windows-x86_64", std::slice::from_ref(&amd), &hip_sdk).unwrap();
        let vulkan =
            selected_manifest_for("windows-x86_64", std::slice::from_ref(&amd), &driver_only)
                .unwrap();
        assert!(!own_engine_variant_mismatch(&cfg, &rocm.0));

        let install = |selected: &Manifest, backend: &str| {
            let body = tgz(&[
                (server_binary_name(), backend.as_bytes()),
                (&lib(&format!("ggml-{backend}")), backend.as_bytes()),
            ]);
            let mut m = test_manifest(&body, ArchiveFormat::TarGz);
            m.version = selected.version.clone();
            m.platform_key = selected.platform_key.clone();
            m.variant = selected.variant.clone();
            let out = download_engine(
                &cfg,
                &m,
                &FakeServer::new(&body),
                &Control::default(),
                &mut |_| {},
            );
            assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
        };

        install(&vulkan.0, "vulkan");
        assert!(own_engine_variant_mismatch(&cfg, &rocm.0));
        install(&rocm.0, "hip");
        assert_eq!(installed_variant(&cfg).as_deref(), Some("rocm"));
        assert!(!own_engine_variant_mismatch(&cfg, &rocm.0));
        assert!(!bin_dir(&cfg).join(lib("ggml-vulkan")).exists());

        assert!(own_engine_variant_mismatch(&cfg, &vulkan.0));
        let (fallback, note) = replacement_manifest_with(&cfg, rocm.clone(), &driver_only);
        assert_eq!(fallback, vulkan.0);
        assert_eq!(note, None);
        assert_eq!(
            replacement_manifest_with(&cfg, rocm.clone(), &hip_sdk),
            rocm
        );
        install(&fallback, "vulkan");
        assert_eq!(installed_variant(&cfg), None);
        assert_eq!(fs::read(server_path(&cfg)).unwrap(), b"vulkan");
        assert!(!bin_dir(&cfg).join(lib("ggml-hip")).exists());
        assert!(!own_engine_variant_mismatch(&cfg, &vulkan.0));

        fs::remove_file(bin_dir(&cfg).join(ENGINE_MARK)).unwrap();
        fs::write(bin_dir(&cfg).join(lib("ggml-hip")), b"legacy").unwrap();
        assert!(own_engine_variant_mismatch(&cfg, &vulkan.0));
        assert!(!own_engine_variant_mismatch(&cfg, &rocm.0));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_swaps_restore_the_previous_engine_and_libraries() {
        // Fail once while saving old files and once while installing new ones.
        for fail_on_install in [false, true] {
            let dir = tmp(if fail_on_install {
                "swap-in"
            } else {
                "swap-out"
            });
            let cfg = dir.join("cfg");
            seed_old_engine(&cfg);
            let bin = bin_dir(&cfg);
            let ready = dir.join("ready");
            let backup = dir.join("backup");
            fs::create_dir_all(&ready).unwrap();
            fs::write(ready.join(server_binary_name()), b"new-server").unwrap();
            fs::write(ready.join(lib("ggml-cuda")), b"new-cuda").unwrap();
            fs::write(ready.join(ENGINE_MARK), b"new-mark").unwrap();
            let mut failed = false;
            let result = swap_engine(&bin, &ready, &backup, &mut |from, to| {
                let trigger = if fail_on_install {
                    from == ready.join(server_binary_name())
                } else {
                    from == bin.join(server_binary_name())
                };
                if trigger && !failed {
                    failed = true;
                    return Err(std::io::Error::other("injected rename failure"));
                }
                fs::rename(from, to)
            });
            assert!(failed);
            let err = result.expect_err("swap must fail");
            assert!(err.message.contains("injected rename failure"));
            assert!(!err.keep_backup);
            assert_old_engine(&cfg);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn an_unwritable_engine_marker_fails_the_download_and_keeps_the_old_engine() {
        let dir = tmp("bad-marker");
        let cfg = dir.join("cfg");
        seed_old_engine(&cfg);
        let marker = bin_dir(&cfg).join(ENGINE_MARK);
        fs::remove_file(&marker).unwrap();
        fs::create_dir(&marker).unwrap();
        let (m, srv) = cuda_like();
        let out = download_engine(&cfg, &m, &srv, &Control::default(), &mut |_| {});
        assert!(matches!(out, Outcome::Failed(_)), "{out:?}");
        assert_eq!(fs::read(server_path(&cfg)).unwrap(), b"old-server");
        assert_eq!(
            fs::read(bin_dir(&cfg).join(lib("ggml-vulkan"))).unwrap(),
            b"old-vulkan"
        );
        assert!(marker.is_dir());
        assert!(!bin_dir(&cfg).join(lib("ggml-cuda")).exists());
        let leftovers: Vec<_> = fs::read_dir(&cfg)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("bin")]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn vulkan_probe_names_missing_icd_and_loader_packages_by_os_and_distro() {
        use crate::local_profile::{Gpu, GpuVendor};
        let gpu = |vendor: GpuVendor, name: &str| Gpu {
            vendor,
            name: name.into(),
            vram_mb: 16_304,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: "25.0".into(),
            device_id: None,
            gfx: None,
        };
        let amd = [gpu(GpuVendor::Amd, "Radeon RX 9070 XT")];
        let intel = [gpu(GpuVendor::Intel, "Intel Arc B580")];
        let nvidia = [gpu(GpuVendor::Nvidia, "GeForce RTX 4070")];

        let (id, like) = parse_os_release("NAME=\"CachyOS\"\nID=cachyos\nID_LIKE=arch\n");
        assert_eq!((id.as_str(), like.as_str()), ("cachyos", "arch"));

        // CachyOS + AMD with loader but no ICD -> vulkan-radeon.
        let p = probe_vulkan_with("linux", &id, &like, &amd, true, vec![]);
        assert!(!p.ready);
        assert_eq!(p.missing_package_hint.as_deref(), Some("vulkan-radeon"));
        assert!(vulkan_missing_message(&p)
            .unwrap()
            .contains("vulkan-radeon"));

        // Software-only ICD on discrete GPU still reports missing hardware ICD.
        let p_sw = probe_vulkan_with(
            "linux",
            "cachyos",
            "arch",
            &amd,
            true,
            vec!["lvp_icd.x86_64.json".into()],
        );
        assert!(!p_sw.ready);
        assert_eq!(p_sw.missing_package_hint.as_deref(), Some("vulkan-radeon"));

        // Arch + Intel missing both loader and ICD.
        let p_intel = probe_vulkan_with("linux", "arch", "", &intel, false, vec![]);
        assert!(!p_intel.ready);
        assert_eq!(
            p_intel.missing_package_hint.as_deref(),
            Some("vulkan-icd-loader vulkan-intel")
        );

        // Ubuntu + AMD missing ICD -> mesa-vulkan-drivers.
        let p_ubuntu = probe_vulkan_with("linux", "ubuntu", "debian", &amd, true, vec![]);
        assert!(!p_ubuntu.ready);
        assert_eq!(
            p_ubuntu.missing_package_hint.as_deref(),
            Some("mesa-vulkan-drivers")
        );

        // Fedora + AMD missing loader + ICD.
        let p_fed = probe_vulkan_with("linux", "fedora", "", &amd, false, vec![]);
        assert!(!p_fed.ready);
        assert_eq!(
            p_fed.missing_package_hint.as_deref(),
            Some("vulkan-loader mesa-vulkan-drivers")
        );

        // Hardware ICD present + loader present -> ready.
        let p_ok = probe_vulkan_with(
            "linux",
            "cachyos",
            "arch",
            &amd,
            true,
            vec!["radeon_icd.x86_64.json".into()],
        );
        assert!(p_ok.ready);
        assert_eq!(vulkan_missing_message(&p_ok), None);

        // Windows missing vulkan-1.dll names driver reinstall hint.
        let p_win = probe_vulkan_with("windows", "", "", &nvidia, false, vec![]);
        assert!(!p_win.ready);
        assert!(vulkan_missing_message(&p_win)
            .unwrap()
            .contains("vulkan-1.dll"));

        // macOS uses Metal natively.
        let p_mac = probe_vulkan_with("macos", "", "", &[], false, vec![]);
        assert!(p_mac.ready);
    }

    #[test]
    fn rocm_probe_requires_hip_tensile_and_matching_gfx_arch_kernels() {
        use crate::local_profile::{Gpu, GpuVendor};
        let ok = probe_rocm_with(
            Some("/opt/rocm"),
            Some("gfx1201"),
            true,
            &["TensileLibrary_lazy_gfx1201.dat".into()],
        );
        assert!(ok.ready);
        assert_eq!(ok.fallback_reason, None);

        let no_tensile = probe_rocm_with(Some("/opt/rocm"), Some("gfx1201"), true, &[]);
        assert!(!no_tensile.ready);
        assert!(no_tensile.fallback_reason.unwrap().contains("Tensile"));

        let wrong_arch = probe_rocm_with(
            Some("/opt/rocm"),
            Some("gfx1201"),
            true,
            &["TensileLibrary_lazy_gfx1100.dat".into()],
        );
        assert!(!wrong_arch.ready);
        assert!(wrong_arch.fallback_reason.unwrap().contains("gfx1201"));

        // When rocm_ready is false, faster_engine_for_checked skips ROCm so caller uses Vulkan.
        let amd = [Gpu {
            vendor: GpuVendor::Amd,
            name: "AMD Radeon RX 9070 XT".into(),
            vram_mb: 16_304,
            free_vram_mb: None,
            integrated: false,
            unified: false,
            driver: "25.0".into(),
            device_id: None,
            gfx: None,
        }];
        assert_eq!(
            faster_engine_for_checked("windows-x86_64", &amd, &|_| true, false),
            None
        );
        assert_eq!(
            faster_engine_for_checked("windows-x86_64", &amd, &|_| true, true)
                .and_then(|m| m.variant),
            Some("rocm".into())
        );
    }
}
