//! Local AI engine + draft-model downloads for Settings → Local AI.
//! Mirrors the cabin's Get engine / Install-and-run draft paths using the
//! same `runtime_download` and `model_download` cores, with progress events
//! for the React panel.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nyx_agent::route::local_sidecar;
use nyx_core::local_draft as ld;
use nyx_core::local_setup::{self as ls, LocalModel};
use nyx_core::model_download::{self as md, Control, Progress};
use nyx_core::runtime_download::{self as rd, Manifest, Outcome as EngineOutcome};
use nyx_core::ssrf::runtime_download_url_ok;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

pub const ENGINE_EVENT: &str = "local-ai-engine";
pub const DRAFTER_EVENT: &str = "local-ai-drafter";

const REDIRECTS_MAX: usize = 8;
const MIB: u64 = 1_024 * 1_024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    /// `ready`, `missing`, `downloading`, `noBuild`.
    pub state: String,
    pub version: String,
    pub size_label: String,
    pub hint: String,
    pub button: String,
    pub progress: Option<EngineProgress>,
    pub error: Option<String>,
    /// The installed engine needs a newer build or a different backend.
    pub needs_update: bool,
    pub outdated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineProgress {
    pub done: u64,
    pub total: Option<u64>,
    pub verifying: bool,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftOffer {
    pub id: String,
    pub name: String,
    pub size_label: String,
    pub line: String,
    pub button: String,
    /// Catalog target model this draft pairs with.
    pub target_id: String,
    pub target_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftProgress {
    pub id: String,
    pub done: u64,
    pub total: Option<u64>,
    pub verifying: bool,
    pub line: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineEvent {
    pub state: String,
    pub progress: Option<EngineProgress>,
    pub error: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrafterEvent {
    pub state: String,
    pub progress: Option<DraftProgress>,
    pub error: Option<String>,
    pub message: Option<String>,
}

struct EngineJob {
    ctl: Arc<Control>,
    done: u64,
    total: Option<u64>,
    verifying: bool,
    version: String,
}

struct DrafterJob {
    ctl: Arc<Control>,
    id: String,
    name: String,
    done: u64,
    total: Option<u64>,
    verifying: bool,
    part: Option<(usize, usize)>,
}

struct State {
    engine: Option<EngineJob>,
    engine_error: Option<String>,
    drafter: Option<DrafterJob>,
    drafter_error: Option<String>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(State {
            engine: None,
            engine_error: None,
            drafter: None,
            drafter_error: None,
        })
    })
}

/// Where new draft downloads land: the shared `~/GrokHub/models/drafters`
/// that the cabin uses and the engine searches (the config folder only when
/// there is no home folder).
pub(crate) fn drafters_dir(config_dir: &Path) -> PathBuf {
    ld::drafters_root().unwrap_or_else(|| legacy_drafters_dir(config_dir))
}

/// Where this app downloaded drafters before they moved to the shared root.
fn legacy_drafters_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("models").join(ld::DRAFTERS_DIR)
}

/// The shared root first, then the older config folder.
fn drafter_dirs(config_dir: &Path) -> Vec<PathBuf> {
    drafter_dirs_with(config_dir, ld::drafters_root())
}

fn drafter_dirs_with(config_dir: &Path, shared: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs = vec![shared.unwrap_or_else(|| legacy_drafters_dir(config_dir))];
    let old = legacy_drafters_dir(config_dir);
    if old != dirs[0] {
        dirs.push(old);
    }
    dirs
}

fn offer_for(config_dir: &Path, m: &LocalModel) -> Option<DraftOffer> {
    offer_for_dirs(config_dir, &drafter_dirs(config_dir), m)
}

fn offer_for_dirs(config_dir: &Path, dirs: &[PathBuf], m: &LocalModel) -> Option<DraftOffer> {
    if m.is_drafter {
        return None;
    }
    // Offer only when every known drafters/ folder is missing the file.
    let d = dirs.iter().find_map(|dir| ld::offer(m.file, dir))?;
    // If any folder already has it, ld::offer on that folder is None and we
    // would still see Some from an empty sibling — require all dirs to agree.
    if dirs.iter().any(|dir| dir.join(d.file).is_file()) {
        return None;
    }
    let primary = dirs
        .first()
        .cloned()
        .unwrap_or_else(|| drafters_dir(config_dir));
    let partial = md::partial_bytes(&primary, d);
    let button = match partial {
        Some(b) => format!(
            "Resume {} ({})",
            d.name,
            md::progress_line(b, Some(d.download_mb * MIB))
        ),
        None => format!(
            "Install and run draft model ({})",
            ls::size_label(d.download_mb)
        ),
    };
    Some(DraftOffer {
        id: d.id.into(),
        name: d.name.into(),
        size_label: ls::size_label(d.download_mb),
        line: format!(
            "{} makes {}'s replies come faster. {} keeps it on only where the speed test finds it helps.",
            d.name,
            m.name,
            nyx_core::brand::product_name()
        ),
        button,
        target_id: m.id.into(),
        target_name: m.name.into(),
    })
}

/// Selected catalog id → draft offer when its paired drafter is not on disk.
pub fn draft_offer(config_dir: &Path, selected: &str) -> Option<DraftOffer> {
    offer_for(config_dir, ls::model_by_id(selected)?)
}

/// Every catalog chat model whose paired drafter is still missing.
pub fn draft_offers(config_dir: &Path) -> Vec<DraftOffer> {
    ls::local_models()
        .iter()
        .filter(|m| m.is_chat())
        .filter_map(|m| offer_for(config_dir, m))
        .collect()
}

/// The GPUs engine selection reads: the cached profile when there is one,
/// since a live read runs `nvidia-smi` or PowerShell.
fn engine_gpus(config_dir: &Path) -> Vec<nyx_core::local_profile::Gpu> {
    crate::local_ai::cached_gpus(config_dir).unwrap_or_else(|| crate::local_ai::read_gpus().0)
}

fn host_manifest(config_dir: &Path) -> (Option<Manifest>, Option<&'static str>) {
    let Some(key) = rd::platform_key() else {
        return (None, None);
    };
    let has_variants = ["cuda", "rocm"]
        .iter()
        .any(|backend| rd::variant_for_key(key, backend).is_some());
    let cached = has_variants
        .then(|| crate::local_ai::cached_gpus(config_dir))
        .flatten();
    let from_cache = cached.is_some();
    let gpus = match cached {
        Some(gpus) => gpus,
        None if has_variants => crate::local_ai::read_gpus().0,
        None => Vec::new(),
    };
    if keep_fallback_engine(config_dir, nyx_core::now_ms())
        && let Some(standard) = rd::manifest_for_host()
    {
        return (Some(standard), None);
    }
    let select = |gpus: &[nyx_core::local_profile::Gpu]| {
        rd::selected_manifest_for_host(gpus)
            .map(|selected| rd::replacement_manifest(config_dir, selected))
            .map(|(m, n)| (Some(m), n))
            .unwrap_or((None, None))
    };
    let picked = select(&gpus);
    // Swapping the installed backend is decided on a live read.
    if from_cache
        && picked
            .0
            .as_ref()
            .is_some_and(|m| rd::own_engine_variant_mismatch(config_dir, m))
    {
        return select(&crate::local_ai::read_gpus().0);
    }
    picked
}

const FALLBACK_ENGINE_MARK: &str = "local-fallback-engine";

/// Keep the standard engine the user installed after a GPU failure, so an
/// automatic update doesn't reinstall the backend that failed.
fn keep_fallback_engine(config_dir: &Path, now: u64) -> bool {
    const KEEP_MS: u64 = 14 * 24 * 60 * 60 * 1000;
    rd::server_path(config_dir).is_file()
        && rd::installed_variant(config_dir).is_none()
        && std::fs::read_to_string(config_dir.join(FALLBACK_ENGINE_MARK))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .is_some_and(|at| now.saturating_sub(at) < KEEP_MS)
}

/// After a GPU backend failure, the managed CUDA or ROCm engine can be
/// replaced by the standard engine, which uses Vulkan.
fn fallback_engine(config_dir: &Path) -> Option<Manifest> {
    if !local_sidecar::gpu_notice().is_some_and(|n| n.get_engine) {
        return None;
    }
    standard_engine(config_dir)
}

/// The standard engine when a managed CUDA or ROCm engine is the one in use.
pub(crate) fn standard_engine(config_dir: &Path) -> Option<Manifest> {
    rd::installed_variant(config_dir)?;
    if rd::find_engine(config_dir).as_deref() != Some(rd::server_path(config_dir).as_path()) {
        return None;
    }
    rd::manifest_for_host()
}

pub fn engine_info(config_dir: &Path) -> EngineInfo {
    engine_info_for(config_dir, host_manifest(config_dir))
}

fn engine_info_for(
    config_dir: &Path,
    (manifest_opt, note): (Option<Manifest>, Option<&'static str>),
) -> EngineInfo {
    let ready = rd::engine_binary_available(config_dir);
    let st = state().lock().ok();
    let downloading = st.as_ref().is_some_and(|s| s.engine.is_some());
    let error = st.as_ref().and_then(|s| s.engine_error.clone());
    let progress = st.as_ref().and_then(|s| {
        s.engine.as_ref().map(|j| EngineProgress {
            done: j.done,
            total: j.total,
            verifying: j.verifying,
            line: if j.verifying {
                format!("Downloading engine {}: checking…", j.version)
            } else {
                format!(
                    "Downloading engine {}: {}",
                    j.version,
                    md::progress_line(j.done, j.total)
                )
            },
        })
    });

    // An installed engine stays ready while a newer pin downloads in the
    // background so chat is not blocked on the upgrade.
    if ready {
        let manifest = manifest_opt;
        let mut version = manifest
            .as_ref()
            .map(|m| m.version.clone())
            .unwrap_or_else(|| "installed".into());
        let mut hint = format!(
            "llama-server is ready at {}",
            rd::server_path(config_dir).display()
        );
        let outdated = manifest
            .as_ref()
            .is_some_and(|m| rd::own_engine_below_pin(config_dir, &m.version));
        let needs_update = manifest
            .as_ref()
            .is_some_and(|m| should_background_upgrade(config_dir, m));
        if let Some(m) = manifest.as_ref() {
            if outdated {
                let installed = rd::own_engine_build(config_dir)
                    .map(|b| format!("b{b}"))
                    .unwrap_or_default();
                hint = format!(
                    "Engine outdated: {installed} is installed; update to {} · {}",
                    m.version,
                    rd::server_path(config_dir).display()
                );
                version = installed;
            } else if rd::own_engine_variant_mismatch(config_dir, m) {
                hint.push_str(" · the installed engine uses a different GPU backend");
            }
        }
        if downloading {
            hint.push_str(" · updating engine in the background");
        }
        if let Some(note) = note {
            hint.push_str(" · ");
            hint.push_str(note);
        }
        let mut button = String::new();
        let missing = rd::missing_engine_libs(config_dir);
        if !missing.is_empty() {
            hint.push_str(&format!(
                " · its GPU backend can't load without {}, so models run on the CPU",
                missing.join(" and ")
            ));
        }
        if let Some(m) = manifest.as_ref().filter(|_| needs_update && !downloading) {
            button = format!(
                "Update engine {} ({})",
                m.version,
                ls::size_label(m.total_size() / MIB)
            );
        }
        if let Some(m) = fallback_engine(config_dir)
            && !downloading
        {
            if let Some(n) = local_sidecar::gpu_notice() {
                hint.push_str(&format!(" · {}: {}", n.title, n.reason));
            }
            button = format!(
                "Get engine {} ({})",
                m.version,
                ls::size_label(m.asset.size / MIB)
            );
        }
        return EngineInfo {
            state: "ready".into(),
            version,
            size_label: String::new(),
            hint,
            button,
            progress,
            error,
            needs_update,
            outdated,
        };
    }

    let Some(manifest) = manifest_opt else {
        return EngineInfo {
            state: "noBuild".into(),
            version: String::new(),
            size_label: String::new(),
            hint: "Runtime missing: there's no llama.cpp build for this computer. Install llama-server and put it on PATH, or set GROKHUB_LLAMA_SERVER to its path.".into(),
            button: String::new(),
            progress: None,
            error,
            needs_update: false,
            outdated: false,
        };
    };

    let note_suffix = note.map(|n| format!(" · {n}")).unwrap_or_default();
    let vulkan_warning = if manifest.variant.is_none()
        && matches!(
            manifest.platform_key.as_str(),
            "linux-x86_64" | "linux-aarch64" | "windows-x86_64" | "windows-aarch64"
        ) {
        let gpus = engine_gpus(config_dir);
        let vk = rd::probe_vulkan(&gpus);
        rd::vulkan_missing_message(&vk)
            .map(|msg| format!(" · {msg}"))
            .unwrap_or_default()
    } else {
        String::new()
    };

    if downloading {
        return EngineInfo {
            state: "downloading".into(),
            version: manifest.version.clone(),
            size_label: ls::size_label(manifest.asset.size / MIB),
            hint: format!(
                "llama.cpp {} · from {}{}{}",
                manifest.version,
                manifest.asset.source_host().unwrap_or("github.com"),
                note_suffix,
                vulkan_warning
            ),
            button: "Cancel".into(),
            progress,
            error: None,
            needs_update: false,
            outdated: false,
        };
    }

    let partial = rd::partial_bytes(&rd::bin_dir(config_dir), &manifest.asset);
    let outdated = rd::own_engine_below_pin(config_dir, &manifest.version);
    let button = match partial {
        Some(b) => format!(
            "Resume engine {} ({})",
            manifest.version,
            md::progress_line(b, Some(manifest.asset.size))
        ),
        None if outdated => format!(
            "Update engine {} ({})",
            manifest.version,
            ls::size_label(manifest.total_size() / MIB)
        ),
        None => format!(
            "Get engine {} ({})",
            manifest.version,
            ls::size_label(manifest.asset.size / MIB)
        ),
    };
    EngineInfo {
        state: "missing".into(),
        version: manifest.version.clone(),
        size_label: ls::size_label(manifest.asset.size / MIB),
        hint: format!(
            "{}llama.cpp {} · {} · from {}{}{}",
            if outdated { "Engine outdated · " } else { "" },
            manifest.version,
            ls::size_label(manifest.asset.size / MIB),
            manifest.asset.source_host().unwrap_or("github.com"),
            note_suffix,
            vulkan_warning
        ),
        button,
        progress: None,
        error,
        needs_update: outdated,
        outdated,
    }
}

pub fn draft_progress() -> Option<DraftProgress> {
    let s = state().lock().ok()?;
    let j = s.drafter.as_ref()?;
    Some(DraftProgress {
        id: j.id.clone(),
        done: j.done,
        total: j.total,
        verifying: j.verifying,
        line: if j.verifying {
            format!("Checking {}{}…", j.name, md::part_label(j.part))
        } else {
            format!(
                "Downloading {}{}: {}",
                j.name,
                md::part_label(j.part),
                md::progress_line(j.done, j.total)
            )
        },
    })
}

/// The engine archive download; `download_engine` names each asset's URL.
pub(crate) struct HttpEngineFetch;

fn runtime_agent() -> nyx_core::http::Agent {
    // Redirects are followed by hand so every hop is checked; public IPs only.
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(20),
        read: Some(Duration::from_secs(120)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

impl rd::Fetch for HttpEngineFetch {
    fn open(&self, url: &str, offset: u64) -> Result<md::Opened, String> {
        let range = format!("bytes={offset}-");
        let mut headers = vec![("user-agent", nyx_agent::USER_AGENT)];
        if offset > 0 {
            headers.push(("range", range.as_str()));
        }
        let resp = nyx_core::http::get_following(
            &runtime_agent(),
            url,
            &headers,
            REDIRECTS_MAX,
            "while downloading the engine",
            &runtime_download_url_ok,
        )?;
        let (start, total) = if resp.status() == 206 {
            (
                offset,
                resp.header("content-range")
                    .and_then(md::content_range_total),
            )
        } else {
            (
                0,
                resp.header("content-length")
                    .and_then(|v| v.trim().parse().ok()),
            )
        };
        Ok((Box::new(resp.into_reader()), start, total))
    }
}

pub(crate) struct HfFetch;

/// Hosts a draft model download may touch: the Hub and its LFS CDN, which the
/// Hub redirects to (`cdn-lfs.hf.co`, `cdn-lfs-us-1.hf.co`, …).
const MODEL_DOWNLOAD_HOSTS: &[&str] = &["huggingface.co", "hf.co"];

/// Refuse non-HTTPS model downloads, loopback names, and hosts outside the
/// Hugging Face Hub. Checked again on every redirect hop.
fn model_download_url_ok(url: &str) -> Result<(), String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "model download must use HTTPS".to_string())?;
    let host = rest
        .split(['/', '?', '#', '\\'])
        .next()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "model download URL is missing a host".to_string())?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    if nyx_core::ssrf::host_name_blocked(&name) {
        return Err(format!("model download host {host} is not allowed"));
    }
    let allowed = MODEL_DOWNLOAD_HOSTS
        .iter()
        .any(|h| name == *h || name.ends_with(&format!(".{h}")));
    if !allowed {
        return Err(format!(
            "model download host {host} is not on the allowlist"
        ));
    }
    Ok(())
}

/// Like [`runtime_agent`]: no automatic redirects, public addresses only.
/// A public-only agent never dials an env proxy (the proxy, not the Hub,
/// would reach the public-only resolver).
///
/// Read stays at 60s on purpose: AC-1 covers idle/read timeouts via up to
/// three attempts with backoff and `Range` resume from `.part`, not a longer
/// per-request idle. Stretching this (e.g. to the engine's 120s) would keep a
/// hung Hub hop open longer without fixing DNS/reset flakiness, and the card
/// did not ask to raise it.
fn hf_agent() -> nyx_core::http::Agent {
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(15),
        read: Some(Duration::from_secs(60)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    })
}

