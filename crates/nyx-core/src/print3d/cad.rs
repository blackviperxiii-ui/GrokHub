//! Parametric CAD compilation, mandatory mesh repair gate, and closed-loop review.
//!
//! - OpenSCAD (`--backend=Manifold`, GPL-2.0+) always runs out-of-process from
//!   `{config}/bin/openscad` (or `OPENSCAD_BIN` / `PATH` / the usual install folders).
//!   [`ensure_openscad`] downloads it on first use. It is never linked or bundled.
//! - `build123d` (Apache-2.0) runs in the `nyx-mesh-worker` sidecar for B-Rep/STEP parts.
//! - [`RepairedMesh`] seals the mandatory repair gate: every generated mesh must pass
//!   `nyx-mesh-worker` repair, watertightness, positive volume, and build-volume checks
//!   before `.3mf` export or slicing via [`super::slicer::slice_repaired`].

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::blender::{self, preview, Blender};
use crate::model_download::{sha256_hex, Control, Progress};
use crate::proc_util::{capture_cancellable, command, CaptureOutcome};
use crate::runtime_download::{find_on_path, Fetch, Outcome, PlatformAsset};
use crate::ssrf::runtime_download_url_ok;
use crate::tool_engine::{self, Build, Tool};

use super::engines::detect::{find_program, Host};
use super::engines::Os;
use super::mesh_worker::{
    BrepCompileRequest, BrepCompileResult, MeshInspect, MeshWorkerClient, WorkerError,
};
use super::threemf::{read_3mf, read_stl, write_3mf, ThreeMfInfo};

/// Pinned OpenSCAD release version supporting `--backend=Manifold`.
pub const OPENSCAD_VERSION: &str = "2026.11-RC1";

/// Maximum accepted parametric source size (bytes).
pub const MAX_SOURCE_BYTES: usize = 262_144;

/// Maximum closed-loop iterations allowed in a single call.
pub const MAX_LOOP_ITERATIONS: usize = 6;

const STDOUT_CAP: u64 = 1024 * 1024;
const OPENSCAD_ENV: &str = "OPENSCAD_BIN";

/// Managed OpenSCAD tool definition installed under `{config}/bin/openscad`.
pub const OPENSCAD: Tool = Tool {
    name: "openscad",
    version: OPENSCAD_VERSION,
    program: "openscad",
    one_top_folder: true,
    builds: &[
        Build {
            key: "linux-x86_64",
            url: "https://github.com/openscad/openscad/releases/download/openscad-2026.11-RC1/OpenSCAD-2026.11-RC1-x86_64.AppImage",
            size: 84_175_352,
            sha256: "da0af79fc39b76f6e754c91b9a361d2b91658ea5af4d938e23e060368ec929e3",
            format: "appimage",
        },
        Build {
            key: "windows-x86_64",
            url: "https://github.com/openscad/openscad/releases/download/openscad-2026.11-RC1/OpenSCAD-2026.11-RC1-x86-64.zip",
            size: 70_568_953,
            sha256: "539ef876d7f6fc3cda3b831938be33b31c6750defa5cdfd49a22df1dd5f39ac1",
            format: "zip",
        },
        // Windows on Arm runs the x64 build.
        Build {
            key: "windows-aarch64",
            url: "https://github.com/openscad/openscad/releases/download/openscad-2026.11-RC1/OpenSCAD-2026.11-RC1-x86-64.zip",
            size: 70_568_953,
            sha256: "539ef876d7f6fc3cda3b831938be33b31c6750defa5cdfd49a22df1dd5f39ac1",
            format: "zip",
        },
        // One universal disk image for both kinds of Mac.
        Build {
            key: "macos-aarch64",
            url: MAC_DMG,
            size: 73_493_760,
            sha256: MAC_DMG_SHA256,
            format: tool_engine::DISK_IMAGE,
        },
        Build {
            key: "macos-x86_64",
            url: MAC_DMG,
            size: 73_493_760,
            sha256: MAC_DMG_SHA256,
            format: tool_engine::DISK_IMAGE,
        },
    ],
};

const MAC_DMG: &str = "https://github.com/openscad/openscad/releases/download/openscad-2026.11-RC1/OpenSCAD-2026.11-RC1.dmg";
const MAC_DMG_SHA256: &str = "d89a28c7625e67d94708b39b2e2d8223a7c30b7f1027af3d3a610ec76e94fae6";

pub fn openscad_asset_for(key: &str) -> Option<PlatformAsset> {
    OPENSCAD.asset_for(key)
}

pub fn openscad_cli_path(config_dir: &Path) -> PathBuf {
    OPENSCAD.program_path(config_dir)
}

pub fn openscad_installed(config_dir: &Path) -> bool {
    OPENSCAD.installed(config_dir)
}

/// Download, verify SHA-256, and install OpenSCAD for `key`; a no-op once installed.
pub fn download_openscad(
    config_dir: &Path,
    key: &str,
    fetch: &dyn Fetch,
    ctl: &Control,
    on: &mut dyn FnMut(Progress),
) -> Result<PathBuf, Outcome> {
    OPENSCAD.download(config_dir, key, fetch, ctl, on)
}

/// Validate that every pinned OpenSCAD build URL uses the HTTPS allowlist and a valid SHA-256.
pub fn validate_openscad_builds() -> Result<(), String> {
    for b in OPENSCAD.builds {
        runtime_download_url_ok(b.url).map_err(|e| format!("{}: {e}", b.key))?;
        if b.sha256.len() != 64 || !b.sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("{}: sha256 must be 64 hex digits", b.key));
        }
        if b.format != tool_engine::DISK_IMAGE
            && OPENSCAD
            .asset_for(b.key)
            .and_then(|a| a.archive_format())
            .is_none()
        {
            return Err(format!("{}: unknown format {}", b.key, b.format));
        }
    }
    Ok(())
}

/// Locate OpenSCAD: managed install, then `OPENSCAD_BIN`, then `PATH`, then
/// the folders it is usually installed in.
pub fn find_openscad(config_dir: &Path) -> Option<PathBuf> {
    if openscad_installed(config_dir) {
        return Some(openscad_cli_path(config_dir));
    }
    if let Ok(raw) = std::env::var(OPENSCAD_ENV) {
        let p = PathBuf::from(raw.trim());
        if !raw.trim().is_empty() && p.is_file() {
            return Some(p);
        }
    }
    let exe = if cfg!(windows) {
        "openscad.exe"
    } else {
        "openscad"
    };
    find_on_path(exe).or_else(|| {
        // Tests don't change with what this computer has installed.
        if cfg!(test) {
            return None;
        }
        openscad_in_usual_folders(&Host::current()?)
    })
}

