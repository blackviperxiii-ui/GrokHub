//! Parametric CAD and local Gen3D agent tools (deferred `"cad"` toolset).
//!
//! - `cad_status`: read-only probe of OpenSCAD CLI (`--backend=Manifold`),
//!   `nyx-mesh-worker` + `build123d` (Apache-2.0), Blender headless 4-view,
//!   local VLM critique models, and loopback ComfyUI ROCm Gen3D.
//! - `cad_compile`: compile the caller's parametric CAD script (OpenSCAD, or
//!   `build123d` when the worker has it) -> mandatory repair gate -> Blender
//!   Workbench 4-view -> optional local VLM critique -> watertight `.3mf` export.
//! - `cad_gen3d`: optional local ComfyUI ROCm Gen3D, offered only when the
//!   server has its nodes (MIT defaults:
//!   `trellis2-4b-amd`, `triposg`, `partcrafter`; `hunyuan3d-2.1` gated for
//!   EU/UK/KR exclusion) -> mandatory repair gate -> watertight `.3mf` export.
//! - `cad_repair_export`: run the mandatory repair gate and build-volume check
//!   on an existing mesh and export a verified watertight `.3mf`.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
#[cfg(not(test))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use nyx_core::blender;
use nyx_core::http::{self, Agent, Opts};
use nyx_core::image_engine as ie;
use nyx_core::local_draft;
use nyx_core::local_setup;
use nyx_core::offline;
use nyx_core::print3d::cad::{asks_for_bracket, ensure_openscad, openscad_downloadable};
use nyx_core::print3d::gen3d::supported_models;
use nyx_core::print3d::{
    self, export_repaired_3mf, find_openscad, generate_and_repair, probe_comfyui, run_cad_loop,
    run_mandatory_repair, select_model, session, CadBackend, CadCapabilities, CadLoopConfig,
    CadLoopError, CritiqueFn, CritiqueVerdict, Gen3dLicenseKind, Gen3dLicensePolicy, Gen3dModel,
    HostCadDrivers, MeshInspect, MeshWorkerClient, WorkerLaunch, DEFAULT_COMFYUI_URL, GEN3D_MODELS,
    OPENSCAD_VERSION,
};
use nyx_core::proc_util;
use serde_json::{json, Value};

use super::{reach, str_field, ToolCtx, ToolOutput};
use crate::route::{local_image, local_sidecar, local_tie};

pub const STATUS: &str = "cad_status";
pub const COMPILE: &str = "cad_compile";
pub const GEN3D: &str = "cad_gen3d";
pub const REPAIR_EXPORT: &str = "cad_repair_export";

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 600_000;
const DEFAULT_PREVIEW_SIZE: u32 = 512;
const WORKER_READY_TIMEOUT: Duration = Duration::from_secs(15);
const VLM_TIMEOUT: Duration = Duration::from_secs(180);
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MESH_WORKER_ENV: &str = "MESH_WORKER_BIN";
/// Importing `build123d` takes seconds.
const BREP_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a tool list trusts the last look for ComfyUI.
const GEN3D_FRESH: Duration = Duration::from_secs(60);

pub fn run(ctx: &ToolCtx<'_>, name: &str, args: &Value) -> ToolOutput {
    let out = match name {
        STATUS => status(ctx, args),
        COMPILE => compile(ctx, args),
        GEN3D => gen3d(ctx, args),
        REPAIR_EXPORT => repair_export(ctx, args),
        other => Err(ToolOutput::err(format!("unknown CAD tool `{other}`"))),
    };
    out.unwrap_or_else(|e| e)
}

type Done = Result<ToolOutput, ToolOutput>;

fn timeout_from(args: &Value) -> Duration {
    Duration::from_millis(
        args.get("timeout_ms")
            .and_then(Value::as_u64)
            .filter(|&ms| ms > 0)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .min(MAX_TIMEOUT_MS),
    )
}

/// The volume the caller gave, or the one of the printer in use.
fn build_volume_from(config: &Path, args: &Value) -> Result<[f64; 3], ToolOutput> {
    let Some(raw) = args.get("build_volume_mm") else {
        return session::build_volume(config).map_err(ToolOutput::err);
    };
    let Some(arr) = raw.as_array() else {
        return Err(ToolOutput::err(
            "build_volume_mm must be a 3-element array [x, y, z] in mm",
        ));
    };
    if arr.len() != 3 {
        return Err(ToolOutput::err(
            "build_volume_mm must contain exactly 3 positive numbers",
        ));
    }
    let mut out = [0.0; 3];
    for (i, item) in arr.iter().enumerate() {
        let Some(v) = item.as_f64().filter(|v| v.is_finite() && *v > 0.0) else {
            return Err(ToolOutput::err(
                "build_volume_mm entries must be positive finite numbers",
            ));
        };
        out[i] = v;
    }
    Ok(out)
}

fn defines_from(args: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = args.get("defines").and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in obj {
        let val = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        out.insert(k.clone(), val);
    }
    out
}

/// Tests only: every CAD call on this thread uses `launch`, until dropped.
#[cfg(test)]
struct ForceWorker;