/// GET `url`, following redirects by hand so every hop passes
/// [`model_download_url_ok`]. A `range` goes to every hop, the CDN too.
fn hf_get(url: &str, range: Option<&str>) -> Result<nyx_core::http::Response, String> {
    let mut headers = vec![("user-agent", nyx_agent::USER_AGENT)];
    if let Some(range) = range {
        headers.push(("range", range));
    }
    nyx_core::http::get_following(
        &hf_agent(),
        url,
        &headers,
        REDIRECTS_MAX,
        "while downloading the model",
        &model_download_url_ok,
    )
}

impl md::Fetch for HfFetch {
    fn open(&self, url: &str, offset: u64) -> Result<md::Opened, String> {
        let range = md::range_from(offset);
        let resp = hf_get(url, range.as_deref())?;
        let (start, total) = if resp.status() == 206 {
            (
                offset,
                resp.header("content-range")
                    .and_then(md::content_range_total),
            )
        } else {
            (
                0,
                resp.header("content-length")
                    .and_then(|v| v.trim().parse().ok()),
            )
        };
        Ok((Box::new(resp.into_reader()), start, total))
    }

    fn open_range(
        &self,
        url: &str,
        start: u64,
        end_inclusive: u64,
    ) -> Option<Result<md::Opened, String>> {
        let range = format!("bytes={start}-{end_inclusive}");
        Some(hf_get(url, Some(&range)).map(|resp| {
            let (actual_start, total) = if resp.status() == 206 {
                (
                    start,
                    resp.header("content-range")
                        .and_then(md::content_range_total),
                )
            } else {
                (
                    0,
                    resp.header("content-length")
                        .and_then(|v| v.trim().parse().ok()),
                )
            };
            (
                Box::new(resp.into_reader()) as Box<dyn std::io::Read + Send>,
                actual_start,
                total,
            )
        }))
    }

