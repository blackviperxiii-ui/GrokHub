//! Router R3a: plumbing for an on-device model (§13). The switch starts off
//! in-process until [`super::host::sync`] reads `localModel` from `app.json`
//! and passes it to [`set_enabled`]; it is on unless saved `false` (Settings →
//! Local AI → Use Local AI on this computer). The route goes live only while that switch is on **and** a
//! runtime is [`installed`]
//! (llama-server binary + GGUF, or a test fake). While the route is off the
//! registry has no `local:*` rows ([`LocalSource`] lists nothing) and
//! [`super::Router::choose`] drops any `local:*` id, so no route can pick one.
//!
//! When it is on (tests switch it on with a fake [`LocalRuntime`]):
//! - a `local:<tier>` route has cost class `included`, no effort menu and a
//!   context cap of [`LOCAL_CTX_CAP`];
//! - it is eligible only for [`LOCAL_CLASSES`] (`background:` classify, triage,
//!   redact, summarize) and as the difficulty estimator, never for
//!   `prepare:hard`, a user-facing class or a step offering a send, delete or
//!   credential tool;
//! - with sensitive data and no cloud grant it is the only route ([`privacy_only`]);
//! - the downshift ladder (battery, low-end device) only changes which tier is live;
//! - PII is found by regex first, the model second ([`scan_pii`]).
//!
//! A local call never leaves the device: [`serve`] calls the runtime directly
//! and writes no egress line.
//!
//! Production runtime (offline card PR A): a llama.cpp `llama-server` sidecar
//! on 127.0.0.1 ([`super::local_sidecar`]) behind [`super::local_http::HttpLocalRuntime`].
//! Assets come from `GROKHUB_LLAMA_SERVER` / `GROKHUB_LOCAL_MODEL`, or
//! `{GROKHUB_CONFIG}/bin` plus a GGUF from `~/GrokHub/models` (`installed.json`)
//! or `{GROKHUB_CONFIG}/models`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;
use serde_json::Value;

use nyx_core::local_governor::Level;
use nyx_core::local_skills::TaskKind;
use nyx_core::model_registry::profile::ModelProfile;
use nyx_core::model_registry::{
    CapabilityScores, CatalogSource, Listing, ModelCard, ModelMeta, Prices, SourceKind,
};

use super::ladder::PREPARE_HARD;
use super::policy::class_row;
use crate::client::{CancelToken, ClientError, StreamEvent, TurnOutput, Usage};
use crate::local_harness::{disclosure, hashline, pool, prefix, window};

pub const PROVIDER_LOCAL: &str = "local";
pub const LOCAL_PREFIX: &str = "local:";
/// Floor for the on-device context cap (raised per device by [`set_ctx_cap`] / PR C).
pub const LOCAL_CTX_CAP: u64 = 4_096;

static CTX_CAP: AtomicU64 = AtomicU64::new(LOCAL_CTX_CAP);
/// GGUF training max from the last Ollama `/api/show` probe (0 = unknown).
static OLLAMA_MODEL_MAX: AtomicU64 = AtomicU64::new(0);

/// Live context cap for eligibility and registry metadata (at least [`LOCAL_CTX_CAP`]).
pub fn ctx_cap() -> u64 {
    CTX_CAP.load(Ordering::SeqCst).max(LOCAL_CTX_CAP)
}

/// Raise (or reset) the on-device context cap after a hardware probe.
pub fn set_ctx_cap(cap: u64) {
    CTX_CAP.store(cap.max(LOCAL_CTX_CAP), Ordering::SeqCst);
}

/// Training-max context from the last Ollama show probe, when known.
pub fn ollama_model_max() -> Option<u64> {
    match OLLAMA_MODEL_MAX.load(Ordering::SeqCst) {
        0 => None,
        n => Some(n),
    }
}

fn set_ollama_model_max(max: u64) {
    OLLAMA_MODEL_MAX.store(max, Ordering::SeqCst);
}

/// When an Ollama HTTP server is up, probe `/api/show` for the effective
/// `num_ctx` and raise [`ctx_cap`]. `get` fetches a URL body; `post` posts
/// a JSON body. Prefer a discovered model name; otherwise the first `/api/tags`
/// entry. Returns the applied window when Ollama answered.
pub fn apply_ollama_num_ctx(
    ollama_host: Option<&str>,
    prefer: Option<&str>,
    ceiling: Option<u64>,
    mut get: impl FnMut(&str) -> Result<String, String>,
    mut post: impl FnMut(&str, &str) -> Result<String, String>,
) -> Option<u64> {
    use nyx_core::ollama_show::{self as os};
    let root = os::root_from_env(ollama_host);
    let tags = get(&os::tags_url(&root)).ok()?;
    if !os::looks_like_ollama(&tags) {
        let ver = get(&os::version_url(&root)).ok()?;
        if !os::looks_like_ollama(&ver) {
            return None;
        }
    }
    let name = prefer
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| os::parse_tags(&tags).into_iter().next())?;
    let body = post(&os::show_url(&root), &os::show_body(&name)).ok()?;
    let detected = os::show_context(&body, false)?;
    let model_max = os::show_model_max(&body).unwrap_or(detected);
    let cap = os::capped(detected, ceiling);
    if cap == 0 {
        return None;
    }
    set_ollama_model_max(model_max);
    set_ctx_cap(cap);
    Some(ctx_cap())
}

/// When `base` is Ollama, set `options.num_ctx` from the prompt size and the
/// last show probe. Llama-server and other bases leave `body` alone.
pub fn apply_ollama_request_num_ctx(
    base: &str,
    body: &mut Value,
    prompt_tokens: u64,
    reply_budget: u64,
) -> Option<u64> {
    let host = std::env::var("OLLAMA_HOST").ok();
    let model_max = ollama_model_max().unwrap_or(0);
    nyx_core::ollama_show::apply_request_num_ctx(
        base,
        host.as_deref(),
        body,
        prompt_tokens,
        reply_budget,
        ctx_cap(),
        model_max,
        None,
    )
}

/// Probe the default local Ollama root with a short-timeout agent and apply
/// [`apply_ollama_num_ctx`]. No-op when Ollama is down. `prefer` is an Ollama
/// model name (`gemma4:e4b`) when one is known.
pub fn probe_ollama_num_ctx(prefer: Option<&str>, ceiling: Option<u64>) -> Option<u64> {
    use std::time::Duration;
    let host = std::env::var("OLLAMA_HOST").ok();
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(2),
        read: Some(Duration::from_secs(3)),
        redirects: 0,
        // Ollama is loopback; public_only would refuse it.
        public_only: false,
        ..Default::default()
    });
    // OLLAMA_HOST may name another machine, so each read runs the guard
    // (a model name only, no user data); loopback goes with no log line.
    let guard = |url: &str| {
        crate::harness::guard_quiet(
            &crate::perm::app_config_dir(),
            &crate::harness::EgressReq::new(url, &[]),
        )
    };
    apply_ollama_num_ctx(
        host.as_deref(),
        prefer,
        ceiling,
        |url| {
            guard(url)?;
            let resp = agent
                .get(url)
                .header("user-agent", crate::USER_AGENT)
                .call()
                .map_err(|e| e.to_string())?;
            resp.into_string().map_err(|e| e.to_string())
        },
        |url, body| {
            guard(url)?;
            let resp = agent
                .post(url)
                .header("user-agent", crate::USER_AGENT)
                .header("content-type", "application/json")
                .send_string(body)
                .map_err(|e| e.to_string())?;
            resp.into_string().map_err(|e| e.to_string())
        },
    )
}

/// The classes a local route may take while online (background helpers).
pub const LOCAL_CLASSES: &[&str] = &[
    "background:classify",
    "background:triage",
    "background:redact",
    "background:summarize",
    // Routine / scheduled upkeep (preferred pin and Local AI on).
    "background:memory",
    "background:dream",
    "print_lab:autotune_review",
];
/// Extra classes allowed on-device while offline (chat + summaries + routine
/// upkeep; not cloud-only). Preferred-model mode sets `offline` so these run
/// on the pin with zero online calls.
pub const OFFLINE_CLASSES: &[&str] = &[
    "background:classify",
    "background:triage",
    "background:redact",
    "background:summarize",
    "background:memory",
    "background:dream",
    "chat:quick",
    "chat:default",
    "desktop:soft",
    "print_lab:autotune_review",
];
/// Tiers, strongest first. The downshift ladder moves down this list.
pub const TIERS: &[&str] = &["local:small", "local:tiny"];
/// What a local route returns while no runtime is installed.
pub const NO_RUNTIME_MSG: &str = "The on-device model isn't installed.";

static ENABLED: AtomicBool = AtomicBool::new(false);
static TIER: AtomicUsize = AtomicUsize::new(0);

/// `host::sync` sets this from `app.json` `localModel` (on unless saved
/// `false`) before every turn and when the switch changes, so it takes effect
/// without a restart.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
    if !on {
        // Off: neither a fallback nor an optional file prewarm may continue.
        super::local_prewarm::cancel();
        note_fallback(false);
    }
}

static PROMPT_CLEANUP: AtomicBool = AtomicBool::new(false);

/// LO-48: the cabin sets this from `app.json` `promptCleanup` (default
/// `false`) next to [`set_enabled`]. [`super::cleanup::tidy`] runs only while
/// it is on.
pub fn set_prompt_cleanup(on: bool) {
    PROMPT_CLEANUP.store(on, Ordering::SeqCst);
}

/// The "Tidy typos on this computer" switch, as last set.
pub fn prompt_cleanup() -> bool {
    PROMPT_CLEANUP.load(Ordering::SeqCst)
}

/// The Settings toggle alone, for the governor's sampler.
pub fn switched_on() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// [`switched_on`], or forced on for this test thread.
pub(crate) fn toggle_on() -> bool {
    switched_on() || test_on()
}

/// The route is live: the toggle is on, a runtime is [`installed`], no start
/// failed in the last [`START_RETRY_SECS`], and the governor isn't at Unload.
pub fn available() -> bool {
    LocalCapacity::now().available()
}

/// What the device can take right now, for [`super::Router::choose`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalCapacity {
    /// The toggle is on, a runtime is installed and its last start didn't
    /// just fail (whatever the governor says).
    pub ready: bool,
    pub level: Level,
}

impl Default for LocalCapacity {
    fn default() -> Self {
        Self {
            ready: false,
            level: Level::Normal,
        }
    }
}

/// Whether the on-device runtime itself is ready, ignoring remote Fleet GPU peers.
pub fn on_device_installed_ready() -> bool {
    (ENABLED.load(Ordering::SeqCst) && installed() && !start_failed_recently()) || test_on()
}

impl LocalCapacity {
    pub fn now() -> Self {
        Self {
            ready: on_device_installed_ready()
                || super::fleet_compute::client_should_use_fleet_gpu(),
            level: super::local_gov::level(),
        }
    }

    pub fn available(self) -> bool {
        self.ready && self.level != Level::Unload
    }

    /// Ready, but the governor paused it (a game, low battery, heat).
    pub fn paused(self) -> bool {
        self.ready && self.level == Level::Unload
    }

    /// Online background work goes local only in RampUp or Normal.
    pub fn background_ok(self) -> bool {
        matches!(self.level, Level::RampUp | Level::Normal)
    }
}

/// The installed model's hardware tier (`T1`…`T5`), when it's a catalog model.
pub fn hw_tier(config_dir: &std::path::Path) -> Option<&'static str> {
    let paths = super::local_sidecar::resolve_paths(config_dir)?;
    super::local_autoconfig::catalog_model_for(&paths.model).map(|m| m.tier)
}

/// Catalog and added-GGUF hardware fits for this machine. Builds the picker
/// profile and bench cache the way the Local AI page does. Nothing consumes
/// the result yet (router card 5).
pub fn hardware_fits(config_dir: &std::path::Path) -> Vec<nyx_core::local_hw_fit::HwFit> {
    let Some(lp) = super::local_autoconfig::launch_profile() else {
        return Vec::new();
    };
    let build = nyx_core::runtime_download::manifest_for_host()
        .and_then(|m| nyx_core::local_picker::build_number(&m.version));
    let profile = lp.picker_profile(build);
    let machine = super::local_bench::machine_key_for_profile(&lp);
    let bench = super::local_bench::verified_cache(config_dir, &machine);
    let own = own_uncatalogued_files(config_dir);
    nyx_core::local_hw_fit::fits(
        &profile,
        nyx_core::local_setup::local_models(),
        &bench,
        &own,
    )
}

fn own_uncatalogued_files(config_dir: &std::path::Path) -> Vec<nyx_core::local_picker::AutoFile> {
    super::local_sidecar::own_files(config_dir)
        .into_iter()
        .filter_map(|path| {
            if !path.is_file() {
                return None;
            }
            if super::local_swap::catalog_for(&path).is_some_and(|m| m.is_chat()) {
                return None;
            }
            let bytes = nyx_core::gguf::model_bytes(&path);
            Some(nyx_core::local_picker::AutoFile {
                path,
                model: None,
                bytes,
                measured: None,
            })
        })
        .collect()
}

