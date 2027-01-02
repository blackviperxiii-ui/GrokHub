//! Optional local Gen3D pipeline via ComfyUI ROCm (loopback only).
//!
//! Default models are strictly MIT-licensed (`TRELLIS.2-4B AMD`, `TripoSG`,
//! `PartCrafter`). `Hunyuan3D-2.1` is non-default and gated behind an explicit
//! opt-in plus region check because its community license excludes the EU, UK,
//! and South Korea. Every generated mesh passes [`super::cad::run_mandatory_repair`]
//! before `.3mf` export or slicing.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::http::{self, Agent, Opts};
use crate::offline;

use super::cad::{export_repaired_3mf, run_mandatory_repair, RepairGateError, RepairedMesh};
use super::mesh_worker::MeshWorkerClient;
use super::threemf::ThreeMfInfo;

/// Default local ComfyUI ROCm loopback URL.
pub const DEFAULT_COMFYUI_URL: &str = "http://127.0.0.1:8188";

/// Default MIT-licensed local Gen3D model ID.
pub const DEFAULT_GEN3D_MODEL_ID: &str = "trellis2-4b-amd";

const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Country/region codes excluded by Tencent Hunyuan3D-2.1 Community License.
pub const EU_COUNTRY_CODES: &[&str] = &[
    "EU", "EEA", "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "HU",
    "IE", "IT", "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Gen3dLicenseKind {
    Mit,
    Restricted {
        name: &'static str,
        excluded_regions: &'static [&'static str],
        notice: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Gen3dModel {
    pub id: &'static str,
    pub name: &'static str,
    pub license: Gen3dLicenseKind,
    pub default_safe: bool,
    pub rocm_supported: bool,
    pub node_family: &'static str,
    pub summary: &'static str,
}

/// Curated local Gen3D model catalog for ComfyUI ROCm.
pub const GEN3D_MODELS: &[Gen3dModel] = &[
    Gen3dModel {
        id: "trellis2-4b-amd",
        name: "TRELLIS.2-4B AMD",
        license: Gen3dLicenseKind::Mit,
        default_safe: true,
        rocm_supported: true,
        node_family: "Trellis2",
        summary: "Default MIT-licensed image/text-to-3D model tuned for AMD ROCm.",
    },
    Gen3dModel {
        id: "triposg",
        name: "TripoSG",
        license: Gen3dLicenseKind::Mit,
        default_safe: true,
        rocm_supported: true,
        node_family: "TripoSG",
        summary: "Fast MIT-licensed single-image/text SDF mesh generator.",
    },
    Gen3dModel {
        id: "partcrafter",
        name: "PartCrafter",
        license: Gen3dLicenseKind::Mit,
        default_safe: true,
        rocm_supported: true,
        node_family: "PartCrafter",
        summary: "MIT-licensed multi-part compositional 3D generator.",
    },
    Gen3dModel {
        id: "hunyuan3d-2.1",
        name: "Hunyuan3D-2.1",
        license: Gen3dLicenseKind::Restricted {
            name: "Tencent Hunyuan3D-2.1 Community License",
            excluded_regions: &["EU", "UK", "KR"],
            notice: "Excluded in the EU, UK, and South Korea; not enabled by default.",
        },
        default_safe: false,
        rocm_supported: true,
        node_family: "Hunyuan3D21",
        summary: "Optional non-default model; excluded in EU, UK, and South Korea.",
    },
];

/// Caller's explicit policy for restricted-license Gen3D models.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gen3dLicensePolicy {
    pub allow_restricted_models: bool,
    pub region_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComfyUiStatus {
    pub url: String,
    pub reachable: bool,
    pub rocm_detected: bool,
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Gen3dOutcome {
    pub model_id: &'static str,
    pub model_name: &'static str,
    pub raw_mesh_path: PathBuf,
    pub repaired: RepairedMesh,
    pub output_3mf: PathBuf,
    pub threemf_info: ThreeMfInfo,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Gen3dError {
    UnknownModel(String),
    LicenseRestricted {
        model_id: String,
        notice: String,
        reason: String,
    },
    InvalidUrl(String),
    Http(String),
    Protocol(String),
    Cancelled,
    TimedOut,
    Io(String),
    Repair(RepairGateError),
}

impl std::fmt::Display for Gen3dError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownModel(id) => write!(f, "unknown Gen3D model `{id}`"),
            Self::LicenseRestricted {
                model_id,
                notice,
                reason,
            } => write!(f, "Gen3D model `{model_id}` refused: {reason} ({notice})"),
            Self::InvalidUrl(msg) => write!(f, "invalid ComfyUI URL: {msg}"),
            Self::Http(msg) => write!(f, "ComfyUI HTTP error: {msg}"),
            Self::Protocol(msg) => write!(f, "ComfyUI protocol error: {msg}"),
            Self::Cancelled => write!(f, "Gen3D generation cancelled"),
            Self::TimedOut => write!(f, "Gen3D generation timed out"),
            Self::Io(msg) => write!(f, "Gen3D I/O error: {msg}"),
            Self::Repair(e) => write!(f, "Gen3D mandatory repair gate failed: {e}"),
        }
    }
}