/// OpenSCAD where its installers put it, which is rarely on `PATH`.
pub(crate) fn openscad_in_usual_folders(host: &Host) -> Option<PathBuf> {
    let named = |dir: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().is_some_and(|n| {
                    n.to_string_lossy()
                        .to_ascii_lowercase()
                        .starts_with("openscad")
                })
            })
            .collect();
        found.sort();
        found.reverse();
        found
    };
    let has_ext = |p: &Path, ext: &str| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
    let in_roots = || host.roots.iter().flat_map(|root| named(root));
    match host.os {
        Os::Macos => in_roots()
            .filter(|p| has_ext(p, "app"))
            .map(|app| app.join("Contents/MacOS/OpenSCAD"))
            .find(|p| p.is_file()),
        // `openscad.com` is the console build, which waits and reports errors.
        Os::Windows => in_roots()
            .filter(|p| p.is_dir())
            .find_map(|dir| find_program(&dir, &["openscad.com", "openscad.exe"], 1)),
        Os::Linux => {
            let apps = host.home.iter().flat_map(|h| named(&h.join(".local/bin")));
            in_roots()
                .chain(apps)
                .find(|p| has_ext(p, "appimage") && p.is_file())
                .or_else(|| {
                    in_roots()
                        .filter(|p| p.is_dir())
                        .find_map(|dir| find_program(&dir, &["openscad", "AppRun"], 2))
                })
        }
    }
}

/// Whether [`ensure_openscad`] can download OpenSCAD for this computer.
pub fn openscad_downloadable() -> bool {
    tool_engine::openscad().host_asset().is_some()
}

/// The OpenSCAD on this computer, or the pinned build downloaded now.
pub fn ensure_openscad(
    config_dir: &Path,
    fetch: &dyn Fetch,
    cancelled: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    if let Some(found) = find_openscad(config_dir) {
        return Ok(found);
    }
    tool_engine::openscad()
        .install_on_first_use(config_dir, "OpenSCAD", fetch, cancelled)
        .map_err(|why| {
            format!("{why} You can also install OpenSCAD yourself or set {OPENSCAD_ENV} to its program.")
        })
}

/// Parameters for one headless OpenSCAD CLI invocation.
#[derive(Debug, Clone)]
pub struct OpenScadRequest {
    pub input_scad: PathBuf,
    pub output_path: PathBuf,
    pub defines: BTreeMap<String, String>,
    pub timeout: Duration,
}

impl Default for OpenScadRequest {
    fn default() -> Self {
        Self {
            input_scad: PathBuf::new(),
            output_path: PathBuf::new(),
            defines: BTreeMap::new(),
            timeout: Duration::from_secs(120),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenScadError {
    InvalidRequest(String),
    SpawnFailed(String),
    Cancelled,
    TimedOut,
    Failed { detail: String },
    MissingOutput(PathBuf),
}

impl std::fmt::Display for OpenScadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRequest(msg) => write!(f, "invalid OpenSCAD request: {msg}"),
            Self::SpawnFailed(msg) => write!(f, "OpenSCAD spawn failed: {msg}"),
            Self::Cancelled => write!(f, "OpenSCAD compile cancelled"),
            Self::TimedOut => write!(f, "OpenSCAD compile timed out"),
            Self::Failed { detail } => write!(f, "OpenSCAD compile failed: {detail}"),
            Self::MissingOutput(p) => write!(f, "OpenSCAD produced no output at {}", p.display()),
        }
    }
}

impl std::error::Error for OpenScadError {}

#[derive(Debug, Clone)]
pub struct OpenScadResult {
    pub output_path: PathBuf,
    pub stdout: String,
    pub stderr: String,
}

fn validate_define(key: &str, value: &str) -> Result<String, OpenScadError> {
    if key.is_empty() {
        return Err(OpenScadError::InvalidRequest("define key is empty".into()));
    }
    if key.contains('=')
        || key
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\0')
    {
        return Err(OpenScadError::InvalidRequest(format!(
            "define key `{key}` contains forbidden characters"
        )));
    }
    if value.chars().any(|c| c == '\0' || c == '\n' || c == '\r') {
        return Err(OpenScadError::InvalidRequest(format!(
            "define value for `{key}` contains control characters"
        )));
    }
    Ok(format!("{key}={value}"))
}

fn safe_input_path(path: &Path) -> OsString {
    let raw = path.to_string_lossy();
    if path.is_relative() && raw.starts_with('-') {
        OsString::from(format!("./{raw}"))
    } else {
        path.as_os_str().to_os_string()
    }
}

/// Build CLI args for OpenSCAD (`--backend=Manifold`, out-of-process).
pub fn build_openscad_args(req: &OpenScadRequest) -> Result<Vec<OsString>, OpenScadError> {
    openscad_args(req, OpenScadOptions::CURRENT)
}

/// The options one OpenSCAD build takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenScadOptions {
    /// Absent before 2024, in the 2021.01 release Linux distributions ship.
    backend: bool,
    binstl: bool,
}

impl OpenScadOptions {
    const CURRENT: Self = Self {
        backend: true,
        binstl: true,
    };

    /// Read from `--help`. Text that isn't OpenSCAD's help changes nothing.
    fn from_help(help: &str) -> Self {
        if !help.contains("Usage: openscad") && !help.contains("Allowed options") {
            return Self::CURRENT;
        }
        Self {
            backend: help.contains("--backend"),
            binstl: help.contains("binstl"),
        }
    }
}

fn openscad_args(
    req: &OpenScadRequest,
    options: OpenScadOptions,
) -> Result<Vec<OsString>, OpenScadError> {
    if req.input_scad.as_os_str().is_empty() {
        return Err(OpenScadError::InvalidRequest("input_scad is empty".into()));
    }
    if req.output_path.as_os_str().is_empty() {
        return Err(OpenScadError::InvalidRequest("output_path is empty".into()));
    }
    let mut args = Vec::new();
    if options.backend {
        args.push(OsString::from("--backend=Manifold"));
    }
    if options.binstl
        && req
        .output_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("stl"))
    {
        args.push(OsString::from("--export-format=binstl"));
    }
    args.push(OsString::from("-o"));
    args.push(safe_input_path(&req.output_path));
    for (k, v) in &req.defines {
        args.push(OsString::from("-D"));
        args.push(OsString::from(validate_define(k, v)?));
    }
    args.push(safe_input_path(&req.input_scad));
    Ok(args)
}

