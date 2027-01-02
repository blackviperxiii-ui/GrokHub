//! llama.cpp `llama-server` sidecar for the on-device runtime (offline card PR A).
//!
//! The child listens on **127.0.0.1 only**, with a random free port and a
//! bearer token. Health is polled until ready; a dead child can be restarted.
//! Production builds resolve the binary and a downloaded GGUF; tests drive a
//! fake server through [`HttpLocalRuntime`](super::local_http::HttpLocalRuntime).

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub(crate) use rand_token::random_token;

#[path = "local_engine_lock.rs"]
mod engine_lock;
pub use engine_lock::{
    begin_engine_install, engine_installing, engine_waiters, wait_for_engine_ready,
    EngineInstallGuard, ENGINE_INSTALL_WAIT,
};
#[path = "local_sidecar_gpu.rs"]
mod gpu;
#[path = "local_sidecar_pin.rs"]
mod pin;
pub use gpu::{clear as clear_gpu_notice, notice as gpu_notice, GpuNotice};
#[path = "local_sidecar_safety.rs"]
pub(crate) mod safety;
pub use pin::{pin_state, restore_quarantined, FileTrouble, PinState, Restored};

use super::local_autoconfig::{self as autoconfig, LaunchArgs, Retry};
use super::local_gov;
use super::local_health as health;
use super::local_preset::EmbedSlot;
use super::local_swap::Plan;
use nyx_core::local_draft as ld;
use nyx_core::local_profile::Backend;
use nyx_core::local_setup::LocalModel;
use nyx_core::local_skills::TaskKind;

/// The shortest wait for `/health` (a small model on a fast disk).
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest wait for `/health` on warm loads, whatever the file size.
pub const HEALTH_TIMEOUT_MAX: Duration = Duration::from_secs(300);
/// Hard ceiling for cold first-load starts (e.g. ROCm Tensile / HIPRTC or
/// Vulkan / SYCL first-time kernel compilation on large models).
pub const HEALTH_TIMEOUT_FIRST_LOAD_MAX: Duration = Duration::from_secs(600);
/// Extra grace added to the health deadline once active kernel compilation is
/// observed in `llama-server.log` (still bounded by [`HEALTH_TIMEOUT_FIRST_LOAD_MAX`]).
const KERNEL_COMPILE_GRACE: Duration = Duration::from_secs(180);
/// Disk speed a slow drive still reads a model at, in MB per second.
const SLOW_DISK_MB_S: u64 = 200;

/// How long a start waits for `/health`: [`HEALTH_TIMEOUT`] plus the time a
/// slow disk takes to read `model_bytes`, at most [`HEALTH_TIMEOUT_MAX`].
pub fn health_timeout(model_bytes: u64) -> Duration {
    health_timeout_for(model_bytes, None, false)
}

/// Hardware-agnostic `/health` timeout scaled by model size, active backend,
/// and whether this is a first cold load for that backend/engine build (F19).
///
/// Cold ROCm/HIP, SYCL, Vulkan, CUDA, and Metal starts often compile GPU
/// kernels or shader pipelines on the first load; giving them a realistic
/// budget prevents healthy loads from being killed mid-compile.
pub fn health_timeout_for(
    model_bytes: u64,
    backend: Option<Backend>,
    first_load: bool,
) -> Duration {
    let read_secs = model_bytes / (SLOW_DISK_MB_S * 1_024 * 1_024);
    let backend_extra_secs = match (backend, first_load) {
        (Some(Backend::Rocm), true) => 240,
        (Some(Backend::Rocm), false) => 45,
        (Some(Backend::Sycl), true) => 180,
        (Some(Backend::Sycl), false) => 30,
        (Some(Backend::Vulkan), true) => 120,
        (Some(Backend::Vulkan), false) => 15,
        (Some(Backend::Cuda), true) => 90,
        (Some(Backend::Cuda), false) => 15,
        (Some(Backend::Metal), true) => 60,
        (Some(Backend::Metal), false) => 10,
        (Some(Backend::Cpu), true) => 30,
        (Some(Backend::Cpu), false) => 0,
        (None, true) => 60,
        (None, false) => 0,
    };
    let cap = if first_load {
        HEALTH_TIMEOUT_FIRST_LOAD_MAX
    } else {
        HEALTH_TIMEOUT_MAX
    };
    (HEALTH_TIMEOUT + Duration::from_secs(read_secs.saturating_add(backend_extra_secs))).min(cap)
}

/// Structured result of probing `GET /health` on `llama-server` (L05).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthProbe {
    /// Model is loaded, warmed up, and ready to serve completions.
    Ready,
    /// Server is still loading weights, compiling kernels, or warming up.
    Loading { progress_pct: Option<u8> },
    /// Fatal health error (auth failure, server error, or error status).
    Unhealthy(String),
}

fn parse_progress_value(v: &serde_json::Value) -> Option<u8> {
    if let Some(f) = v.as_f64().filter(|f| f.is_finite() && *f >= 0.0) {
        let pct = if f <= 1.0 { f * 100.0 } else { f };
        return Some((pct.round() as u64).min(99) as u8);
    }
    None
}

/// Interpret an HTTP status and response body from `llama-server`'s `/health`
/// endpoint. Ready is returned only when HTTP 200 confirms the server is no
/// longer loading or warming up.
pub fn parse_health_response(status: u16, body: &str) -> HealthProbe {
    if status == 503 {
        let progress_pct = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| {
                v.get("progress")
                    .and_then(parse_progress_value)
                    .or_else(|| v.pointer("/error/progress").and_then(parse_progress_value))
            });
        return HealthProbe::Loading { progress_pct };
    }
    if status == 401 || status == 403 {
        return HealthProbe::Unhealthy(format!("unauthorized ({status})"));
    }
    if status >= 500 {
        return HealthProbe::Unhealthy(format!("server error ({status})"));
    }
    if status != 200 {
        return HealthProbe::Loading { progress_pct: None };
    }
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("ok") {
        return HealthProbe::Ready;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return HealthProbe::Loading { progress_pct: None };
    };
    let progress_pct = v.get("progress").and_then(parse_progress_value);
    if let Some(st) = v.get("status").and_then(serde_json::Value::as_str) {
        let lower = st.trim().to_ascii_lowercase();
        if lower == "ok" || lower == "ready" {
            return HealthProbe::Ready;
        }
        if lower == "error" || lower.contains("failed") {
            return HealthProbe::Unhealthy(st.to_string());
        }
        return HealthProbe::Loading { progress_pct };
    }
    if let Some(err) = v.get("error") {
        let code = err.get("code").and_then(serde_json::Value::as_u64);
        let msg = err
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let lower = msg.to_ascii_lowercase();
        if code == Some(503) || lower.contains("loading") || lower.contains("warm") {
            return HealthProbe::Loading { progress_pct };
        }
        return HealthProbe::Unhealthy(if msg.is_empty() {
            "health error".into()
        } else {
            msg.to_string()
        });
    }
    HealthProbe::Ready
}

/// Estimate model loading percentage (0..=99) from `llama-server.log` when
/// `/health` has not yet reported a numeric progress field.
pub fn log_load_progress_pct(log: &str) -> Option<u8> {
    let mut best: Option<u8> = None;
    let mut note = |p: u8| {
        let clamped = p.min(99);
        best = Some(best.map_or(clamped, |cur| cur.max(clamped)));
    };
    for line in log.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // `llm_load_tensors: offloaded 24/41 layers to GPU`
        if let Some((_, rest)) = trimmed.split_once("offloaded ")
            && let Some(frac) = rest.split_whitespace().next()
            && let Some((done, total)) = frac.split_once('/')
            && let (Ok(d), Ok(t)) = (done.parse::<u64>(), total.parse::<u64>())
            && t > 0
        {
            let pct = ((d.min(t) * 90) / t).min(95) as u8;
            note(pct);
        }
        // `llama_model_load: ... progress = 0.62`
        if let Some((_, rest)) = trimmed.split_once("progress = ")
            && let Some(num) = rest.split_whitespace().next()
            && let Ok(f) = num.trim_end_matches([',', ';']).parse::<f64>()
            && f.is_finite()
            && f >= 0.0
        {
            let pct = if f <= 1.0 { f * 100.0 } else { f };
            note((pct.round() as u64).min(99) as u8);
        }
        // llama.cpp progress dot line: `..........` (~100 dots total).
        let dots = trimmed.bytes().take_while(|b| *b == b'.').count();
        if dots >= 5 && dots == trimmed.len() {
            note((dots.min(95)) as u8);
        }
    }
    best
}

/// How long a retired server may finish the requests it still runs after a
/// warm relaunch switched to the new one; past it they are cut.
pub const DRAIN_DEADLINE: Duration = Duration::from_secs(20);
/// Gap between health polls.
pub const HEALTH_POLL: Duration = Duration::from_millis(50);

/// Resolved paths for a production sidecar launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarPaths {
    pub binary: PathBuf,
    pub model: PathBuf,
}

/// Live child: loopback host, port, token.
///
/// `Debug` redacts the bearer token so it never lands in logs.
pub struct Sidecar {
    child: Mutex<Child>,
    pub host: String,
    pub port: u16,
    pub token: String,
    pub binary: PathBuf,
    pub model: PathBuf,
    /// The preset's embeddings model (router mode) and its room beside the
    /// chat model.
    embed: Option<EmbedSlot>,
    /// That room, held while this server runs.
    _embed_hold: Option<super::local_resident::Hold>,
    /// The room of a small pooled model beside the chat model.
    _pool: Option<super::local_resident::Hold>,
    /// True when launched in `--models-preset` router mode.
    pub routed: bool,
    // An independent handle to this launch's log, never a newer server's.
    launch_log: Option<LaunchLog>,
    loaded_backend: Mutex<Option<Backend>>,
    failed_chat_allocation: AtomicBool,
    bench_engine: Option<super::local_bench::ManagedBenchEngine>,
    restarts: AtomicU64,
    /// Unix seconds of the last successful use (idle unload).
    last_used_secs: AtomicU64,
    idle_unload_secs: u64,
    /// The auto-configured flags; `None` runs the one-shot `local_perf` defaults.
    launch: Option<LaunchArgs>,
    /// The one-shot defaults with every GPU left out (`launch` is `None` and
    /// the GPU backend crashed the first start).
    bare_cpu: bool,
    /// How the model's chat template thinks (its `reasoning_effort` levels
    /// and thinking switch), read from `/props` once the server is up;
    /// empty sends no effort.
    pub thinking: super::local_effort::Thinking,
    /// Why this isn't the Settings pick, when it isn't.
    stand_in: Option<super::local_swap::StandIn>,
    /// Models a start refused before this one ran.
    refused: super::local_swap::Refusals,
    /// Requests on this server; a retired one stops once it reaches 0.
    in_flight: Arc<AtomicUsize>,
    /// See [`health_timeout`].
    health_timeout: Duration,
    /// Process-tree ownership; `None` for stand-in children in tests.
    managed: Option<Arc<safety::Managed>>,
}

impl std::fmt::Debug for Sidecar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sidecar")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &"[redacted]")
            .field("binary", &self.binary)
            .field("model", &self.model)
            .field("sees_pictures", &self.sees_pictures())
            .field("embed", &self.embed)
            .field("restarts", &self.restart_count())
            .field("idle_unload_secs", &self.idle_unload_secs)
            .field("thinking", &self.thinking)
            .finish()
    }
}

fn unix_secs() -> u64 {
    unix_ms() / 1_000
}

pub(crate) fn unix_ms() -> u64 {
    #[cfg(test)]
    if let Some(ms) = replay::clock() {
        return ms;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Requests to the sidecar in flight; the governor restarts or stops it only at 0.
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
/// Of [`IN_FLIGHT`], the app's own background requests.
static BACKGROUND_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
/// How long a chat's ask waits for background requests in flight before it
/// swaps the model and cuts them.
const ASK_DRAIN: Duration = Duration::from_secs(10);

/// Unix seconds when the last request finished. Idle time counts from the
/// later of this and the last start, so a long request doesn't end idle.
static LAST_DONE_SECS: AtomicU64 = AtomicU64::new(0);

/// Unix seconds when the model was last needed as the fallback (offline, or no
/// cloud model answering). Idle time counts from this too, so it unloads only
/// [`super::local_perf::IDLE_UNLOAD_SECS`] after the cloud is back.
static LAST_NEEDED_SECS: AtomicU64 = AtomicU64::new(0);
/// A keep-warm load is running on its own thread.
static WARMING: AtomicBool = AtomicBool::new(false);
/// The background reload beside a game (`Want::CoRun`) failed before loading a
/// model; cleared once [`super::local_sampler`] consumes it or a new attempt starts.
static CO_RUN_FAILED: AtomicBool = AtomicBool::new(false);
static CO_RUN_THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

#[cfg(test)]
static SLOT_TESTS: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    SLOT_TESTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Put an idle stand-in server in the global slot.
#[cfg(test)]
pub(crate) fn plant_idle_for_test() -> u32 {
    let side = tests::idle_child_sidecar(600, unix_secs());
    let pid = side.pid();
    *global_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(side);
    pid
}

/// Tests only: the server is up with the file `model` loaded.
#[cfg(test)]
pub(crate) fn plant_model_for_test(model: &Path) {
    plant_model_for_test_with_stand_in(model, None);
}

/// Like [`plant_model_for_test`], with an explicit stand-in (e.g. StartLight).
#[cfg(test)]
pub(crate) fn plant_model_for_test_with_stand_in(
    model: &Path,
    stand_in: Option<super::local_swap::StandIn>,
) {
    let side = make_idle_sidecar_for_test(model, stand_in);
    *global_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(side);
}

/// Tests only: construct an idle child sidecar with a given model path and stand-in.
#[cfg(test)]
pub(crate) fn make_idle_sidecar_for_test(
    model: &Path,
    stand_in: Option<super::local_swap::StandIn>,
) -> Sidecar {
    let mut side = tests::idle_child_sidecar(600, unix_secs());
    side.model = model.to_path_buf();
    side.stand_in = stand_in;
    side
}

/// Tests only: age or refresh idle timestamps on the global slot and module atomics.
#[cfg(test)]
pub(crate) fn set_idle_timestamps_for_test(last_used_secs: u64) {
    if let Some(side) = global_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        side.last_used_secs.store(last_used_secs, Ordering::SeqCst);
    }
    LAST_DONE_SECS.store(last_used_secs, Ordering::SeqCst);
    LAST_NEEDED_SECS.store(last_used_secs, Ordering::SeqCst);
}

/// Tests only: set `LAST_SWAP_SECS` (e.g. `0` to be outside the swap cooldown).
#[cfg(test)]
pub(crate) fn set_last_swap_secs_for_test(secs: u64) {
    LAST_SWAP_SECS.store(secs, Ordering::SeqCst);
}

/// Tests only: arm a deferred `PENDING_STEP_UP` entry.
#[cfg(test)]
pub(crate) fn set_pending_step_up_for_test(
    model: PathBuf,
    stand_in: Option<super::local_swap::StandIn>,
    need: super::local_scale::Need,
    kind: Option<TaskKind>,
) {
    *PENDING_STEP_UP.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((model, stand_in, need, kind));
}

/// Tests only: whether a deferred `PENDING_STEP_UP` entry is currently armed.
#[cfg(test)]
pub(crate) fn has_pending_step_up_for_test() -> bool {
    PENDING_STEP_UP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// Tests only: clear any deferred `PENDING_STEP_UP` entry.
#[cfg(test)]
pub(crate) fn clear_pending_step_up_for_test() {
    PENDING_STEP_UP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
}

/// Whether a keep-warm load would be refused now.
#[cfg(test)]
pub(crate) fn warm_refused_for_test() -> Option<&'static str> {
    refused(Want::Warm(WARM_GEN.load(Ordering::SeqCst)))
}

#[cfg(test)]
pub(crate) fn join_co_run_for_test() {
    let handle = CO_RUN_THREAD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(h) = handle {
        let _ = h.join();
    }
}

/// Resets [`WARMING`] on drop so panics or early returns never strand it `true`.
struct WarmingGuard;

impl Drop for WarmingGuard {
    fn drop(&mut self) {
        WARMING.store(false, Ordering::SeqCst);
    }
}

/// Marks a `Want::CoRun` background reload as failed on drop unless `ok` is set.
struct CoRunGuard {
    ok: bool,
}

impl Drop for CoRunGuard {
    fn drop(&mut self) {
        if !self.ok {
            *CO_RUN_PICK.lock().unwrap_or_else(|e| e.into_inner()) = None;
            CO_RUN_FAILED.store(true, Ordering::SeqCst);
        }
    }
}

pub(super) fn take_co_run_failed() -> bool {
    CO_RUN_FAILED.swap(false, Ordering::SeqCst)
}
/// Set when Local AI is turned off while a request runs: the sidecar stops as
/// soon as the last request in flight finishes instead of after the idle timeout.
static STOP_PENDING: AtomicBool = AtomicBool::new(false);
/// Bumped by every stop (see [`retire`]). A keep-warm load started before a
/// stop sees the change under the slot lock and loads nothing.
static WARM_GEN: AtomicU64 = AtomicU64::new(0);

/// Which surface currently holds the global sidecar (`0 = none`, `1 = Chat`, `2 = Code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarHolder {
    Chat,
    Code,
}

static HOLDER: AtomicU8 = AtomicU8::new(0);

pub fn holder() -> Option<SidecarHolder> {
    match HOLDER.load(Ordering::SeqCst) {
        1 => Some(SidecarHolder::Chat),
        2 => Some(SidecarHolder::Code),
        _ => None,
    }
}

pub fn code_holds_sidecar() -> bool {
    holder() == Some(SidecarHolder::Code)
}

pub fn set_holder(h: SidecarHolder) {
    let val = match h {
        SidecarHolder::Chat => 1,
        SidecarHolder::Code => 2,
    };
    HOLDER.store(val, Ordering::SeqCst);
    note_local_use(h, unix_ms());
}

/// The surface that last used the on-device model for the user, and when
/// (unix ms). Unlike [`holder`] it survives a stop, so the guarded reload
/// after a game knows what to bring back.
static LAST_LOCAL_USE: Mutex<Option<(SidecarHolder, u64)>> = Mutex::new(None);

pub(crate) fn note_local_use(mode: SidecarHolder, at_ms: u64) {
    *LAST_LOCAL_USE.lock().unwrap_or_else(|e| e.into_inner()) = Some((mode, at_ms));
}