impl std::error::Error for Gen3dError {}

fn is_excluded_region(region: &str) -> bool {
    let code = region.trim().to_ascii_uppercase();
    matches!(code.as_str(), "UK" | "GB" | "KR") || EU_COUNTRY_CODES.contains(&code.as_str())
}

/// Resolve a Gen3D model ID and enforce license/region restrictions.
pub fn select_model(
    model_id: Option<&str>,
    policy: &Gen3dLicensePolicy,
) -> Result<&'static Gen3dModel, Gen3dError> {
    let wanted = model_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GEN3D_MODEL_ID);
    let model = GEN3D_MODELS
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| Gen3dError::UnknownModel(wanted.to_string()))?;

    if let Gen3dLicenseKind::Restricted { notice, .. } = model.license {
        if !policy.allow_restricted_models {
            return Err(Gen3dError::LicenseRestricted {
                model_id: model.id.to_string(),
                notice: notice.to_string(),
                reason: "explicit opt-in required (accept_restricted_license=true)".into(),
            });
        }
        let region = policy.region_code.as_deref().map(str::trim).unwrap_or("");
        if region.is_empty() {
            return Err(Gen3dError::LicenseRestricted {
                model_id: model.id.to_string(),
                notice: notice.to_string(),
                reason: "region code required to verify non-excluded territory".into(),
            });
        }
        if is_excluded_region(region) {
            return Err(Gen3dError::LicenseRestricted {
                model_id: model.id.to_string(),
                notice: notice.to_string(),
                reason: format!(
                    "region `{}` is excluded by license",
                    region.to_ascii_uppercase()
                ),
            });
        }
    }
    Ok(model)
}