    fn sha256(&self, repo: &str, file: &str) -> Result<String, String> {
        self.sha256_at(repo, "main", file)
    }

    fn sha256_at(&self, repo: &str, rev: &str, file: &str) -> Result<String, String> {
        md::sha256_lookup_at(repo, rev, file, &mut |url| {
            let resp = hf_get(url, None)?;
            let link = resp.header("link").map(str::to_owned);
            let mut body = String::new();
            resp.into_reader()
                .read_to_string(&mut body)
                .map_err(|e| e.to_string())?;
            Ok((body, link))
        })
    }
}

fn outcome_message(manifest: &Manifest, note: Option<&str>, out: &EngineOutcome) -> String {
    match out {
        EngineOutcome::Done { bytes, server } => match note {
            Some(note) => format!(
                "Installed llama.cpp {} ({}) at {} · {}",
                manifest.version,
                ls::size_label(bytes / MIB),
                server.display(),
                note
            ),
            None => format!(
                "Installed llama.cpp {} ({}) at {}",
                manifest.version,
                ls::size_label(bytes / MIB),
                server.display()
            ),
        },
        EngineOutcome::Paused { done } => format!(
            "Paused llama.cpp {} at {}. Resume picks up where it stopped.",
            manifest.version,
            md::progress_line(*done, Some(manifest.asset.size))
        ),
        EngineOutcome::Cancelled => format!("Cancelled the llama.cpp {} download.", manifest.version),
        EngineOutcome::BadChecksum => {
            "The engine download didn't match its published checksum, so it was deleted. Try Get engine again.".into()
        }
        EngineOutcome::Failed(e) => e.clone(),
    }
}