#[cfg(target_os = "linux")]
fn linux_launch_binary(binary: &Path) -> (PathBuf, bool) {
    let app_run = binary
        .parent()
        .map(|p| p.join("squashfs-root/AppRun"))
        .filter(|p| p.is_file());
    if let Some(run) = app_run {
        return (run, false);
    }
    let is_appimage = binary
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
        || binary
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "openscad");
    let has_fuse = Path::new("/dev/fuse").exists()
        && (std::env::var_os("FUSERMOUNT_PROG").is_some_and(|v| !v.is_empty())
            || find_on_path("fusermount3").is_some()
            || find_on_path("fusermount").is_some());
    (binary.to_path_buf(), is_appimage && !has_fuse)
}

fn openscad_command(binary: &Path) -> Command {
    #[cfg(target_os = "linux")]
    let (launch, extract_and_run) = linux_launch_binary(binary);
    #[cfg(not(target_os = "linux"))]
    let (launch, extract_and_run) = (binary.to_path_buf(), false);
    // The console build beside `openscad.exe` reports errors to the pipe.
    #[cfg(windows)]
    let launch = Some(launch.with_extension("com"))
        .filter(|com| com.is_file())
        .unwrap_or(launch);

    let mut cmd = command(&launch);
    if extract_and_run {
        cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
    }
    #[cfg(target_os = "linux")]
    {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display && !has_wayland && std::env::var_os("QT_QPA_PLATFORM").is_none() {
            cmd.env("QT_QPA_PLATFORM", "offscreen");
        }
    }
    cmd
}

/// The pinned build takes every option; any other copy is asked.
fn openscad_options(
    binary: &Path,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<OpenScadOptions, OpenScadError> {
    let pinned = binary.ancestors().skip(1).take(4).any(|dir| {
        dir.file_name().is_some_and(|n| n == OPENSCAD.name)
            && fs::read_to_string(dir.join("version.txt"))
                .is_ok_and(|v| v.trim() == OPENSCAD_VERSION)
    });
    if pinned {
        return Ok(OpenScadOptions::CURRENT);
    }
    let mut cmd = openscad_command(binary);
    cmd.arg("--help");
    match capture_cancellable(&mut cmd, timeout, STDOUT_CAP, cancelled) {
        CaptureOutcome::Completed(c) => Ok(OpenScadOptions::from_help(&format!(
            "{}\n{}",
            c.stdout, c.stderr
        ))),
        CaptureOutcome::Cancelled => Err(OpenScadError::Cancelled),
        CaptureOutcome::TimedOut => Err(OpenScadError::TimedOut),
        CaptureOutcome::SpawnFailed(msg) => Err(OpenScadError::SpawnFailed(msg)),
    }
}

/// Compile an OpenSCAD script out-of-process, with `--backend=Manifold` where
/// the build has it.
pub fn compile_openscad(
    binary: &Path,
    req: &OpenScadRequest,
    cancelled: impl Fn() -> bool,
) -> Result<OpenScadResult, OpenScadError> {
    if !req.input_scad.is_file() {
        return Err(OpenScadError::InvalidRequest(format!(
            "input file not found: {}",
            req.input_scad.display()
        )));
    }
    if let Some(parent) = req.output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| OpenScadError::InvalidRequest(format!("create output dir: {e}")))?;
        }
    }
    build_openscad_args(req)?;
    let options = openscad_options(binary, req.timeout, &cancelled)?;
    let mut cmd = openscad_command(binary);
    cmd.args(openscad_args(req, options)?);

    let captured = match capture_cancellable(&mut cmd, req.timeout, STDOUT_CAP, cancelled) {
        CaptureOutcome::Completed(c) => c,
        CaptureOutcome::Cancelled => return Err(OpenScadError::Cancelled),
        CaptureOutcome::TimedOut => return Err(OpenScadError::TimedOut),
        CaptureOutcome::SpawnFailed(msg) => return Err(OpenScadError::SpawnFailed(msg)),
    };

    if !captured.success {
        let detail = if !captured.stderr.trim().is_empty() {
            captured.stderr.trim().to_string()
        } else if !captured.stdout.trim().is_empty() {
            captured.stdout.trim().to_string()
        } else {
            "non-zero exit status".into()
        };
        return Err(OpenScadError::Failed { detail });
    }

    let ok_file = fs::metadata(&req.output_path).is_ok_and(|m| m.is_file() && m.len() > 0);
    if !ok_file {
        return Err(OpenScadError::MissingOutput(req.output_path.clone()));
    }

    Ok(OpenScadResult {
        output_path: req.output_path.clone(),
        stdout: captured.stdout,
        stderr: captured.stderr,
    })
}

/// Reason the mandatory repair & printability gate rejected a mesh.
#[derive(Debug, Clone, PartialEq)]
pub enum RepairGateError {
    Worker(WorkerError),
    Io(String),
    NotWatertight {
        path: PathBuf,
    },
    InconsistentWinding {
        path: PathBuf,
    },
    NonPositiveVolume {
        volume_mm3: f64,
    },
    ExceedsBuildVolume {
        extents_mm: [f64; 3],
        build_volume_mm: [f64; 3],
    },
    Tampered {
        path: PathBuf,
    },
    EmptyOutput {
        path: PathBuf,
    },
    Export(String),
}

impl std::fmt::Display for RepairGateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Worker(e) => write!(f, "repair worker failed: {e}"),
            Self::Io(msg) => write!(f, "repair gate I/O error: {msg}"),
            Self::NotWatertight { path } => {
                write!(f, "mesh is not watertight after repair: {}", path.display())
            }
            Self::InconsistentWinding { path } => write!(
                f,
                "mesh winding is inconsistent after repair: {}",
                path.display()
            ),
            Self::NonPositiveVolume { volume_mm3 } => {
                write!(f, "mesh volume must be positive, got {volume_mm3:.3} mm^3")
            }
            Self::ExceedsBuildVolume {
                extents_mm,
                build_volume_mm,
            } => write!(
                f,
                "mesh extents {:.2}x{:.2}x{:.2} mm exceed build volume {:.2}x{:.2}x{:.2} mm",
                extents_mm[0],
                extents_mm[1],
                extents_mm[2],
                build_volume_mm[0],
                build_volume_mm[1],
                build_volume_mm[2]
            ),
            Self::Tampered { path } => write!(
                f,
                "repaired mesh changed on disk after verification: {}",
                path.display()
            ),
            Self::EmptyOutput { path } => {
                write!(f, "repaired mesh is missing or empty: {}", path.display())
            }
            Self::Export(msg) => write!(f, "repaired 3MF export failed: {msg}"),
        }
    }
}