/// Validate that a ComfyUI endpoint is strictly HTTP on loopback and obeys Offline-only.
pub fn validate_loopback_base_url(base_url: &str) -> Result<String, Gen3dError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(Gen3dError::InvalidUrl("URL is empty".into()));
    }
    let parsed = url::Url::parse(trimmed).map_err(|e| Gen3dError::InvalidUrl(e.to_string()))?;
    if parsed.scheme() != "http" {
        return Err(Gen3dError::InvalidUrl(
            "local ComfyUI URL must use http:// on loopback".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| Gen3dError::InvalidUrl("URL missing host".into()))?;
    let host_clean = host.trim_start_matches('[').trim_end_matches(']');
    let is_loopback = host_clean.eq_ignore_ascii_case("localhost")
        || host_clean
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !is_loopback {
        return Err(Gen3dError::InvalidUrl(format!(
            "ComfyUI URL must target loopback only, got `{host}`"
        )));
    }
    offline::check_url(trimmed).map_err(|e| Gen3dError::InvalidUrl(e.to_string()))?;
    Ok(trimmed.to_string())
}

fn comfy_agent(timeout: Duration) -> Agent {
    comfy_agent_within(Duration::from_secs(5), timeout)
}

fn comfy_agent_within(connect: Duration, timeout: Duration) -> Agent {
    http::agent(Opts {
        connect,
        read: Some(timeout),
        redirects: 0,
        resolve: Some(http::loopback_only_resolve),
        ..Default::default()
    })
}

/// Probe a local ComfyUI ROCm server via `GET /system_stats`.
pub fn probe_comfyui(base_url: &str, timeout: Duration) -> Result<ComfyUiStatus, Gen3dError> {
    let base = validate_loopback_base_url(base_url)?;
    let agent = comfy_agent(timeout);
    let resp = agent
        .get(&format!("{base}/system_stats"))
        .call()
        .map_err(|e| Gen3dError::Http(e.to_string()))?;
    if resp.status() != 200 {
        return Err(Gen3dError::Http(format!(
            "/system_stats returned HTTP {}",
            resp.status()
        )));
    }
    let body: Value = resp
        .into_json()
        .map_err(|e| Gen3dError::Protocol(format!("invalid /system_stats JSON: {e}")))?;
    let mut devices = Vec::new();
    let mut rocm_detected = false;
    if let Some(arr) = body.get("devices").and_then(Value::as_array) {
        for dev in arr {
            let name = dev.get("name").and_then(Value::as_str).unwrap_or("");
            let dtype = dev.get("type").and_then(Value::as_str).unwrap_or("");
            if !name.is_empty() {
                devices.push(name.to_string());
            }
            let lower = format!("{name} {dtype}").to_ascii_lowercase();
            if lower.contains("rocm") || lower.contains("amd") || lower.contains("radeon") {
                rocm_detected = true;
            }
        }
    }
    Ok(ComfyUiStatus {
        url: base,
        reachable: true,
        rocm_detected,
        devices,
    })
}

const SAVE_NODE: &str = "SaveMeshSTL";
const MAX_OBJECT_INFO_BYTES: u64 = 64 * 1024 * 1024;

fn node_classes(model: &Gen3dModel) -> (String, String) {
    (
        format!("{}ModelLoader", model.node_family),
        format!("{}GenerateMesh", model.node_family),
    )
}

/// The catalog models whose every node the ComfyUI server lists in
/// `GET /object_info`.
pub fn supported_models(
    base_url: &str,
    timeout: Duration,
) -> Result<Vec<&'static Gen3dModel>, Gen3dError> {
    let base = validate_loopback_base_url(base_url)?;
    // Tool lists wait on this, and Windows takes seconds to refuse a closed port.
    let agent = comfy_agent_within(timeout.min(Duration::from_millis(300)), timeout);
    let resp = agent
        .get(&format!("{base}/object_info"))
        .call()
        .map_err(|e| Gen3dError::Http(e.to_string()))?;
    if resp.status() != 200 {
        return Err(Gen3dError::Http(format!(
            "/object_info returned HTTP {}",
            resp.status()
        )));
    }
    let nodes: std::collections::HashMap<String, serde::de::IgnoredAny> = serde_json::from_reader(
        std::io::BufReader::new(resp.into_reader().take(MAX_OBJECT_INFO_BYTES)),
    )
    .map_err(|e| Gen3dError::Protocol(format!("invalid /object_info JSON: {e}")))?;
    if !nodes.contains_key(SAVE_NODE) {
        return Ok(Vec::new());
    }
    Ok(GEN3D_MODELS
        .iter()
        .filter(|m| {
            let (loader, generate) = node_classes(m);
            nodes.contains_key(&loader) && nodes.contains_key(&generate)
        })
        .collect())
}