/// Settings → Local AI's status notes: whether the on-device model can take
/// work, the governor's level and reason, the hardware tier, the heavy-step
/// queue, and the log. They name no model.
pub fn status_lines(config_dir: &std::path::Path) -> Vec<String> {
    let cap = LocalCapacity::now();
    let gov = super::local_gov::level();
    let state = if !switched_on() {
        "off".to_string()
    } else if !cap.ready {
        "on, but no engine and model are installed".to_string()
    } else if cap.paused() {
        format!("{LOCAL_PAUSED_MSG} ({})", super::local_gov::reason())
    } else {
        "ready".to_string()
    };
    let takes = match gov {
        Level::Unload => "nothing until the machine frees up",
        Level::Throttle => {
            "offline work and cloud outages only; background work goes to the cloud model"
        }
        Level::Normal => {
            "background work, offline work and cloud outages; heavy steps wait for idle time"
        }
        Level::RampUp => "background work (heavy steps too), offline work and cloud outages",
    };
    [
        format!("On-device model: {state}."),
        format!(
            "Governor: {} because {}. Local takes {takes}.",
            gov.label(),
            super::local_gov::reason()
        ),
        format!(
            "Tier: {} on {}.",
            live_tier(),
            hw_tier(config_dir).unwrap_or("an unlisted model")
        ),
        format!(
            "Heavy background steps waiting for idle time: {}.",
            super::local_gov::queued()
        ),
        format!(
            "Log: {} (this device only, 7 days, safe to delete).",
            config_dir
                .join("local")
                .join(super::local_gov::LOG_FILE)
                .display()
        ),
    ]
    .into()
}

/// The chip and pause message while the governor holds the local route.
pub const LOCAL_PAUSED_MSG: &str = "Local paused: game or low power";

/// The chip that leads an offline turn the on-device model can't take.
pub const OFFLINE_NO_LOCAL_MSG: &str = "Offline, local model unavailable";

/// Offline, and the on-device model would take this step if it were there.
pub fn offline_unavailable(gate: &LocalGate, class: &str, ctx_tokens: u64) -> bool {
    let running = LocalGate {
        enabled: true,
        ..gate.clone()
    };
    gate.offline && !gate.capacity.ready && eligible(&running, class, ctx_tokens)
}

/// Why the on-device model can't answer: off, runtime missing, no model, or
/// the last start error.
pub fn unavailable_reason() -> String {
    use super::local_sidecar::Runtime;
    if !switched_on() {
        return "Local AI is off in Settings".into();
    }
    let Some(dir) = config_dir() else {
        return "runtime missing".into();
    };
    match super::local_sidecar::runtime(&dir) {
        Runtime::Missing => "runtime missing".into(),
        Runtime::NoModel => super::local_sidecar::no_model_reason(&dir),
        Runtime::Error(e) => e,
        Runtime::Loading => "still loading".into(),
        Runtime::Ready | Runtime::Running => {
            bootstrap_error().unwrap_or_else(|| "it isn't running".into())
        }
    }
}

/// The chat line for an offline turn that waits for the network.
pub fn offline_pause_text(reason: &str) -> String {
    format!(
        "{OFFLINE_NO_LOCAL_MSG}: {reason}. {product} keeps your message and answers it once you're back online.", product = nyx_core::brand::product_name()
    )
}

/// A background step this long (over half the context cap) is heavy: it
/// goes local only in RampUp and otherwise waits for it.
pub fn heavy(class: &str, ctx_tokens: u64) -> bool {
    let class = class_row(class).map(|r| r.class).unwrap_or(class.trim());
    class.starts_with("background:") && ctx_tokens > ctx_cap() / 2
}

/// What the chat shows while a model that isn't loaded yet starts for a turn.
pub const LOCAL_LOADING_NOTE: &str =
    "Loading this computer's model first. It can take a minute after a game or a long idle.";

/// The longest a heavy background step waits for RampUp before it runs anyway.
pub const HEAVY_WAIT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// Last `ensure_global` failure when production assets are present (cleared on success).
pub fn bootstrap_error() -> Option<String> {
    bootstrap_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(e, _)| e.clone()))
}

/// How long a failed start keeps the route off before a request tries again.
/// One failure used to keep it off until the app restarted, so a model and
/// drafter on disk read as "none set up" for the rest of the session.
pub const START_RETRY_SECS: u64 = 60;

fn bootstrap_slot() -> &'static Mutex<Option<(String, u64)>> {
    static SLOT: OnceLock<Mutex<Option<(String, u64)>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn set_bootstrap_error(err: Option<String>) {
    if let Ok(mut slot) = bootstrap_slot().lock() {
        *slot = err.map(|e| (e, unix_secs_now()));
    }
}

fn unix_secs_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The last start failed less than [`START_RETRY_SECS`] ago: the route waits
/// before it tries again (the governor's crash breaker still caps retries).
pub fn start_failed_recently() -> bool {
    bootstrap_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|(_, at)| *at))
        .is_some_and(|at| unix_secs_now().saturating_sub(at) < START_RETRY_SECS)
}

/// Forget the last start failure, so the next request starts the model again
/// (the self-check does this once it has read why).
pub fn clear_start_error() {
    set_bootstrap_error(None);
}

/// Tests only: the last start failed `secs` ago.
#[cfg(test)]
pub(crate) fn age_start_error(secs: u64) {
    if let Ok(mut slot) = bootstrap_slot().lock() {
        if let Some((_, at)) = slot.as_mut() {
            *at = at.saturating_sub(secs);
        }
    }
}

/// An on-device runtime and model are present: a test fake, or a binary + GGUF
/// under the config dir / env overrides. A failed start doesn't change it, so
/// it agrees with the models page; [`available`] waits out the retry pause.
pub fn installed() -> bool {
    test_runtime().is_some() || production_assets_present()
}

/// A person's own turn is the retry: when the last start failed, forget it so
/// this turn starts the model again instead of waiting out the pause. The
/// app's background work still waits.
pub fn retry_for_turn(class: &str) {
    if !class.trim().starts_with("background:")
        && start_failed_recently()
        && production_assets_present()
    {
        clear_start_error();
    }
}

/// Why a local call found no runtime: the start failure, pause, or toggle
/// state when the files are on disk, else [`NO_RUNTIME_MSG`].
pub fn no_runtime_msg() -> String {
    if let Some(why) = start_failure() {
        return format!(
            "{START_FAILED_HEAD}{}. It tries again on your next message.",
            why.trim().trim_end_matches('.')
        );
    }
    if production_assets_present() {
        if !toggle_on() {
            return LOCAL_OFF_MSG.into();
        }
        if super::local_gov::paused() {
            return format!(
                "{START_FAILED_HEAD}it is paused because {}.",
                super::local_gov::reason().trim().trim_end_matches('.')
            );
        }
        if let Err(why) = super::local_gov::may_start(super::local_sidecar::unix_ms()) {
            return format!("{START_FAILED_HEAD}{}.", why.trim().trim_end_matches('.'));
        }
        if super::local_sidecar::stop_pending() {
            return UNLOADING_MSG.into();
        }
        if super::local_spec::tools_in_use() && super::local_sidecar::drafting_a_reply() {
            return OTHER_REPLY_MSG.into();
        }
        return format!(
            "{START_FAILED_HEAD}the local server isn't running yet. It tries again on your next message."
        );
    }
    NO_RUNTIME_MSG.into()
}

/// How [`no_runtime_msg`] starts when the files are there but didn't start.
pub const START_FAILED_HEAD: &str = "The model is on this computer, but it didn't start: ";
const LOCAL_OFF_MSG: &str = "Use Local AI on this computer is turned off in Settings.";
/// A tool request met a server that drafts and is still replying.
const OTHER_REPLY_MSG: &str =
    "The on-device model is still writing another reply. Try again in a moment.";
const UNLOADING_MSG: &str = "The on-device model is unloading right now. Try again in a moment.";

/// `error` is a local turn's refusal before it reached the server
/// ([`no_runtime_msg`] or a pause). The registry doesn't count it toward
/// quarantine: a start that failed, even on memory, is the local start path's
/// to retry and report, and the model never answered.
pub fn never_reached_server(error: &str) -> bool {
    error.starts_with(START_FAILED_HEAD)
        || error.starts_with(LOCAL_PAUSED_MSG)
        || [NO_RUNTIME_MSG, LOCAL_OFF_MSG, UNLOADING_MSG].contains(&error)
        || error == OTHER_REPLY_MSG
}

/// The files are on disk but the last start failed: why, for the chat.
pub fn start_failure() -> Option<String> {
    production_assets_present().then(bootstrap_error).flatten()
}

fn production_assets_present() -> bool {
    config_dir()
        .map(|d| super::local_sidecar::assets_present(&d))
        .unwrap_or(false)
}

/// The cabin's config folder: `GROKHUB_CONFIG`, else the platform default.
/// Reading only the env var left the route off in every normal launch.
fn config_dir() -> Option<PathBuf> {
    Some(crate::perm::app_config_dir())
}

pub fn is_local(id: &str) -> bool {
    id.trim().starts_with(LOCAL_PREFIX)
}

/// Minimum parameter count (billions) for unattended local execution of a
/// `needs: deep-tools` heavy skill without user confirmation.
pub const HEAVY_SKILL_MIN_PARAMS_B: f64 = 30.0;

/// True when `id` names an on-device model (`local:*`, listed from
/// `SourceKind::Local`, or matching a catalog local model id).
pub fn is_local_model(reg: &nyx_core::model_registry::Registry, id: &str) -> bool {
    let trimmed = id.trim();
    is_local(trimmed)
        || reg
            .get(trimmed)
            .is_some_and(|r| r.sources.contains(&SourceKind::Local))
        || nyx_core::local_setup::model_by_id(trimmed).is_some()
}

/// Extract parameter size in billions from a local model id (`gpt-oss:20b` -> 20.0,
/// `qwen3-coder:30b` -> 30.0).
pub fn model_params_b(id: &str) -> Option<f64> {
    nyx_core::local_model_news::params_b(id.trim())
}

/// True when the profile/listing reports native tool calling support.
pub fn native_tool_support(profile: Option<&ModelProfile>, meta: Option<&ModelMeta>) -> bool {
    match profile {
        Some(p) => p.runtime.tool_adapter == "native",
        None => meta.and_then(|m| m.tool_calling) != Some(false),
    }
}

/// Rank tuple for choosing the strongest local model for heavy skills:
/// `(native_tool_support, params_in_tenths_of_B, context_length)`.
pub fn local_capability_rank(
    id: &str,
    profile: Option<&ModelProfile>,
    meta: Option<&ModelMeta>,
) -> (u8, u64, u64) {
    let native = u8::from(native_tool_support(profile, meta));
    let params_tenths = model_params_b(id).map_or(0, |b| (b * 10.0).round() as u64);
    let ctx = profile
        .and_then(|p| p.metadata.context_length)
        .or_else(|| meta.and_then(|m| m.context_length))
        .unwrap_or(0);
    (native, params_tenths, ctx)
}

/// Heavy-skill capability bar checked in one place: >= 30B params and native tool adapter.
pub fn meets_heavy_skill_bar(
    id: &str,
    profile: Option<&ModelProfile>,
    meta: Option<&ModelMeta>,
) -> bool {
    model_params_b(id).is_some_and(|b| b >= HEAVY_SKILL_MIN_PARAMS_B)
        && native_tool_support(profile, meta)
}

/// True when `id` names a heretic catalog row or carries a heretic build tag.
pub fn is_heretic_local_id(id: &str) -> bool {
    let bare = id.trim().strip_prefix(LOCAL_PREFIX).unwrap_or(id.trim());
    if let Some(m) = nyx_core::local_setup::model_by_id(bare) {
        return m.abliterated.is_some_and(|a| a.method == "heretic");
    }
    bare.to_ascii_lowercase().contains("heretic")
}

fn is_abliterated_local_id(id: &str) -> bool {
    let bare = id.trim().strip_prefix(LOCAL_PREFIX).unwrap_or(id.trim());
    if let Some(m) = nyx_core::local_setup::model_by_id(bare) {
        return m.abliterated.is_some();
    }
    nyx_core::local_setup::file_is_uncensored(bare)
}

/// Pick the strongest local candidate by capability (`native_tool_support`,
/// parameter size, context length), preferring coding-tagged and heretic rows
/// on ties (so the heretic `gpt-oss` row wins over stock `gpt-oss`).
pub fn best_local_for_heavy<'a>(
    candidates: &[&'a str],
    profiles: &std::collections::BTreeMap<String, ModelProfile>,
    reg: &nyx_core::model_registry::Registry,
) -> Option<&'a str> {
    candidates.iter().copied().max_by(|a, b| {
        let pa = profiles.get(*a);
        let ma = reg.get(a).map(|r| &r.meta);
        let pb = profiles.get(*b);
        let mb = reg.get(b).map(|r| &r.meta);
        local_capability_rank(a, pa, ma)
            .cmp(&local_capability_rank(b, pb, mb))
            .then_with(|| is_coding_local_id(a).cmp(&is_coding_local_id(b)))
            .then_with(|| is_heretic_local_id(a).cmp(&is_heretic_local_id(b)))
            .then_with(|| is_abliterated_local_id(a).cmp(&is_abliterated_local_id(b)))
            .then_with(|| b.cmp(a))
    })
}

/// Plain fail reason when the strongest installed local model is below the
/// heavy-skill bar. Contains only local model info (never a cloud model id).
pub fn heavy_skill_confirm_reason(
    best_local: &str,
    profile: Option<&ModelProfile>,
    meta: Option<&ModelMeta>,
) -> String {
    let display = best_local.strip_prefix(LOCAL_PREFIX).unwrap_or(best_local);
    let native = native_tool_support(profile, meta);
    match (model_params_b(best_local), native) {
        (Some(p), true) => format!(
            "Best local model {display} ({p:.0}B) is under the {HEAVY_SKILL_MIN_PARAMS_B:.0}B bar for heavy skills. Install a stronger coding model or free memory and try again."
        ),
        (Some(p), false) => format!(
            "Best local model {display} ({p:.0}B) lacks native tool calling for heavy skills. Install a coding model with native tools or free memory and try again."
        ),
        (None, true) => format!(
            "Best local model {display} is below the {HEAVY_SKILL_MIN_PARAMS_B:.0}B native-tools bar for heavy skills. Install a stronger coding model or free memory and try again."
        ),
        (None, false) => format!(
            "Best local model {display} lacks native tool calling for heavy skills. Install a coding model with native tools or free memory and try again."
        ),
    }
}

