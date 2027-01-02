//! Sealed Python geometry worker sidecar (`manifold3d` + `trimesh`).
//!
//! Mirrors `matter_sidecar.rs`: the worker is not bundled in the installer,
//! downloads lazily with SHA-256 verification and a seal receipt, and speaks
//! line-delimited JSON-RPC 2.0 over stdio.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::http::{self, Opts};
use crate::matter_sidecar::{extract_archive, is_sealed, seal_install, Fetch};
use crate::model_download::sha256_hex;
use crate::proc_util::{command, isolate_process_tree, TreeGuard};
use crate::runtime_download::{find_on_path, platform_key, PlatformAsset};
use crate::ssrf::runtime_download_url_ok;

const MANIFEST_JSON: &str = include_str!("../../data/mesh_worker_sidecar.json");

/// Relative install dir under `{config}`.
pub const INSTALL_DIR: &str = "bin/mesh-worker";
/// Expected entry name inside the sealed archive.
pub const ENTRY_NAME: &str = "mesh-worker";
/// Cap on JSON-RPC lines read from the worker stdout.
const LINE_CAP: usize = 1 << 20;
/// Refuse a download larger than this. A PyInstaller onedir of numpy + manifold
/// is well under 200 MiB compressed; 400 MiB leaves room to grow.
const MAX_ARCHIVE_BYTES: u64 = 400 * 1024 * 1024;
const DOWNLOAD_REDIRECTS: usize = 8;
const USER_AGENT: &str = "NyxAgent-mesh-worker";

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Deserialize)]
struct ManifestFile {
    version: String,
    platforms: std::collections::BTreeMap<String, PlatformAsset>,
}

/// Pinned mesh-worker archive for one OS/arch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub asset: PlatformAsset,
    pub platform_key: String,
}

fn parse_manifest() -> Result<ManifestFile, String> {
    serde_json::from_str(MANIFEST_JSON).map_err(|e| format!("mesh worker manifest: {e}"))
}

pub fn manifest_for_host() -> Option<Manifest> {
    manifest_for_key(platform_key()?)
}

pub fn manifest_for_key(key: &str) -> Option<Manifest> {
    let file = parse_manifest().ok()?;
    let asset = file.platforms.get(key)?.clone();
    Some(Manifest {
        version: file.version,
        asset,
        platform_key: key.to_string(),
    })
}

/// Refuse bad URLs, hashes, or unknown archive formats in the embedded manifest.
pub fn validate_manifest_urls() -> Result<(), String> {
    let file = parse_manifest()?;
    for (key, asset) in &file.platforms {
        runtime_download_url_ok(&asset.url).map_err(|e| format!("{key}: {e}"))?;
        if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{key}: sha256 must be 64 hex digits"));
        }
        if asset.archive_format().is_none() {
            return Err(format!("{key}: unknown format {}", asset.format));
        }
    }
    Ok(())
}

/// `{config}/bin/mesh-worker`.
pub fn install_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(INSTALL_DIR)
}

fn entry_path(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join(format!("{ENTRY_NAME}.exe"))
    } else {
        dir.join(ENTRY_NAME)
    }
}

fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn resolved_entry(dir: &Path) -> Option<PathBuf> {
    let entry = entry_path(dir);
    if entry.is_file() {
        return Some(entry);
    }
    let alt = dir.join(ENTRY_NAME);
    alt.is_file().then_some(alt)
}

/// Installed binary only when the host manifest's seal receipt is present.
pub fn sealed_entry(config_dir: &Path) -> Option<PathBuf> {
    let manifest = manifest_for_host()?;
    let dir = install_dir(config_dir);
    if !is_sealed(&dir, &manifest.asset.sha256, &manifest.version) {
        return None;
    }
    resolved_entry(&dir)
}

/// Bytes received so far while the mesh worker archive downloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub received: u64,
    pub total: Option<u64>,
}