/// Build a ComfyUI API workflow graph targeting the selected local Gen3D model.
pub fn build_comfy_workflow(
    model: &Gen3dModel,
    prompt: &str,
    image_path: Option<&Path>,
    seed: u64,
) -> Value {
    let (loader_class, gen_class) = node_classes(model);
    let mut inputs = json!({
        "model": ["1", 0],
        "prompt": prompt,
        "seed": seed,
    });
    let mut graph = json!({
        "1": {
            "class_type": loader_class,
            "inputs": {
                "model_id": model.id,
                "device": "rocm"
            }
        },
        "2": {
            "class_type": gen_class,
            "inputs": inputs
        },
        "3": {
            "class_type": SAVE_NODE,
            "inputs": {
                "mesh": ["2", 0],
                "filename_prefix": format!("nyx_{}", model.id)
            }
        }
    });
    if let Some(img) = image_path {
        if let Some(map) = inputs.as_object_mut() {
            map.insert("image".to_string(), json!(["4", 0]));
        }
        if let Some(root) = graph.as_object_mut() {
            root.insert(
                "4".to_string(),
                json!({
                    "class_type": "LoadImage",
                    "inputs": { "image": img.display().to_string() }
                }),
            );
            root.insert(
                "2".to_string(),
                json!({
                    "class_type": gen_class,
                    "inputs": inputs
                }),
            );
        }
    }
    graph
}

fn find_mesh_output(history_entry: &Value) -> Option<(String, String, String)> {
    let outputs = history_entry.get("outputs")?.as_object()?;
    for node in outputs.values() {
        for key in ["meshes", "files", "stl", "glb", "images"] {
            let Some(arr) = node.get(key).and_then(Value::as_array) else {
                continue;
            };
            for item in arr {
                let Some(filename) = item.get("filename").and_then(Value::as_str) else {
                    continue;
                };
                if filename.is_empty() {
                    continue;
                }
                let subfolder = item
                    .get("subfolder")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let ftype = item
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("output")
                    .to_string();
                return Some((filename.to_string(), subfolder, ftype));
            }
        }
    }
    None
}