impl std::error::Error for RepairGateError {}

/// Proof token proving a mesh passed the mandatory repair and build-volume gate.
/// Fields are private so callers cannot construct an unverified token.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepairedMesh {
    source_path: PathBuf,
    repaired_path: PathBuf,
    repaired_sha256: String,
    metrics: MeshInspect,
    build_volume_mm: [f64; 3],
    repaired: bool,
    notes: Vec<String>,
}

impl RepairedMesh {
    pub fn source_path(&self) -> &Path {
        &self.source_path
    }

    pub fn repaired_path(&self) -> &Path {
        &self.repaired_path
    }

    pub fn repaired_sha256(&self) -> &str {
        &self.repaired_sha256
    }

    pub fn metrics(&self) -> &MeshInspect {
        &self.metrics
    }

    pub fn build_volume_mm(&self) -> [f64; 3] {
        self.build_volume_mm
    }

    pub fn was_repaired(&self) -> bool {
        self.repaired
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Re-verify that the repaired mesh still exists and matches its sealed SHA-256.
    pub fn verify_intact(&self) -> Result<(), RepairGateError> {
        let bytes = fs::read(&self.repaired_path).map_err(|_| RepairGateError::EmptyOutput {
            path: self.repaired_path.clone(),
        })?;
        if bytes.is_empty() {
            return Err(RepairGateError::EmptyOutput {
                path: self.repaired_path.clone(),
            });
        }
        let got = sha256_hex(&bytes);
        if got != self.repaired_sha256 {
            return Err(RepairGateError::Tampered {
                path: self.repaired_path.clone(),
            });
        }
        Ok(())
    }

    fn seal(
        source_path: PathBuf,
        repaired_path: PathBuf,
        metrics: MeshInspect,
        build_volume_mm: [f64; 3],
        repaired: bool,
        notes: Vec<String>,
    ) -> Result<Self, RepairGateError> {
        let bytes = fs::read(&repaired_path).map_err(|_| RepairGateError::EmptyOutput {
            path: repaired_path.clone(),
        })?;
        if bytes.is_empty() {
            return Err(RepairGateError::EmptyOutput {
                path: repaired_path,
            });
        }
        if !metrics.is_watertight {
            return Err(RepairGateError::NotWatertight {
                path: repaired_path,
            });
        }
        if !metrics.is_winding_consistent {
            return Err(RepairGateError::InconsistentWinding {
                path: repaired_path,
            });
        }
        if !metrics.volume_mm3.is_finite() || metrics.volume_mm3 <= 0.0 {
            return Err(RepairGateError::NonPositiveVolume {
                volume_mm3: metrics.volume_mm3,
            });
        }
        let fits = metrics.fits_build_volume
            && metrics.bounds_mm.extents[0] <= build_volume_mm[0]
            && metrics.bounds_mm.extents[1] <= build_volume_mm[1]
            && metrics.bounds_mm.extents[2] <= build_volume_mm[2];
        if !fits {
            return Err(RepairGateError::ExceedsBuildVolume {
                extents_mm: metrics.bounds_mm.extents,
                build_volume_mm,
            });
        }
        let repaired_sha256 = sha256_hex(&bytes);
        Ok(Self {
            source_path,
            repaired_path,
            repaired_sha256,
            metrics,
            build_volume_mm,
            repaired,
            notes,
        })
    }
}

/// Run the mandatory `nyx-mesh-worker` repair + watertight + build-volume gate.
pub fn run_mandatory_repair(
    worker: &mut MeshWorkerClient,
    input_mesh: &Path,
    repaired_stl: &Path,
    build_volume_mm: [f64; 3],
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<RepairedMesh, RepairGateError> {
    if let Some(parent) = repaired_stl.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| RepairGateError::Io(format!("create repaired dir: {e}")))?;
        }
    }
    let repair_res = worker
        .repair_for_volume(
            input_mesh,
            repaired_stl,
            build_volume_mm,
            timeout,
            &cancelled,
        )
        .map_err(RepairGateError::Worker)?;
    let metrics = worker
        .inspect(repaired_stl, build_volume_mm, 45.0, timeout, &cancelled)
        .map_err(RepairGateError::Worker)?;
    let mut notes = Vec::new();
    if repair_res.repaired {
        notes.push("mesh-worker applied automated repair".to_string());
    }
    if metrics.needs_supports {
        notes.push(format!(
            "overhang area {:.1}% may need supports",
            metrics.overhang_area_ratio * 100.0
        ));
    }
    RepairedMesh::seal(
        input_mesh.to_path_buf(),
        repaired_stl.to_path_buf(),
        metrics,
        build_volume_mm,
        repair_res.repaired,
        notes,
    )
}

/// Export a verified [`RepairedMesh`] to `.3mf` with repair provenance metadata.
pub fn export_repaired_3mf(
    repaired: &RepairedMesh,
    output_3mf: &Path,
    extra_metadata: &[(&str, &str)],
) -> Result<ThreeMfInfo, RepairGateError> {
    repaired.verify_intact()?;
    let mesh = read_stl(repaired.repaired_path()).map_err(RepairGateError::Export)?;
    let mut metadata = BTreeMap::new();
    metadata.insert("nyx_repair_verified".to_string(), "true".to_string());
    metadata.insert(
        "nyx_repaired_sha256".to_string(),
        repaired.repaired_sha256().to_string(),
    );
    metadata.insert(
        "nyx_watertight".to_string(),
        repaired.metrics().is_watertight.to_string(),
    );
    for (k, v) in extra_metadata {
        metadata.insert((*k).to_string(), (*v).to_string());
    }
    write_3mf(output_3mf, &[mesh], &metadata).map_err(RepairGateError::Export)?;
    read_3mf(output_3mf).map_err(RepairGateError::Export)
}

/// Parametric L-bracket dimensions extracted from a text prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BracketSpec {
    pub width_mm: f64,
    pub depth_mm: f64,
    pub height_mm: f64,
    pub thickness_mm: f64,
    pub hole_diameter_mm: f64,
    pub hole_count: usize,
    pub gusset: bool,
}