/// HTTPS GitHub Releases fetch for the pinned mesh-worker archive. It asks the
/// caller's egress guard before every hop, which writes the net log line.
pub struct HttpFetch<G>(pub G);

impl<G: Fn(&str) -> Result<(), String> + Send + Sync> HttpFetch<G> {
    fn get(&self, url: &str, what: &str) -> Result<(http::Response, Option<u64>), String> {
        let check = |hop: &str| {
            runtime_download_url_ok(hop)?;
            (self.0)(hop)
        };
        let agent = http::agent(Opts {
            connect: Duration::from_secs(20),
            read: Some(Duration::from_secs(120)),
            redirects: 0,
            public_only: true,
            ..Default::default()
        });
        let resp = http::get_following(
            &agent,
            url,
            &[("user-agent", USER_AGENT)],
            DOWNLOAD_REDIRECTS,
            &format!("while downloading {what}"),
            &check,
        )?;
        if !(200..300).contains(&resp.status()) {
            return Err(format!(
                "Couldn't download {what} (HTTP {}).",
                resp.status()
            ));
        }
        let total = resp
            .header("content-length")
            .and_then(|v| v.trim().parse::<u64>().ok());
        Ok((resp, total))
    }
}

/// The same guarded download, streamed, for the pinned CAD and resin tools.
impl<G: Fn(&str) -> Result<(), String> + Send + Sync> crate::runtime_download::Fetch
    for HttpFetch<G>
{
    fn open(&self, url: &str, _offset: u64) -> Result<crate::model_download::Opened, String> {
        let (resp, total) = self.get(url, "the tool")?;
        Ok((Box::new(resp.into_reader()), 0, total))
    }
}

impl<G: Fn(&str) -> Result<(), String> + Send + Sync> Fetch for HttpFetch<G> {
    fn open(&self, url: &str) -> Result<Vec<u8>, String> {
        self.open_with_progress(url, &mut |_, _| {})
    }

    fn open_with_progress(
        &self,
        url: &str,
        on: &mut dyn FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, String> {
        let (resp, total) = self.get(url, "the mesh repair tool")?;
        if total.is_some_and(|n| n > MAX_ARCHIVE_BYTES) {
            return Err("The mesh repair tool download is larger than expected.".into());
        }
        let mut reader = resp.into_reader();
        let mut bytes = Vec::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Couldn't download the mesh repair tool: {e}"))?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
            if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
                return Err("The mesh repair tool download is larger than expected.".into());
            }
            on(bytes.len() as u64, total);
        }
        Ok(bytes)
    }
}

/// True when a sealed install or a source-checkout Python worker can run.
pub fn worker_ready(config_dir: &Path) -> bool {
    launch_without_download(config_dir).is_some()
}

/// Sealed install, then Python from a source checkout. Never downloads.
pub fn launch_without_download(config_dir: &Path) -> Option<WorkerLaunch> {
    if let Some(entry) = sealed_entry(config_dir) {
        return Some(WorkerLaunch::binary(entry));
    }
    let python = dev_python()?;
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if repo
        .join("sidecars/mesh-worker/mesh_worker/main.py")
        .is_file()
    {
        return Some(WorkerLaunch::python_dev(&python, &repo));
    }
    None
}

/// Download the host archive when nothing can run the worker yet.
pub fn ensure_installed(
    config_dir: &Path,
    fetch: &dyn Fetch,
    on: &mut dyn FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    if let Some(launch) = launch_without_download(config_dir) {
        return Ok(launch.program);
    }
    let manifest = manifest_for_host()
        .ok_or_else(|| "No mesh repair tool build is pinned for this computer.".to_string())?;
    download_and_seal_progress(config_dir, &manifest, fetch, on)
}

/// Download `manifest` into `{config}/bin/mesh-worker`, verify SHA-256, and seal.
/// A mismatched hash is refused, wiped, and never sealed.
pub fn download_and_seal(
    config_dir: &Path,
    manifest: &Manifest,
    fetch: &dyn Fetch,
) -> Result<PathBuf, String> {
    download_and_seal_progress(config_dir, manifest, fetch, &mut |_| {})
}