static ENGINE_BUSY: AtomicBool = AtomicBool::new(false);
pub(crate) static DRAFTER_BUSY: AtomicBool = AtomicBool::new(false);

/// Whether an engine or drafter download is running.
pub(crate) fn downloading() -> bool {
    ENGINE_BUSY.load(Ordering::SeqCst) || DRAFTER_BUSY.load(Ordering::SeqCst)
}

/// One download at a time. The flag clears when the guard drops, so an early
/// error before the worker thread starts (a poisoned lock, say) never leaves
/// the button wedged on a job that isn't running.
pub(crate) struct Busy(&'static AtomicBool);

impl Busy {
    /// `None` when a download already holds the flag.
    pub(crate) fn claim(flag: &'static AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then_some(Busy(flag))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Records the engine job in `st` while `busy` is held.
fn claim_engine_job(
    st: &Mutex<State>,
    manifest: &Manifest,
    ctl: &Arc<Control>,
    done: u64,
) -> Result<(), String> {
    let mut s = st.lock().map_err(|e| e.to_string())?;
    s.engine_error = None;
    s.engine = Some(EngineJob {
        ctl: ctl.clone(),
        done,
        total: Some(manifest.asset.size),
        verifying: false,
        version: manifest.version.clone(),
    });
    Ok(())
}

/// Records the drafter job in `st` while `busy` is held.
fn claim_drafter_job(
    st: &Mutex<State>,
    d: &LocalModel,
    ctl: &Arc<Control>,
    done: u64,
) -> Result<(), String> {
    let mut s = st.lock().map_err(|e| e.to_string())?;
    s.drafter_error = None;
    s.drafter = Some(DrafterJob {
        ctl: ctl.clone(),
        id: d.id.into(),
        name: d.name.into(),
        done,
        total: Some(d.download_mb * MIB),
        verifying: false,
        part: None,
    });
    Ok(())
}

/// True when the app's own `{config}/bin` engine should be replaced in the
/// background: it is older than the pinned build for this host, its backend
/// differs from the selected one, or its GPU backend needs missing libraries.
fn should_background_upgrade(config_dir: &Path, manifest: &Manifest) -> bool {
    rd::own_engine_below_pin(config_dir, &manifest.version)
        || rd::own_engine_variant_mismatch(config_dir, manifest)
        || !rd::missing_engine_libs(config_dir).is_empty()
}

/// Lets a download's byte counts through at most every 250 ms; a change of
/// phase and the last byte always pass.
#[derive(Default)]
struct Throttle(Option<Instant>);

impl Throttle {
    fn pass(&mut self, p: &Progress, now: Instant) -> bool {
        match *p {
            Progress::Bytes { done, total } if total != Some(done) => {
                if self
                    .0
                    .is_some_and(|at| now.duration_since(at) < Duration::from_millis(250))
                {
                    return false;
                }
                self.0 = Some(now);
            }
            _ => self.0 = None,
        }
        true
    }
}

/// The standard engine this download installs in place of the current one.
/// `standard` asks for it outright, as the crash card does.
fn replacement(config_dir: &Path, standard: bool) -> Result<Option<Manifest>, String> {
    if !standard {
        return Ok(fallback_engine(config_dir));
    }
    standard_engine(config_dir)
        .map(Some)
        .ok_or_else(|| "The standard engine is already installed or isn't available here.".into())
}

pub fn start_engine(
    app: AppHandle,
    config_dir: PathBuf,
    standard: bool,
) -> Result<EngineInfo, String> {
    let fallback = replacement(&config_dir, standard)?;
    let replacing = fallback.is_some();
    let (manifest_opt, note) = match fallback {
        Some(m) => (Some(m), None),
        None => host_manifest(&config_dir),
    };
    let available = rd::engine_binary_available(&config_dir);
    let upgrade = replacing
        || manifest_opt
            .as_ref()
            .is_some_and(|m| should_background_upgrade(&config_dir, m));
    if available && !upgrade {
        return Ok(engine_info_for(&config_dir, (manifest_opt, note)));
    }
    let manifest = manifest_opt.ok_or_else(|| {
        "There's no llama.cpp build for this computer. Install llama-server and put it on PATH, or set GROKHUB_LLAMA_SERVER to its path.".to_string()
    })?;
    let Some(busy) = Busy::claim(&ENGINE_BUSY) else {
        if standard {
            return Err("Another engine download is running. Try again when it ends.".into());
        }
        return Ok(engine_info_for(&config_dir, (Some(manifest), note)));
    };
    // L20: hold the global engine lock immediately for a fresh install so any
    // incoming local chat queues cleanly until the binary is Ready. Background
    // upgrades over an already-working binary claim the lock right before
    // stopping the old sidecar to replace files.
    let mut install_lock = (!available).then(local_sidecar::begin_engine_install);
    let ctl = Arc::new(Control::default());
    let done = rd::partial_bytes(&rd::bin_dir(&config_dir), &manifest.asset).unwrap_or(0);
    if let Err(e) = claim_engine_job(state(), &manifest, &ctl, done) {
        if let Some(lock) = install_lock.take() {
            lock.finish_failed(e.clone());
        }
        return Err(e);
    }
    let event_state = if upgrade { "ready" } else { "downloading" };
    let _ = app.emit(
        ENGINE_EVENT,
        EngineEvent {
            state: event_state.into(),
            progress: Some(EngineProgress {
                done,
                total: Some(manifest.asset.size),
                verifying: false,
                line: format!(
                    "Downloading engine {}: {}",
                    manifest.version,
                    md::progress_line(done, Some(manifest.asset.size))
                ),
            }),
            error: None,
            message: None,
        },
    );
    let fetch = HttpEngineFetch;
    let man = manifest.clone();
    let cfg = config_dir.clone();
    let app2 = app.clone();
    std::thread::spawn(move || {
        let mut throttle = Throttle::default();
        let out = rd::download_engine(&cfg, &man, &fetch, &ctl, &mut |p| {
            let verifying = p == Progress::Verifying;
            if let Ok(mut s) = state().lock() {
                if let Some(j) = s.engine.as_mut() {
                    match p {
                        Progress::Bytes { done, total } => {
                            j.done = done;
                            if total.is_some() {
                                j.total = total;
                            }
                            j.verifying = false;
                        }
                        Progress::Verifying => j.verifying = true,
                        Progress::Part { .. } => {}
                    }
                }
            }
            // Windows can't overwrite DLLs a running llama-server has loaded,
            // so an upgrade stops it before the new files go in and queues any
            // new chats behind the global engine lock until extraction finishes.
            if upgrade && verifying {
                if install_lock.is_none() {
                    install_lock = Some(local_sidecar::begin_engine_install());
                }
                local_sidecar::stop_global();
            }
            if !throttle.pass(&p, Instant::now()) {
                return;
            }
            let progress = state().lock().ok().and_then(|s| {
                s.engine.as_ref().map(|j| EngineProgress {
                    done: j.done,
                    total: j.total,
                    verifying: j.verifying,
                    line: if j.verifying {
                        format!("Downloading engine {}: checking…", j.version)
                    } else {
                        format!(
                            "Downloading engine {}: {}",
                            j.version,
                            md::progress_line(j.done, j.total)
                        )
                    },
                })
            });
            let _ = app2.emit(
                ENGINE_EVENT,
                EngineEvent {
                    state: if upgrade {
                        "ready".into()
                    } else {
                        "downloading".into()
                    },
                    progress,
                    error: None,
                    message: None,
                },
            );
        });
        let message = outcome_message(&man, note, &out);
        let (state_name, error) = match &out {
            EngineOutcome::Done { .. } => {
                local_sidecar::stop_global();
                local_sidecar::clear_paths_cache();
                if replacing {
                    let _ = std::fs::write(
                        cfg.join(FALLBACK_ENGINE_MARK),
                        nyx_core::now_ms().to_string(),
                    );
                    local_sidecar::clear_gpu_notice();
                } else if man.variant.is_some() {
                    let _ = std::fs::remove_file(cfg.join(FALLBACK_ENGINE_MARK));
                }
                if let Some(lock) = install_lock.take() {
                    lock.finish_ready();
                }
                ("ready", None)
            }
            EngineOutcome::Failed(_) | EngineOutcome::BadChecksum => {
                // A failed pin upgrade leaves the old binary usable.
                if let Some(lock) = install_lock.take() {
                    if upgrade {
                        lock.finish_ready();
                    } else {
                        lock.finish_failed(message.clone());
                    }
                }
                if upgrade {
                    ("ready", Some(message.clone()))
                } else {
                    ("missing", Some(message.clone()))
                }
            }
            EngineOutcome::Paused { .. } | EngineOutcome::Cancelled => {
                if let Some(lock) = install_lock.take() {
                    if upgrade {
                        lock.finish_ready();
                    } else {
                        lock.finish_failed(message.clone());
                    }
                }
                if upgrade {
                    ("ready", None)
                } else {
                    ("missing", None)
                }
            }
        };
        if let Ok(mut s) = state().lock() {
            s.engine = None;
            s.engine_error = error.clone();
        }
        drop(busy);
        crate::startup_timing::emit_or_queue(
            &app2,
            ENGINE_EVENT,
            &EngineEvent {
                state: state_name.into(),
                progress: None,
                error,
                message: Some(message),
            },
        );
    });
    Ok(engine_info_for(&config_dir, (Some(manifest), note)))
}

pub fn cancel_engine() -> Result<(), String> {
    let s = state().lock().map_err(|e| e.to_string())?;
    if let Some(j) = &s.engine {
        j.ctl.cancel();
    }
    Ok(())
}

pub fn start_drafter(
    app: AppHandle,
    config_dir: PathBuf,
    target_id: String,
) -> Result<Option<DraftOffer>, String> {
    let m = ls::model_by_id(&target_id).ok_or_else(|| "Unknown model.".to_string())?;
    let d = offer_for(&config_dir, m)
        .and_then(|o| ls::model_by_id(&o.id))
        .ok_or_else(|| {
            "That draft model is already installed, or this model has no draft pair.".to_string()
        })?;
    crate::model_library::set_declined(&config_dir, d, false);
    let Some(busy) = Busy::claim(&DRAFTER_BUSY) else {
        return Ok(draft_offer(&config_dir, &target_id));
    };
    let dir = drafters_dir(&config_dir);
    if let Some(free) = crate::local_ai::free_disk_mb(&crate::local_ai::existing(&dir)) {
        // A resumed drafter download only needs room for what is left.
        let need = md::space_needed_mb(&dir, d);
        if free < need {
            return Err(disk_short_line(d, free, need));
        }
    }
    let ctl = Arc::new(Control::default());
    let done = md::partial_bytes(&dir, d).unwrap_or(0);
    claim_drafter_job(state(), d, &ctl, done)?;
    let _ = app.emit(
        DRAFTER_EVENT,
        DrafterEvent {
            state: "downloading".into(),
            progress: draft_progress(),
            error: None,
            message: None,
        },
    );
    let model: &'static LocalModel = d;
    let app2 = app.clone();
    let target = target_id.clone();
    std::thread::spawn(move || {
        let mut throttle = Throttle::default();
        let out = md::download(&dir, model, &HfFetch, &ctl, &mut |p| {
            if let Ok(mut s) = state().lock() {
                if let Some(j) = s.drafter.as_mut() {
                    match p {
                        Progress::Bytes { done, total } => {
                            j.done = done;
                            if total.is_some() {
                                j.total = total;
                            }
                            j.verifying = false;
                        }
                        Progress::Verifying => j.verifying = true,
                        Progress::Part { index, count } => j.part = Some((index, count)),
                    }
                }
            }
            if !throttle.pass(&p, Instant::now()) {
                return;
            }
            let _ = app2.emit(
                DRAFTER_EVENT,
                DrafterEvent {
                    state: "downloading".into(),
                    progress: draft_progress(),
                    error: None,
                    message: None,
                },
            );
        });
        let (state_name, error, message) = match &out {
            md::Outcome::Done(_) => {
                local_sidecar::stop_global();
                (
                    "done",
                    None,
                    Some(format!(
                        "Downloaded {}. Test speed in Settings checks whether it makes replies faster; it only stays on if it does.",
                        model.name
                    )),
                )
            }
            md::Outcome::Failed { why, .. } => ("error", Some(why.clone()), Some(why.clone())),
            md::Outcome::Unsafe { why, snippet } => {
                let msg = match snippet.as_deref() {
                    Some(s) if !s.is_empty() => format!("{why} ({s})"),
                    _ => why.clone(),
                };
                ("error", Some(msg.clone()), Some(msg))
            }
            md::Outcome::BadChecksum => {
                let msg = format!(
                    "{} didn't match its published checksum, so the file was moved to the quarantine folder and not installed. Try the download again.",
                    model.name
                );
                ("error", Some(msg.clone()), Some(msg))
            }
            md::Outcome::Paused { done } => (
                "paused",
                None,
                Some(format!(
                    "Paused {} at {}. Resume picks up where it stopped.",
                    model.name,
                    md::progress_line(*done, Some(model.download_mb * MIB))
                )),
            ),
            md::Outcome::Cancelled => (
                "cancelled",
                None,
                Some(format!("Cancelled the {} download.", model.name)),
            ),
        };
        if let Ok(mut s) = state().lock() {
            s.drafter = None;
            s.drafter_error = error.clone();
        }
        drop(busy);
        let _ = app2.emit(
            DRAFTER_EVENT,
            DrafterEvent {
                state: state_name.into(),
                progress: None,
                error,
                message,
            },
        );
        let _ = target;
    });
    Ok(draft_offer(&config_dir, &target_id))
}

/// Why a drafter download didn't start: not enough free disk.
fn disk_short_line(d: &LocalModel, free_mb: u64, need_mb: u64) -> String {
    format!(
        "{} needs {} free, and this drive has {}. Free up some space and try again.",
        d.name,
        ls::size_label(need_mb),
        ls::size_label(free_mb)
    )
}

pub fn cancel_drafter() -> Result<(), String> {
    let s = state().lock().map_err(|e| e.to_string())?;
    if let Some(j) = &s.drafter {
        j.ctl.cancel();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gemma_selected_offers_its_own_draft_model_when_missing() {
        let dir = std::env::temp_dir().join(format!("gh-shell-offer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = dir.join("shared-drafters");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(legacy_drafters_dir(&dir)).unwrap();
        let dirs = drafter_dirs_with(&dir, Some(shared));
        let offer = offer_for_dirs(
            &dir,
            &dirs,
            ls::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap(),
        )
        .expect("offer");
        assert_eq!(offer.id, "gemma-4-e4b-it-abliterated-mtp");
        assert!(offer.button.starts_with("Install and run draft model"));
        assert!(offer
            .line
            .contains("Gemma 4 E4B draft model makes Gemma 4 E4B's replies come faster"));
        // A stock Gemma 4 id from the older catalog is offered nothing.
        assert!(ls::model_by_id("gemma-4-12b-it-q4_k_m")
            .and_then(|m| offer_for_dirs(&dir, &dirs, m))
            .is_none());
        let mtp = ls::model_by_id("gemma-4-e4b-it-abliterated-mtp").unwrap();
        // A drafter left in the older config folder still counts as installed.
        let dest = legacy_drafters_dir(&dir);
        std::fs::write(dest.join(mtp.file), b"x").unwrap();
        assert!(offer_for_dirs(
            &dir,
            &dirs,
            ls::model_by_id("gemma-4-e4b-it-abliterated-q4_k").unwrap(),
        )
        .is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_drafter_download_says_when_the_drive_is_too_full() {
        let e2b = ls::model_by_id("gemma-4-e2b-it-abliterated-q4_k").unwrap();
        assert_eq!(
            disk_short_line(e2b, 1_024, ls::disk_needed_mb(e2b)),
            format!(
                "Gemma 4 E2B needs {} free, and this drive has {}. Free up some space and try again.",
                ls::size_label(e2b.download_mb + 2_048),
                ls::size_label(1_024)
            )
        );
    }

    #[test]
    fn a_draft_download_stays_on_the_hub_over_https() {
        assert_eq!(
            model_download_url_ok("https://huggingface.co/acme/test-GGUF/resolve/main/test.gguf"),
            Ok(())
        );
        assert_eq!(
            model_download_url_ok("https://cdn-lfs-us-1.hf.co/repos/ab/cd/ef?X-Amz=1"),
            Ok(())
        );
        assert_eq!(
            model_download_url_ok("https://HF.co./api/models/acme/x/tree/main"),
            Ok(())
        );
        assert_eq!(
            model_download_url_ok("http://huggingface.co/acme/x/resolve/main/x.gguf"),
            Err("model download must use HTTPS".into())
        );
        assert_eq!(
            model_download_url_ok("https://huggingface.co.evil.example/x.gguf"),
            Err("model download host huggingface.co.evil.example is not on the allowlist".into())
        );
        assert_eq!(
            model_download_url_ok("https://huggingface.co@evil.example/x.gguf"),
            Err("model download host evil.example is not on the allowlist".into())
        );
        assert_eq!(
            model_download_url_ok("https://evil.example\\@huggingface.co/x.gguf"),
            Err("model download host evil.example is not on the allowlist".into())
        );
        assert_eq!(
            model_download_url_ok("https://localhost:8443/x.gguf"),
            Err("model download host localhost is not allowed".into())
        );
        assert_eq!(
            model_download_url_ok("https:///x.gguf"),
            Err("model download URL is missing a host".into())
        );
    }

    #[test]
    fn the_busy_flag_clears_when_a_download_fails_to_start() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let first = Busy::claim(&FLAG).expect("free");
        assert!(Busy::claim(&FLAG).is_none(), "one download at a time");
        drop(first);
        assert!(!FLAG.load(Ordering::SeqCst));

        // A poisoned state lock fails the start; the flag must not stay set.
        let poisoned = Mutex::new(State {
            engine: None,
            engine_error: None,
            drafter: None,
            drafter_error: None,
        });
        std::thread::scope(|s| {
            let _ = s
                .spawn(|| {
                    let _held = poisoned.lock().unwrap();
                    panic!("poison the lock");
                })
                .join();
        });
        let d = ls::model_by_id("gemma-4-e2b-it-abliterated-q4_k").expect("catalog drafter");
        let started = (|| -> Result<(), String> {
            let _busy = Busy::claim(&FLAG).ok_or("busy")?;
            claim_drafter_job(&poisoned, d, &Arc::new(Control::default()), 0)
        })();
        assert_eq!(
            started,
            Err("poisoned lock: another task failed inside".into())
        );
        assert!(
            !FLAG.load(Ordering::SeqCst),
            "busy flag wedged after a failed start"
        );
        assert!(Busy::claim(&FLAG).is_some());
    }

    #[test]
    fn engine_info_reports_ready_when_binary_exists() {
        let dir = std::env::temp_dir().join(format!("gh-shell-eng-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = rd::bin_dir(&dir);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(rd::server_path(&dir), b"fake").unwrap();
        let info = engine_info(&dir);
        assert_eq!(info.state, "ready");
        assert!(info.button.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn download_progress_is_sent_at_most_four_times_a_second() {
        let mut throttle = Throttle::default();
        let start = Instant::now();
        let total = Some(1_000 * MIB);
        // 1,000 chunks, one a millisecond.
        let sent: Vec<u64> = (1..=1_000)
            .filter(|&ms| {
                let p = Progress::Bytes {
                    done: ms * 1_024,
                    total,
                };
                throttle.pass(&p, start + Duration::from_millis(ms))
            })
            .collect();
        assert_eq!(sent, [1, 251, 501, 751]);
        let now = start + Duration::from_millis(1_000);
        let last = Progress::Bytes {
            done: 1_000 * MIB,
            total,
        };
        assert!(throttle.pass(&last, now));
        assert!(throttle.pass(&Progress::Verifying, now));
        assert!(throttle.pass(&Progress::Bytes { done: 1, total }, now));
        assert!(!throttle.pass(&Progress::Bytes { done: 2, total }, now));
    }

    #[test]
    fn the_crash_card_gets_the_standard_engine_only_over_cuda_or_rocm() {
        let dir = std::env::temp_dir().join(format!("gh-shell-standard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = rd::bin_dir(&dir);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(rd::server_path(&dir), b"fake").unwrap();
        std::fs::write(bin.join("engine.json"), r#"{"version":"b13695"}"#).unwrap();
        assert!(replacement(&dir, true).is_err());

        std::fs::write(
            bin.join("engine.json"),
            r#"{"version":"b13695","variant":"cuda"}"#,
        )
        .unwrap();
        // No GPU notice: only the explicit request replaces it.
        assert_eq!(replacement(&dir, false).unwrap(), None);
        let asked = replacement(&dir, true).unwrap().expect("standard engine");
        assert_eq!(asked.variant, None);
        assert_eq!(Some(asked), rd::manifest_for_host());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn fallback_engine_stays_until_the_gpu_failure_expires() {
        let dir = std::env::temp_dir().join(format!("gh-shell-fallback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = rd::bin_dir(&dir);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(rd::server_path(&dir), b"fake").unwrap();
        std::fs::write(bin.join("engine.json"), r#"{"version":"b13695"}"#).unwrap();
        assert!(!keep_fallback_engine(&dir, 1_000));
        std::fs::write(dir.join(FALLBACK_ENGINE_MARK), "1000").unwrap();
        assert!(keep_fallback_engine(&dir, 2_000));
        assert!(!keep_fallback_engine(
            &dir,
            1_000 + 14 * 24 * 60 * 60 * 1000
        ));
        std::fs::write(
            bin.join("engine.json"),
            r#"{"version":"b13695","variant":"rocm"}"#,
        )
        .unwrap();
        assert!(!keep_fallback_engine(&dir, 2_000));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn background_upgrade_replaces_old_or_mismatched_own_engines() {
        let dir = std::env::temp_dir().join(format!("gh-shell-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = rd::bin_dir(&dir);
        std::fs::create_dir_all(&bin).unwrap();
        let pin = rd::manifest_for_key("linux-x86_64").expect("linux pin");
        assert!(
            !should_background_upgrade(&dir, &pin),
            "no binary → not an upgrade"
        );
        std::fs::write(rd::server_path(&dir), b"fake").unwrap();
        assert!(
            !should_background_upgrade(&dir, &pin),
            "unmarked install without a readable version is left alone"
        );
        std::fs::write(bin.join("engine.json"), "{\"version\":\"b12977\"}").unwrap();
        assert!(
            should_background_upgrade(&dir, &pin),
            "b12977 must background-fetch {}",
            pin.version
        );
        std::fs::write(
            bin.join("engine.json"),
            format!("{{\"version\":\"{}\"}}", pin.version),
        )
        .unwrap();
        assert!(!should_background_upgrade(&dir, &pin));
        std::fs::write(
            bin.join("engine.json"),
            format!("{{\"version\":\"{}\",\"variant\":\"cuda\"}}", pin.version),
        )
        .unwrap();
        assert!(
            should_background_upgrade(&dir, &pin),
            "a CUDA build is replaced when the standard build is selected"
        );
        let (cuda, _) = rd::variant_for_key("linux-x86_64", "cuda").unwrap();
        assert!(!should_background_upgrade(&dir, &cuda));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn engine_info_offers_an_update_for_marked_and_unmarked_old_engines() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gh-shell-outdated-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = rd::bin_dir(&dir);
        std::fs::create_dir_all(&bin).unwrap();
        let server = rd::server_path(&dir);
        std::fs::write(&server, "#!/bin/sh\necho 'version: 12977 (abc)' >&2\n").unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pin = rd::manifest_for_key("linux-x86_64").unwrap();

        for marked in [false, true] {
            if marked {
                std::fs::write(bin.join("engine.json"), r#"{"version":"b12977"}"#).unwrap();
            }
            assert!(should_background_upgrade(&dir, &pin));
            let info = engine_info_for(&dir, (Some(pin.clone()), None));
            assert_eq!(info.state, "ready");
            assert_eq!(info.version, "b12977");
            assert!(info.outdated);
            assert!(info.needs_update);
            assert!(info.hint.starts_with("Engine outdated: b12977"));
            assert!(info.button.starts_with("Update engine b13695"));
        }

        std::fs::write(
            bin.join("engine.json"),
            format!(r#"{{"version":"{}","variant":"rocm"}}"#, pin.version),
        )
        .unwrap();
        let info = engine_info_for(&dir, (Some(pin.clone()), None));
        assert!(!info.outdated);
        assert!(info.needs_update);
        assert!(info.button.starts_with("Update engine b13695"));

        std::fs::write(
            bin.join("engine.json"),
            format!(r#"{{"version":"{}"}}"#, pin.version),
        )
        .unwrap();
        let info = engine_info_for(&dir, (Some(pin), None));
        assert!(!info.needs_update);
        assert_eq!(info.button, "");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resuming_a_partial_drafter_counts_bytes_already_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "gh-shell-drafter-resume-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = ls::model_by_id("gemma-4-e4b-it-abliterated-mtp").unwrap();
        let full = ls::disk_needed_mb(d);
        assert_eq!(md::space_needed_mb(&dir, d), full);
        let part = dir.join(format!("{}.part", d.file));
        std::fs::File::create(&part)
            .unwrap()
            .set_len(100 * MIB)
            .unwrap();
        assert_eq!(md::space_needed_mb(&dir, d), full.saturating_sub(100));
        let _ = std::fs::remove_dir_all(dir);
    }
}