impl Default for BracketSpec {
    fn default() -> Self {
        Self {
            width_mm: 60.0,
            depth_mm: 40.0,
            height_mm: 35.0,
            thickness_mm: 5.0,
            hole_diameter_mm: 4.5,
            hole_count: 2,
            gusset: true,
        }
    }
}

fn parse_dimensions_mm(lower: &str) -> Option<(f64, f64, f64)> {
    for token in lower.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == 'x' || c == '×')) {
        let sep = if token.contains('×') { '×' } else { 'x' };
        let parts: Vec<&str> = token.split(sep).filter(|p| !p.is_empty()).collect();
        if parts.len() == 3 {
            let nums: Option<Vec<f64>> = parts.iter().map(|p| p.parse::<f64>().ok()).collect();
            if let Some(n) = nums {
                if n.iter().all(|v| v.is_finite() && *v > 0.0) {
                    return Some((n[0], n[1], n[2]));
                }
            }
        }
    }
    None
}

fn parse_mm_after(lower: &str, keywords: &[&str]) -> Option<f64> {
    let words: Vec<&str> = lower.split_whitespace().collect();
    for (idx, word) in words.iter().enumerate() {
        let matched = keywords.iter().any(|k| word.contains(k));
        if !matched {
            continue;
        }
        if idx > 0 {
            let prev = words[idx - 1]
                .trim_end_matches([',', ';', ':'])
                .trim_end_matches("mm")
                .trim_matches(|c: char| !(c.is_ascii_digit() || c == '.'));
            if let Ok(v) = prev.parse::<f64>() {
                if v.is_finite() && v > 0.0 {
                    return Some(v);
                }
            }
        }
        for candidate in words.iter().skip(idx).take(4) {
            let cleaned = candidate
                .trim_end_matches([',', ';', ':'])
                .trim_end_matches("mm")
                .trim_matches(|c: char| !(c.is_ascii_digit() || c == '.'));
            if let Ok(v) = cleaned.parse::<f64>() {
                if v.is_finite() && v > 0.0 {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// The widest a bracket gets, short of the bed.
const BED_MARGIN_MM: f64 = 10.0;

/// Why a part other than a bracket needs a script.
pub const SOURCE_NEEDED: &str =
    "write the part as a script in `source`. Only an L-bracket can be made from `prompt` alone.";

/// Whether `prompt` asks for the one part there is a template for.
pub fn asks_for_bracket(prompt: &str) -> bool {
    prompt
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| matches!(word, "bracket" | "brackets" | "lbracket"))
}

/// Parse common L-bracket specifications from natural language text.
pub fn parse_bracket_spec(prompt: &str, build_volume_mm: [f64; 3]) -> BracketSpec {
    let mut spec = BracketSpec::default();
    let lower = prompt.to_ascii_lowercase();
    if let Some((w, d, h)) = parse_dimensions_mm(&lower) {
        let most = build_volume_mm.map(|side| (side - BED_MARGIN_MM).max(15.0));
        spec.width_mm = w.clamp(15.0, most[0]);
        spec.depth_mm = d.clamp(15.0, most[1]);
        spec.height_mm = h.clamp(15.0, most[2]);
    }
    if let Some(t) = parse_mm_after(&lower, &["thick", "wall"]) {
        spec.thickness_mm = t.clamp(2.0, (spec.depth_mm.min(spec.height_mm) * 0.4).max(2.5));
    }
    if lower.contains("m3") {
        spec.hole_diameter_mm = 3.4;
    } else if lower.contains("m4") {
        spec.hole_diameter_mm = 4.5;
    } else if lower.contains("m5") {
        spec.hole_diameter_mm = 5.5;
    } else if lower.contains("m6") {
        spec.hole_diameter_mm = 6.6;
    } else if let Some(hole) = parse_mm_after(&lower, &["hole"]) {
        spec.hole_diameter_mm = hole.clamp(2.0, (spec.width_mm * 0.25).max(3.0));
    }
    if lower.contains("no gusset") || lower.contains("without gusset") || lower.contains("no rib") {
        spec.gusset = false;
    } else if lower.contains("gusset") || lower.contains("rib") {
        spec.gusset = true;
    }
    if lower.contains("1 hole") || lower.contains("single hole") {
        spec.hole_count = 1;
    } else if lower.contains("3 hole") || lower.contains("three hole") {
        spec.hole_count = 3;
    } else if lower.contains("no hole") {
        spec.hole_count = 0;
    }
    spec
}

/// Render a clean, watertight manifold OpenSCAD L-bracket script.
pub fn render_bracket_scad(spec: &BracketSpec) -> String {
    let gusset_block = if spec.gusset {
        r#"
// Corner gusset ribs
rib_t = min(thickness, max(3, width * 0.08));
rib_len = min(depth - thickness - 2, height - thickness - 2) * 0.7;
for (rx = [0, width - rib_t]) {
    translate([rx, thickness, thickness])
        rotate([0, 90, 0])
            linear_extrude(height = rib_t)
                polygon([[0, 0], [-rib_len, 0], [0, rib_len]]);
}
"#
        .to_string()
    } else {
        String::new()
    };
    format!(
        r#"// Parametric L-bracket generated by Nyx CAD pipeline (--backend=Manifold)
width = {w:.3};
depth = {d:.3};
height = {h:.3};
thickness = {t:.3};
hole_d = {hd:.3};
hole_count = {hc};
$fn = 36;

module bracket_body() {{
    union() {{
        cube([width, depth, thickness]);
        cube([width, thickness, height]);
        {gusset_block}
    }}
}}

module hole_pattern_base() {{
    if (hole_count > 0) {{
        for (i = [0 : hole_count - 1]) {{
            frac = (hole_count == 1) ? 0.5 : (0.25 + 0.5 * i / (hole_count - 1));
            translate([width * frac, thickness + (depth - thickness) * 0.55, -1])
                cylinder(h = thickness + 2, d = hole_d);
        }}
    }}
}}

module hole_pattern_wall() {{
    if (hole_count > 0) {{
        for (i = [0 : hole_count - 1]) {{
            frac = (hole_count == 1) ? 0.5 : (0.25 + 0.5 * i / (hole_count - 1));
            translate([width * frac, -1, thickness + (height - thickness) * 0.55])
                rotate([-90, 0, 0])
                    cylinder(h = thickness + 2, d = hole_d);
        }}
    }}
}}

difference() {{
    bracket_body();
    hole_pattern_base();
    hole_pattern_wall();
}}
"#,
        w = spec.width_mm,
        d = spec.depth_mm,
        h = spec.height_mm,
        t = spec.thickness_mm,
        hd = spec.hole_diameter_mm,
        hc = spec.hole_count,
    )
}

/// Render an equivalent Apache-2.0 `build123d` B-Rep L-bracket script.
pub fn render_bracket_build123d(spec: &BracketSpec) -> String {
    format!(
        r#"# Parametric L-bracket generated by Nyx CAD pipeline (build123d Apache-2.0)
w = float(PARAMS.get("width", {w:.3}))
d = float(PARAMS.get("depth", {d:.3}))
h = float(PARAMS.get("height", {h:.3}))
t = float(PARAMS.get("thickness", {t:.3}))
hole_d = float(PARAMS.get("hole_d", {hd:.3}))
hole_count = int(PARAMS.get("hole_count", {hc}))

with BuildPart() as bp:
    Box(w, d, t, align=(Align.MIN, Align.MIN, Align.MIN))
    Box(w, t, h, align=(Align.MIN, Align.MIN, Align.MIN))
    if hole_count > 0:
        fracs = [0.5] if hole_count == 1 else [0.25 + 0.5 * i / (hole_count - 1) for i in range(hole_count)]
        for f in fracs:
            with Locations((w * f, t + (d - t) * 0.55, t / 2.0)):
                Cylinder(radius=hole_d / 2.0, height=t + 2.0, mode=Mode.SUBTRACT)
            with Locations((w * f, t / 2.0, t + (h - t) * 0.55)):
                Cylinder(
                    radius=hole_d / 2.0,
                    height=t + 2.0,
                    rotation=(90.0, 0.0, 0.0),
                    mode=Mode.SUBTRACT,
                )
result = bp.part
"#,
        w = spec.width_mm,
        d = spec.depth_mm,
        h = spec.height_mm,
        t = spec.thickness_mm,
        hd = spec.hole_diameter_mm,
        hc = spec.hole_count,
    )
}

/// Parametric CAD backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CadBackend {
    OpenScad,
    Build123d,
}

impl CadBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenScad => "openscad",
            Self::Build123d => "build123d",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::OpenScad => "scad",
            Self::Build123d => "py",
        }
    }
}