/// Fail reason when a heavy skill would run on a capacity stand-in
/// (tight memory, OOM, lighter, battery, game) instead of the pick.
pub fn heavy_skill_stand_in_reason(
    best_local: &str,
    stand_in: super::local_swap::StandIn,
) -> String {
    let display = best_local.strip_prefix(LOCAL_PREFIX).unwrap_or(best_local);
    format!(
        "Best local model {display} would run as {}. Free memory or wait for the stronger model to load, then try again.",
        stand_in.reason()
    )
}

/// Active capacity stand-in that would silently downgrade a heavy skill.
pub fn heavy_skill_active_downgrade() -> Option<super::local_swap::StandIn> {
    super::local_sidecar::loaded()
        .and_then(|l| l.stand_in)
        .filter(|s| s.is_capacity_downgrade())
}

/// Normalize a model id / name / file for coding-tag matching.
fn coding_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// True when `id` names a catalog model tagged `use_case = "coding"`
/// (Qwen3-Coder, Devstral, …). Accepts registry ids (`local:qwen3-coder:30b`),
/// catalog ids, and GGUF filenames. Hermes and other general-chat rows are false.
pub fn is_coding_local_id(id: &str) -> bool {
    let raw = id.trim();
    if raw.is_empty() {
        return false;
    }
    if raw.contains('/')
        || raw
            .rsplit('.')
            .next()
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
    {
        return super::local_autoconfig::is_coding_model(std::path::Path::new(raw));
    }
    let bare = raw.strip_prefix(LOCAL_PREFIX).unwrap_or(raw);
    if nyx_core::local_setup::model_by_id(bare).is_some() {
        return nyx_core::local_setup::use_case(bare) == nyx_core::local_setup::UseCase::Coding;
    }
    let needle = coding_key(bare);
    if needle.is_empty() || needle == "small" || needle == "tiny" {
        return false;
    }
    nyx_core::local_setup::local_models()
        .iter()
        .filter(|m| nyx_core::local_setup::use_case(m.id) == nyx_core::local_setup::UseCase::Coding)
        .filter(|m| !nyx_core::local_setup::facts(m.id).is_some_and(|f| f.general_model))
        .any(|m| {
            let cat = coding_key(m.id);
            // Qwen3 is not Qwen3-Coder: a coder of a general family is only
            // matched by a name that says so.
            if cat.contains("coder") && !needle.contains("coder") {
                return false;
            }
            let name = coding_key(m.name);
            let file = coding_key(m.shards.first().map_or(m.file, |s| s.file));
            // Stock gpt-oss builds suffered Harmony tool-call parse failures;
            // only the heretic/uncensored gpt-oss row qualifies for coding routing.
            if cat.contains("gptoss") && !nyx_core::local_setup::file_is_uncensored(bare) {
                return false;
            }
            (!needle.is_empty() && (cat.contains(&needle) || name.contains(&needle)))
                || (!cat.is_empty() && needle.contains(&cat) && cat.len() >= 10)
                || (!file.is_empty() && (file.contains(&needle) || needle.contains(&file)))
        })
}

/// A Code local-only candidate: a coding-tagged model, or a live tier id
/// (`local:small` / `local:tiny`) whose sidecar load is filtered to coding.
pub fn is_code_local_candidate(id: &str) -> bool {
    TIERS.contains(&id) || is_coding_local_id(id)
}

/// Fail reason when Code local-only has no coding-tagged local model.
pub fn no_coding_local_confirm_reason() -> String {
    no_coding_local_fail_reason()
}

/// In-thread pause when Code local-only has no coding-tagged local model.
pub fn no_coding_local_fail_reason() -> String {
    "No coding local model fits this turn. Install a coding model (Qwen3-Coder, Devstral, …) or turn off Local models only in Code → Settings.".into()
}

/// What the downshift ladder looks at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Device {
    pub battery_low: bool,
    pub low_end: bool,
}

/// The tier that is live on this device: one rung down for a low battery or a low-end machine.
pub fn tier_for(d: Device) -> &'static str {
    TIERS[usize::from(d.battery_low || d.low_end).min(TIERS.len() - 1)]
}

/// Sentinels / synthetic local model ID for routing a weak client (`T0`/`T1`)
/// to a paired online `T2+` Fleet host's GPU over pinned TLS.
pub const FLEET_GPU_ROUTE_ID: &str = "local:fleet_gpu";

/// The downshift ladder: only which tier is live changes.
pub fn set_device(d: Device) {
    LOW_BATTERY.store(d.battery_low, Ordering::SeqCst);
    LOW_END.store(d.low_end, Ordering::SeqCst);
    let t = tier_for(d);
    TIER.store(
        TIERS.iter().position(|x| *x == t).unwrap_or(0),
        Ordering::SeqCst,
    );
}

static LOW_BATTERY: AtomicBool = AtomicBool::new(false);
static LOW_END: AtomicBool = AtomicBool::new(false);

/// The device's battery is low (the last [`set_device`]).
pub fn low_battery() -> bool {
    LOW_BATTERY.load(Ordering::SeqCst)
}

/// The device profile is low-end (`low_end` from the last [`set_device`]).
pub fn low_end() -> bool {
    LOW_END.load(Ordering::SeqCst)
}

pub fn live_tier() -> &'static str {
    TIERS[TIER.load(Ordering::SeqCst).min(TIERS.len() - 1)]
}

/// Capability snapshot from the last local bench / eval (PR E).
#[derive(Debug, Clone, PartialEq)]
pub struct TierCaps {
    pub context: u64,
    /// Fraction of the local eval set that passed (0.0–1.0). Not function-calling.
    pub eval_pass_rate: f64,
    pub tokens_per_sec: Option<f64>,
    pub first_token_ms: Option<u64>,
}

impl Default for TierCaps {
    fn default() -> Self {
        Self {
            context: LOCAL_CTX_CAP,
            eval_pass_rate: 0.0,
            tokens_per_sec: None,
            first_token_ms: None,
        }
    }
}

fn caps_slot() -> &'static Mutex<TierCaps> {
    static S: OnceLock<Mutex<TierCaps>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(TierCaps::default()))
}

/// Store bench/eval numbers so [`tier_meta`] and the router can use them.
pub fn set_caps(caps: TierCaps) {
    if caps.context > 0 {
        set_ctx_cap(caps.context);
    }
    *caps_slot().lock().expect("local caps") = caps;
}

/// Latest capability snapshot (defaults until a bench runs).
pub fn caps() -> TierCaps {
    caps_slot().lock().expect("local caps").clone()
}

/// Remember that the last on-device answer failed VerifyGate (escalate next online turn).
static LOCAL_VERIFY_FAILED: AtomicBool = AtomicBool::new(false);

fn verify_reason_slot() -> &'static Mutex<Option<String>> {
    static S: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// Cabin / live path: set after a local turn's verify outcome.
pub fn note_local_verify_failed(failed: bool) {
    LOCAL_VERIFY_FAILED.store(failed, Ordering::SeqCst);
    if !failed {
        if let Ok(mut slot) = verify_reason_slot().lock() {
            *slot = None;
        }
    }
}

/// Record a failed local verification together with the reason shown on escalation.
pub fn note_local_verify_failed_with_reason(reason: impl Into<String>) {
    let trimmed = reason.into().trim().to_string();
    if let Ok(mut slot) = verify_reason_slot().lock() {
        *slot = (!trimmed.is_empty()).then_some(trimmed);
    }
    LOCAL_VERIFY_FAILED.store(true, Ordering::SeqCst);
}

/// Stored verification failure reason, if any.
pub fn local_verify_reason() -> Option<String> {
    verify_reason_slot().lock().ok()?.clone()
}

pub fn local_verify_failed() -> bool {
    LOCAL_VERIFY_FAILED.load(Ordering::SeqCst)
}

static FALLBACK_ACTIVE: AtomicBool = AtomicBool::new(false);

/// What chat shows while a turn answers on this computer because Grok has no
/// usable credential (missing or a 401 / refused sign-in).
pub const LOCAL_FALLBACK_MSG: &str = "Using local model, Grok not connected";

/// Live path: the last routed call went to the device because no cloud model could take it.
///
/// A turn that started before Local AI was turned off can finish after it; its
/// `true` is dropped then, so the chip and keep-warm stay off.
pub fn note_fallback(active: bool) {
    FALLBACK_ACTIVE.store(active && toggle_on(), Ordering::SeqCst);
}

pub fn fallback_active() -> bool {
    FALLBACK_ACTIVE.load(Ordering::SeqCst) && toggle_on()
}

/// The model should stay loaded: Local AI is on and a runtime is installed,
/// or the cloud cannot answer. The sampler keep-warm tick loads it in the
/// background and holds it; gaming, pause and quiet hours skip that tick.
pub fn warm_wanted() -> bool {
    if toggle_on() && installed() {
        return true;
    }
    needed()
}

/// The on-device model is the only route that can answer: offline, or the
/// cloud could not. A game then throttles it instead of unloading it.
/// Keep-warm uses [`warm_wanted`] and does not set this.
pub fn needed() -> bool {
    super::connectivity::sync_from_core();
    super::connectivity::state().prefer_local() || fallback_active()
}

/// What a route may do with the local model for one call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalGate {
    pub enabled: bool,
    /// The live tier's id (`local:small`).
    pub tier: String,
    /// The step's data is marked sensitive.
    pub sensitive: bool,
    /// You granted sending sensitive data to the cloud.
    pub cloud_grant: bool,
    /// The step offers a send, delete or credential tool.
    pub hard_tool: bool,
    /// Connectivity is offline (PR B): chat may go local too.
    pub offline: bool,
    /// Offline only is on (LU-13): no step may go to the cloud at all.
    pub offline_switch: bool,
    /// Last on-device answer failed a verify check (PR E): escalate to cloud when online.
    pub local_verify_failed: bool,
    /// The governor's level and whether the runtime is there at all.
    pub capacity: LocalCapacity,
    /// The model loaded now reads pictures: its launch carries its vision
    /// projector, the same launch a step that rides on it uses.
    pub sees_pictures: bool,
    /// Order 0.119: override for whether the turn asks for a connected MCP service.
    pub connector_ask: Option<bool>,
    /// Order 0.119: active local session malformed-tool rate is over threshold.
    pub connector_malformed: bool,
}

impl LocalGate {
    /// The flag and the live tier as set now.
    pub fn now(sensitive: bool, cloud_grant: bool, hard_tool: bool) -> Self {
        let capacity = LocalCapacity::now();
        Self {
            enabled: capacity.available(),
            capacity,
            tier: live_tier().into(),
            sensitive,
            cloud_grant,
            hard_tool,
            offline: super::connectivity::state().prefer_local(),
            offline_switch: nyx_core::offline::enabled(),
            local_verify_failed: local_verify_failed(),
            sees_pictures: super::local_sidecar::loaded()
                .and_then(|l| l.launch)
                .is_some_and(|l| l.projector.is_some()),
            connector_ask: None,
            connector_malformed: false,
        }
    }
}

fn allowed_classes(gate: &LocalGate) -> &'static [&'static str] {
    if gate.offline {
        OFFLINE_CLASSES
    } else {
        LOCAL_CLASSES
    }
}

/// A chat the device answers from a request fitted to its window
/// ([`super::local_fit::fit`] drops tools, guidance and the oldest turns),
/// so the thread's length is no bar. Background steps send their text whole,
/// and a desktop step (`desktop:soft`) keeps the context cap: trimming would
/// drop its desktop tools, and a step without them cannot act.
pub fn fits_by_trimming(class: &str) -> bool {
    let class = class_row(class).map(|r| r.class).unwrap_or(class.trim());
    matches!(class, "chat:quick" | "chat:default")
}

/// The local route may take this step: the flag is on, the class is allowed
/// for this connectivity, the step fits the context cap (or is a chat, which
/// is trimmed to fit on the way), and it is not hard.
pub fn eligible(gate: &LocalGate, class: &str, ctx_tokens: u64) -> bool {
    let class = class_row(class).map(|r| r.class).unwrap_or(class.trim());
    if super::connectivity::is_cloud_only(class) {
        return false;
    }
    gate.enabled
        && !gate.hard_tool
        && class != PREPARE_HARD
        && allowed_classes(gate).contains(&class)
        && (fits_by_trimming(class) || ctx_tokens <= ctx_cap())
}

/// `id` may serve this step: the live tier, and [`eligible`].
pub fn admits(gate: &LocalGate, id: &str, class: &str, ctx_tokens: u64) -> bool {
    is_local(id) && id.trim() == gate.tier && eligible(gate, class, ctx_tokens)
}

/// The class and context would go local if the governor weren't at Unload.
pub fn eligible_if_running(gate: &LocalGate, class: &str, ctx_tokens: u64) -> bool {
    let running = LocalGate {
        enabled: gate.capacity.ready,
        ..gate.clone()
    };
    eligible(&running, class, ctx_tokens)
}

/// Sensitive data with no cloud grant: the local route is the only route.
pub fn privacy_only(gate: &LocalGate) -> bool {
    gate.enabled && gate.sensitive && !gate.cloud_grant
}

/// Offline with a live on-device runtime: prefer local for eligible classes.
pub fn offline_only(gate: &LocalGate) -> bool {
    gate.enabled && gate.offline
}