/// [`download_and_seal`] with download progress.
pub fn download_and_seal_progress(
    config_dir: &Path,
    manifest: &Manifest,
    fetch: &dyn Fetch,
    on: &mut dyn FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    let dir = install_dir(config_dir);
    if is_sealed(&dir, &manifest.asset.sha256, &manifest.version) {
        if let Some(entry) = resolved_entry(&dir) {
            return Ok(entry);
        }
    }

    let bytes = fetch.open_with_progress(&manifest.asset.url, &mut |received, total| {
        on(DownloadProgress { received, total });
    })?;
    if manifest.asset.size > 1 && bytes.len() as u64 != manifest.asset.size {
        return Err(format!(
            "The mesh repair tool download was {} bytes, expected {}.",
            bytes.len(),
            manifest.asset.size
        ));
    }
    let got = sha256_hex(&bytes);
    let want = manifest.asset.sha256.to_ascii_lowercase();
    if got != want {
        let _ = fs::remove_dir_all(&dir);
        return Err(
            "The mesh repair tool download did not match its checksum, so it was refused.".into(),
        );
    }

    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let fmt = manifest
        .asset
        .archive_format()
        .ok_or_else(|| "mesh worker archive format".to_string())?;
    extract_archive(&bytes, fmt, &dir)?;
    if let Some(entry) = resolved_entry(&dir) {
        make_executable(&entry);
    }

    let Some(entry) = resolved_entry(&dir) else {
        let _ = fs::remove_dir_all(&dir);
        return Err("mesh worker archive is missing the entry binary".into());
    };

    seal_install(&dir, &manifest.asset.sha256, &manifest.version)?;
    if !is_sealed(&dir, &manifest.asset.sha256, &manifest.version) {
        return Err("mesh worker seal write failed".into());
    }
    Ok(entry)
}

/// Python on `PATH`, for running the worker from a source checkout. An
/// installed app never uses it. Windows' "get Python from the Store" stand-ins
/// are empty files and don't count.
pub fn dev_python() -> Option<PathBuf> {
    ["python3", "python"].into_iter().find_map(|name| {
        find_on_path(&format!("{name}{}", std::env::consts::EXE_SUFFIX))
            .filter(|path| path.metadata().is_ok_and(|meta| meta.len() > 0))
    })
}

/// Why nothing can check, repair or split a mesh when no worker is found.
pub const MISSING: &str = "the mesh repair tool is not installed";

/// How to spawn the mesh-worker process.
#[derive(Debug, Clone)]
pub struct WorkerLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub dir: Option<PathBuf>,
}

impl WorkerLaunch {
    /// Spawn a sealed binary installed under `{config}/bin/mesh-worker`.
    pub fn binary(entry: PathBuf) -> Self {
        Self {
            program: entry,
            args: Vec::new(),
            env: Vec::new(),
            dir: None,
        }
    }