/// Configuration for the closed-loop CAD pipeline.
#[derive(Debug, Clone)]
pub struct CadLoopConfig {
    pub backend: CadBackend,
    pub prompt: String,
    pub initial_source: Option<String>,
    pub work_dir: PathBuf,
    pub output_3mf: PathBuf,
    pub output_step: Option<PathBuf>,
    pub build_volume_mm: [f64; 3],
    pub max_iterations: usize,
    pub render_preview: bool,
    pub require_visual_review: bool,
    pub defines: BTreeMap<String, String>,
    pub timeout: Duration,
}

impl CadLoopConfig {
    /// The usual loop for a printer with this build volume.
    pub fn new(build_volume_mm: [f64; 3]) -> Self {
        Self {
            backend: CadBackend::OpenScad,
            prompt: String::new(),
            initial_source: None,
            work_dir: PathBuf::new(),
            output_3mf: PathBuf::new(),
            output_step: None,
            build_volume_mm,
            max_iterations: 3,
            render_preview: true,
            require_visual_review: false,
            defines: BTreeMap::new(),
            timeout: Duration::from_secs(120),
        }
    }
}

/// Visual critique verdict returned by the local VLM reviewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CritiqueVerdict {
    pub approved: bool,
    pub summary: String,
    pub issues: Vec<String>,
}

/// Per-iteration audit record from the closed CAD loop.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IterationRecord {
    pub iteration: usize,
    pub source_path: PathBuf,
    pub raw_mesh_path: Option<PathBuf>,
    pub step_path: Option<PathBuf>,
    pub compile_error: Option<String>,
    pub repair_error: Option<String>,
    pub metrics: Option<MeshInspect>,
    pub preview_sheet: Option<PathBuf>,
    pub critique: Option<CritiqueVerdict>,
}

/// Final outcome of [`run_cad_loop`] (only produced when a mesh passed the repair gate).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CadLoopOutcome {
    pub backend: CadBackend,
    pub converged: bool,
    pub iterations: Vec<IterationRecord>,
    pub repaired: RepairedMesh,
    pub output_3mf: PathBuf,
    pub output_step: Option<PathBuf>,
    pub preview_sheet: Option<PathBuf>,
    pub threemf_info: ThreeMfInfo,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CadLoopError {
    InvalidConfig(String),
    Io(String),
    Cancelled,
    VisualReviewRequired(String),
    RepairGateFailed {
        detail: String,
        iterations: Vec<IterationRecord>,
    },
    Export(String),
}

impl std::fmt::Display for CadLoopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid CAD loop config: {msg}"),
            Self::Io(msg) => write!(f, "CAD loop I/O error: {msg}"),
            Self::Cancelled => write!(f, "CAD loop cancelled"),
            Self::VisualReviewRequired(msg) => write!(f, "visual review required: {msg}"),
            Self::RepairGateFailed { detail, .. } => {
                write!(f, "CAD loop failed mandatory repair gate: {detail}")
            }
            Self::Export(msg) => write!(f, "CAD loop 3MF export failed: {msg}"),
        }
    }
}

impl std::error::Error for CadLoopError {}

/// Drivers for each step in the closed CAD loop (real host or test fakes).
pub trait CadLoopDrivers {
    /// Whether a later iteration can differ from the first. When it can't,
    /// the first result or error is final.
    fn refines(&self) -> bool {
        true
    }

    fn generate_source(
        &mut self,
        backend: CadBackend,
        prompt: &str,
        iteration: usize,
        feedback: &[String],
    ) -> Result<String, String>;