/// Online after a failed on-device verify: leave local and pick a cloud model.
pub fn escalate_after_verify(gate: &LocalGate) -> bool {
    gate.enabled && !gate.offline && !gate.offline_switch && gate.local_verify_failed
}

/// The on-device model could take chat with Offline only on: Local AI is on
/// and an engine and model are installed. `false` ⇒ the toggle should warn
/// (with [`unavailable_reason`]) before it turns the switch on.
pub fn ready_for_offline() -> bool {
    LocalCapacity::now().ready
}

/// Hard or long work should stay on the cloud when online (PR E).
pub fn too_hard_for_local(class: &str, ctx_tokens: u64, d: f64) -> bool {
    let class = class_row(class).map(|r| r.class).unwrap_or(class.trim());
    class == PREPARE_HARD
        || class.starts_with("repair:")
        || d > 0.7
        || (!fits_by_trimming(class) && ctx_tokens > ctx_cap().saturating_mul(3) / 4)
}

/// `id` may serve a local-first coding turn within the live tier's context cap.
pub fn admits_coding(gate: &LocalGate, id: &str, ctx_tokens: u64) -> bool {
    is_local(id)
        && id.trim() == gate.tier
        && gate.enabled
        && !gate.hard_tool
        && ctx_tokens <= ctx_cap()
}

/// Quiet note when escalating from local to cloud (names both models).
pub fn escalate_note(local_model: &str, cloud_model: &str) -> String {
    format!("Switched from {local_model} (local) to {cloud_model}: the on-device answer failed a check.")
}

/// Escalation note including the specific check or test failure reason when available.
pub fn escalate_note_with_reason(
    local_model: &str,
    cloud_model: &str,
    reason: Option<&str>,
) -> String {
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => format!("Switched from {local_model} (local) to {cloud_model}: {r}."),
        None => escalate_note(local_model, cloud_model),
    }
}

/// The registry source for local tiers. Lists nothing (a no-op) while the flag is off.
pub struct LocalSource;

/// A catalog chat model's card: its resolved skills as capability scores
/// and its overall quality as the intelligence score. Search comes from
/// the sourced table when one exists; a non-chat model or an id with no
/// catalog row gets no scores.
fn catalog_card(m: Option<&nyx_core::local_setup::LocalModel>) -> ModelCard {
    let Some(m) = m.filter(|m| m.is_chat()) else {
        return ModelCard::default();
    };
    let s = nyx_core::local_skills::resolved(m);
    // Tool reliability is selection metadata; caps.tools stays unset so a
    // catalog card's skills stay chat/code/reason/long (local_router_tests).
    let tool_prior = m
        .tool_reliability
        .or_else(|| m.tools().then_some(s.code.max(s.chat)));
    ModelCard {
        caps: CapabilityScores {
            chat: Some(s.chat),
            code: Some(s.code),
            reasoning: Some(s.reason),
            long_context: Some(s.long),
            search: nyx_core::model_registry::search_score_for(m.id),
            ..CapabilityScores::default()
        },
        intelligence: Some(s.quality),
        best_for: m.best_for.iter().map(|t| (*t).to_string()).collect(),
        avoid_for: m.avoid_for.iter().map(|t| (*t).to_string()).collect(),
        speed_tier: m.speed_tier.map(str::to_string),
        cost_efficiency: m.cost_efficiency.or(Some(90)),
        tool_reliability: tool_prior,
        why: m.why.map(str::to_string),
        uncensored: m.uncensored.then_some(true),
        tier: Some(if m.profile.gaming_safe {
            "fast".into()
        } else {
            "workhorse".into()
        }),
        ..ModelCard::default()
    }
}

pub fn tier_meta(id: &str) -> ModelMeta {
    let c = caps();
    let mut card = catalog_card(nyx_core::local_setup::model_by_id(id));
    // The bench measured the model the live tier runs, not the other tier.
    if id == live_tier() {
        card.speed_tps = c
            .tokens_per_sec
            .filter(|t| t.is_finite() && *t > 0.0)
            .map(|t| t.round() as u64);
        card.ttft_ms = c.first_token_ms;
    }
    let mut notice = None;
    if let Some(tps) = c.tokens_per_sec {
        let ft = c.first_token_ms.unwrap_or(0);
        notice = Some(nyx_core::model_registry::Notice {
            severity: "info".into(),
            text: format!(
                "local bench ≈ {tps:.1} tok/s, first token {ft} ms, eval {:.0}%",
                c.eval_pass_rate * 100.0
            ),
        });
    }
    ModelMeta {
        id: id.into(),
        context_length: Some(ctx_cap().max(c.context)),
        // No effort menu: the router picks no effort for a local route. The
        // sidecar maps the turn's own effort onto the levels the model's
        // template renders (`local_effort`).
        efforts: Some(Vec::new()),
        // Chat turns can return OpenAI-compatible tool_calls (web_search / web_fetch).
        tool_calling: Some(true),
        prices: Prices {
            prompt: Some(0),
            cached: Some(0),
            completion: Some(0),
            ..Prices::default()
        },
        notice,
        card,
        ..ModelMeta::default()
    }
}

pub fn catalog_model_meta(m: &nyx_core::local_setup::LocalModel) -> ModelMeta {
    let c = caps();
    ModelMeta {
        id: m.id.into(),
        context_length: Some(u64::from(m.ctx_default).max(c.context).max(LOCAL_CTX_CAP)),
        efforts: Some(Vec::new()),
        tool_calling: Some(true),
        prices: Prices {
            prompt: Some(0),
            cached: Some(0),
            completion: Some(0),
            ..Prices::default()
        },
        card: catalog_card(Some(m)),
        ..ModelMeta::default()
    }
}

/// Provisional card for a non-catalog GGUF: size-bucket starter scores,
/// `probation`, and the `starter` role. `job` lifts a coding specialist's
/// `code` score. See [`nyx_core::local_starter`].
pub fn starter_card(file_mb: u64, job: nyx_core::local_setup::UseCase) -> ModelCard {
    let s = nyx_core::local_starter::starter_skills(file_mb, job);
    ModelCard {
        caps: CapabilityScores {
            chat: Some(s.chat),
            code: Some(s.code),
            reasoning: Some(s.reason),
            long_context: Some(s.long),
            ..CapabilityScores::default()
        },
        intelligence: Some(s.quality),
        roles: vec!["starter".into()],
        probation: true,
        ..ModelCard::default()
    }
}

/// What a GGUF the user added is for, from its file name: a catalog coding
/// family, or a name that says it codes.
fn discovered_job(path: &std::path::Path) -> nyx_core::local_setup::UseCase {
    use nyx_core::local_setup::UseCase;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let key = coding_key(stem);
    let says_so = ["coder", "devstral", "codestral", "codellama", "codegemma"]
        .iter()
        .any(|w| key.contains(w));
    if says_so || is_coding_local_id(stem) {
        UseCase::Coding
    } else {
        UseCase::GeneralChat
    }
}

/// Stable registry id from a file name and a short hash prefix.
pub fn discovered_model_id(path: &std::path::Path, sha256: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    let mut safe = String::with_capacity(stem.len());
    for c in stem.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            safe.push(c.to_ascii_lowercase());
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    if safe.is_empty() {
        safe.push_str("model");
    }
    // Keep ids short: stem truncated, then an 8-char hash prefix.
    let stem_part: String = safe.chars().take(48).collect();
    let hash = match sha256.filter(|h| h.len() >= 8) {
        Some(h) => h[..8].to_ascii_lowercase(),
        None => {
            let mut d = Sha256::new();
            d.update(path.to_string_lossy().as_bytes());
            if let Ok(meta) = std::fs::metadata(path) {
                d.update(meta.len().to_le_bytes());
            }
            d.finalize()
                .iter()
                .take(4)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        }
    };
    format!("{LOCAL_PREFIX}{stem_part}-{hash}")
}

/// Registry row for one discovered / added GGUF with no catalog match.
pub fn discovered_model_meta(
    path: &std::path::Path,
    sha256: Option<&str>,
    bytes: u64,
) -> Option<ModelMeta> {
    let header = nyx_core::gguf::read_meta(path).ok();
    let file_mb = header
        .as_ref()
        .map(|h| h.file_mb)
        .unwrap_or(bytes / (1_024 * 1_024));
    let ctx = header
        .as_ref()
        .map(|h| u64::from(h.context_length))
        .filter(|&c| c > 0)
        .unwrap_or(LOCAL_CTX_CAP);
    let c = caps();
    Some(ModelMeta {
        id: discovered_model_id(path, sha256),
        context_length: Some(ctx.max(c.context).max(LOCAL_CTX_CAP)),
        efforts: Some(Vec::new()),
        tool_calling: Some(true),
        prices: Prices {
            prompt: Some(0),
            cached: Some(0),
            completion: Some(0),
            ..Prices::default()
        },
        card: starter_card(file_mb, discovered_job(path)),
        fingerprint: sha256.map(str::to_string),
        ..ModelMeta::default()
    })
}

/// Discovered and user-added GGUFs that have no catalog chat row: not
/// blocked, not a helper (drafter / mmproj), and not already listed.
fn uncatalogued_local_models(config_dir: &std::path::Path) -> Vec<ModelMeta> {
    uncatalogued_files(config_dir)
        .into_iter()
        .filter_map(|f| discovered_model_meta(&f.path, f.sha256.as_deref(), f.bytes))
        .collect()
}

/// The files behind [`uncatalogued_local_models`].
pub(super) fn uncatalogued_files(
    config_dir: &std::path::Path,
) -> Vec<nyx_core::local_discover::FoundModel> {
    use std::collections::BTreeSet;

    let home = match nyx_core::paths::user_home() {
        Some(h) => h,
        None => return Vec::new(),
    };
    let ollama = std::env::var("OLLAMA_MODELS").ok();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(user) = super::local_sidecar::user_models_dir_for_fetch(config_dir) {
        dirs.push(user);
    }
    dirs.push(config_dir.join("models"));

    let mut found = nyx_core::local_discover::discover(&home, ollama.as_deref(), &dirs);
    // Added files from Settings → Local AI, when not already under a scanned root.
    for path in super::local_sidecar::own_files(config_dir) {
        if found.iter().any(|f| f.path == path) {
            continue;
        }
        let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let blocked = nyx_core::gguf_scan::scan_file(&path).err();
        found.push(nyx_core::local_discover::FoundModel {
            name,
            path,
            bytes,
            source: nyx_core::local_discover::Source::Folder,
            sha256: None,
            blocked,
            vision: false,
        });
    }

    let mut seen_paths = BTreeSet::new();
    let mut out = Vec::new();
    for f in found {
        if f.blocked.is_some() {
            continue;
        }
        if !seen_paths.insert(f.path.clone()) {
            continue;
        }
        if super::local_sidecar::helper_gguf(&f.path) {
            continue;
        }
        if super::local_swap::catalog_for(&f.path).is_some_and(|m| m.is_chat()) {
            continue;
        }
        out.push(f);
    }
    out
}

impl CatalogSource for LocalSource {
    fn kind(&self) -> SourceKind {
        SourceKind::Local
    }

    fn fetch(&self) -> Result<Listing, String> {
        if !available() {
            return Err("the local model is off".into());
        }
        let mut models: Vec<ModelMeta> = TIERS.iter().map(|t| tier_meta(t)).collect();
        let allow_disk = !cfg!(test)
            || crate::perm::config_pinned()
            || nyx_core::paths::env_config_dir().is_some()
            || test_runtime().is_none();
        if allow_disk && let Some(dir) = config_dir() {
            for (m, _) in super::local_sidecar::on_disk(&dir) {
                if !models.iter().any(|existing| existing.id == m.id) {
                    models.push(catalog_model_meta(m));
                }
            }
            for meta in uncatalogued_local_models(&dir) {
                if !models.iter().any(|existing| existing.id == meta.id) {
                    models.push(meta);
                }
            }
        }
        Ok(Listing::new(SourceKind::Local, models))
    }
}

/// One chat message for [`LocalRuntime::chat_stream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// An on-device model. Background helpers return JSON; chat may stream text.
pub trait LocalRuntime: Send + Sync {
    /// `{"label": "<one of labels>", "score": 0.0..1.0}`.
    fn classify(&self, text: &str, labels: &[&str]) -> Result<Value, String>;
    /// `{"summary": "..."}`.
    fn summarize(&self, text: &str, max_words: u32) -> Result<Value, String>;
    /// `{"d": 0.0..1.0}`.
    fn difficulty(&self, text: &str) -> Result<Value, String>;
    /// OpenAI-style chat with optional streaming deltas. Default: unsupported.
    fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let _ = (messages, on_delta);
        Err("local chat is not available on this runtime".into())
    }

    /// [`Self::chat_stream`] at a reasoning effort from [`EFFORT_LADDER`]
    /// (`None`: the template's default). A runtime that can't say how hard
    /// the model thinks ignores it.
    ///
    /// [`EFFORT_LADDER`]: nyx_core::model_registry::EFFORT_LADDER
    fn chat_stream_at(
        &self,
        messages: &[ChatMessage],
        effort: Option<&str>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let _ = effort;
        self.chat_stream(messages, on_delta)
    }

    /// The model's context window in tokens, when the runtime can tell.
    fn context_tokens(&self) -> Option<u64> {
        None
    }

    /// The server reads pictures (its launch carries its vision projector),
    /// so a chat's pictures go to it as they are.
    fn sees_pictures(&self) -> bool {
        false
    }

    /// The model this runtime will answer with is already in memory.
    /// A real server reports true; the sidecar decides a cold start or a
    /// model switch. A test runtime reports false until its first chat, and
    /// again after it switches models, so the loading note shows once.
    fn warmed(&self) -> bool {
        true
    }

    /// Chat with function tools (cabin web_search / web_fetch). Default falls
    /// back to plain [`chat_stream`] and returns no tool calls.
    fn chat_tools(
        &self,
        req: &crate::client::ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let (text, _) = super::live::last_user_text(&req.input);
        let mut deltas = String::new();
        let out = self.chat_stream_at(
            &[ChatMessage {
                role: "user".into(),
                content: text,
            }],
            req.effort.as_deref(),
            &mut |d| deltas.push_str(d),
        )?;
        let text = if out.is_empty() { deltas } else { out };
        Ok(TurnOutput {
            text,
            ..Default::default()
        })
    }

    /// [`Self::chat_tools`] that hands over the words and the thinking as they
    /// come, on a runtime that can. What it hands over is in the turn too.
    fn chat_tools_stream(
        &self,
        req: &crate::client::ResponsesRequest,
        cancel: &CancelToken,
        _on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        self.chat_tools(req, cancel)
    }

    /// Ask for a single grammar-constrained JSON response with low temperature
    /// and no tool calls. Returns the raw content string.
    fn structured_json(
        &self,
        system: &str,
        user: &str,
        schema: &Value,
        max_tokens: u32,
        temperature: f32,
        cancel: &CancelToken,
    ) -> Result<String, String> {
        let _ = (system, user, schema, max_tokens, temperature, cancel);
        Err("structured JSON generation is not available on this runtime".into())
    }
}