/// The surface and time of the user's last local-model request.
pub fn last_local_use() -> Option<(SidecarHolder, u64)> {
    *LAST_LOCAL_USE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn clear_holder() {
    HOLDER.store(0, Ordering::SeqCst);
}

/// When a reply someone reads last finished (unix ms); 0 before the first.
/// The app's own background requests don't move it, so they never keep a
/// big model warm.
static LAST_REPLY_DONE_MS: AtomicU64 = AtomicU64::new(0);

/// Seconds since a reply someone reads last finished: 0 while one is in
/// flight, `u64::MAX` before the first.
pub fn secs_since_reply(now_ms: u64) -> u64 {
    if in_flight().saturating_sub(background_in_flight()) > 0 {
        return 0;
    }
    match LAST_REPLY_DONE_MS.load(Ordering::SeqCst) {
        0 => u64::MAX,
        at => now_ms.saturating_sub(at) / 1_000,
    }
}

/// Held for the length of one request (see [`busy`]). Counts toward the
/// server it was taken on, so a warm relaunch retires the old server only
/// once its own requests are done.
pub struct Busy {
    side: Option<Arc<AtomicUsize>>,
    end: Option<Endpoint>,
    background: bool,
}

impl Busy {
    /// The server this request was admitted to, when it was taken there.
    pub fn endpoint(&self) -> Option<&Endpoint> {
        self.end.as_ref()
    }

    pub(super) fn is_background(&self) -> bool {
        self.background
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(end) = &self.end {
            safety::forget(&end.token);
        }
        if let Some(side) = &self.side {
            side.fetch_sub(1, Ordering::SeqCst);
        }
        LAST_DONE_SECS.store(unix_secs(), Ordering::SeqCst);
        if self.background {
            BACKGROUND_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        } else {
            LAST_REPLY_DONE_MS.store(unix_ms(), Ordering::SeqCst);
        }
        if IN_FLIGHT.fetch_sub(1, Ordering::SeqCst) == 1 && STOP_PENDING.load(Ordering::SeqCst) {
            // Never block a request's teardown on the slot; if it's busy, the
            // next idle tick does the pending stop.
            if let Ok(mut slot) = global_slot().try_lock() {
                stop_pending_locked(&mut slot);
            }
        }
    }
}

/// Marks a request in flight until the guard drops, on the running server
/// when there is one.
pub fn busy() -> Busy {
    if super::local_scale::current_need() != super::local_scale::Need::Background {
        super::local_habit::note_request(unix_secs());
    }
    let slot = global_slot().lock().unwrap_or_else(|e| e.into_inner());
    match slot.as_ref() {
        Some(side) => side.busy(),
        None => Busy {
            side: None,
            end: None,
            background: count_in(),
        },
    }
}

/// Loopback `(base_url, token, model_id)` for the running sidecar's managed
/// local embeddings slot (router mode). `Err` says why there is none: no
/// embedding GGUF, or no room for it beside the chat model, which a request
/// would then push out of memory.
pub fn sidecar_embedding_endpoint() -> Result<(String, String, String), String> {
    let slot = global_slot().lock().unwrap_or_else(|e| e.into_inner());
    let (side, embed) = slot
        .as_ref()
        .and_then(|side| Some((side, side.embed.as_ref()?)))
        .ok_or("no resident local embedding model")?;
    embed.room.clone()?;
    Ok((side.base_url(), side.token.clone(), embed.id.clone()))
}

pub fn in_flight() -> usize {
    IN_FLIGHT.load(Ordering::SeqCst)
}

/// Of [`in_flight`], the app's own background requests.
pub fn background_in_flight() -> usize {
    BACKGROUND_IN_FLIGHT.load(Ordering::SeqCst)
}

/// Of [`in_flight`], the replies someone reads.
fn replies_in_flight() -> usize {
    in_flight().saturating_sub(background_in_flight())
}

/// Counts a request in flight; true when it is the app's own background
/// work (this thread's need).
fn count_in() -> bool {
    let background = super::local_scale::current_need() == super::local_scale::Need::Background;
    if background {
        BACKGROUND_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    }
    IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    background
}

/// Waits until nothing is in flight, up to `deadline`: true when nothing is.
fn wait_for_idle(deadline: Duration) -> bool {
    let until = Instant::now() + deadline;
    while in_flight() > 0 {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(HEALTH_POLL);
    }
    true
}

fn url_host(host: &str) -> String {
    if host == "::1" {
        "[::1]".to_string()
    } else {
        host.to_string()
    }
}

impl Sidecar {
    /// Base URL for OpenAI-compatible calls (`http://127.0.0.1:<port>`).
    pub fn base_url(&self) -> String {
        format!("http://{}:{}", url_host(&self.host), self.port)
    }

    /// A request on this server (see [`Busy`]).
    fn busy(&self) -> Busy {
        let background = count_in();
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        safety::remember(self.managed.as_ref());
        Busy {
            side: Some(self.in_flight.clone()),
            end: Some(self.endpoint()),
            background,
        }
    }

    fn endpoint(&self) -> Endpoint {
        let slots = self.launch.as_ref().map(|l| &l.run.slots);
        let model_name = autoconfig::catalog_model_for(&self.model)
            .map(|m| m.name.to_string())
            .or_else(|| {
                self.model
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "local model".to_string());
        Endpoint {
            base_url: self.base_url(),
            token: self.token.clone(),
            thinking: self.thinking.clone(),
            slots: slots.and_then(|s| s.parallel).unwrap_or(1).max(1),
            unified: slots.is_some_and(|s| s.kv_unified == Some(true)),
            in_flight: self.in_flight.clone(),
            sees_pictures: self.sees_pictures(),
            drafting: self
                .launch
                .as_ref()
                .is_some_and(super::local_spec::drafts_unchecked),
            routed: self.routed,
            model_name,
        }
    }

    /// Restarts so far (crash recovery).
    pub fn restart_count(&self) -> u64 {
        self.restarts.load(Ordering::SeqCst)
    }

    /// `true` when `/health` answers 200 with the bearer token.
    pub fn healthy(&self) -> bool {
        if let Some(m) = &self.managed {
            return m.healthy(Duration::from_millis(400));
        }
        health_ok(
            &self.host,
            self.port,
            &self.token,
            Duration::from_millis(400),
        )
    }

    /// Block until `/health` confirms ready (not loading/warming) or its
    /// [`health_timeout_for`] deadline expires, reporting live load % steps.
    pub fn wait_healthy(&self) -> Result<(), String> {
        let started_at = Instant::now();
        let mut deadline = started_at + self.health_timeout;
        let max_deadline = started_at + HEALTH_TIMEOUT_FIRST_LOAD_MAX.max(self.health_timeout);
        let model_name = display_model_name(&self.model);
        let mut compiling_emitted = false;
        let mut last_pct: Option<u8> = None;
        while Instant::now() < deadline {
            let log = self.log_text();
            if !compiling_emitted && log_says_compiling_kernels(&log) {
                compiling_emitted = true;
                deadline = (deadline + KERNEL_COMPILE_GRACE).min(max_deadline);
                emit_load_step_progress(
                    "compiling_kernels",
                    &model_name,
                    "Compiling kernels…".into(),
                    last_pct,
                );
            }
            let probe = if let Some(m) = &self.managed {
                match m.check_start_probe() {
                    Ok(p) => p,
                    Err(e) if e == DIED => {
                        // The child may have exited because it lost the port.
                        if safety::log_says_port_taken(&log) {
                            return Err(safety::PORT_CONFLICT.into());
                        }
                        return Err(e);
                    }
                    Err(e) => return Err(e),
                }
            } else {
                let p = probe_health(
                    &self.host,
                    self.port,
                    &self.token,
                    Duration::from_millis(400),
                );
                if !matches!(p, HealthProbe::Ready) && !self.alive() {
                    return Err(DIED.into());
                }
                p
            };
            match probe {
                HealthProbe::Ready => {
                    if last_pct.is_some() || compiling_emitted {
                        emit_load_step_progress(
                            "warming_up",
                            &model_name,
                            format!("Warming up {model_name}…"),
                            Some(99),
                        );
                    }
                    if !self.alive() {
                        return Err(DIED.into());
                    }
                    return Ok(());
                }
                HealthProbe::Loading { progress_pct } => {
                    let log_pct = log_load_progress_pct(&log);
                    let next_pct = match (progress_pct, log_pct) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    }
                    .map(|p| p.min(99));
                    if let Some(pct) = next_pct
                        && last_pct.is_none_or(|prev| pct > prev)
                    {
                        last_pct = Some(pct);
                        if !compiling_emitted {
                            emit_load_step_progress(
                                "loading",
                                &model_name,
                                format!("Loading {model_name} ({pct}%)"),
                                Some(pct),
                            );
                        }
                    }
                }
                HealthProbe::Unhealthy(why) => {
                    if !self.alive() {
                        return Err(DIED.into());
                    }
                    return Err(format!("local model server health check failed: {why}"));
                }
            }
            std::thread::sleep(HEALTH_POLL);
        }
        Err("local model server did not become healthy in time".into())
    }

    /// How the child ended, once it has.
    pub fn exit_status(&self) -> Option<std::process::ExitStatus> {
        let mut child = self.child.lock().expect("sidecar lock");
        if let Some(m) = &self.managed {
            return m.try_wait(&mut child).ok().flatten();
        }
        child.try_wait().ok().flatten()
    }

    /// Child still running.
    pub fn alive(&self) -> bool {
        let mut child = self.child.lock().expect("sidecar lock");
        let status = match &self.managed {
            Some(m) => m.try_wait(&mut child),
            None => child.try_wait(),
        };
        match status {
            Ok(None) => true,
            Ok(Some(_)) | Err(_) => false,
        }
    }

    /// This launch can put work on a GPU (the one-shot defaults offload
    /// every layer unless they were started bare on the CPU).
    pub fn on_gpu(&self) -> bool {
        match &self.launch {
            Some(l) => !l.cpu_only,
            None => !self.bare_cpu,
        }
    }

    /// This launch runs a draft model (speculative decoding).
    pub fn drafting(&self) -> bool {
        self.launch.as_ref().is_some_and(|l| l.draft.is_some())
    }

    /// This launch carries its vision projector, so it reads pictures.
    pub fn sees_pictures(&self) -> bool {
        self.launch.as_ref().is_some_and(|l| l.projector.is_some())
    }

    /// The child's process id, so the governor can leave its load out.
    pub fn pid(&self) -> u32 {
        self.child.lock().expect("sidecar lock").id()
    }

    /// Stop the child (best effort). Called from [`Drop`].
    pub fn stop(&self) {
        if self._pool.is_some() {
            POOLED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|t| *t != self.token);
        }
        let mut child = self.child.lock().expect("sidecar lock");
        if let Some(m) = &self.managed {
            m.stop(&mut child, true);
            return;
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Sidecar {
    fn log_text(&self) -> String {
        self.launch_log
            .as_ref()
            .and_then(LaunchLog::text)
            .unwrap_or_default()
    }

    fn backend_from_log(&self) -> Option<Backend> {
        let log = self.log_text();
        if self.routed && chat_allocation_failed(&log, true) {
            return None;
        }
        loaded_backend(&log, self.routed)
    }

    /// The launch this server runs with.
    pub(super) fn launch(&self) -> Option<&LaunchArgs> {
        self.launch.as_ref()
    }

    /// The chat model loads only on first use.
    fn lazy(&self) -> bool {
        self.routed && self._pool.is_none()
    }

    /// A pooled start loads its chat model at once, so placement and memory
    /// are checked as for a one-model start.
    fn preload_pooled_chat(&self) -> Result<(), String> {
        if self._pool.is_none() {
            return Ok(());
        }
        let within = HEALTH_TIMEOUT_FIRST_LOAD_MAX.max(self.health_timeout);
        let agent = loopback_get_agent(within, Some(within));
        let chat = super::local_preset::SLOT_CHAT;
        agent
            .get(&format!("{}/props?model={chat}", self.base_url()))
            .header("Authorization", &format!("Bearer {}", self.token))
            .call()
            .map_err(|e| format!("pooled chat model did not load: {e}"))
            .and_then(super::local_http::reject_redirect)?;
        POOLED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(self.token.clone());
        if !cfg!(test) {
            let (base, token) = (self.base_url(), self.token.clone());
            std::thread::spawn(move || {
                let small = super::local_preset::SLOT_SMALL;
                let loaded =
                    loopback_get_agent(Duration::from_secs(120), Some(Duration::from_secs(120)))
                        .get(&format!("{base}/props?model={small}"))
                        .header("Authorization", &format!("Bearer {token}"))
                        .call();
                if let Err(e) = loaded {
                    health::log("pool_small_failed", Some(&e.to_string()));
                }
            });
        }
        Ok(())
    }

    /// This server runs several models behind one address.
    pub(super) fn routed(&self) -> bool {
        self.routed
    }

    pub(super) fn verify_backend(&self) -> Option<Backend> {
        let mut old = self.loaded_backend.lock().ok()?;
        if !self.routed && old.is_some() {
            return *old; // a single-model process cannot change its loaded backend
        }
        let actual = self.backend_from_log();
        if *old != actual {
            *old = actual;
            super::local_tune::clear_for(&self.token);
            // A router can load its chat model only on the first request.
            // Record the failure and restart on the next backend when idle.
            if self.routed
                && actual.is_some()
                && let Some(l) = self.launch.as_ref()
                && let Some((failed, why)) =
                    gpu::mismatch(Some(l), self.bare_cpu, &self.log_text(), true)
            {
                health::log("gpu_backend_unloaded", Some(&why));
                if let Some(p) = autoconfig::launch_profile() {
                    autoconfig::note_backend_failed(&p, failed, &why);
                    if actual == Some(Backend::Cpu)
                        && let Some(dir) = autoconfig::tune_dir()
                    {
                        let bytes = nyx_core::gguf::model_bytes(&self.model);
                        let key = autoconfig::tune_key(&self.model, bytes, &p, failed);
                        let whole = unloaded_backends(&self.log_text())
                            .iter()
                            .any(|(b, _)| *b == failed);
                        autoconfig::relabel_cpu_tuning(&dir, &key, failed, whole);
                    }
                    local_gov::request_restart();
                }
                gpu::publish(actual == Some(Backend::Vulkan), &why);
            }
            if let (Some(b), Some(l)) = (actual, self.launch.as_ref()) {
                autoconfig::note_started_loaded(l, b);
                if let (Some(tag), Some(dir)) = (
                    autoconfig::observed_tune_tag(l, b, self.lazy()),
                    autoconfig::tune_dir(),
                ) {
                    let headroom = (b != Backend::Cpu)
                        .then(|| autoconfig::free_now().vram_free_mb)
                        .flatten();
                    super::local_tune::started(&self.token, &dir, &tag, headroom);
                }
            }
        }
        actual
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Pick a free port on 127.0.0.1 (released before the child binds it).
pub fn free_loopback_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("loopback bind: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("loopback addr: {e}"))?
        .port();
    Ok(port)
}

/// Assert a listener is on loopback only (contract for tests and docs).
pub fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

/// Command line for llama-server: host locked to loopback, plus
/// hardware-aware perf flags from [`super::local_perf`]. The API key never
/// goes on the command line: `llama_command` passes it as `LLAMA_API_KEY`
/// in the child's environment, out of the process list.
pub fn llama_args(model: &Path, host: &str, port: u16) -> Vec<String> {
    let mut perf = super::local_perf::current_defaults();
    perf.ctx = super::local_perf::effective_ctx();
    llama_args_with_perf(model, host, port, &perf)
}

/// Same as [`llama_args`] with an explicit [`super::local_perf::RuntimeDefaults`].
pub fn llama_args_with_perf(
    model: &Path,
    host: &str,
    port: u16,
    perf: &super::local_perf::RuntimeDefaults,
) -> Vec<String> {
    let mut args = base_args(model, host, port);
    let mut perf = perf.clone();
    let layers = nyx_core::gguf::read_meta(model)
        .ok()
        .map(|m| m.block_count)
        .filter(|n| *n > 0)
        .map(|n| n.saturating_add(1));
    if perf.n_gpu_layers > 0
        && let Some(n) = layers
    {
        perf.n_gpu_layers = i32::try_from(n).unwrap_or(i32::MAX);
    }
    let mut extra = super::local_perf::llama_perf_args(&perf);
    if perf.n_gpu_layers > 0
        && layers.is_none()
        && let Some(i) = extra.iter().position(|a| a == "-ngl")
        && i + 1 < extra.len()
    {
        // Without a readable header the engine sizes the offload itself.
        extra[i + 1] = "auto".into();
    }
    args.extend(extra);
    args
}

fn base_args(model: &Path, host: &str, port: u16) -> Vec<String> {
    base_args_for(
        model,
        host,
        port,
        autoconfig::catalog_model_for(model),
        &nyx_core::paths::config_dir(),
    )
    .unwrap_or_else(|_| plain_base_args(model, host, port))
}

fn plain_base_args(model: &Path, host: &str, port: u16) -> Vec<String> {
    vec![
        "-m".into(),
        model.display().to_string(),
        "--host".into(),
        host.into(),
        "--port".into(),
        port.to_string(),
        // The model's thinking comes back in `reasoning_content`, apart from
        // the answer, so it never reaches the chat as reply text.
        "--reasoning-format".into(),
        "deepseek".into(),
        // Tool arguments are constrained to each tool's JSON schema. b12017
        // builds that grammar from the request tools only when jinja is on
        // (it is the default; pass it so a later default cannot drop it).
        "--jinja".into(),
    ]
}

fn base_args_for(
    model: &Path,
    host: &str,
    port: u16,
    catalog: Option<&nyx_core::local_setup::LocalModel>,
    config_dir: &Path,
) -> Result<Vec<String>, String> {
    let mut args = plain_base_args(model, host, port);
    if let Some(row) = catalog
        && let Some(file) = row.template_file
    {
        let path =
            nyx_core::local_setup::resolve_vetted_template(file, row.template_sha256, config_dir)?;
        args.push("--chat-template-file".into());
        args.push(path.display().to_string());
    }
    Ok(args)
}

/// Same as [`llama_args`] with auto-configured flags in place of the defaults.
pub fn llama_args_with_launch(
    model: &Path,
    host: &str,
    port: u16,
    launch: &LaunchArgs,
) -> Vec<String> {
    let mut args = base_args(model, host, port);
    args.extend(launch.to_args());
    args
}

/// Same as [`llama_args_with_launch`] for an explicit catalog row and config
/// folder (pins `--chat-template-file` when the row names a vetted template).
pub fn llama_args_with_launch_for(
    model: &Path,
    host: &str,
    port: u16,
    launch: &LaunchArgs,
    catalog: Option<&nyx_core::local_setup::LocalModel>,
    config_dir: &Path,
) -> Result<Vec<String>, String> {
    let mut args = base_args_for(model, host, port, catalog, config_dir)?;
    args.extend(launch.to_args());
    Ok(args)
}

fn verify_model_before_launch(model: &Path) -> Result<(), String> {
    let catalog = autoconfig::catalog_model_for(model);
    if catalog.is_none()
        && model.is_file()
        && let Err(why) = nyx_core::gguf_scan::scan_file(model)
    {
        // Ollama's files are only ever read.
        if nyx_core::local_discover::ollama_blob_path(model) {
            return Err(why);
        }
        let root = nyx_core::model_registry::store::models_dir(&nyx_core::paths::config_dir());
        let qroot = if model.starts_with(&root) {
            root.as_path()
        } else {
            model.parent().unwrap_or(model)
        };
        let _ = nyx_core::gguf_scan::quarantine(model, qroot);
        return Err(why);
    }
    if let Some(row) = catalog
        && let Some(file) = row.template_file
    {
        nyx_core::local_setup::resolve_vetted_template(
            file,
            row.template_sha256,
            &nyx_core::paths::config_dir(),
        )?;
    }
    Ok(())
}

/// Where the server's load log goes, next to the binary (read for out-of-memory).
pub fn server_log_path(binary: &Path) -> PathBuf {
    binary.with_file_name("llama-server.log")
}

/// Keep this process's log readable even when a warm relaunch replaces
/// the public latest-log path. A separate read handle avoids disturbing the
/// child's write cursor; an atomic rename leaves the old open inode intact.
#[derive(Debug)]
struct LaunchLog {
    reader: Mutex<std::fs::File>,
    temp: Option<PathBuf>,
}

impl LaunchLog {
    fn text(&self) -> Option<String> {
        use std::io::{Read, Seek, SeekFrom};
        const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
        let mut file = self.reader.lock().ok()?;
        if file.metadata().ok()?.len() > MAX_LOG_BYTES {
            return None; // Not enough evidence to attribute a backend.
        }
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut bytes = Vec::new();
        (&mut *file)
            .take(MAX_LOG_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() as u64 <= MAX_LOG_BYTES).then(|| String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Drop for LaunchLog {
    fn drop(&mut self) {
        if let Some(path) = &self.temp {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn launch_log(binary: &Path, port: u16) -> (Stdio, Option<LaunchLog>) {
    let latest = server_log_path(binary);
    let temp = latest.with_extension(format!("{port}-{}.tmp", unix_ms()));
    let Ok(writer) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
    else {
        return (Stdio::null(), None);
    };
    let reader = std::fs::File::open(&temp).ok();
    let temp = if std::fs::rename(&temp, &latest).is_ok() {
        None
    } else {
        Some(temp)
    };
    (
        Stdio::from(writer),
        reader.map(|r| LaunchLog {
            reader: Mutex::new(r),
            temp,
        }),
    )
}

fn llama_command(binary: &Path, args: &[String], token: &str) -> Command {
    let mut cmd = nyx_core::proc_util::command(binary);
    // llama-server reads this from its child environment, not the process list.
    cmd.args(args).env("LLAMA_API_KEY", token);
    cmd
}

/// The flags one start passes: the planned launch, else the one-shot
/// defaults, with every GPU left out when `bare_cpu`.
fn spawn_args(
    model: &Path,
    host: &str,
    port: u16,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
) -> Vec<String> {
    match launch {
        Some(l) => llama_args_with_launch(model, host, port, l),
        None => {
            let mut a = llama_args(model, host, port);
            if bare_cpu {
                a.extend(CPU_ONLY_ARGS.iter().map(|s| s.to_string()));
            }
            a
        }
    }
}

thread_local! {
    /// The small model's room in the router preset this thread just built.
    static POOL_PLAN: std::cell::Cell<Option<super::local_resident::Slice>> =
        const { std::cell::Cell::new(None) };
}

/// Tokens of the servers carrying a small pooled model.
static POOLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(super) fn pooled(token: &str) -> bool {
    POOLED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|t| t == token)
}

/// The pooled server's endpoint for its small model, held busy.
pub(super) fn small_endpoint() -> Option<(String, String, Busy)> {
    if STOP_PENDING.load(Ordering::SeqCst) || !super::local::toggle_on() {
        return None;
    }
    let slot = global_slot().try_lock().ok()?;
    let side = slot.as_ref().filter(|s| s._pool.is_some() && s.alive())?;
    Some((side.base_url(), side.token.clone(), side.busy()))
}

/// Choose router-mode or single-model launch arguments and return `(args, routed, embed)`.
#[allow(clippy::too_many_arguments)]
fn select_launch_args(
    binary: &Path,
    model: &Path,
    host: &str,
    port: u16,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    router_ok: bool,
    help: &str,
) -> (Vec<String>, bool, Option<EmbedSlot>) {
    // A vision projector rides in the launch (`launch.projector`), planned
    // and counted for a picture turn: it is never picked up from the folder,
    // where another model's projector may sit.
    let models_dir = super::local_preset::models_dir_for(model);
    let mut preset =
        super::local_preset::RouterPreset::from_sidecar_plan(model, launch, models_dir);
    POOL_PLAN.with(|p| p.set(None));
    let can_route = router_ok
        && !bare_cpu
        && super::local_preset::supports_router_mode(help)
        && launch.is_none_or(super::local_preset::can_preserve_placement);
    let use_router = can_route && preset.models.len() > 1;
    if use_router {
        preset.configure_coload(launch, autoconfig::free_now(), help);
    }
    let pooled =
        can_route && launch.is_some_and(|l| super::local_pool::plan_here(&mut preset, l, help));
    if use_router || pooled {
        let preset_path = binary.with_file_name("llama-models-preset.ini");
        if let Ok(written) = preset.write_to(&preset_path) {
            POOL_PLAN.with(|p| p.set(preset.small_slot()));
            return (
                super::local_preset::llama_router_args(&written, host, port, preset.models_max),
                true,
                preset.embed_slot(),
            );
        }
    }
    (spawn_args(model, host, port, launch, bare_cpu), false, None)
}

/// Per-launch child environment variables (HIP device pinning and Windows
/// ROCm SSD-table hints).
pub fn apply_launch_env(cmd: &mut Command, launch: Option<&LaunchArgs>, windows: bool) {
    if launch.is_some_and(LaunchArgs::runs_on_cpu) {
        super::local_flags::clear_gpu_env(cmd);
        return;
    }
    if let Some(l) = launch {
        if let Some(p) = autoconfig::profile() {
            cmd.envs(super::local_flags::hip_visible_env(
                l.backend,
                &p.gpus,
                |k| std::env::var_os(k).is_some(),
            ));
        }
        cmd.envs(super::local_flags::rocm_table_env_for(
            windows,
            l.backend,
            l.rocm_table || l.ple.is_some(),
        ));
    }
}

/// Spawns llama-server. Router mode (one server for the chat and embedding
/// models) is used when `router_ok`, the engine has it and there is more than
/// one model; the `bool` says whether it was, and the [`EmbedSlot`] is the
/// preset's embeddings model when router mode succeeded.
#[allow(clippy::too_many_arguments)]
fn spawn_llama(
    binary: &Path,
    model: &Path,
    host: &str,
    port: u16,
    token: &str,
    launch: Option<&LaunchArgs>,
    bare_cpu: bool,
    router_ok: bool,
) -> Result<(Child, bool, Option<EmbedSlot>, Option<LaunchLog>), String> {
    if !is_loopback_host(host) {
        return Err(format!("local model server must bind loopback, not {host}"));
    }
    // Only the known server name — env overrides must still be llama-server.
    let name = binary.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name != llama_server_name() {
        return Err(format!(
            "local model binary must be named {}, not {name}",
            llama_server_name()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(binary)
            .map_err(|e| format!("local model binary: {e}"))?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(format!(
                "local model binary is not executable: {}",
                binary.display()
            ));
        }
    }
    verify_model_before_launch(model)?;
    let help = super::local_flags::help_text(binary);
    let (mut args, use_router, embed) = select_launch_args(
        binary, model, host, port, launch, bare_cpu, router_ok, &help,
    );
    // Tool-call grammar needs --jinja; keep it only when this build lists it.
    let options = super::local_flags::parse_options(&help);
    super::local_worker::apply_tool_grammar(&mut args, &options);
    // A planned launch can save and restore its KV cache (see `local_kv`),
    // and a cold one wholly on the GPU with RAM short skips the page cache.
    if let Some(l) = launch {
        let file_mb = nyx_core::gguf::model_bytes(model) / (1024 * 1024);
        let facts = super::local_warm::LoadFacts {
            whole_on_gpu: l.whole_on_gpu(),
            mlock: l.load_mode() == super::local_load::LoadMode::Locked,
            file_mb,
            free_ram_mb: autoconfig::free_now().ram_free_mb,
            cached_pct: super::local_warm::resident_pct(model),
            engine_dio: super::local_load::offers_mode(&help, "dio"),
        };
        if l.ple.is_none() && super::local_warm::direct_load(facts) {
            super::local_load::set_mode(&mut args, "dio");
        }
        let options = super::local_flags::engine_options(binary);
        if let Some(dir) = super::local_kv::spawn_dir(&options) {
            args.extend([
                super::local_kv::FLAG.to_string(),
                dir.to_string_lossy().into_owned(),
            ]);
        }
    }
    super::local_load::fit_to_build(&mut args, &options);
    let device_pin = autoconfig::pin_launch(binary, &mut args, launch, bare_cpu, &options);
    let cpu = bare_cpu || launch.is_some_and(LaunchArgs::runs_on_cpu);
    if cpu {
        if use_router {
            if let Some(path) = args
                .windows(2)
                .find(|w| w[0] == "--models-preset")
                .map(|w| PathBuf::from(&w[1]))
            {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("could not read the model preset: {e}"))?;
                std::fs::write(&path, super::local_flags::cpu_preset(&text))
                    .map_err(|e| format!("could not write the model preset: {e}"))?;
            }
        } else {
            args = super::local_flags::cpu_args(&args);
        }
    } else if !use_router && !options.contains("--fit") {
        // Older engines without --fit place layers exactly as -ngl says.
        let mut i = 0;
        while i + 1 < args.len() {
            if args[i] == "--fit" && args[i + 1] == "off" {
                args.drain(i..i + 2);
            } else {
                i += 1;
            }
        }
    }
    super::local_metrics::enable(&mut args, &options);
    // The load log names out-of-memory failures; without a file it is dropped.
    let (log, launch_log) = launch_log(binary, port);
    let mut cmd = llama_command(binary, &args, token);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    nyx_core::proc_util::hide_windows_console(&mut cmd);
    let run = launch.map(|l| l.run.clone()).unwrap_or_default();
    cmd.envs(run.env());
    cmd.envs(super::local_warm::cache_env(|k| {
        std::env::var_os(k).is_some()
    }));
    apply_launch_env(&mut cmd, launch, cfg!(target_os = "windows"));
    device_pin.apply(&mut cmd);
    super::local_engine_ab::apply_env(&mut cmd, binary);
    if cpu {
        super::local_flags::clear_gpu_env(&mut cmd);
    }
    if run.low_priority {
        super::local_flags::below_normal(&mut cmd);
    }
    super::local_diag::note_launch(&cmd);
    // Tied to the app, so a killed app doesn't leave it holding GPU memory.
    let (child, managed) = safety::launch(cmd, binary, host, port, token)?;
    managed.set_routed(use_router);
    if run.low_priority {
        super::local_flags::lower_priority(child.id());
    }
    Ok((child, use_router, embed, launch_log))
}

#[cfg(all(test, unix))]
pub(crate) fn spawn_and_wait_for_test(
    binary: &Path,
    model: &Path,
    launch: Option<&LaunchArgs>,
    router_ok: bool,
) -> bool {
    let (mut child, _, _, _) = spawn_llama(
        binary,
        model,
        "127.0.0.1",
        18080,
        "test-token",
        launch,
        false,
        router_ok,
    )
    .unwrap();
    child.wait().unwrap().success()
}

/// What [`Sidecar::wait_healthy`] says when the engine exits while loading.
pub const DIED: &str = "local model server stopped before it was ready";

/// Most characters of a log line quoted in a start error.
const LOG_LINE_CHARS: usize = 160;

fn clip_line(line: &str) -> String {
    let line = line.trim();
    match line.char_indices().nth(LOG_LINE_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_string(),
    }
}

/// The first log line holding any of `keys` (lowercase), clipped.
fn log_line(log: &str, keys: &[&str]) -> Option<String> {
    log.lines()
        .find(|l| {
            let l = l.to_ascii_lowercase();
            keys.iter().any(|k| l.contains(k))
        })
        .map(clip_line)
}

/// GPU backends the engine's log says it couldn't load, each with the
/// loader's reason: ggml logs `failed to load …ggml-hip.dll: <why>` and then
/// serves on the CPU, so the start looks healthy.
pub fn unloaded_backends(log: &str) -> Vec<(Backend, String)> {
    let mut out: Vec<(Backend, String)> = Vec::new();
    for line in log.lines() {
        let Some((_, rest)) = line.split_once("failed to load ") else {
            continue;
        };
        let (path, why) = rest.split_once(": ").unwrap_or((rest.trim(), ""));
        let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
        let lower = file.to_ascii_lowercase();
        if ![".dll", ".so", ".dylib"]
            .iter()
            .any(|ext| lower.contains(ext))
        {
            continue;
        }
        let Some(backend) = nyx_core::local_profile::engine_backends(&[file])
            .into_iter()
            .find(|b| *b != Backend::Cpu)
        else {
            continue;
        };
        let why = why.trim();
        let why = if why.is_empty() {
            format!("{file} didn't load")
        } else {
            clip_line(&format!("{file}: {why}"))
        };
        if !out.iter().any(|(b, _)| *b == backend) {
            out.push((backend, why));
        }
    }
    out
}

/// True when the recent server log shows active Tensile/shader/kernel
/// compilation during first load (and the server has not finished listening).
pub fn log_says_compiling_kernels(log: &str) -> bool {
    let lines: Vec<&str> = log
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.iter().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.contains("server is listening") || lower.contains("all slots are idle")
    }) {
        return false;
    }
    let start = lines.len().saturating_sub(40);
    lines[start..].iter().any(|line| {
        let lower = line.to_ascii_lowercase();
        if lower.contains("error:") || lower.contains("failed to load") {
            return false;
        }
        let tensile_active = lower.contains("tensile")
            && [
                "compil",
                "build",
                "loading",
                "generat",
                "cache",
                "init",
                "tensilelibrary",
            ]
            .iter()
            .any(|k| lower.contains(k));
        let hiprtc_compile = lower.contains("hiprtc") && lower.contains("compil");
        let generic_compile = [
            "compiling kernels",
            "compiling shaders",
            "compiling shader",
            "building shader",
            "compiling vulkan",
            "jit compiling",
        ]
        .iter()
        .any(|k| lower.contains(k));
        tensile_active || hiprtc_compile || generic_compile
    })
}

/// Read the latest `llama-server.log` for the engine under `config_dir`, if present.
pub fn latest_server_log(config_dir: &Path) -> String {
    resolve_paths(config_dir)
        .map(|p| p.binary)
        .or_else(|| find_binary(config_dir))
        .and_then(|b| std::fs::read_to_string(server_log_path(&b)).ok())
        .unwrap_or_default()
}

/// Non-blocking `(planned_backend, loaded_backend)` snapshot for the active
/// sidecar, or `(None, loaded_from_log)` when stopped.
pub fn backend_status(config_dir: &Path) -> (Option<Backend>, Option<Backend>) {
    if let Ok(slot) = global_slot().try_lock() {
        if let Some(side) = slot.as_ref() {
            let planned = side
                .launch
                .as_ref()
                .map(|l| {
                    if l.cpu_only || (!l.fit && l.ngl == 0) {
                        Backend::Cpu
                    } else {
                        l.backend
                    }
                })
                .or_else(|| side.bare_cpu.then_some(Backend::Cpu));
            let loaded = side
                .loaded_backend
                .try_lock()
                .ok()
                .and_then(|b| *b)
                .or_else(|| side.backend_from_log());
            return (planned, loaded);
        }
    }
    let log = latest_server_log(config_dir);
    (None, loaded_backend(&log, false))
}

/// Infer the loaded backend from actual positive *model weight buffers*,
/// not the list of libraries or the backend the planner wanted. Router mode
/// prefixes child stderr by port; scope to the latest chat child, never embed.
pub(crate) fn loaded_backend(log: &str, routed: bool) -> Option<Backend> {
    use std::collections::BTreeSet;
    let mut chat_port = None::<String>;
    let mut used = BTreeSet::new();
    let mut unknown = false;
    for line in log.lines() {
        if routed {
            if let Some(port) = line
                .split("spawning server instance with name=chat on port ")
                .nth(1)
                .and_then(|p| p.split_whitespace().next())
                .and_then(|p| p.parse::<u16>().ok())
            {
                chat_port = Some(port.to_string());
                used.clear();
                unknown = false;
                continue;
            }
            let Some(port) = chat_port.as_deref() else {
                continue;
            };
            if !line
                .split('[')
                .skip(1)
                .any(|entry| entry.split_once(']').is_some_and(|(p, _)| p.trim() == port))
            {
                continue;
            }
        }
        if !["load_tensors:", "llama_model_load:", "llama_model_loader:"]
            .iter()
            .any(|prefix| line.contains(prefix))
        {
            continue;
        }
        let Some((left, right)) = line.split_once(" model buffer size") else {
            continue;
        };
        let Some(mb) = right
            .split_once('=')
            .and_then(|(_, n)| n.split_whitespace().next())
            .and_then(|n| n.parse::<f64>().ok())
        else {
            continue;
        };
        if !mb.is_finite() || mb <= 0.0 {
            continue;
        }
        let name = left
            .split_whitespace()
            .last()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let backend = if name.starts_with("cpu") || name.contains("host") {
            Some(Backend::Cpu)
        } else if name.starts_with("rocm") || name.starts_with("hip") {
            Some(Backend::Rocm)
        } else if name.starts_with("cuda") {
            Some(Backend::Cuda)
        } else if name.starts_with("vulkan") {
            Some(Backend::Vulkan)
        } else if name.starts_with("metal") {
            Some(Backend::Metal)
        } else if name.starts_with("sycl") {
            Some(Backend::Sycl)
        } else {
            None
        };
        if let Some(b) = backend {
            used.insert(b);
        } else {
            unknown = true;
        }
    }
    if unknown {
        return None;
    }
    let gpu: Vec<_> = used
        .iter()
        .copied()
        .filter(|b| *b != Backend::Cpu)
        .collect();
    match gpu.as_slice() {
        [backend] => Some(*backend), // model may also have CPU-resident experts
        [] if used.contains(&Backend::Cpu) => Some(Backend::Cpu),
        _ => None,
    }
}

/// Only a current, identified sidecar can establish the attribution for a
/// reply or bench. Never use a guessed backend or a different child's log.
pub(crate) fn confirm_loaded_backend(token: &str) -> Option<Backend> {
    let slot = global_slot().lock().ok()?;
    let side = slot.as_ref().filter(|s| s.token == token)?;
    side.verify_backend()
}

/// A managed parent can be healthy before it first loads its chat child.
/// A definitive allocation failure from that child retires the trial even
/// when the failure happened during the first serving request rather than
/// parent startup. A later safe-boundary restart reuses the prior profile.
pub(super) fn note_lazy_chat_allocation_failure(token: &str) {
    let Ok(slot) = global_slot().lock() else {
        return;
    };
    let Some(side) = slot.as_ref().filter(|s| s.routed && s.token == token) else {
        return;
    };
    let (Some(launch), Some(dir)) = (side.launch.as_ref(), autoconfig::tune_dir()) else {
        return;
    };
    if !chat_allocation_failed(&side.log_text(), true) {
        return;
    }
    let trial = launch
        .run
        .tune
        .as_deref()
        .filter(|t| t.routed == side.lazy());
    if trial.is_some_and(|tag| super::local_tune::failed_allocation(&dir, tag)) {
        side.failed_chat_allocation.store(true, Ordering::SeqCst);
        super::local_tune::clear_for(token);
        drop(slot);
        local_gov::request_restart();
    } else if let Some(p) = autoconfig::launch_profile() {
        // No trial to take back: the plan itself doesn't fit.
        let bytes = nyx_core::gguf::model_bytes(&side.model);
        let key = autoconfig::tune_key(&side.model, bytes, &p, launch.backend);
        let host = super::local_oom::OomReport::parse(&side.log_text()).host;
        super::local_oom::failed_after(&side.model, launch, &key, &dir, false, host);
    }
}

/// A running server that died out of memory offers the same fixes as a
/// start that did.
fn note_dead_out_of_memory(side: &Sidecar) {
    let log = side.log_text();
    if !chat_allocation_failed(&log, side.routed) {
        return;
    }
    let host = super::local_oom::OomReport::parse(&log).host;
    match (
        side.launch.as_ref(),
        autoconfig::tune_dir(),
        autoconfig::launch_profile(),
    ) {
        (Some(launch), Some(dir), Some(p)) => {
            let bytes = nyx_core::gguf::model_bytes(&side.model);
            let key = autoconfig::tune_key(&side.model, bytes, &p, launch.backend);
            super::local_oom::failed_after(&side.model, launch, &key, &dir, false, host);
        }
        _ => super::local_oom::too_big(&side.model),
    }
}

/// Reads already-confirmed attribution without causing a hardware/log probe.
pub(crate) fn active_loaded_backend() -> Option<Backend> {
    let s = global_slot().try_lock().ok()?;
    let side = s.as_ref()?;
    *side.loaded_backend.lock().ok()?
}

/// Verified build/backend snapshot for the current process, with no probe.
pub(crate) fn active_bench_engine() -> Option<(super::local_bench::ManagedBenchEngine, Backend)> {
    let slot = global_slot().try_lock().ok()?;
    let side = slot.as_ref().filter(|side| side.alive())?;
    let backend = (*side.loaded_backend.lock().ok()?)?;
    Some((side.bench_engine.clone()?, backend))
}

/// Why the engine died while loading, from its log and exit, in words a
/// person can act on. `None` when neither says anything.
pub fn death_reason(log: &str, status: Option<std::process::ExitStatus>) -> Option<String> {
    if autoconfig::oom_in_log(log) {
        return Some("it ran out of memory loading the model".into());
    }
    if let Some(line) = log_line(log, &["unknown model architecture"]) {
        return Some(format!(
            "this engine is too old for the model ({line}). Get engine in Settings → Local AI updates it"
        ));
    }
    if let Some(line) = log_line(
        log,
        &[
            "address already in use",
            "couldn't bind",
            "failed to bind",
            "bind failed",
        ],
    ) {
        return Some(format!("its port was taken ({line})"));
    }
    if let Some(line) = log_line(
        log,
        &[
            "invalid argument",
            "unknown argument",
            "unrecognized option",
            "unknown option",
            "error while handling argument",
        ],
    ) {
        return Some(format!("it refused how it was started ({line})"));
    }
    // Prefer an explicit GPU error; otherwise the last GPU initialization
    // line names the backend that was starting when the engine died.
    let gpu_error = log.lines().find(|l| {
        let l = l.to_ascii_lowercase();
        ["hip", "rocblas", "rocm", "cuda", "vulkan", "vk::"]
            .iter()
            .any(|k| l.contains(k))
            && ["error", "fail", "abort", "lost", "crash"]
                .iter()
                .any(|k| l.contains(k))
    });
    if let Some(line) = gpu_error.map(clip_line) {
        let l = line.to_ascii_lowercase();
        let backend = if l.contains("hip") || l.contains("roc") {
            "ROCm"
        } else if l.contains("cuda") {
            "CUDA"
        } else {
            "Vulkan"
        };
        return Some(format!("the {backend} GPU backend failed ({line})"));
    }
    if let Some(line) = log_line(
        log,
        &[
            "failed to load model",
            "error loading model",
            "gguf_init",
            "invalid magic",
            "failed to open",
            "no such file",
        ],
    ) {
        return Some(format!("it couldn't load the model file ({line})"));
    }
    let last = log
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(clip_line);
    let how = status.and_then(exit_words);
    if let Some((backend, line)) = log.lines().rev().find_map(|l| gpu_init(l).map(|b| (b, l))) {
        let init = clip_line(line);
        return Some(match how {
            Some(how) => format!("the {} GPU backend failed: {how} ({init})", backend.label()),
            None => format!("the {} GPU backend failed ({init})", backend.label()),
        });
    }
    match (how, last) {
        (Some(how), Some(last)) => Some(format!("{how} (last log line: {last})")),
        (Some(how), None) => Some(how),
        (None, Some(last)) => Some(format!("it exited (last log line: {last})")),
        (None, None) => None,
    }
}

/// The GPU backend a log line says the engine initialized.
fn gpu_init(line: &str) -> Option<Backend> {
    let l = line.to_ascii_lowercase();
    let init = [
        "init",
        "found ",
        "loaded ",
        "loading ",
        "using device",
        "using ",
        "device ",
        "devices",
    ]
    .iter()
    .any(|k| l.contains(k));
    if !init {
        return None;
    }
    if l.contains("rocm") || l.contains("ggml-hip") || l.contains("ggml_hip") || l.contains("hip ")
    {
        Some(Backend::Rocm)
    } else if l.contains("cuda") {
        Some(Backend::Cuda)
    } else if l.contains("vulkan") || l.contains("ggml_vk") {
        Some(Backend::Vulkan)
    } else {
        None
    }
}

/// A process end in words: a crash signal or an exit code.
fn exit_words(status: std::process::ExitStatus) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return Some(match sig {
                4 => "it crashed: this processor lacks an instruction the engine was built for (illegal instruction)".into(),
                6 => "it crashed (aborted)".into(),
                9 => "it was killed (SIGKILL), often by the system running out of memory".into(),
                11 => "it crashed (segmentation fault)".into(),
                other => format!("it was stopped by signal {other}"),
            });
        }
    }
    status
        .code()
        .map(|code| format!("it exited with code {code}"))
}

/// Appended to the one-shot defaults to keep the engine off every GPU.
const CPU_ONLY_ARGS: [&str; 4] = ["-ngl", "0", "--device", "none"];

/// The engine stopped while it loaded, rather than taking too long.
fn engine_died(err: &str) -> bool {
    err.contains(DIED)
}

/// Whether a failed start should be tried again with every GPU left out: the
/// engine died while loading (a GPU driver or backend crash, not a slow load
/// or out-of-memory) and this launch could still reach a GPU.
pub fn retry_on_cpu(err: &str, log: &str, launch: Option<&LaunchArgs>, bare_cpu: bool) -> bool {
    let died = engine_died(err);
    let on_gpu = match launch {
        Some(l) => !l.cpu_only && !l.fit,
        None => !bare_cpu,
    };
    died && on_gpu && !autoconfig::oom_in_log(log)
}

/// Start llama-server on a fresh loopback port, on the engine this computer's
/// comparison picked (see [`super::local_engine_ab`]).
pub fn start(paths: &SidecarPaths) -> Result<Sidecar, String> {
    super::local_engine_ab::start_on_pick(paths, start_engine).inspect_err(|e| {
        if e.starts_with(autoconfig::NO_FIT) {
            super::local_oom::too_big(&paths.model);
        }
    })
}

/// [`start`] on exactly the engine in `paths`.
pub(super) fn start_engine(paths: &SidecarPaths) -> Result<Sidecar, String> {
    #[cfg(test)]
    if let Some(started) = replay::start(paths, false) {
        return started;
    }
    let mut planned = autoconfig::launch_for(&paths.binary, &paths.model)?;
    // The one-shot defaults never load a drafter: before the hardware read
    // is done, read it here and plan again.
    if planned.is_none() && autoconfig::profile().is_none() && crate::device::read_now() {
        planned = autoconfig::launch_for(&paths.binary, &paths.model)?;
    }
    start_planned(paths, planned)
}

/// [`start_engine`] with the planned launch adjusted by `adjust`.
pub(super) fn start_with(
    paths: &SidecarPaths,
    adjust: impl FnOnce(LaunchArgs) -> LaunchArgs,
) -> Result<Sidecar, String> {
    let planned = autoconfig::launch_for(&paths.binary, &paths.model)?
        .map(|(args, key, dir)| (adjust(args), key, dir));
    start_planned(paths, planned)
}

/// [`start`] with the model's vision projector beside it and its drafter.
/// `Err` when the projector isn't on disk or the three don't fit (see
/// [`autoconfig::vision_launch_with`]); a start the projector stops runs
/// without it.
pub fn start_vision(paths: &SidecarPaths) -> Result<Sidecar, String> {
    super::local_engine_ab::start_on_pick(paths, start_vision_engine)
}

fn start_vision_engine(paths: &SidecarPaths) -> Result<Sidecar, String> {
    #[cfg(test)]
    if let Some(started) = replay::start(paths, true) {
        return started;
    }
    if autoconfig::profile().is_none() {
        crate::device::read_now();
    }
    match autoconfig::vision_launch_with(&paths.binary, &paths.model, None)? {
        Some(planned) => start_planned(paths, Some(planned)),
        None => Err(autoconfig::VISION_UNPLANNED.into()),
    }
}

/// Bytes a start reads off the disk: the model, and the drafter file and
/// vision projector the launch loads beside it.
fn load_bytes(model: &Path, launch: Option<&LaunchArgs>) -> u64 {
    let len = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
    let drafter = launch
        .and_then(|l| l.draft.as_ref()?.model.as_deref())
        .map_or(0, nyx_core::gguf::model_bytes);
    let projector = launch
        .and_then(|l| l.projector.as_ref())
        .map_or(0, |v| len(&v.file));
    nyx_core::gguf::model_bytes(model) + drafter + projector
}

/// What a retry after running out of memory changed, for the health log.
fn oom_step(prev: &LaunchArgs, next: &LaunchArgs, attempt: u8) -> String {
    let place = |l: &LaunchArgs| {
        if l.fit {
            return format!("engine-fitted layers, context {}", l.ctx);
        }
        let experts = l
            .n_cpu_moe
            .map(|n| format!(", {n} layers' experts in RAM"))
            .unwrap_or_default();
        let (ngl, all) = (l.ngl, l.all_layers);
        format!("{ngl}/{all} layers on the GPU{experts}, context {}", l.ctx)
    };
    format!("retry {attempt}: {} -> {}", place(prev), place(next))
}

/// The error for a start planned as `prev` that ran out of memory;
/// `smaller` names a model to try instead, or is empty.
fn oom_error(prev: &LaunchArgs, smaller: &str) -> String {
    let how = if prev.draft.is_some() {
        "with its draft model"
    } else {
        "even with fewer GPU layers"
    };
    format!("{OUT_OF_MEMORY} {how}.{smaller}")
}

#[cfg(test)]
type TestStartHook = Box<dyn FnMut(&SidecarPaths) -> Result<Sidecar, String> + Send>;
#[cfg(test)]
static TEST_START_HOOK: Mutex<Option<TestStartHook>> = Mutex::new(None);

#[cfg(test)]
pub(crate) struct TestStartGuard;

#[cfg(test)]
impl Drop for TestStartGuard {
    fn drop(&mut self) {
        *TEST_START_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
pub(crate) fn set_test_start_hook(hook: TestStartHook) -> TestStartGuard {
    *TEST_START_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = Some(hook);
    TestStartGuard
}

/// For preset mode, an embedding child may fail independently. Only the
/// latest chat child's own log can reject its tuning arm.
fn chat_allocation_failed(log: &str, routed: bool) -> bool {
    if !routed {
        return autoconfig::oom_in_log(log);
    }
    let mut chat_port = None;
    let mut failed = false;
    for line in log.lines() {
        if let Some(port) = line
            .split("spawning server instance with name=chat on port ")
            .nth(1)
            .and_then(|p| p.split_whitespace().next())
            .and_then(|p| p.parse::<u16>().ok())
        {
            chat_port = Some(port.to_string());
            failed = false;
        } else if chat_port.as_deref().is_some_and(|port| {
            line.split('[')
                .skip(1)
                .any(|entry| entry.split_once(']').is_some_and(|(p, _)| p.trim() == port))
        }) && autoconfig::oom_in_log(line)
        {
            failed = true;
        }
    }
    failed
}

/// [`start`] with the launch already planned (a warm relaunch plans it as a
/// fresh start would, while the old server still holds its memory).
fn start_planned(
    paths: &SidecarPaths,
    planned: Option<autoconfig::Planned>,
) -> Result<Sidecar, String> {
    let _vram = nyx_core::local_governor::VRAM.enter_model(true)?;
    #[cfg(test)]
    {
        let res = TEST_START_HOOK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map(|hook| hook(paths));
        if let Some(res) = res {
            return res;
        }
    }
    if !paths.binary.is_file() {
        return Err(format!(
            "local model binary missing: {}. In Settings, turn on Local AI or use Get engine to download it.",
            paths.binary.display()
        ));
    }
    if !paths.model.is_file() {
        return Err(format!(
            "local model file missing: {}",
            paths.model.display()
        ));
    }
    verify_model_before_launch(&paths.model)?;
    safety::cleanup_orphans();
    let host = "127.0.0.1".to_string();
    autoconfig::clear_resident();
    let mut launch = planned.as_ref().map(|(l, _, _)| l.clone());
    let idle = super::local_perf::current_defaults().idle_unload_secs;
    let mut attempt: u8 = 0;
    // A game holds the GPU: the one-shot defaults would offload every layer,
    // so they start on the CPU (a planned launch already did, see
    // `autoconfig::gaming_launch`).
    let mut bare_cpu = launch.is_none() && local_gov::gpu_contended();
    // L30: preflight free VRAM/RAM check before spawning llama-server so we
    // adjust offload or refuse cleanly when another app holds GPU/system memory.
    let preflight_free = autoconfig::free_now();
    if preflight_free.vram_free_mb.is_some() || preflight_free.ram_free_mb.is_some() {
        let unified = autoconfig::profile().is_some_and(|p| p.device_plan().unified());
        let need = super::local_resident::estimate_launch_mem(
            &paths.model,
            launch.as_ref(),
            bare_cpu,
            unified,
        );
        match super::local_resident::preflight_launch(
            need,
            preflight_free.vram_free_mb,
            preflight_free.ram_free_mb,
            unified,
            true,
        ) {
            super::local_resident::PreflightDecision::Admit => {}
            super::local_resident::PreflightDecision::Adjust {
                target_vram_mb,
                fallback_cpu,
                reason,
            } => {
                health::log("preflight_adjust", Some(&reason));
                if fallback_cpu {
                    match launch.as_ref() {
                        Some(l) => launch = Some(autoconfig::on_cpu(l)),
                        None => bare_cpu = true,
                    }
                } else if target_vram_mb > 0 {
                    let tightened = autoconfig::FreeNow {
                        vram_free_mb: Some(target_vram_mb),
                        ram_free_mb: preflight_free.ram_free_mb,
                    };
                    // A picture launch keeps its projector when the smaller
                    // plan still has room for it, and reads no pictures else.
                    let seeing = launch
                        .as_ref()
                        .filter(|l| l.projector.is_some())
                        .and_then(|_| {
                            autoconfig::vision_launch_with(
                                &paths.binary,
                                &paths.model,
                                Some(tightened),
                            )
                            .ok()
                            .flatten()
                        });
                    let adjusted = match seeing {
                        Some(p) => Ok(Some(p)),
                        None => {
                            autoconfig::launch_with(&paths.binary, &paths.model, Some(tightened))
                        }
                    };
                    if let Ok(Some((adjusted, _, _))) = adjusted {
                        launch = Some(adjusted);
                    }
                }
            }
            super::local_resident::PreflightDecision::Refuse { reason, .. } => {
                health::log("preflight_refused", Some(&reason));
                match (launch.as_ref(), planned.as_ref()) {
                    (Some(l), Some((_, key, dir))) => {
                        super::local_oom::failed_after(&paths.model, l, key, dir, false, true);
                    }
                    _ => super::local_oom::too_big(&paths.model),
                }
                return Err(reason);
            }
        }
    }
    let warm_cfg_dir = autoconfig::tune_dir()
        .and_then(|d| d.parent().map(Path::to_path_buf))
        .unwrap_or_else(crate::perm::app_config_dir);
    let engine_build = nyx_core::runtime_download::installed_build(&warm_cfg_dir);
    // The first start's error, kept when the CPU retry fails too.
    let mut gpu_err: Option<String> = None;
    // The backend that start used, for the record kept when the CPU ran.
    let mut gpu_backend: Option<Backend> = None;
    // The drafter came off after it stopped a start (see below).
    let mut dropped_draft = false;
    // `after_oom` shed the drafter for this launch only.
    let mut shed_draft_oom = false;
    // Whether the projector alone kept the last start from running (see
    // below).
    let mut blame = ProjectorBlame::default();
    // Router mode is tried first; a start it stops runs as one model.
    let mut router_ok = true;
    let mut retry = false;
    let mut conflicted_ports: Vec<u16> = Vec::new();
    let mut vulkan_tried = false;
    // GPU backends that failed during this start, remembered once a fallback
    // server is up.
    let mut failed_backends: Vec<(Backend, String)> = Vec::new();
    let mut first_gpu_failure: Option<String> = None;
    loop {
        // A fallback may change the engine mode, the drafter, memory layout
        // or placement. It is a safety recovery, not a trial of the arm.
        if retry && let Some(l) = launch.as_mut() {
            l.run.tune = None;
        }
        retry = true;
        let active_backend = match launch.as_ref() {
            Some(l) if l.cpu_only || (!l.fit && l.ngl == 0) => Some(Backend::Cpu),
            Some(l) => Some(l.backend),
            None if bare_cpu => Some(Backend::Cpu),
            None => None,
        };
        let first_load = active_backend.is_some_and(|b| {
            super::local_warm::is_first_load_backend(&warm_cfg_dir, b, engine_build)
        });
        let wait = health_timeout_for(
            load_bytes(&paths.model, launch.as_ref()),
            active_backend,
            first_load,
        );
        let port = safety::choose_port(&host, &conflicted_ports)?;
        let token = random_token();
        let bench_engine = super::local_bench::ManagedBenchEngine::capture(&paths.binary);
        let (child, routed, embed, launch_log) = spawn_llama(
            &paths.binary,
            &paths.model,
            &host,
            port,
            &token,
            launch.as_ref(),
            bare_cpu,
            router_ok,
        )?;
        let mut side = Sidecar {
            child: Mutex::new(child),
            host: host.clone(),
            port,
            token,
            binary: paths.binary.clone(),
            model: paths.model.clone(),
            _embed_hold: embed
                .as_ref()
                .and_then(|e| e.room.as_ref().ok())
                .map(|slice| super::local_resident::hold_slice(*slice)),
            embed,
            _pool: POOL_PLAN
                .with(|p| p.take())
                .filter(|_| routed)
                .map(super::local_resident::hold_slice),
            routed,
            launch_log,
            loaded_backend: Mutex::new(None),
            failed_chat_allocation: AtomicBool::new(false),
            bench_engine,
            restarts: AtomicU64::new(0),
            last_used_secs: AtomicU64::new(unix_secs()),
            idle_unload_secs: idle,
            launch: launch.clone(),
            bare_cpu,
            thinking: Default::default(),
            stand_in: None,
            refused: Default::default(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            health_timeout: wait,
            managed: None,
        };
        side.managed = safety::find(&side.token);
        if let Some(m) = &side.managed {
            m.set_in_flight(side.in_flight.clone());
        }
        let err = match side
            .wait_healthy()
            .and_then(|()| side.preload_pooled_chat())
        {
            Ok(()) => {
                let start_log = side.log_text();
                // A healthy server can still have loaded the model on the
                // CPU. Never serve it as the GPU start that was planned.
                if let Some((failed, why)) =
                    gpu::mismatch(launch.as_ref(), bare_cpu, &start_log, routed)
                {
                    side.stop();
                    drop(side);
                    health::log("gpu_backend_unloaded", Some(&why));
                    if let Some((_, key, dir)) = planned.as_ref()
                        && loaded_backend(&start_log, routed) == Some(Backend::Cpu)
                    {
                        let whole = unloaded_backends(&start_log)
                            .iter()
                            .any(|(b, _)| *b == failed);
                        autoconfig::relabel_cpu_tuning(dir, key, failed, whole);
                    }
                    failed_backends.push((failed, why.clone()));
                    first_gpu_failure.get_or_insert_with(|| why.clone());
                    vulkan_tried |= failed == Backend::Vulkan;
                    let vulkan_failed = unloaded_backends(&start_log)
                        .iter()
                        .any(|(b, _)| *b == Backend::Vulkan);
                    if !vulkan_tried
                        && !vulkan_failed
                        && let Some(l) = launch.as_ref()
                        && autoconfig::vulkan_available(&paths.binary)
                    {
                        vulkan_tried = true;
                        health::log("vulkan_fallback", Some(&why));
                        launch = Some(autoconfig::on_vulkan(l, &paths.binary));
                    } else {
                        gpu_err = Some(first_gpu_failure.clone().unwrap_or(why));
                        gpu_backend = Some(failed);
                        match launch.as_ref() {
                            Some(l) => launch = Some(autoconfig::on_cpu(l)),
                            None => bare_cpu = true,
                        }
                    }
                    continue;
                }
                if let Some(Err(why)) = side.embed.as_ref().map(|e| e.room.as_ref()) {
                    health::log("embed_off", Some(why));
                }
                // Free VRAM with the model loaded: the governor's drop baseline.
                autoconfig::mark_resident();
                // The router sizes local turns by the context this server
                // really has, not a fixed default.
                if let Some(l) = launch.as_ref() {
                    autoconfig::note_started(l);
                    super::local::set_ctx_cap(u64::from(l.ctx));
                    // When Ollama is up, prefer its effective num_ctx (Modelfile
                    // or GGUF), never above this server's window.
                    let _ = super::local::probe_ollama_num_ctx(None, Some(u64::from(l.ctx)));
                } else {
                    let _ = super::local::probe_ollama_num_ctx(None, None);
                }
                side.thinking = super::local_effort::fetch_thinking(
                    &side.host,
                    side.port,
                    &side.token,
                    super::local_effort::PROPS_TIMEOUT,
                );
                if let Some(why) = gpu_err.as_deref() {
                    health::log("gpu_fallback", Some(why));
                    if let (Some(b), Some(p)) = (gpu_backend, autoconfig::launch_profile()) {
                        let why: String = why.chars().take(200).collect();
                        autoconfig::note_backend_failed(&p, b, &why);
                    }
                }
                if let Some(p) = autoconfig::launch_profile() {
                    for (b, why) in &failed_backends {
                        let why: String = why.chars().take(200).collect();
                        autoconfig::note_backend_failed(&p, *b, &why);
                    }
                }
                if gpu_err.is_none() {
                    // An optional backend that didn't load doesn't affect a
                    // model that loaded on its planned backend.
                    let log = side.log_text();
                    for (b, why) in unloaded_backends(&log) {
                        health::log("gpu_backend_unloaded", Some(&why));
                        if let Some(p) = autoconfig::launch_profile() {
                            autoconfig::note_backend_failed(&p, b, &why);
                        }
                    }
                }
                let on_cpu = match launch.as_ref() {
                    Some(l) => l.cpu_only || l.backend == Backend::Cpu || (!l.fit && l.ngl == 0),
                    None => bare_cpu,
                };
                if let Some(why) = first_gpu_failure.as_deref().or(gpu_err.as_deref()) {
                    let cpu = on_cpu || side.backend_from_log() == Some(Backend::Cpu);
                    gpu::publish(!cpu, why);
                } else if on_cpu {
                    match gpu::remembered_failure(launch.as_ref()) {
                        Some(why) => gpu::publish(false, &why),
                        None => gpu::clear(),
                    }
                } else if let Some(l) = launch.as_ref()
                    && l.backend == Backend::Vulkan
                    && let Some(why) = gpu::remembered_failure(Some(&autoconfig::on_cpu(l)))
                {
                    // A later start planned on Vulkan because the preferred
                    // backend failed earlier.
                    gpu::publish(true, &why);
                } else if let Some(l) = launch.as_ref()
                    && autoconfig::is_partial_cpu(l)
                    // Now, or on the earlier start this one is capped to.
                    && (attempt > 0
                        || planned.as_ref().is_some_and(|(_, key, dir)| {
                            autoconfig::load_tuned(dir)
                                .get(key)
                                .is_some_and(|t| t.ngl == l.ngl)
                        }))
                {
                    gpu::publish_partial_cpu(l);
                } else {
                    gpu::clear();
                }
                if dropped_draft {
                    super::local_spec::draft_broke_start();
                } else if shed_draft_oom {
                    super::local_spec::draft_shed_for_memory();
                }
                // The same launch ran without the projector, so this engine
                // won't load it with this model (beside its drafter, when it
                // has one): vision leaves the model alone until the engine
                // changes.
                if blame.ran() {
                    super::local_vision::note_refused(&paths.binary, &paths.model);
                }
                // A healthy router parent alone says nothing about
                // whether its lazily loaded chat child fits, either as the
                // original plan or as a safety fallback.
                if !side.lazy() {
                    super::local_oom::ran(&paths.model);
                }
                if !side.lazy()
                    && let (Some(l), Some((original, key, dir))) =
                        (launch.as_ref(), planned.as_ref())
                {
                    let backend_of = |a: &LaunchArgs| {
                        if a.cpu_only || (!a.fit && a.ngl == 0) {
                            Backend::Cpu
                        } else {
                            a.backend
                        }
                    };
                    let actual = side.backend_from_log().unwrap_or_else(|| backend_of(l));
                    let loaded_key = if actual != backend_of(original) {
                        autoconfig::key_for_backend(key, actual).unwrap_or_else(|| key.clone())
                    } else {
                        key.clone()
                    };
                    if attempt > 0 || gpu_err.is_some() || !failed_backends.is_empty() {
                        let cpu = actual == Backend::Cpu;
                        let tuned = autoconfig::Tuned {
                            ngl: if cpu { 0 } else { l.ngl },
                            n_cpu_moe: if cpu { None } else { l.n_cpu_moe },
                            ctx: l.ctx,
                            kv: l.kv,
                            cpu_only: l.cpu_only || (cpu && backend_of(original) != Backend::Cpu),
                            clean: 0,
                            batch: l.batch,
                        };
                        let _ = autoconfig::save_tuned(dir, &loaded_key, &tuned);
                    } else {
                        let _ = autoconfig::clean_start(dir, &loaded_key, l.all_layers);
                    }
                }
                if let Some(loaded_b) = side.backend_from_log().or(active_backend) {
                    super::local_warm::mark_backend_warm(&warm_cfg_dir, loaded_b, engine_build);
                }
                return Ok(side);
            }
            Err(e) => e,
        };
        let status = side.exit_status();
        side.stop();
        let log = side.log_text();
        // A taken port says nothing about the engine or the model: keep the
        // same launch and try another port, leaving a foreign server alone.
        if err == safety::PORT_CONFLICT || (err == DIED && safety::log_says_port_taken(&log)) {
            safety::cleanup_orphans();
            conflicted_ports.push(port);
            health::log("port_conflict", Some(&format!("port {port}")));
            if conflicted_ports.len() <= 3 {
                retry = false;
                continue;
            }
            return Err(format!(
                "{} (tried {} ports)",
                safety::PORT_CONFLICT,
                conflicted_ports.len()
            ));
        }
        let pool_failed = side._pool.is_some();
        if chat_allocation_failed(&log, routed)
            && let Some(tag) = launch.as_ref().and_then(|l| l.run.tune.as_deref())
            && tag.routed == (routed && !pool_failed)
            && let Some(dir) = autoconfig::tune_dir()
        {
            super::local_tune::failed_allocation(&dir, tag);
        }
        // Say why it died, from its log and exit, not only that it did.
        let err = match death_reason(&log, status).filter(|_| err == DIED) {
            Some(why) => format!("{DIED}: {why}"),
            None => err,
        };
        // Router mode is newer than the one-model start: when it stops a
        // start, the model starts alone before anything else is changed.
        if routed && (pool_failed || !autoconfig::oom_in_log(&log)) {
            health::log("router_off", Some(&err));
            router_ok = false;
            continue;
        }
        // A death attributed to the GPU backend goes to Vulkan before the
        // projector or drafter is blamed for it.
        if gpu_err.is_none()
            && !vulkan_tried
            && engine_died(&err)
            && !autoconfig::oom_in_log(&log)
            && err.contains("GPU backend failed")
            && let Some(l) = launch.as_ref()
            && !l.cpu_only
            && !matches!(l.backend, Backend::Cpu | Backend::Vulkan)
            && (l.fit || l.ngl > 0)
            && autoconfig::vulkan_available(&paths.binary)
        {
            vulkan_tried = true;
            health::log("vulkan_fallback", Some(&err));
            failed_backends.push((l.backend, err.clone()));
            first_gpu_failure.get_or_insert_with(|| err.clone());
            launch = Some(autoconfig::on_vulkan(l, &paths.binary));
            continue;
        }
        let taken = launch
            .as_mut()
            .and_then(|l| shed(l, autoconfig::oom_in_log(&log)));
        blame.failed(taken, &err);
        match taken {
            Some(Shed::Projector { .. }) => {
                health::log("projector_off", Some(&err));
                continue;
            }
            Some(Shed::Draft) => {
                health::log("draft_off", Some(&err));
                dropped_draft = true;
                continue;
            }
            None => {}
        }
        if let Some(prev) = launch
            .as_ref()
            .filter(|l| l.fit && !autoconfig::oom_in_log(&log))
        {
            health::log("fit_fallback", Some(&err));
            launch = Some(autoconfig::fallback_from_fit(prev));
            continue;
        }
        // A Vulkan retry that timed out after another GPU backend failed
        // still gets an explicit CPU start.
        let vulkan_retry_failed = vulkan_tried
            && first_gpu_failure.is_some()
            && launch
                .as_ref()
                .is_some_and(|l| l.backend == Backend::Vulkan && !l.cpu_only)
            && !autoconfig::oom_in_log(&log);
        if gpu_err.is_none()
            && (retry_on_cpu(&err, &log, launch.as_ref(), bare_cpu) || vulkan_retry_failed)
        {
            if !vulkan_tried
                && let Some(l) = launch.as_ref()
                && l.backend != Backend::Cpu
                && l.backend != Backend::Vulkan
                && autoconfig::vulkan_available(&paths.binary)
            {
                vulkan_tried = true;
                health::log("vulkan_fallback", Some(&err));
                failed_backends.push((l.backend, err.clone()));
                first_gpu_failure.get_or_insert_with(|| err.clone());
                launch = Some(autoconfig::on_vulkan(l, &paths.binary));
                continue;
            }
            if let Some(first) = first_gpu_failure.clone() {
                if let Some(l) = launch.as_ref() {
                    gpu_backend = Some(l.backend);
                    failed_backends.push((l.backend, err));
                }
                gpu_err = Some(first);
            } else {
                gpu_err = Some(err);
            }
            match launch.as_ref() {
                Some(l) => {
                    // The first failure is recorded separately when a later
                    // fallback also failed.
                    gpu_backend = first_gpu_failure.is_none().then_some(l.backend);
                    launch = Some(autoconfig::on_cpu(l));
                }
                None => bare_cpu = true,
            }
            continue;
        }
        // The CPU died too, so the GPU was not why: report the first start,
        // and that the CPU didn't help.
        if let Some(first) = gpu_err.take() {
            if autoconfig::oom_in_log(&log) {
                super::local_oom::too_big(&paths.model);
            }
            return Err(format!("{first} (it didn't start on the CPU either)"));
        }
        let Some(prev) = launch.as_ref().filter(|_| autoconfig::oom_in_log(&log)) else {
            if autoconfig::oom_in_log(&log) {
                super::local_oom::too_big(&paths.model);
            }
            return Err(err);
        };
        attempt += 1;
        let oom = super::local_oom::OomReport::parse(&log);
        match autoconfig::after_oom(prev, attempt, &oom) {
            Retry::Again(next) => {
                health::log("oom_retry", Some(&oom_step(prev, &next, attempt)));
                if prev.draft.is_some() && next.draft.is_none() {
                    shed_draft_oom = true;
                }
                launch = Some(*next);
            }
            Retry::SmallerModel => {
                let smaller = autoconfig::catalog_model_for(&paths.model)
                    .and_then(|m| autoconfig::next_smaller(m.id))
                    .map(|m| format!(" Try {} in Settings → Local model.", m.name))
                    .unwrap_or_default();
                if let Some((_, key, dir)) = planned.as_ref() {
                    super::local_oom::failed_after(
                        &paths.model,
                        prev,
                        key,
                        dir,
                        shed_draft_oom,
                        oom.host,
                    );
                }
                return Err(oom_error(prev, &smaller));
            }
        }
    }
}

/// What a failed start takes off its launch before trying again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shed {
    /// The vision projector; `oom` when the start ran out of memory.
    Projector {
        oom: bool,
    },
    Draft,
}

/// Whether the vision projector alone kept a start from running: the engine
/// stopped while loading it (not out of memory, not a slow load), it came
/// off, and the very next start, with nothing else changed, ran.
#[derive(Debug, Default)]
struct ProjectorBlame(bool);

impl ProjectorBlame {
    /// A start failed with `err`, and `shed` came off before the next one.
    fn failed(&mut self, shed: Option<Shed>, err: &str) {
        self.0 = shed == Some(Shed::Projector { oom: false }) && engine_died(err);
    }

    /// The start that just ran is the one right after the projector came off.
    fn ran(&self) -> bool {
        self.0
    }
}

/// Take the next thing off a launch whose start failed (`oom`: out of
/// memory), before a CPU retry or fewer GPU layers. A projector comes off
/// first: the chat still runs, and its pictures are read as a note. Then a
/// drafter that won't load beside this model (another tokenizer, a broken or
/// half-written file), which stops the whole start and makes the model and
/// drafter on disk read as not ready: the model starts alone, and once that
/// works the pair stays off until a retest. Out of memory keeps its drafter
/// for its own back-off. `None` leaves the launch as it was.
fn shed(l: &mut LaunchArgs, oom: bool) -> Option<Shed> {
    if l.projector.take().is_some() {
        return Some(Shed::Projector { oom });
    }
    if !oom && l.draft.take().is_some() {
        return Some(Shed::Draft);
    }
    None
}

/// A loopback-only client for this server's status reads.
fn loopback_get_agent(timeout: Duration, overall: Option<Duration>) -> nyx_core::http::Agent {
    nyx_core::http::agent(nyx_core::http::Opts {
        connect: timeout,
        read: Some(timeout),
        overall,
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    })
}

/// Probe `GET /health` with `Authorization: Bearer <token>`, distinguishing
/// ready from loading (503 or `status: "loading model"`) and extracting load %.
pub fn probe_health(host: &str, port: u16, token: &str, timeout: Duration) -> HealthProbe {
    if !is_loopback_host(host) {
        return HealthProbe::Unhealthy("non-loopback host".into());
    }
    let url = format!("http://{}:{port}/health", url_host(host));
    let agent = loopback_get_agent(timeout, None);
    match agent
        .get(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .any_status()
        .call()
    {
        Ok(resp) => {
            let status = resp.status();
            let body = resp.into_string().unwrap_or_default();
            parse_health_response(status, &body)
        }
        Err(_) => HealthProbe::Loading { progress_pct: None },
    }
}

/// GET `/health` with `Authorization: Bearer <token>`; true only when ready.
pub fn health_ok(host: &str, port: u16, token: &str, timeout: Duration) -> bool {
    matches!(probe_health(host, port, token, timeout), HealthProbe::Ready)
}

/// Resolve binary + GGUF from the environment or the usual install layout.
///
/// - `GROKHUB_LLAMA_SERVER`: path to `llama-server`
/// - `GROKHUB_LOCAL_MODEL`: path to a `.gguf`
/// - binary else: `{config}/bin/llama-server`, else `llama-server` on `PATH`;
///   the ROCm engine beside it when it measured faster here
///   ([`super::local_engine_ab::pick`])
/// - model else: Auto's best among downloads and added files
///   ([`resolve_model_file`]), then the first `*.gguf` in those folders
pub fn resolve_paths(config_dir: &Path) -> Option<SidecarPaths> {
    let stamp = paths_stamp(config_dir);
    let mut cache = PATHS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((dir, at, when, paths, pin_off)) = cache.as_ref() {
        // Nothing found, or a pin that doesn't resolve, looks again now and
        // then: an engine put on `PATH` or a shard put back in a folder of
        // its own changes no time stamped here.
        let fresh = when.elapsed() < MISSING_RECHECK;
        let still = match paths {
            Some(p) => p.binary.is_file() && p.model.is_file() && (fresh || !pin_off),
            None => fresh,
        };
        if dir == config_dir && *at == stamp && still {
            return paths.clone();
        }
    }
    let paths = find_binary(config_dir)
        .zip(find_model(config_dir))
        .map(|(binary, model)| SidecarPaths {
            binary: super::local_engine_ab::pick(config_dir, binary, &model),
            model,
        });
    let pin_off = pin_state(config_dir).problem().is_some();
    *cache = Some((
        config_dir.to_path_buf(),
        stamp,
        Instant::now(),
        paths.clone(),
        pin_off,
    ));
    paths
}

/// How long "no engine or no model" stands before looking again.
const MISSING_RECHECK: Duration = Duration::from_secs(5);

/// What [`resolve_paths`] reads: the override variables, `PATH`, and the
/// modification times of the folders and files it looks in. The routing
/// hot path asks many times a second; while none of these changed, the
/// answer it found last stands.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PathsStamp {
    env: [Option<std::ffi::OsString>; 3],
    mtimes: Vec<Option<std::time::SystemTime>>,
    /// The engine pick needs the hardware read.
    hardware_read: bool,
}

fn paths_stamp(config_dir: &Path) -> PathsStamp {
    let mtime = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut looked = vec![
        config_dir.join("bin"),
        nyx_core::rocm_engine::choice_path(config_dir),
        config_dir.join("local_ai.json"),
        config_dir.join(nyx_core::model_lifecycle::LEDGER_FILE),
        config_dir.join(TOO_SLOW_FILE),
        config_dir.join("models"),
        config_dir
            .join("models")
            .join(nyx_core::model_download::INSTALLED_FILE),
    ];
    if let Some(user) = user_models_dir_for(config_dir) {
        looked.push(user.join(nyx_core::model_download::INSTALLED_FILE));
        looked.push(user);
    }
    PathsStamp {
        env: [
            nyx_core::brand::env_var_os_compat("NYX_LLAMA_SERVER", "GROKHUB_LLAMA_SERVER"),
            nyx_core::brand::env_var_os_compat("NYX_LOCAL_MODEL", "GROKHUB_LOCAL_MODEL"),
            std::env::var_os("PATH"),
        ],
        mtimes: looked.into_iter().map(mtime).collect(),
        hardware_read: autoconfig::has_profile(),
    }
}

type PathsCache = Mutex<Option<(PathBuf, PathsStamp, Instant, Option<SidecarPaths>, bool)>>;
static PATHS_CACHE: PathsCache = Mutex::new(None);

/// Drop the cached binary/model paths so a newly downloaded GGUF is seen.
pub fn clear_paths_cache() {
    *PATHS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// `llama-server` from `GROKHUB_LLAMA_SERVER`, `{config}/bin`, then `PATH`;
/// one below llama.cpp b11996 is skipped (see `runtime_download::find_engine`).
pub fn find_binary(config_dir: &Path) -> Option<PathBuf> {
    nyx_core::runtime_download::find_engine(config_dir)
}

/// The model file the runtime would load (see [`resolve_paths`]).
pub fn find_model(config_dir: &Path) -> Option<PathBuf> {
    nyx_core::brand::env_var_os_compat("NYX_LOCAL_MODEL", "GROKHUB_LOCAL_MODEL")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| resolve_preferred_file(config_dir))
        .or_else(|| resolve_model_file(config_dir))
}

/// The local engine's state, as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runtime {
    /// No `llama-server` in `GROKHUB_LLAMA_SERVER`, `{config}/bin` or `PATH`.
    Missing,
    /// The engine is there but no model file is.
    NoModel,
    Ready,
    Loading,
    Running,
    /// The last start failed; cleared by a good start or a stop.
    Error(String),
}

/// Settings' runtime line for `r`.
pub fn runtime_label(r: &Runtime) -> String {
    match r {
        Runtime::Missing => {
            "Runtime missing: llama-server isn't installed. Turning on Local AI downloads it."
                .into()
        }
        Runtime::NoModel => "Runtime ready, no model yet: pick or download one below.".into(),
        Runtime::Ready => "Runtime ready".into(),
        Runtime::Loading => "Loading the local model…".into(),
        Runtime::Running => "Runtime ready · running".into(),
        Runtime::Error(why) => format!("Error: {why}"),
    }
}

static STARTING: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// Progress step emitted while unloading/loading the local sidecar.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadStep {
    pub phase: String,
    pub model: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_pct: Option<u8>,
}

static LOAD_STEP: Mutex<Option<LoadStep>> = Mutex::new(None);
type LoadStepObserver = Arc<dyn Fn(&LoadStep) + Send + Sync>;
static LOAD_OBSERVER: Mutex<Option<LoadStepObserver>> = Mutex::new(None);

/// Registers a listener invoked whenever the local sidecar enters/leaves unload/load.
pub fn set_load_step_observer(cb: LoadStepObserver) {
    *LOAD_OBSERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(cb);
}

/// Active unload/load step if a sidecar transition is currently in progress.
pub fn load_step() -> Option<LoadStep> {
    LOAD_STEP.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn display_model_name(path: &Path) -> String {
    super::local_swap::catalog_for(path)
        .map(|m| m.name.to_string())
        .unwrap_or_else(|| {
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("local model")
                .to_string()
        })
}

fn emit_load_step(phase: &str, model: &str, label: String) {
    emit_load_step_progress(phase, model, label, None);
}

fn emit_load_step_progress(phase: &str, model: &str, label: String, progress_pct: Option<u8>) {
    let step = LoadStep {
        phase: phase.to_string(),
        model: model.to_string(),
        label,
        progress_pct,
    };
    *LOAD_STEP.lock().unwrap_or_else(|e| e.into_inner()) = if phase == "idle" {
        None
    } else {
        Some(step.clone())
    };
    let obs = LOAD_OBSERVER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = obs {
        cb(&step);
    }
}

/// Tell the UI about a GPU backend failure without changing the load step.
fn notify_gpu_notice() {
    let n = gpu::notice();
    let obs = LOAD_OBSERVER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if let Some(cb) = obs {
        cb(&LoadStep {
            phase: "gpu_fallback".into(),
            model: String::new(),
            label: serde_json::to_string(&n).unwrap_or_default(),
            progress_pct: None,
        });
    }
}

struct LoadStepGuard;

impl Drop for LoadStepGuard {
    fn drop(&mut self) {
        if load_step().is_some() {
            emit_load_step("idle", "", String::new());
        }
    }
}

/// Clears cached model refusals so an explicit preferred-model pick always attempts the load.
pub fn clear_refusals() {
    *PICK_REFUSED.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Ok(mut slot) = global_slot().lock()
        && let Some(side) = slot.as_mut()
    {
        side.refused = Default::default();
    }
}

/// Whether the currently resident sidecar matches the preferred model pick on disk.
pub fn loaded_matches_preferred(config_dir: &Path) -> bool {
    let Some(want) = resolve_preferred_file(config_dir) else {
        return false;
    };
    loaded().is_some_and(|l| same_file(&l.model, &want))
}

fn set_last_error(e: Option<String>) {
    *LAST_ERROR.lock().expect("sidecar error") = e;
}

/// Where the local engine stands now. Never waits on a starting sidecar.
pub fn runtime(config_dir: &Path) -> Runtime {
    if STARTING.load(Ordering::SeqCst) || engine_installing() {
        return Runtime::Loading;
    }
    if find_binary(config_dir).is_none() {
        return Runtime::Missing;
    }
    if find_model(config_dir).is_none() {
        return Runtime::NoModel;
    }
    if let Some(e) = LAST_ERROR.lock().expect("sidecar error").clone() {
        return Runtime::Error(e);
    }
    match global_slot().try_lock() {
        // `alive` asks the OS (and reaps a child that already exited), so a
        // stopped or killed server never reads as running.
        Ok(slot) => match slot.as_ref() {
            Some(side) if side.alive() => Runtime::Running,
            _ => Runtime::Ready,
        },
        Err(_) => Runtime::Loading,
    }
}

fn user_models_dir_in(home: &Path) -> PathBuf {
    let new_dir = home.join(nyx_core::brand::INTERNAL_ID).join("models");
    let legacy_dir = home
        .join(nyx_core::brand::LEGACY_INTERNAL_ID)
        .join("models");
    if new_dir.exists() || !legacy_dir.exists() {
        new_dir
    } else {
        legacy_dir
    }
}

/// `pinned_elsewhere`: a [`crate::perm::ConfigGuard`] pinned this thread to a
/// folder other than the app's own, as a test does. A chat or agent turn pins
/// the app's own folder and still sees the home models folder.
fn user_models_dir_with(
    is_test: bool,
    pinned_elsewhere: bool,
    env_config: Option<&Path>,
    env_models: Option<&Path>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = env_models {
        return Some(dir.to_path_buf());
    }
    if is_test || pinned_elsewhere || env_config.is_some() {
        return None;
    }
    Some(user_models_dir_in(home?))
}

fn user_models_dir() -> Option<PathBuf> {
    let env_models =
        nyx_core::brand::env_var_compat("NYX_MODELS_DIR", "GROKHUB_MODELS_DIR").map(PathBuf::from);
    let env_config = nyx_core::paths::env_config_dir();
    let home = nyx_core::paths::user_home();
    user_models_dir_with(
        cfg!(test),
        crate::perm::config_pinned()
            && crate::perm::app_config_dir() != nyx_core::paths::config_dir(),
        env_config.as_deref(),
        env_models.as_deref(),
        home.as_deref(),
    )
}

fn user_models_dir_for(config_dir: &Path) -> Option<PathBuf> {
    if let Some(dir) = nyx_core::brand::env_var_compat("NYX_MODELS_DIR", "GROKHUB_MODELS_DIR") {
        return Some(PathBuf::from(dir));
    }
    // Across crate boundaries (e.g. src-tauri tests), cfg!(test) is false;
    // when the caller passes an isolated temp dir instead of the app's own
    // config dir, do not bleed host ~/nyx/models into discovery.
    if config_dir != crate::perm::app_config_dir() {
        return None;
    }
    user_models_dir()
}

/// Home models folder when `config_dir` is the live app config (see
/// [`user_models_dir_for`]). Used by [`super::local::LocalSource`] to scan
/// discovered GGUFs beside catalog downloads.
pub(super) fn user_models_dir_for_fetch(config_dir: &Path) -> Option<PathBuf> {
    user_models_dir_for(config_dir)
}

fn local_ai_json(config_dir: &Path) -> Option<serde_json::Value> {
    let text = std::fs::read_to_string(config_dir.join("local_ai.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Model files the user added in Settings → Local AI (`ownFiles` in
/// `{config}/local_ai.json`), on disk or not.
fn own_entries(config_dir: &Path) -> Vec<PathBuf> {
    local_ai_json(config_dir)
        .and_then(|v| {
            v.get("ownFiles").and_then(|x| x.as_array()).map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|p| PathBuf::from(p.trim()))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// The added model files ([`own_entries`]) that are on disk, every shard
/// included, and can be a chat model.
pub fn own_files(config_dir: &Path) -> Vec<PathBuf> {
    own_entries(config_dir)
        .into_iter()
        .filter(|p| {
            (p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                || nyx_core::local_discover::is_ollama_model(p))
                && p.is_file()
                && !helper_gguf(p)
                && whole_split(p)
        })
        .collect()
}

/// `path` loads as a model on its own: a single file, or the first shard of
/// a split model with every other shard beside it.
fn whole_split(path: &Path) -> bool {
    nyx_core::gguf::split_shard_paths(path).is_none_or(|all| {
        all.first().is_some_and(|first| first == path) && all.iter().all(|s| s.is_file())
    })
}

/// What a model file is called: its Ollama `name:tag`, else its file name.
pub fn file_label(path: &Path) -> String {
    nyx_core::local_discover::ollama_name(path).unwrap_or_else(|| {
        path.file_name()
            .and_then(|n| n.to_str())
            .map_or_else(|| path.to_string_lossy().into_owned(), str::to_string)
    })
}

/// The first added model file on disk ([`own_files`]).
pub fn own_model(config_dir: &Path) -> Option<PathBuf> {
    own_files(config_dir).into_iter().next()
}

/// Settings → Local AI preferred model (catalog id or `.gguf` path). Empty /
/// missing means Auto.
pub fn preferred_model(config_dir: &Path) -> Option<String> {
    local_ai_json(config_dir).and_then(|v| {
        v.get("preferredModel")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}

/// True when Settings pins a model (not Auto).
pub fn preferred_set(config_dir: &Path) -> bool {
    preferred_model(config_dir).is_some()
}

/// Env override pins the home GGUF (`NYX_LOCAL_MODEL` / `GROKHUB_LOCAL_MODEL`).
pub fn env_model_forced() -> bool {
    nyx_core::brand::env_var_os_compat("NYX_LOCAL_MODEL", "GROKHUB_LOCAL_MODEL").is_some()
}

/// Home is pinned: env override or a Settings preferred model.
pub fn home_forced(config_dir: &Path) -> bool {
    env_model_forced() || preferred_set(config_dir)
}

/// The preferred catalog id or path as a GGUF on disk, only while every file
/// of it is there ([`pin_state`]).
pub fn resolve_preferred_file(config_dir: &Path) -> Option<PathBuf> {
    pin::ready_pin(config_dir)
}

/// Why no model can load: what is wrong with the pinned model, else none is
/// downloaded.
pub fn no_model_reason(config_dir: &Path) -> String {
    pin_state(config_dir)
        .problem()
        .unwrap_or_else(|| "no model downloaded".into())
}

/// Installed chat models for the Settings selector: catalog id (or path) and
/// display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelChoice {
    pub id: String,
    pub name: String,
}

pub fn model_choices(config_dir: &Path) -> Vec<ModelChoice> {
    let mut out: Vec<ModelChoice> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (model, path) in on_disk(config_dir) {
        if seen.insert(model.id.to_string()) {
            out.push(ModelChoice {
                id: model.id.to_string(),
                name: model.name.to_string(),
            });
        }
        let _ = path;
    }
    for (old, path) in pin::stand_ins(config_dir) {
        let (id, name) = match pin::successor_of(config_dir, &old) {
            Some(next) if next.id == old.id => (old.id, next.name.to_string()),
            Some(_) => (old.id, old.name),
            None if preferred_model(config_dir).as_deref() == Some(old.id.as_str()) => {
                (old.id, old.name)
            }
            None => (path.to_string_lossy().into_owned(), old.name),
        };
        if seen.insert(id.clone()) {
            out.push(ModelChoice { id, name });
        }
    }
    for path in own_files(config_dir) {
        let id = path.to_string_lossy().into_owned();
        if seen.insert(id.clone()) {
            let name = file_label(&path);
            out.push(ModelChoice { id, name });
        }
    }
    out
}

/// Short label for the forced-mode chip (`Local: <name>`), when preferred.
pub fn preferred_label(config_dir: &Path) -> Option<String> {
    let id = preferred_model(config_dir)?;
    if let Some(name) = pin_state(config_dir).broken_name() {
        return Some(format!("Pinned model not fully on disk: {name}"));
    }
    model_choices(config_dir)
        .into_iter()
        .find(|c| c.id == id || Path::new(&c.id) == Path::new(&id))
        .map(|c| c.name)
        .or_else(|| Some(file_label(Path::new(&id))))
}

/// Auto's home model: downloads and added files scored on merit (size,
/// published or measured speed), then the first `*.gguf` in the models
/// folders. Settings preferred and the env override win in [`find_model`].
fn resolve_model_file(config_dir: &Path) -> Option<PathBuf> {
    let dirs = [
        user_models_dir_for(config_dir),
        Some(config_dir.join("models")),
    ];
    let mut files: Vec<nyx_core::local_picker::AutoFile> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for dir in dirs.iter().flatten() {
        for m in nyx_core::model_download::downloaded(dir) {
            push_auto_file(
                &mut files,
                &mut seen,
                nyx_core::model_download::final_path(dir, m),
                Some(m),
            );
        }
        if let Some(rec) = nyx_core::model_download::installed(dir) {
            let path = dir.join(&rec.file);
            let model = nyx_core::local_setup::model_by_id(&rec.id);
            push_auto_file(&mut files, &mut seen, path, model);
        }
    }
    // A model waiting for its replacement keeps its place until then.
    for (old, path) in pin::stand_ins(config_dir) {
        if let Some(next) = pin::successor_of(config_dir, &old) {
            push_auto_file(&mut files, &mut seen, path, Some(next));
        }
    }
    for path in own_files(config_dir) {
        let model = super::local_swap::catalog_for(&path).filter(|m| m.is_chat());
        push_auto_file(&mut files, &mut seen, path, model);
    }
    let machine = super::local_autoconfig::launch_profile().map(|lp| lp.picker_profile(None));
    if let Some(p) = nyx_core::local_picker::auto_home_for(machine.as_ref(), &files) {
        return Some(faster_than(config_dir, &p).unwrap_or(p));
    }
    for dir in dirs.into_iter().flatten() {
        if let Some(p) = first_gguf(&dir) {
            return Some(p);
        }
    }
    None
}

fn push_auto_file(
    files: &mut Vec<nyx_core::local_picker::AutoFile>,
    seen: &mut std::collections::BTreeSet<PathBuf>,
    path: PathBuf,
    model: Option<&'static nyx_core::local_setup::LocalModel>,
) {
    if !path.is_file() || helper_gguf(&path) || !seen.insert(path.clone()) {
        return;
    }
    let bytes = nyx_core::gguf::model_bytes(&path);
    files.push(nyx_core::local_picker::AutoFile {
        path,
        model,
        bytes,
        measured: None,
    });
}

fn llama_server_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// A GGUF that can't be the chat model: any file of a catalog row that isn't
/// a chat model (a drafter, vision projector, picture or voice model and its
/// parts, such as a picture model's text encoder), or any `mmproj` file.
/// Loading one as the model fails the start.
pub fn helper_gguf(path: &Path) -> bool {
    use nyx_core::local_setup::{local_models, ModelKind};
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let named = |file: &str| file.rsplit('/').next() == Some(name);
    name.to_ascii_lowercase().contains("mmproj")
        || local_models().iter().any(|m| {
            !matches!(m.kind, ModelKind::Chat | ModelKind::Big)
                && (named(m.file)
                    || m.shards.iter().any(|s| named(s.file))
                    || m.parts.iter().any(|p| named(p.file)))
        })
}

fn first_gguf(dir: &Path) -> Option<PathBuf> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gguf"))
        .filter(|p| p.is_file() && !helper_gguf(p) && whole_split(p))
        // A catalog download counts only once every file is checked.
        .filter(|p| {
            super::local_swap::catalog_for(p)
                .is_none_or(|m| nyx_core::model_download::complete(dir, m))
        })
        .collect();
    entries.sort();
    entries.into_iter().next()
}

/// Process-wide sidecar. Started lazily when paths resolve.
static GLOBAL: OnceLock<Mutex<Option<Sidecar>>> = OnceLock::new();

/// Held while the draft speed test runs servers of its own, so a request
/// waits for it rather than loading a second copy of the model beside it.
static SPEED_TEST: Mutex<()> = Mutex::new(());
/// Requests waiting on [`SPEED_TEST`]; the test stops early for them.
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// Hold while timing the model with servers of your own.
pub fn speed_test_gate() -> std::sync::MutexGuard<'static, ()> {
    SPEED_TEST.lock().unwrap_or_else(|e| e.into_inner())
}

/// Someone is waiting for the speed test to finish.
pub fn speed_test_wanted_back() -> bool {
    WAITING.load(Ordering::SeqCst) > 0
}

fn wait_for_speed_test(want: Want) {
    if SPEED_TEST.try_lock().is_ok() {
        return;
    }
    // A keep-warm load waits too, but doesn't hurry the test along.
    let counted = !unprompted(want);
    if counted {
        WAITING.fetch_add(1, Ordering::SeqCst);
    }
    drop(speed_test_gate());
    if counted {
        WAITING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Keep the model loaded through idle time ("Keep loaded" in Settings),
/// until the app closes. The governor still unloads it for a game or when
/// memory runs short.
static KEEP_LOADED: AtomicBool = AtomicBool::new(false);

pub fn set_keep_loaded(on: bool) {
    KEEP_LOADED.store(on, Ordering::SeqCst);
}

pub fn keep_loaded() -> bool {
    KEEP_LOADED.load(Ordering::SeqCst)
}

/// Switch to a smaller, faster model on disk when measured decode falls below
/// 2.0 tok/s ("Switch to a faster model when this one is too slow"). Off by default.
static AUTO_SWITCH_TOO_SLOW: AtomicBool = AtomicBool::new(false);

pub fn set_auto_switch_too_slow(on: bool) {
    if AUTO_SWITCH_TOO_SLOW.swap(on, Ordering::SeqCst) != on {
        clear_paths_cache();
    }
}

/// The switch [`maybe_auto_switch_too_slow`] made, under the config folder.
const TOO_SLOW_FILE: &str = "local/too_slow_switch.json";

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct TooSlowSwitch {
    from: String,
    to: String,
}

/// The downloaded file of catalog model `m`.
fn downloaded_file(config_dir: &Path, m: &LocalModel) -> Option<(PathBuf, PathBuf)> {
    [
        user_models_dir_for(config_dir),
        Some(config_dir.join("models")),
    ]
    .into_iter()
    .flatten()
    .find(|dir| nyx_core::model_download::complete(dir, m))
    .map(|dir| {
        let file = nyx_core::model_download::final_path(&dir, m);
        (dir, file)
    })
}

fn catalog_rank(m: &LocalModel) -> Option<usize> {
    nyx_core::local_setup::local_models()
        .iter()
        .position(|x| x.id == m.id)
}

/// The model the remembered switch moved to, while both are downloaded.
fn remembered_switch(config_dir: &Path) -> Option<(&'static LocalModel, PathBuf)> {
    let text = std::fs::read_to_string(config_dir.join(TOO_SLOW_FILE)).ok()?;
    let switch: TooSlowSwitch = serde_json::from_str(&text).ok()?;
    let from = nyx_core::local_setup::model_by_id(&switch.from)?;
    let to = nyx_core::local_setup::model_by_id(&switch.to)?;
    downloaded_file(config_dir, from)?;
    let (_, file) = downloaded_file(config_dir, to)?;
    Some((to, file))
}

/// The smaller model to use in place of Auto's `home`, while the setting is
/// on and both models of the remembered switch are still downloaded.
fn faster_than(config_dir: &Path, home: &Path) -> Option<PathBuf> {
    if !auto_switch_too_slow() {
        return None;
    }
    let (to, file) = remembered_switch(config_dir)?;
    // Never trade up: Auto may already have picked something smaller.
    let home = autoconfig::catalog_model_for(home)?;
    (catalog_rank(home)? < catalog_rank(to)?).then_some(file)
}

pub fn auto_switch_too_slow() -> bool {
    AUTO_SWITCH_TOO_SLOW.load(Ordering::SeqCst)
}

pub fn should_auto_switch_too_slow(enabled: bool, decode_tok_s: f64) -> bool {
    enabled && decode_tok_s.is_finite() && decode_tok_s < 2.0
}

pub(crate) fn log_first_load_bench(
    config_dir: &Path,
    model_id: &str,
    decode_tok_s: f64,
    prefill_tok_s: Option<f64>,
) {
    let detail = match prefill_tok_s {
        Some(p) => format!("{model_id}: decode {decode_tok_s:.1} tok/s, prefill {p:.1} tok/s"),
        None => format!("{model_id}: decode {decode_tok_s:.1} tok/s"),
    };
    health::log_to(config_dir, "first_load_bench", Some(&detail), None);
}

/// When `auto_switch_too_slow` is enabled and measured decode speed is below
/// 2.0 tok/s, move Auto to the next smaller downloaded catalog model so
/// subsequent turns run faster. A pinned model stays.
pub fn maybe_auto_switch_too_slow(
    config_dir: &Path,
    current_model: &Path,
    decode_tok_s: f64,
) -> Option<&'static nyx_core::local_setup::LocalModel> {
    if !should_auto_switch_too_slow(auto_switch_too_slow(), decode_tok_s) || home_forced(config_dir)
    {
        return None;
    }
    let current = autoconfig::catalog_model_for(current_model)?;
    let mut cursor = current;
    while let Some(smaller) = autoconfig::next_smaller(cursor.id) {
        if let Some((dir, _)) = downloaded_file(config_dir, smaller)
            && nyx_core::model_download::activate(&dir, smaller).is_ok()
        {
            let smaller_kept = remembered_switch(config_dir)
                .is_some_and(|(kept, _)| catalog_rank(kept) > catalog_rank(smaller));
            if !smaller_kept {
                let switch = TooSlowSwitch {
                    from: current.id.into(),
                    to: smaller.id.into(),
                };
                let text = serde_json::to_string(&switch).ok()?;
                let file = config_dir.join(TOO_SLOW_FILE);
                nyx_core::pulse_writer::write_atomic(&file, &text).ok()?;
            }
            clear_paths_cache();
            health::log_to(
                config_dir,
                "auto_switch_too_slow",
                Some(&format!(
                    "{} ({decode_tok_s:.2} tok/s < 2.0) -> {}",
                    current.name, smaller.name
                )),
                None,
            );
            stop_global();
            return Some(smaller);
        }
        cursor = smaller;
    }
    None
}

/// What the loaded model runs with, for the running-model rows.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub model: PathBuf,
    pub launch: Option<LaunchArgs>,
    /// The one-shot defaults with every GPU left out.
    pub bare_cpu: bool,
    pub idle_unload_secs: u64,
    /// Why this isn't the Settings pick, when it isn't.
    pub stand_in: Option<super::local_swap::StandIn>,
}

/// The loaded model, if one is.
pub fn loaded() -> Option<Loaded> {
    let slot = global_slot().lock().ok()?;
    let side = slot.as_ref()?;
    Some(Loaded {
        model: side.model.clone(),
        launch: side.launch.clone(),
        bare_cpu: side.bare_cpu,
        idle_unload_secs: side.idle_unload_secs,
        stand_in: side.stand_in,
    })
}

fn secs_since_use_for(running: Option<&Sidecar>) -> u64 {
    let side = running
        .map(|s| s.last_used_secs.load(Ordering::SeqCst))
        .unwrap_or(0);
    let last = side
        .max(LAST_DONE_SECS.load(Ordering::SeqCst))
        .max(LAST_NEEDED_SECS.load(Ordering::SeqCst));
    unix_secs().saturating_sub(last)
}

/// Seconds since the model was last asked, answered or needed as the
/// fallback.
pub fn secs_since_use() -> u64 {
    let slot = global_slot().lock().ok();
    secs_since_use_for(slot.as_deref().and_then(Option::as_ref))
}

/// Seconds since the model was last asked or answered, leaving out the
/// keep-warm tick.
pub(super) fn secs_since_request() -> u64 {
    let slot = global_slot().lock().ok();
    let side = slot
        .as_deref()
        .and_then(Option::as_ref)
        .map_or(0, |s| s.last_used_secs.load(Ordering::SeqCst));
    unix_secs().saturating_sub(side.max(LAST_DONE_SECS.load(Ordering::SeqCst)))
}

fn global_slot() -> &'static Mutex<Option<Sidecar>> {
    GLOBAL.get_or_init(|| Mutex::new(None))
}

/// Ensure a healthy global sidecar when assets exist under `config_dir`.
pub fn ensure_global(config_dir: &Path) -> Result<(), String> {
    acquire(config_dir).map(drop)
}

/// Outcome of ensuring the Settings preferred model on the global sidecar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferredEnsure {
    /// The preferred model is resident on the active sidecar.
    Loaded,
    /// A user reply is in flight on the active sidecar, so the switch waits
    /// instead of cutting the reply mid-stream.
    DeferredBusy,
    /// The active sidecar is running a different model and was not waiting on
    /// an in-flight reply (for example an env override or unresolved pick).
    Mismatch,
}

/// Ensure the Settings preferred model is loaded (or deferred only while an
/// active user reply finishes on the current sidecar).
pub fn ensure_preferred(config_dir: &Path) -> Result<PreferredEnsure, String> {
    let _need = super::local_scale::NeedGuard::set(super::local_scale::Need::Normal);
    let mut last_deferred = false;
    for _ in 0..2 {
        let (busy, deferred_busy) = load_for(config_dir, Want::Any, None, false)?;
        drop(busy);
        if loaded_matches_preferred(config_dir) {
            return Ok(PreferredEnsure::Loaded);
        }
        let matches_target = resolve_preferred_file(config_dir)
            .zip(find_model(config_dir))
            .is_some_and(|(want, found)| same_file(&want, &found));
        if !(deferred_busy && matches_target) {
            return Ok(PreferredEnsure::Mismatch);
        }
        last_deferred = true;
        if in_flight().saturating_sub(background_in_flight()) > 0 {
            break;
        }
    }
    if last_deferred {
        Ok(PreferredEnsure::DeferredBusy)
    } else {
        Ok(PreferredEnsure::Mismatch)
    }
}

/// Who is asking [`load`] for the sidecar.
#[derive(Clone, Copy)]
enum Want {
    /// Tests and [`ensure_global`]: start it whatever the toggle says.
    Any,
    /// A routed request: refused once Local AI is off or a stop is pending, so
    /// a request that checked the toggle before it went off starts nothing.
    Request,
    /// A keep-warm load started under this [`WARM_GEN`].
    Warm(u64),
    /// The guarded reload beside a game (see `local_game_reload`), started
    /// under this [`WARM_GEN`]: it loads [`CO_RUN_PICK`] and nothing else.
    CoRun(u64),
}

/// A load nobody is waiting on: neither a request nor a step the user sees.
fn unprompted(want: Want) -> bool {
    matches!(want, Want::Warm(_) | Want::CoRun(_))
}

/// The model the reload beside a game loads, chosen by
/// `local_game_reload::lightest_for`.
static CO_RUN_PICK: Mutex<Option<PathBuf>> = Mutex::new(None);

/// [`ensure_global`] for one request: the [`Busy`] guard is taken while the
/// slot is still locked, so the governor can't stop the sidecar between the
/// start and the request.
///
/// While the governor is at Unload this stops nothing mid-request and starts
/// nothing; a restart the governor asked for happens here when no other
/// request is in flight; a crash-loop breaker refuses starts after 3 failures
/// and drops a dead sidecar from the slot.
pub fn acquire(config_dir: &Path) -> Result<Busy, String> {
    load(config_dir, Want::Any)
}

/// [`acquire`] for a routed request: refused when Local AI was turned off
/// since the request checked the toggle (a request already holding its
/// [`Busy`] still finishes).
pub fn acquire_for_request(config_dir: &Path) -> Result<Busy, String> {
    load_for(config_dir, Want::Request, None, false).map(|(b, _)| b)
}

/// [`acquire_for_request`] honoring an explicit routed model pick (such as a
/// `local_ladder` Light/Standard selection or `local:reuse_loaded`).
pub fn acquire_for_request_model(
    config_dir: &Path,
    requested_model: Option<&str>,
    allow_loaded_reuse: bool,
) -> Result<Busy, String> {
    load_for(
        config_dir,
        Want::Request,
        requested_model,
        allow_loaded_reuse,
    )
    .map(|(b, _)| b)
}

/// [`acquire`]; a keep-warm load passes the [`WARM_GEN`] it started under and
/// gives up when Local AI was turned off or the sidecar stopped since.
fn load(config_dir: &Path, want: Want) -> Result<Busy, String> {
    load_for(config_dir, want, None, false).map(|(b, _)| b)
}

/// How long a restart without the drafter waits for replies still running on
/// the drafting server. It never cuts them: the request gives up instead, and
/// the restart follows once the server is idle.
#[cfg(not(test))]
const PLAIN_DRAIN: Duration = Duration::from_secs(60);
#[cfg(test)]
const PLAIN_DRAIN: Duration = Duration::from_millis(300);

/// Why a request got no server: the running one drafts and is busy, and it is
/// restarting without its drafter (see [`super::local_spec::note_tools`]).
pub(crate) const DROPPING_DRAFT: &str = "the on-device model is restarting without its draft model";

/// `side` drafts and chats now use tools, so it must restart without its
/// drafter before it answers.
fn must_drop_draft(side: &Sidecar) -> bool {
    side.launch
        .as_ref()
        .is_some_and(super::local_spec::drafts_unchecked)
        && super::local_spec::tools_in_use()
}

/// A reply is running on a server that drafts.
pub(super) fn drafting_a_reply() -> bool {
    replies_in_flight() > 0
        && global_slot()
            .lock()
            .expect("sidecar global")
            .as_ref()
            .and_then(|s| s.launch.as_ref())
            .is_some_and(super::local_spec::drafts_unchecked)
}

enum PromotedPlan {
    Ready(Plan),
    DeferredLater(PathBuf, Option<super::local_swap::StandIn>),
}

/// Swap-log fields after a deferred / promoted load attempt (AC-13).
///
/// `to_model` is written only when the model actually started. A failed start
/// keeps `to_model` unset and appends `:start_failed` to the evidence so a
/// successful swap is never claimed for a model that never ran.
pub(crate) fn swap_log_after_start(
    started_ok: bool,
    planned_to: &str,
    actual_to: Option<&str>,
    evidence: &str,
) -> (Option<String>, String) {
    if started_ok {
        let to = actual_to
            .filter(|s| !s.is_empty())
            .unwrap_or(planned_to)
            .to_string();
        (Some(to), evidence.to_string())
    } else {
        (None, format!("{evidence}:start_failed"))
    }
}

fn promote_later(swap: Plan, running: Option<&Sidecar>) -> PromotedPlan {
    match swap {
        Plan::Later {
            model,
            stand_in: stand_in @ Some(super::local_swap::StandIn::BestFor(_)),
        } if super::local_warm::resident_pct(&model).unwrap_or(0) >= WARM_LOAD_PCT => {
            PromotedPlan::Ready(Plan::Load { model, stand_in })
        }
        Plan::Later { model, stand_in } if secs_since_use_for(running) < QUIET_SECS => {
            PromotedPlan::DeferredLater(model, stand_in)
        }
        Plan::Later { model, stand_in } => PromotedPlan::Ready(Plan::Load { model, stand_in }),
        other => PromotedPlan::Ready(other),
    }
}

/// True when a deferred step-up is only a casual/general class or length
/// change while a StartLight model is answering: do not arm or run it.
fn defer_casual_light_step_up(
    running: Option<&Sidecar>,
    stand_in: Option<super::local_swap::StandIn>,
) -> bool {
    let Some(side) = running else {
        return false;
    };
    if side.stand_in != Some(super::local_swap::StandIn::StartLight) {
        return false;
    }
    let Some(start) = super::light_start::current() else {
        return false;
    };
    if !matches!(
        start.class,
        super::light_start::TaskClass::Casual
            | super::light_start::TaskClass::QuickQa
            | super::light_start::TaskClass::General
    ) {
        return false;
    }
    // Warranted stand-ins still arm/run (structural coding, 18+, hardware,
    // an explicit chat tier, vision). A plain home step-up or a Code
    // BestFor without structural evidence does not.
    match stand_in {
        Some(super::local_swap::StandIn::BestFor(TaskKind::Adult)) => false,
        Some(super::local_swap::StandIn::BestFor(TaskKind::Code)) => !start.structural_coding,
        Some(super::local_swap::StandIn::Asked(..))
        | Some(super::local_swap::StandIn::Vision)
        | Some(super::local_swap::StandIn::LowBattery)
        | Some(super::local_swap::StandIn::Gaming)
        | Some(super::local_swap::StandIn::Tight)
        | Some(super::local_swap::StandIn::OutOfMemory)
        | Some(super::local_swap::StandIn::Lighter)
        | Some(super::local_swap::StandIn::Performance) => false,
        Some(super::local_swap::StandIn::BestFor(_))
        | Some(super::local_swap::StandIn::StartLight)
        | None => true,
    }
}

fn load_for(
    config_dir: &Path,
    want: Want,
    requested_model: Option<&str>,
    allow_loaded_reuse: bool,
) -> Result<(Busy, bool), String> {
    if matches!(want, Want::Request) {
        super::local_prewarm::cancel();
    }
    wait_for_speed_test(want);
    tick_idle_unload();
    *LAST_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(config_dir.to_path_buf());
    let mut _vram_permit = None;
    loop {
        if local_gov::paused() {
            tick_governor();
            return Err(format!(
                "the on-device model is paused because {}",
                local_gov::reason()
            ));
        }
        // L20: global engine lock — queue foreground chats until the engine
        // install or binary swap finishes and the engine is Ready.
        if engine_installing() {
            if unprompted(want) {
                return Err("the local engine is currently installing".into());
            }
            let _wait_step = LoadStepGuard;
            emit_load_step(
                "installing_engine",
                "",
                "Waiting for local engine install…".into(),
            );
            wait_for_engine_ready(ENGINE_INSTALL_WAIT, &|| false)?;
            clear_paths_cache();
        }
        let paths = match runtime_paths(config_dir) {
            Ok(p) => p,
            Err(why) => {
                health::log_to(config_dir, health::start_failure(&why), Some(&why), None);
                return Err(why);
            }
        };
        let mut slot = global_slot().lock().expect("sidecar global");
        // Another load is starting a server: wait for it rather than start a
        // second copy, without holding the slot through its cold start.
        while STARTING.load(Ordering::SeqCst) {
            slot = LOAD_DONE.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
        if nyx_core::local_governor::VRAM.held_by_other() {
            drop(slot);
            let foreground = !unprompted(want)
                && super::local_scale::current_need() != super::local_scale::Need::Background;
            let permit = nyx_core::local_governor::VRAM.enter_model(foreground)?;
            slot = global_slot().lock().expect("sidecar global");
            if STARTING.load(Ordering::SeqCst) || nyx_core::local_governor::VRAM.held_by_other() {
                continue;
            }
            _vram_permit = Some(permit);
        }
        if let Some(why) = refused(want) {
            return Err(why.into());
        }
        // A game wants the GPU: no new work goes to a server on it. It stops
        // and this request starts one on the CPU.
        if local_gov::gpu_contended() && slot.as_ref().is_some_and(Sidecar::on_gpu) {
            cut_for_game(&mut slot);
        }
        if local_gov::restart_due() && in_flight() == 0 {
            restart_locked(&mut slot, false);
        }
        if slot
            .as_ref()
            .is_some_and(|s| s.failed_chat_allocation.load(Ordering::SeqCst))
        {
            return Err(
                "The on-device model ran out of memory and is waiting for a safe restart.".into(),
            );
        }
        // A dead sidecar starts again as it was (the crash breaker counts it).
        let (swap, vision, resolved_home, deferred_busy) = match slot.as_ref() {
            Some(side) if !side.alive() => {
                note_dead_out_of_memory(side);
                let why = death_reason(&side.log_text(), side.exit_status());
                health::log_to(config_dir, "crash", why.as_deref(), None);
                if let Err(e) = local_gov::may_start(unix_ms()) {
                    if let Some(dead) = slot.take() {
                        retire(dead);
                    }
                    return Err(e);
                }
                local_gov::start_failed(unix_ms());
                let dead = slot.take().expect("dead sidecar");
                let again = Plan::Load {
                    model: dead.model.clone(),
                    stand_in: dead.stand_in,
                };
                let sees = dead.sees_pictures();
                retire(dead);
                (again, sees, paths.model.clone(), false)
            }
            running if matches!(want, Want::CoRun(_)) => (
                co_run_plan(running.is_some()),
                false,
                paths.model.clone(),
                false,
            ),
            None if matches!(want, Want::Warm(_)) && swap_back_pick().is_some() => {
                let model = swap_back_pick().expect("swap-back pick");
                let stand_in = Some(super::local_swap::StandIn::StartLight);
                (
                    Plan::Load { model, stand_in },
                    false,
                    paths.model.clone(),
                    false,
                )
            }
            running => swap_plan_for(config_dir, &paths.model, running, want, requested_model),
        };
        // A step up waits for a quiet chat, so a reply never sits through a
        // reload; a request after a quiet spell is a new task and takes it now.
        // A casual/general class or length-only step-up is not armed while a
        // StartLight model is resident — that swap was the logged bug.
        let was_later = matches!(swap, Plan::Later { .. });
        let from_before_promote = slot.as_ref().map(|s| routing_model_id(&s.model));
        let (swap, promoted_later_load) = match promote_later(swap, slot.as_ref()) {
            PromotedPlan::Ready(plan) => {
                let promoted = was_later && matches!(plan, Plan::Load { .. });
                (plan, promoted)
            }
            PromotedPlan::DeferredLater(model, stand_in) => {
                if defer_casual_light_step_up(slot.as_ref(), stand_in) {
                    (Plan::Keep, false)
                } else {
                    *PENDING_STEP_UP.lock().expect("pending step up") =
                        Some((model, stand_in, want_need(want), want_kind(want)));
                    (Plan::Keep, false)
                }
            }
        };
        // Tool calls never run on a server that drafts: the same model starts
        // again without its drafter. Background work doesn't wait for that.
        let drop_draft =
            matches!(want, Want::Any | Want::Request) && slot.as_ref().is_some_and(must_drop_draft);
        if drop_draft && want_need(want) == super::local_scale::Need::Background {
            local_gov::request_restart();
            if in_flight() == 0 {
                restart_locked(&mut slot, true);
            }
            return Err(DROPPING_DRAFT.into());
        }
        let again_plain = drop_draft && matches!(swap, Plan::Keep | Plan::Later { .. });
        let (swap, vision) = match (swap, slot.as_ref()) {
            (Plan::Keep | Plan::Later { .. }, Some(side)) if again_plain => {
                health::log_to(
                    config_dir,
                    "draft_off",
                    Some(super::local_spec::TOOLS_OFF),
                    None,
                );
                let again = Plan::Load {
                    model: side.model.clone(),
                    stand_in: side.stand_in,
                };
                (again, vision || side.sees_pictures())
            }
            (swap, _) => (swap, vision),
        };
        // A heavy skill without LocalAnyway never keeps or starts on a silent
        // capacity stand-in (tight memory, OOM, lighter, battery, game).
        if super::local_swap::heavy_no_downgrade() {
            let keep_why = matches!(swap, Plan::Keep | Plan::Later { .. })
                .then(|| slot.as_ref().and_then(|s| s.stand_in))
                .flatten()
                .filter(|s| s.is_capacity_downgrade());
            let load_why = match &swap {
                Plan::Load { stand_in, .. } => stand_in.filter(|s| s.is_capacity_downgrade()),
                _ => None,
            };
            if let Some(why) = keep_why.or(load_why) {
                return Err(format!(
                    "heavy skill needs confirmation before running as {}",
                    why.reason()
                ));
            }
        }
        // Fail closed when coding_only() or non_coding_only() is active and the
        // chosen/running model is forbidden for the surface (unless reusing the
        // already-loaded local model in local-only mode).
        if matches!(want, Want::Any | Want::Request) && !allow_loaded_reuse {
            let target_path: Option<&Path> = match &swap {
                Plan::Load { model, .. } => Some(model.as_path()),
                Plan::Keep | Plan::Later { .. } => slot.as_ref().map(|s| s.model.as_path()),
            };
            if let Some(target_model) = target_path
                && !super::local_swap::path_allowed(target_model)
            {
                if super::local_swap::coding_only() {
                    return Err(super::local::no_coding_local_fail_reason());
                }
                if super::local_swap::non_coding_only() {
                    return Err("No non-coding local model fits this turn.".into());
                }
            }
        }
        let mut _step_guard: Option<LoadStepGuard> = None;
        let (model, stand_in) = match swap {
            Plan::Keep | Plan::Later { .. } => (resolved_home.clone(), None),
            Plan::Load { model, stand_in } => {
                // The same file, already serving, is not a switch. A path
                // that only looks different (a symlink, a prefix) must not
                // stop the server and start it again on the next turn.
                if !drop_draft
                    && slot.as_ref().is_some_and(|side| {
                        side.alive()
                            && same_file(&side.model, &model)
                            && side.sees_pictures() == vision
                    })
                {
                    let side = slot.as_ref().expect("same model file");
                    side.last_used_secs.store(unix_secs(), Ordering::SeqCst);
                    note_chat_request(want);
                    return Ok((side.busy(), false));
                }
                PENDING_STEP_UP.lock().expect("pending step up").take();
                // Only a chat's ask swaps with requests in flight, and only
                // background ones (see `local_swap::plan`): new requests wait
                // while they finish, and any still running at ASK_DRAIN are cut.
                if slot.is_some() && in_flight() > 0 {
                    STARTING.store(true, Ordering::SeqCst);
                    drop(slot);
                    let idle = wait_for_idle(if again_plain && replies_in_flight() > 0 {
                        PLAIN_DRAIN
                    } else {
                        ASK_DRAIN
                    });
                    slot = global_slot().lock().expect("sidecar global");
                    STARTING.store(false, Ordering::SeqCst);
                    LOAD_DONE.notify_all();
                    if !idle && again_plain && replies_in_flight() > 0 {
                        local_gov::request_restart();
                        return Err(DROPPING_DRAFT.into());
                    }
                    if !idle {
                        health::log_to(
                            config_dir,
                            "swap",
                            Some("cut background work still running for a chat's ask"),
                            None,
                        );
                    }
                    if let Some(why) = refused(want) {
                        return Err(why.into());
                    }
                }
                if let Some(side) = slot.take() {
                    _step_guard.get_or_insert_with(|| LoadStepGuard);
                    let old_name = display_model_name(&side.model);
                    emit_load_step("unloading", &old_name, format!("Unloading {old_name}"));
                    health::log_to(config_dir, "swap", Some(&swap_note(&model, stand_in)), None);
                    LAST_SWAP_SECS.store(unix_secs(), Ordering::SeqCst);
                    retire(side);
                }
                (model, stand_in)
            }
        };
        if let Some(side) = slot.as_ref() {
            side.last_used_secs.store(unix_secs(), Ordering::SeqCst);
            note_chat_request(want);
            return Ok((side.busy(), deferred_busy));
        }
        // Background work never wakes the model: with none loaded it gets
        // no server, and the caller answers without the device.
        if matches!(want, Want::Request) && want_need(want) == super::local_scale::Need::Background
        {
            drop(slot);
            return Ok((busy(), false));
        }
        if local_gov::paused() {
            drop(slot);
            tick_governor();
            return Err(format!(
                "the on-device model is paused because {}",
                local_gov::reason()
            ));
        }
        local_gov::may_start(unix_ms())?;
        STARTING.store(true, Ordering::SeqCst);
        let generation = WARM_GEN.load(Ordering::SeqCst);
        // The slot is free while the server loads: Settings, the governor
        // and a stop never wait for a cold start.
        drop(slot);
        _step_guard.get_or_insert_with(|| LoadStepGuard);
        let next_name = display_model_name(&model);
        emit_load_step("loading", &next_name, format!("Loading {next_name}"));
        let began = Instant::now();
        let home = resolved_home;
        let paths = SidecarPaths {
            binary: paths.binary,
            model,
        };
        let measured = paths.model.clone();
        let cached = super::local_warm::resident_pct(&measured);
        let (started, model, stand_in) =
            start_or_stand_in(config_dir, &home, paths, stand_in, vision);
        let mut slot = global_slot().lock().expect("sidecar global");
        STARTING.store(false, Ordering::SeqCst);
        LOAD_DONE.notify_all();
        match started {
            // A stop, governor pause, or a switch came while it loaded: this
            // server is out of date. Drop it and plan again.
            Ok(side)
                if WARM_GEN.load(Ordering::SeqCst) != generation
                    || local_gov::paused()
                    || refused(want).is_some() =>
            {
                drop(side)
            }
            Ok(mut side) => {
                side.stand_in = stand_in;
                side.idle_unload_secs =
                    learned_idle(config_dir, &side.model, side.idle_unload_secs);
                let name = model.file_name().map(|n| n.to_string_lossy());
                let ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
                // A stand-in loaded another file than the one measured.
                let cached = cached.filter(|_| model == measured);
                let draft = side.launch.as_ref().and_then(|l| l.draft.as_deref());
                let detail = super::local_warm::start_detail(name.as_deref(), cached, draft);
                health::log_to(config_dir, "start", detail.as_deref(), Some(ms));
                // Route metrics: the call that triggered this load reads it once.
                super::log::note_load_ms(ms);
                // The next swap's load estimate scales this by file size.
                if let Ok(meta) = std::fs::metadata(&model) {
                    super::switch_cost::note_local_load(meta.len() / (1024 * 1024), ms);
                }
                // Later→Load promotion: one swap record after the model actually
                // started (log_start saw Later and skipped the swap fields).
                if promoted_later_load {
                    let to_id = routing_model_id(&side.model);
                    let pending = super::light_start::pending_swap();
                    let trigger =
                        pending
                            .as_ref()
                            .map(|p| p.trigger.clone())
                            .unwrap_or_else(|| {
                                super::sticky::SwapTrigger::TaskClassSustained
                                    .code()
                                    .to_string()
                            });
                    let base_evidence = pending
                        .as_ref()
                        .map(|p| p.evidence.as_str())
                        .unwrap_or("later_promoted");
                    let (to_model, evidence) =
                        swap_log_after_start(true, &to_id, Some(to_id.as_str()), base_evidence);
                    super::light_start::log_swap(
                        &config_dir.join("local"),
                        unix_ms(),
                        from_before_promote.as_deref(),
                        to_model.as_deref(),
                        &trigger,
                        &evidence,
                        pending
                            .as_ref()
                            .and_then(|p| p.conversation_hash.as_deref()),
                        pending.as_ref().map(|p| p.turn_index),
                    );
                }
                super::local_warm::note_loaded();
                after_kv_load(&side);
                super::local_bench::spawn_first_load_bench(
                    config_dir.to_path_buf(),
                    side.base_url(),
                    side.token.clone(),
                    side.model.clone(),
                    side.routed,
                    side.verify_backend(),
                    side.bench_engine.clone(),
                );
                set_last_error(None);
                note_chat_request(want);
                let busy = side.busy();
                *slot = Some(side);
                return Ok((busy, false));
            }
            Err(e) => {
                local_gov::start_failed(unix_ms());
                health::log_to(config_dir, health::start_failure(&e), Some(&e), None);
                // Promoted Later that failed to start: record the failure, never
                // a successful to_model.
                if promoted_later_load {
                    let pending = super::light_start::pending_swap();
                    let trigger =
                        pending
                            .as_ref()
                            .map(|p| p.trigger.clone())
                            .unwrap_or_else(|| {
                                super::sticky::SwapTrigger::TaskClassSustained
                                    .code()
                                    .to_string()
                            });
                    let base_evidence = pending
                        .as_ref()
                        .map(|p| p.evidence.as_str())
                        .unwrap_or("later_promoted");
                    let (to_model, evidence) = swap_log_after_start(false, "", None, base_evidence);
                    super::light_start::log_swap(
                        &config_dir.join("local"),
                        unix_ms(),
                        from_before_promote.as_deref(),
                        to_model.as_deref(),
                        &trigger,
                        &evidence,
                        pending
                            .as_ref()
                            .and_then(|p| p.conversation_hash.as_deref()),
                        pending.as_ref().map(|p| p.turn_index),
                    );
                }
                set_last_error(Some(e.clone()));
                return Err(e);
            }
        }
    }
}

/// Binary and model for a start, or why there are none.
fn runtime_paths(config_dir: &Path) -> Result<SidecarPaths, String> {
    match runtime(config_dir) {
        Runtime::NoModel => Err(no_model_reason(config_dir)),
        r @ Runtime::Missing => Err(runtime_label(&r)),
        _ => resolve_paths(config_dir).ok_or_else(|| runtime_label(&Runtime::Missing)),
    }
}

/// What a start gave: the server or why not, the model it loaded and why it
/// stands in for the pick.
type Started = (
    Result<Sidecar, String>,
    PathBuf,
    Option<super::local_swap::StandIn>,
);

/// [`start`], and a smaller model on disk in its place when the start ran
/// out of memory (one step). `home` is the Settings pick. Returns what
/// started, the model it loaded and why it stands in; a server that started
/// keeps the models refused on the way. `vision` starts the model with its
/// vision projector first ([`start_seeing`]).
fn start_or_stand_in(
    config_dir: &Path,
    home: &Path,
    mut paths: SidecarPaths,
    planned: Option<super::local_swap::StandIn>,
    vision: bool,
) -> Started {
    use super::local_swap::StandIn;
    let chained = super::local_oom::walk_chain(&paths.model, |model| {
        start(&SidecarPaths {
            binary: paths.binary.clone(),
            model: model.to_path_buf(),
        })
    });
    if let Some((started, model)) = chained {
        return (started, model, None);
    }
    let mut holds = Vec::new();
    if vision {
        // Keep loaded and a forced file keep the pick: only it may load its
        // projector.
        let pick_only = keep_loaded() || home_forced(config_dir);
        let (found, refused) = start_seeing(config_dir, home, &paths, planned, pick_only);
        holds = refused;
        if let Some(started) = found {
            return with_holds(started, holds);
        }
    }
    let disk = on_disk(config_dir);
    let mut walk: Option<StandIn> = None;
    let mut refused = super::local_swap::Refusals::default();
    let mut started = start(&paths);
    while let Err(e) = &started {
        // Forced picks and heavy skills must never silently walk down to a
        // weaker model after a start error; surface the failure directly.
        if home_forced(config_dir) || super::local_swap::heavy_no_downgrade() {
            break;
        }
        let oom_before = walk == Some(StandIn::OutOfMemory);
        let Some((model, why)) = next_step(e, &paths.model, &disk, oom_before) else {
            break;
        };
        refused
            .models
            .push((paths.model.clone(), super::local_swap::Hold::UntilUnload));
        health::log_to(config_dir, health::start_failure(e), Some(e), None);
        walk = Some(why);
        let label = stand_in_label(&model, home, planned, walk);
        health::log_to(config_dir, "swap", Some(&swap_note(&model, label)), None);
        paths.model = model;
        started = start(&paths);
    }
    if let Ok(side) = started.as_mut() {
        note_pick_refused(home, &paths.model, &refused);
        refused.since_ms = unix_ms();
        side.refused = refused;
    }
    let label = stand_in_label(&paths.model, home, planned, walk);
    with_holds((started, paths.model, label), holds)
}

/// Vision launches a picture start found wouldn't run, to hold on the
/// server that runs after it (see [`hold_vision`]).
type VisionHolds = Vec<(PathBuf, super::local_swap::Hold)>;

/// `started` with `holds` kept on its server, when one started.
fn with_holds(started: Started, holds: VisionHolds) -> Started {
    if let Ok(side) = &started.0 {
        for (model, hold) in holds {
            hold_vision(&side.token, model, hold);
        }
    }
    started
}

/// [`start_vision`] for the model in `paths`, else for the next smaller
/// model on disk whose projector this engine loads ([`next_seeing`]), until
/// one starts with its projector. A start that shed its projector tries the
/// next one too; when none is left, the planned model runs as it started,
/// and a smaller one stops so the planned model runs instead: no smaller
/// model stands in without seeing the picture. `None` starts the planned
/// model without a projector. With `pick_only` (Keep loaded, a forced file)
/// only the planned model is tried. Each model that didn't run with its
/// projector comes back to be held, so the next picture turn doesn't try it
/// again (it may still fit without its projector, so the walk holds nothing
/// against it).
fn start_seeing(
    config_dir: &Path,
    home: &Path,
    paths: &SidecarPaths,
    planned: Option<super::local_swap::StandIn>,
    pick_only: bool,
) -> (Option<Started>, VisionHolds) {
    use super::local_swap::{Hold, StandIn};
    let disk = on_disk(config_dir);
    let seeing = autoconfig::vision_view(&paths.binary, &disk);
    let mut holds = VisionHolds::new();
    let mut model = paths.model.clone();
    loop {
        let try_paths = SidecarPaths {
            binary: paths.binary.clone(),
            model: model.clone(),
        };
        let label = if model == paths.model {
            planned
        } else {
            (model != home).then_some(StandIn::Vision)
        };
        let next = next_seeing(&model, &disk, &seeing, pick_only);
        match start_vision(&try_paths) {
            Ok(side) if side.sees_pictures() => return (Some((Ok(side), model, label)), holds),
            // Its projector came off at start.
            Ok(side) => {
                health::log_to(config_dir, "vision_off", Some(PROJECTOR_SHED), None);
                holds.push((model.clone(), Hold::UntilUnload));
                match &next {
                    Some(_) => side.stop(),
                    None if model == paths.model => {
                        return (Some((Ok(side), model, label)), holds);
                    }
                    None => {
                        side.stop();
                        return (None, holds);
                    }
                }
            }
            Err(e) => {
                health::log_to(config_dir, "vision_off", Some(&e), None);
                let hold = match autoconfig::vision_fit(&paths.binary, &model, None) {
                    Err(autoconfig::VisionRefusal::Room(r)) => Hold::Pair(r),
                    _ => Hold::UntilUnload,
                };
                holds.push((model.clone(), hold));
            }
        }
        let Some(next) = next else {
            return (None, holds);
        };
        health::log_to(
            config_dir,
            "swap",
            Some(&swap_note(&next, Some(StandIn::Vision))),
            None,
        );
        model = next;
    }
}

/// The health log's note when a start ran only once its projector came off.
const PROJECTOR_SHED: &str = "the model started only without its vision projector";

/// The model [`start_seeing`] tries after `model`: the biggest smaller one
/// on disk whose projector this engine loads (`seeing`). None with
/// `pick_only`, or for a model the catalog doesn't list.
fn next_seeing(
    model: &Path,
    disk: &[(&'static LocalModel, PathBuf)],
    seeing: &[&'static str],
    pick_only: bool,
) -> Option<PathBuf> {
    if pick_only {
        return None;
    }
    let size = super::local_swap::catalog_for(model)?.run_mb;
    disk.iter()
        .filter(|(m, _)| m.run_mb < size && seeing.contains(&m.id))
        .max_by_key(|(m, _)| m.run_mb)
        .map(|(_, p)| p.clone())
}

/// The last time the walk refused the pick: the pick, and the model that
/// started in its place. It outlives that model's unload, so the speed test
/// still times the model that runs for the pick; the pick loading clears it.
static PICK_REFUSED: Mutex<Option<(PathBuf, PathBuf)>> = Mutex::new(None);

/// Keep [`PICK_REFUSED`] after a walk for the pick `home` started `started`
/// with `refused` on the way.
pub(crate) fn note_pick_refused(
    home: &Path,
    started: &Path,
    refused: &super::local_swap::Refusals,
) {
    let Ok(mut last) = PICK_REFUSED.lock() else {
        return;
    };
    if started == home {
        *last = None;
    } else if refused.models.iter().any(|(m, _)| m == home) {
        *last = Some((home.to_path_buf(), started.to_path_buf()));
    }
}

/// The model that started in place of `pick` the last time a start refused
/// it, until the pick itself loads.
pub fn stand_in_for_refused(pick: &Path) -> Option<PathBuf> {
    let last = PICK_REFUSED.lock().ok()?;
    last.as_ref()
        .filter(|(p, _)| p == pick)
        .map(|(_, s)| s.clone())
}

/// One step of [`start_or_stand_in`]'s walk after `failed` gave `err`: a
/// smaller model on disk when it ran out of memory, once. After one
/// (`oom_before`) the walk stops.
fn next_step(
    err: &str,
    failed: &Path,
    disk: &[(&'static LocalModel, PathBuf)],
    oom_before: bool,
) -> Option<(PathBuf, super::local_swap::StandIn)> {
    if oom_before || !err.starts_with(OUT_OF_MEMORY) {
        return None;
    }
    super::local_swap::out_of_memory_stand_in(failed, disk)
        .map(|m| (m, super::local_swap::StandIn::OutOfMemory))
}

/// Why `model` runs instead of the pick `home`: the plan's reason
/// (`planned`) when the walk didn't step (`walk` is `None`) or still runs a
/// bigger model than the pick, none when it landed on the pick itself, else
/// the walk's reason.
fn stand_in_label(
    model: &Path,
    home: &Path,
    planned: Option<super::local_swap::StandIn>,
    walk: Option<super::local_swap::StandIn>,
) -> Option<super::local_swap::StandIn> {
    let Some(why) = walk else {
        return planned;
    };
    if model == home {
        return None;
    }
    let size = |p: &Path| super::local_swap::catalog_for(p).map(|m| m.run_mb);
    match (size(model), size(home)) {
        (Some(m), Some(h)) if m > h => planned,
        _ => Some(why),
    }
}

/// Wakes loads waiting for another load to finish (see [`load`]).
static LOAD_DONE: Condvar = Condvar::new();
/// A warm relaunch is starting its new server on its own thread.
static RELAUNCHING: AtomicBool = AtomicBool::new(false);
/// The config folder the last load used, for a reload after a governor restart.
static LAST_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// How a governor restart reaches the new launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relaunch {
    /// The new plan matches the running one: nothing restarts.
    Skip,
    /// Start the new server beside the running one, switch, then retire the old.
    Warm,
    /// Not enough memory for both: stop, then start.
    Cold,
}

/// How to relaunch from `running` to `next` (`None` is the one-shot
/// defaults, which a level change never alters); `fits_beside` is only
/// asked when the launches differ.
pub fn relaunch_kind(
    running: Option<&LaunchArgs>,
    next: Option<&LaunchArgs>,
    fits_beside: impl FnOnce(&LaunchArgs) -> bool,
) -> Relaunch {
    match (running, next) {
        (None, None) => Relaunch::Skip,
        (Some(r), Some(n)) if autoconfig::same_launch(r, n) => Relaunch::Skip,
        (_, Some(n)) if fits_beside(n) => Relaunch::Warm,
        _ => Relaunch::Cold,
    }
}

/// A restart is due and the slot is locked: skip it when the plan is the
/// same, start a warm relaunch when both servers fit, else stop the running
/// one (only with nothing in flight). `reload` starts the stopped model
/// again in the background, so the next request finds it warm.
fn restart_locked(slot: &mut Option<Sidecar>, reload: bool) {
    let Some(side) = slot.as_ref().filter(|s| s.alive()) else {
        if in_flight() == 0 {
            local_gov::clear_restart();
        }
        return;
    };
    if RELAUNCHING.load(Ordering::SeqCst) {
        return;
    }
    // A warm relaunch cuts what still runs after its drain. Dropping a drafter
    // is never worth a reply, so the restart stays due until nothing runs.
    if must_drop_draft(side) && in_flight() > 0 {
        return;
    }
    let kind = if side.failed_chat_allocation.load(Ordering::SeqCst) {
        // Never keep or warm-overlap a router already known to fail this
        // placement. The cold path waits for all current requests to finish.
        Relaunch::Cold
    } else {
        // A launch that carries its projector keeps it while it still fits.
        let next = side
            .sees_pictures()
            .then(|| autoconfig::replan_vision_for(&side.binary, &side.model))
            .flatten()
            .or_else(|| autoconfig::replan_for(&side.binary, &side.model));
        relaunch_kind(
            side.launch.as_ref(),
            next.as_ref().map(|(l, _, _)| l),
            |n| autoconfig::warm_fits(&side.model, n),
        )
    };
    match kind {
        Relaunch::Skip => {
            local_gov::clear_restart();
            health::log("relaunch", Some("skipped: same launch"));
        }
        Relaunch::Warm => {
            local_gov::clear_restart();
            let sees_pictures = side.sees_pictures();
            let paths = SidecarPaths {
                binary: side.binary.clone(),
                model: side.model.clone(),
            };
            relaunch_warm(
                paths,
                side.port,
                (side.stand_in, side.refused.clone()),
                side.idle_unload_secs,
                sees_pictures,
            );
        }
        Relaunch::Cold if in_flight() == 0 => {
            local_gov::clear_restart();
            if let Some(side) = slot.take() {
                retire(side);
                health::log("stop", Some("the governor restarted it"));
            }
            if reload {
                reload_in_background();
            }
        }
        Relaunch::Cold => {}
    }
}

/// Start the relaunched server beside the running one on its own thread,
/// then switch requests to it and drain the old one.
fn relaunch_warm(
    paths: SidecarPaths,
    old_port: u16,
    (stand_in, refused): (
        Option<super::local_swap::StandIn>,
        super::local_swap::Refusals,
    ),
    idle: u64,
    sees_pictures: bool,
) {
    if RELAUNCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let generation = WARM_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let paths = super::local_engine_ab::repick(&paths);
        let free = Some(autoconfig::replan_free());
        let planned = if sees_pictures {
            autoconfig::vision_launch_with(&paths.binary, &paths.model, free)
        } else {
            autoconfig::launch_with(&paths.binary, &paths.model, free)
        };
        let started = planned.and_then(|planned| start_planned(&paths, planned));
        let mut slot = global_slot().lock().expect("sidecar global");
        match started {
            Ok(mut new) => {
                let current = slot.as_ref().is_some_and(|s| s.port == old_port)
                    && WARM_GEN.load(Ordering::SeqCst) == generation;
                if current {
                    new.stand_in = stand_in;
                    new.refused = refused;
                    new.idle_unload_secs = idle;
                    after_kv_load(&new);
                    let old = slot.replace(new);
                    if let (Some(o), Some(n)) = (
                        old.as_ref().and_then(|o| o.managed.as_ref()),
                        slot.as_ref().and_then(|n| n.managed.as_ref()),
                    ) {
                        safety::transfer(o, n);
                    }
                    drop(slot);
                    health::log("relaunch", Some("warm"));
                    if let Some(old) = old {
                        drain(old, DRAIN_DEADLINE);
                    }
                } else {
                    drop(slot);
                    drop(new);
                }
            }
            // The old server keeps answering; the next level change tries again.
            Err(e) => {
                drop(slot);
                health::log("relaunch", Some(&e));
            }
        }
        RELAUNCHING.store(false, Ordering::SeqCst);
    });
}

/// Stop `old` once its own requests are done, or at `deadline` (the
/// requests still running on it are cut), then take the free-VRAM baseline
/// again now its memory is back.
fn drain(old: Sidecar, deadline: Duration) {
    std::thread::spawn(move || {
        let until = Instant::now() + deadline;
        while old.in_flight.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(HEALTH_POLL);
        }
        old.stop();
        drop(old);
        autoconfig::refresh_resident();
    });
}

/// Load the model again on its own thread after a governor stop.
fn reload_in_background() {
    let Some(dir) = LAST_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    if WARMING.swap(true, Ordering::SeqCst) {
        return;
    }
    let warming = WarmingGuard;
    let generation = WARM_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let _warming = warming;
        if load(&dir, Want::Warm(generation)).is_ok() {
            health::log_to(
                &dir,
                "warm",
                Some("reloaded after a governor restart"),
                None,
            );
        }
    });
}

/// How [`start`]'s out-of-memory error begins.
const OUT_OF_MEMORY: &str = "the local model ran out of memory";

/// A chat quiet this long has finished its task: a step up may load.
pub const QUIET_SECS: u64 = 20;

/// A bigger model [`super::local_swap::plan`] wants once the chat is quiet,
/// and the need it was for.
/// A step up waiting for a quiet chat: the model, why, and the need and
/// task kind it was for.
type StepUp = (
    PathBuf,
    Option<super::local_swap::StandIn>,
    super::local_scale::Need,
    Option<TaskKind>,
);

static PENDING_STEP_UP: Mutex<Option<StepUp>> = Mutex::new(None);

/// A keep-warm load plans for the need it warms for; a request for its own.
fn want_need(want: Want) -> super::local_scale::Need {
    match want {
        Want::Warm(_) => *WARM_NEED.lock().expect("warm need"),
        Want::CoRun(_) => super::local_scale::Need::Normal,
        Want::Any | Want::Request => super::local_scale::current_need(),
    }
}

fn note_chat_request(want: Want) {
    if !unprompted(want) && want_need(want) != super::local_scale::Need::Background {
        super::local_habit::note_request(unix_secs());
    }
}

/// A keep-warm load plans for the task kind it warms for; a request for
/// its own.
fn want_kind(want: Want) -> Option<TaskKind> {
    match want {
        Want::Warm(_) => *WARM_KIND.lock().expect("warm kind"),
        Want::CoRun(_) => None,
        Want::Any | Want::Request => super::local_task::current_kind(),
    }
}

/// The task kind a keep-warm load plans for: a step up's, else none.
static WARM_KIND: Mutex<Option<TaskKind>> = Mutex::new(None);

/// The latest task kind other than everyday chat, so the idle tick can
/// RAM-warm the model best at it.
static LAST_TASK_KIND: Mutex<Option<TaskKind>> = Mutex::new(None);

/// The need a keep-warm load plans for: a step up's, else Normal.
static WARM_NEED: Mutex<super::local_scale::Need> = Mutex::new(super::local_scale::Need::Normal);

/// When the running model was last swapped for another.
/// Behavior's quiet hours are on now, as the shell's clock reads them. Set by
/// the sampler; the habit warm-up and the swap-back load stay off while it is
/// set, and an idle model is unloaded.
static QUIET_HOURS: AtomicBool = AtomicBool::new(false);

/// The sampler's reading of the quiet-hours window.
pub fn set_quiet_hours(on: bool) {
    QUIET_HOURS.store(on, Ordering::SeqCst);
}

fn quiet_hours() -> bool {
    QUIET_HOURS.load(Ordering::SeqCst)
}

static LAST_SWAP_SECS: AtomicU64 = AtomicU64::new(0);

/// The model the idle timer last unloaded, and when.
static LAST_IDLE_UNLOAD: Mutex<Option<(PathBuf, u64)>> = Mutex::new(None);

/// The catalog chat models on disk: downloads in the models folders, plus
/// added files that match a catalog chat model so Auto can score them.
pub(super) fn on_disk(config_dir: &Path) -> Vec<(&'static LocalModel, PathBuf)> {
    let dirs: Vec<PathBuf> = [
        user_models_dir_for(config_dir),
        Some(config_dir.join("models")),
    ]
    .into_iter()
    .flatten()
    .collect();
    super::local_swap::with_own(super::local_swap::on_disk(&dirs), &own_files(config_dir))
}

/// An 18+ turn has an uncensored chat model here: the pick is an
/// abliterated or Heretic build, or one is on disk for the swap planner to
/// hand the turn to. No model at all counts as ready here: the "none set
/// up" line covers that.
pub fn uncensored_ready(config_dir: &Path) -> bool {
    let Some(paths) = resolve_paths(config_dir) else {
        return true;
    };
    super::local_swap::uncensored_ready(&paths.model, &on_disk(config_dir))
}

/// The running server loaded a drafter file beside its model.
fn loaded_paired(s: &Sidecar) -> bool {
    s.launch
        .as_ref()
        .and_then(|l| l.draft.as_ref())
        .is_some_and(|d| d.model.is_some())
}

/// What the swap planner needs from a running server: it loaded a drafter
/// file, and the models refused before it still held (see
/// [`super::local_swap::held`]). `room` is the sampler's reading and when it
/// was taken; one older than the server doesn't count.
fn running_view(
    running: Option<&Sidecar>,
    room: Option<(super::local_scale::Room, u64)>,
) -> (bool, Vec<PathBuf>) {
    let Some(s) = running else {
        return (false, Vec::new());
    };
    let now = hold_now(s.refused.since_ms, room);
    (loaded_paired(s), s.refused.holding(&now))
}

/// What a hold taken at `since_ms` is checked against: the governor state,
/// and the room reading (when newer than the hold) with the running model's
/// own memory added back, as a fresh start would see it.
fn hold_now(
    since_ms: u64,
    room: Option<(super::local_scale::Room, u64)>,
) -> super::local_swap::HoldNow {
    let free = room.filter(|(_, at)| *at >= since_ms).map(|(r, _)| {
        let now = autoconfig::FreeNow {
            vram_free_mb: r.free_vram_mb,
            ram_free_mb: Some(r.free_ram_mb),
        };
        autoconfig::with_own(now, autoconfig::own_use())
    });
    super::local_swap::HoldNow {
        state: autoconfig::state(),
        free,
    }
}

/// Vision launches found not to run while one server ran (keyed by its
/// token, new with every start): a picture turn doesn't stop that server for
/// one of them again until its hold releases (more free memory where it was
/// sized, another governor state) or the server stops.
static VISION_HOLDS: Mutex<Option<(String, super::local_swap::Refusals)>> = Mutex::new(None);

/// Hold `model`'s vision launch while the server with `token` runs.
fn hold_vision(token: &str, model: PathBuf, hold: super::local_swap::Hold) {
    let mut holds = VISION_HOLDS.lock().unwrap_or_else(|e| e.into_inner());
    match holds.as_mut() {
        Some((t, r)) if t == token => {
            r.models.retain(|(m, _)| *m != model);
            r.models.push((model, hold));
        }
        _ => {
            *holds = Some((
                token.to_string(),
                super::local_swap::Refusals {
                    models: vec![(model, hold)],
                    since_ms: unix_ms(),
                },
            ));
        }
    }
}

/// The models whose vision launch is held while the server with `token`
/// runs (see [`hold_vision`]).
fn vision_held(token: &str, room: Option<(super::local_scale::Room, u64)>) -> Vec<PathBuf> {
    let holds = VISION_HOLDS.lock().unwrap_or_else(|e| e.into_inner());
    match holds.as_ref() {
        Some((t, r)) if t == token => r.holding(&hold_now(r.since_ms, room)),
        _ => Vec::new(),
    }
}

/// How long a picture turn waits for the requests on a server that can't see
/// it before the swap stops that server anyway. Background helpers (ask
/// offers, the pulse writer) send their own requests right after each
/// person message, so something is nearly always in flight then.
pub const VISION_DRAIN: Duration = Duration::from_secs(20);

/// How a [`wait_for_vision`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drain {
    /// Nothing is in flight, or nothing needed waiting for.
    Free,
    /// Requests were still in flight at the deadline.
    TimedOut,
    Cancelled,
}

/// For a picture turn: when the model loaded now can't see pictures and a
/// model on disk can, wait up to `deadline` for the requests on it to
/// finish, so the swap to a model that sees doesn't cut them. Past the
/// deadline the swap goes ahead (it stops the old server before the new one
/// starts, so the two never share memory). The slot isn't held meanwhile.
pub fn wait_for_vision(
    config_dir: &Path,
    deadline: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Drain {
    let needed = {
        let slot = global_slot().lock().unwrap_or_else(|e| e.into_inner());
        slot.as_ref().is_some_and(|s| {
            // A model that can see, and whose launch isn't held.
            let held = vision_held(&s.token, super::local_scale::room_at(unix_ms()));
            let free = |id: &&'static str| {
                !held
                    .iter()
                    .any(|p| super::local_swap::catalog_for(p).is_some_and(|m| m.id == *id))
            };
            let added = || {
                super::local_swap::catalog_for(&s.model).is_none()
                    && !held.contains(&s.model)
                    && autoconfig::projector_args(&s.binary, &s.model).is_ok()
            };
            !s.sees_pictures()
                && (autoconfig::vision_view(&s.binary, &on_disk(config_dir))
                    .iter()
                    .any(free)
                    || added())
        })
    };
    if !needed {
        return Drain::Free;
    }
    wait_until_idle(deadline, cancelled)
}

/// Wait up to `deadline` for no request to be in flight.
fn wait_until_idle(deadline: Duration, cancelled: &dyn Fn() -> bool) -> Drain {
    let until = Instant::now() + deadline;
    loop {
        if cancelled() {
            return Drain::Cancelled;
        }
        if in_flight() == 0 {
            return Drain::Free;
        }
        if Instant::now() >= until {
            return Drain::TimedOut;
        }
        std::thread::sleep(HEALTH_POLL);
    }
}

/// True when `loaded_path` corresponds to `model_id` (catalog id, `local:<id>`,
/// full path, or GGUF filename).
pub(crate) fn model_matches_id(loaded_path: &Path, model_id: &str) -> bool {
    let raw = model_id.trim();
    if raw.is_empty() {
        return false;
    }
    let bare = raw.strip_prefix(super::local::LOCAL_PREFIX).unwrap_or(raw);
    if super::local_swap::catalog_for(loaded_path).is_some_and(|m| m.id == bare) {
        return true;
    }
    loaded_path == Path::new(raw) || loaded_path.file_name().and_then(|n| n.to_str()) == Some(bare)
}

fn resolve_requested_home(
    config_dir: &Path,
    default_home: &Path,
    requested_model: Option<&str>,
    on_disk: &[(&'static LocalModel, PathBuf)],
    running: Option<&Sidecar>,
) -> (PathBuf, bool) {
    if home_forced(config_dir) {
        return (default_home.to_path_buf(), false);
    }
    let Some(raw) = requested_model.map(str::trim).filter(|s| !s.is_empty()) else {
        return (default_home.to_path_buf(), false);
    };
    if raw == super::local::PROVIDER_LOCAL || super::local::TIERS.contains(&raw) {
        return (default_home.to_path_buf(), false);
    }
    let bare = raw.strip_prefix(super::local::LOCAL_PREFIX).unwrap_or(raw);
    let same_as_running = |p: &Path| running.is_some_and(|s| s.model == *p);
    if let Some((_, p)) = on_disk.iter().find(|(m, p)| {
        m.id == bare || *p == Path::new(raw) || p.file_name().and_then(|n| n.to_str()) == Some(bare)
    }) {
        // Naming the already-loaded resident model is not a UserPick.
        return (p.clone(), !same_as_running(p));
    }
    if let Some(side) = running
        && model_matches_id(&side.model, raw)
        && side.model.is_file()
    {
        return (side.model.clone(), false);
    }
    if let Some(p) = own_files(config_dir)
        .into_iter()
        .find(|p| *p == Path::new(raw) || p.file_name().and_then(|n| n.to_str()) == Some(bare))
    {
        return (p.clone(), !same_as_running(&p));
    }
    (default_home.to_path_buf(), false)
}

#[cfg_attr(not(test), allow(dead_code))]
fn swap_plan(
    config_dir: &Path,
    home: &Path,
    running: Option<&Sidecar>,
    want: Want,
) -> (Plan, bool) {
    let (plan, vision, _, _) = swap_plan_for(config_dir, home, running, want, None);
    (plan, vision)
}

/// What the next load runs: the pick (or `requested_model` when resolved from
/// `local_ladder` / `LocalSource`), or another model on disk for a reason
/// [`super::local_swap::plan`] gives, and whether it loads its vision
/// projector: a request whose newest message carries a picture plans with
/// [`super::local_swap::vision_plan`] when what runs can't see it, and
/// keeps what runs when it can. The caller holds the slot.
fn swap_plan_for(
    config_dir: &Path,
    default_home: &Path,
    running: Option<&Sidecar>,
    want: Want,
    requested_model: Option<&str>,
) -> (Plan, bool, PathBuf, bool) {
    let loaded = running.map(|s| (s.model.as_path(), s.stand_in));
    let on_disk = on_disk(config_dir);
    let (home, explicit_pick) =
        resolve_requested_home(config_dir, default_home, requested_model, &on_disk, running);
    // Background work never loads a model, so it never asks the engine
    // which models can see pictures.
    let binary = match running {
        _ if want_need(want) == super::local_scale::Need::Background => None,
        Some(s) => Some(s.binary.clone()),
        None => resolve_paths(config_dir).map(|p| p.binary),
    };
    let now_ms = unix_ms();
    let scale = super::local_scale::scale_now(now_ms);
    let (loaded_paired, refused) = running_view(running, super::local_scale::room_at(now_ms));
    let task = want_kind(want);
    if let Some(k) = task.filter(|k| *k != TaskKind::Chat) {
        *LAST_TASK_KIND.lock().expect("last task kind") = Some(k);
    }
    let marks = super::local_task::marks(config_dir);
    let start = if unprompted(want) {
        None
    } else {
        super::light_start::current()
    };
    let now = super::local_swap::Now {
        home: &home,
        loaded,
        on_disk: &on_disk,
        loaded_paired,
        refused: &refused,
        low_battery: super::local::low_battery(),
        kept_loaded: keep_loaded(),
        forced: home_forced(config_dir),
        in_flight: in_flight(),
        background_in_flight: background_in_flight(),
        secs_since_swap: unix_secs().saturating_sub(LAST_SWAP_SECS.load(Ordering::SeqCst)),
        need: want_need(want),
        scale,
        task,
        dynamic: super::local_task::dynamic(config_dir),
        marks: &marks,
        chat: want_chat(want),
        explicit_pick,
        start,
        secs_since_use: secs_since_reply(now_ms),
        load_ms_per_gb: super::switch_cost::local_load_rate(),
        tier_model: super::hardware_profiler::model(),
        engine_build: nyx_core::runtime_download::marked_build(config_dir),
        residency_lock: super::sticky::residency_locked(),
    };
    if !unprompted(want) {
        let ask = super::local_swap::ask_outcome(&now)
            .map(|a| (a, super::local_swap::target_model(&now)));
        ASK_OUTCOME.with(|o| o.set(ask));
    }
    let picture = !unprompted(want)
        && want_need(want) != super::local_scale::Need::Background
        && super::local_vision::wants_picture();
    if picture {
        if running.is_some_and(Sidecar::sees_pictures) {
            return (Plan::Keep, false, home, false);
        }
        let all_seeing = binary
            .as_deref()
            .map_or_else(Vec::new, |b| autoconfig::vision_view(b, &on_disk));
        // Once the turn waited for them (see [`wait_for_vision`]), requests
        // still on the running server don't keep the picture from loading a
        // model that sees it: the swap stops that server first.
        let vnow = if super::local_vision::waited() {
            super::local_swap::Now {
                in_flight: 0,
                ..now
            }
        } else {
            now
        };
        // The launch planner checks each vision launch before what runs
        // stops: one it refuses is held, and the next is planned without it.
        let mut held = running.map_or_else(Vec::new, |s| {
            vision_held(&s.token, super::local_scale::room_at(now_ms))
        });
        loop {
            let seeing: Vec<&'static str> = all_seeing
                .iter()
                .copied()
                .filter(|id| {
                    !held
                        .iter()
                        .any(|p| super::local_swap::catalog_for(p).is_some_and(|m| m.id == *id))
                })
                .collect();
            let added = |a: &Path| {
                !held.iter().any(|h| h == a)
                    && binary
                        .as_deref()
                        .is_some_and(|b| autoconfig::projector_args(b, a).is_ok())
            };
            let Some(p) = super::local_swap::vision_plan_added(&vnow, &seeing, &added) else {
                break;
            };
            // With nothing running, the start walks down by itself.
            let (Some(s), Some(b), Plan::Load { model, .. }) = (running, binary.as_deref(), &p)
            else {
                return (p, true, home, false);
            };
            match autoconfig::vision_fit(b, model, Some(autoconfig::replan_free())) {
                Ok(()) => return (p, true, home, false),
                Err(r) => {
                    let (hold, why) = match r {
                        autoconfig::VisionRefusal::Room(r) => (
                            super::local_swap::Hold::Pair(r),
                            autoconfig::PROJECTOR_NO_ROOM.to_string(),
                        ),
                        autoconfig::VisionRefusal::Projector(r) => {
                            (super::local_swap::Hold::UntilUnload, r.to_string())
                        }
                    };
                    let note = format!("{}: {why}", swap_note(model, None));
                    health::log_to(config_dir, "vision_off", Some(&note), None);
                    hold_vision(&s.token, model.clone(), hold);
                    held.push(model.clone());
                }
            }
        }
    }
    let plan = super::local_swap::plan(now);
    if let Some(start) = start {
        log_start(config_dir, start, &plan, loaded, &home, &now, now_ms);
    }
    let deferred_busy = matches!(plan, Plan::Keep)
        && now.forced
        && !now.refused.contains(&home)
        && now.loaded.is_some_and(|(r, _)| !same_file(r, &home))
        && now.in_flight.saturating_sub(now.background_in_flight) > 0;
    (plan, false, home, deferred_busy)
}

/// Catalog id (or file name) for a model path on the routing log.
fn routing_model_id(path: &Path) -> String {
    super::local_swap::catalog_for(path).map_or_else(
        || {
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("local")
                .to_string()
        },
        |m| m.id.to_string(),
    )
}

/// One line in the local routing log for this turn: the class, what was
/// free, and the model that answers with the reason. When the plan loads or
/// swaps a model, the line also carries structured swap fields.
fn log_start(
    config_dir: &Path,
    start: super::light_start::Start,
    plan: &Plan,
    loaded: Option<(&Path, Option<super::local_swap::StandIn>)>,
    home: &Path,
    now: &super::local_swap::Now<'_>,
    now_ms: u64,
) {
    let (model, why) = match plan {
        Plan::Load { model, stand_in } => (Some(model.as_path()), *stand_in),
        Plan::Keep | Plan::Later { .. } => match loaded {
            Some((p, why)) => (Some(p), why),
            None => (Some(home), None),
        },
    };
    let Some(model) = model else {
        return;
    };
    let id = routing_model_id(model);
    let reason = why.map_or_else(|| "the Settings pick".to_string(), |w| w.reason());
    let room = now.scale.room;
    let pending = super::light_start::pending_swap();
    let from_id = loaded.map(|(p, _)| routing_model_id(p));
    let is_load = matches!(plan, Plan::Load { .. });
    let swapped = is_load && from_id.as_deref().is_none_or(|from| from != id.as_str());
    let (conv_hash, turn_index, from_owned, trigger_owned, evidence_owned) = if swapped {
        let p = pending;
        let trigger = p.as_ref().map(|p| p.trigger.clone()).unwrap_or_else(|| {
            if from_id.is_none() {
                "cold_start".into()
            } else {
                super::sticky::SwapTrigger::TaskClassSustained
                    .code()
                    .to_string()
            }
        });
        let evidence = p.as_ref().map(|p| p.evidence.clone()).unwrap_or_else(|| {
            if from_id.is_none() {
                "cold_start".into()
            } else {
                "lane_change".into()
            }
        });
        (
            p.as_ref().and_then(|p| p.conversation_hash.clone()),
            p.as_ref().map(|p| p.turn_index),
            from_id.or_else(|| p.and_then(|p| p.from_model)),
            trigger,
            evidence,
        )
    } else {
        (None, None, None, String::new(), String::new())
    };
    let swap = swapped.then_some(super::light_start::SwapFields {
        conversation_hash: conv_hash.as_deref(),
        turn_index,
        from_model: from_owned.as_deref(),
        to_model: Some(id.as_str()),
        trigger: trigger_owned.as_str(),
        evidence: evidence_owned.as_str(),
    });
    super::light_start::log_decision(
        &config_dir.join("local"),
        &super::light_start::Decision {
            at_ms: now_ms,
            start,
            model: &id,
            reason: &reason,
            free_mb: room.map(|r| super::local_scale::usable_mb(&r, 0)),
            cpu_pct: room.and_then(|r| r.cpu_busy_pct),
            on_battery: room.is_some_and(|r| r.on_battery),
            swap,
        },
    );
}

thread_local! {
    /// What this thread's last plan did with its request's ask, and the
    /// model it aimed at, for the line under the reply.
    static ASK_OUTCOME: std::cell::Cell<Option<(super::local_swap::AskOutcome, PathBuf)>> =
        const { std::cell::Cell::new(None) };
}

/// What the last plan on this thread did with its request's ask, and the
/// model it aimed at; it clears.
pub fn take_ask_outcome() -> Option<(super::local_swap::AskOutcome, PathBuf)> {
    ASK_OUTCOME.with(std::cell::Cell::take)
}

/// A request plans for its chat's tier; a keep-warm load for none.
fn want_chat(want: Want) -> Option<super::local_scale::ChatTier> {
    match want {
        Want::Warm(_) | Want::CoRun(_) => None,
        Want::Any | Want::Request => super::local_scale::current_chat(),
    }
}

/// The model `best_for` would pick for `kind` with nothing loaded, for the
/// idle tick's RAM-warm.
fn best_model_for(config_dir: &Path, home: &Path, kind: TaskKind) -> Option<PathBuf> {
    let on_disk = on_disk(config_dir);
    let marks = super::local_task::marks(config_dir);
    match super::local_swap::plan(super::local_swap::Now {
        home,
        loaded: None,
        on_disk: &on_disk,
        loaded_paired: false,
        refused: &[],
        low_battery: super::local::low_battery(),
        kept_loaded: keep_loaded(),
        forced: home_forced(config_dir),
        in_flight: 0,
        background_in_flight: 0,
        secs_since_swap: u64::MAX,
        need: super::local_scale::Need::Normal,
        scale: super::local_scale::scale_now(unix_ms()),
        task: Some(kind),
        dynamic: super::local_task::dynamic(config_dir),
        marks: &marks,
        chat: None,
        explicit_pick: false,
        start: None,
        secs_since_use: u64::MAX,
        load_ms_per_gb: super::switch_cost::local_load_rate(),
        tier_model: super::hardware_profiler::model(),
        engine_build: nyx_core::runtime_download::marked_build(config_dir),
        residency_lock: false,
    }) {
        Plan::Load {
            model,
            stand_in: Some(super::local_swap::StandIn::BestFor(_)),
        } => Some(model),
        _ => None,
    }
}

/// A model picked for the task loads now, without waiting for a quiet
/// chat, when this much of its file is already in memory: the load is then
/// a few seconds, not a read off the disk.
pub const WARM_LOAD_PCT: u8 = 80;

/// The model a game would swap `home` for, among the models on disk.
pub fn gaming_model_for(config_dir: &Path, home: &Path) -> Option<PathBuf> {
    super::local_swap::gaming_model(home, &on_disk(config_dir))
}

/// When [`tick_scale`] last saw a game running (unix ms).
static LAST_GAME_MS: AtomicU64 = AtomicU64::new(0);
/// How long after a game the pick waits to come back: post-match screens
/// and launchers finish, and a quick alt-tab back into the game swaps nothing.
pub const GAME_OVER_SECS: u64 = 45;

/// A game was last seen at `last_game_ms` and has been gone [`GAME_OVER_SECS`].
pub fn game_settled(now_ms: u64, last_game_ms: u64) -> bool {
    last_game_ms > 0 && now_ms.saturating_sub(last_game_ms) >= GAME_OVER_SECS * 1_000
}

/// Unix seconds of the last [`tick_prewarm`] look.
static LAST_PREWARM_LOOK: AtomicU64 = AtomicU64::new(0);
const PREWARM_LOOK_SECS: u64 = 60;

/// The cabin sampler's tick for RAM-warming: once a minute, read the files
/// the next load will need into the OS cache (see `local_prewarm`). That is
/// the pick and its drafter when they aren't running (after a game, an idle
/// unload or at app start), and the model a game swaps to. Shortly before a
/// usual chat time (see `local_habit`) it looks at them all again, unless a
/// game is running.
pub fn tick_prewarm(config_dir: &Path) {
    let admission = super::local_prewarm::admission_epoch();
    if !super::local_prewarm::allowed(
        super::local::switched_on(),
        quiet_hours(),
        in_flight() > 0 || super::local_resident::held() || STARTING.load(Ordering::SeqCst),
        busy_machine(),
        local_gov::level(),
    ) {
        super::local_prewarm::cancel();
        return;
    }
    let now = unix_secs();
    if super::local_prewarm::busy()
        || now.saturating_sub(LAST_PREWARM_LOOK.load(Ordering::SeqCst)) < PREWARM_LOOK_SECS
    {
        return;
    }
    LAST_PREWARM_LOOK.store(now, Ordering::SeqCst);
    let (Some(binary), Some(home)) = (find_binary(config_dir), find_model(config_dir)) else {
        return;
    };
    let Ok(slot) = global_slot().try_lock() else {
        return;
    };
    let loaded = slot.as_ref().filter(|s| s.alive()).map(|s| s.model.clone());
    drop(slot);
    let gaming =
        local_gov::gpu_contended() || super::local_scale::gaming_reason(local_gov::reason());
    let gaming_pick = gaming_model_for(config_dir, &home);
    let disk = on_disk(config_dir);
    // Smallest everyday local (gaming-safe below home, else catalog smallest
    // on disk): keep it page-cache warm so light offline/combined asks pay
    // no cold-start.
    let everyday_small = super::local_swap::gaming_model(&home, &disk).or_else(|| {
        nyx_core::local_picker::smallest().and_then(|m| {
            disk.iter()
                .find(|(row, _)| row.id == m.id)
                .map(|(_, p)| p.clone())
        })
    });
    // The model best at the latest non-chat task, so a swap to it reads
    // from memory, not the disk. Not while a game runs.
    let task_pick = (!gaming)
        .then(|| *LAST_TASK_KIND.lock().expect("last task kind"))
        .flatten()
        .and_then(|k| best_model_for(config_dir, &home, k));
    let mut files = Vec::new();
    for model in [everyday_small, Some(home), gaming_pick, task_pick]
        .into_iter()
        .flatten()
    {
        if loaded.as_ref() == Some(&model) {
            continue;
        }
        if files.iter().any(|f| f == &model) {
            continue;
        }
        let drafter = autoconfig::draft_plan(&binary, &model)
            .and_then(|p| p.draft)
            .and_then(|d| d.model);
        files.push(model);
        files.extend(drafter);
    }
    let habit = !gaming && super::local_habit::tick(now);
    if super::local_prewarm::allowed(
        super::local::switched_on(),
        quiet_hours(),
        in_flight() > 0 || super::local_resident::held() || STARTING.load(Ordering::SeqCst),
        busy_machine(),
        local_gov::level(),
    ) && super::local_prewarm::start(files, gaming, habit, admission)
        && habit
    {
        let why = Some("a usual chat time is near");
        health::log_to(config_dir, "habit_warm", why, None);
    }
}

/// The cabin sampler's tick for scaling, between requests: a step up the
/// last task wanted loads once the chat is quiet, and a bigger model that no
/// longer fits (the computer got busy) or a model that isn't the lightest
/// while a game runs stops, so the next request starts the right one.
pub fn tick_scale(config_dir: &Path) {
    let scale = super::local_scale::scale_now(unix_ms());
    if scale.gaming {
        LAST_GAME_MS.store(unix_ms(), Ordering::SeqCst);
    }
    if in_flight() > 0 || local_gov::paused() || STARTING.load(Ordering::SeqCst) {
        return;
    }
    let quiet = secs_since_use() >= QUIET_SECS;
    let pending = PENDING_STEP_UP.lock().expect("pending step up").clone();
    let mut slot = global_slot().lock().expect("sidecar global");
    if in_flight() > 0 {
        return;
    }
    let Some(side) = slot.as_ref().filter(|s| s.alive()) else {
        return;
    };
    let step_down = side.stand_in == Some(super::local_swap::StandIn::Performance)
        && super::local_swap::catalog_for(&side.model).is_some_and(|m| {
            // Sized by what it really loaded.
            let need = ld::pair_mb(m, loaded_paired(side));
            super::local_scale::step_down_due(need, &scale)
        });
    let gaming = scale.gaming && side.stand_in != Some(super::local_swap::StandIn::Gaming);
    if step_down || gaming {
        if let Some(side) = slot.take() {
            let why = if gaming {
                "a game started"
            } else {
                "the computer got busy"
            };
            let from_id = routing_model_id(&side.model);
            health::log_to(
                config_dir,
                "swap",
                Some(&format!("stopped the bigger model: {why}")),
                None,
            );
            LAST_SWAP_SECS.store(unix_secs(), Ordering::SeqCst);
            retire(side);
            super::light_start::log_swap(
                &config_dir.join("local"),
                unix_ms(),
                Some(from_id.as_str()),
                None,
                super::sticky::SwapTrigger::HardwareContention.code(),
                if gaming { "game_active" } else { "hardware" },
                None,
                None,
            );
        }
        PENDING_STEP_UP.lock().expect("pending step up").take();
        return;
    }
    // The game ended and the machine settled: the pick comes back now, in
    // the background, so the next chat doesn't run on the gaming model.
    let after_game = side.stand_in == Some(super::local_swap::StandIn::Gaming)
        && !scale.gaming
        && local_gov::level() >= nyx_core::local_governor::Level::Normal
        && game_settled(unix_ms(), LAST_GAME_MS.load(Ordering::SeqCst));
    let pending = if after_game {
        find_model(config_dir).map(|home| (home, None, super::local_scale::Need::Normal, None))
    } else {
        pending
    };
    // Quiet Hours: never promote a deferred casual step-up during an idle gap.
    if quiet_hours() && !after_game {
        PENDING_STEP_UP.lock().expect("pending step up").take();
        return;
    }
    let Some((model, stand_in, need, kind)) = pending.filter(|_| quiet) else {
        return;
    };
    // Drop a casual/general-only step-up that was armed before this guard
    // existed, or while a StartLight model is still resident.
    if defer_casual_light_step_up(Some(side), stand_in) {
        PENDING_STEP_UP.lock().expect("pending step up").take();
        return;
    }
    if side.model == model || keep_loaded() || WARMING.swap(true, Ordering::SeqCst) {
        PENDING_STEP_UP.lock().expect("pending step up").take();
        return;
    }
    let warming = WarmingGuard;
    PENDING_STEP_UP.lock().expect("pending step up").take();
    *WARM_NEED.lock().expect("warm need") = need;
    *WARM_KIND.lock().expect("warm kind") = kind;
    let from_id = slot.as_ref().map(|s| routing_model_id(&s.model));
    if let Some(side) = slot.take() {
        health::log_to(config_dir, "swap", Some(&swap_note(&model, stand_in)), None);
        LAST_SWAP_SECS.store(unix_secs(), Ordering::SeqCst);
        save_kv(&side);
        retire(side);
    }
    drop(slot);
    let planned_to = routing_model_id(&model);
    let (trigger, evidence) = if after_game {
        (
            super::sticky::SwapTrigger::HardwareContention.code(),
            "game_active",
        )
    } else {
        (
            super::sticky::SwapTrigger::TaskClassSustained.code(),
            "deferred_step_up",
        )
    };
    let dir = config_dir.to_path_buf();
    let log_dir = dir.join("local");
    let generation = WARM_GEN.load(Ordering::SeqCst);
    let why = if after_game {
        "back after the game"
    } else if matches!(stand_in, Some(super::local_swap::StandIn::BestFor(_))) {
        "switched to the model best at the task"
    } else {
        "stepped up for a hard task"
    };
    let from_owned = from_id;
    let trigger = trigger.to_string();
    let evidence = evidence.to_string();
    std::thread::spawn(move || {
        let _warming = warming;
        let started = load(&dir, Want::Warm(generation));
        // Log the model that actually started (or mark a failed start). Never
        // claim a successful swap to a planned id that never ran.
        let actual = match &started {
            Ok(_) => {
                health::log_to(&dir, "warm", Some(why), None);
                global_slot()
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().map(|s| routing_model_id(&s.model)))
            }
            Err(_) => None,
        };
        let (to_model, evidence_line) =
            swap_log_after_start(started.is_ok(), &planned_to, actual.as_deref(), &evidence);
        super::light_start::log_swap(
            &log_dir,
            unix_ms(),
            from_owned.as_deref(),
            to_model.as_deref(),
            &trigger,
            &evidence_line,
            None,
            None,
        );
        *WARM_NEED.lock().expect("warm need") = super::local_scale::Need::Normal;
        *WARM_KIND.lock().expect("warm kind") = None;
    });
}

/// The light model [`tick_swap_back`] asked its warm-up to load.
static SWAP_BACK_PICK: Mutex<Option<PathBuf>> = Mutex::new(None);

fn swap_back_pick() -> Option<PathBuf> {
    SWAP_BACK_PICK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// The cabin sampler's tick for stepping back down: a model above the
/// lightest that has sat idle past its turn's grace window (see
/// `light_start::swap_back_after`) is stopped, and the lightest model loads
/// in the background so the next quick turn finds it warm.
pub fn tick_swap_back(config_dir: &Path) {
    use super::light_start as ls;
    let now_ms = unix_ms();
    let secs_since_use = secs_since_reply(now_ms);
    if secs_since_use == u64::MAX
        || in_flight() > 0
        || local_gov::paused()
        || STARTING.load(Ordering::SeqCst)
        || keep_loaded()
        || !super::local::toggle_on()
        || busy_machine()
        || quiet_hours()
    {
        return;
    }
    let Some(start) = ls::continuing() else {
        return;
    };
    let scale = super::local_scale::scale_now(now_ms);
    let pressure = ls::pressure(&ls::Load::from_scale(&scale, false));
    let grace_secs = ls::swap_back_after(&start, pressure);
    if secs_since_use < grace_secs {
        return;
    }
    let mut slot = global_slot().lock().expect("sidecar global");
    let Some(side) = slot.as_ref().filter(|s| s.alive()) else {
        return;
    };
    let on_disk = on_disk(config_dir);
    let (_, refused) = running_view(Some(side), super::local_scale::room_at(now_ms));
    let Some(model) = super::local_swap::swap_back(&super::local_swap::SwapBack {
        running: &side.model,
        on_disk: &on_disk,
        refused: &refused,
        dynamic: super::local_task::dynamic(config_dir),
        forced: home_forced(config_dir),
        kept_loaded: keep_loaded(),
        in_flight: in_flight(),
        secs_since_swap: unix_secs().saturating_sub(LAST_SWAP_SECS.load(Ordering::SeqCst)),
        secs_since_use,
        grace_secs,
    }) else {
        return;
    };
    if WARMING.swap(true, Ordering::SeqCst) {
        return;
    }
    let warming = WarmingGuard;
    *SWAP_BACK_PICK.lock().unwrap_or_else(|e| e.into_inner()) = Some(model.clone());
    if let Some(side) = slot.take() {
        health::log_to(
            config_dir,
            "swap",
            Some(&format!(
                "{}, back after the grace window",
                swap_note(&model, Some(super::local_swap::StandIn::StartLight))
            )),
            None,
        );
        LAST_SWAP_SECS.store(unix_secs(), Ordering::SeqCst);
        save_kv(&side);
        retire(side);
    }
    drop(slot);
    let dir = config_dir.to_path_buf();
    let generation = WARM_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let _warming = warming;
        if load(&dir, Want::Warm(generation)).is_ok() {
            health::log_to(
                &dir,
                "warm",
                Some("the light model, after the grace window"),
                None,
            );
        }
        SWAP_BACK_PICK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    });
}

/// The health log's note for a swap to `model`.
fn swap_note(model: &Path, why: Option<super::local_swap::StandIn>) -> String {
    let name = model
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    match why {
        Some(super::local_swap::StandIn::LowBattery) => format!("{name} while the battery is low"),
        Some(super::local_swap::StandIn::OutOfMemory) => {
            format!("{name} because the pick ran out of memory")
        }
        Some(super::local_swap::StandIn::Gaming) => format!("{name} while a game runs"),
        Some(super::local_swap::StandIn::Lighter) => format!("{name} for a light task"),
        Some(super::local_swap::StandIn::Tight) => format!("{name} because less memory is free"),
        Some(super::local_swap::StandIn::Performance) => format!("{name} for a hard task"),
        Some(super::local_swap::StandIn::BestFor(kind)) => {
            format!("{name}, best on disk for {}", kind.words())
        }
        Some(super::local_swap::StandIn::Asked(tier, _)) => {
            format!(
                "{name} for a chat's {} ask",
                super::local_swap::tier_word(tier)
            )
        }
        Some(super::local_swap::StandIn::Vision) => format!("{name} to see a picture"),
        Some(super::local_swap::StandIn::StartLight) => format!("{name} for a quick turn"),
        None => format!("{name}, the Settings pick"),
    }
}

/// The idle timer for `model` just started: learned from how soon it came
/// back after the last idle unload, unless Settings set one.
fn learned_idle(config_dir: &Path, model: &Path, base: u64) -> u64 {
    if !super::local_perf::idle_is_default() {
        return base;
    }
    let last = LAST_IDLE_UNLOAD.lock().expect("last idle unload").take();
    let current = super::local_swap::learned_secs(config_dir, model, base);
    let Some((unloaded, at)) = last.filter(|(m, _)| m == model) else {
        return current;
    };
    let next = super::local_swap::learn(current, base, unix_secs().saturating_sub(at));
    if next != current {
        let _ = super::local_swap::save_learned(config_dir, model, next);
        health::log_to(
            config_dir,
            "idle_timer",
            unloaded.file_stem().and_then(|s| s.to_str()),
            Some(next.saturating_mul(1_000)),
        );
    }
    next
}

/// The governor's sample tick. A game wanting the GPU cuts a server running
/// on it at once, requests in flight included, and (unless paused) loads it
/// again on the CPU in the background. Otherwise, between requests, stop the
/// sidecar when the level is Unload; when a restart is due, skip it for the
/// same plan, relaunch warm when both servers fit, else stop it and load it
/// again in the background.
pub fn tick_governor() {
    super::local_pair::on_governor();
    let paused = local_gov::paused();
    let contended = local_gov::gpu_contended();
    if !(paused || contended || local_gov::restart_due()) {
        return;
    }
    let mut slot = global_slot().lock().expect("sidecar global");
    // Unloading for a game takes everything the model holds, on the CPU as
    // well as the GPU, and does not wait for requests in flight.
    let game_pause = paused && super::local_scale::gaming_reason(local_gov::reason());
    if slot
        .as_ref()
        .is_some_and(|s| (contended && s.on_gpu()) || game_pause)
    {
        cut_for_game(&mut slot);
        local_gov::clear_restart();
        if game_pause {
            local_gov::post_notice(super::local_game_reload::UNLOAD_NOTICE);
        }
        if !paused {
            reload_in_background();
        }
        return;
    }
    if paused {
        // A request may have taken its guard while this waited for the lock.
        if in_flight() > 0 {
            return;
        }
        if let Some(side) = slot.take() {
            retire(side);
            health::log("stop", Some("the governor paused it"));
        }
        local_gov::clear_restart();
        return;
    }
    restart_locked(&mut slot, true);
}

/// Unix ms when [`cut_for_game`] last cut requests in flight.
static CUT_AT_MS: AtomicU64 = AtomicU64::new(0);
/// A request that failed within this long of a cut failed because of it.
const CUT_NOTE_MS: u64 = 30_000;

/// Stop the server in `slot` now, requests in flight included: killing the
/// child closes their sockets and frees the GPU at once.
fn cut_for_game(slot: &mut Option<Sidecar>) {
    let Some(side) = slot.take() else {
        return;
    };
    let cut = side.in_flight.load(Ordering::SeqCst);
    if cut > 0 {
        CUT_AT_MS.store(unix_ms(), Ordering::SeqCst);
    }
    retire(side);
    health::log(
        "stop",
        Some(&format!("a game wanted the machine; cut {cut} running")),
    );
}

/// Why a local request just failed, when a game cut it.
pub fn cut_reason() -> Option<&'static str> {
    let at = CUT_AT_MS.load(Ordering::SeqCst);
    (at > 0 && unix_ms().saturating_sub(at) < CUT_NOTE_MS)
        .then_some("the on-device model stopped because a game started")
}

/// Tests set the same note a game cut leaves, then clear it.
#[cfg(test)]
pub(crate) fn set_cut_for_test(on: bool) {
    CUT_AT_MS.store(if on { unix_ms() } else { 0 }, Ordering::SeqCst);
}

/// Process id of the running sidecar.
pub fn global_pid() -> Option<u32> {
    let slot = global_slot().lock().expect("sidecar global");
    slot.as_ref().map(Sidecar::pid)
}

/// Where a request reaches the global sidecar.
#[derive(Clone)]
pub struct Endpoint {
    pub base_url: String,
    pub token: String,
    /// [`Sidecar::thinking`].
    pub thinking: super::local_effort::Thinking,
    /// Server slots (`-np`); 1 when the launch set none.
    pub slots: u32,
    /// The slots share one KV pool, so busy slots split its context.
    pub unified: bool,
    /// Requests on this server right now.
    pub in_flight: Arc<AtomicUsize>,
    /// [`Sidecar::sees_pictures`].
    pub sees_pictures: bool,
    /// [`Sidecar::drafting`] with a pair that hasn't passed the tool check.
    pub drafting: bool,
    /// True when launched in router mode (`--models-preset`).
    pub routed: bool,
    /// Friendly name or file stem of the loaded chat model.
    pub model_name: String,
}

/// Two paths name one model file. Equal paths match even when the file is
/// not on disk yet; otherwise the canonical path does, so a symlink is not
/// a different model.
pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// `0` is not "unload now". Settings' shortest wait is one minute; a missing
/// or cleared timeout keeps the default.
fn idle_limit(secs: u64) -> u64 {
    match secs {
        0 => super::local_perf::IDLE_UNLOAD_SECS,
        s => s,
    }
}

/// The running server would be stopped for idle before this turn uses it.
fn idle_would_unload(side: &Sidecar) -> bool {
    if in_flight() > 0 || keep_loaded() {
        return false;
    }
    let last = side
        .last_used_secs
        .load(Ordering::SeqCst)
        .max(LAST_DONE_SECS.load(Ordering::SeqCst))
        .max(LAST_NEEDED_SECS.load(Ordering::SeqCst));
    super::local_perf::idle_unload_due(last, unix_secs(), idle_limit(side.idle_unload_secs))
}

/// A live server will answer the next request without a start: it is up, and
/// its idle timeout has not run out.
pub(crate) fn answers_now() -> bool {
    let slot = global_slot().lock().expect("sidecar global");
    slot.as_ref()
        .is_some_and(|side| side.alive() && !idle_would_unload(side))
}

/// This turn will cold-start the server, or stop it and start a different
/// model file. Looking does not start or stop anything.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn will_start_or_switch(config_dir: &Path) -> bool {
    will_start_or_switch_for(config_dir, None)
}

/// [`will_start_or_switch`] honoring an explicit routed model pick (such as a
/// `local_ladder` pick). Shares the same [`promote_later`] and [`swap_plan_for`]
/// selection path as [`acquire_for_request_model`].
pub(crate) fn will_start_or_switch_for(config_dir: &Path, requested_model: Option<&str>) -> bool {
    if STARTING.load(Ordering::SeqCst) {
        return true;
    }
    let slot = global_slot().lock().expect("sidecar global");
    let Some(side) = slot.as_ref().filter(|s| s.alive()) else {
        return true;
    };
    if idle_would_unload(side) || must_drop_draft(side) {
        return true;
    }
    let Ok(paths) = runtime_paths(config_dir) else {
        return false;
    };
    let (swap, vision, _, _) = swap_plan_for(
        config_dir,
        &paths.model,
        Some(side),
        Want::Request,
        requested_model,
    );
    match promote_later(swap, Some(side)) {
        PromotedPlan::Ready(Plan::Load { ref model, .. }) => {
            !same_file(&side.model, model) || side.sees_pictures() != vision
        }
        PromotedPlan::Ready(Plan::Keep | Plan::Later { .. }) | PromotedPlan::DeferredLater(..) => {
            false
        }
    }
}

/// Base URL, token and how the model thinks of the global sidecar, when running.
pub fn global_endpoint() -> Option<Endpoint> {
    tick_idle_unload();
    let slot = global_slot().lock().expect("sidecar global");
    slot.as_ref().map(Sidecar::endpoint)
}

/// Mark the global sidecar as just used (keeps it warm).
pub fn touch_global() {
    let slot = global_slot().lock().expect("sidecar global");
    if let Some(side) = slot.as_ref() {
        side.last_used_secs.store(unix_secs(), Ordering::SeqCst);
    }
}

/// The model the device answers with, by file name (its GGUF stem): the
/// running sidecar's, else the one the next start would load.
pub fn model_name(config_dir: &Path) -> Option<String> {
    let running = global_slot()
        .lock()
        .ok()
        .and_then(|s| s.as_ref().filter(|s| s.alive()).map(|s| s.model.clone()));
    running
        .or_else(|| resolve_paths(config_dir).map(|p| p.model))
        .and_then(|m| m.file_stem().map(|s| s.to_string_lossy().into_owned()))
}

/// Settings → Local AI → "Keep the model loaded": the running sidecar takes
/// the new idle timeout at once; the next start reads it from `local_perf`.
pub fn set_idle_unload_secs(secs: u64) {
    if let Ok(mut slot) = global_slot().lock() {
        if let Some(side) = slot.as_mut() {
            side.idle_unload_secs = secs;
        }
    }
}

/// Stop the sidecar when it has been idle longer than its unload timeout.
///
/// Idle means no request in flight and none started or finished within the
/// timeout, so a long request is never cut off and the next one doesn't
/// reload a model that was just stopped.
pub fn tick_idle_unload() {
    if in_flight() > 0 {
        return;
    }
    let mut slot = global_slot().lock().expect("sidecar global");
    if stop_pending_locked(&mut slot) {
        return;
    }
    let Some(side) = slot.as_ref() else {
        return;
    };
    // A request may have taken its guard while this waited for the lock.
    if in_flight() > 0 || keep_loaded() {
        return;
    }
    let last = last_active_secs(side);
    if super::local_perf::idle_unload_due(last, unix_secs(), idle_limit(side.idle_unload_secs)) {
        if let Some(side) = slot.take() {
            *LAST_IDLE_UNLOAD.lock().expect("last idle unload") =
                Some((side.model.clone(), unix_secs()));
            save_kv(&side);
            retire(side);
            health::log("stop", Some("idle"));
        }
    }
}

/// A bounded helper may borrow an already-warm chat child. The lease is
/// acquired under the slot lock so a normal unload cannot race its request.
pub(crate) fn try_hybrid_background(
    admits: impl FnOnce(&Arc<AtomicUsize>) -> bool,
) -> Option<Busy> {
    let ready = || {
        super::local::toggle_on()
            && !quiet_hours()
            && !code_holds_sidecar()
            && !busy_machine()
            && matches!(
                local_gov::level(),
                nyx_core::local_governor::Level::Normal | nyx_core::local_governor::Level::RampUp
            )
            && !STARTING.load(Ordering::SeqCst)
            && !STOP_PENDING.load(Ordering::SeqCst)
            && in_flight() == 0
    };
    if !ready() {
        return None;
    }
    let slot = global_slot().try_lock().ok()?;
    let side = slot.as_ref()?;
    // A live router parent does not prove its chat child is resident;
    // an optional summary must not cause a child load or eviction.
    (ready() && !side.lazy() && side.alive() && !idle_would_unload(side) && admits(&side.in_flight))
        .then(|| side.busy())
}

/// A warm server nothing is using, for a one-word side question: its URL,
/// token and model file. `None` when none is up, a request runs, one is
/// starting, the governor paused it, or the slot is busy: this never waits
/// and never loads.
pub(super) fn idle_endpoint() -> Option<(String, String, PathBuf)> {
    #[cfg(test)]
    if replay::clock().is_some() {
        return None;
    }
    if in_flight() > 0 || STARTING.load(Ordering::SeqCst) || local_gov::paused() {
        return None;
    }
    let slot = global_slot().try_lock().ok()?;
    let side = slot.as_ref().filter(|s| s.alive())?;
    Some((side.base_url(), side.token.clone(), side.model.clone()))
}

/// The loaded server for the metrics reader. `Err` while the slot is held
/// elsewhere: this never waits and never loads.
pub(super) fn metrics_server() -> Result<Option<super::local_metrics::Server>, ()> {
    let slot = global_slot().try_lock().map_err(|_| ())?;
    Ok(slot
        .as_ref()
        .filter(|s| s.alive())
        .map(|s| super::local_metrics::Server {
            base_url: s.base_url(),
            token: s.token.clone(),
            routed: s.routed,
        }))
}

/// When this model last served a request, finished a reply or covered for
/// the cloud (unix seconds).
fn last_active_secs(side: &Sidecar) -> u64 {
    side.last_used_secs
        .load(Ordering::SeqCst)
        .max(LAST_DONE_SECS.load(Ordering::SeqCst))
        .max(LAST_NEEDED_SECS.load(Ordering::SeqCst))
}

/// The cabin sampler's tick for quiet hours: while Behavior's window is on, a
/// model idle past the base grace window is unloaded entirely. The next
/// request loads the light model as usual; nothing re-loads it before then
/// (see `light_start::quiet_unload_due`). Unlike the idle rule this does not
/// teach the learned idle timer, since the window, not the person, ended the
/// session.
pub fn tick_quiet_unload() {
    if !quiet_hours() || in_flight() > 0 {
        return;
    }
    let mut slot = global_slot().lock().expect("sidecar global");
    if stop_pending_locked(&mut slot) {
        return;
    }
    let Some(side) = slot.as_ref() else {
        return;
    };
    let idle = unix_secs().saturating_sub(last_active_secs(side));
    if !super::light_start::quiet_unload_due(true, keep_loaded(), in_flight(), idle) {
        return;
    }
    if let Some(side) = slot.take() {
        let from_id = routing_model_id(&side.model);
        save_kv(&side);
        retire(side);
        health::log("stop", Some("quiet hours"));
        // A Quiet Hours unload of a stepped-up specialist drops residency
        // back to the light base model so the next casual turn reloads that
        // resident — not a different model.
        super::sticky::quiet_hours_restore_all_bases(unix_ms());
        // Quiet Hours unload: structured record, no destination model.
        super::light_start::log_swap(
            &nyx_core::paths::config_dir().join("local"),
            unix_ms(),
            Some(from_id.as_str()),
            None,
            "none",
            "quiet_hours",
            None,
            None,
        );
    }
}

/// Keep warm when Local AI wants the small default resident (`needed`):
/// load it ahead of the next request and keep it loaded. Once it isn't needed,
/// the idle rule unloads it [`super::local_perf::IDLE_UNLOAD_SECS`] later.
/// The load runs on its own thread. Gaming, pause, quiet hours, a hold or a
/// start already in flight skip the load so the tick never blocks startup.
pub fn tick_keep_warm(config_dir: &Path, needed: bool) {
    if !needed {
        return;
    }
    if busy_machine()
        || quiet_hours()
        || local_gov::paused()
        || super::local_resident::held()
        || STARTING.load(Ordering::SeqCst)
    {
        return;
    }
    LAST_NEEDED_SECS.store(unix_secs(), Ordering::SeqCst);
    let loaded = global_slot()
        .lock()
        .expect("sidecar global")
        .as_ref()
        .is_some_and(Sidecar::alive);
    if loaded || WARMING.swap(true, Ordering::SeqCst) {
        return;
    }
    let warming = WarmingGuard;
    let dir = config_dir.to_path_buf();
    let generation = WARM_GEN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let _warming = warming;
        if load(&dir, Want::Warm(generation)).is_ok() {
            health::log_to(&dir, "warm", Some("covering for the cloud"), None);
        }
    });
}

/// What the reload beside a game does: start [`CO_RUN_PICK`] on the CPU when
/// nothing runs, keep what runs otherwise.
fn co_run_plan(running: bool) -> Plan {
    let pick = CO_RUN_PICK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match pick {
        Some(model) if !running => Plan::Load {
            model,
            stand_in: Some(super::local_swap::StandIn::Gaming),
        },
        _ => Plan::Keep,
    }
}

/// The models on disk the reload beside a game picks among.
pub fn reload_candidates(config_dir: &Path) -> Vec<(&'static LocalModel, PathBuf)> {
    on_disk(config_dir)
}

/// A model is running or loading.
pub fn is_loaded_or_loading() -> bool {
    STARTING.load(Ordering::SeqCst)
        || WARMING.load(Ordering::SeqCst)
        || global_slot()
            .lock()
            .expect("sidecar global")
            .as_ref()
            .is_some_and(Sidecar::alive)
}

/// Load `model` in the background beside a running game, once its loading is
/// read as finished (see `local_game_reload`). It starts on the CPU like
/// every game-time model, logs the start, and posts the notice when it is up.
/// Returns false when another load is already under way.
pub fn reload_beside_game(config_dir: &Path, model: PathBuf, mode: SidecarHolder) -> bool {
    if WARMING.swap(true, Ordering::SeqCst) {
        return false;
    }
    let warming = WarmingGuard;
    CO_RUN_FAILED.store(false, Ordering::SeqCst);
    *CO_RUN_PICK.lock().unwrap_or_else(|e| e.into_inner()) = Some(model.clone());
    let dir = config_dir.to_path_buf();
    let generation = WARM_GEN.load(Ordering::SeqCst);
    let mut slot = CO_RUN_THREAD.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(prev) = slot.take() {
        let _ = prev.join();
    }
    let handle = std::thread::spawn(move || {
        let _warming = warming;
        // Declare after `_warming` so `co_run` marks failure before `WARMING` clears.
        let mut co_run = CoRunGuard { ok: false };
        if load(&dir, Want::CoRun(generation)).is_ok() {
            co_run.ok = true;
            let name = model
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            health::log_to(
                &dir,
                "game_reload",
                Some(&format!(
                    "{name}: the lightest {} model that fits beside the game",
                    match mode {
                        SidecarHolder::Chat => "chat",
                        SidecarHolder::Code => "coding",
                    }
                )),
                None,
            );
            let label = super::local_swap::catalog_for(&model).map_or(name, |m| m.name.to_string());
            local_gov::post_notice(&super::local_game_reload::loaded_notice(mode, &label));
        }
    });
    *slot = Some(handle);
    true
}

/// Why [`load`] refuses `want` now, checked under the slot lock: a keep-warm
/// load is out of date once a stop came since it started or Local AI is off;
/// a request is refused once Local AI is off or a stop is pending.
fn refused(want: Want) -> Option<&'static str> {
    let off = !super::local::toggle_on();
    match want {
        Want::Any => None,
        Want::Request if off || STOP_PENDING.load(Ordering::SeqCst) => Some("Local AI is off"),
        Want::Request => None,
        Want::Warm(g) if off || g != WARM_GEN.load(Ordering::SeqCst) => {
            Some("the warm-up was cancelled")
        }
        Want::Warm(_) | Want::CoRun(_) if super::contention::holds_back() => {
            Some("the machine is busy")
        }
        Want::Warm(_) => None,
        Want::CoRun(g) if off || g != WARM_GEN.load(Ordering::SeqCst) => {
            Some("the reload beside the game was cancelled")
        }
        Want::CoRun(_) => None,
    }
}

/// A game runs, or the machine is busy enough that local AI steps aside.
fn busy_machine() -> bool {
    super::gaming::is_active() || super::contention::holds_back()
}

/// What [`unload_for_contention`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContendedStop {
    Unloaded,
    NotLoaded,
    /// A reply is running or the slot is busy; ask again.
    Later,
}

/// The running server's pid and whether one is starting, without waiting on
/// a busy slot.
/// Pid of the running server (if any) and whether one is starting. Used by
/// the contention watch and the desktop situational context.
pub fn contention_view() -> (Option<u32>, bool) {
    // The profiler's trial launches run outside the slot but are ours.
    let starting = STARTING.load(Ordering::SeqCst)
        || RELAUNCHING.load(Ordering::SeqCst)
        || super::local_profiler::running()
        || super::hardware_profiler::benching();
    match global_slot().try_lock() {
        Ok(slot) => (
            slot.as_ref().filter(|s| s.alive()).map(Sidecar::pid),
            starting,
        ),
        Err(_) => (None, true),
    }
}

/// Free the local model's memory now for a busy machine. A reply in flight
/// finishes first: stopping under it would fail the turn.
pub fn unload_for_contention(why: &str) -> ContendedStop {
    let Ok(mut slot) = global_slot().try_lock() else {
        return ContendedStop::Later;
    };
    if slot.is_none() {
        if STARTING.load(Ordering::SeqCst)
            || WARMING.load(Ordering::SeqCst)
            || RELAUNCHING.load(Ordering::SeqCst)
        {
            return ContendedStop::Later;
        }
        return ContendedStop::NotLoaded;
    }
    if in_flight() > 0 {
        return ContendedStop::Later;
    }
    if let Some(side) = slot.take() {
        retire(side);
        health::log("stop", Some(why));
    }
    ContendedStop::Unloaded
}

/// A planned server is up: bring back its chat cache (see `local_kv`).
fn after_kv_load(side: &Sidecar) {
    #[cfg(test)]
    if replay::clock().is_some() {
        return;
    }
    if let Some(launch) = side.launch.clone() {
        super::local_kv::after_load(super::local_kv::Server {
            base_url: side.base_url(),
            token: side.token.clone(),
            binary: side.binary.clone(),
            model: side.model.clone(),
            launch,
            routed: side.routed,
        });
    }
}

/// Before a quiet unload: keep the chat slot's cache for the next load of
/// this model (see `local_kv`). Never on a cut for a game.
fn save_kv(side: &Sidecar) {
    if side.alive() {
        super::local_kv::save(&side.token);
    }
}

/// The app is closing: keep the chat slot's cache for the next run. Skipped
/// while a request runs, which would hold up the exit.
pub fn save_kv_at_exit() {
    let slot = global_slot().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(side) = slot.as_ref().filter(|s| s.alive() && in_flight() == 0) {
        super::local_kv::save_at_exit(&side.token);
    }
}

/// Stops a sidecar taken from the slot. Every stop goes through here so it
/// bumps [`WARM_GEN`] and cancels a keep-warm load started before it.
fn retire(side: Sidecar) {
    super::local_pair::drop_worker();
    clear_holder();
    WARM_GEN.fetch_add(1, Ordering::SeqCst);
    side.stop();
}

/// A stop asked for by [`stop_when_idle`] is waiting on a request in flight.
pub fn stop_pending() -> bool {
    STOP_PENDING.load(Ordering::SeqCst)
}

/// Stop the sidecar now, or right after the requests in flight finish.
///
/// Checked under the slot lock that [`acquire`] holds while it takes a
/// request's [`Busy`] guard, so a request can't start between the check and
/// the stop.
pub fn stop_when_idle() {
    let mut slot = global_slot().lock().expect("sidecar global");
    WARM_GEN.fetch_add(1, Ordering::SeqCst);
    STOP_PENDING.store(true, Ordering::SeqCst);
    stop_pending_locked(&mut slot);
}

/// Drop a stop asked for by [`stop_when_idle`] (Local AI turned back on).
pub fn cancel_pending_stop() {
    STOP_PENDING.store(false, Ordering::SeqCst);
}

/// Does a pending stop when nothing is in flight; the caller holds the slot.
fn stop_pending_locked(slot: &mut Option<Sidecar>) -> bool {
    if !STOP_PENDING.load(Ordering::SeqCst) || in_flight() > 0 {
        return false;
    }
    STOP_PENDING.store(false, Ordering::SeqCst);
    if let Some(side) = slot.take() {
        retire(side);
        health::log("stop", Some("local AI turned off"));
    }
    true
}

/// The loaded chat server, for the residency ledger.
#[derive(Debug, Clone)]
pub struct ChatResident {
    pub model: PathBuf,
    pub launch: Option<LaunchArgs>,
    pub bare_cpu: bool,
    /// Unix seconds it was last asked, answered or needed as the fallback.
    pub last_used_secs: u64,
    /// A request is in flight or Keep loaded holds it.
    pub pinned: bool,
}

/// The chat server's place in memory, read under one slot lock.
#[derive(Debug, Clone, Default)]
pub struct Resident {
    pub chat: Option<ChatResident>,
    /// A server is starting: its memory isn't known yet.
    pub starting: bool,
}

/// What the chat server holds now.
pub fn resident() -> Resident {
    let slot = global_slot().lock().unwrap_or_else(|e| e.into_inner());
    let chat = slot.as_ref().map(|side| ChatResident {
        model: side.model.clone(),
        launch: side.launch.clone(),
        bare_cpu: side.bare_cpu,
        last_used_secs: side
            .last_used_secs
            .load(Ordering::SeqCst)
            .max(LAST_DONE_SECS.load(Ordering::SeqCst))
            .max(LAST_NEEDED_SECS.load(Ordering::SeqCst)),
        pinned: in_flight() > 0 || keep_loaded(),
    });
    Resident {
        chat,
        starting: STARTING.load(Ordering::SeqCst),
    }
}

/// Unload the chat server serving `model` to make room for another job,
/// keeping its cache as a quiet unload does. Checked under the slot lock:
/// with a request in flight, Keep loaded on, or another model loaded since
/// it was priced, it stays and this returns false. Nothing loaded is true.
///
/// `even_if_kept`: a picture (or its guard) may unload a Keep-loaded idle
/// model so drawing is not refused for an idle coding model sitting in RAM.
pub fn unload_for(reason: &str, model: &Path) -> bool {
    unload_for_opts(reason, model, false)
}

/// [`unload_for`] with an option to drop Keep loaded for short media jobs.
pub fn unload_for_opts(reason: &str, model: &Path, even_if_kept: bool) -> bool {
    let mut slot = global_slot().lock().expect("sidecar global");
    match slot.as_ref() {
        None => return true,
        Some(side)
            if side.model != model || in_flight() > 0 || (!even_if_kept && keep_loaded()) =>
        {
            return false
        }
        Some(_) => {}
    }
    if let Some(side) = slot.take() {
        save_kv(&side);
        retire(side);
        health::log("stop", Some(reason));
    }
    true
}

/// Take the graphics memory for a background picture. An idle chat model is
/// unloaded; a busy one, a model the user keeps loaded, or any other running
/// local model declines the picture.
pub(crate) fn background_image_lock() -> Result<nyx_core::local_governor::VramImage<'static>, String>
{
    let mut slot = global_slot()
        .try_lock()
        .map_err(|_| "the local model is busy".to_string())?;
    if STARTING.load(Ordering::SeqCst) || RELAUNCHING.load(Ordering::SeqCst) || in_flight() > 0 {
        return Err("the local model is busy".into());
    }
    if slot.is_some() && keep_loaded() {
        return Err("the local model is set to stay loaded".into());
    }
    let lock = nyx_core::local_governor::VRAM
        .try_image()
        .ok_or_else(|| "the graphics card is busy".to_string())?;
    if let Some(side) = slot.take() {
        save_kv(&side);
        retire(side);
        health::log("stop", Some("made room for a background picture"));
    }
    if safety::any_alive() {
        return Err("another local model is running".into());
    }
    Ok(lock)
}

/// Stop the global sidecar (tests / quit).
pub fn stop_global() {
    set_last_error(None);
    let mut slot = global_slot().lock().expect("sidecar global");
    WARM_GEN.fetch_add(1, Ordering::SeqCst);
    if let Some(side) = slot.take() {
        retire(side);
        health::log("stop", Some("switched model, new engine or quit"));
    }
}

/// Whether production assets for a sidecar are present (binary + GGUF), or
/// an engine install is currently in progress beside a downloaded GGUF so
/// incoming chats queue on the global engine lock until Ready.
pub fn assets_present(config_dir: &Path) -> bool {
    resolve_paths(config_dir).is_some() || (engine_installing() && find_model(config_dir).is_some())
}

/// 128-bit bearer token from the process CSPRNG (`ring`), hex-encoded.
mod rand_token {
    use ring::rand::{SecureRandom, SystemRandom};

    pub fn random_token() -> String {
        let mut bytes = [0u8; 16];
        let _ = SystemRandom::new().fill(&mut bytes);
        let mut out = String::with_capacity(32);
        for b in bytes {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }
}

/// Minimal HTTP peer for contract tests: answers `/health`, `/props` and
/// `/v1/chat/completions` on 127.0.0.1, optional exit after N completions.
#[cfg(test)]
pub mod fake_server {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as AtomicOrdering};
    use std::thread::JoinHandle;

    pub struct FakeServer {
        pub host: String,
        pub port: u16,
        pub token: String,
        stop: std::sync::Arc<AtomicBool>,
        hits: std::sync::Arc<AtomicUsize>,
        join: Option<JoinHandle<()>>,
    }

    impl FakeServer {
        pub fn start(exit_after_completions: Option<usize>) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("fake bind");
            let port = listener.local_addr().expect("addr").port();
            let token = random_token();
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let hits = std::sync::Arc::new(AtomicUsize::new(0));
            let stop_t = stop.clone();
            let hits_t = hits.clone();
            let token_t = token.clone();
            let join = std::thread::spawn(move || {
                serve_loop(listener, token_t, stop_t, hits_t, exit_after_completions)
            });
            Self {
                host: "127.0.0.1".into(),
                port,
                token,
                stop,
                hits,
                join: Some(join),
            }
        }

        pub fn base_url(&self) -> String {
            format!("http://{}:{}", self.host, self.port)
        }

        pub fn completion_hits(&self) -> usize {
            self.hits.load(AtomicOrdering::SeqCst)
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.stop.store(true, AtomicOrdering::SeqCst);
            let _ = TcpStream::connect((self.host.as_str(), self.port)).map(|s| {
                let _ = s.shutdown(Shutdown::Both);
            });
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn serve_loop(
        listener: TcpListener,
        token: String,
        stop: std::sync::Arc<AtomicBool>,
        hits: std::sync::Arc<AtomicUsize>,
        exit_after: Option<usize>,
    ) {
        listener.set_nonblocking(true).ok();
        while !stop.load(AtomicOrdering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Accepted sockets inherit nonblocking on Windows; force blocking
                    // or the first read can WouldBlock and we drop with no response
                    // (client sees WSAECONNABORTED / os error 10053).
                    stream.set_nonblocking(false).ok();
                    let _ = handle_one(&mut stream, &token, &hits);
                    if let Some(n) = exit_after {
                        if hits.load(AtomicOrdering::SeqCst) >= n {
                            break;
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    }

    fn read_exactish(stream: &mut TcpStream, chunk: &mut [u8]) -> Result<usize, ()> {
        for _ in 0..50 {
            match stream.read(chunk) {
                Ok(n) => return Ok(n),
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::Interrupted =>
                {
                    // Should be rare after set_nonblocking(false); retry briefly.
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => return Err(()),
            }
        }
        Err(())
    }

    /// Read one HTTP/1.1 request (headers + Content-Length body). Windows often
    /// delivers headers and body in separate TCP packets; a single `read` is not enough.
    pub(crate) fn read_http_request(stream: &mut TcpStream) -> Result<String, ()> {
        stream
            .set_read_timeout(Some(Duration::from_millis(2_000)))
            .ok();
        let mut raw = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = read_exactish(stream, &mut chunk)?;
            if n == 0 {
                break None;
            }
            raw.extend_from_slice(&chunk[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(pos + 4);
            }
            if raw.len() > 256 * 1024 {
                return Err(());
            }
        };
        let Some(header_end) = header_end else {
            return Ok(String::from_utf8_lossy(&raw).into_owned());
        };
        let headers = String::from_utf8_lossy(&raw[..header_end]);
        let content_len = headers
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while raw.len() < header_end + content_len {
            let n = read_exactish(stream, &mut chunk)?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.len() > 256 * 1024 {
                return Err(());
            }
        }
        Ok(String::from_utf8_lossy(&raw).into_owned())
    }

    fn handle_one(
        stream: &mut TcpStream,
        token: &str,
        hits: &std::sync::Arc<AtomicUsize>,
    ) -> Result<(), ()> {
        let req = read_http_request(stream)?;
        let first = req.lines().next().unwrap_or("");
        let auth_ok = req
            .lines()
            .any(|l| l.eq_ignore_ascii_case(&format!("Authorization: Bearer {token}")));
        if first.starts_with("GET /health") {
            let body = if auth_ok { "ok" } else { "unauthorized" };
            let code = if auth_ok {
                "200 OK"
            } else {
                "401 Unauthorized"
            };
            write_resp(stream, code, body);
            return Ok(());
        }
        if first.starts_with("GET /props") {
            if !auth_ok {
                write_resp(stream, "401 Unauthorized", r#"{"error":"bad token"}"#);
                return Ok(());
            }
            let body = r#"{"default_generation_settings":{"n_ctx":8192},"total_slots":1,"chat_template_caps":{"supports_reasoning_effort":true,"reasoning_effort_levels":["low","high"]}}"#;
            write_resp(stream, "200 OK", body);
            return Ok(());
        }
        if first.starts_with("POST /v1/chat/completions") {
            if !auth_ok {
                write_resp(stream, "401 Unauthorized", r#"{"error":"bad token"}"#);
                return Ok(());
            }
            hits.fetch_add(1, AtomicOrdering::SeqCst);
            // Match helper prompts from the body (must be fully read — see read_http_request).
            let inner = if req.contains("\"summary\"") || req.contains("at most") {
                serde_json::json!({"summary": "fake summary"})
            } else if req.contains("difficulty") {
                serde_json::json!({"d": 0.5})
            } else if req.contains("\"role\":\"user\"") && !req.contains("JSON object") {
                // plain chat: return text, not a helper object
                serde_json::Value::String("hello from local".into())
            } else {
                serde_json::json!({"label": "routine", "score": 0.91})
            };
            let content = match inner {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
            let body = serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": content}}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1}
            })
            .to_string();
            write_resp(stream, "200 OK", &body);
            return Ok(());
        }
        write_resp(stream, "404 Not Found", "missing");
        Ok(())
    }

    fn write_resp(stream: &mut TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
        // Prefer FIN over RST so ureq finishes reading the status line on Windows.
        let _ = stream.shutdown(Shutdown::Write);
    }
}

#[cfg(test)]
#[path = "local_sidecar_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "local_select_tests.rs"]
mod select_tests;

#[cfg(test)]
#[path = "local_sidecar_pin_tests.rs"]
mod pin_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "local_sidecar_gpu_tests.rs"]
mod gpu_tests;

/// Tests only: a scripted clock, launch and runtime for the route replay
/// suite. While one is armed, every start goes through the real selection
/// and loads a stand-in server.
#[cfg(test)]
pub(crate) mod replay {
    use super::*;
    use crate::route::local::LocalRuntime;

    /// The launch for a model file, with its projector when asked.
    pub(crate) type Launch = Arc<dyn Fn(&Path, bool) -> Result<LaunchArgs, String> + Send + Sync>;
    /// The runtime for an admitted request.
    pub(crate) type Make = Arc<dyn Fn(Busy) -> Arc<dyn LocalRuntime> + Send + Sync>;

    static CLOCK: AtomicU64 = AtomicU64::new(0);
    static STARTS: AtomicU64 = AtomicU64::new(0);
    static HOOKS: Mutex<Option<(Launch, Make)>> = Mutex::new(None);

    pub(crate) struct Armed;

    impl Drop for Armed {
        fn drop(&mut self) {
            reset();
            *HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = None;
            CLOCK.store(0, Ordering::SeqCst);
        }
    }

    pub(crate) fn arm(now_ms: u64, launch: Launch, make: Make) -> Armed {
        CLOCK.store(now_ms, Ordering::SeqCst);
        *HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = Some((launch, make));
        reset();
        Armed
    }

    pub(crate) fn clock() -> Option<u64> {
        Some(CLOCK.load(Ordering::SeqCst)).filter(|&ms| ms > 0)
    }

    pub(crate) fn advance(ms: u64) {
        CLOCK.fetch_add(ms, Ordering::SeqCst);
    }

    pub(crate) fn runtime() -> Option<Make> {
        let hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner());
        hooks.as_ref().map(|(_, make)| make.clone())
    }

    pub(super) fn start(paths: &SidecarPaths, vision: bool) -> Option<Result<Sidecar, String>> {
        let launch = HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(launch, _)| launch.clone())?;
        Some(launch(&paths.model, vision).map(|args| {
            let idle = super::super::local_perf::current_defaults().idle_unload_secs;
            let mut side = tests::idle_child_sidecar(idle, unix_secs());
            side.token = format!("replay-{}", STARTS.fetch_add(1, Ordering::SeqCst));
            side.binary = paths.binary.clone();
            side.model = paths.model.clone();
            super::super::local::set_ctx_cap(u64::from(args.ctx));
            side.launch = Some(args);
            side
        }))
    }

    /// Wait for a background load a tick started.
    pub(crate) fn settle() {
        let until = Instant::now() + Duration::from_secs(20);
        while WARMING.load(Ordering::SeqCst) || STARTING.load(Ordering::SeqCst) {
            assert!(Instant::now() < until, "background load never finished");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Stop the server and forget everything earlier turns left behind.
    pub(crate) fn reset() {
        settle();
        stop_global();
        clear_holder();
        clear_paths_cache();
        for at in [
            &LAST_DONE_SECS,
            &LAST_NEEDED_SECS,
            &LAST_REPLY_DONE_MS,
            &LAST_SWAP_SECS,
            &LAST_GAME_MS,
            &LAST_PREWARM_LOOK,
            &CUT_AT_MS,
        ] {
            at.store(0, Ordering::SeqCst);
        }
        STOP_PENDING.store(false, Ordering::SeqCst);
        set_last_error(None);
        *WARM_KIND.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *WARM_NEED.lock().unwrap_or_else(|e| e.into_inner()) =
            super::super::local_scale::Need::Normal;
        clear_pending_step_up_for_test();
        *LAST_LOCAL_USE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *PICK_REFUSED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *LAST_DIR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *LAST_TASK_KIND.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *LAST_IDLE_UNLOAD.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *VISION_HOLDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *SWAP_BACK_PICK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}