#[cfg(test)]
thread_local! {
    static FORCED_WORKER: std::cell::RefCell<Option<WorkerLaunch>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
impl ForceWorker {
    fn set(launch: WorkerLaunch) -> Self {
        FORCED_WORKER.with(|slot| *slot.borrow_mut() = Some(launch));
        Self
    }
}

#[cfg(test)]
impl Drop for ForceWorker {
    fn drop(&mut self) {
        support(|s| s.brep = None);
        FORCED_WORKER.with(|slot| *slot.borrow_mut() = None);
    }
}

fn find_worker_launch(config_dir: &Path, workspace: &Path) -> Option<WorkerLaunch> {
    #[cfg(test)]
    if let Some(launch) = FORCED_WORKER.with(|slot| slot.borrow().clone()) {
        return Some(launch);
    }
    if let Ok(raw) = std::env::var(MESH_WORKER_ENV) {
        let trimmed = raw.trim();
        let p = PathBuf::from(trimmed);
        if !trimmed.is_empty() && p.is_file() {
            return Some(WorkerLaunch::binary(p));
        }
    }
    if let Some(installed) = print3d::mesh_worker::sealed_entry(config_dir) {
        return Some(WorkerLaunch::binary(installed));
    }
    let dev_dir = workspace.join("sidecars/mesh-worker");
    if dev_dir.is_dir() {
        let python = print3d::mesh_worker::dev_python()?;
        return Some(WorkerLaunch::python_dev(&python, workspace));
    }
    None
}

/// The mesh worker download behind the egress guard. It sends no user data.
pub(crate) fn worker_fetch(config_dir: &Path) -> impl nyx_core::matter_sidecar::Fetch + '_ {
    print3d::mesh_worker::HttpFetch(move |hop: &str| {
        crate::harness::guard_quiet(config_dir, &crate::harness::EgressReq::new(hop, &[]))
    })
}