/// The installed runtime: test fake, else HTTP client to a loopback sidecar.
pub fn runtime() -> Option<Arc<dyn LocalRuntime>> {
    runtime_for(None, false)
}

pub(crate) fn runtime_for(
    requested_model: Option<&str>,
    allow_loaded_reuse: bool,
) -> Option<Arc<dyn LocalRuntime>> {
    if !available() {
        return None;
    }
    // A helper asking for another on-device model gets the worker beside
    // the loaded one, or the loaded one itself when the pair is split.
    let loaded;
    let (requested_model, allow_loaded_reuse) = match super::local_pair::pick(requested_model) {
        super::local_pair::Pick::Worker(rt) => return Some(rt),
        super::local_pair::Pick::Orchestrator(model) => {
            loaded = model;
            (Some(loaded.as_str()), true)
        }
        super::local_pair::Pick::Usual => (requested_model, allow_loaded_reuse),
    };
    if let Some(rt) = test_runtime() {
        return Some(rt);
    }
    let busy = ensure_production_runtime_for(requested_model, allow_loaded_reuse)?;
    #[cfg(test)]
    if let Some(make) = super::local_sidecar::replay::runtime() {
        return Some(make(busy));
    }
    super::local_http::from_global_sidecar(busy).map(super::local_pair::orchestrator)
}

/// [`runtime`], but only while the model is already loaded (a warmed test
/// fake, or a sidecar that will answer this turn without a start). It never
/// starts or restarts the sidecar, so it returns at once; a cold start could
/// not answer a short call in time anyway.
pub fn warm_runtime() -> Option<Arc<dyn LocalRuntime>> {
    if !available() {
        return None;
    }
    if let Some(rt) = test_runtime() {
        return rt.warmed().then_some(rt);
    }
    if !super::local_sidecar::answers_now() {
        return None;
    }
    super::local_sidecar::global_endpoint()?;
    #[cfg(test)]
    if let Some(make) = super::local_sidecar::replay::runtime() {
        return Some(make(super::local_sidecar::busy()));
    }
    super::local_http::from_global_sidecar(super::local_sidecar::busy())
        .map(super::local_pair::orchestrator)
}

/// Already-loaded AND currently idle local runtime for optional background
/// polish (such as turn-1 chat titles). Never starts, switches, waits for, or
/// evicts a model, and never touches cloud routes.
pub fn idle_background_runtime() -> Option<Arc<dyn LocalRuntime>> {
    if !available() {
        return None;
    }
    if let Some(rt) = test_runtime() {
        return rt.warmed().then_some(rt);
    }
    let busy = super::local_sidecar::try_hybrid_background(|_| true)?;
    #[cfg(test)]
    if let Some(make) = super::local_sidecar::replay::runtime() {
        return Some(make(busy));
    }
    super::local_http::from_global_sidecar(busy).map(super::local_pair::orchestrator)
}

/// The chat should say [`LOCAL_LOADING_NOTE`]: this turn will cold-start the
/// on-device server, or switch the model file it is serving. A server already
/// serving that file stays up between turns and the note stays quiet. Idle
/// unload still uses the timeout from Settings.
#[cfg(test)]
pub(crate) fn needs_loading_note() -> bool {
    needs_loading_note_for(None)
}

pub(crate) fn needs_loading_note_for(requested_model: Option<&str>) -> bool {
    if requested_model.is_some_and(|m| m.trim() == FLEET_GPU_ROUTE_ID)
        && super::fleet_compute::client_should_use_fleet_gpu()
    {
        return false;
    }
    if let Some(rt) = test_runtime() {
        return !rt.warmed();
    }
    let Some(dir) = config_dir() else {
        return true;
    };
    super::local_sidecar::will_start_or_switch_for(&dir, requested_model)
}

/// Start the sidecar if needed; the guard marks this caller's request in
/// flight for as long as it holds the runtime.
fn ensure_production_runtime_for(
    requested_model: Option<&str>,
    allow_loaded_reuse: bool,
) -> Option<super::local_sidecar::Busy> {
    let dir = config_dir()?;
    match super::local_sidecar::acquire_for_request_model(&dir, requested_model, allow_loaded_reuse)
    {
        Ok(busy) => {
            set_bootstrap_error(None);
            Some(busy)
        }
        // Turned off mid-request, a governor pause or the crash breaker isn't
        // a broken install.
        Err(_)
            if !toggle_on()
                || super::local_sidecar::stop_pending()
                || super::local_gov::paused()
                || super::local_gov::may_start(super::local_sidecar::unix_ms()).is_err() =>
        {
            None
        }
        // Nor is a call that met a restart without the draft model.
        Err(e) if e == super::local_sidecar::DROPPING_DRAFT => None,
        Err(e) => {
            set_bootstrap_error(Some(e));
            None
        }
    }
}

#[cfg(not(test))]
fn test_on() -> bool {
    false
}

#[cfg(not(test))]
fn test_runtime() -> Option<Arc<dyn LocalRuntime>> {
    None
}

#[cfg(test)]
thread_local! {
    static TEST_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TEST_RT: std::cell::RefCell<Option<Arc<dyn LocalRuntime>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_on() -> bool {
    TEST_ON.with(std::cell::Cell::get)
}

#[cfg(test)]
fn test_runtime() -> Option<Arc<dyn LocalRuntime>> {
    TEST_RT.with(|r| r.borrow().clone())
}

/// Tests only: the flag on for this thread, with a fake runtime. Dropping it switches both off.
#[cfg(test)]
pub(crate) struct ForceOn;

#[cfg(test)]
impl ForceOn {
    pub(crate) fn with(rt: Option<Arc<dyn LocalRuntime>>) -> Self {
        TEST_ON.with(|c| c.set(true));
        TEST_RT.with(|r| *r.borrow_mut() = rt);
        Self
    }
}

/// Tests only: a fake runtime installed for this thread, with the flag left to
/// [`set_enabled`]. Dropping it uninstalls the runtime.
#[cfg(test)]
pub(crate) struct Installed;

#[cfg(test)]
impl Installed {
    pub(crate) fn with(rt: Arc<dyn LocalRuntime>) -> Self {
        TEST_RT.with(|r| *r.borrow_mut() = Some(rt));
        Self
    }
}

#[cfg(test)]
impl Drop for Installed {
    fn drop(&mut self) {
        TEST_RT.with(|r| *r.borrow_mut() = None);
    }
}

#[cfg(test)]
impl Drop for ForceOn {
    fn drop(&mut self) {
        TEST_ON.with(|c| c.set(false));
        TEST_RT.with(|r| *r.borrow_mut() = None);
    }
}

/// Labels the background classes ask the local model for.
const CLASS_LABELS: &[&str] = &["routine", "needs_attention", "sensitive"];

/// Answer one local call on the device. No network, no egress line. A heavy
/// background step first waits (up to [`HEAVY_WAIT`]) for RampUp; Stop ends the wait.
pub fn serve(class: &str, text: &str, cancel: &CancelToken) -> Result<TurnOutput, ClientError> {
    serve_within_model(class, None, text, HEAVY_WAIT, cancel)
}

/// [`serve`] honoring an explicit routed model pick when one was selected.
/// Memory and routine calls are answered from the whole request.
pub(crate) fn serve_model(
    class: &str,
    model: Option<&str>,
    req: &crate::client::ResponsesRequest,
    text: &str,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    if takes_whole_request(class) {
        return serve_whole(class, model, req, text, cancel);
    }
    serve_within_model(class, model, text, HEAVY_WAIT, cancel)
}

/// The task kind a device turn picks its model for. A typed chat turn
/// reads its own kind, as the router's pick did: a debugging question
/// typed in chat is coding work for the model on disk too, not everyday
/// chat.
pub(crate) fn turn_kind(class: &str, tokens: u64, text: &str, picture: bool) -> Option<TaskKind> {
    let lane = if class == super::ask::CHAT_CLASS && !text.trim().is_empty() {
        let cx = super::ask::AskContext {
            ctx_tokens: tokens,
            needs_image: picture,
            ..super::ask::AskContext::default()
        };
        super::ask::read(text, &cx).lane()
    } else {
        class
    };
    super::local_task::kind(lane, tokens, text)
}

/// The task kind of a whole chat call. [`turn_kind`] reads only the newest
/// message, but an 18+ chat stays 18+ on a clean follow-up ("keep going"):
/// the call was kept on this computer because the chat holds an 18+ voice or
/// explicit turns, so the model is chosen as an 18+ turn too, and a stock
/// build that still refuses never answers it.
pub(crate) fn request_kind(
    class: &str,
    tokens: u64,
    text: &str,
    picture: bool,
    input: &[crate::client::InputItem],
) -> Option<TaskKind> {
    let kind = turn_kind(class, tokens, text, picture);
    if kind.is_none() || kind == Some(TaskKind::Adult) {
        return kind;
    }
    if super::adult::voice_on(input) || super::adult::explicit(input) {
        return Some(TaskKind::Adult);
    }
    kind
}

/// What the router starts this turn with: the lightest model that handles
/// it well, from the words and from what the machine has free right now.
fn start_for_turn(
    class: &str,
    text: &str,
    ctx_tokens: u64,
    picture: bool,
    conversation_id: &str,
    own: Own,
    prior_user: &[&str],
) -> super::light_start::Start {
    use super::light_start as ls;
    if own != Own::NewTurn {
        if let Some(start) = ls::continuing() {
            return start;
        }
    }
    let now_ms = super::local_sidecar::unix_ms();
    let info = if own == Own::NewTurn {
        ls::begin_turn(now_ms, text)
    } else {
        ls::peek_turn(now_ms, text)
    };
    let coding = crate::tools::coding::wants_on_device(conversation_id)
        || crate::code_guard::is_set(conversation_id);
    let classified = ls::classify(&ls::Turn {
        class,
        text,
        ctx_tokens,
        coding,
        picture,
        prior_user,
    });
    let own_cpu =
        super::local_sidecar::secs_since_reply(now_ms).saturating_mul(1_000) < ls::OWN_CPU_QUIET_MS;
    let load = ls::Load::from_scale(&super::local_scale::scale_now(now_ms), own_cpu);
    let pressure = ls::pressure(&load);
    let wants_triage = ls::triage_wanted(classified, pressure, own == Own::NewTurn, picture);
    let answer = wants_triage
        .then(|| super::local_triage::triage(&crate::perm::app_config_dir(), text))
        .flatten();
    let classified = ls::after_triage(classified, answer);
    let mut start = ls::start_for(
        classified,
        pressure,
        info.retry,
        info.weak,
        ls::grace_secs(info.last_kind, info.recent_turns, pressure),
        info.turn,
    );
    start.triaged = answer.is_some();
    // Structural coding is filled here (text is available) so local_swap can
    // refuse a BestFor(Code) upgrade on casual/general turns that ask::read
    // only scored as Debug from everyday words.
    start.structural_coding =
        classified.class == ls::TaskClass::Coding || ls::structural_coding_evidence(text, coding);
    if own == Own::NewTurn {
        ls::remember(start);
    }
    start
}

/// Whose request reaches the start of a turn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Own {
    /// A person's new message.
    NewTurn,
    /// A tool step of the turn in progress.
    Step,
    /// A background helper's step: never a person's turn.
    Helper,
}

/// Arms the sidecar residency lock from the last [`super::sticky::evaluate_residency`]
/// decision for this conversation — including `swap_trigger` overrides — not a
/// synthetic always-keep. Helper / background turns clear the lock.
pub(crate) fn arm_residency_for_serve(
    class: &str,
    conversation_id: &str,
) -> super::sticky::ResidencyLockGuard {
    let helper = super::local_scale::helper_turn(class, conversation_id);
    match super::sticky::last_decision(conversation_id) {
        Some(d) if !helper => super::sticky::ResidencyLockGuard::arm(&d),
        _ => super::sticky::ResidencyLockGuard::clear(),
    }
}

/// Chat path that keeps function tools (cabin `web_search` / `web_fetch`) so the
/// agent loop can run them and round-trip results. Memory and routine calls
/// keep their whole request; other background classes stay text-only via
/// [`serve`].
pub fn serve_request(
    class: &str,
    req: &crate::client::ResponsesRequest,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    serve_request_noting(class, req, cancel, &mut || {})
}