    fn compile(
        &mut self,
        backend: CadBackend,
        source_path: &Path,
        raw_stl: &Path,
        step_out: Option<&Path>,
        defines: &BTreeMap<String, String>,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, String>;

    fn repair_and_check(
        &mut self,
        raw_stl: &Path,
        repaired_stl: &Path,
        build_volume_mm: [f64; 3],
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<RepairedMesh, RepairGateError>;

    fn render_four_view(
        &mut self,
        repaired_stl: &Path,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, String>;

    fn critique_four_view(
        &mut self,
        prompt: &str,
        sheet_png: &Path,
        metrics: &MeshInspect,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<CritiqueVerdict>, String>;
}

/// Execute the closed loop: generate → compile → repair/watertight/volume gate →
/// Blender Workbench 4-view → local VLM critique → iterate → watertight 3MF export.
pub fn run_cad_loop(
    cfg: &CadLoopConfig,
    drivers: &mut dyn CadLoopDrivers,
    cancelled: impl Fn() -> bool,
) -> Result<CadLoopOutcome, CadLoopError> {
    if cfg.work_dir.as_os_str().is_empty() {
        return Err(CadLoopError::InvalidConfig("work_dir is empty".into()));
    }
    if cfg.output_3mf.as_os_str().is_empty() {
        return Err(CadLoopError::InvalidConfig("output_3mf is empty".into()));
    }
    if cfg
        .build_volume_mm
        .iter()
        .any(|v| !v.is_finite() || *v <= 0.0)
    {
        return Err(CadLoopError::InvalidConfig(
            "build_volume_mm must contain three positive finite numbers".into(),
        ));
    }
    if let Some(src) = &cfg.initial_source {
        if src.len() > MAX_SOURCE_BYTES {
            return Err(CadLoopError::InvalidConfig(format!(
                "source exceeds {MAX_SOURCE_BYTES} byte limit"
            )));
        }
    }
    fs::create_dir_all(&cfg.work_dir)
        .map_err(|e| CadLoopError::Io(format!("create work_dir: {e}")))?;

    let max_iters = if drivers.refines() {
        cfg.max_iterations.clamp(1, MAX_LOOP_ITERATIONS)
    } else {
        1
    };
    let mut feedback: Vec<String> = Vec::new();
    let mut records: Vec<IterationRecord> = Vec::new();
    let mut last_repaired: Option<(RepairedMesh, Option<PathBuf>, Option<PathBuf>)> = None;
    let mut last_error = String::from("no iteration produced a repaired mesh");

    for iteration in 1..=max_iters {
        if cancelled() {
            return Err(CadLoopError::Cancelled);
        }
        let source = if iteration == 1 {
            match &cfg.initial_source {
                Some(s) if !s.trim().is_empty() => s.clone(),
                _ => drivers
                    .generate_source(cfg.backend, &cfg.prompt, iteration, &feedback)
                    .map_err(|e| CadLoopError::RepairGateFailed {
                        detail: format!("source generation failed: {e}"),
                        iterations: records.clone(),
                    })?,
            }
        } else {
            drivers
                .generate_source(cfg.backend, &cfg.prompt, iteration, &feedback)
                .map_err(|e| CadLoopError::RepairGateFailed {
                    detail: format!("source refinement failed: {e}"),
                    iterations: records.clone(),
                })?
        };
        if source.len() > MAX_SOURCE_BYTES {
            return Err(CadLoopError::InvalidConfig(format!(
                "generated source exceeds {MAX_SOURCE_BYTES} byte limit"
            )));
        }

        let source_path = cfg
            .work_dir
            .join(format!("iter_{iteration}.{}", cfg.backend.extension()));
        let raw_stl = cfg.work_dir.join(format!("iter_{iteration}_raw.stl"));
        let repaired_stl = cfg.work_dir.join(format!("iter_{iteration}_repaired.stl"));
        let iter_step = cfg
            .output_step
            .as_ref()
            .filter(|_| cfg.backend == CadBackend::Build123d)
            .map(|_| cfg.work_dir.join(format!("iter_{iteration}.step")));

        fs::write(&source_path, &source)
            .map_err(|e| CadLoopError::Io(format!("write {}: {e}", source_path.display())))?;

        let mut rec = IterationRecord {
            iteration,
            source_path: source_path.clone(),
            raw_mesh_path: None,
            step_path: None,
            compile_error: None,
            repair_error: None,
            metrics: None,
            preview_sheet: None,
            critique: None,
        };

        let compiled_step = match drivers.compile(
            cfg.backend,
            &source_path,
            &raw_stl,
            iter_step.as_deref(),
            &cfg.defines,
            cfg.timeout,
            &cancelled,
        ) {
            Ok(step) => step,
            Err(err) => {
                if cancelled() {
                    return Err(CadLoopError::Cancelled);
                }
                rec.compile_error = Some(err.clone());
                last_error = format!("iteration {iteration} compile error: {err}");
                feedback.push(last_error.clone());
                records.push(rec);
                continue;
            }
        };
        rec.raw_mesh_path = Some(raw_stl.clone());
        rec.step_path = compiled_step.clone();

        let repaired = match drivers.repair_and_check(
            &raw_stl,
            &repaired_stl,
            cfg.build_volume_mm,
            cfg.timeout,
            &cancelled,
        ) {
            Ok(ok) => ok,
            Err(err) => {
                if cancelled() {
                    return Err(CadLoopError::Cancelled);
                }
                let msg = err.to_string();
                rec.repair_error = Some(msg.clone());
                last_error = format!("iteration {iteration} repair gate error: {msg}");
                feedback.push(last_error.clone());
                records.push(rec);
                continue;
            }
        };
        rec.metrics = Some(repaired.metrics().clone());

        let preview_sheet = if cfg.render_preview {
            match drivers.render_four_view(repaired.repaired_path(), cfg.timeout, &cancelled) {
                Ok(sheet) => sheet,
                Err(err) => {
                    if cfg.require_visual_review {
                        return Err(CadLoopError::VisualReviewRequired(err));
                    }
                    feedback.push(format!("preview skipped: {err}"));
                    None
                }
            }
        } else {
            None
        };
        rec.preview_sheet = preview_sheet.clone();

        let critique = if let Some(sheet) = &preview_sheet {
            match drivers.critique_four_view(&cfg.prompt, sheet, repaired.metrics(), &cancelled) {
                Ok(c) => c,
                Err(err) => {
                    if cfg.require_visual_review {
                        return Err(CadLoopError::VisualReviewRequired(err));
                    }
                    feedback.push(format!("VLM critique skipped: {err}"));
                    None
                }
            }
        } else {
            if cfg.require_visual_review {
                return Err(CadLoopError::VisualReviewRequired(
                    "Blender 4-view preview was not rendered".into(),
                ));
            }
            None
        };
        rec.critique = critique.clone();

        let accepted = match &critique {
            Some(c) => c.approved,
            None => !cfg.require_visual_review,
        };
        if !accepted {
            if let Some(c) = &critique {
                let mut msg = format!("iteration {iteration} VLM critique: {}", c.summary);
                if !c.issues.is_empty() {
                    msg.push_str("; issues: ");
                    msg.push_str(&c.issues.join(", "));
                }
                feedback.push(msg);
            }
        }

        last_repaired = Some((repaired, compiled_step, preview_sheet));
        records.push(rec);

        if accepted {
            break;
        }
    }

    let Some((repaired, compiled_step, preview_sheet)) = last_repaired else {
        return Err(CadLoopError::RepairGateFailed {
            detail: last_error,
            iterations: records,
        });
    };

    let converged = records.last().is_some_and(|r| {
        r.compile_error.is_none()
            && r.repair_error.is_none()
            && r.critique.as_ref().is_none_or(|c| c.approved)
    });

    let final_step = if let (Some(src), Some(dst)) = (&compiled_step, &cfg.output_step) {
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| CadLoopError::Io(format!("create step dir: {e}")))?;
            }
        }
        fs::copy(src, dst).map_err(|e| CadLoopError::Io(format!("copy STEP: {e}")))?;
        Some(dst.clone())
    } else {
        None
    };

    let extra = [
        ("nyx_cad_backend", cfg.backend.as_str()),
        (
            "nyx_cad_converged",
            if converged { "true" } else { "false" },
        ),
    ];
    let threemf_info = export_repaired_3mf(&repaired, &cfg.output_3mf, &extra)
        .map_err(|e| CadLoopError::Export(e.to_string()))?;

    Ok(CadLoopOutcome {
        backend: cfg.backend,
        converged,
        iterations: records,
        repaired,
        output_3mf: cfg.output_3mf.clone(),
        output_step: final_step,
        preview_sheet,
        threemf_info,
    })
}

/// Optional callback for running a local VLM critique on the Workbench 4-view sheet.
pub type CritiqueFn<'a> = Box<
    dyn FnMut(
            &str,
            &Path,
            &MeshInspect,
            &dyn Fn() -> bool,
        ) -> Result<Option<CritiqueVerdict>, String>
        + 'a,
>;

/// Real host drivers wiring OpenSCAD CLI, `nyx-mesh-worker`, Blender Workbench 4-view,
/// and an optional local VLM critique callback.
pub struct HostCadDrivers<'a> {
    pub config_dir: PathBuf,
    pub build_volume_mm: [f64; 3],
    pub openscad: Option<PathBuf>,
    pub worker: &'a mut MeshWorkerClient,
    pub blender: Option<Blender>,
    pub preview_size: u32,
    pub critique: Option<CritiqueFn<'a>>,
}