fn encode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Submit a Gen3D workflow to local ComfyUI, poll `/history`, and download the raw mesh.
#[allow(clippy::too_many_arguments)]
pub fn generate_raw_mesh(
    base_url: &str,
    model: &Gen3dModel,
    prompt: &str,
    image_path: Option<&Path>,
    seed: u64,
    raw_out: &Path,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf, Gen3dError> {
    if cancelled() {
        return Err(Gen3dError::Cancelled);
    }
    let base = validate_loopback_base_url(base_url)?;
    let agent = comfy_agent(timeout.min(Duration::from_secs(30)));
    let workflow = build_comfy_workflow(model, prompt, image_path, seed);
    let submit = agent
        .post(&format!("{base}/prompt"))
        .header("Content-Type", "application/json")
        .send_json(json!({ "prompt": workflow }))
        .map_err(|e| Gen3dError::Http(e.to_string()))?;
    if submit.status() >= 300 {
        return Err(Gen3dError::Http(format!(
            "/prompt returned HTTP {}",
            submit.status()
        )));
    }
    let submit_json: Value = submit
        .into_json()
        .map_err(|e| Gen3dError::Protocol(format!("invalid /prompt JSON: {e}")))?;
    let prompt_id = submit_json
        .get("prompt_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Gen3dError::Protocol("ComfyUI /prompt missing prompt_id".into()))?
        .to_string();

    let deadline = Instant::now() + timeout;
    let (filename, subfolder, ftype) = loop {
        if cancelled() {
            return Err(Gen3dError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(Gen3dError::TimedOut);
        }
        let hist_resp = agent
            .get(&format!(
                "{base}/history/{}",
                encode_query_component(&prompt_id)
            ))
            .call()
            .map_err(|e| Gen3dError::Http(e.to_string()))?;
        if hist_resp.status() == 200 {
            let hist_json: Value = hist_resp
                .into_json()
                .map_err(|e| Gen3dError::Protocol(format!("invalid /history JSON: {e}")))?;
            if let Some(entry) = hist_json.get(&prompt_id) {
                if let Some(status_str) = entry
                    .get("status")
                    .and_then(|s| s.get("status_str"))
                    .and_then(Value::as_str)
                {
                    if status_str.eq_ignore_ascii_case("error") {
                        return Err(Gen3dError::Protocol(
                            "ComfyUI workflow reported error".into(),
                        ));
                    }
                }
                if let Some(found) = find_mesh_output(entry) {
                    break found;
                }
            }
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    let view_url = format!(
        "{base}/view?filename={}&subfolder={}&type={}",
        encode_query_component(&filename),
        encode_query_component(&subfolder),
        encode_query_component(&ftype),
    );
    let dl = agent
        .get(&view_url)
        .call()
        .map_err(|e| Gen3dError::Http(e.to_string()))?;
    if dl.status() != 200 {
        return Err(Gen3dError::Http(format!(
            "/view returned HTTP {}",
            dl.status()
        )));
    }
    if let Some(parent) = raw_out.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| Gen3dError::Io(format!("create raw dir: {e}")))?;
        }
    }
    let mut reader = dl.into_reader().take(MAX_DOWNLOAD_BYTES + 1);
    let mut file = File::create(raw_out).map_err(|e| Gen3dError::Io(e.to_string()))?;
    let mut total = 0u64;
    let mut buf = [0u8; 16 * 1024];
    loop {
        if cancelled() {
            let _ = fs::remove_file(raw_out);
            return Err(Gen3dError::Cancelled);
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| Gen3dError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_DOWNLOAD_BYTES {
            let _ = fs::remove_file(raw_out);
            return Err(Gen3dError::Protocol(
                "Gen3D mesh exceeds 128 MiB cap".into(),
            ));
        }
        file.write_all(&buf[..n])
            .map_err(|e| Gen3dError::Io(e.to_string()))?;
    }
    if total == 0 {
        let _ = fs::remove_file(raw_out);
        return Err(Gen3dError::Protocol(
            "ComfyUI returned an empty mesh".into(),
        ));
    }
    Ok(raw_out.to_path_buf())
}

/// Generate a local Gen3D mesh via ComfyUI ROCm and unconditionally pass it
/// through the mandatory repair gate before exporting a watertight `.3mf`.
#[allow(clippy::too_many_arguments)]
pub fn generate_and_repair(
    base_url: &str,
    model_id: Option<&str>,
    policy: &Gen3dLicensePolicy,
    prompt: &str,
    image_path: Option<&Path>,
    seed: u64,
    work_dir: &Path,
    output_3mf: &Path,
    build_volume_mm: [f64; 3],
    worker: &mut MeshWorkerClient,
    timeout: Duration,
    cancelled: impl Fn() -> bool,
) -> Result<Gen3dOutcome, Gen3dError> {
    let model = select_model(model_id, policy)?;
    fs::create_dir_all(work_dir).map_err(|e| Gen3dError::Io(format!("create work_dir: {e}")))?;
    let raw_mesh = work_dir.join(format!("{}_raw.stl", model.id));
    let repaired_stl = work_dir.join(format!("{}_repaired.stl", model.id));
    generate_raw_mesh(
        base_url, model, prompt, image_path, seed, &raw_mesh, timeout, &cancelled,
    )?;
    let repaired = run_mandatory_repair(
        worker,
        &raw_mesh,
        &repaired_stl,
        build_volume_mm,
        timeout,
        &cancelled,
    )
    .map_err(Gen3dError::Repair)?;
    let extra = [
        ("nyx_gen3d_model", model.id),
        (
            "nyx_gen3d_default_safe",
            if model.default_safe { "true" } else { "false" },
        ),
    ];
    let threemf_info =
        export_repaired_3mf(&repaired, output_3mf, &extra).map_err(Gen3dError::Repair)?;
    Ok(Gen3dOutcome {
        model_id: model.id,
        model_name: model.name,
        raw_mesh_path: raw_mesh,
        repaired,
        output_3mf: output_3mf.to_path_buf(),
        threemf_info,
    })
}