fn try_fleet_gpu_streaming(
    req: &crate::client::ResponsesRequest,
    cancel: &CancelToken,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<TurnOutput, ClientError> {
    let mut last_err = "no eligible paired Fleet GPU host".to_string();
    while let Some(peer) = super::fleet_compute::best_fleet_gpu_at(super::local_sidecar::unix_ms())
    {
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        let mut streamed_from_peer = false;
        let rt = super::local_http::FleetGpuRuntime::new(peer);
        let res = rt.chat_tools_stream(req, cancel, &mut |ev| {
            streamed_from_peer |= matches!(ev, StreamEvent::TextDelta(_));
            on_event(ev);
        });
        match res {
            Ok(turn) => return Ok(turn),
            Err(_) if cancel.is_cancelled() => return Err(ClientError::Cancelled),
            Err(err) => {
                last_err = err;
                if streamed_from_peer {
                    break;
                }
            }
        }
    }
    Err(ClientError::Protocol(last_err))
}

fn try_fleet_gpu_within(
    class: &str,
    text: &str,
    effort: Option<&str>,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    let mut last_err = "no eligible paired Fleet GPU host".to_string();
    let class = class_row(class).map(|r| r.class).unwrap_or(class);
    while let Some(peer) = super::fleet_compute::best_fleet_gpu_at(super::local_sidecar::unix_ms())
    {
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        let rt = super::local_http::FleetGpuRuntime::new(peer);
        let res = if matches!(class, "chat:quick" | "chat:default" | "desktop:soft") {
            let mut deltas = String::new();
            rt.chat_stream_at(
                &[ChatMessage {
                    role: "user".into(),
                    content: text.into(),
                }],
                effort,
                &mut |d| deltas.push_str(d),
            )
            .map(|out| TurnOutput {
                text: if out.is_empty() { deltas } else { out },
                ..Default::default()
            })
        } else {
            let answer = if class == "background:summarize" {
                rt.summarize(text, 60)
            } else {
                rt.classify(text, CLASS_LABELS)
            };
            answer.map(|v| TurnOutput {
                text: v.to_string(),
                ..Default::default()
            })
        };
        match res {
            Ok(turn) => return Ok(turn),
            Err(_) if cancel.is_cancelled() => return Err(ClientError::Cancelled),
            Err(err) => last_err = err,
        }
    }
    Err(ClientError::Protocol(last_err))
}

/// [`serve_request`] that tells the chat, before the wait, when this turn
/// will cold-start the server or switch its model file.
pub(super) fn serve_request_noting(
    class: &str,
    req: &crate::client::ResponsesRequest,
    cancel: &CancelToken,
    on_load: &mut dyn FnMut(),
) -> Result<TurnOutput, ClientError> {
    serve_request_streaming(class, req, cancel, &mut |ev| {
        if ev.is_none() {
            on_load();
        }
    })
}

/// [`serve_request_noting`] that emits `None` when a local cold-start load begins
/// and `Some(event)` as the reply streams in: the thinking always, the words
/// only from a remote Fleet GPU.
pub(super) fn serve_request_streaming(
    class: &str,
    req: &crate::client::ResponsesRequest,
    cancel: &CancelToken,
    on_event: &mut dyn FnMut(Option<StreamEvent>),
) -> Result<TurnOutput, ClientError> {
    let (text, picture) = super::live::last_user_text(&req.input);
    let class_norm = class_row(class).map(|r| r.class).unwrap_or(class);
    // Only the app's own background work is text-only; every other class is a
    // reply someone reads (a math turn, a plan, an 18+ turn kept on device).
    if takes_whole_request(class) {
        let fleet = (req.model.trim() == FLEET_GPU_ROUTE_ID).then_some(FLEET_GPU_ROUTE_ID);
        return serve_whole(class, fleet, req, &text, cancel);
    }
    if class_norm.starts_with("background:") {
        return serve(class, &text, cancel);
    }
    let tokens = (text.len() as u64).div_ceil(4);
    let _need =
        super::local_scale::NeedGuard::set(super::local_scale::need(class_norm, tokens, &text));
    let kind = request_kind(class_norm, tokens, &text, picture, &req.input);
    let _kind = super::local_task::KindGuard::set(kind);
    // Honor the real evaluate_residency decision from live::decide (including
    // swap_trigger / keep_loaded), so RealFailure / ContextOverflow /
    // HardwareContention / UserPick reach the sidecar lock guard.
    let _residency_lock = arm_residency_for_serve(class, &req.conversation_id);
    let helper = super::local_scale::helper_turn(class, &req.conversation_id);
    let own = if helper {
        Own::Helper
    } else if matches!(
        req.input.last(),
        Some(crate::client::InputItem::Message { role, .. }) if role == "user"
    ) {
        Own::NewTurn
    } else {
        Own::Step
    };
    let prior_owned = super::action_intent::prior_user_from_input(&req.input);
    let prior_refs = super::action_intent::prior_refs(&prior_owned);
    let _start = super::light_start::StartGuard::set(Some(start_for_turn(
        class_norm,
        &text,
        tokens,
        picture,
        &req.conversation_id,
        own,
        &prior_refs,
    )));
    // The chat's tier: the person's words this turn, else the chat's setting.
    // The router decides the model from it; the model never picks it.
    let config_dir = crate::perm::app_config_dir();
    let care_first = crate::brain::care_first_enabled(&config_dir);
    let mut standing = super::local_pin::get(&config_dir, &req.conversation_id);
    // "From now on, be quick" keeps the tier after a restart; "back to auto"
    // drops it. A save that fails still serves this turn as asked.
    if let Some(ask) = super::local_scale::standing_ask(&text, care_first, helper) {
        standing = super::local_pin::set(&config_dir, &req.conversation_id, ask).unwrap_or(ask);
    }
    let tier = super::local_scale::chat_tier(&text, care_first, helper, standing);
    let _tier = super::local_scale::ChatGuard::set(tier);
    // The person's newest message carries a picture: the swap loads a model
    // that can see it, when one is on disk and fits (a helper's turn never
    // swaps a model for a picture it quotes).
    let _picture = super::local_vision::PictureGuard::set(picture && !helper);
    // Background helpers hold the model right after a person's message: the
    // picture waits for them (a while) instead of losing to them.
    if picture && !helper {
        let waited = super::local_sidecar::wait_for_vision(
            &config_dir,
            super::local_sidecar::VISION_DRAIN,
            &|| cancel.is_cancelled(),
        );
        if waited == super::local_sidecar::Drain::Cancelled {
            return Err(ClientError::Cancelled);
        }
        super::local_vision::note_waited();
    }
    super::local_sidecar::take_ask_outcome();
    // Arm surface guards BEFORE checking needs_loading_note_for so the
    // loading note and runtime acquisition observe the exact same swap plan.
    let code_local_only = crate::code_panel::call_code_local_only(&req.conversation_id, "");
    let is_code_turn = crate::code_guard::is_set(&req.conversation_id) || code_local_only;
    let loaded_matches_req = super::local_sidecar::loaded()
        .is_some_and(|l| super::local_sidecar::model_matches_id(&l.model, &req.model));
    let local_only_reuse = loaded_matches_req
        || ((super::connectivity::state().prefer_local() || nyx_core::offline::enabled())
            && super::local_sidecar::loaded().is_some()
            && TIERS.contains(&req.model.trim()));
    let coding_override = matches!(
        super::sticky::residency_lock_override(),
        Some(super::sticky::SwapTrigger::CodingIntent)
    );
    let _non_coding = super::local_swap::NonCodingOnlyGuard::arm(
        !is_code_turn
            && !coding_override
            && !local_only_reuse
            && super::local_swap::chat_avoids_coders(&config_dir, &req.model),
    );
    let _coding_only =
        super::local_swap::CodingOnlyGuard::arm(code_local_only && !local_only_reuse);
    if req.model.trim() == FLEET_GPU_ROUTE_ID {
        let out = try_fleet_gpu_streaming(req, cancel, &mut |ev| on_event(Some(ev)));
        if !helper && out.is_ok() {
            super::local_live::note_reply(&req.conversation_id, None);
        }
        return out;
    }
    if !req.tools.is_empty() || req.text_format.is_some() {
        super::local_spec::note_tools();
    }
    // After the turn's model choice and surface guards are set, so a switch is
    // the same one the load is about to make. The note is sent before that
    // load waits.
    if needs_loading_note_for(Some(&req.model)) {
        on_event(None);
    }
    let Some(rt) = runtime_for(Some(&req.model), local_only_reuse) else {
        return Err(ClientError::Protocol(no_runtime_msg()));
    };
    if is_code_turn {
        super::local_sidecar::set_holder(super::local_sidecar::SidecarHolder::Code);
    } else if class_norm == super::ask::CHAT_CLASS && !super::local_sidecar::code_holds_sidecar() {
        super::local_sidecar::set_holder(super::local_sidecar::SidecarHolder::Chat);
    }
    // Nyx stays the assistant persona; the loaded device model is identified
    // separately so it can be named truthfully when asked.
    let mut req = req.clone();
    // A server without its vision projector (`--mmproj`) refuses any
    // request with a picture in it, and the picture stays in the chat, so
    // each later turn would fail too: unless the launch reads pictures, the
    // model is told a picture was there instead. With the vision helper on,
    // that stand-in is a short description. One that reads them gets
    // each as PNG or JPEG (WebP transcoded for llama.cpp's stb_image).
    let vision = super::local_vision::prepare_images(&mut req.input, rt.sees_pictures());
    let blind = vision.stripped > 0;
    // The device window is often 4k to 16k: send only what fits, with room to
    // answer. With or without tools, so a long chat is trimmed on the way
    // (the oldest turns first) instead of being refused for its length.
    let launched_ctx = super::local_sidecar::loaded()
        .and_then(|l| l.launch)
        .map(|a| u64::from(a.ctx))
        .filter(|&c| c > 0);
    let n_ctx = rt
        .context_tokens()
        .unwrap_or_else(|| launched_ctx.map_or(4_096, |c| c.min(4_096)));
    super::local_health::log("n_ctx", Some(&n_ctx.to_string()));
    // Order 27: a local coding turn takes a lean prompt before the window
    // fit (frontier / Hangout chat-only never reach here). It starts from
    // code tools and can load the rest; where nothing can be loaded it keeps
    // only code tools, plus MCP connectors in project chats.
    let harness_id = if helper {
        String::new()
    } else {
        req.conversation_id.clone()
    };
    let machine = crate::local_harness::tier_for(n_ctx);
    let coding = crate::tools::coding::wants_on_device(&req.conversation_id);
    // The cached network state, never a probe: an offline turn spends no
    // window on web or connector tools it can't reach.
    let offline = crate::tools::coding::offline();
    // A chat's own coding step may run in the cheap lane helpers use.
    let open_coding = coding
        && crate::tools::coding::opens(&req.conversation_id, &req.model)
        && disclosure::can_disclose(&req.conversation_id, &req.tools);
    disclosure::note_open_coding(&req.conversation_id, open_coding);
    if coding {
        if crate::slim_profile::should_apply(live_tier()) {
            if !open_coding {
                crate::slim_profile::filter_tools(&mut req.tools, &req.conversation_id, &text);
                super::hybrid::apply_session_step_scope(&req.conversation_id, &mut req.tools);
            }
            let chat = if open_coding {
                req.conversation_id.as_str()
            } else {
                harness_id.as_str()
            };
            let profile = crate::slim_profile::session_profile(
                chat,
                if crate::local_harness::catalog_ability(&req.model).is_some() {
                    &req.model
                } else {
                    live_tier()
                },
                n_ctx,
                true,
            );
            let tools = &req.tools;
            let examples = || {
                let present: Vec<String> = if open_coding {
                    disclosure::starting_tools(chat, tools)
                } else {
                    tools
                        .iter()
                        .filter_map(|t| t["name"].as_str().map(str::to_string))
                        .collect()
                };
                let present: Vec<&str> = present.iter().map(String::as_str).collect();
                crate::slim_profile::tool_examples(&present)
            };
            prefix::slim(chat, &mut req.input, &text, profile, &examples);
        } else {
            let keep_mcp = crate::code_guard::is_set(&req.conversation_id);
            crate::tools::coding::filter_tools_keeping_mcp(&mut req.tools, keep_mcp);
            if keep_mcp {
                crate::tools::coding::prefer_notion_mcp_first(&mut req.tools, &text);
            }
            crate::tools::coding::apply_lean_prompt(&mut req.input);
        }
        if offline {
            crate::tools::coding::drop_unreachable_mcp(&mut req.tools);
        }
    }
    // A picture ask, or a computer that can draw, keeps the picture tool
    // even on a small window, and the device is told it can draw.
    let can_draw = super::local_image::can_draw_here();
    let ask = crate::brain::is_picture_ask(&text);
    // A coding turn that asks for no picture leaves the picture tool loadable.
    let keep = if open_coding && !ask {
        &[][..]
    } else {
        super::local_image::ready_on_device(&mut req, can_draw, ask)
    };
    prefix::settle(&mut req.input);
    prefix::stamp(
        &mut req.input,
        live_tier(),
        super::local_sidecar::model_name(&crate::perm::app_config_dir()).as_deref(),
        req.effort.as_deref(),
    );
    // A picture ask this computer can draw: the step must call the picture
    // tool. An engine that refuses a required tool call answers as usual.
    let forced = super::local_image::picture_step(&req, can_draw, ask).then(|| {
        let narrow = super::local_image::only_picture_tool(&req);
        let (mut fitted, _) = super::local_fit::fit_keeping(&narrow, n_ctx, keep, coding, offline);
        prefix::settle_fit(&mut fitted.input);
        let _force = super::local_image::ForceGuard::set();
        // Not shown live: when this step fails, the usual one thinks again.
        rt.chat_tools(&fitted, cancel)
    });
    let out = match forced {
        Some(Ok(out)) => Ok(super::local_image::with_picture_call(out, &text)),
        Some(Err(e)) if cancel.is_cancelled() => Err(e),
        _ => {
            if open_coding && harness_id.is_empty() {
                let id = req.conversation_id.clone();
                let plan = disclosure::plan(&id, &req.model, &text, machine, n_ctx, true);
                let new_turn = matches!(
                    req.input.last(),
                    Some(crate::client::InputItem::Message { role, .. }) if role == "user"
                );
                disclosure::disclose_for(&mut req, &text, plan, keep, new_turn);
            }
            if !harness_id.is_empty() {
                let model_name = super::local_sidecar::model_name(&crate::perm::app_config_dir());
                crate::local_harness::with_session(&harness_id, |s| {
                    s.model_id = model_name.clone();
                });
                let prefer_sr = model_name.as_deref().is_some_and(|m| {
                    crate::local_harness::edit_format::prefer_search_replace(
                        &crate::perm::app_config_dir(),
                        m,
                    )
                });
                if coding && !open_coding {
                    disclosure::steady(&harness_id, &mut req.tools);
                } else {
                    let plan = disclosure::plan(
                        &harness_id,
                        &req.model,
                        &text,
                        machine,
                        n_ctx,
                        open_coding,
                    );
                    let new_turn = own == Own::NewTurn;
                    if !disclosure::disclose_for(&mut req, &text, plan, keep, new_turn) {
                        disclosure::release(&harness_id);
                    }
                }
                if machine.hashline() && !prefer_sr {
                    hashline::describe(&mut req.tools);
                }
            }
            let (mut fitted, _) = super::local_fit::fit_keeping(&req, n_ctx, keep, coding, offline);
            prefix::settle_fit(&mut fitted.input);
            if open_coding && harness_id.is_empty() {
                disclosure::hold_dropped(&req.conversation_id, &req.tools, &fitted.tools);
            }
            if !harness_id.is_empty() {
                disclosure::hold_dropped(&harness_id, &req.tools, &fitted.tools);
                window::note(&harness_id, machine, n_ctx, &fitted);
            }
            rt.chat_tools_stream(&fitted, cancel, &mut |ev| on_event(Some(ev)))
        }
    };
    note_task_reply(kind, &out, cancel);
    super::local_ladder::records::note_turn(&out, cancel.is_cancelled());
    if own == Own::NewTurn || own == Own::Step {
        if let (Ok(o), false) = (&out, cancel.is_cancelled()) {
            super::light_start::note_reply(
                super::local_sidecar::unix_ms(),
                &text,
                &super::light_start::Reply {
                    text: &o.text,
                    has_calls: !o.calls.is_empty(),
                    out_of_budget: o.out_of_budget(),
                },
            );
        }
    }
    // The line under the reply: which model answered and why. A helper's
    // steps never show one.
    let ask = super::local_sidecar::take_ask_outcome();
    if !helper {
        match &out {
            Ok(_) => {
                super::local_live::note_reply(&req.conversation_id, ask);
                // Only the person's newest message: an older picture the
                // chat carries isn't news under this reply.
                if blind && picture {
                    super::local_live::note_blind(&req.conversation_id);
                }
            }
            Err(_) => super::local_live::forget_line(&req.conversation_id),
        }
    }
    out.map_err(|e| {
        if cancel.is_cancelled() {
            ClientError::Cancelled
        } else {
            ClientError::Protocol(e)
        }
    })
}

/// Teach the per-task picker how the running model did on this kind of
/// task: a refusal or an error marks it down, a good reply eases the mark.
fn note_task_reply(kind: Option<TaskKind>, out: &Result<TurnOutput, String>, cancel: &CancelToken) {
    let Some(kind) = kind else { return };
    if cancel.is_cancelled() {
        return;
    }
    let Some(model) = super::local_sidecar::loaded().map(|l| l.model) else {
        return;
    };
    let ok = match out {
        Ok(o) => super::local_task::answered(&o.text, !o.calls.is_empty()),
        Err(_) => false,
    };
    super::local_task::note_reply(&crate::perm::app_config_dir(), &model, kind, ok);
}

/// Background calls that bring their own instructions and reply shape, so
/// the device answers the whole request. Matched before aliases:
/// `routine:fill` routes as `background:classify`.
const WHOLE_REQUEST_CLASSES: &[&str] = &["background:dream", "background:memory", "routine:fill"];

/// Most tokens such a call may write, so a runaway reply ends.
pub(super) const WHOLE_REPLY_TOKENS: u64 = 4_096;

thread_local! {
    static WHOLE_CALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// This thread is serving a whole background request: the engine keeps it
/// off the chat's slot and bounds its reply.
pub(super) fn whole_call() -> bool {
    WHOLE_CALL.with(std::cell::Cell::get)
}

struct WholeCallGuard(bool);

impl Drop for WholeCallGuard {
    fn drop(&mut self) {
        WHOLE_CALL.with(|c| c.set(self.0));
    }
}

fn takes_whole_request(class: &str) -> bool {
    WHOLE_REQUEST_CLASSES.contains(&class.trim())
}

/// Bytes of prompt a whole background request of `bytes` may carry on this
/// device, with room left for its reply. `None` when it fits as it is or a
/// cloud model would read it whole. It is cut down only when the device is
/// what answers it, or nothing answers it whole and the device takes it cut.
pub(crate) fn whole_prompt_budget(class: &str, model: &str, bytes: usize) -> Option<usize> {
    if !takes_whole_request(class) || !available() {
        return None;
    }
    let window = warm_runtime()
        .and_then(|rt| rt.context_tokens())
        .map_or(ctx_cap(), |n| n.min(ctx_cap()));
    let room = window.saturating_sub(super::local_fit::reply_reserve(window));
    let full = crate::tokens::estimate_token_bytes(bytes as u64);
    if full <= room {
        return None;
    }
    let dir = crate::perm::app_config_dir();
    // No session, so this look ahead leaves no episode state behind.
    let decide = |ctx_tokens| {
        let call = super::RouteCall {
            provider: super::PROVIDER_XAI,
            class,
            model,
            effort: Some("low"),
            ctx_tokens,
            providers: true,
            ..super::RouteCall::default()
        };
        super::live::decide(&dir, &call, nyx_core::now_ms())
    };
    let here = |d: &super::live::Decision| d.on_device() && d.route.model != FLEET_GPU_ROUTE_ID;
    let whole = decide(full);
    let nowhere = whole.route.no_route
        || (!whole.on_provider()
            && !crate::chatgpt_plan::is_model(&whole.route.model)
            && whole
                .route
                .rule_ids
                .iter()
                .any(|r| r == "cost:not_included"));
    (here(&whole) || (nowhere && here(&decide(room))))
        .then(|| crate::tokens::estimate_chars(room) as usize)
}

/// Answer a whole background request on the device: its system prompt,
/// messages and reply schema go to the model as they are. It never waits for
/// RampUp, since someone may be waiting on it, but a pause still refuses it.
fn serve_whole(
    class: &str,
    requested_model: Option<&str>,
    req: &crate::client::ResponsesRequest,
    text: &str,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    if cancel.is_cancelled() {
        return Err(ClientError::Cancelled);
    }
    if super::local_gov::paused() {
        return Err(ClientError::Protocol(LOCAL_PAUSED_MSG.into()));
    }
    let tokens = crate::compact::estimate_input_tokens(&req.input);
    let _need = super::local_scale::NeedGuard::set(super::local_scale::need(class, tokens, text));
    let _kind = super::local_task::KindGuard::set(super::local_task::kind(class, tokens, text));
    let mut req = req.clone();
    if req.effort.is_none() {
        req.effort = Some("low".into());
    }
    let mut out = if requested_model.is_some_and(|m| m.trim() == FLEET_GPU_ROUTE_ID) {
        try_fleet_gpu_streaming(&req, cancel, &mut |_| {})?
    } else {
        super::local_spec::note_tools();
        let Some(rt) = runtime_for(requested_model, false) else {
            return Err(ClientError::Protocol(no_runtime_msg()));
        };
        let _whole = WholeCallGuard(WHOLE_CALL.with(|c| c.replace(true)));
        rt.chat_tools(&req, cancel).map_err(|e| {
            if cancel.is_cancelled() {
                ClientError::Cancelled
            } else {
                ClientError::Protocol(e)
            }
        })?
    };
    if out.truncated {
        return Err(ClientError::Protocol(
            "The on-device model's reply was cut off.".into(),
        ));
    }
    out.reasoning_items.clear();
    Ok(out)
}

#[cfg(test)]
pub(crate) fn serve_within(
    class: &str,
    text: &str,
    heavy_wait: std::time::Duration,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    serve_within_model(class, None, text, heavy_wait, cancel)
}

fn serve_within_model(
    class: &str,
    requested_model: Option<&str>,
    text: &str,
    heavy_wait: std::time::Duration,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    serve_within_at(class, requested_model, text, None, heavy_wait, cancel)
}

/// [`serve_within`] with the turn's reasoning effort, which only chat uses.
fn serve_within_at(
    class: &str,
    requested_model: Option<&str>,
    text: &str,
    effort: Option<&str>,
    heavy_wait: std::time::Duration,
    cancel: &CancelToken,
) -> Result<TurnOutput, ClientError> {
    let tokens = (text.len() as u64).div_ceil(4);
    let _need = super::local_scale::NeedGuard::set(super::local_scale::need(class, tokens, text));
    let kind = super::local_task::kind(class, tokens, text);
    let _kind = super::local_task::KindGuard::set(kind);
    if heavy(class, tokens) && super::local_gov::level() != Level::RampUp {
        match super::local_gov::wait_for_ramp_up(heavy_wait, &|| cancel.is_cancelled()) {
            None => return Err(ClientError::Cancelled),
            Some(Level::Unload) => {
                return Err(ClientError::Protocol(LOCAL_PAUSED_MSG.into()));
            }
            Some(_) => {}
        }
    }
    if requested_model.is_some_and(|m| m.trim() == FLEET_GPU_ROUTE_ID) {
        return try_fleet_gpu_within(class, text, effort, cancel);
    }
    let class = class_row(class).map(|r| r.class).unwrap_or(class);
    let chat = matches!(class, "chat:quick" | "chat:default" | "desktop:soft");
    // Every other class answers in JSON.
    if !chat {
        super::local_spec::note_tools();
    }
    let Some(rt) = runtime_for(requested_model, false) else {
        return Err(ClientError::Protocol(no_runtime_msg()));
    };
    if chat {
        let mut deltas = String::new();
        let out = rt
            .chat_stream_at(
                &[ChatMessage {
                    role: "user".into(),
                    content: text.into(),
                }],
                effort,
                &mut |d| deltas.push_str(d),
            )
            .map(|out| TurnOutput {
                text: if out.is_empty() { deltas } else { out },
                reasoning: String::new(),
                calls: Vec::new(),
                usage: Usage::default(),
                ..Default::default()
            });
        note_task_reply(kind, &out, cancel);
        return out.map_err(ClientError::Protocol);
    }
    let ask = |rt: &dyn LocalRuntime| {
        if class == "background:summarize" {
            rt.summarize(text, 60)
        } else {
            rt.classify(text, CLASS_LABELS)
        }
    };
    let side = (requested_model.is_none() && pool::fits(text))
        .then(pool::side)
        .flatten()
        .and_then(|side| ask(side.as_ref()).ok());
    let answer = match side {
        Some(v) => Ok(v),
        None => ask(rt.as_ref()),
    };
    let v = answer.map_err(ClientError::Protocol)?;
    Ok(TurnOutput {
        text: v.to_string(),
        reasoning: String::new(),
        calls: Vec::new(),
        usage: Usage::default(),
        ..Default::default()
    })
}

#[cfg(test)]
mod ollama_ctx_tests {
    use super::*;

    #[test]
    fn apply_ollama_num_ctx_sets_cap_from_show() {
        set_ctx_cap(LOCAL_CTX_CAP);
        let cap = apply_ollama_num_ctx(
            Some("http://127.0.0.1:11434"),
            Some("gemma4:e4b"),
            None,
            |url| {
                assert!(url.ends_with("/api/tags"));
                Ok(r#"{"models":[{"name":"gemma4:e4b"}]}"#.into())
            },
            |url, body| {
                assert!(url.ends_with("/api/show"));
                assert!(body.contains("gemma4:e4b"));
                Ok(
                    r#"{"parameters":"num_ctx 8192","model_info":{"gemma3.context_length":32768}}"#
                        .into(),
                )
            },
        );
        assert_eq!(cap, Some(8192));
        assert_eq!(ctx_cap(), 8192);
        assert_eq!(ollama_model_max(), Some(32_768));
        set_ctx_cap(LOCAL_CTX_CAP);
        set_ollama_model_max(0);
    }

    #[test]
    fn apply_ollama_num_ctx_skips_when_not_ollama() {
        set_ctx_cap(LOCAL_CTX_CAP);
        let cap = apply_ollama_num_ctx(
            None,
            None,
            None,
            |_| Ok(r#"{"ok":true}"#.into()),
            |_, _| panic!("no show"),
        );
        assert_eq!(cap, None);
        assert_eq!(ctx_cap(), LOCAL_CTX_CAP);
    }

    #[test]
    fn request_num_ctx_ten_k_prompt_rounds_to_at_least_12288() {
        use nyx_core::ollama_show::request_num_ctx;
        let n = request_num_ctx(10_000, 2_000, 4_096, 131_072, None);
        assert!(n >= 12_288, "got {n}");
        assert_eq!(n, 12_288);
    }

    #[test]
    fn request_num_ctx_clamps_to_model_max_8192() {
        use nyx_core::ollama_show::request_num_ctx;
        assert_eq!(request_num_ctx(10_000, 2_000, 4_096, 8_192, None), 8_192);
    }

    #[test]
    fn ollama_base_body_gets_options_num_ctx() {
        set_ctx_cap(4_096);
        set_ollama_model_max(131_072);
        let mut body = serde_json::json!({"model": "gemma4:e4b", "messages": []});
        let n = apply_ollama_request_num_ctx("http://127.0.0.1:11434", &mut body, 10_000, 2_000);
        assert_eq!(n, Some(12_288));
        assert_eq!(body["options"]["num_ctx"], 12_288);
        set_ctx_cap(LOCAL_CTX_CAP);
        set_ollama_model_max(0);
    }

    #[test]
    fn llama_server_base_body_stays_without_num_ctx() {
        set_ctx_cap(4_096);
        set_ollama_model_max(131_072);
        let mut body = serde_json::json!({"model": "local", "messages": []});
        let n = apply_ollama_request_num_ctx("http://127.0.0.1:8080", &mut body, 10_000, 2_000);
        assert_eq!(n, None);
        assert!(body.get("options").is_none());
        set_ctx_cap(LOCAL_CTX_CAP);
        set_ollama_model_max(0);
    }

    #[test]
    fn hosted_route_body_sends_no_num_ctx() {
        use crate::client::{ContentPart, InputItem, ResponsesRequest};
        use crate::route::providers::{request_body, ProviderKind};
        let req = ResponsesRequest {
            model: "grok-4".into(),
            effort: None,
            input: vec![InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hello".into())],
            }],
            conversation_id: "c".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let body = request_body(ProviderKind::OpenAiCompatible, "grok-4", None, &req, None);
        assert!(
            body.get("options").and_then(|o| o.get("num_ctx")).is_none(),
            "hosted body must not carry options.num_ctx: {body}"
        );
    }
}

/// What [`scan_pii`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PiiScan {
    /// The text with secrets, emails and phone numbers masked.
    pub redacted: String,
    /// Masks the regex pass made.
    pub regex_hits: u32,
    /// The local model's word on the masked text, when it ran.
    pub model_flag: Option<bool>,
}

fn pii_patterns() -> &'static [Regex] {
    static P: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        [
            r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}",
            r"\+?\d[\d\s().-]{7,}\d",
        ]
        .iter()
        .filter_map(|p| Regex::new(p).ok())
        .collect()
    })
}