/// What the backends on this computer said they can do, so tool lists don't
/// ask again on every turn.
#[derive(Default)]
struct Support {
    /// The worker asked, and whether it has `build123d`.
    brep: Option<(PathBuf, bool)>,
    /// The ComfyUI server, when it was asked, and the models it can run.
    gen3d: Option<(String, Instant, Vec<&'static Gen3dModel>)>,
}

#[cfg(not(test))]
static SUPPORT: Mutex<Support> = Mutex::new(Support {
    brep: None,
    gen3d: None,
});

/// Tests only: the ComfyUI server tool lists on this thread look for.
#[cfg(test)]
struct ForceComfy;

#[cfg(test)]
thread_local! {
    static FORCED_COMFY: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static TEST_SUPPORT: std::cell::RefCell<Support> = std::cell::RefCell::default();
}

#[cfg(test)]
impl ForceComfy {
    fn set(url: &str) -> Self {
        FORCED_COMFY.with(|slot| *slot.borrow_mut() = Some(url.to_string()));
        Self
    }
}

/// Tests only: offers `cad_gen3d` on this thread while the guard lives.
#[cfg(test)]
pub(crate) fn offer_gen3d_for_tests() -> impl Drop {
    ForceComfy::set(&tests::spawn_fake_comfyui(tests::ALL_NODES))
}

#[cfg(test)]
impl Drop for ForceComfy {
    fn drop(&mut self) {
        FORCED_COMFY.with(|slot| *slot.borrow_mut() = None);
        TEST_SUPPORT.with(|s| *s.borrow_mut() = Support::default());
    }
}

#[cfg(not(test))]
fn support<T>(with: impl FnOnce(&mut Support) -> T) -> T {
    with(&mut SUPPORT.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(test)]
fn support<T>(with: impl FnOnce(&mut Support) -> T) -> T {
    TEST_SUPPORT.with(|s| with(&mut s.borrow_mut()))
}

fn remember_brep(launch: &WorkerLaunch, caps: &CadCapabilities) {
    support(|s| s.brep = Some((launch.program.clone(), caps.available)));
}

thread_local! {
    static HOST_HIDDEN: Cell<bool> = const { Cell::new(false) };
}

/// While held, tool lists on this thread offer no optional CAD backend, so
/// an offline eval measures the same tools on every computer.
pub(crate) struct HideHostBackends(bool);

impl HideHostBackends {
    pub(crate) fn enter() -> Self {
        Self(HOST_HIDDEN.replace(true))
    }
}

impl Drop for HideHostBackends {
    fn drop(&mut self) {
        HOST_HIDDEN.set(self.0);
    }
}

/// Whether the mesh worker here reports `build123d`. The worker the app
/// downloads ships without it, so only one the person provides is started
/// to ask.
fn brep_offered() -> bool {
    if HOST_HIDDEN.get() {
        return false;
    }
    let config = crate::perm::app_config_dir();
    let launch = find_worker_launch(&config, Path::new("")).or_else(|| {
        if cfg!(test) {
            return None;
        }
        print3d::mesh_worker::launch_without_download(&config)
    });
    let Some(launch) = launch else {
        return false;
    };
    if let Some((program, known)) = support(|s| s.brep.clone()) {
        if program == launch.program {
            return known;
        }
    }
    if print3d::mesh_worker::sealed_entry(&config).as_ref() == Some(&launch.program) {
        return false;
    }
    let caps = MeshWorkerClient::spawn(&launch, WORKER_READY_TIMEOUT)
        .ok()
        .and_then(|mut client| {
            let caps = client.cad_capabilities(BREP_PROBE_TIMEOUT, || false).ok();
            client.shutdown();
            caps
        });
    let available = caps.is_some_and(|c| c.available);
    support(|s| s.brep = Some((launch.program, available)));
    available
}

fn ask_gen3d(url: &str, timeout: Duration) -> Vec<&'static Gen3dModel> {
    let models = supported_models(url, timeout).unwrap_or_default();
    support(|s| {
        // A server without the nodes doesn't hide another one that has them.
        let keep = models.is_empty()
            && s.gen3d
                .as_ref()
                .is_some_and(|(u, _, m)| u != url && !m.is_empty());
        if !keep {
            s.gen3d = Some((url.to_string(), Instant::now(), models.clone()));
        }
    });
    models
}

/// The ComfyUI server tool lists look at, and the models it can run.
fn gen3d_offered() -> (String, Vec<&'static Gen3dModel>) {
    if HOST_HIDDEN.get() {
        return (DEFAULT_COMFYUI_URL.to_string(), Vec::new());
    }
    #[cfg(test)]
    let Some(default) = FORCED_COMFY.with(|slot| slot.borrow().clone()) else {
        return (DEFAULT_COMFYUI_URL.to_string(), Vec::new());
    };
    #[cfg(not(test))]
    let default = DEFAULT_COMFYUI_URL.to_string();
    let url = match support(|s| s.gen3d.clone()) {
        Some((url, at, models)) if at.elapsed() < GEN3D_FRESH => return (url, models),
        Some((url, _, models)) if !models.is_empty() => url,
        _ => default,
    };
    let models = ask_gen3d(&url, PROBE_TIMEOUT);
    (url, models)
}

/// Whether a ComfyUI server here has the nodes `cad_gen3d` needs.
pub fn gen3d_available() -> bool {
    !gen3d_offered().1.is_empty()
}

/// The model a call without `model` gets: never a restricted one.
fn default_gen3d(models: &[&'static Gen3dModel]) -> Option<&'static Gen3dModel> {
    models.iter().copied().find(|m| m.default_safe)
}

/// The guarded download for OpenSCAD. Tests reach no server.
fn tool_fetch(config_dir: &Path) -> impl nyx_core::runtime_download::Fetch + '_ {
    print3d::mesh_worker::HttpFetch(move |hop: &str| {
        if cfg!(test) {
            return Err("tests download nothing".into());
        }
        crate::harness::guard_quiet(config_dir, &crate::harness::EgressReq::new(hop, &[]))
    })
}

fn spawn_worker(config_dir: &Path, workspace: &Path) -> Result<MeshWorkerClient, ToolOutput> {
    if find_worker_launch(config_dir, workspace).is_none()
        && print3d::mesh_worker::launch_without_download(config_dir).is_none()
    {
        print3d::mesh_worker::ensure_installed(config_dir, &worker_fetch(config_dir), &mut |_| {})
            .map_err(|e| ToolOutput::err(format!("Nothing was made: {e}")))?;
    }
    let launch = find_worker_launch(config_dir, workspace)
        .or_else(|| print3d::mesh_worker::launch_without_download(config_dir))
        .ok_or_else(|| {
        ToolOutput::err(format!(
            "Nothing was made: {}. Every model has to pass its checks before it is saved as 3MF. {MESH_WORKER_ENV} can name a copy of the tool.",
            print3d::mesh_worker::MISSING
        ))
    })?;
    MeshWorkerClient::spawn(&launch, WORKER_READY_TIMEOUT)
        .map_err(|e| ToolOutput::err(format!("failed to start mesh-worker: {e}")))
}

struct LocalVlmFiles {
    id: &'static str,
    model: PathBuf,
    mmproj: PathBuf,
}

fn find_local_vlm() -> Option<LocalVlmFiles> {
    let models_dir = local_draft::models_root()?;
    if let Some(cad_vlm) = local_setup::model_by_id("qwen3-vl-8b-instruct-cad-q4_k_m") {
        if let Some(proj_id) = cad_vlm.projector {
            if let Some(proj) = local_setup::model_by_id(proj_id) {
                let m = models_dir.join(cad_vlm.file);
                let p = models_dir.join(proj.file);
                if m.is_file() && p.is_file() {
                    return Some(LocalVlmFiles {
                        id: cad_vlm.id,
                        model: m,
                        mmproj: p,
                    });
                }
            }
        }
    }
    let guard = ie::guard_model(&models_dir)?;
    let (model, mmproj) = ie::guard_files(&models_dir, guard)?;
    Some(LocalVlmFiles {
        id: guard.id,
        model,
        mmproj,
    })
}

fn validate_loopback_vlm_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = url::Url::parse(trimmed).map_err(|e| format!("invalid vlm_endpoint: {e}"))?;
    if parsed.scheme() != "http" {
        return Err("vlm_endpoint must use http:// on loopback".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "vlm_endpoint missing host".to_string())?;
    let clean = host.trim_start_matches('[').trim_end_matches(']');
    let is_loopback = clean.eq_ignore_ascii_case("localhost")
        || clean
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !is_loopback {
        return Err(format!(
            "vlm_endpoint must target loopback only, got `{host}`"
        ));
    }
    offline::check_url(trimmed).map_err(|e| e.to_string())?;
    Ok(trimmed.to_string())
}

fn local_vlm_agent(timeout: Duration) -> Agent {
    http::agent(Opts {
        connect: Duration::from_secs(5),
        read: Some(timeout),
        redirects: 0,
        resolve: Some(http::loopback_only_resolve),
        ..Default::default()
    })
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn parse_critique_reply(text: &str) -> CritiqueVerdict {
    let trimmed = text.trim();
    let json_slice = if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        &trimmed[start..=end]
    } else {
        trimmed
    };
    if let Ok(v) = serde_json::from_str::<Value>(json_slice) {
        let approved = v
            .get("approved")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| !trimmed.to_ascii_lowercase().contains("reject"));
        let summary = v
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("visual check completed")
            .to_string();
        let issues = v
            .get("issues")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        return CritiqueVerdict {
            approved,
            summary,
            issues,
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    let approved = lower.contains("approved") && !lower.contains("not approved");
    CritiqueVerdict {
        approved,
        summary: if trimmed.is_empty() {
            "empty VLM critique response".into()
        } else {
            trimmed.chars().take(240).collect()
        },
        issues: Vec::new(),
    }
}

fn call_vlm_endpoint(
    base_url: &str,
    bearer: Option<&str>,
    prompt: &str,
    sheet_png: &Path,
    metrics: &MeshInspect,
    timeout: Duration,
) -> Result<CritiqueVerdict, String> {
    let base = validate_loopback_vlm_url(base_url)?;
    let png = std::fs::read(sheet_png).map_err(|e| format!("read 4-view sheet: {e}"))?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
    let instruction = format!(
        "Inspect this Blender Workbench 4-view sheet (front, right, top, iso) for the CAD request: {prompt}. \
         Measured size: {:.2} x {:.2} x {:.2} mm, watertight={}, volume={:.2} mm^3, needs_supports={}. \
         Reply ONLY as JSON: {{\"approved\": true|false, \"summary\": \"...\", \"issues\": [\"...\"]}}.",
        metrics.bounds_mm.extents[0],
        metrics.bounds_mm.extents[1],
        metrics.bounds_mm.extents[2],
        metrics.is_watertight,
        metrics.volume_mm3,
        metrics.needs_supports,
    );
    let body = json!({
        "messages": [{
            "role": "user",
            "content": [
                { "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{b64}") } },
                { "type": "text", "text": instruction },
            ],
        }],
        "max_tokens": 256,
        "temperature": 0,
    });
    let agent = local_vlm_agent(timeout);
    let mut req = agent
        .post(&format!("{base}/v1/chat/completions"))
        .header("Content-Type", "application/json");
    if let Some(tok) = bearer {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req
        .send_json(body)
        .map_err(|e| format!("local VLM request failed: {e}"))?;
    if (300..400).contains(&resp.status()) {
        return Err(format!(
            "local VLM redirected unexpectedly (HTTP {})",
            resp.status()
        ));
    }
    let reply: Value = resp
        .into_json()
        .map_err(|e| format!("local VLM response unreadable: {e}"))?;
    let text = reply["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default();
    Ok(parse_critique_reply(text))
}

fn run_local_vlm_critique(
    config_dir: &Path,
    endpoint_override: Option<&str>,
    prompt: &str,
    sheet_png: &Path,
    metrics: &MeshInspect,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<CritiqueVerdict>, String> {
    if let Some(ep) = endpoint_override {
        return call_vlm_endpoint(ep, None, prompt, sheet_png, metrics, VLM_TIMEOUT).map(Some);
    }
    let Some(vlm) = find_local_vlm() else {
        return Ok(None);
    };
    let Some(bin) = local_sidecar::find_binary(config_dir) else {
        return Ok(None);
    };
    let port = local_sidecar::free_loopback_port()?;
    let token = format!("{:x}{:x}", nyx_core::now_ms(), std::process::id());
    let mut cmd = proc_util::command(&bin);
    cmd.args(local_image::guard_args(&vlm.model, &vlm.mmproj, port))
        .env("LLAMA_API_KEY", &token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    proc_util::hide_windows_console(&mut cmd);
    let child = local_tie::spawn(cmd).map_err(|e| format!("failed to start local VLM: {e}"))?;
    let _guard = ChildGuard(child);
    let deadline = Instant::now() + VLM_TIMEOUT;
    while !local_sidecar::health_ok("127.0.0.1", port, &token, Duration::from_millis(500)) {
        if cancelled() {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("local VLM did not become healthy in time".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    call_vlm_endpoint(
        &format!("http://127.0.0.1:{port}"),
        Some(&token),
        prompt,
        sheet_png,
        metrics,
        VLM_TIMEOUT,
    )
    .map(Some)
}

fn attach_sheet(out: ToolOutput, sheet: Option<&Path>) -> ToolOutput {
    let Some(path) = sheet else {
        return out;
    };
    let Ok(bytes) = std::fs::read(path) else {
        return out;
    };
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    ToolOutput {
        image_data_url: Some(format!("data:image/png;base64,{b64}")),
        ..out
    }
}

fn status(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let config = crate::perm::app_config_dir();
    let openscad = find_openscad(&config);
    let blender_found =
        blender::find(&config).filter(|b| b.version.support() != blender::Support::TooOld);
    let worker_launch = find_worker_launch(&config, ctx.workspace);
    let brep = worker_launch.as_ref().and_then(|launch| {
        let mut client = MeshWorkerClient::spawn(launch, WORKER_READY_TIMEOUT).ok()?;
        let caps = client.cad_capabilities(BREP_PROBE_TIMEOUT, ctx.stop).ok();
        client.shutdown();
        if let Some(caps) = &caps {
            remember_brep(launch, caps);
        }
        caps
    });
    let vlm = find_local_vlm().map(|v| v.id);
    let comfy_url = {
        let raw = str_field(args, "comfyui_url");
        if raw.is_empty() {
            DEFAULT_COMFYUI_URL.to_string()
        } else {
            raw
        }
    };
    let comfy = probe_comfyui(&comfy_url, PROBE_TIMEOUT).ok();
    let models = if comfy.is_some() {
        ask_gen3d(&comfy_url, PROBE_TIMEOUT)
    } else {
        Vec::new()
    };
    let catalog: Vec<Value> = models
        .iter()
        .map(|m| {
            let (license, excluded) = match m.license {
                Gen3dLicenseKind::Mit => ("MIT".to_string(), json!([])),
                Gen3dLicenseKind::Restricted {
                    name,
                    excluded_regions,
                    notice,
                } => (format!("{name} ({notice})"), json!(excluded_regions)),
            };
            json!({
                "id": m.id,
                "name": m.name,
                "license": license,
                "default_safe": m.default_safe,
                "rocm_supported": m.rocm_supported,
                "excluded_regions": excluded,
            })
        })
        .collect();
    let report = json!({
        "openscad": {
            "installed": openscad.is_some(),
            "path": openscad.as_ref().map(|p| p.display().to_string()),
            "installs_on_first_use": openscad.is_none() && openscad_downloadable(),
            "pinned_version": OPENSCAD_VERSION,
            "backend": "Manifold",
            "license": "GPL-2.0+ (out-of-process only)",
        },
        "mesh_worker": {
            "available": worker_launch.is_some(),
            "build123d": brep,
        },
        "blender_workbench": {
            "available": blender_found.is_some(),
            "version": blender_found.as_ref().map(|b| b.version.to_string()),
        },
        "local_vlm": {
            "available": vlm.is_some(),
            "model_id": vlm,
        },
        "comfyui_rocm": {
            "url": comfy_url,
            "reachable": comfy.as_ref().is_some_and(|c| c.reachable),
            "rocm_detected": comfy.as_ref().is_some_and(|c| c.rocm_detected),
            "devices": comfy.map(|c| c.devices).unwrap_or_default(),
        },
        "gen3d_available": !models.is_empty(),
        "gen3d_default_model": default_gen3d(&models).map(|m| m.id),
        "gen3d_models": catalog,
    });
    Ok(ToolOutput::ok(
        serde_json::to_string_pretty(&report).unwrap_or_else(|_| report.to_string()),
    ))
}

fn compile(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let backend = match str_field(args, "backend").to_ascii_lowercase().as_str() {
        "" | "openscad" => CadBackend::OpenScad,
        "build123d" => CadBackend::Build123d,
        other => {
            return Err(ToolOutput::err(format!(
                "unknown backend `{other}`: use openscad or build123d"
            )))
        }
    };
    let prompt = str_field(args, "prompt");
    let source = args
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    if prompt.is_empty() && source.is_none() {
        return Err(ToolOutput::err("provide `source`, the script for the part"));
    }
    if source.is_none() && !asks_for_bracket(&prompt) {
        return Err(ToolOutput::err(format!(
            "Nothing was made: {}",
            print3d::cad::SOURCE_NEEDED
        )));
    }
    if let Some(src) = &source {
        if src.len() > print3d::cad::MAX_SOURCE_BYTES {
            return Err(ToolOutput::err(format!(
                "source is {} bytes, over the {} byte limit",
                src.len(),
                print3d::cad::MAX_SOURCE_BYTES
            )));
        }
        if crate::sudo_pass::names_helper(src) {
            return Err(ToolOutput::err(*crate::sudo_pass::HELPER_REFUSAL));
        }
    }
    let out_raw = str_field(args, "output_3mf");
    if out_raw.is_empty() {
        return Err(ToolOutput::err("output_3mf is required"));
    }
    let output_3mf = reach(ctx.workspace, &out_raw).map_err(ToolOutput::err)?;
    let output_step = {
        let raw = str_field(args, "output_step");
        if raw.is_empty() {
            None
        } else {
            Some(reach(ctx.workspace, &raw).map_err(ToolOutput::err)?)
        }
    };
    let build_volume_mm = build_volume_from(&crate::perm::app_config_dir(), args)?;
    let timeout = timeout_from(args);
    let config = crate::perm::app_config_dir();
    let blender_found =
        blender::find(&config).filter(|b| b.version.support() != blender::Support::TooOld);
    let render_preview = args
        .get("render_preview")
        .and_then(Value::as_bool)
        .unwrap_or(blender_found.is_some());
    let vlm_endpoint = {
        let raw = str_field(args, "vlm_endpoint");
        if raw.is_empty() {
            None
        } else {
            Some(validate_loopback_vlm_url(&raw).map_err(ToolOutput::err)?)
        }
    };
    let use_vlm = args
        .get("vlm_critique")
        .and_then(Value::as_bool)
        .unwrap_or(vlm_endpoint.is_some());

    let work_dir = output_3mf
        .parent()
        .unwrap_or(ctx.workspace)
        .join(format!(".nyx-cad-{}", nyx_core::now_ms()));
    let openscad = match backend {
        CadBackend::OpenScad => Some(
            ensure_openscad(&config, &tool_fetch(&config), ctx.stop)
                .map_err(|e| ToolOutput::err(format!("Nothing was made: {e}")))?,
        ),
        CadBackend::Build123d => None,
    };
    let mut worker = spawn_worker(&config, ctx.workspace)?;
    if backend == CadBackend::Build123d {
        let caps = worker.cad_capabilities(BREP_PROBE_TIMEOUT, ctx.stop);
        if let (Ok(caps), Some(launch)) = (&caps, find_worker_launch(&config, ctx.workspace)) {
            remember_brep(&launch, caps);
        }
        if !caps.is_ok_and(|c| c.available) {
            worker.shutdown();
            return Err(ToolOutput::err(
                "Nothing was made: the mesh worker on this computer has no build123d. Write the part in OpenSCAD.",
            ));
        }
    }
    let critique: Option<CritiqueFn<'_>> = if use_vlm {
        let cfg_clone = config.clone();
        let ep_clone = vlm_endpoint.clone();
        Some(Box::new(move |p, sheet, metrics, stop| {
            run_local_vlm_critique(&cfg_clone, ep_clone.as_deref(), p, sheet, metrics, stop)
        }))
    } else {
        None
    };
    let mut drivers = HostCadDrivers {
        config_dir: config.clone(),
        build_volume_mm,
        openscad,
        worker: &mut worker,
        blender: blender_found,
        preview_size: DEFAULT_PREVIEW_SIZE,
        critique,
    };
    let loop_cfg = CadLoopConfig {
        backend,
        prompt: if prompt.is_empty() {
            "parametric CAD part".into()
        } else {
            prompt
        },
        initial_source: source,
        work_dir: work_dir.clone(),
        output_3mf: output_3mf.clone(),
        output_step,
        build_volume_mm,
        // The caller fixes its own script from the error or critique it gets.
        max_iterations: 1,
        render_preview,
        require_visual_review: false,
        defines: defines_from(args),
        timeout,
    };
    let res = run_cad_loop(&loop_cfg, &mut drivers, ctx.stop);
    drop(drivers);
    worker.shutdown();
    let outcome = res.map_err(|e| {
        let _ = std::fs::remove_dir_all(&work_dir);
        let why = match e {
            CadLoopError::RepairGateFailed { detail, iterations } => iterations
                .into_iter()
                .find_map(|r| r.compile_error.or(r.repair_error))
                .unwrap_or(detail),
            other => other.to_string(),
        };
        ToolOutput::err(format!("Nothing was made: {why}"))
    })?;
    let m = outcome.repaired.metrics();
    let summary = json!({
        "backend": outcome.backend.as_str(),
        "converged": outcome.converged,
        "iterations": outcome.iterations.len(),
        "critique": outcome.iterations.last().and_then(|r| r.critique.as_ref()),
        "output_3mf": outcome.output_3mf.display().to_string(),
        "output_step": outcome.output_step.as_ref().map(|p| p.display().to_string()),
        "watertight": m.is_watertight,
        "volume_mm3": m.volume_mm3,
        "extents_mm": m.bounds_mm.extents,
        "fits_build_volume": m.fits_build_volume,
        "triangles": outcome.threemf_info.triangle_count,
        "repair_sha256": outcome.repaired.repaired_sha256(),
    });
    let out = ToolOutput::ok(
        serde_json::to_string_pretty(&summary).unwrap_or_else(|_| summary.to_string()),
    );
    Ok(attach_sheet(out, outcome.preview_sheet.as_deref()))
}

fn gen3d(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let prompt = str_field(args, "prompt");
    if prompt.is_empty() {
        return Err(ToolOutput::err("prompt is required"));
    }
    let out_raw = str_field(args, "output_3mf");
    if out_raw.is_empty() {
        return Err(ToolOutput::err("output_3mf is required"));
    }
    let output_3mf = reach(ctx.workspace, &out_raw).map_err(ToolOutput::err)?;
    let image_path = {
        let raw = str_field(args, "image_path");
        if raw.is_empty() {
            None
        } else {
            let p = reach(ctx.workspace, &raw).map_err(ToolOutput::err)?;
            if !p.is_file() {
                return Err(ToolOutput::err(format!("image not found: {}", p.display())));
            }
            Some(p)
        }
    };
    let model_id = {
        let raw = str_field(args, "model");
        if raw.is_empty() {
            None
        } else {
            Some(raw)
        }
    };
    let policy = Gen3dLicensePolicy {
        allow_restricted_models: args
            .get("accept_restricted_license")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        region_code: {
            let raw = str_field(args, "region");
            if raw.is_empty() {
                None
            } else {
                Some(raw)
            }
        },
    };
    // Validate license restriction before spawning mesh-worker or dialing ComfyUI.
    let named =
        select_model(model_id.as_deref(), &policy).map_err(|e| ToolOutput::err(e.to_string()))?;

    let comfy_url = {
        let raw = str_field(args, "comfyui_url");
        if raw.is_empty() {
            gen3d_offered().0
        } else {
            raw
        }
    };
    let models = supported_models(&comfy_url, PROBE_TIMEOUT)
        .map_err(|e| ToolOutput::err(format!("Nothing was made: {e}")))?;
    let model = match &model_id {
        Some(_) => models.iter().copied().find(|m| m.id == named.id),
        None => default_gen3d(&models),
    }
    .ok_or_else(|| {
        let ids: Vec<&str> = models.iter().map(|m| m.id).collect();
        ToolOutput::err(if ids.is_empty() {
            format!("Nothing was made: ComfyUI at {comfy_url} has none of the 3D nodes this tool needs.")
        } else {
            format!(
                "Nothing was made: ComfyUI at {comfy_url} lacks the nodes for {}. It can run: {}.",
                named.id,
                ids.join(", ")
            )
        })
    })?;
    let build_volume_mm = build_volume_from(&crate::perm::app_config_dir(), args)?;
    let seed = args.get("seed").and_then(Value::as_u64).unwrap_or(42);
    let timeout = timeout_from(args);
    let render_preview = args
        .get("render_preview")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let config = crate::perm::app_config_dir();
    let work_dir = output_3mf
        .parent()
        .unwrap_or(ctx.workspace)
        .join(format!(".nyx-gen3d-{}", nyx_core::now_ms()));
    let mut worker = spawn_worker(&config, ctx.workspace)?;
    let res = generate_and_repair(
        &comfy_url,
        Some(model.id),
        &policy,
        &prompt,
        image_path.as_deref(),
        seed,
        &work_dir,
        &output_3mf,
        build_volume_mm,
        &mut worker,
        timeout,
        ctx.stop,
    );
    worker.shutdown();
    let outcome = res.map_err(|e| ToolOutput::err(e.to_string()))?;
    let sheet = if render_preview {
        blender::find(&config)
            .filter(|b| b.version.support() != blender::Support::TooOld)
            .and_then(|app| {
                let ask = blender::preview::Ask {
                    file: outcome.repaired.repaired_path(),
                    renderer: blender::preview::Renderer::Workbench,
                    size: DEFAULT_PREVIEW_SIZE,
                    timeout,
                };
                blender::preview::render(&config, &app, &ask, ctx.stop)
                    .ok()
                    .map(|p| p.picture(&config, blender::preview::SHEET))
            })
    } else {
        None
    };
    let m = outcome.repaired.metrics();
    let summary = json!({
        "model_id": outcome.model_id,
        "model_name": outcome.model_name,
        "output_3mf": outcome.output_3mf.display().to_string(),
        "watertight": m.is_watertight,
        "volume_mm3": m.volume_mm3,
        "extents_mm": m.bounds_mm.extents,
        "fits_build_volume": m.fits_build_volume,
        "triangles": outcome.threemf_info.triangle_count,
        "repair_sha256": outcome.repaired.repaired_sha256(),
    });
    let out = ToolOutput::ok(
        serde_json::to_string_pretty(&summary).unwrap_or_else(|_| summary.to_string()),
    );
    Ok(attach_sheet(out, sheet.as_deref()))
}

fn repair_export(ctx: &ToolCtx<'_>, args: &Value) -> Done {
    let in_raw = str_field(args, "input_mesh");
    if in_raw.is_empty() {
        return Err(ToolOutput::err("input_mesh is required"));
    }
    let out_raw = str_field(args, "output_3mf");
    if out_raw.is_empty() {
        return Err(ToolOutput::err("output_3mf is required"));
    }
    let input_mesh = reach(ctx.workspace, &in_raw).map_err(ToolOutput::err)?;
    if !input_mesh.is_file() {
        return Err(ToolOutput::err(format!(
            "input mesh not found: {}",
            input_mesh.display()
        )));
    }
    let output_3mf = reach(ctx.workspace, &out_raw).map_err(ToolOutput::err)?;
    let build_volume_mm = build_volume_from(&crate::perm::app_config_dir(), args)?;
    let timeout = timeout_from(args);
    let render_preview = args
        .get("render_preview")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let config = crate::perm::app_config_dir();
    let repaired_stl = output_3mf
        .parent()
        .unwrap_or(ctx.workspace)
        .join(format!(".nyx-repaired-{}.stl", nyx_core::now_ms()));
    let mut worker = spawn_worker(&config, ctx.workspace)?;
    let repaired = run_mandatory_repair(
        &mut worker,
        &input_mesh,
        &repaired_stl,
        build_volume_mm,
        timeout,
        ctx.stop,
    );
    worker.shutdown();
    let repaired = repaired.map_err(|e| ToolOutput::err(e.to_string()))?;
    let info = export_repaired_3mf(&repaired, &output_3mf, &[("nyx_source", "repair_export")])
        .map_err(|e| ToolOutput::err(e.to_string()))?;
    let sheet = if render_preview {
        blender::find(&config)
            .filter(|b| b.version.support() != blender::Support::TooOld)
            .and_then(|app| {
                let ask = blender::preview::Ask {
                    file: repaired.repaired_path(),
                    renderer: blender::preview::Renderer::Workbench,
                    size: DEFAULT_PREVIEW_SIZE,
                    timeout,
                };
                blender::preview::render(&config, &app, &ask, ctx.stop)
                    .ok()
                    .map(|p| p.picture(&config, blender::preview::SHEET))
            })
    } else {
        None
    };
    let m = repaired.metrics();
    let summary = json!({
        "output_3mf": output_3mf.display().to_string(),
        "repaired_stl": repaired.repaired_path().display().to_string(),
        "watertight": m.is_watertight,
        "volume_mm3": m.volume_mm3,
        "extents_mm": m.bounds_mm.extents,
        "fits_build_volume": m.fits_build_volume,
        "triangles": info.triangle_count,
        "repair_sha256": repaired.repaired_sha256(),
    });
    let out = ToolOutput::ok(
        serde_json::to_string_pretty(&summary).unwrap_or_else(|_| summary.to_string()),
    );
    Ok(attach_sheet(out, sheet.as_deref()))
}

fn schema(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "function",
        "name": name,
        "description": description,
        "parameters": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false
        }
    })
}

pub fn status_schema() -> Value {
    schema(
        STATUS,
        "Check local CAD readiness: OpenSCAD CLI, the mesh worker, Blender Workbench 4-view, local VLM, and whether loopback ComfyUI has 3D generation nodes.",
        json!({
            "comfyui_url": { "type": "string", "description": "Optional loopback ComfyUI URL (default http://127.0.0.1:8188)." }
        }),
        &[],
    )
}

pub fn compile_schema() -> Value {
    let brep = brep_offered();
    let (what, source, backends, defines) = if brep {
        (
            "OpenSCAD or build123d B-Rep/STEP",
            "OpenSCAD or build123d script for the part. Required for everything except a plain L-bracket.",
            json!(["openscad", "build123d"]),
            "OpenSCAD -D overrides or build123d PARAMS dict.",
        )
    } else {
        (
            "OpenSCAD",
            "OpenSCAD script for the part, in mm. Required for everything except a plain L-bracket.",
            json!(["openscad"]),
            "OpenSCAD -D overrides.",
        )
    };
    let mut properties = json!({
        "prompt": { "type": "string", "description": "Part description for the visual check. Without `source` it can only describe an L-bracket (e.g. '60x40x35mm L-bracket with M4 holes and gusset')." },
        "source": { "type": "string", "description": source },
        "backend": { "type": "string", "enum": backends, "description": "Default openscad." },
        "output_3mf": { "type": "string", "description": "Workspace output path for the verified watertight .3mf." },
        "build_volume_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": "Build volume [x, y, z] in mm (default: the printer on the Slicer tab)." },
        "render_preview": { "type": "boolean", "description": "Render Blender Workbench 4-view when installed." },
        "vlm_critique": { "type": "boolean", "description": "Run local VLM critique on the 4-view sheet." },
        "vlm_endpoint": { "type": "string", "description": "Optional loopback HTTP endpoint for a running local VLM server." },
        "defines": { "type": "object", "description": defines },
        "timeout_ms": { "type": "integer", "description": "Per-step timeout in ms (max 600000)." }
    });
    if brep {
        properties["output_step"] = json!({ "type": "string", "description": "Optional workspace output path for exact B-Rep .step (build123d only)." });
    }
    schema(
        COMPILE,
        &format!("Compile your parametric CAD script ({what}) once, run the mandatory repair and build-volume gate, render Workbench 4-view with optional local VLM critique, and export a watertight 3MF. A failed script returns its error: fix `source` and call again. OpenSCAD is downloaded on first use."),
        properties,
        &["output_3mf"],
    )
}

pub fn gen3d_schema() -> Value {
    let (url, offered) = gen3d_offered();
    // A schema loaded by name while no server answers still needs a valid list.
    let models: Vec<&Gen3dModel> = if offered.is_empty() {
        GEN3D_MODELS.iter().collect()
    } else {
        offered
    };
    let ids: Vec<&str> = models.iter().map(|m| m.id).collect();
    let model = match default_gen3d(&models) {
        Some(m) => format!("Default {} (MIT).", m.id),
        None => "Required: this server has only restricted models.".to_string(),
    };
    schema(
        GEN3D,
        "Run optional local Gen3D via loopback ComfyUI ROCm with a model that server supports (hunyuan3d-2.1 is excluded in EU/UK/KR), repair mandatorily, and export a watertight 3MF.",
        json!({
            "prompt": { "type": "string", "description": "Text description of the 3D object to generate." },
            "image_path": { "type": "string", "description": "Optional workspace image path for image-to-3D." },
            "model": { "type": "string", "enum": ids, "description": model },
            "region": { "type": "string", "description": "ISO-3166-1 alpha-2 country code (required for restricted models such as hunyuan3d-2.1)." },
            "accept_restricted_license": { "type": "boolean", "description": "Explicit opt-in for non-default restricted models." },
            "comfyui_url": { "type": "string", "description": format!("Loopback ComfyUI URL (default {url}).") },
            "output_3mf": { "type": "string", "description": "Workspace output path for the repaired watertight .3mf." },
            "build_volume_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
            "render_preview": { "type": "boolean", "description": "Render Blender Workbench 4-view after repair." },
            "seed": { "type": "integer", "description": "Generation seed (default 42)." },
            "timeout_ms": { "type": "integer", "description": "Timeout in ms (max 600000)." }
        }),
        &["prompt", "output_3mf"],
    )
}

pub fn repair_export_schema() -> Value {
    schema(
        REPAIR_EXPORT,
        "Run the mandatory mesh-worker repair, watertightness, and build-volume gate on an existing mesh and export a verified watertight 3MF ready for slicing.",
        json!({
            "input_mesh": { "type": "string", "description": "Workspace path to the input mesh (STL/OBJ/3MF)." },
            "output_3mf": { "type": "string", "description": "Workspace output path for the verified watertight .3mf." },
            "build_volume_mm": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
            "render_preview": { "type": "boolean", "description": "Render Blender Workbench 4-view after repair." },
            "timeout_ms": { "type": "integer", "description": "Timeout in ms (max 600000)." }
        }),
        &["input_mesh", "output_3mf"],
    )
}

#[cfg(test)]
#[path = "cad_tests.rs"]
mod tests;