impl<'a> CadLoopDrivers for HostCadDrivers<'a> {
    /// The only generator here is a fixed template, which would replace the
    /// caller's script or repeat itself.
    fn refines(&self) -> bool {
        false
    }

    fn generate_source(
        &mut self,
        backend: CadBackend,
        prompt: &str,
        _iteration: usize,
        _feedback: &[String],
    ) -> Result<String, String> {
        if !asks_for_bracket(prompt) {
            return Err(SOURCE_NEEDED.into());
        }
        let spec = parse_bracket_spec(prompt, self.build_volume_mm);
        Ok(match backend {
            CadBackend::OpenScad => render_bracket_scad(&spec),
            CadBackend::Build123d => render_bracket_build123d(&spec),
        })
    }

    fn compile(
        &mut self,
        backend: CadBackend,
        source_path: &Path,
        raw_stl: &Path,
        step_out: Option<&Path>,
        defines: &BTreeMap<String, String>,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, String> {
        match backend {
            CadBackend::OpenScad => {
                let bin = self
                    .openscad
                    .clone()
                    .or_else(|| find_openscad(&self.config_dir))
                    .ok_or_else(|| {
                        "OpenSCAD CLI not found; install it into bin/openscad or set OPENSCAD_BIN"
                            .to_string()
                    })?;
                let req = OpenScadRequest {
                    input_scad: source_path.to_path_buf(),
                    output_path: raw_stl.to_path_buf(),
                    defines: defines.clone(),
                    timeout,
                };
                compile_openscad(&bin, &req, cancelled).map_err(|e| e.to_string())?;
                Ok(None)
            }
            CadBackend::Build123d => {
                let script = fs::read_to_string(source_path)
                    .map_err(|e| format!("read build123d source: {e}"))?;
                let mut params = serde_json::Map::new();
                for (k, v) in defines {
                    params.insert(k.clone(), serde_json::Value::String(v.clone()));
                }
                let req = BrepCompileRequest {
                    script,
                    stl_path: raw_stl.to_path_buf(),
                    step_path: step_out.map(Path::to_path_buf),
                    params,
                    tolerance_mm: 0.05,
                    angular_tolerance_deg: 5.0,
                };
                let compiled: BrepCompileResult = self
                    .worker
                    .compile_brep(&req, timeout, cancelled)
                    .map_err(|e| e.to_string())?;
                Ok(compiled.step_path.map(PathBuf::from))
            }
        }
    }

    fn repair_and_check(
        &mut self,
        raw_stl: &Path,
        repaired_stl: &Path,
        build_volume_mm: [f64; 3],
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<RepairedMesh, RepairGateError> {
        run_mandatory_repair(
            self.worker,
            raw_stl,
            repaired_stl,
            build_volume_mm,
            timeout,
            cancelled,
        )
    }

    fn render_four_view(
        &mut self,
        repaired_stl: &Path,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<PathBuf>, String> {
        let app = match &self.blender {
            Some(b) => Some(b.clone()),
            None => blender::find(&self.config_dir)
                .filter(|found| found.version.support() != blender::Support::TooOld),
        };
        let Some(app) = app else {
            return Ok(None);
        };
        let ask = preview::Ask {
            file: repaired_stl,
            renderer: preview::Renderer::Workbench,
            size: self
                .preview_size
                .clamp(preview::MIN_SIZE, preview::MAX_SIZE),
            timeout,
        };
        let made =
            preview::render(&self.config_dir, &app, &ask, cancelled).map_err(|e| e.to_string())?;
        Ok(Some(made.picture(&self.config_dir, preview::SHEET)))
    }

    fn critique_four_view(
        &mut self,
        prompt: &str,
        sheet_png: &Path,
        metrics: &MeshInspect,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<CritiqueVerdict>, String> {
        match &mut self.critique {
            Some(cb) => cb(prompt, sheet_png, metrics, cancelled),
            None => Ok(None),
        }
    }
}