    /// Spawn the Python module directly from `sidecars/mesh-worker` for tests/dev.
    pub fn python_dev(python: &Path, repo_root: &Path) -> Self {
        Self {
            program: python.to_path_buf(),
            args: vec!["-m".into(), "mesh_worker.main".into()],
            env: Vec::new(),
            dir: Some(repo_root.join("sidecars/mesh-worker")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshBounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub extents: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshInspect {
    pub vertex_count: usize,
    pub face_count: usize,
    pub is_watertight: bool,
    pub is_winding_consistent: bool,
    pub euler_number: i64,
    pub volume_mm3: f64,
    pub surface_area_mm2: f64,
    pub bounds_mm: MeshBounds,
    pub fits_build_volume: bool,
    pub overhang_face_count: usize,
    pub overhang_area_ratio: f64,
    pub needs_supports: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshRepair {
    pub output_path: String,
    pub repaired: bool,
    pub vertex_count: usize,
    pub face_count: usize,
    pub is_watertight: bool,
    pub is_winding_consistent: bool,
    pub volume_mm3: f64,
    pub surface_area_mm2: f64,
    pub bounds_mm: MeshBounds,
    pub fits_build_volume: bool,
    pub overhang_face_count: usize,
    pub overhang_area_ratio: f64,
    pub needs_supports: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitRequest {
    pub input_path: PathBuf,
    pub output_dir: PathBuf,
    pub plane_origin: [f64; 3],
    pub plane_normal: [f64; 3],
    pub add_dowels: bool,
    pub dowel_diameter_mm: f64,
    pub dowel_depth_mm: f64,
    pub dowel_clearance_mm: f64,
    pub dowel_count: usize,
    pub format: String,
}

impl Default for SplitRequest {
    fn default() -> Self {
        Self {
            input_path: PathBuf::new(),
            output_dir: PathBuf::new(),
            plane_origin: [0.0, 0.0, 0.0],
            plane_normal: [0.0, 0.0, 1.0],
            add_dowels: true,
            dowel_diameter_mm: 4.0,
            dowel_depth_mm: 6.0,
            dowel_clearance_mm: 0.2,
            dowel_count: 2,
            format: "stl".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshSplit {
    pub part_a_path: String,
    pub part_b_path: String,
    pub part_a: MeshInspect,
    pub part_b: MeshInspect,
    pub dowels_added: usize,
    pub dowel_centers_mm: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshCheckItem {
    pub name: String,
    pub verdict: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshCheck {
    pub ok: bool,
    pub checks: Vec<MeshCheckItem>,
    pub metrics: MeshInspect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CadCapabilities {
    pub available: bool,
    pub version: Option<String>,
    pub license: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrepCompileRequest {
    pub script: String,
    pub stl_path: PathBuf,
    pub step_path: Option<PathBuf>,
    pub params: serde_json::Map<String, Value>,
    pub tolerance_mm: f64,
    pub angular_tolerance_deg: f64,
}

impl Default for BrepCompileRequest {
    fn default() -> Self {
        Self {
            script: String::new(),
            stl_path: PathBuf::new(),
            step_path: None,
            params: serde_json::Map::new(),
            tolerance_mm: 0.05,
            angular_tolerance_deg: 5.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrepCompileResult {
    pub stl_path: String,
    pub step_path: Option<String>,
    pub volume_mm3: f64,
    pub bounds_mm: MeshBounds,
    pub build123d_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerError {
    SpawnFailed(String),
    Cancelled,
    TimedOut,
    Protocol(String),
    Remote(String),
}

impl std::fmt::Display for WorkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SpawnFailed(msg) => write!(f, "mesh worker spawn failed: {msg}"),
            Self::Cancelled => write!(f, "mesh worker operation cancelled"),
            Self::TimedOut => write!(f, "mesh worker operation timed out"),
            Self::Protocol(msg) => write!(f, "mesh worker protocol error: {msg}"),
            Self::Remote(msg) => write!(f, "mesh worker error: {msg}"),
        }
    }
}

impl std::error::Error for WorkerError {}

enum StdoutMsg {
    Line(String),
    Closed,
    Err(String),
}

/// Live stdio JSON-RPC client for `nyx-mesh-worker`.
pub struct MeshWorkerClient {
    child: Child,
    tree: TreeGuard,
    stdin: ChildStdin,
    stdout_rx: Receiver<StdoutMsg>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_drain: Option<JoinHandle<()>>,
}

impl MeshWorkerClient {
    pub fn spawn(launch: &WorkerLaunch, ready_timeout: Duration) -> Result<Self, WorkerError> {
        let mut cmd = command(&launch.program);
        cmd.args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &launch.dir {
            cmd.current_dir(dir);
        }
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }
        isolate_process_tree(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| WorkerError::SpawnFailed(e.to_string()))?;
        let mut tree = TreeGuard::attach(&child);
        let Some(stdin) = child.stdin.take() else {
            tree.kill_now();
            let _ = child.kill();
            let _ = child.wait();
            return Err(WorkerError::SpawnFailed("stdin unavailable".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            tree.kill_now();
            let _ = child.kill();
            let _ = child.wait();
            return Err(WorkerError::SpawnFailed("stdout unavailable".into()));
        };
        let Some(stderr) = child.stderr.take() else {
            tree.kill_now();
            let _ = child.kill();
            let _ = child.wait();
            return Err(WorkerError::SpawnFailed("stderr unavailable".into()));
        };
        let stderr_drain = std::thread::spawn(move || drain_stderr(stderr));
        let (tx, stdout_rx) = mpsc::channel();
        let stdout_reader = std::thread::spawn(move || read_stdout_lines(stdout, tx));
        let mut client = Self {
            child,
            tree,
            stdin,
            stdout_rx,
            stdout_reader: Some(stdout_reader),
            stderr_drain: Some(stderr_drain),
        };
        client.wait_ready(ready_timeout)?;
        Ok(client)
    }

    fn wait_ready(&mut self, timeout: Duration) -> Result<(), WorkerError> {
        let deadline = Instant::now() + timeout;
        loop {
            let line = self.read_line(deadline, &|| false)?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("method").and_then(Value::as_str) == Some("ready") {
                return Ok(());
            }
        }
    }

    fn read_line(
        &mut self,
        deadline: Instant,
        cancelled: &impl Fn() -> bool,
    ) -> Result<String, WorkerError> {
        loop {
            if cancelled() {
                self.kill_now();
                return Err(WorkerError::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                self.kill_now();
                return Err(WorkerError::TimedOut);
            }
            let step = (deadline - now).min(Duration::from_millis(25));
            match self.stdout_rx.recv_timeout(step) {
                Ok(StdoutMsg::Line(line)) => return Ok(line),
                Ok(StdoutMsg::Closed) => {
                    return Err(WorkerError::Protocol("worker closed stdout".into()))
                }
                Ok(StdoutMsg::Err(e)) => return Err(WorkerError::Protocol(e)),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(WorkerError::Protocol("worker stdout disconnected".into()))
                }
            }
        }
    }

    fn call(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<Value, WorkerError> {
        if cancelled() {
            self.kill_now();
            return Err(WorkerError::Cancelled);
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line =
            serde_json::to_vec(&req).map_err(|e| WorkerError::Protocol(e.to_string()))?;
        line.push(b'\n');
        self.stdin
            .write_all(&line)
            .and_then(|()| self.stdin.flush())
            .map_err(|e| WorkerError::Protocol(format!("write failed: {e}")))?;

        let deadline = Instant::now() + timeout;
        loop {
            let raw = self.read_line(deadline, &cancelled)?;
            let v: Value = serde_json::from_str(&raw)
                .map_err(|e| WorkerError::Protocol(format!("invalid JSON: {e}")))?;
            if v.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(err) = v.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string();
                return Err(WorkerError::Remote(msg));
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn inspect(
        &mut self,
        path: &Path,
        build_volume_mm: [f64; 3],
        overhang_deg: f64,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<MeshInspect, WorkerError> {
        let val = self.call(
            "inspect",
            json!({
                "path": path,
                "build_volume_mm": build_volume_mm,
                "overhang_deg": overhang_deg,
            }),
            timeout,
            cancelled,
        )?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn repair(
        &mut self,
        input_path: &Path,
        output_path: &Path,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<MeshRepair, WorkerError> {
        let val = self.call(
            "repair",
            json!({
                "input_path": input_path,
                "output_path": output_path,
            }),
            timeout,
            cancelled,
        )?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn repair_for_volume(
        &mut self,
        input_path: &Path,
        output_path: &Path,
        build_volume_mm: [f64; 3],
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<MeshRepair, WorkerError> {
        let val = self.call(
            "repair",
            json!({
                "input_path": input_path,
                "output_path": output_path,
                "build_volume_mm": build_volume_mm,
            }),
            timeout,
            cancelled,
        )?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn plane_split(
        &mut self,
        req: &SplitRequest,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<MeshSplit, WorkerError> {
        let val = self.call(
            "plane_split",
            json!({
                "input_path": req.input_path,
                "output_dir": req.output_dir,
                "plane_origin": req.plane_origin,
                "plane_normal": req.plane_normal,
                "add_dowels": req.add_dowels,
                "dowel_diameter_mm": req.dowel_diameter_mm,
                "dowel_depth_mm": req.dowel_depth_mm,
                "dowel_clearance_mm": req.dowel_clearance_mm,
                "dowel_count": req.dowel_count,
                "format": req.format,
            }),
            timeout,
            cancelled,
        )?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn split_to_fit(
        &mut self,
        input_path: &Path,
        output_dir: &Path,
        build_volume_mm: [f64; 3],
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<Value, WorkerError> {
        self.call(
            "split_to_fit",
            json!({
                "input_path": input_path,
                "output_dir": output_dir,
                "build_volume_mm": build_volume_mm,
                "add_dowels": true,
                "dowel_diameter_mm": 4.0,
                "dowel_depth_mm": 6.0,
                "dowel_clearance_mm": 0.2,
                "dowel_count": 2,
                "format": "stl",
            }),
            timeout,
            cancelled,
        )
    }

    pub fn check(
        &mut self,
        path: &Path,
        build_volume_mm: [f64; 3],
        overhang_deg: f64,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<MeshCheck, WorkerError> {
        let val = self.call(
            "check",
            json!({
                "path": path,
                "build_volume_mm": build_volume_mm,
                "overhang_deg": overhang_deg,
            }),
            timeout,
            cancelled,
        )?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn cad_capabilities(
        &mut self,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<CadCapabilities, WorkerError> {
        let val = self.call("cad_capabilities", json!({}), timeout, cancelled)?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn compile_brep(
        &mut self,
        req: &BrepCompileRequest,
        timeout: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<BrepCompileResult, WorkerError> {
        let val = self.call(
            "compile_brep",
            json!({
                "script": req.script,
                "stl_path": req.stl_path,
                "step_path": req.step_path,
                "params": req.params,
                "tolerance_mm": req.tolerance_mm,
                "angular_tolerance_deg": req.angular_tolerance_deg,
            }),
            timeout,
            cancelled,
        )?;
        serde_json::from_value(val).map_err(|e| WorkerError::Protocol(e.to_string()))
    }

    pub fn shutdown(mut self) {
        let _ = self.call("shutdown", json!({}), Duration::from_secs(2), || false);
        self.kill_now();
    }

    fn kill_now(&mut self) {
        self.tree.kill_now();
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(h) = self.stdout_reader.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_drain.take() {
            let _ = h.join();
        }
    }
}

impl Drop for MeshWorkerClient {
    fn drop(&mut self) {
        self.kill_now();
    }
}

fn read_stdout_lines(stdout: ChildStdout, tx: mpsc::Sender<StdoutMsg>) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut limited = (&mut reader).take((LINE_CAP + 1) as u64);
        match limited.read_until(b'\n', &mut buf) {
            Ok(0) => {
                let _ = tx.send(StdoutMsg::Closed);
                break;
            }
            Ok(_) if buf.len() > LINE_CAP => {
                let _ = tx.send(StdoutMsg::Err("mesh worker line exceeded 1 MiB cap".into()));
                break;
            }
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf).trim().to_string();
                if !line.is_empty() && tx.send(StdoutMsg::Line(line)).is_err() {
                    break;
                }
            }
            Err(e) => {
                let _ = tx.send(StdoutMsg::Err(e.to_string()));
                break;
            }
        }
    }
}

fn drain_stderr(mut stderr: ChildStderr) {
    let _ = std::io::copy(&mut stderr, &mut std::io::sink());
}