/// PII: the regex pass first (secrets, emails, phone numbers), then the local
/// model on what is left, only when a runtime is there.
pub fn scan_pii(text: &str, rt: Option<&dyn LocalRuntime>) -> PiiScan {
    let mut out = nyx_core::redact::redact_secrets(text);
    let mut hits = u32::from(out != text);
    for re in pii_patterns() {
        let n = re.find_iter(&out).count() as u32;
        if n > 0 {
            hits += n;
            out = re.replace_all(&out, "[redacted]").into_owned();
        }
    }
    let model_flag = rt
        .and_then(|rt| rt.classify(&out, &["pii", "clean"]).ok())
        .and_then(|v| v.get("label").and_then(Value::as_str).map(|l| l == "pii"));
    PiiScan {
        redacted: out,
        regex_hits: hits,
        model_flag,
    }
}

#[cfg(test)]
mod residency_serve_tests {
    use super::*;
    use crate::route::local_swap::{self, Plan, StandIn};
    use crate::route::sticky::{
        self, clear_all_residency, evaluate_residency, residency_lock_override, ResidencyInput,
        ResidencyLane, SwapTrigger,
    };
    use nyx_core::local_skills::TaskKind;
    use nyx_core::local_setup;
    use std::path::PathBuf;

    static NO_MARKS: super::super::local_task::Marks = super::super::local_task::Marks::new();

    fn file(id: &str) -> PathBuf {
        PathBuf::from("/models").join(
            local_setup::model_by_id(id)
                .expect("catalog model")
                .file,
        )
    }

    #[test]
    fn f1_last_decision_override_reaches_guard_and_plan() {
        // Production must arm from last_decision (real swap_trigger). A
        // synthetic keep_loaded:true / swap_trigger:None from residency()
        // alone must not pass this test.
        clear_all_residency();
        let id = "f1-last-decision-override";
        let _ = evaluate_residency(ResidencyInput {
            conversation_id: id,
            now_ms: 1_000,
            resident_model: Some("gemma-4-e2b-it-abliterated-q4_k"),
            proposed_model: Some("gemma-4-e2b-it-abliterated-q4_k"),
            lane: ResidencyLane::Casual,
            structural: false,
            keyword_only_shift: false,
            real_failure: false,
            context_overflow: false,
            hardware_contention: false,
            user_pick: false,
            loaded_fits_casual: true,
            vision_required: false,
            complex_task: false,
            coding_intent: false,
        });
        let overflow = evaluate_residency(ResidencyInput {
            conversation_id: id,
            now_ms: 2_000,
            resident_model: Some("gemma-4-e2b-it-abliterated-q4_k"),
            proposed_model: Some("qwen2.5-coder-7b-instruct-q4_k_m"),
            lane: ResidencyLane::Casual,
            structural: false,
            keyword_only_shift: false,
            real_failure: false,
            context_overflow: true,
            hardware_contention: false,
            user_pick: false,
            loaded_fits_casual: true,
            vision_required: false,
            complex_task: false,
            coding_intent: false,
        });
        assert_eq!(overflow.swap_trigger, Some(SwapTrigger::ContextOverflow));
        assert!(!overflow.keep_loaded);

        let _g = arm_residency_for_serve("chat:default", id);
        assert_eq!(
            residency_lock_override(),
            Some(SwapTrigger::ContextOverflow),
            "F1: serve arming must surface ContextOverflow from last_decision"
        );
        assert!(sticky::residency_locked());

        // Plan with structural coding: override must allow BestFor(Code).
        let light = file("gemma-4-e2b-it-abliterated-q4_k");
        let coder = file("qwen2.5-coder-7b-instruct-q4_k_m");
        let home = file("gemma-4-26b-a4b-it-abliterated-q4_k");
        let disk: Vec<_> = [
            "gemma-4-26b-a4b-it-abliterated-q4_k",
            "gemma-4-e2b-it-abliterated-q4_k",
            "qwen2.5-coder-7b-instruct-q4_k_m",
        ]
        .iter()
        .map(|id| {
            (
                local_setup::model_by_id(id).expect("catalog"),
                file(id),
            )
        })
        .collect();
        let start = crate::route::light_start::Start {
            class: crate::route::light_start::TaskClass::Coding,
            tier: crate::route::light_start::Tier::Standard,
            pressure: crate::route::light_start::Pressure::Normal,
            escalated: false,
            weak: false,
            ambiguous: false,
            triaged: false,
            grace_secs: 120,
            turn: 2,
            structural_coding: true,
        };
        let n = local_swap::Now {
            home: &home,
            loaded: Some((&light, Some(StandIn::StartLight))),
            on_disk: &disk,
            loaded_paired: false,
            refused: &[],
            low_battery: false,
            kept_loaded: false,
            forced: false,
            in_flight: 0,
            background_in_flight: 0,
            secs_since_swap: u64::MAX,
            need: crate::route::local_scale::Need::Normal,
            scale: crate::route::local_scale::Scale {
                room: Some(crate::route::local_scale::Room {
                    free_vram_mb: Some(80_000),
                    free_ram_mb: 120_000,
                    cpu_busy_pct: Some(10),
                    on_battery: false,
                    unified: false,
                }),
                ..crate::route::local_scale::Scale::default()
            },
            task: Some(TaskKind::Code),
            dynamic: true,
            marks: &NO_MARKS,
            chat: None,
            explicit_pick: false,
            start: Some(start),
            secs_since_use: u64::MAX,
            load_ms_per_gb: None,
            tier_model: None,
            engine_build: Some(13_695),
            residency_lock: true,
        };
        match local_swap::plan(n) {
            Plan::Load { model, stand_in } | Plan::Later { model, stand_in } => {
                assert_eq!(model, coder);
                assert_eq!(stand_in, Some(StandIn::BestFor(TaskKind::Code)));
            }
            other => panic!("F1: ContextOverflow override must leave Keep, got {other:?}"),
        }
        clear_all_residency();
    }
}

#[cfg(test)]
mod w3_tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn cancelled_turn_maps_to_client_error_cancelled() {
        struct CancelRt(CancelToken);
        impl LocalRuntime for CancelRt {
            fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
                Ok(serde_json::json!({"label": labels[0], "score": 0.9}))
            }
            fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
                Ok(serde_json::json!({"summary": "ok"}))
            }
            fn difficulty(&self, _: &str) -> Result<Value, String> {
                Ok(serde_json::json!({"d": 0.2}))
            }
            fn chat_tools(
                &self,
                _req: &crate::client::ResponsesRequest,
                _cancel: &CancelToken,
            ) -> Result<TurnOutput, String> {
                self.0.cancel();
                Err("cancelled".into())
            }
        }

        let cancel = CancelToken::new();
        let _on = ForceOn::with(Some(Arc::new(CancelRt(cancel.clone()))));
        let req = crate::client::ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: vec![crate::client::InputItem::Message {
                role: "user".into(),
                content: vec![crate::client::ContentPart::InputText("hello".into())],
            }],
            conversation_id: String::new(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let err = serve_request("chat:default", &req, &cancel).unwrap_err();
        assert!(matches!(err, ClientError::Cancelled), "{err:?}");
    }

    #[test]
    fn needs_loading_note_reflects_test_runtime_warm_state() {
        struct WarmRt(bool);
        impl LocalRuntime for WarmRt {
            fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
                Ok(serde_json::json!({"label": labels[0], "score": 0.9}))
            }
            fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
                Ok(serde_json::json!({"summary": "ok"}))
            }
            fn difficulty(&self, _: &str) -> Result<Value, String> {
                Ok(serde_json::json!({"d": 0.2}))
            }
            fn warmed(&self) -> bool {
                self.0
            }
        }
        let _cold = ForceOn::with(Some(Arc::new(WarmRt(false))));
        assert!(needs_loading_note());
        assert!(needs_loading_note_for(Some("local:small")));
        drop(_cold);
        let _warm = ForceOn::with(Some(Arc::new(WarmRt(true))));
        assert!(!needs_loading_note());
        assert!(!needs_loading_note_for(Some("local:small")));
    }

    #[test]
    fn no_runtime_msg_names_real_cause_when_files_are_on_disk() {
        let dir = crate::harness::test_dir("no-runtime-banner-on-disk");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("models")).unwrap();
        std::fs::write(
            dir.join("bin").join(if cfg!(windows) {
                "llama-server.exe"
            } else {
                "llama-server"
            }),
            b"stub",
        )
        .unwrap();
        std::fs::write(dir.join("models").join("flash-next.gguf"), b"GGUF").unwrap();
        super::super::local_sidecar::clear_paths_cache();

        let _pin = crate::perm::ConfigGuard::set(&dir);
        let _on = ForceOn::with(None);
        super::super::local_gov::reset_for_test();

        set_bootstrap_error(Some("CUDA out of memory".into()));
        let msg = no_runtime_msg();
        assert!(msg.starts_with(START_FAILED_HEAD), "{msg}");
        assert_ne!(msg, NO_RUNTIME_MSG);
        assert!(msg.contains("CUDA out of memory"), "{msg}");
        clear_start_error();

        super::super::local_gov::apply(
            nyx_core::local_governor::Level::Unload,
            "a game is in front",
        );
        let paused = no_runtime_msg();
        assert!(paused.starts_with(START_FAILED_HEAD), "{paused}");
        assert_ne!(paused, NO_RUNTIME_MSG);
        assert!(paused.contains("a game is in front"), "{paused}");
        super::super::local_gov::reset_for_test();

        super::super::local_sidecar::clear_paths_cache();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_ai_on_keeps_the_installed_default_warm() {
        struct WarmDummy;
        impl LocalRuntime for WarmDummy {
            fn classify(&self, _: &str, labels: &[&str]) -> Result<Value, String> {
                Ok(serde_json::json!({"label": labels[0], "score": 0.9}))
            }
            fn summarize(&self, _: &str, _: u32) -> Result<Value, String> {
                Ok(serde_json::json!({"summary": "ok"}))
            }
            fn difficulty(&self, _: &str) -> Result<Value, String> {
                Ok(serde_json::json!({"d": 0.2}))
            }
        }
        let before = warm_wanted();
        {
            let _on = ForceOn::with(Some(Arc::new(WarmDummy)));
            assert!(warm_wanted(), "Local AI on with a runtime stays warm");
        }
        assert_eq!(warm_wanted(), before);
    }

    #[test]
    fn a_busy_local_server_is_no_failure_of_the_model() {
        use crate::route::live::{observation, RouteCall, RouteDone};
        let call = RouteCall {
            provider: PROVIDER_LOCAL,
            class: "chat:default",
            model: "local:small",
            ..RouteCall::default()
        };
        let seen = |error: &str| {
            let done = RouteDone::of(
                &Err(ClientError::Protocol(error.into())),
                std::time::Duration::from_millis(2),
            );
            observation(&call, &done, 1_000).map(|o| o.status)
        };
        assert_eq!(seen(OTHER_REPLY_MSG), None);
        assert_eq!(
            seen("model stopped responding"),
            Some(nyx_core::model_registry::CallStatus::Error)
        );
    }
}
