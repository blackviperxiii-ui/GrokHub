//! Router live routing: every model call site asks [`decide`] before it
//! sends, sends the model and effort the router picked (for a class the table
//! lists), then calls [`route_log`], which writes the `route` record on a
//! `model-calls` span and the call's status for passive health
//! (`models/health.jsonl`).
//!
//! R2a: one model per episode. The model is picked at an episode boundary (a
//! new user message), on a second VerifyGate reject at the ceiling (E2), or
//! when the episode's model goes unhealthy; otherwise every step of the
//! episode keeps it, so the prompt cache stays warm. No setting pins,
//! forces or steers the cloud model or the effort. Only the chat's own words
//! do ([`super::task_steer`]: "use Opus for the refactor"), and even then the
//! router picks among the models that carry the name. On device, a chat's
//! tier (its words this turn, else its standing ask, see
//! [`super::local_pin`]) steers which model on disk loads, and the swap
//! planner still decides it. With no healthy, included model the call pauses
//! instead of sending.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use nyx_core::model_registry::discover::split_provider_model;
use nyx_core::model_registry::free_budget::FreeStop;
use nyx_core::model_registry::profile::{read_profiles, ModelProfile};
use nyx_core::model_registry::store::{
    append_observation, load_registry, profiles_dir, registry_path,
};
use nyx_core::model_registry::{classify_status, health, CallStatus, Observation, Registry};

use super::cabin::{MODEL_TOOL, MODEL_TRACE};
use nyx_core::model_registry::EFFORT_LADDER;
use nyx_core::outcome::is_correction;

use super::difficulty::{estimate, DifficultyInput};
use super::guard::{holdout_eligible, in_holdout, load_overrides, HOLDOUT_EFFORT};
use super::ladder::{self, rung, take_tool_errors, turn_hash, user_facing, Band, Obs, Pick};
use super::learn;
use super::local::LocalGate;
use super::log::{Chosen, RouteOutcome, RouteRecord, RouteSignals, RouteTokens};
use super::policy::ClassRow;
use super::policy::{class_row, MODEL_LIVE, POLICY_LIVE};
use super::signals::{SpanVerifySource, VerifySignal, VerifySource};
use super::spend::{self, Latency, Spend};
use super::table::{load_table, table_path, RoutingTable};
use super::tune::{self, StepRisk};
use super::{Route, RouteInput, Router};
use crate::client::{
    ClientError, CompactOutput, CompactRequest, ContentPart, InputItem, ModelClient,
    ResponsesRequest, StreamEvent, TurnOutput, Usage,
};
use crate::harness::{append_span, current_origin, AccessMode, ModelUsage, Origin, Span};
use crate::timing::{self, Breakdown};
use crate::CancelToken;
use nyx_core::model_registry::cost_class::CostClass;
use nyx_core::outcome::topic_signature;

/// xAI cost ticks per USD (1 tick = 1e-10 USD).
pub const TICKS_PER_USD: f64 = 1e10;

/// One call, as the call site knows it. `text` feeds difficulty only and is never stored.
#[derive(Debug, Clone, Copy, Default)]
pub struct RouteCall<'a> {
    pub provider: &'a str,
    pub class: &'a str,
    pub model: &'a str,
    pub effort: Option<&'a str>,
    pub episode: &'a str,
    pub step: u32,
    /// Stable process-local user-turn epoch from the native run loop.
    /// Legacy and synthetic callers without an epoch use the text hash.
    pub turn_id: Option<u64>,
    /// The chat's span session, for VerifyGate lookups.
    pub session: &'a str,
    pub ctx_tokens: u64,
    pub text: &'a str,
    pub failures: u32,
    pub planned_tools: u32,
    pub plan_mode: bool,
    pub needs_image: bool,
    /// Pictures in the newest ask. 0 with `needs_image` counts as one.
    pub images: u32,
    /// Prompt tokens the device drops first when the chat is too long for it
    /// ([`super::local_fit::guidance_tokens`]).
    pub guidance_tokens: u64,
    /// The request itself, where the call site has one: casual chat is judged
    /// by what is left of it once it is trimmed for the device.
    pub request: Option<&'a ResponsesRequest>,
    /// The step offers tools.
    pub needs_tools: bool,
    /// Who started the call. `None` reads this thread's `OriginScope`.
    pub origin: Option<Origin>,
    /// A time-boxed task's deadline (ms), for the Fast policy.
    pub deadline_ms: Option<u64>,
    /// R3a DE2: the task's Spike-7 signature (`skill:<name>`). Empty reads the topic of `text`.
    pub signature: &'a str,
    /// R3a: the step's data is marked sensitive (the local privacy route; off by default).
    pub sensitive: bool,
    /// The request holds something private ([`super::private_text`]), so no
    /// free model that may train on it is picked for it.
    pub private_text: bool,
    /// R3a: you granted sending sensitive data to the cloud.
    pub cloud_grant: bool,
    /// The step offers a send, delete, credential or other hard-class tool.
    pub hard_tool: bool,
    /// Failover PR 6: the whole call is explicit (18+) — the router
    /// keeps it on the device. Set by the call sites from the same
    /// scrubbed input the send-time guard reads.
    pub adult: bool,
    /// R3b: the call site can send to a provider you added (native calls only).
    pub providers: bool,
    /// The episode just re-planned: one model and one rung up for this call only.
    pub step_up: bool,
    /// Project chat "Local models only and nonstop coding" is enabled for this project.
    pub code_local_only: bool,
}

impl RouteCall<'_> {
    /// Marked private, or its text shows it is.
    fn private(&self) -> bool {
        self.sensitive || self.private_text
    }
}

/// How the call went. Counts and ids only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteDone {
    pub ok: bool,
    /// HTTP status (200 on success, 0 when there was none) and the error text for classifying it.
    pub http: u16,
    pub error: String,
    pub usage: Usage,
    pub latency_ms: u64,
    pub served_model: Option<String>,
    /// Last `/v1/responses` reply sent `x-watermark: true`.
    pub watermarked: bool,
    /// `response.service_tier` from the last completed stream, when present.
    pub service_tier: Option<String>,
    /// The call was cancelled, or its result is not ours to see (Grok Build
    /// runs the turn): no outcome and nothing about the model is learned.
    pub cancelled: bool,
    /// The call went through a batch queue ([`ModelClient::batches`]): its
    /// wall time is queueing, so neither tuning nor health learns from it.
    pub batched: bool,
    /// Hosted search the reply ran, and how many pages it cited.
    pub hosted: crate::client::HostedUsage,
    pub sources: u32,
}

fn http_of(err: &ClientError) -> u16 {
    match err {
        ClientError::KeyOffer { status, .. }
        | ClientError::Auth { status, .. }
        | ClientError::PaymentRequired { status, .. }
        | ClientError::Server { status, .. } => *status,
        ClientError::RateLimited { .. } => 429,
        ClientError::Protocol(msg) => msg
            .strip_prefix("HTTP ")
            .and_then(|r| r.split(':').next())
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0),
        _ => 0,
    }
}

impl RouteDone {
    /// A call whose result the cabin never sees (a Grok Build turn).
    pub fn unseen() -> Self {
        Self {
            cancelled: true,
            ..Self::default()
        }
    }

    pub fn of(out: &Result<TurnOutput, ClientError>, elapsed: Duration) -> Self {
        let latency_ms = elapsed.as_millis() as u64;
        let served_model = crate::sse::take_served_model();
        let service_tier = crate::sse::take_service_tier();
        let watermarked = crate::client::take_watermarked();
        match out {
            Ok(turn) => Self {
                ok: true,
                http: 200,
                usage: turn.usage.clone(),
                latency_ms,
                served_model,
                service_tier,
                watermarked,
                hosted: turn.hosted,
                sources: u32::try_from(turn.sources.len()).unwrap_or(u32::MAX),
                ..Self::default()
            },
            Err(e) => Self {
                http: http_of(e),
                error: e.to_string(),
                latency_ms,
                cancelled: matches!(e, ClientError::Cancelled),
                ..Self::default()
            },
        }
    }

    /// A cabin call that reported its usage (or failed with `error`).
    pub fn cabin(
        ok: bool,
        usage: Option<&ModelUsage>,
        error: &str,
        elapsed: Duration,
        served_model: Option<String>,
    ) -> Self {
        let u = usage.copied().unwrap_or_default();
        let http = if ok {
            200
        } else {
            error
                .split_whitespace()
                .find_map(|w| {
                    w.trim_matches(|c: char| !c.is_ascii_digit())
                        .parse::<u16>()
                        .ok()
                        .filter(|n| (400..600).contains(n))
                })
                .unwrap_or(0)
        };
        Self {
            ok,
            http,
            error: error.to_string(),
            usage: Usage {
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                reasoning_tokens: u.reasoning_tokens,
                cost_in_usd_ticks: u.cost_in_usd_ticks,
                cached_tokens: u.cached_tokens,
            },
            latency_ms: elapsed.as_millis() as u64,
            served_model,
            ..Self::default()
        }
    }
}

type Stamp = (PathBuf, Option<SystemTime>);

struct Cache {
    reg: Option<(Stamp, Arc<Registry>)>,
    profiles: Option<(Stamp, Arc<BTreeMap<String, ModelProfile>>)>,
    table: Option<(Stamp, Arc<RoutingTable>)>,
    prev: BTreeMap<String, Chosen>,
    /// The model each episode (and class) runs on, with the turn it was picked for.
    episodes: BTreeMap<String, (u64, String)>,
    /// Routed calls so far in each episode's current turn (a latency-bound chain).
    steps: BTreeMap<String, (u64, u32)>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    reg: None,
    profiles: None,
    table: None,
    prev: BTreeMap::new(),
    episodes: BTreeMap::new(),
    steps: BTreeMap::new(),
});

/// Episodes remembered at once; a long-running cabin stays small.
const EPISODES_CAP: usize = 256;

/// The text a call that paused returns: no healthy, included model could take
/// it. The cabin waits and resumes it on its own ([`super::wait`]).
pub static NO_ROUTE_MSG: std::sync::LazyLock<&'static str> = std::sync::LazyLock::new(|| {
    nyx_core::brand::filled("No model in your plan is answering right now. {product} keeps checking and picks this back up on its own once one answers; Home shows the wait.")
});

/// A pause the cabin hasn't shown yet: (class, model, what failed).
static NO_ROUTE: Mutex<Option<(String, String, String)>> = Mutex::new(None);

/// Take the newest pause, for the cabin's needs-attention line and card.
pub fn take_no_route() -> Option<(String, String, String)> {
    NO_ROUTE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Count this call in its episode's turn; returns the steps so far.
fn note_step(key: &str, turn: u64) -> u32 {
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.steps.len() >= EPISODES_CAP && !c.steps.contains_key(key) {
        c.steps.clear();
    }
    let slot = c.steps.entry(key.to_string()).or_insert((turn, 0));
    if slot.0 != turn {
        *slot = (turn, 0);
    }
    slot.1 += 1;
    slot.1
}

/// Read the current step count for `turn` without incrementing it (used on failover retries).
fn peek_step(key: &str, turn: u64) -> u32 {
    let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.steps
        .get(key)
        .filter(|(t, _)| *t == turn)
        .map_or(1, |(_, n)| (*n).max(1))
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Deterministic work counters captured during a single `live::decide` call in tests.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct DecideWorkCounters {
    pub(super) snapshot_reloads: usize,
    pub(super) table_reloads: usize,
    pub(super) config_reads: usize,
    pub(super) choose_calls: usize,
    pub(super) stage_evals: usize,
}

#[cfg(test)]
thread_local! {
    static WORK_COUNTERS: std::cell::Cell<Option<DecideWorkCounters>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn count_work(f: impl FnOnce(&mut DecideWorkCounters)) {
    WORK_COUNTERS.with(|slot| {
        if let Some(mut c) = slot.get() {
            f(&mut c);
            slot.set(Some(c));
        }
    });
}

#[cfg(test)]
struct WorkCounterGuard(Option<DecideWorkCounters>);

#[cfg(test)]
impl Drop for WorkCounterGuard {
    fn drop(&mut self) {
        WORK_COUNTERS.with(|slot| slot.set(self.0));
    }
}

#[cfg(test)]
pub(super) fn decide_counted(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
) -> (Decision, DecideWorkCounters) {
    let prev = WORK_COUNTERS.with(|slot| slot.replace(Some(DecideWorkCounters::default())));
    let _guard = WorkCounterGuard(prev);
    let decision = decide(config_dir, call, now_ms);
    let counts = WORK_COUNTERS.with(|slot| slot.get()).unwrap_or_default();
    (decision, counts)
}

/// The saved registry and profiles, re-read only when their files change.
pub fn snapshot(config_dir: &Path) -> (Arc<Registry>, Arc<BTreeMap<String, ModelProfile>>) {
    let reg_stamp = (config_dir.to_path_buf(), mtime(&registry_path(config_dir)));
    let prof_stamp = (config_dir.to_path_buf(), mtime(&profiles_dir(config_dir)));
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let reg = match &c.reg {
        Some((s, r)) if *s == reg_stamp => r.clone(),
        _ => {
            #[cfg(test)]
            count_work(|w| w.snapshot_reloads += 1);
            let r = Arc::new(load_registry(config_dir));
            c.reg = Some((reg_stamp, r.clone()));
            r
        }
    };
    let profiles = match &c.profiles {
        Some((s, p)) if *s == prof_stamp => p.clone(),
        _ => {
            #[cfg(test)]
            count_work(|w| w.snapshot_reloads += 1);
            let p = Arc::new(read_profiles(config_dir));
            c.profiles = Some((prof_stamp, p.clone()));
            p
        }
    };
    (reg, profiles)
}

/// The registry the router picks from: a model cooling after a server failure
/// reads as busy (degraded), so failover takes the next one. Internal request
/// counters never mark a model busy. See [`free_only`] too.
pub(super) fn paced(config_dir: &Path, reg: Arc<Registry>, now_ms: u64) -> Arc<Registry> {
    paced_with(config_dir, reg, now_ms, super::free_roster::on(config_dir))
}

fn paced_with(
    config_dir: &Path,
    reg: Arc<Registry>,
    now_ms: u64,
    free_roster_on: bool,
) -> Arc<Registry> {
    let reg = if free_roster_on {
        free_only_view(reg)
    } else {
        reg
    };
    let busy: Vec<String> = reg
        .models
        .iter()
        .filter(|(_, r)| r.state == nyx_core::model_registry::ModelState::Live)
        .filter(|&(id, _)| cooling(config_dir, id, now_ms))
        .map(|(id, _)| id.clone())
        .collect();
    let grok_skipped = reg.entitlement.credential == nyx_core::model_registry::Credential::Plan
        && super::grok_skip::active(config_dir, now_ms).is_some();
    if busy.is_empty() && !grok_skipped {
        return reg;
    }
    let mut view = (*reg).clone();
    if grok_skipped {
        let other_route = super::local::available()
            || !super::providers::usable(config_dir, super::providers::CALL_DATA).is_empty();
        super::grok_skip::demote(&mut view, true, other_route);
    }
    for id in busy {
        if let Some(r) = view.models.get_mut(&id) {
            health::mark_busy(r);
            r.reason = "It was too busy to answer a moment ago.".into();
        }
    }
    Arc::new(view)
}

/// The registry with nothing but free OpenRouter models and this computer's
/// own while only free models may answer, so no pick, step-up or last resort
/// can reach a paid one.
fn free_only(config_dir: &Path, reg: Arc<Registry>) -> Arc<Registry> {
    if !super::free_roster::on(config_dir) {
        return reg;
    }
    free_only_view(reg)
}

fn free_only_view(reg: Arc<Registry>) -> Arc<Registry> {
    let mut view = (*reg).clone();
    view.models.retain(|id, r| {
        r.route() == nyx_core::model_registry::Route::Local
            || super::free_roster::free_wire(id).is_some()
    });
    Arc::new(view)
}

/// Models that just failed with an outage (at capacity, overloaded, down),
/// per config dir, until when (ms). They read as busy so the next pick, the
/// resumed step included, goes to another model instead of the same wall.
static COOLING: Mutex<BTreeMap<PathBuf, BTreeMap<String, u64>>> = Mutex::new(BTreeMap::new());

/// How long a model that failed with an outage is routed around.
pub(crate) const OUTAGE_COOL_MS: u64 = 60_000;

/// Maximum `Retry-After` (seconds) on HTTP 429 that we wait out in-place once
/// before cooling the chosen model down and failing over to another model.
pub const SHORT_RETRY_AFTER_SECS: u64 = 5;

/// Returns the wait duration when a 429 rate-limit error carries a short
/// `Retry-After` (`1..=SHORT_RETRY_AFTER_SECS`), so callers can retry the
/// chosen model once instead of cooling it down for 5 minutes and failing over.
pub fn short_retry_after_wait(err: &ClientError) -> Option<Duration> {
    match err {
        ClientError::RateLimited {
            retry_after_secs: Some(secs),
            ..
        } if (1..=SHORT_RETRY_AFTER_SECS).contains(secs) => Some(Duration::from_secs(*secs)),
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    static SHORT_RETRY_WAITS: std::cell::RefCell<Option<Vec<Duration>>> = const { std::cell::RefCell::new(None) };
}

/// Sleep `wait` in 20ms slices while watching `cancel`. Returns `true` if the
/// full wait elapsed without cancellation. In tests with [`ShortRetryWaitGuard`],
/// records the wait duration immediately without wall-clock sleeping.
pub(crate) fn wait_short_retry(wait: Duration, cancel: &CancelToken) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    #[cfg(test)]
    {
        let recorded = SHORT_RETRY_WAITS.with(|slot| {
            if let Some(log) = slot.borrow_mut().as_mut() {
                log.push(wait);
                true
            } else {
                false
            }
        });
        if recorded {
            return !cancel.is_cancelled();
        }
    }
    let deadline = std::time::Instant::now() + wait;
    while std::time::Instant::now() < deadline {
        if cancel.is_cancelled() {
            return false;
        }
        let rem = deadline.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(20)));
    }
    !cancel.is_cancelled()
}

/// How long a provider model that hit its rate limit (429) is routed around,
/// unless the provider asked for longer. A minute was too short: a long step
/// outlasted it and the next step hit the same wall.
pub(crate) const LIMIT_COOL_MS: u64 = 5 * 60_000;
/// How long a provider that ran out of credit, or refused its key, is routed
/// around: the rest of the session. Neither clears by itself, so trying it
/// again each step only costs a failed call and another switch line.
pub(crate) const OUT_FOR_SESSION_MS: u64 = 12 * 60 * 60_000;

/// `model` just failed with an outage at `now_ms`.
#[cfg(test)]
pub(crate) fn cool_down(config_dir: &Path, model: &str, now_ms: u64) {
    cool_until(config_dir, model, now_ms.saturating_add(OUTAGE_COOL_MS));
}

/// A provider model you added just failed with `err` at `now_ms`: route around
/// it for as long as that kind of failure lasts. Out of credit takes the
/// provider's other paid models out with it (one account pays for them all);
/// its free models (`:free`) still answer.
pub(crate) fn cool_down_for(config_dir: &Path, model: &str, err: &ClientError, now_ms: u64) {
    // The shared budget holds a pause of all of OpenRouter's free models.
    if matches!(err, ClientError::FreePool(_)) {
        return;
    }
    let rule = super::handoff::stop_rule(err);
    let ms = match rule {
        // Only this model's provider was busy, and it said for how long.
        _ if matches!(err, ClientError::FreeModelBusy { .. }) => match err {
            ClientError::FreeModelBusy { rest_ms } => *rest_ms,
            _ => 0,
        },
        "handoff:credit" | "handoff:auth" | "handoff:free_cap" => OUT_FOR_SESSION_MS,
        "handoff:limit" => err
            .retry_after_secs()
            .map_or(0, |s| s.saturating_mul(1000))
            .max(LIMIT_COOL_MS),
        _ if no_endpoint(err) => LIMIT_COOL_MS,
        _ => OUTAGE_COOL_MS,
    };
    let until = now_ms.saturating_add(ms);
    cool_until(config_dir, model, until);
    // Privacy settings belong to the OpenRouter account: one refused free
    // model that trains on prompts (or may) means the others that do will be
    // refused too. It says nothing about the ones that don't.
    if policy_refused(err) && super::providers::is_free_model(model) {
        let until = now_ms.saturating_add(OUT_FOR_SESSION_MS);
        cool_until(config_dir, model, until);
        if may_train(model) {
            cool_until(config_dir, FREE_TRAINING_POOL, until);
        }
    }
    if matches!(rule, "handoff:credit" | "handoff:auth") {
        if let Some(account) = account_key(model) {
            cool_until(config_dir, &account, until);
        } else if !super::local::is_local(model) {
            cool_until(config_dir, "xai/*", until);
        }
    }
    if rule == "handoff:credit" {
        let provider_key = if let Some((p, _)) = model.split_once('/') {
            p.to_ascii_lowercase()
        } else if err
            .to_string()
            .to_ascii_lowercase()
            .contains("spending limit")
        {
            "xai:oauth".to_string()
        } else {
            "xai".to_string()
        };
        crate::credit_guard::record_credit_exhausted(&provider_key, now_ms);
    }
}

/// Clear xAI's route cooldown in `config_dir` once a quota check shows credit is available again.
pub(crate) fn clear_xai_cool(config_dir: &Path) {
    let mut cooling = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = cooling.get_mut(config_dir) {
        m.remove("xai/*");
        m.retain(|k, _| !k.starts_with("grok-"));
    }
}

/// Forget why free OpenRouter models were passed over: a fresh list, or a
/// changed privacy setting, says what they do now.
pub(crate) fn clear_free_cool(config_dir: &Path) {
    let mut cooling = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = cooling.get_mut(config_dir) {
        m.retain(|k, _| k != FREE_TRAINING_POOL && super::free_roster::free_wire(k).is_none());
    }
}

/// A single free model that trains on prompts, or doesn't say.
fn may_train(model: &str) -> bool {
    super::free_roster::free_wire(model).is_some_and(|wire| {
        wire != super::providers::OPENROUTER_FREE_ROUTER
            && nyx_core::model_registry::free_roster::data_use(wire).0 != Some(false)
    })
}

/// The key that stands for every paid model on `model`'s provider account:
/// `openrouter/vendor/x` → `openrouter/*`. A bare id (an xAI model) has none.
fn account_key(model: &str) -> Option<String> {
    let (provider, rest) = model.split_once('/')?;
    (!provider.is_empty() && !rest.is_empty()).then(|| format!("{provider}/*"))
}

fn cool_until(config_dir: &Path, key: &str, until: u64) {
    let mut cooling = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    let slot = cooling
        .entry(config_dir.to_path_buf())
        .or_default()
        .entry(key.to_string())
        .or_insert(0);
    *slot = (*slot).max(until);
}

/// True while `model` is cooling after a failure, its own or (for a paid
/// model) its account's being out of credit.
pub(crate) fn cooling(config_dir: &Path, model: &str, now_ms: u64) -> bool {
    let cooling = COOLING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = cooling.get(config_dir) else {
        return false;
    };
    let hot = |key: &str| m.get(key).is_some_and(|until| now_ms < *until);
    hot(model)
        || (!model.ends_with(":free") && account_key(model).is_some_and(|account| hot(&account)))
        || (hot(FREE_TRAINING_POOL) && may_train(model))
        || (!model.contains('/') && !super::local::is_local(model) && hot("xai/*"))
}

/// App-side send rate counters are disabled; server responses govern limits.
pub(super) fn note_send(_config_dir: &Path, _model: &str, _now_ms: u64) {}

/// The saved routing table, re-read only when its file changes.
pub fn table_snapshot(config_dir: &Path) -> Arc<RoutingTable> {
    let stamp = (config_dir.to_path_buf(), mtime(&table_path(config_dir)));
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match &c.table {
        Some((s, t)) if *s == stamp => t.clone(),
        _ => {
            #[cfg(test)]
            count_work(|w| w.table_reloads += 1);
            let t = Arc::new(load_table(config_dir));
            c.table = Some((stamp, t.clone()));
            t
        }
    }
}

/// D12: from here (prompt tokens) a chat's pin also weighs switch cost more
/// heavily — a cheaper model takes over only when [`super::policy::pin_switch`]
/// says it pays. Session affinity itself no longer waits on this threshold:
/// router-wide stickiness keeps the model from turn one unless a warrant fires.
pub const SESSION_KEEP_TOKENS: u64 = 16_000;

/// A chat's pin: the model its last typed turn went to, that turn, how many
/// typed turns the chat has had, and the last ask kind (for task-class warrants).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionPin {
    model: String,
    turn: u64,
    /// Typed turns in this chat (never resets on a model switch).
    turns: u32,
    /// Consecutive turns on `model` (resets when the model changes).
    dwell: u32,
    everyday_model: Option<String>,
    light_route: Option<nyx_core::model_registry::Route>,
    /// Last ask kind id (`chat`, `code_small`, …) for task-class change detects.
    ask_kind: Option<String>,
}

static SESSION_MODELS: Mutex<Option<BTreeMap<String, SessionPin>>> = Mutex::new(None);

/// Forget session sticky pins (tests): warm-path / session_model must not mask
/// the residency → episode_model keep path.
#[cfg(test)]
pub(crate) fn clear_session_models_for_test() {
    *SESSION_MODELS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The model a chat's last typed turn went to, and the chat's turns so far.
pub(super) fn session_model(key: &str) -> Option<(String, u32)> {
    SESSION_MODELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(key).map(|p| (p.model.clone(), p.turns)))
}

/// Consecutive turns on the sticky model (dwell for score-only swaps).
pub(super) fn session_dwell(key: &str) -> u32 {
    SESSION_MODELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(key).map(|p| p.dwell))
        .unwrap_or(0)
}

/// The chat's last non-heavy everyday model and light provider route.
pub(super) fn session_everyday(
    key: &str,
) -> Option<(Option<String>, Option<nyx_core::model_registry::Route>)> {
    SESSION_MODELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| {
            m.get(key)
                .map(|p| (p.everyday_model.clone(), p.light_route))
        })
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn keep_session_model(key: &str, turn: u64, model: &str) {
    keep_session_model_kind(key, turn, model, None);
}

pub(super) fn keep_session_model_kind(key: &str, turn: u64, model: &str, ask_kind: Option<&str>) {
    let mut g = SESSION_MODELS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(BTreeMap::new);
    if m.len() >= EPISODES_CAP && !m.contains_key(key) {
        m.clear();
    }
    let pin = m.entry(key.to_string()).or_insert(SessionPin {
        model: String::new(),
        turn,
        turns: 1,
        dwell: 1,
        everyday_model: None,
        light_route: None,
        ask_kind: None,
    });
    if pin.turn != turn {
        pin.turn = turn;
        pin.turns = pin.turns.saturating_add(1);
        if pin.model == model {
            pin.dwell = pin.dwell.saturating_add(1);
        } else {
            pin.dwell = 1;
        }
    } else if pin.model != model {
        pin.dwell = 1;
    }
    pin.model = model.to_string();
    if let Some(k) = ask_kind {
        pin.ask_kind = Some(k.to_string());
    }
}

/// Prior ask kind id for this chat, when known.
pub(super) fn session_ask_kind(key: &str) -> Option<String> {
    SESSION_MODELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(key).and_then(|p| p.ask_kind.clone()))
}

pub(super) fn keep_session_everyday(
    key: &str,
    turn: u64,
    model: &str,
    route: Option<nyx_core::model_registry::Route>,
) {
    let mut g = SESSION_MODELS.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(BTreeMap::new);
    if m.len() >= EPISODES_CAP && !m.contains_key(key) {
        m.clear();
    }
    let pin = m.entry(key.to_string()).or_insert(SessionPin {
        model: model.to_string(),
        turn,
        turns: 1,
        dwell: 1,
        everyday_model: None,
        light_route: None,
        ask_kind: None,
    });
    pin.everyday_model = Some(model.to_string());
    pin.light_route = route;
}

/// Forget the cloud model this chat was on, so nothing it did there pulls its
/// next turn back. A model on this computer stays.
pub(super) fn clear_cloud_affinity(key: &str) {
    let here =
        |id: &str| super::local::is_local(id) || nyx_core::local_setup::model_by_id(id).is_some();
    if let Some(m) = SESSION_MODELS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
        && m.get(key).is_some_and(|p| {
            !here(&p.model) || p.everyday_model.as_deref().is_some_and(|e| !here(e))
        })
    {
        m.remove(key);
    }
    let prefix = format!("{key}\u{1f}");
    CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .episodes
        .retain(|k, (_, model)| !k.starts_with(&prefix) || here(model));
}

fn episode_model(key: &str, turn: u64) -> Option<String> {
    let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.episodes
        .get(key)
        .filter(|(t, _)| *t == turn)
        .map(|(_, m)| m.clone())
}

fn keep_episode_model(key: String, turn: u64, model: &str) {
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if c.episodes.len() >= EPISODES_CAP && !c.episodes.contains_key(&key) {
        c.episodes.clear();
    }
    c.episodes.insert(key, (turn, model.to_string()));
}

/// The request crosses the model's long-context threshold (xAI bills the
/// whole request at about twice the price there), so it should be compacted
/// first. Nothing tells yet whether a task needs its whole context, so this
/// always asks for the compact.
pub fn crosses_long_context(config_dir: &Path, model: &str, ctx_tokens: u64) -> bool {
    let (reg, profiles) = snapshot(config_dir);
    let threshold = profiles
        .get(model.trim())
        .and_then(|p| p.metadata.prices.long_context_threshold)
        .or_else(|| {
            reg.get(model)
                .and_then(|r| r.meta.prices.long_context_threshold)
        });
    threshold.is_some_and(|t| t > 0 && ctx_tokens >= t)
}

/// What the router decided for one call, before it is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub route: Route,
    /// Difficulty, rounded to hundredths.
    pub d: u32,
    /// The call is in the internal 10% control arm (fixed High).
    pub holdout: bool,
    /// A third VerifyGate reject: the 1a recovery ladder has the episode now.
    pub recover: bool,
    /// The class is in the table, so the router's effort is sent.
    pub live: bool,
    /// R3a: the self-tuning mark for the route record (`canary:<id>`, `shadow:<id>`).
    pub tune: Option<String>,
    /// How long each step of this decision took (µs), for the route record.
    pub timing: BTreeMap<String, u32>,
    /// Brain 2: the turn's goal, logged with the route.
    pub goal: Option<super::goal::RouteGoal>,
    /// Local-only evidence: alternative policy picks, never dispatched.
    pub comparison: Option<super::log::RouteComparison>,
    /// The lane the step is in, and why.
    pub placed: Option<super::cost_aware::Placed>,
    /// Casual chat on the chat surface that this computer's local model can take.
    pub casual: bool,
    /// What telemetry keeps about a user turn's call.
    pub capture: Option<Box<super::telemetry::Capture>>,
}

impl Decision {
    /// The model to send: the router's for a listed class, the call's own otherwise.
    pub fn send_model(&self, call_model: &str) -> String {
        if self.live && MODEL_LIVE {
            self.route.model.clone()
        } else {
            call_model.to_string()
        }
    }

    /// The router found no healthy, included model: pause instead of sending.
    pub fn paused(&self) -> bool {
        self.live && MODEL_LIVE && self.route.no_route
    }

    /// The router sent this step to the on-device model (R3a; never while the flag is off).
    pub fn on_device(&self) -> bool {
        self.live && !self.paused() && self.route.provider == super::local::PROVIDER_LOCAL
    }

    /// The step left the free lane for a model no new decision picked.
    pub(super) fn left_free(&mut self, reason: super::cost_aware::Reason, here: bool) {
        use super::cost_aware::Lane;
        self.route.rule_ids.retain(|r| !r.starts_with("cost:"));
        self.route.rule_ids.push(reason.code().into());
        if let Some(placed) = &mut self.placed {
            placed.lane = if here { Lane::Local } else { Lane::Frontier };
            placed.reason = Some(reason);
        }
    }

    /// The router sent this step to a provider you added (R3b): only with its key and your grant.
    pub fn on_provider(&self) -> bool {
        self.live && !self.paused() && self.route.cost_class == CostClass::NewProvider
    }

    /// What a paused call returns.
    /// Why this call can't be sent. A stopped free pool says so itself.
    pub(crate) fn pause_error(&self, config_dir: &Path, now_ms: u64) -> ClientError {
        if self.pause_msg() == *NO_ROUTE_MSG
            && let Some(stop) = super::free_gate::stopped(config_dir, now_ms)
        {
            return ClientError::FreePool(stop);
        }
        ClientError::Protocol(self.pause_text())
    }

    pub fn pause_msg(&self) -> &'static str {
        if self.route.rule_ids.iter().any(|r| r == "local:paused") {
            super::local::LOCAL_PAUSED_MSG
        } else if self.route.rule_ids.iter().any(|r| r == "offline:switch") {
            *nyx_core::offline::OFFLINE_MSG
        } else {
            *NO_ROUTE_MSG
        }
    }

    /// What a paused call returns, with the reason the device can't take an offline turn.
    pub fn pause_text(&self) -> String {
        let rule = |id: &str| self.route.rule_ids.iter().any(|r| r == id);
        if nyx_core::offline::enabled() && rule("offline:local_unavailable") {
            let why = super::local::unavailable_reason();
            return format!(
                "{}: {why}. {}",
                super::local::OFFLINE_NO_LOCAL_MSG,
                *nyx_core::offline::OFFLINE_MSG
            );
        }
        if rule("offline:local_unavailable") {
            return super::local::offline_pause_text(&super::local::unavailable_reason());
        }
        if rule("bench:all_benched") {
            return "All available models for this step are benched. Tell chat to use a model again or unbench one in Settings → AI models.".to_string();
        }
        if rule("voice:no_local") {
            return "Voice routing is set to Local only, and no on-device model is ready. Download one in Settings → Local AI or switch Voice routing to Auto.".to_string();
        }
        if rule("code:no_local") {
            return "Local models only is on for this project, and no on-device model is ready. Enable Local AI in Settings → Local AI or turn off Local models only in Code → Settings.".to_string();
        }
        if rule("code:local_only:no_coding") {
            return super::local::no_coding_local_fail_reason();
        }
        if rule("chat:code_holds_local") {
            return super::CHAT_CODE_HOLDS_LOCAL_MSG.to_string();
        }
        if rule(CASUAL_NEEDS_LOCAL) {
            return CASUAL_NEEDS_LOCAL_MSG.to_string();
        }
        if rule("auto:offline_gaming_hold") {
            return super::auto_route::OFFLINE_GAMING_MSG.to_string();
        }
        let free = |r: &String| super::free_roster::pause_text(r);
        if let Some(why) = self.route.rule_ids.iter().find_map(free) {
            return why.to_string();
        }
        // Order 0.104: heavy_under_bar (and legacy heavy_weak / heavy_stand_in)
        // no longer pause — the turn runs with a badge marker instead.
        self.pause_msg().to_string()
    }

    /// The effort to send: the router's for a listed class, the call's own
    /// otherwise, never below this thread's [`EffortFloor`].
    pub fn send_effort(&self, call_effort: Option<&str>) -> Option<String> {
        let effort = if self.live {
            self.route.effort.clone()
        } else {
            call_effort.map(str::to_string)
        };
        floored(effort)
    }

    fn d(&self) -> f64 {
        self.d as f64 / 100.0
    }
}

/// Why a turn has no route when that isn't for want of a model: a setting or
/// something running here holds it.
const HELD_RULES: [&str; 10] = [
    "local:paused",
    "offline:switch",
    "voice:no_local",
    "code:no_local",
    "code:local_only:no_coding",
    "auto:offline_gaming_hold",
    "bench:all_benched",
    "chat:code_holds_local",
    CASUAL_NEEDS_LOCAL,
    super::cost_aware::OFF_RULE,
];

/// Casual chat with no local model able to answer it.
pub(crate) const CASUAL_NEEDS_LOCAL: &str = "casual:needs_local";
pub(crate) const CASUAL_NEEDS_LOCAL_MSG: &str =
    "This conversation needs a local model. Enable or install one in Settings → Local AI.";

/// The first step of a user turn records whether it is casual; later steps
/// of the same turn keep that answer through tools and compaction.
fn casual_for_turn(call: &RouteCall<'_>, light_chat: bool) -> bool {
    let Some(turn) = call.turn_id else {
        return light_chat;
    };
    static KEPT: Mutex<Option<HashMap<(String, u64), bool>>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let map = kept.get_or_insert_with(HashMap::new);
    *map.entry((call.session.to_string(), turn))
        .or_insert(light_chat)
}

/// The id the ladder and the holdout key on: the episode, else the chat session.
fn episode_key<'a>(call: &RouteCall<'a>) -> &'a str {
    if call.episode.is_empty() {
        call.session
    } else {
        call.episode
    }
}

/// Native submissions get one ephemeral identity per run, not per request.
/// No prompt text, persisted identity, or wall-clock uniqueness is needed.
pub(crate) fn new_user_turn_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The chat a call belongs to: what the pill, a one-turn override and the
/// lane of the turn are kept under.
pub(super) fn chat_key<'a>(call: &RouteCall<'a>) -> &'a str {
    if call.session.trim().is_empty() {
        call.episode
    } else {
        call.session
    }
}

pub(super) fn call_turn(call: &RouteCall<'_>) -> u64 {
    call.turn_id.unwrap_or_else(|| turn_hash(call.text))
}

/// The sizing tracker's key for a call: its episode and turn, the same pair
/// the ladder's step count uses ([`super::sizing`]).
fn sizing_key(call: &RouteCall<'_>) -> String {
    format!("{}\u{1f}{}", episode_key(call), call_turn(call))
}

/// VerifyGate rejects so far in the episode, and whether its latest check passed.
fn verify_counts(config_dir: &Path, call: &RouteCall<'_>) -> (Option<u32>, bool) {
    if call.episode.is_empty() || call.session.is_empty() {
        return (None, false);
    }
    let checks = SpanVerifySource {
        config_dir: config_dir.to_path_buf(),
        session: call.session.to_string(),
    }
    .checks(call.episode);
    let rejects = checks
        .iter()
        .filter(|c| **c == VerifySignal::Reject)
        .count() as u32;
    (Some(rejects), checks.last() == Some(&VerifySignal::Ok))
}

/// Pick the provider, model and effort for one call and advance its episode's ladder.
/// The on-device difficulty estimator. It runs only offline: online it
/// would load the local model for every call, and the cloud is the route
/// anyway. It rides on a model already loaded and never starts or swaps
/// one: the turn's own load, which knows whether its newest message carries
/// a picture, decides what runs.
pub(super) fn offline_estimator() -> Option<Arc<dyn super::local::LocalRuntime>> {
    super::connectivity::state()
        .prefer_local()
        .then(super::local::warm_runtime)
        .flatten()
}

/// Light chat on the chat surface may take the warm device model only when
/// Code doesn't hold it and the loaded model is the user's own pick or a
/// light-start stand-in: a warm StartLight model counts as warm so casual
/// turns reuse it without a reload. Other stand-ins (18+, battery, gaming,
/// a best-for swap) go back on their own schedule. `loaded_stand_in` is
/// `None` when no sidecar is loaded.
fn chat_may_use_warm(
    light_chat: bool,
    code_holds_local: bool,
    loaded_stand_in: Option<Option<super::local_swap::StandIn>>,
) -> bool {
    light_chat
        && !code_holds_local
        && loaded_stand_in.is_none_or(|s| {
            s.is_none() || matches!(s, Some(super::local_swap::StandIn::StartLight))
        })
}

pub(crate) fn is_chat_surface(
    class: &str,
    session: &str,
    episode: &str,
    code_local_only: bool,
    voice_reply: Option<super::voice_route::ReplyPref>,
    voice_session_active: bool,
) -> bool {
    class_row(class).is_some_and(|r| r.class.starts_with("chat:"))
        && !code_local_only
        && !crate::code_guard::is_set(session)
        && (episode.is_empty() || !crate::code_guard::is_set(episode))
        && voice_reply.is_none()
        && !voice_session_active
}

/// The newest ask fits a window of `n_ctx` once the older chat is trimmed the
/// way the send path would. An ask about the whole chat has to fit untrimmed.
fn fits_trimmed(call: &RouteCall<'_>, n_ctx: u64) -> bool {
    let room = n_ctx.saturating_sub(super::local_fit::reply_reserve(n_ctx));
    match call.request {
        Some(req) if !super::ask::needs_whole_chat(call.text) => {
            super::local_fit::would_fit(req, n_ctx)
        }
        _ => call.ctx_tokens.saturating_sub(call.guidance_tokens) <= room,
    }
}

/// What kept a casual chat off this computer.
struct WhyNot {
    on: bool,
    installed: bool,
    start_failed: bool,
    too_big: bool,
    code_holds_local: bool,
    paused: bool,
    stage: Option<super::stages::Verdict>,
    climbed: bool,
}

/// The rule that names why a casual chat left, where no other rule does.
fn why_not_here(w: &WhyNot) -> Option<&'static str> {
    if w.stage.is_some_and(super::stages::Verdict::takes_it_here) {
        // The turn fits here, but a retry or a failed check asked for more.
        w.climbed.then_some("local:step_up")
    } else if !w.on {
        Some("local:turned_off")
    } else if !w.installed {
        Some("local:none_installed")
    } else if w.start_failed {
        Some("local:start_failed")
    } else if w.code_holds_local {
        Some("local:busy_code")
    } else if w.too_big {
        Some("local:too_big")
    } else if w.paused {
        Some("local:resting")
    } else {
        None
    }
}

pub fn decide(config_dir: &Path, call: &RouteCall<'_>, now_ms: u64) -> Decision {
    decide_inspect(config_dir, call, now_ms, |_| {})
}

pub(crate) fn decide_retry(config_dir: &Path, call: &RouteCall<'_>, now_ms: u64) -> Decision {
    decide_inspect_inner(config_dir, call, now_ms, true, |_| {})
}

pub(crate) fn decide_inspect(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
    inspect: impl FnOnce(&RouteInput<'_>),
) -> Decision {
    decide_inspect_inner(config_dir, call, now_ms, false, inspect)
}

fn decide_inspect_inner(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
    retry: bool,
    inspect: impl FnOnce(&RouteInput<'_>),
) -> Decision {
    let mut laps = Breakdown::start();
    let (reg, profiles) = snapshot(config_dir);
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let free_roster_on = super::free_roster::on(config_dir);
    let reg = paced_with(config_dir, reg, now_ms, free_roster_on);
    laps.mark("route:snapshot");
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let user_bench = super::user_bench::load(config_dir);
    // Inside an agent's turn (pinned to its home), the agent's profile: its
    // tier narrows the pick.
    let agent = nyx_core::agent_team::agent_turn(&crate::perm::config_dir()).map(|(_, p)| p);
    let agent_tier = agent
        .as_ref()
        .map(|profile| profile.model_tier.clone())
        .filter(|tier| !tier.is_empty());
    super::connectivity::sync_from_core();
    let rt = offline_estimator();
    let key = episode_key(call);
    let base_row = class_row(call.class);
    let turn = call_turn(call);
    // A typed chat turn reads its own kind: the lane (its band and model
    // needs) and the effort to start at, blended with its nearest labeled
    // turns when the embedding model is on disk. Everything else keeps its class.
    let prior_owned = call
        .request
        .map(|r| super::action_intent::prior_user_from_input(&r.input))
        .unwrap_or_default();
    let prior_refs = super::action_intent::prior_refs(&prior_owned);
    super::knn::take_confidence();
    let ask = (base_row.is_some_and(|r| r.class == super::ask::CHAT_CLASS)
        && !call.text.trim().is_empty())
    .then(|| {
        let cx = super::ask::AskContext {
            ctx_tokens: call.ctx_tokens,
            needs_image: call.needs_image,
            planned_tools: call.planned_tools,
            plan_mode: call.plan_mode,
            prior: super::ask::prior(key),
            prior_keyword_only: super::ask::prior_keyword_only(key),
            prior_user: &prior_refs,
        };
        let read = super::ask::read(call.text, &cx);
        // Sensitive text must not be embedded or retained by the learner.
        // If a late policy signal marks this same turn sensitive, discard
        // only that pending example; don't discard an earlier clean turn.
        if call.sensitive {
            super::knn::forget_turn(key, turn);
            return read;
        }
        // A scratch chat's turns blend with the bank but never join it.
        let bank_key = if crate::scratch::is_scratch(call.session) {
            ""
        } else {
            key
        };
        super::knn::blend_turn(config_dir, bank_key, call.text, turn, &cx, read, now_ms)
    });
    let knn_confidence = super::knn::take_confidence();
    let lane = ask.as_ref().map(|a| a.lane());
    // What the chat's words asked for this kind of task ("use Opus for the
    // refactor"); a helper reads its chat's asks. An agent sees only its
    // message, so the person's words don't steer its turn.
    let (named_model, named_effort) = ask
        .as_ref()
        .filter(|_| agent.is_none())
        .map(|a| {
            let asks = super::task_steer::asks(config_dir, key);
            super::task_steer::for_kind(&asks, a.kind)
        })
        .unwrap_or_default();
    let d = match &ask {
        Some(a) if rt.is_none() => a.d,
        _ => estimate(
            &DifficultyInput {
                text: call.text,
                planned_tools: call.planned_tools,
                plan_mode: call.plan_mode,
                ctx_tokens: call.ctx_tokens,
            },
            rt.as_deref(),
        ),
    };
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let care_first = crate::brain::care_first_enabled(config_dir);
    let steer = ladder::steer_for_turn(call.text, care_first);
    laps.mark("route:difficulty");
    let row = lane.and_then(class_row).or(base_row);
    let bump = row
        .and_then(|r| {
            #[cfg(test)]
            count_work(|w| w.config_reads += 1);
            load_overrides(config_dir).get(r.class).map(|o| o.steps)
        })
        .unwrap_or(0);
    laps.mark("route:overrides");
    let holdout = holdout_eligible(call.class) && in_holdout(key);
    let facing = row.is_some_and(|r| user_facing(r.class));
    let (rejects, verify_ok) = if facing && !key.is_empty() {
        #[cfg(test)]
        count_work(|w| w.config_reads += 1);
        verify_counts(config_dir, call)
    } else {
        (None, false)
    };
    laps.mark("route:verify_counts");
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let tuned = learn::live_tune(config_dir);
    let risk = StepRisk {
        class: call.class,
        holdout,
        under_reject: rejects.unwrap_or(0) > 0 && !verify_ok,
        hard_tool: call.hard_tool,
    };
    let st = learn::step_tune(&tuned, lane.unwrap_or(call.class), key, &risk);
    laps.mark("route:tune");
    // Brain 2: the goal the turn's Brief named; user-facing steps only, never the holdout.
    // Brain 4: a goal the cabin pinned on a background run (cost while you're active) is
    // logged with it; only user-facing steps move by a goal.
    let voice_auto_fast = facing && super::voice_route::auto_fast_turn(config_dir);
    let goal = if holdout {
        None
    } else if facing {
        super::goal::goal_for(&[call.session, call.episode])
            .or_else(|| super::voice_route::voice_turn_goal(config_dir))
    } else {
        super::goal::pinned_for(&[call.session, call.episode])
    };
    let mut routine = None;
    // C10: a step of a typed chat turn that hit trouble, and the turn's band
    // and ladder class for the learner.
    let mut trouble = false;
    let mut looped = false;
    let mut first_typed_step = false;
    let mut chat_band: Option<(Band, &'static str)> = None;
    let pick = match row {
        Some(_) if holdout => Some(Pick {
            rung: rung(HOLDOUT_EFFORT).unwrap_or(0),
            rules: vec!["holdout".into()],
            ..Pick::default()
        }),
        Some(r) if user_facing(r.class) && !key.is_empty() => {
            let mut band = Band::tuned(r, bump, st.start.as_deref());
            // The ladder's state, its chat caps and `finish` all key on the
            // call's own class, so a chat keeps one effort history across lanes.
            let own = base_row.map_or(r.class, |b| b.class);
            if let Some(a) = &ask {
                // Start where the read says, shifted by what tuning and the
                // guard learned for the lane, inside its floor and ceiling.
                let shift = band.start as isize - ladder::Band::of(r, 0).start as isize;
                band.start = (a.effort as isize + shift)
                    .clamp(band.floor as isize, band.ceiling.max(band.floor) as isize)
                    as usize;
            }
            let new_turn = ladder::is_new_turn(key, own, turn);
            first_typed_step = new_turn && ask.is_some();
            if new_turn {
                let sig = if call.signature.is_empty() {
                    topic_signature(call.text)
                } else {
                    call.signature.to_string()
                };
                routine = ladder::routine_rung(
                    r.class,
                    &learn::routine_for(config_dir, &sig, r.class, now_ms),
                    band,
                    now_ms,
                );
            }
            let tool_errors = take_tool_errors();
            let stage = ladder::take_stage(new_turn);
            looped = stage.looped;
            if ask.is_some() {
                trouble = tool_errors > 0
                    || stage.same_tool_failed
                    || stage.looped
                    || stage.check_failed
                    || stage.out_of_budget
                    || stage.low_check
                    || (rejects.unwrap_or(0) > 0 && !verify_ok);
                if !retry && trouble && !new_turn {
                    super::knn::note_trouble(key, turn);
                }
                chat_band = Some((band, own));
            }
            let obs = Obs {
                tool_errors,
                rejects,
                verify_ok,
                // "That's wrong" or "try again": the next answer starts one rung up.
                correction: is_correction(call.text) || super::ask::asks_redo(call.text),
                routine,
                stage,
                keep_start: super::capabilities::BaselineLane::of(r.class)
                    == super::capabilities::BaselineLane::Flagship,
                ..Obs::default()
            };
            let hold = ladder::hold_chat_drops(own, care_first);
            let start = super::goal::goal_start(
                band,
                // The read already weighed difficulty into the start.
                ladder::start_holding(band, if ask.is_some() { 0.5 } else { d }, steer, true, hold),
                steer,
                goal.as_ref(),
            );
            let mut pick = if retry {
                Pick {
                    rung: ladder::current(key, own)
                        .unwrap_or(start.0)
                        .clamp(band.floor, band.ceiling.max(band.floor)),
                    rules: start.1,
                    ..Pick::default()
                }
            } else {
                ladder::step_holding(key, own, turn, band, start, obs, hold)
            };
            if call.step_up {
                // Only this call: the saved state keeps its rung, so the episode drops back after.
                pick.rung = (pick.rung + 1).min(band.ceiling.max(band.floor));
                pick.moved = ladder::Move::Up;
                pick.rules.push(super::STEP_UP_RULE.into());
            }
            Some(pick)
        }
        _ => None,
    };
    if let (Some(r), true, true) = (row, holdout, ask.is_some()) {
        // The holdout's turns are logged for the R1 guard, never steered.
        chat_band = Some((Band::of(r, bump), base_row.map_or(r.class, |b| b.class)));
    }
    let redo = ask.is_some() && (is_correction(call.text) || super::ask::asks_redo(call.text));
    if !retry && ask.is_some() && !key.is_empty() {
        // The bank learns from turns the read started, never the holdout's fixed rung.
        if !call.sensitive {
            match &pick {
                Some(p) if !holdout => super::knn::note_rung(key, turn, p.rung),
                _ => super::knn::forget(key),
            }
        }
        // C10: a new turn settles the last one for the learner.
        super::bandit::on_call(config_dir, key, turn, trouble, redo, now_ms);
    }
    laps.mark("route:ladder");
    let recover = pick.as_ref().is_some_and(|p| p.recover);
    // Keyed by the call's own class, so a chat keeps one model across lanes.
    let class_key = format!(
        "{key}\u{1f}{}",
        base_row.map(|r| r.class).unwrap_or(call.class)
    );
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let voice_reply = super::voice_route::active_reply_pref(config_dir);
    // Project-chat local-only follows the conversation being answered. A Code
    // chat in `session` does not force a different episode (Chat, Pulse).
    let code_local_only = crate::code_panel::call_code_local_only(call.session, call.episode);
    let override_key = if call.episode.is_empty() {
        call.session
    } else {
        call.episode
    };
    let heavy_override = crate::code_panel::peek_heavy_override(override_key)
        .or_else(|| crate::code_panel::peek_heavy_override(call.session));
    let heavy_cloud_override = match &heavy_override {
        Some(crate::code_panel::HeavySkillOverride::CloudOnce(m)) => Some(m.clone()),
        _ => None,
    };
    let heavy_local_confirmed = matches!(
        heavy_override,
        Some(crate::code_panel::HeavySkillOverride::LocalAnyway)
    );
    let heavy_skill = code_local_only
        && !heavy_local_confirmed
        && crate::code_panel::session_settings(override_key)
            .or_else(|| crate::code_panel::session_settings(call.session))
            .is_some_and(|(_, ws, _)| {
                crate::skills::heavy_skill_in_prompt(&ws, call.text).is_some()
            });
    // Order 0.1292: stall step 4 moved this turn to a stronger model.
    let raw_stall_model = super::escalate::held(call.session);
    super::local_vision::HelperScope::note_privacy(call.sensitive, call.cloud_grant);
    let mut local_gate = LocalGate::now(call.sensitive, call.cloud_grant, call.hard_tool);
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    if crate::code_panel::app_wide_local_only(config_dir) {
        local_gate.offline_switch = true;
    }
    // Key by the chat session so the pill, the one-turn override, and later
    // steps of this turn all look up the same conversation.
    let steer_key = chat_key(call);
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let route_steer = super::route_mode::steer(config_dir, steer_key);
    // Always Local / Keep Local: same local-only gate as the Settings offline
    // switch. `offline` opens the local pick; `offline_switch` then refuses
    // any remaining cloud model so nothing is sent off this computer.
    if route_steer.force_local {
        local_gate.offline_switch = true;
        local_gate.offline = true;
    }
    // Settings preferred model: force every surface onto the local home (and
    // block online escape). Setting offline opens the offline:local pick so a
    // cold start still loads the pin instead of pausing with no_route.
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    if super::local_sidecar::preferred_set(config_dir) {
        local_gate.offline_switch = true;
        local_gate.offline = true;
    }
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    local_gate.connector_malformed =
        super::session_metrics::malformed_over_threshold(config_dir, call.session)
            || (call.episode != call.session && {
                #[cfg(test)]
                count_work(|w| w.config_reads += 1);
                super::session_metrics::malformed_over_threshold(config_dir, call.episode)
            });
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let services = crate::mcp::connected_service_names();
    local_gate.connector_ask = Some(super::is_connector_ask(call.text, &services));
    let chat_online_first = is_chat_surface(
        call.class,
        call.session,
        call.episode,
        code_local_only,
        voice_reply.clone(),
        super::voice_route::session_active(),
    ) || (route_steer.prefer_cloud && !route_steer.force_local);
    let code_surface =
        !chat_online_first && (crate::code_guard::is_set(call.session) || code_local_only);
    let loaded_local_model_owned: Option<String> = super::local_sidecar::loaded().and_then(|l| {
        super::local_swap::catalog_for(&l.model)
            .map(|m| m.id.to_string())
            // A file of your own is listed under an id made from its path.
            .or_else(|| {
                let id = super::local::discovered_model_id(&l.model, None);
                reg.get(&id).is_some().then_some(id)
            })
            .or_else(|| {
                l.model
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
            })
    });
    let code_holds_local = super::local_sidecar::code_holds_sidecar();
    let light_chat = casual_for_turn(call, ask.as_ref().is_some_and(|a| a.light_chat()));
    // Money, health, stakes and the other hard asks can wear everyday words.
    // They still leave; casual local-only is only for chat with nothing at stake.
    let hard_chat = super::cost_aware::classify(&super::cost_aware::Signals {
        text: call.text,
        ask: ask.as_ref(),
        class: call.class,
        ..super::cost_aware::Signals::default()
    })
    .hard;
    let casual_chat = light_chat && !hard_chat;
    // Residency is the Local AI toggle plus an installed model. Temporary
    // capacity, such as Unload while a game runs, does not send casual chat away.
    let local_resident = super::escalate::local_resident();
    let casual_stay = casual_chat && local_resident;
    let chat_local_fits_beside_code = false;
    let auto_on = super::auto_route::is_active(code_local_only);
    // Casual chat with a local model never leaves, so a game or a busy machine
    // does not send it away. With no local model it follows the usual path.
    let gaming_guard = auto_on && super::gaming::is_active() && !casual_stay;
    // A busy machine sends online turns to the cloud; routes that only the
    // device can serve stay.
    let contended = auto_on
        && super::contention::is_contended()
        && !casual_stay
        && !local_gate.offline_switch
        && !local_gate.offline
        && !super::connectivity::state().prefer_local();
    let off_device = gaming_guard || contended;
    if gaming_guard {
        super::local_prewarm::cancel();
    }
    let sent_away = super::escalate::frontier_turn(call.session);
    let held_provider = if call.provider.is_empty() {
        super::PROVIDER_XAI
    } else {
        call.provider
    };
    let image_reads_online = (call.needs_image || call.images > 0)
        && !local_gate.sees_pictures
        && !call.adult
        && !matches!(voice_reply, Some(super::voice_route::ReplyPref::LocalOnly))
        && !(local_gate.sensitive && !local_gate.cloud_grant)
        && !local_gate.offline
        && !local_gate.offline_switch
        && !casual_stay;
    let held_local_fits = |id: &str| {
        let ctx_tokens = if super::local::fits_by_trimming(call.class) {
            0
        } else {
            call.ctx_tokens
        };
        let fit = super::policy::Fit {
            needs_image: call.needs_image || call.images > 0,
            needs_tools: call.needs_tools,
            ctx_tokens,
            grok_build: held_provider == PROVIDER_GROK_BUILD,
        };
        super::policy::fits_any_cost(&reg, &profiles, id, fit, now_ms)
            && (!image_reads_online || super::local_vision::reads_pictures(&reg, &profiles, id))
    };
    let stall_model = raw_stall_model.filter(|m| {
        if super::local::is_local_model(&reg, m) {
            let live_state = reg.get(m).is_some_and(|r| {
                matches!(
                    r.state,
                    nyx_core::model_registry::ModelState::Live
                        | nyx_core::model_registry::ModelState::Degraded
                )
            });
            !retry
                && sent_away.is_none()
                && local_gate.enabled
                && !user_bench.matches_model(m)
                && !(off_device && !casual_stay)
                && !(code_holds_local && chat_online_first && !casual_stay)
                && live_state
                && held_local_fits(m)
        } else {
            let local_only_turn = code_local_only
                || local_gate.offline_switch
                || local_gate.offline
                || (local_gate.sensitive && !local_gate.cloud_grant)
                || call.adult
                || matches!(voice_reply, Some(super::voice_route::ReplyPref::LocalOnly))
                || casual_stay;
            !local_only_turn
        }
    });
    let held_local_stall = stall_model.as_deref().filter(|m| {
        heavy_cloud_override.is_none()
            && super::local::is_local_model(&reg, m)
            && !super::local::is_local(m)
            && !call.class.trim().starts_with("background:")
            && !super::connectivity::is_cloud_only(call.class)
    });
    let class_key_for_bias = row.map(|r| r.class).unwrap_or(call.class);
    #[cfg(test)]
    count_work(|w| w.config_reads += 1);
    let escalate_bias = super::feedback::load(config_dir).bias(class_key_for_bias);
    let same_turn_sticky = if key.is_empty() {
        None
    } else {
        episode_model(&class_key, turn)
    };
    let same_turn_prior_escalated = same_turn_sticky.as_deref().is_some_and(|m| {
        m != call.model
            && super::attention::reasoning_of(&reg, m)
                > super::attention::reasoning_of(&reg, call.model)
    });
    let attn = super::attention::decide(&super::attention::AttentionInput {
        class: lane.unwrap_or(call.class),
        text: call.text,
        d,
        needs_tools: call.needs_tools,
        ctx_tokens: call.ctx_tokens,
        hard_tool: local_gate.hard_tool,
        steer,
        escalate_bias,
        prior_escalated: same_turn_prior_escalated,
    });
    // Warranted leave of the sticky model — not "anything that isn't light
    // chat". Coding sessions used to set clear_change every turn and flap.
    let prior_kind = if key.is_empty() {
        None
    } else {
        session_ask_kind(key).and_then(|id| super::ask::AskKind::parse(&id))
    };
    let next_kind = ask.as_ref().map(|a| a.kind);
    let class_shift = next_kind.is_some_and(|k| super::sticky::task_class_changed(prior_kind, k));
    let ask_structural = ask.as_ref().is_some_and(|a| a.structural);
    let ask_keyword_only = ask.as_ref().is_some_and(|a| a.keyword_only);
    // Keyword-only class shifts need 2-turn hysteresis; structural may drop at once.
    let sustained_class_shift = class_shift
        && (ask_structural
            || !ask_keyword_only
            || super::sticky::residency(key)
                .and_then(|s| s.pending_shift)
                .is_some_and(|(_, n)| n + 1 >= super::sticky::KEYWORD_SHIFT_TURNS));
    // Note: `to_frontier` is decided later (stage side); Retry on Frontier
    // still drops a local sticky via the sticky filter below.
    let clear_change = call.needs_image
        || steer == super::ladder::Steer::Harder
        || named_model.is_some()
        || heavy_cloud_override.is_some()
        || stall_model.is_some()
        || call.adult
        || code_local_only
        || local_gate.offline_switch
        || local_gate.offline
        || attn.kind.breaks_episode_sticky()
        || sustained_class_shift
        || contended;
    let loaded = super::local_sidecar::loaded();
    let warm_here = !off_device && super::local::warm_runtime().is_some();
    let may_use_warm = |takes: bool| {
        warm_here
            && (!chat_online_first
                || chat_may_use_warm(takes, code_holds_local, loaded.as_ref().map(|l| l.stand_in)))
    };
    // A model or effort the user's words asked for stays the router's call.
    let judged = named_model.is_none()
        && heavy_cloud_override.is_none()
        && stall_model.is_none()
        && steer != super::ladder::Steer::Harder;
    let warm = may_use_warm(true);
    let installed: Vec<&str> = reg
        .models
        .keys()
        .map(String::as_str)
        .filter(|id| super::local::is_local_model(&reg, id) && !user_bench.matches_model(id))
        .collect();
    let coding_turn = code_surface
        || ask.as_ref().is_some_and(|a| {
            matches!(
                a.kind,
                super::ask::AskKind::CodeSmall
                    | super::ask::AskKind::CodeMulti
                    | super::ask::AskKind::Debug
                    | super::ask::AskKind::Plan
                    | super::ask::AskKind::Design
            )
        })
        || call.class.trim().starts_with("code:")
        || call.class.trim() == "debug";
    let could_start = judged
        && !warm
        && super::local::installed()
        && !off_device
        && (!code_holds_local || !chat_online_first)
        && !installed.is_empty()
        && local_gate.enabled
        && !local_gate.hard_tool;
    let cold = if could_start {
        // What casual chat or a cold coding turn would start with nothing loaded yet.
        let start_candidates: Vec<&str> = installed
            .iter()
            .copied()
            .filter(|id| !super::local::TIERS.contains(id))
            .collect();
        let to_start = if coding_turn {
            super::local_ladder::pick_for_tier(
                super::local_ladder::LocalSurface::Code,
                super::local_ladder::LocalTier::Standard,
                &start_candidates,
            )
            .or_else(|| {
                super::local_ladder::pick_for_tier(
                    super::local_ladder::LocalSurface::Chat,
                    super::local_ladder::LocalTier::Light,
                    &start_candidates,
                )
            })
        } else {
            super::local_ladder::pick_for_tier(
                super::local_ladder::LocalSurface::Chat,
                super::local_ladder::LocalTier::Light,
                &start_candidates,
            )
        };
        #[cfg(test)]
        count_work(|w| w.config_reads += 1);
        super::cold_start::window(config_dir, to_start)
    } else {
        super::cold_start::Window::Unknown
    };
    // The window the turn would run in. Another engine (Ollama) reports its own.
    let window = match &loaded {
        Some(l) if !could_start => l.launch.as_ref().map(|a| u64::from(a.ctx)),
        None if warm_here => Some(super::local::ctx_cap()),
        _ => cold.tokens(),
    };
    let limits = judged
        .then(super::hardware_profiler::current)
        .flatten()
        .map(|plan| {
            let mut limits = super::stages::Limits::of(&plan, window);
            limits.bar = super::telemetry::effective_for_plan(
                config_dir,
                &plan,
                row.map_or(call.class, |r| r.class),
            );
            limits
        });
    // Casual chat belongs here when a local model can take it, loaded or not.
    let casual = (casual_stay && chat_online_first).then(|| super::stages::Casual {
        fits_trimmed: fits_trimmed(
            call,
            window
                .or(limits.map(|l| l.ctx_ceiling))
                .unwrap_or_else(super::local::ctx_cap),
        ),
    });
    // Prefer Cloud is the dial (and a one-turn Retry). Always Local / Keep
    // Local / offline already set the local-only gate, so this pin stays off.
    let prefer_cloud = (route_steer.prefer_cloud || {
        #[cfg(test)]
        count_work(|w| w.config_reads += 1);
        super::prefs::read(config_dir).prefer_cloud
    }) && !route_steer.force_local;
    let mut stage = (facing && !retry && call.provider != PROVIDER_GROK_BUILD)
        .then(|| {
            use super::escalate::Frontier;
            use super::stages::{decide, Side, StageInput};
            #[cfg(test)]
            count_work(|w| w.stage_evals += 1);
            decide(&StageInput {
                local_only: code_local_only
                    || local_gate.offline_switch
                    || local_gate.offline
                    || (local_gate.sensitive && !local_gate.cloud_grant)
                    || call.adult
                    || voice_reply.is_some(),
                struck_out: sent_away == Some(Frontier::StruckOut),
                retry_frontier: sent_away == Some(Frontier::Retry)
                    || (route_steer.override_kind
                        == Some(super::route_mode::TurnOverride::RetryFrontier)
                        && !route_steer.force_local),
                prefer_cloud,
                contended: off_device,
                // A stalled turn moves on to the stronger model it was given.
                loop_side: same_turn_sticky
                    .as_deref()
                    .filter(|_| stall_model.is_none() && heavy_cloud_override.is_none())
                    .map(|m| {
                        if super::local::is_local_model(&reg, m) {
                            Side::Local
                        } else {
                            Side::Frontier
                        }
                    }),
                warm,
                online_kind: ask.as_ref().is_some_and(|a| a.kind.online_only()),
                coding: coding_turn,
                throttled: matches!(
                    local_gate.capacity.level,
                    nyx_core::local_governor::Level::Throttle
                ),
                blind: !local_gate.sees_pictures,
                tokens: call.ctx_tokens,
                droppable: call.guidance_tokens,
                images: call.images.max(u32::from(call.needs_image)),
                score: (d * 100.0).round() as u8,
                limits,
                casual,
            })
        })
        .flatten();
    let stage_fits = stage.is_some_and(super::stages::Verdict::takes_it_here);
    let starts_cold = stage.is_some_and(|v| v.reason == super::stages::Reason::ColdLoad);
    let to_frontier = stage.is_some_and(|v| v.side == super::stages::Side::Frontier);
    let will_use_warm_local = starts_cold || may_use_warm(light_chat || stage_fits);
    let base_table = table_snapshot(config_dir);
    let table: Arc<RoutingTable> = match (&st.canary_order, tuned.tuning.orders.is_empty()) {
        (None, true) => base_table,
        (order, _) => {
            let mut t = tune::tuned_table(&base_table, &tuned.tuning);
            if let (Some(m), Some(r)) = (order, row) {
                t = tune::with_order(&t, r.class, m);
            }
            Arc::new(t)
        }
    };
    laps.mark("route:table");
    let effective_mlane = super::model_lane_for(
        light_chat,
        call.needs_image,
        attn.kind,
        ask.as_ref().map(|a| a.kind),
        lane.unwrap_or(call.class),
        &table,
    );
    let everyday_ok = |em: &str| {
        !super::is_multi_agent(em)
            && !super::is_heavy_tier(&reg, em)
            && super::auto_ok(&reg, &profiles, effective_mlane, em)
            && !user_bench.matches_model(em)
            && !cooling(config_dir, em, now_ms)
            && !code_local_only
            && (!super::local::is_local(em) || super::local_ladder::fits_casual(em))
            && match &voice_reply {
                None => true,
                Some(super::voice_route::ReplyPref::LocalOnly) => super::local::is_local(em),
            }
            && reg.get(em).is_some_and(|r| {
                r.meta
                    .card
                    .gone_since
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
            })
    };
    let (everyday_model, raw_light_route) = if key.is_empty() {
        (None, None)
    } else {
        session_everyday(key).unwrap_or((None, None))
    };
    let healthy_everyday = everyday_model.filter(|em| everyday_ok(em));
    let light_provider = healthy_everyday.as_ref().and(raw_light_route);
    let mut pin_turns = None;
    let is_same_turn = same_turn_sticky.is_some();
    let sticky = if key.is_empty() {
        None
    } else if let Some(ep) = same_turn_sticky {
        Some(ep)
    } else if ask.is_some() {
        // Router-wide session affinity from turn one (not only past
        // SESSION_KEEP_TOKENS). Switch only on warrants: task-class change,
        // failure/stall, hardware, user pick, unavailable, leave-reasoner.
        session_model(key)
            .and_then(|(model, turns)| {
                let drop_ma = super::is_multi_agent(&model);
                let drop_heavy = light_chat && !clear_change && super::is_heavy_tier(&reg, &model);
                // Keep a warm local reasoner sticky for hangout turns: mid-chat
                // leave-reasoner swaps break engagement. Thinking stays off on
                // light chat so small talk does not pay "Thought for Ns".
                if drop_ma || drop_heavy {
                    if light_chat && !clear_change {
                        healthy_everyday.clone()
                    } else {
                        None
                    }
                } else if sustained_class_shift && !light_chat {
                    // Casual → coding/reasoning: drop the everyday sticky once a
                    // sustained (structural or 2-turn keyword) shift is confirmed.
                    None
                } else {
                    pin_turns = Some(turns);
                    Some(model)
                }
            })
            .or_else(|| {
                if !clear_change && light_chat {
                    healthy_everyday.clone()
                } else {
                    None
                }
            })
    } else {
        None
    };
    let sticky = sticky
        .filter(|m| !super::is_multi_agent(m))
        .filter(|m| is_same_turn || !light_chat || clear_change || !super::is_heavy_tier(&reg, m))
        .filter(|m| stall_model.as_deref().is_none_or(|s| s == m.as_str()))
        .filter(|m| !user_bench.matches_model(m))
        .filter(|m| !cooling(config_dir, m, now_ms))
        .filter(|m| !code_local_only || super::local::is_local(m))
        .filter(|m| !(contended || to_frontier) || !super::local::is_local_model(&reg, m))
        .filter(|m| match &voice_reply {
            None => true,
            Some(super::voice_route::ReplyPref::LocalOnly) => super::local::is_local(m),
        });
    // A switch away from the kept model re-sends the history uncached, unless
    // it goes uncached anyway: the provider's cache outlived its idle gap, or
    // a compaction rebuilt the prefix. A background call (the compaction's
    // own summary) never uses up the compaction's free switch.
    let switch_free = if key.is_empty() {
        None
    } else {
        let idle_ms = super::switch_cost::touch(key, now_ms);
        let compacted = !call.class.trim().starts_with("background:")
            && super::switch_cost::take_compacted(key);
        sticky
            .as_deref()
            .and_then(|m| super::switch_cost::switch_free(compacted, m, idle_ms))
    };
    // PR E: a failed verify on an on-device turn asks the next online pick to escalate.
    if rejects.unwrap_or(0) > 0 && !verify_ok {
        let was_local = sticky.as_deref().is_some_and(super::local::is_local)
            || super::local::is_local(call.model)
            || call.provider == super::local::PROVIDER_LOCAL;
        if was_local {
            super::local::note_local_verify_failed(true);
        }
    }
    let origin = call.origin.unwrap_or_else(current_origin);
    let steps = if key.is_empty() {
        1
    } else if retry {
        peek_step(&class_key, turn)
    } else {
        note_step(&class_key, turn)
    };
    // R3b: a provider you added only with its key and a grant covering this call's data.
    let providers = if call.providers {
        #[cfg(test)]
        count_work(|w| w.config_reads += 1);
        super::providers::usable(config_dir, super::providers::call_data(call.sensitive))
    } else {
        Vec::new()
    };
    laps.mark("route:providers");
    let mut latency = Latency::of(origin, facing, steps, call.deadline_ms, now_ms);
    if voice_auto_fast {
        latency.waiting_live = true;
    }
    let spend = Spend {
        latency,
        background: !facing || spend::background_origin(origin),
        providers,
        chatgpt_plan: call.providers && {
            #[cfg(test)]
            count_work(|w| w.config_reads += 1);
            crate::chatgpt_plan::usable(config_dir, super::providers::call_data(call.sensitive))
        },
    };
    let prior_escalated = same_turn_prior_escalated;
    // Failover PR 5: size the turn before it runs (a long task goes to Grok,
    // not to a free model's small allowance), folded with what this turn has
    // already done — a turn that outgrows its size mid-flight is upgraded to
    // long, so its remaining picks and failovers treat it as one.
    let fresh_size = super::sizing::estimate(&super::sizing::SizeInput {
        d,
        planned_tools: call.planned_tools,
        plan_mode: call.plan_mode,
        needs_tools: call.needs_tools,
        needs_image: call.needs_image,
        reasoning: super::lane_needs_reasoning(lane.unwrap_or(call.class)),
        ctx_tokens: call.ctx_tokens,
        session_kept_tokens: if pin_turns.is_some() || steps > 1 {
            call.ctx_tokens
        } else {
            0
        },
        learned_output_tokens: super::sizing::learned_output_tokens(config_dir, call.class, now_ms),
    });
    let (size_est, size_upgraded) = if key.is_empty() {
        (fresh_size, false)
    } else if retry {
        super::sizing::peek_turn_estimate(&sizing_key(call), turn, fresh_size)
    } else {
        super::sizing::turn_estimate(&sizing_key(call), turn, fresh_size, call.ctx_tokens, now_ms)
    };
    if !retry {
        super::sizing::note_latest(
            call.session,
            turn,
            size_est.size,
            size_est.expected_tool_steps,
        );
    }
    // Saved Long reasoning prefs stay on disk for old files; they no longer steer.
    let mut input = RouteInput {
        provider: call.provider,
        class: call.class,
        current_model: call.model,
        current_effort: call.effort,
        d,
        ctx_tokens: call.ctx_tokens,
        needs_image: call.needs_image,
        needs_tools: call.needs_tools,
        steer,
        bump,
        pick,
        episode_model: sticky.as_deref(),
        pin_turns,
        switch_free,
        spend: spend.clone(),
        routine,
        start: st.start.as_deref(),
        local: local_gate.clone(),
        goal: goal.clone(),
        text: call.text,
        prior_user: &prior_refs,
        escalate_bias,
        prior_escalated,
        care_first,
        lane,
        named_model: heavy_cloud_override
            .as_deref()
            .or(stall_model.as_deref())
            .or(named_model.as_deref()),
        named_effort: named_effort.as_deref(),
        model_tier: agent_tier.as_deref(),
        size: Some(size_est),
        // Failover PR 5: whether a local model is already loaded, or worth
        // starting for a casual chat. Never starts the sidecar to find out.
        local_warm: will_use_warm_local,
        light_chat,
        light_provider: if light_chat && !call.adult {
            light_provider
        } else {
            None
        },
        ask_kind: ask.as_ref().map(|a| a.kind),
        local_coding_first: !chat_online_first
            && !code_local_only
            && !off_device
            && (super::local::warm_runtime().is_some()
                || (local_gate.enabled
                    && super::local::installed()
                    && !installed.is_empty()
                    && stage.is_none_or(super::stages::Verdict::takes_it_here)))
            && crate::code_guard::is_set(call.session),
        // Failover PR 6: the scorer's hard filters read the quota ledger
        // (PR 3) and the turn's explicitness, decided by the call site.
        quota: {
            #[cfg(test)]
            count_work(|w| w.config_reads += 1);
            let mut quota = super::quota::standing(config_dir, now_ms);
            if reg.entitlement.credential == nyx_core::model_registry::Credential::Plan
                && quota.xai.team_blocked == Some(true)
                && crate::providers::grok_cli_proxy::should_try(
                    crate::providers::grok_cli_proxy::is_enabled(),
                    now_ms,
                )
            {
                quota.xai.team_blocked = Some(false);
            }
            quota
        },
        adult: call.adult,
        // Failover step 9: one low-risk episode in twenty that runs in the
        // open (no tuner mark, nothing sensitive or explicit, no pinned
        // model, no step-up) lets a model on tryout lead its small turns.
        // Disabled on typed chat and chat_online_first surfaces.
        probation_canary: (tune::canary_eligible(&risk)
            && ask.is_none()
            && !chat_online_first
            && st.mark.is_none()
            && pin_turns.is_none()
            && !call.step_up
            && !call.sensitive
            && !call.adult
            && !key.is_empty()
            && tune::in_canary(key, super::trial::CANARY))
        .then_some(key),
        voice_reply,
        code_local_only: if chat_online_first {
            false
        } else {
            code_local_only
        },
        heavy_skill,
        user_bench,
        chat_online_first,
        code_holds_local,
        chat_local_fits_beside_code,
        code_surface,
        loaded_local_model: loaded_local_model_owned.as_deref(),
        fleet_gpu_available: !retry
            && !code_local_only
            && !call.adult
            && !gaming_guard
            && sent_away.is_none()
            && !prefer_cloud
            && super::fleet_compute::client_should_use_fleet_gpu(),
        reasoning_where: None,
        escalation_bar: super::telemetry::effective_escalation_bar(
            config_dir,
            row.map_or(call.class, |r| r.class),
        ),
        stage,
    };
    inspect(&input);
    // Per-conversation residency: one local model per chat unless a warranted
    // swap trigger fires. Evaluated once per user turn before choose.
    let residency_lane = if call.adult {
        super::sticky::ResidencyLane::Adult
    } else if named_model.is_some() || heavy_cloud_override.is_some() {
        super::sticky::ResidencyLane::UserPinned
    } else {
        next_kind
            .map(super::sticky::ResidencyLane::from_ask)
            .unwrap_or(super::sticky::ResidencyLane::Casual)
    };
    let loaded_fits_casual = loaded_local_model_owned
        .as_deref()
        .is_some_and(super::local_ladder::fits_casual);
    let loaded_ctx_tokens = loaded
        .as_ref()
        .and_then(|l| l.launch.as_ref())
        .map(|a| u64::from(a.ctx))
        .filter(|&c| c > 0);
    let context_overflow = loaded_ctx_tokens
        .is_some_and(|w| call.ctx_tokens.saturating_mul(100) >= w.saturating_mul(85));
    let hardware_contention = gaming_guard || contended || (auto_on && super::local::low_battery());
    let active_local_resident = loaded_local_model_owned.as_deref().filter(|_| {
        sticky
            .as_deref()
            .is_none_or(|s| super::local::is_local_model(&reg, s))
    });
    let structural_coding = ask_structural
        || ask.as_ref().is_some_and(|a| {
            matches!(
                a.kind,
                super::ask::AskKind::CodeSmall
                    | super::ask::AskKind::CodeMulti
                    | super::ask::AskKind::Debug
            ) && a.structural
        });
    let coding_intent = !structural_coding
        && !call.adult
        && super::action_intent::prose_coding_intent(call.text, &prior_refs);
    let residency = if key.is_empty() {
        None
    } else {
        Some(super::sticky::evaluate_residency(
            super::sticky::ResidencyInput {
                conversation_id: key,
                now_ms,
                resident_model: active_local_resident.or(sticky.as_deref()),
                proposed_model: sticky.as_deref().or(loaded_local_model_owned.as_deref()),
                lane: residency_lane,
                structural: structural_coding,
                keyword_only_shift: ask_keyword_only && class_shift,
                real_failure: stall_model.is_some() || (rejects.unwrap_or(0) > 0 && !verify_ok),
                context_overflow,
                hardware_contention,
                user_pick: named_model.is_some() || heavy_cloud_override.is_some() || call.step_up,
                loaded_fits_casual,
                vision_required: call.needs_image || call.images > 0,
                complex_task: {
                    let agentic = call.hard_tool
                        || super::action_intent::classify(call.text, &prior_refs).is_some_and(
                            |i| matches!(i.kind, super::action_intent::ActionKind::Agentic),
                        );
                    let escalated =
                        call.step_up || prior_escalated || steer == super::ladder::Steer::Harder;
                    super::sticky::complex_task_signal(
                        agentic,
                        call.planned_tools,
                        next_kind,
                        ask_structural,
                        d,
                        escalated,
                    )
                },
                coding_intent,
            },
        ))
    };
    let residency_model = residency
        .as_ref()
        .filter(|d| {
            (d.keep_loaded || d.is_drop_back())
                && !d.target_model.is_empty()
                // Catalog ids (gemma-…, qwen-…) and `local:` tiers both count.
                && super::local::is_local_model(&reg, &d.target_model)
                // Only pin the resident local model when this turn is staying
                // on-device. Cloud-bound turns (code holds GPU, Prefer Cloud,
                // non-local sticky) must not be forced local by residency.
                && (light_chat || stage_fits || casual_stay)
                && !code_holds_local
                && !off_device
        })
        .map(|d| d.target_model.clone());
    // When residency says keep the resident local model, do not clear the
    // episode pin — Router::choose must return that model.
    if let Some(ref m) = residency_model {
        input.episode_model = Some(m.as_str());
        if pin_turns.is_none() {
            input.pin_turns = Some(1);
        }
    } else if stage_fits {
        // The device is free again and the chat fits it: a new turn leaves the
        // cloud model an earlier one kept, unless the pick is a cloud model
        // anyway; then the kept one still has the warm prompt cache.
        input.episode_model = None;
        input.pin_turns = None;
    }
    #[cfg(test)]
    count_work(|w| w.choose_calls += 1);
    let mut route = Router::choose(&input, &reg, &profiles, &table, now_ms);
    if stage_fits && sticky.is_some() && !super::local::is_local_model(&reg, &route.model) {
        input.episode_model = sticky.as_deref();
        input.pin_turns = pin_turns;
        #[cfg(test)]
        count_work(|w| w.choose_calls += 1);
        route = Router::choose(&input, &reg, &profiles, &table, now_ms);
    }
    let mut applied_held_local = false;
    if let Some(held_local) = held_local_stall {
        let drops_vision = (call.needs_image || call.images > 0)
            && super::local_vision::reads_online(&input)
            && !casual_stay
            && !super::local_vision::reads_pictures(&reg, &profiles, held_local)
            && !route.no_route
            && super::local_vision::reads_pictures(&reg, &profiles, &route.model);
        if !drops_vision {
            applied_held_local = true;
            route.model = held_local.to_string();
            route.provider = super::local::PROVIDER_LOCAL.to_string();
            route.cost_class = nyx_core::model_registry::CostClass::Included;
            route.effort = None;
            route.base = None;
            route.settings = profiles
                .get(held_local)
                .map(|p| super::RuntimeSettings::from_profile(p, call.class));
            route.no_route = false;
            route.rule_ids.retain(|r| {
                r != super::task_steer::MODEL_MISSING_RULE
                    && r != "local:reuse_loaded"
                    && r != "local:cloud_down"
                    && r != "local:no_keys"
                    && r != super::CLOUD_WANTED_UNSIGNED
            });
            if !route.rule_ids.iter().any(|r| r == "escalate:held_local") {
                route.rule_ids.push("escalate:held_local".into());
            }
        }
    }
    if sent_away == Some(super::escalate::Frontier::StruckOut) {
        if let Some(detail) = super::escalate::strike_detail(call.session) {
            let rule = detail.trigger.rule();
            if !route.rule_ids.iter().any(|r| r == rule) {
                route.rule_ids.push(rule.into());
            }
        }
    }
    if call.adult || super::adult::refusal_prone(call.text) {
        if !route.rule_ids.iter().any(|r| r == "auto:uncensored") {
            route.rule_ids.push("auto:uncensored".into());
        }
    }
    let is_offline = matches!(
        super::connectivity::state(),
        super::connectivity::NetState::Offline
    ) || input.local.offline_switch;
    if gaming_guard && !input.code_local_only {
        if !is_offline
            && !route.no_route
            && !super::local::is_local(&route.model)
            && route.provider != super::local::PROVIDER_LOCAL
        {
            route.rule_ids.push("auto:gaming_online".into());
        } else if is_offline
            || (!route.no_route
                && (super::local::is_local(&route.model)
                    || route.provider == super::local::PROVIDER_LOCAL))
        {
            route.no_route = true;
            route.rule_ids.push("auto:offline_gaming_hold".into());
        }
    } else if auto_on && !input.code_local_only {
        let auto_tag = super::auto_route::live_rule_tag(&input, &route, size_est.size, steps);
        if !route.rule_ids.iter().any(|r| r == auto_tag) {
            route.rule_ids.push(auto_tag.into());
        }
        if contended
            && !route.no_route
            && !super::local::is_local_model(&reg, &route.model)
            && route.provider != super::local::PROVIDER_LOCAL
        {
            route.rule_ids.push(super::contention::RULE.into());
        }
    }
    // The model selector has the last word, inside what already keeps a turn
    // on this computer.
    let held = route.rule_ids.iter().any(|r| {
        HELD_RULES.contains(&r.as_str()) || r.starts_with("offline:") || r == "voice:local_only"
    });
    let openrouter_pick = call
        .providers
        .then(|| {
            #[cfg(test)]
            count_work(|w| w.config_reads += 1);
            super::providers::openrouter::pick(config_dir)
        })
        .flatten();
    let chosen = (call.providers
        && !applied_held_local
        && !held
        && !is_offline
        && !call.adult
        && !super::adult::refusal_prone(call.text)
        && !input.code_local_only
        && !route_steer.force_local
        && (free_roster_on || (openrouter_pick.is_some() && facing)))
        .then(|| {
            // Local only because nothing in the cloud was open to the router.
            let fallback = route
                .rule_ids
                .iter()
                .any(|r| r == "local:cloud_down" || r == "local:no_keys");
            #[cfg(test)]
            count_work(|w| w.config_reads += 1);
            super::free_roster::choose(
                config_dir,
                &super::free_roster::Step {
                    need: nyx_core::model_registry::free_roster::Need {
                        tools: call.needs_tools,
                        vision: call.needs_image,
                        structured: false,
                        ctx_tokens: call.ctx_tokens,
                    },
                    sensitive: call.sensitive,
                    private: call.private(),
                    facing,
                    local: !route.no_route
                        && !fallback
                        && super::local::is_local_model(&reg, &route.model),
                },
                now_ms,
            )
        })
        .flatten();
    if let Some(choice) = &chosen {
        super::free_roster::apply(choice, &mut route, &reg);
    }
    // The cheapest lane that can take the step, when nobody picked a model.
    let private = nyx_core::offline::enabled()
        || (input.local.sensitive && !input.local.cloud_grant && !route_steer.force_local);
    let fallback = route
        .rule_ids
        .iter()
        .any(|r| r == "local:cloud_down" || r == "local:no_keys");
    let router_kept_it_here =
        !route.no_route && !fallback && super::local::is_local_model(&reg, &route.model);
    let before = super::cost_aware::placed(steer_key, turn);
    let left_free =
        super::free_gate::left_lane().or_else(|| super::cost_aware::left_free(steer_key, turn));
    let pin = {
        use super::cost_aware::{Lane, Pin};
        use super::stages::Reason as Stage;
        if let Some(reason) = left_free {
            Some(Pin::LeftFree(reason))
        } else if retry {
            // Another cloud model failed: the router's own fallbacks have it.
            before
                .as_ref()
                .filter(|p| p.lane == Lane::Local)
                .map(|_| Pin::LeftLocal)
        } else {
            match stage.map(|v| v.reason) {
                Some(Stage::LocalOnly) => None,
                Some(Stage::RetryFrontier) => Some(Pin::Paid),
                Some(Stage::PreferCloud) => Some(Pin::PreferCloud),
                Some(Stage::StruckOut) => Some(Pin::LeftLocal),
                // No hardware plan judged it: a pick for this computer stands.
                None if router_kept_it_here => None,
                _ => Some(Pin::Auto),
            }
        }
    };
    // Just connected: until OpenRouter's list is read there is no free lane to
    // weigh, so a free model the router picked from the registry stands.
    let list_unread = !route.no_route
        && super::providers::is_free_model(&route.model)
        && super::cost_aware::enabled(config_dir)
        && super::free_roster::read_at(config_dir) == 0;
    // The registry's own pick knows neither the switch nor what trains.
    let unasked = chosen.is_none()
        && input.named_model.is_none()
        && agent_tier.is_none()
        && !route.no_route
        && super::providers::is_free_model(&route.model);
    let off = unasked && !free_may_answer(config_dir);
    let trains = unasked && call.private() && trains_on_it(&route.model);
    if off || trains {
        let mut view = (*reg).clone();
        view.models.retain(|id, _| {
            !(off && super::providers::is_free_model(id)) && !(trains && trains_on_it(id))
        });
        #[cfg(test)]
        count_work(|w| w.choose_calls += 1);
        route = Router::choose(&input, &view, &profiles, &table, now_ms);
        // An empty list falls back to the name the chat holds, which may be a
        // free model or one nobody is signed in for.
        let signed_in = view.entitlement.credential != nyx_core::model_registry::Credential::None;
        if off
            && (route.no_route
                || super::providers::is_free_model(&route.model)
                || (view.models.is_empty() && !signed_in))
        {
            route.no_route = true;
            route.rule_ids.push(super::cost_aware::OFF_RULE.into());
        }
    }
    let nobody_picked = chosen.is_none()
        && !list_unread
        && facing
        && call.provider != PROVIDER_GROK_BUILD
        && call.providers
        && !held
        && !is_offline
        && !call.adult
        && !super::adult::refusal_prone(call.text)
        && !code_local_only
        && !route_steer.force_local
        && !(input.local.sensitive && !input.local.cloud_grant)
        && input.voice_reply.is_none()
        && input.named_model.is_none()
        && agent_tier.is_none()
        && openrouter_pick.is_none();
    let mut chosen = chosen;
    let mut placed = None;
    let mut paid_reg = None;
    if let Some(pin) = pin.filter(|_| nobody_picked) {
        use super::cost_aware::{
            self as cost, Free, Input, Lane, Local, LocalModel, Pin, Placed, Quota, Reason,
        };
        use super::stages::{Reason as Stage, Side, Verdict};
        #[cfg(test)]
        count_work(|w| w.config_reads += 1);
        let free_on = cost::enabled(config_dir);
        let mut task = cost::classify(&cost::Signals {
            text: call.text,
            ask: ask.as_ref(),
            class: call.class,
            score: (d * 100.0).round() as u8,
            ctx_tokens: call.ctx_tokens,
            output_tokens: size_est.expected_output_tokens,
            images: call.images.max(u32::from(call.needs_image)),
            planned_tools: call.planned_tools,
            tool_steps: size_est.expected_tool_steps,
            plan_mode: call.plan_mode,
            hard_tool: call.hard_tool,
            tools: call.needs_tools,
        });
        task.hard |= steer == super::ladder::Steer::Harder;
        // What a paid model would take: asked first, since "is one there" and
        // "which one does this save" are the same question.
        let account = input.quota.openrouter.clone();
        let view = paid_view(&reg, openrouter_paid(&account));
        let paid_ids: Vec<&str> = view
            .models
            .keys()
            .map(String::as_str)
            .filter(|id| !input.user_bench.matches_model(id))
            .collect();
        let paid_route = super::cloud_reachable(&view, &profiles, false, &spend, &paid_ids, now_ms)
            .then(|| {
                let mut ask_paid = input.clone();
                if !stage.is_some_and(|v| v.side == Side::Frontier) {
                    ask_paid.stage = Some(Verdict {
                        side: Side::Frontier,
                        reason: Stage::Difficulty,
                    });
                }
                ask_paid.local_warm = false;
                ask_paid.local_coding_first = false;
                ask_paid.fleet_gpu_available = false;
                ask_paid.episode_model = sticky.as_deref().filter(|m| view.get(m).is_some());
                ask_paid.pin_turns = pin_turns.filter(|_| ask_paid.episode_model.is_some());
                #[cfg(test)]
                count_work(|w| w.choose_calls += 1);
                Router::choose(&ask_paid, &view, &profiles, &table, now_ms)
            })
            .filter(|r| !r.no_route && view.get(&r.model).is_some());
        // Free-automatic normally never pays; leaving the free lane on strikes
        // still permits a signed-in paid provider to finish the turn.
        let paid = paid_route.is_some() && (!free_roster_on || matches!(pin, Pin::LeftFree(_)));
        let need = nyx_core::model_registry::free_roster::Need {
            tools: call.needs_tools,
            vision: call.needs_image || call.images > 0,
            structured: false,
            ctx_tokens: call.ctx_tokens,
        };
        let models = super::free_roster::lane_models(
            config_dir,
            &need,
            call.private(),
            &account,
            &spend.providers,
            now_ms,
        );
        let quota: Option<Quota> = (!models.is_empty() || before.is_some()).then(|| {
            #[cfg(test)]
            count_work(|w| w.config_reads += 1);
            Quota::load(config_dir, now_ms)
        });
        let shifts = super::telemetry::free_shifts(config_dir);
        let shift = |c: cost::TaskClass| shifts.get(c.as_str()).copied().unwrap_or(0);
        let best = cost::best_of(&task, &models, shift);
        let able: Vec<String> = models
            .iter()
            .filter(|m| task.bar(m, shift) >= task.score)
            .cloned()
            .collect();
        // A model of its own, or a paired computer's GPU standing in for one.
        let has_model =
            super::local::installed() || super::fleet_compute::client_should_use_fleet_gpu();
        let local = Local::read(
            stage,
            input.local.enabled && has_model,
            warm,
            off_device || (code_holds_local && chat_online_first),
        )
        .with_tier(limits.map(|l| l.tier));
        // The stages lock a loop to its side only where no pin or busy machine
        // speaks first. Away from this computer those change nothing.
        let looping = match stage.map(|v| v.reason) {
            Some(Stage::LoopLock) => true,
            Some(Stage::StruckOut | Stage::PreferCloud | Stage::Contended) | None => {
                !retry && before.as_ref().is_some_and(|p| p.lane != Lane::Local)
            }
            _ => false,
        };
        // A tool loop stays with the model that started it, while that model
        // can still take it and the loop stays short.
        let kept = before.as_ref().filter(|_| looping).map(|p| {
            if !p.on_free_lane() {
                return (
                    Some(cost::Choice {
                        lane: p.lane,
                        reason: p.reason,
                    }),
                    None,
                );
            }
            let on = sticky.as_deref().and_then(super::free_roster::free_wire);
            let wire = models
                .iter()
                .find(|m| Some(m.as_str()) == on)
                .or(models.first())
                .filter(|_| free_on && quota.is_some_and(|q| q.open()));
            let long = paid && steps > cost::MOST_FREE_CALLS;
            match wire {
                Some(wire) if !long => (
                    Some(cost::Choice {
                        lane: Lane::FreeCloud,
                        reason: p.reason,
                    }),
                    Some(wire.clone()),
                ),
                _ if paid => (
                    Some(cost::Choice {
                        lane: Lane::Frontier,
                        reason: Some(if quota.is_some_and(|q| q.open()) {
                            Reason::FrontierHard
                        } else {
                            Reason::FrontierFreeQuota
                        }),
                    }),
                    None,
                ),
                _ => (None, None),
            }
        });
        let (choice, wire) = kept.unwrap_or_else(|| {
            let choice = cost::choose(&Input {
                pin,
                task: &task,
                local,
                free: best
                    .as_ref()
                    .zip(quota)
                    .map(|((_, bar), quota)| Free { bar: *bar, quota }),
                free_on,
                paid,
                casual: casual_chat,
            });
            (choice, best.as_ref().map(|(wire, _)| wire.clone()))
        });
        let is_local = |r: &Route| !r.no_route && super::local::is_local_model(&reg, &r.model);
        let is_free = |r: &Route| !r.no_route && super::providers::is_free_model(&r.model);
        let instead_of = paid_route.as_ref().map(|r| r.model.clone());
        let mut routed = false;
        match choice {
            Some(c) if c.lane == Lane::FreeCloud => {
                if let Some(wire) = wire {
                    let choice = super::free_roster::Choice::Model(
                        nyx_core::model_registry::provider_model_id(
                            super::providers::openrouter::ID,
                            &wire,
                        ),
                        c.reason.map_or(cost::FREE_RULE, Reason::code),
                    );
                    super::free_roster::apply(&choice, &mut route, &reg);
                    chosen = Some(choice);
                    routed = true;
                }
            }
            Some(c) if c.lane == Lane::Local && !is_local(&route) => {
                // Nothing is loaded yet, so the router looks at this computer
                // alone: its pick of the installed models, started for this.
                let mut here = (*reg).clone();
                here.models
                    .retain(|_, r| r.route() == nyx_core::model_registry::Route::Local);
                let fits = stage.filter(|v| v.takes_it_here()).unwrap_or(Verdict {
                    side: Side::Local,
                    reason: Stage::Fits,
                });
                let mut ask_here = input.clone();
                ask_here.stage = Some(fits);
                ask_here.episode_model = None;
                ask_here.pin_turns = None;
                #[cfg(test)]
                count_work(|w| w.choose_calls += 1);
                let mut picked = Router::choose(&ask_here, &here, &profiles, &table, now_ms);
                if is_local(&picked) {
                    picked.rule_ids.retain(|r| {
                        r != "local:cloud_down"
                            && r != "local:no_keys"
                            && r != super::CLOUD_WANTED_UNSIGNED
                    });
                    route = picked;
                    stage = Some(fits);
                }
            }
            Some(c) if c.lane == Lane::Frontier => {
                let free_or_here = is_free(&route) || is_local(&route);
                if let Some(paid_route) = paid_route.filter(|_| free_or_here || route.no_route) {
                    route = paid_route;
                    if stage.is_some_and(|v| v.side == Side::Local) {
                        stage = Some(Verdict {
                            side: Side::Frontier,
                            reason: Stage::Difficulty,
                        });
                    }
                }
                paid_reg = Some(view);
            }
            _ => {}
        }
        let lane = if is_local(&route) {
            Lane::Local
        } else if is_free(&route) {
            Lane::FreeCloud
        } else {
            Lane::Frontier
        };
        let reason = choice.filter(|c| c.lane == lane).and_then(|c| c.reason);
        if let Some(code) = reason.map(Reason::code)
            && !route.rule_ids.iter().any(|r| r == code)
        {
            route.rule_ids.push(code.into());
        }
        let cloud_unsigned = reg.entitlement.credential
            == nyx_core::model_registry::Credential::None
            && spend.providers.is_empty()
            && !spend.chatgpt_plan;
        let local_stay_only = casual_chat
            || private
            || call.adult
            || code_local_only
            || route_steer.force_local
            || is_offline
            || input.voice_reply.is_some();
        let cost_wanted_cloud = !local_stay_only
            && (reason == Some(Reason::StrongestLocal)
                || task.hard
                || matches!(pin, Pin::Paid | Pin::PreferCloud | Pin::LeftLocal)
                || local.busy);
        if lane == Lane::Local
            && cloud_unsigned
            && cost_wanted_cloud
            && !route
                .rule_ids
                .iter()
                .any(|r| r == super::CLOUD_WANTED_UNSIGNED)
        {
            route.rule_ids.push(super::CLOUD_WANTED_UNSIGNED.into());
        }
        placed = Some(Placed {
            lane,
            routed: routed || (lane == Lane::Local && reason.is_some()),
            reason,
            kind: task.kind(),
            band: quota.map(|q| q.band),
            private: call.private(),
            able,
            escape: paid
                || (local.model != LocalModel::Unavailable
                    && !local.busy
                    && !matches!(pin, Pin::LeftLocal)),
            instead_of,
        });
    } else if !route.no_route {
        use super::cost_aware::{Lane, Placed, Reason, TaskClass};
        let lane = if super::local::is_local_model(&reg, &route.model) {
            Lane::Local
        } else if super::providers::is_free_model(&route.model) {
            Lane::FreeCloud
        } else {
            Lane::Frontier
        };
        let reason = (lane == Lane::Local && facing)
            .then(|| {
                if private {
                    Some(Reason::PrivacyLocal)
                } else {
                    (router_kept_it_here && nobody_picked).then_some(Reason::LocalWarm)
                }
            })
            .flatten();
        if let Some(reason) = reason {
            route.rule_ids.push(reason.code().into());
        }
        placed = facing.then_some(Placed {
            lane,
            routed: false,
            reason,
            kind: before.map_or(TaskClass::Chat, |p| p.kind),
            band: None,
            private: call.private(),
            able: Vec::new(),
            escape: false,
            instead_of: None,
        });
    }
    let chosen = chosen;
    if facing
        && light_chat
        && chat_online_first
        && !route.no_route
        && !super::local::is_local_model(&reg, &route.model)
        && let Some(rule) = why_not_here(&WhyNot {
            on: super::local::toggle_on(),
            installed: !installed.is_empty() && super::local::installed(),
            start_failed: super::local::start_failed_recently(),
            too_big: cold == super::cold_start::Window::TooBig,
            code_holds_local,
            paused: input.local.capacity.paused(),
            stage,
            climbed: input
                .pick
                .as_ref()
                .is_some_and(|p| p.moved == ladder::Move::Up),
        })
    {
        route.rule_ids.push(rule.into());
    }
    // Code holding the sidecar pauses casual chat. An installed model that
    // is unloaded right now pauses too. Only a machine with no local model
    // falls back to a usable online route.
    if casual_chat && facing && chat_online_first && !call.adult && code_holds_local {
        route.no_route = true;
        if !route.rule_ids.iter().any(|r| r == "chat:code_holds_local") {
            route.rule_ids.push("chat:code_holds_local".into());
        }
        placed = None;
    } else if casual_stay
        && facing
        && chat_online_first
        && !call.adult
        && !route.no_route
        && input.local.capacity.paused()
    {
        let stayed = super::local::is_local_model(&reg, &route.model)
            || route.provider == super::local::PROVIDER_LOCAL;
        if !stayed {
            route.no_route = true;
            if !route.rule_ids.iter().any(|r| r == "local:paused") {
                route.rule_ids.push("local:paused".into());
            }
            placed = None;
        }
    }
    if casual_chat
        || private
        || call.adult
        || code_local_only
        || route_steer.force_local
        || is_offline
        || input.voice_reply.is_some()
    {
        route.rule_ids.retain(|r| r != super::CLOUD_WANTED_UNSIGNED);
    }
    if let Some(placed) = &placed {
        super::cost_aware::place(steer_key, turn, placed);
    }
    super::free_gate::note_placed(placed.as_ref());
    if let (Some(a), Some(p), Some((band, own))) = (&ask, &input.pick, chat_band)
        && !key.is_empty()
        && chosen.is_none()
    {
        let model = route.base.as_deref().unwrap_or(&route.model);
        // C9: only a turn the read routed in the cloud, in the open, outside a canary.
        let ours = !route.no_route
            && !route.rule_ids.iter().any(|r| r == "probation:canary")
            && !call.step_up
            && !call.sensitive
            && st.mark.is_none()
            && !super::local::is_local_model(&reg, model)
            && nyx_core::adult_guard::check(super::ask::own_words(call.text))
                == nyx_core::adult_guard::Risk::Clean;
        if ours {
            let attn = route
                .rule_ids
                .iter()
                .any(|r| r.starts_with("attn:escalate") || r.starts_with("attn:force_top"));
            let guard = if attn {
                Some(super::bandit::ATTENTION_GUARD)
            } else if a.stakes != super::ask::Stakes::None {
                Some("stakes")
            } else if super::capabilities::BaselineLane::of(a.lane())
                == super::capabilities::BaselineLane::Flagship
            {
                Some("flagship")
            } else if d >= 0.7 {
                Some("hard")
            } else if call.planned_tools > 0 || call.plan_mode || call.hard_tool {
                Some("agentic")
            } else if redo {
                Some("redo")
            } else if p.moved == ladder::Move::Up {
                Some("climb")
            } else {
                None
            };
            // Casual never explores. Mid-conversation (including mid-coding
            // task) never explores — stickiness holds the model. Exploration
            // / learned steering only at conversation start for non-casual
            // asks (#3653). Coding stickiness is the mid_conversation latch,
            // not a blanket first-turn ban, so a learned arm can still steer
            // the opening coding pick.
            let session_turns = session_model(key).map(|(_, t)| t).unwrap_or(0);
            let dwell = session_dwell(key);
            let no_sample = super::sticky::is_casual_kind(a.kind)
                || super::sticky::mid_conversation(session_turns)
                // Score-only exploration also needs a dwell past MIN_DWELL.
                || (session_turns > 0 && !super::sticky::score_swap_allowed(dwell))
                || d < 0.45;
            let steer = super::bandit::Steer {
                config_dir,
                key,
                turn,
                own,
                ctx: super::bandit::context(a.lane(), a.kind.id(), d),
                band,
                guard,
                hold: holdout,
                no_sample,
            };
            // A step meant for a paid model isn't steered to a free one.
            let among = paid_reg.as_ref().unwrap_or(&reg);
            route = super::bandit::steer(&steer, route, &input, among, &profiles, &table, now_ms);
        } else {
            super::bandit::skip(key, turn);
        }
    }
    if let Some(a) = &ask {
        route.rule_ids.splice(0..0, a.rules.iter().cloned());
        super::ask::remember_read(key, a.kind, a.keyword_only);
        if !route.no_route && !key.is_empty() && !call.adult && chosen.is_none() {
            let chosen_base = route.base.as_deref().unwrap_or(&route.model);
            if !super::is_multi_agent(chosen_base) {
                let prev = session_model(key).map(|(m, _)| m);
                keep_session_model_kind(key, turn, chosen_base, Some(a.kind.id()));
                if let Some(from) = prev.as_deref().filter(|m| *m != chosen_base) {
                    let left_for = stage.filter(|_| to_frontier && local_resident);
                    let reason = if named_model.is_some() || (to_frontier && left_for.is_none()) {
                        super::sticky::SwitchReason::UserPick
                    } else if let Some(v) = left_for {
                        super::telemetry::switch_reason(v.reason)
                    } else if class_shift {
                        super::sticky::SwitchReason::TaskClass
                    } else if stall_model.is_some() {
                        super::sticky::SwitchReason::Failure
                    } else if contended || gaming_guard {
                        super::sticky::SwitchReason::Hardware
                    } else if cooling(config_dir, from, now_ms)
                        || super::user_bench::load(config_dir).matches_model(from)
                    {
                        super::sticky::SwitchReason::Unavailable
                    } else if light_chat
                        && super::local::is_local(from)
                        && !super::local_ladder::fits_casual(from)
                    {
                        super::sticky::SwitchReason::LeaveReasoner
                    } else {
                        super::sticky::SwitchReason::TaskClass
                    };
                    super::sticky::note_switch(from, chosen_base, reason);
                    route.rule_ids.insert(0, reason.code().to_string());
                }
                // Casual sticky: remember the everyday model for this chat,
                // local or cloud. Local Reasoning variants stay out so the
                // next small-talk turn returns to the fast chat model.
                if light_chat
                    && !super::is_heavy_tier(&reg, chosen_base)
                    && (!super::local::is_local_model(&reg, chosen_base)
                        || super::local_ladder::fits_casual(chosen_base))
                {
                    keep_session_everyday(
                        key,
                        turn,
                        chosen_base,
                        reg.get(chosen_base).map(|r| r.route()),
                    );
                }
            }
        }
    }
    if size_upgraded {
        // The turn outgrew its size on this call (sizing::TurnSizer): from
        // here on it is a long task, with a long task's routes.
        route.rule_ids.push("size:upgrade:long".into());
    }
    laps.mark("route:choose");
    let mut tune_mark = st.mark.clone();
    if let (Some(c), Some(r)) = (&st.shadow, row) {
        let (mark, arm) = shadow_mark(c, r, &input, &reg, &profiles, &table, now_ms);
        // C11: the candidate's pick sits next to the live one in the propensity log.
        if let Some(arm) = arm.filter(|_| ask.is_some()) {
            super::bandit::note_shadow(key, turn, &c.id, arm);
        }
        tune_mark = Some(mark);
    }
    // Compare policy objectives at the same decision boundary. Keep every
    // eligibility constraint, pin, and residency signal on the real input.
    let comparison = (!retry
        && first_typed_step
        && !call.sensitive
        && !call.adult
        && nyx_core::adult_guard::check(super::ask::own_words(call.text))
            == nyx_core::adult_guard::Risk::Clean
        && !gaming_guard
        && !holdout
        && !call.step_up
        && !route.no_route
        && !key.is_empty())
    .then(|| compare_objectives(&input, &reg, &profiles, &table, now_ms));
    laps.mark("route:shadow");
    let live = POLICY_LIVE && (row.is_some() || chosen.is_some());
    // Item 34: between boundaries the segment's first effort is sent again.
    if live
        && !route.no_route
        && chosen.is_none()
        && !key.is_empty()
        && facing
        && !holdout
        && super::boundary::enabled(config_dir)
    {
        let floor = row.map(|r| ladder::Band::of(r, bump).floor);
        let model = route.base.clone().unwrap_or_else(|| route.model.clone());
        let (effort, held) =
            super::boundary::hold(&class_key, key, turn, &model, route.effort.take(), floor);
        route.effort = effort;
        if held {
            route.rule_ids.push(super::boundary::HELD_RULE.into());
        }
    }
    // A step the device only stood in for (offline, or no cloud model answered)
    // doesn't lock the turn's later steps to it.
    let stood_in = super::local::is_local_model(&reg, &route.model)
        && (retry
            || stage.is_some_and(|v| {
                v.side == super::stages::Side::Frontier
                    || v.reason == super::stages::Reason::LocalOnly
            }));
    if live && !route.no_route && !key.is_empty() && !call.step_up && !stood_in {
        // A stepped-up call keeps the episode's own model, so the next call drops back.
        // The plain model: a Fast swap is decided again on every call.
        keep_episode_model(
            class_key,
            turn,
            route.base.as_deref().unwrap_or(&route.model),
        );
    }
    // No route answers at all, so nothing is falling back to the device either.
    super::local::note_fallback(
        !route.no_route
            && route
                .rule_ids
                .iter()
                .any(|r| r == "local:cloud_down" || r == "local:no_keys"),
    );
    // An offline turn leaves a line: where it went (local, kept, cloud queue).
    if let Some(rule) = route.rule_ids.iter().find(|r| r.starts_with("offline:")) {
        let what = format!("{} → {rule}", call.class);
        super::local_health::log_to(config_dir, "offline_turn", Some(&what), None);
    }
    // A governor pause lifts on its own and Offline only is the user's own
    // switch: neither is a model to wait for.
    if live
        && route.no_route
        && chosen.is_none()
        && !route
            .rule_ids
            .iter()
            .any(|r| HELD_RULES.contains(&r.as_str()))
    {
        let failed = reg
            .get(call.model)
            .map(|r| r.reason.clone())
            .unwrap_or_else(|| "It isn't in your model list.".into());
        *NO_ROUTE.lock().unwrap_or_else(|e| e.into_inner()) = Some((
            call.class.to_string(),
            call.model.trim().to_string(),
            failed,
        ));
    }
    if !route.no_route {
        note_send(config_dir, &route.model, now_ms);
    }
    let timing = laps.finish("route:decide");
    let casual_here = casual_stay
        && chat_online_first
        && !route.no_route
        && (super::local::is_local_model(&reg, &route.model)
            || route.provider == super::local::PROVIDER_LOCAL);
    let capture = super::telemetry::in_user_turn(call).then(|| {
        let routed_local =
            live && !route.no_route && route.provider == super::local::PROVIDER_LOCAL;
        let routed = if live && MODEL_LIVE {
            route.model.clone()
        } else {
            call.model.to_string()
        };
        let user_choice = named_model.is_some()
            || heavy_cloud_override.is_some()
            || prefer_cloud
            || sent_away == Some(super::escalate::Frontier::Retry)
            || route_steer.override_kind == Some(super::route_mode::TurnOverride::RetryFrontier);
        Box::new(super::telemetry::capture(
            call,
            super::telemetry::Seen {
                ask: ask.as_ref(),
                prior: &prior_refs,
                d,
                rules: &route.rule_ids,
                installed: &installed,
                resident: loaded.as_ref().map(|l| l.model.as_path()),
                knn: knn_confidence,
                looped,
                user_choice,
                local_window: window,
                routed,
                routed_local,
            },
        ))
    });
    Decision {
        route,
        d: (d * 100.0).round() as u32,
        holdout,
        recover,
        live,
        tune: tune_mark,
        timing,
        goal,
        comparison,
        placed,
        casual: casual_here,
        capture,
    }
}

/// The part of a registry that costs money: no free model, nothing on this
/// computer, and OpenRouter's paid models only where the account has credit.
/// Kept until the registry changes, since every step asks.
fn paid_view(reg: &Arc<Registry>, openrouter_paid: bool) -> Arc<Registry> {
    type Kept = (Arc<Registry>, bool, Arc<Registry>);
    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((from, paid, view)) = kept.as_ref()
        && Arc::ptr_eq(from, reg)
        && *paid == openrouter_paid
    {
        return view.clone();
    }
    let prefix = format!("{}/", super::providers::openrouter::ID);
    let mut view = (**reg).clone();
    view.models.retain(|id, r| {
        r.route() != nyx_core::model_registry::Route::Local
            && !super::providers::is_free_model(id)
            && (openrouter_paid || !id.starts_with(&prefix))
    });
    let view = Arc::new(view);
    *kept = Some((reg.clone(), openrouter_paid, view.clone()));
    view
}

/// [`openrouter_paid`] for the account saved in `config_dir`: false while only
/// free models may answer.
pub fn openrouter_takes_paid(config_dir: &Path) -> bool {
    openrouter_paid(&super::quota::standing(config_dir, nyx_core::now_ms()).openrouter)
}

/// Whether the account behind the OpenRouter key has credit, as far as the
/// last check of the key knows. Not checked yet is not a yes.
fn openrouter_paid(account: &nyx_core::model_registry::quota::OpenRouterQuota) -> bool {
    use nyx_core::model_registry::quota::OpenRouterState;
    account.permits(false)
        && matches!(
            account.state,
            OpenRouterState::Paid | OpenRouterState::PaidLow
        )
}

/// Preflight result when a heavy (`needs: deep-tools`) skill is invoked under
/// Code local-only mode and the best local model falls below the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeavySkillPreflight {
    pub skill: String,
    pub best_local: String,
    pub reason: String,
    /// Optional configured cloud model id to offer as a one-run override.
    pub cloud_model: Option<String>,
}

/// Order 0.099: never emit a confirm card. Weak / no-coding local-only turns
/// pause in-thread via `no_route` instead. Kept so callers compile; always `None`.
pub fn heavy_skill_preflight(
    _config_dir: &Path,
    _conversation_id: &str,
    _workspace: &Path,
    _prompt: &str,
) -> Option<HeavySkillPreflight> {
    None
}

/// True when a cloud route can answer: network is not offline and there is a
/// signed-in plan, API key, or an added provider with a key and grant.
pub fn online_usable(config_dir: &Path) -> bool {
    let now_ms = nyx_core::now_ms();
    super::online_availability::snapshot(config_dir, now_ms).any_available(now_ms)
}

/// Long-reasoning online/offline confirm when both sides are usable and no
/// preference is saved yet.
pub fn reasoning_where_preflight(
    config_dir: &Path,
    conversation_id: &str,
    text: &str,
) -> Option<super::prefs::ReasoningWherePreflight> {
    let code_local_only = crate::code_panel::session_local_only(conversation_id)
        || crate::code_panel::app_wide_local_only(config_dir);
    super::prefs::reasoning_where_preflight(
        config_dir,
        conversation_id,
        text,
        super::local::available(),
        online_usable(config_dir),
        code_local_only,
    )
}

/// A shadow candidate computed next to the live pick, logged only:
/// `shadow:<id>`, or `shadow:<id>!` when it could not be served inside the
/// filters (fit, entitlement, cost class, privacy, floors). With it, the arm
/// (`model@effort`) the candidate would have sent this call.
fn shadow_mark(
    c: &tune::Candidate,
    row: &ClassRow,
    input: &RouteInput<'_>,
    reg: &Registry,
    profiles: &BTreeMap<String, ModelProfile>,
    table: &RoutingTable,
    now_ms: u64,
) -> (String, Option<String>) {
    let mut shadow = input.clone();
    shadow.pick = None;
    shadow.episode_model = None;
    shadow.pin_turns = None;
    let ok = match &c.change {
        Some(tune::Change::Order { model }) => {
            let t = tune::with_order(table, row.class, model);
            let r = Router::choose_shadow(&shadow, reg, profiles, &t, now_ms);
            !r.no_route && r.model == *model && r.cost_class == CostClass::Included
        }
        Some(tune::Change::Start { effort }) => {
            let floor = Band::of(row, input.bump).floor;
            shadow.start = Some(effort);
            rung(effort).is_some_and(|x| x >= floor)
                && !Router::choose_shadow(&shadow, reg, profiles, table, now_ms).no_route
        }
        None => false,
    };
    let arm = shadow_arm(c, row, input, reg, profiles, table, now_ms);
    (format!("shadow:{}{}", c.id, if ok { "" } else { "!" }), arm)
}

/// What the candidate would send in this call's own place (its pick, pin and
/// sticky model kept): its model first, or its start shifted onto the pick.
fn shadow_arm(
    c: &tune::Candidate,
    row: &ClassRow,
    input: &RouteInput<'_>,
    reg: &Registry,
    profiles: &BTreeMap<String, ModelProfile>,
    table: &RoutingTable,
    now_ms: u64,
) -> Option<String> {
    let mut alt = input.clone();
    let ordered;
    let table = match c.change.as_ref()? {
        tune::Change::Order { model } => {
            ordered = tune::with_order(table, row.class, model);
            &ordered
        }
        tune::Change::Start { effort } => {
            let band = Band::tuned(row, input.bump, input.start);
            let pick = alt.pick.as_mut()?;
            let shift = rung(effort)? as isize - band.start as isize;
            pick.rung = (pick.rung as isize + shift)
                .clamp(band.floor as isize, band.ceiling.max(band.floor) as isize)
                as usize;
            table
        }
    };
    let r = Router::choose_shadow(&alt, reg, profiles, table, now_ms);
    (!r.no_route)
        .then(|| super::bandit::arm_id(r.base.as_deref().unwrap_or(&r.model), r.effort.as_deref()))
}

/// The cost- and quality-weighted alternatives are not wins or estimates
/// of observed quality. In particular, cold-but-ineligible local stays out.
fn compare_objectives(
    input: &RouteInput<'_>,
    reg: &Registry,
    profiles: &BTreeMap<String, ModelProfile>,
    table: &RoutingTable,
    now_ms: u64,
) -> super::log::RouteComparison {
    let alternative = |goal| {
        let mut alt = input.clone();
        alt.goal = Some(super::goal::RouteGoal {
            goal,
            reason: String::new(),
        });
        let r = Router::choose_shadow(&alt, reg, profiles, table, now_ms);
        (!r.no_route).then_some(Chosen {
            provider: r.provider,
            model: r.model,
            effort: r.effort,
        })
    };
    super::log::RouteComparison {
        cost_weighted: alternative(super::goal::Goal::Cost),
        quality_weighted: alternative(super::goal::Goal::Quality),
        warm_local_eligible: input.local_warm,
    }
}

/// The route record for one call. `call.effort` is what was actually sent.
pub fn route_record(
    config_dir: &Path,
    call: &RouteCall<'_>,
    decision: &Decision,
    done: &RouteDone,
) -> RouteRecord {
    let route = &decision.route;
    let verify = SpanVerifySource {
        config_dir: config_dir.to_path_buf(),
        session: call.session.to_string(),
    }
    .verdict(call.episode, 0)
    .map(|v| v.as_str().to_string());
    let chosen = Chosen {
        provider: route.provider.clone(),
        model: route.model.clone(),
        effort: route.effort.clone(),
    };
    let provider = if call.provider.is_empty() {
        super::PROVIDER_XAI
    } else {
        call.provider
    };
    let used = Chosen {
        provider: provider.to_string(),
        model: call.model.to_string(),
        effort: call.effort.map(str::to_string),
    };
    let key = episode_key(call);
    let prev = if key.is_empty() {
        None
    } else {
        let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if c.prev.len() > 256 {
            c.prev.clear();
        }
        c.prev
            .insert(format!("{key}\u{1f}{}", call.class), chosen.clone())
    };
    let u = &done.usage;
    RouteRecord {
        span_id: String::new(),
        episode: key.to_string(),
        step: call.step,
        class: call.class.to_string(),
        d: decision.d(),
        ctx_tokens: call.ctx_tokens,
        signals: RouteSignals {
            failures: call.failures,
            verify: verify.clone(),
            origin: Some(current_origin().as_str().to_string()),
            latency: (!done.batched).then_some(done.latency_ms),
            privacy: route
                .rule_ids
                .iter()
                .any(|r| r == "privacy:local_only")
                .then(|| "local_only".to_string()),
        },
        candidates_n: route.candidates_n,
        chosen,
        prev,
        rule_ids: route.rule_ids.clone(),
        reason: route.reason.clone(),
        outcome: (!done.cancelled).then(|| RouteOutcome {
            ok: done.ok,
            verify,
            tokens: RouteTokens {
                input: u.input_tokens,
                cached: u.cached_tokens,
                out: u.output_tokens,
                reasoning: u.reasoning_tokens,
            },
            cost_usd: u.cost_in_usd_ticks as f64 / TICKS_PER_USD,
            limit: done.http == 429
                && classify_status(done.http, &done.error) == CallStatus::FreeUsageExhausted,
            hosted: done.hosted,
            sources: done.sources,
        }),
        used,
        shadow: !decision.live,
        holdout: decision.holdout,
        settings: route.settings.clone(),
        cost_class: route.cost_class.as_str().to_string(),
        tune: decision.tune.clone(),
        timing_us: decision.timing.clone(),
        goal: decision
            .goal
            .as_ref()
            .map(|g| g.goal.as_str().to_string())
            .unwrap_or_default(),
        goal_reason: decision
            .goal
            .as_ref()
            .map(|g| g.reason.clone())
            .unwrap_or_default(),
        gov_state: if decision.on_device() {
            super::local_gov::level().label().to_string()
        } else {
            String::new()
        },
        tier: if decision.on_device() {
            super::local::hw_tier(config_dir)
                .unwrap_or_default()
                .to_string()
        } else {
            String::new()
        },
        // Set by `route_log`, from the request this call just sent.
        prefix_break: None,
        request: crate::harness::replay::last_request(),
        // Set by `route_log`, from the switches stashed while the call ran.
        handoffs: Vec::new(),
        // Set by `route_log` from load ms + reply timings + launch placement.
        switch: None,
        local: None,
        comparison: decision.comparison.clone(),
        execution: Some(if done.cancelled {
            super::log::RouteExecution::Unobserved
        } else if done.ok {
            super::log::RouteExecution::Completed
        } else {
            super::log::RouteExecution::Failed
        }),
        turn: None,
    }
}

/// The class table's start effort for `class` (no difficulty, no ladder), as it goes on the wire.
/// `None` for an unlisted class.
pub fn start_effort(class: &str) -> Option<String> {
    let row = class_row(class)?;
    let e = EFFORT_LADDER[Band::of(row, 0).start];
    Some(nyx_core::parse_reasoning_effort(e).unwrap_or(e).to_string())
}

/// The passive-health line for one call, or `None` when it says nothing about the model.
pub fn observation(call: &RouteCall<'_>, done: &RouteDone, now_ms: u64) -> Option<Observation> {
    if done.cancelled || call.model.trim().is_empty() || call.provider == "grok_build" {
        return None;
    }
    if !done.ok
        && (call.provider == super::local::PROVIDER_LOCAL || super::local::is_local(call.model))
        && super::local::never_reached_server(&done.error)
    {
        return None;
    }
    let status = if done.ok {
        CallStatus::Ok
    } else if done.http == 0 {
        CallStatus::Error
    } else {
        classify_status(done.http, &done.error)
    };
    Some(Observation {
        model: call.model.trim().to_string(),
        ts_ms: now_ms,
        status,
        // 0 is "no sample": health skips it ([`nyx_core::model_registry::health`]).
        latency_ms: if done.batched { 0 } else { done.latency_ms },
        served_model: done.served_model.clone(),
        endpoint_ok: true,
        reasoning_tokens: done.usage.reasoning_tokens,
        cost_ticks: done.usage.cost_in_usd_ticks,
        http: done.http,
    })
}

/// The health line for a call that failed and was answered by another model,
/// so the model it was sent to is never counted healthy. Never fails the call.
fn note_failure(config_dir: &Path, call: &RouteCall<'_>, err: &ClientError, elapsed: Duration) {
    if cfg!(test) && !crate::perm::config_pinned() {
        return;
    }
    let done = RouteDone {
        http: http_of(err),
        error: err.to_string(),
        latency_ms: elapsed.as_millis() as u64,
        ..RouteDone::default()
    };
    if let Some(obs) = observation(call, &done, nyx_core::now_ms()) {
        let _ = append_observation(config_dir, &obs);
    }
    // An account-shaped failure on the native route stamps the quota
    // ledger's xAI re-read, so the next refresh re-checks the key's
    // blocked state at once instead of waiting out the poll interval.
    if matches!(done.http, 402 | 403 | 429) {
        super::quota::note_native_error(config_dir, call.model, done.http, nyx_core::now_ms());
    }
}

/// Whether a free OpenRouter model answered each chat last, for the composer's
/// count. Gone when the app closes.
static ANSWERED_FREE: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

/// `model` answered `conversation_id`, or was asked and can't.
pub fn note_answered(conversation_id: &str, model: &str) {
    ANSWERED_FREE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            conversation_id.to_string(),
            super::free_gate::is_free_openrouter(model),
        );
}

/// `None` before the chat's first reply.
pub fn answers_free(conversation_id: &str) -> Option<bool> {
    let chats = ANSWERED_FREE.lock().unwrap_or_else(|e| e.into_inner());
    chats.get(conversation_id).copied()
}

/// Grok answers on the person's plan, not on a key that bills each request.
pub(crate) fn on_xai_plan(config_dir: &Path) -> bool {
    snapshot(config_dir).0.entitlement.credential
        == nyx_core::model_registry::entitlement::Credential::Plan
}

/// xAI couldn't answer for a reason another model could get past: it is down,
/// overloaded, rate limited or unreachable after the client's own retries. A
/// refused key, a cancel, a prompt too long for any model, or this computer
/// being offline is not an outage another cloud model fixes.
fn xai_outage(err: &ClientError) -> bool {
    err.is_retryable() || matches!(err, ClientError::IdleTimeout)
}

/// xAI can't take this turn: down, out of credit, or the sign-in / key was
/// refused. A provider you set up (or this computer's model) answers instead
/// of the turn failing, so a dead Grok credential never blocks chat when
/// something else can answer.
pub(crate) fn xai_cant_answer(err: &ClientError) -> bool {
    xai_outage(err)
        || matches!(
            err,
            ClientError::PaymentRequired { .. }
                | ClientError::Auth { .. }
                | ClientError::KeyOffer { .. }
        )
}

/// xAI failed in a way this computer's model can take over when no provider
/// stood in: outage, out of credit (402), refused sign-in / key, or offline refusal.
pub(crate) fn xai_falls_to_local(err: &ClientError) -> bool {
    xai_outage(err)
        || matches!(
            err,
            ClientError::PaymentRequired { .. }
                | ClientError::Auth { .. }
                | ClientError::KeyOffer { .. }
        )
        || matches!(
            err,
            ClientError::Transport(m) if nyx_core::offline::is_refusal(m)
        )
}

/// A provider you added failed in a way another route can get past: a limit
/// (429), out of credit (402), a server fault (5xx), a refused key, a dropped
/// stream or the wire itself. A refusal about the prompt, a prompt too long
/// for the next model too, a cancel, or this computer being offline is not
/// one: the next route would hit the same wall.
pub(crate) fn provider_fallible(err: &ClientError) -> bool {
    if err.is_context_length() {
        return false;
    }
    matches!(
        err,
        ClientError::RateLimited { .. }
            | ClientError::FreeModelBusy { .. }
            | ClientError::FreePool(FreeStop::Busy { .. })
            | ClientError::PaymentRequired { .. }
            | ClientError::Server { .. }
            | ClientError::Auth { .. }
            | ClientError::KeyOffer { .. }
            | ClientError::Disconnect
            | ClientError::IdleTimeout
    ) || matches!(err, ClientError::Transport(m) if !nyx_core::offline::is_refusal(m))
        // OpenRouter's own account settings left this model no endpoint: the
        // next route can take the turn, so the raw notice never ends a chat.
        || policy_refused(err)
        || no_endpoint(err)
}

/// OpenRouter refused this model under the account's privacy settings.
pub(crate) fn policy_refused(err: &ClientError) -> bool {
    matches!(err, ClientError::Protocol(m) if m == super::providers::POLICY_REFUSED)
}

/// OpenRouter has no endpoint that can take this model's request.
pub(crate) fn no_endpoint(err: &ClientError) -> bool {
    matches!(err, ClientError::Protocol(m) if m == super::providers::NO_ENDPOINT)
}

/// The failover pool of OpenRouter's free models.
const OPENROUTER_FREE_POOL: &str = "openrouter:free";
/// Cooling key for the free models that may train on prompts: the account's
/// privacy setting refuses them all alike.
const FREE_TRAINING_POOL: &str = "openrouter:free:training";

/// The pool a failover hop stays inside: OpenRouter `:free`, one paid
/// provider, xAI, or this computer.
pub(crate) fn failover_pool(model: &str) -> String {
    if super::local::is_local(model) {
        "local".into()
    } else if super::providers::is_free_model(model) {
        OPENROUTER_FREE_POOL.into()
    } else if let Some((provider, _)) = split_provider_model(model) {
        provider.to_ascii_lowercase()
    } else {
        "xai".into()
    }
}

/// Leave this failing pool now: a privacy refusal of a free model that may
/// train on prompts, or two hops already spent on `handoff:error` /
/// `handoff:limit` / `handoff:free_cap` inside it.
pub(crate) fn leave_failing_pool(err: &ClientError, model: &str, same_pool_tries: usize) -> bool {
    if policy_refused(err) && may_train(model) || matches!(err, ClientError::FreePool(_)) {
        return true;
    }
    // Another free model's provider may be idle; the step's own retry count
    // ends the search.
    if matches!(err, ClientError::FreeModelBusy { .. }) {
        return false;
    }
    matches!(
        super::handoff::stop_rule(err),
        "handoff:error" | "handoff:limit" | "handoff:free_cap"
    ) && same_pool_tries >= 2
}

/// How many models in `tried` share `model`'s failover pool.
pub(crate) fn same_pool_tries(tried: &[String], model: &str) -> usize {
    let pool = failover_pool(model);
    tried.iter().filter(|m| failover_pool(m) == pool).count()
}

/// Retry pick that ignores added providers, so a hop leaving OpenRouter
/// `:free` can land on xAI when light chat would otherwise stay in that pool.
pub(crate) fn decide_retry_off_providers(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
) -> Decision {
    let mut off = *call;
    off.providers = false;
    decide_retry(config_dir, &off, now_ms)
}

/// Same as [`decide_retry_off_providers`] for the non-stream path, which
/// re-picks with [`decide`].
pub(crate) fn decide_off_providers(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
) -> Decision {
    let mut off = *call;
    off.providers = false;
    decide(config_dir, &off, now_ms)
}

/// The provider model you set up that takes a turn xAI couldn't: its key and a
/// grant for this call's data, it fits the turn (tools, images, context), it
/// passes Auto's own pick filter ([`super::providers::auto_pickable`]: listed
/// price under your $/M ceiling, text out, reasoning on a reasoning lane, no
/// router), and it ranks best for the class. A provider that has been busy
/// (429) or much slower than the others lately ranks after a healthy one
/// ([`health::lagging_providers`]); within each, Grok on a provider goes
/// first, so the reply keeps its voice. `None` when no provider you added can
/// take it.
pub(crate) fn outage_stand_in(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
) -> Option<String> {
    outage_stand_in_among(config_dir, call, now_ms, |_| true)
}

/// Whether a free cloud model may answer without the person picking one.
fn free_may_answer(config_dir: &Path) -> bool {
    super::cost_aware::enabled(config_dir) || super::free_roster::on(config_dir)
}

/// A free model that may train on what it is sent.
fn trains_on_it(id: &str) -> bool {
    super::free_roster::free_wire(id).is_some_and(|w| !super::cost_aware::keeps_quiet(w))
}

/// [`outage_stand_in`] among the models `may` lets through.
pub(crate) fn outage_stand_in_among(
    config_dir: &Path,
    call: &RouteCall<'_>,
    now_ms: u64,
    may: impl Fn(&str) -> bool,
) -> Option<String> {
    let providers =
        super::providers::usable(config_dir, super::providers::call_data(call.sensitive));
    let chatgpt_plan = call.providers
        && crate::chatgpt_plan::usable(config_dir, super::providers::call_data(call.sensitive));
    if providers.is_empty() && !chatgpt_plan {
        return None;
    }
    let (reg, profiles) = snapshot(config_dir);
    let reg = free_only(config_dir, reg);
    // An account known to have no credit is never sent a paid request.
    let openrouter_pays = super::quota::standing(config_dir, now_ms)
        .openrouter
        .permits(false);
    let free_ok = free_may_answer(config_dir);
    let unpaid = |id: &str| {
        split_provider_model(id).is_some_and(|(p, m)| {
            p == super::providers::openrouter::ID && !super::providers::is_free_model(m)
        })
    };
    let user_bench = super::user_bench::load(config_dir);
    let spend = Spend {
        providers,
        chatgpt_plan,
        ..Spend::default()
    };
    let fit = super::policy::Fit {
        needs_image: call.needs_image,
        needs_tools: call.needs_tools,
        ctx_tokens: call.ctx_tokens,
        grok_build: false,
    };
    let need = super::providers::PickNeed {
        tools: call.needs_tools,
        reasoning: super::lane_needs_reasoning(call.class),
        ctx_tokens: call.ctx_tokens,
    };
    let pool: Vec<&str> = reg
        .models
        .iter()
        .filter(|(id, r)| {
            !super::is_multi_agent(id)
                && may(id)
                && (openrouter_pays || !unpaid(id))
                && !(call.private() && trains_on_it(id))
                && (free_ok || !super::providers::is_free_model(id))
                && r.meta
                    .card
                    .gone_since
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                && !user_bench.matches_model(id)
                && !cooling(config_dir, id, now_ms)
                && (super::policy::is_new_provider(&reg, id)
                    || (chatgpt_plan && crate::chatgpt_plan::is_model(id)))
                && super::policy::fits(&reg, &profiles, id, fit, &spend, now_ms)
                && (crate::chatgpt_plan::is_model(id)
                    || super::providers::auto_pickable(id, &r.meta, &need))
        })
        .map(|(id, _)| id.as_str())
        .collect();
    let table = load_table(config_dir);
    let mut ranked =
        super::policy::rank(call.class, &pool, &table, &reg, call.model, call.ctx_tokens);
    let lagging = health::lagging_providers(&health::provider_healths(&reg, now_ms));
    // Rule 918.6: no primary provider bias among healthy candidates.
    ranked.sort_by_key(|m| split_provider_model(m).is_some_and(|(p, _)| lagging.contains(p)));
    ranked.into_iter().next()
}

/// Write the route span and the health line for one call. Never fails the call.
/// `call.effort` is what was sent.
pub fn route_log(
    config_dir: &Path,
    call: &RouteCall<'_>,
    decision: &Decision,
    done: &RouteDone,
) -> RouteRecord {
    let _total = timing::lap("route:log");
    let now = nyx_core::now_ms();
    let mut rec = timing::time("route:log_record", || {
        route_record(config_dir, call, decision, done)
    });
    // The request this call sent may have rewritten its cached prefix.
    // The chat path names its conversation in `session`, the router's own
    // calls in `episode`.
    rec.prefix_break = crate::prefix_guard::take_staged(call.session)
        .or_else(|| crate::prefix_guard::take_staged(call.episode))
        .as_ref()
        .map(super::log::BreakNote::from);
    // Failover PR 7: the switches this call made, stashed as they happened.
    rec.handoffs = super::handoff::take_stashed(call.session);
    if rec.handoffs.is_empty() && !call.episode.is_empty() {
        rec.handoffs = super::handoff::take_stashed(call.episode);
    }
    // Switch cost + local runtime: load ms and reply timings stashed by the
    // sidecar / llama-server path; placement from the running launch.
    let load_ms = super::log::take_load_ms();
    let tokens = rec.outcome.as_ref().map(|o| o.tokens).unwrap_or_default();
    let reason = super::log::switch_reason(rec.prefix_break.as_ref(), &rec.handoffs, &rec.rule_ids);
    rec.switch = super::log::switch_cost(rec.prev.as_ref(), &rec.used, &tokens, load_ms, &reason);
    if decision.on_device() || super::local::is_local(&rec.used.model) {
        let (ctx, ngl, n_cpu_moe, kv, backend) = super::local_sidecar::loaded()
            .and_then(|l| l.launch)
            .map(|a| {
                let kv = match a.kv {
                    super::local_autoconfig::KvType::Q8 => "q8_0",
                    super::local_autoconfig::KvType::Q8kQ4v => "q8k_q4v",
                    super::local_autoconfig::KvType::Q4 => "q4_0",
                };
                (
                    Some(a.ctx),
                    Some(a.ngl),
                    a.n_cpu_moe,
                    kv.to_string(),
                    a.backend.label().to_string(),
                )
            })
            .unwrap_or_default();
        let timings = super::log::take_reply_timings().unwrap_or(serde_json::Value::Null);
        rec.local = super::log::local_from_timings(&timings, ctx, ngl, n_cpu_moe, &kv, &backend);
    } else {
        // Drop any leftover timings from a prior local call on this thread.
        let _ = super::log::take_reply_timings();
    }
    let key = episode_key(call);
    let ttft_ms = super::local_metrics::take_last_ttft_ms();
    if !key.is_empty() {
        let class = class_row(call.class).map(|r| r.class).unwrap_or(call.class);
        ladder::finish(key, class, done.ok);
        if class == super::ask::CHAT_CLASS {
            let turn = call_turn(call);
            if !call.sensitive {
                super::knn::note_done(key, turn, done.ok, done.cancelled);
            }
            if !rec.handoffs.is_empty() {
                super::bandit::note_handoff(key, turn);
            }
            super::bandit::note_call(key, turn, &rec.used, done);
        }
    }
    // This crate's own tests drive fake clients with made-up model ids: only a
    // test that pinned a scratch config folder gets the span and health lines.
    if cfg!(test) && !crate::perm::config_pinned() {
        return rec;
    }
    if !key.is_empty() && !done.cancelled && !decision.route.no_route {
        // D13: the chat's cache hit rate, switches and escalations. Counts only.
        let new_turn = super::telemetry::opens_turn(call, decision);
        let counted = timing::time("route:log_session", || {
            super::session_metrics::note_turn_call(
                config_dir,
                key,
                &super::session_metrics::CallFacts {
                    model: &rec.used.model,
                    rule_ids: &rec.rule_ids,
                    prompt_tokens: done.usage.input_tokens,
                    cached_tokens: done.usage.cached_tokens,
                    ok: done.ok,
                    reuncached_tokens: rec
                        .switch
                        .as_ref()
                        .map(|s| s.reuncached_tokens)
                        .unwrap_or(0),
                    load_ms: rec.switch.as_ref().map(|s| s.load_ms).unwrap_or(0),
                },
                new_turn,
                now,
            )
        });
        rec.turn = super::telemetry::turn_detail(config_dir, call, &rec, decision, done, counted);
        // Frontier usage meter: local vs frontier turns for Home and training.
        let project = super::frontier_usage::project_for_session(call.session, call.episode);
        let cost_usd = if done.usage.cost_in_usd_ticks > 0 {
            done.usage.cost_in_usd_ticks as f64 / TICKS_PER_USD
        } else {
            rec.outcome.as_ref().map(|o| o.cost_usd).unwrap_or(0.0)
        };
        let event = super::frontier_usage::event_from(&rec, &project, now, cost_usd);
        timing::time("route:log_frontier", || {
            super::frontier_usage::note(config_dir, &event)
        });
        let was_warm =
            (decision.on_device() || super::local::is_local(&rec.used.model)) && load_ms == 0;
        let _ = super::telemetry::record_turn(
            config_dir, call, &rec, decision, done, ttft_ms, was_warm, now,
        );
        // Failover PR 5: what the call wrote and whether a free or on-device
        // model carried it, for the turn's mid-flight size upgrade.
        if done.ok {
            super::sizing::note_served(
                &sizing_key(call),
                call_turn(call),
                done.usage.output_tokens,
                super::local::is_local(&rec.used.model)
                    || super::providers::is_free_model(&rec.used.model),
            );
        }
    }
    let args = serde_json::json!({
        "provider": rec.used.provider,
        "model": rec.used.model,
        "effort": rec.used.effort.clone().unwrap_or_default(),
    })
    .to_string();
    let result = match (done.ok, done.cancelled) {
        (true, _) => "ok",
        (false, true) if call.provider == PROVIDER_GROK_BUILD => "sent",
        (false, true) => "cancelled",
        (false, false) => "error",
    };
    let mut span = Span::soft_allow(
        MODEL_TRACE,
        MODEL_TOOL,
        &args,
        result,
        "",
        AccessMode::Supervised,
        &rec.used.provider,
    )
    .from_origin(current_origin())
    .on_path("model");
    span.access = String::new();
    span.episode = call.episode.to_string();
    if done.ok {
        let u = &done.usage;
        span.usage = Some(ModelUsage {
            input_tokens: u.input_tokens,
            cached_tokens: u.cached_tokens,
            output_tokens: u.output_tokens,
            reasoning_tokens: u.reasoning_tokens,
            cost_in_usd_ticks: u.cost_in_usd_ticks,
        });
    }
    rec.span_id = span.span_ref();
    span.route = Some(Box::new(rec.clone()));
    let _ = timing::time("route:log_span", || append_span(config_dir, &span));
    if let Some(obs) = observation(call, done, now) {
        let _ = timing::time("route:log_health", || append_observation(config_dir, &obs));
    }
    rec
}

thread_local! {
    static CLASS: std::cell::Cell<&'static str> = const { std::cell::Cell::new(DEFAULT_CLASS) };
}

/// The class a chat-loop call logs when no [`ClassScope`] is open.
pub const DEFAULT_CLASS: &str = "chat:default";

/// Names the route class for chat-loop calls made on this thread (an eval run,
/// say), like `OriginScope` does for origin. Restores the old class on drop.
pub struct ClassScope {
    prev: &'static str,
}

impl ClassScope {
    pub fn enter(class: &'static str) -> Self {
        Self {
            prev: CLASS.with(|c| c.replace(class)),
        }
    }
}

impl Drop for ClassScope {
    fn drop(&mut self) {
        CLASS.with(|c| c.set(self.prev));
    }
}

pub fn current_class() -> &'static str {
    CLASS.with(std::cell::Cell::get)
}

thread_local! {
    static STEP_ON_DEVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CLIENT_ON_DEVICE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The newest model step on this thread ran on this computer's model, so
/// the tools it called (a picture, say) run here too.
pub fn step_on_device() -> bool {
    STEP_ON_DEVICE.with(std::cell::Cell::get)
}

/// Restores [`step_on_device`] on this thread when dropped, unless kept.
pub(crate) struct StepOnDeviceScope {
    prev: bool,
    prev_client: bool,
    restore: bool,
}

impl StepOnDeviceScope {
    /// Sets [`step_on_device`] to `on` and restores the previous value on drop.
    pub(crate) fn enter(on: bool) -> Self {
        Self {
            prev: STEP_ON_DEVICE.with(|s| s.replace(on)),
            prev_client: CLIENT_ON_DEVICE.with(|c| c.replace(false)),
            restore: true,
        }
    }

    /// Saves the current [`step_on_device`] value without changing it and
    /// restores it on drop.
    pub(crate) fn preserve() -> Self {
        Self {
            prev: STEP_ON_DEVICE.with(std::cell::Cell::get),
            prev_client: CLIENT_ON_DEVICE.with(std::cell::Cell::get),
            restore: true,
        }
    }

    /// Marks a direct on-device `ModelClient::stream` step (such as the live
    /// eval's `LocalClient`) so both direct callers and `stream_routed_for_turn`
    /// keep the mark after `stream` returns when [`Self::keep`] is called.
    /// Errors, cancellations, and unwinds drop the guard and restore prior state.
    pub(crate) fn enter_local_client() -> Self {
        Self {
            prev: STEP_ON_DEVICE.with(|s| s.replace(true)),
            prev_client: CLIENT_ON_DEVICE.with(|c| c.replace(true)),
            restore: true,
        }
    }

    /// Keeps the current mark after this scope ends (used when a local
    /// client call succeeds and the loop must read the mark after return).
    pub(crate) fn keep(mut self) {
        self.restore = false;
    }
}

impl Drop for StepOnDeviceScope {
    fn drop(&mut self) {
        if self.restore {
            STEP_ON_DEVICE.with(|s| s.set(self.prev));
            CLIENT_ON_DEVICE.with(|c| c.set(self.prev_client));
        }
    }
}

/// Pins [`step_on_device`] on this thread until dropped.
#[cfg(test)]
pub(crate) struct StepOnDeviceForTests(bool);

#[cfg(test)]
impl StepOnDeviceForTests {
    pub(crate) fn set(on: bool) -> Self {
        Self(STEP_ON_DEVICE.with(|s| s.replace(on)))
    }
}

#[cfg(test)]
impl Drop for StepOnDeviceForTests {
    fn drop(&mut self) {
        STEP_ON_DEVICE.with(|s| s.set(self.0));
    }
}

#[cfg(test)]
thread_local! {
    static FORCE_SCHEMA_CHECK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The loop's schema check, pinned on for a test that keeps the scripted
/// client. A `local:` model id would send the turn to the sidecar instead.
#[cfg(test)]
pub(crate) fn schema_check_forced() -> bool {
    FORCE_SCHEMA_CHECK.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(crate) struct ForceSchemaCheck(bool);

#[cfg(test)]
impl ForceSchemaCheck {
    pub(crate) fn on() -> Self {
        Self(FORCE_SCHEMA_CHECK.with(|c| c.replace(true)))
    }
}

#[cfg(test)]
impl Drop for ForceSchemaCheck {
    fn drop(&mut self) {
        FORCE_SCHEMA_CHECK.with(|c| c.set(self.0));
    }
}

thread_local! {
    static EFFORT_FLOOR: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Holds this thread's steps at or above one effort rung until dropped: a
/// work order's helper on its second rung. A step sent with no effort (a
/// model with no effort menu) stays without one.
pub struct EffortFloor {
    prev: Option<&'static str>,
}

impl EffortFloor {
    pub fn enter(floor: &'static str) -> Self {
        Self {
            prev: EFFORT_FLOOR.with(|f| f.replace(Some(floor))),
        }
    }
}

impl Drop for EffortFloor {
    fn drop(&mut self) {
        EFFORT_FLOOR.with(|f| f.set(self.prev));
    }
}

fn floored(effort: Option<String>) -> Option<String> {
    let rung = |e: &str| {
        nyx_core::model_registry::EFFORT_LADDER
            .iter()
            .position(|x| *x == e)
    };
    match (effort, EFFORT_FLOOR.with(std::cell::Cell::get)) {
        (Some(e), Some(floor)) if rung(&e) < rung(floor) => Some(floor.to_string()),
        (effort, _) => effort,
    }
}

thread_local! {
    static HELPER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// When set, whether the helper's work order fits the local worker.
    static WORKER_ADMITS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Marks this thread's calls as a helper's (a subagent's) until dropped,
/// so routing can keep helpers off a free route that is nearly spent.
pub struct HelperScope {
    prev: bool,
    prev_admits: Option<bool>,
}

impl HelperScope {
    pub fn enter() -> Self {
        Self::enter_with(None)
    }

    /// `admits` is whether a work order may run on the local worker (`None`
    /// when there is no order).
    pub fn enter_with(admits: Option<bool>) -> Self {
        Self {
            prev: HELPER.with(|h| h.replace(true)),
            prev_admits: WORKER_ADMITS.with(|a| a.replace(admits)),
        }
    }
}

impl Drop for HelperScope {
    fn drop(&mut self) {
        HELPER.with(|h| h.set(self.prev));
        WORKER_ADMITS.with(|a| a.set(self.prev_admits));
    }
}

/// This thread is running a helper's calls.
pub fn in_helper() -> bool {
    HELPER.with(std::cell::Cell::get)
}

/// Whether the helper's order fits the local worker (`None` when unknown).
pub fn worker_order_admits() -> Option<bool> {
    WORKER_ADMITS.with(std::cell::Cell::get)
}

/// The model, effort and reason a step was sent with, for a helper's row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RouteSeen {
    pub model: String,
    /// Empty when the step sent no effort.
    pub effort: String,
    /// The route's reason sentence ("balanced · High: a multi-file change.").
    pub why: String,
}

type RouteSink = Box<dyn Fn(&RouteSeen)>;

thread_local! {
    static ROUTE_WATCH: std::cell::RefCell<Option<RouteSink>> = const { std::cell::RefCell::new(None) };
}

/// Hears each step this thread sends until dropped, so a helper's row can
/// say which model and effort the router gave it, and why.
pub struct RouteWatch {
    prev: Option<RouteSink>,
}

impl RouteWatch {
    pub fn enter(sink: RouteSink) -> Self {
        Self {
            prev: ROUTE_WATCH.with(|w| w.replace(Some(sink))),
        }
    }
}

impl Drop for RouteWatch {
    fn drop(&mut self) {
        let prev = self.prev.take();
        ROUTE_WATCH.with(|w| *w.borrow_mut() = prev);
    }
}

/// Tells this thread's [`RouteWatch`], if any, what a step was sent with.
pub fn tell_route(seen: &RouteSeen) {
    ROUTE_WATCH.with(|w| {
        if let Some(sink) = w.borrow().as_ref() {
            sink(seen);
        }
    });
}

/// Note where `conversation_id`'s step runs, for the voice: the app's own
/// background calls and a helper's steps leave the chat's record alone.
fn note_here(class: &str, conversation_id: &str, here: bool, must_stay: bool) {
    if !class.trim().starts_with("background:") && !in_helper() {
        super::local_live::note_step_here(conversation_id, here, must_stay);
        if !here {
            crate::local_harness::left_device(conversation_id);
        }
    }
}

/// The newest user text in a request (difficulty only; never stored), without
/// the `<cabin-volatile>` notes, so style or playbook words never steer routing.
/// Messages the app itself writes in the user's place (a cabin note, a
/// background notice, the ledger, standing rules, a compaction summary) are
/// skipped: they arrive mid-run, and reading one as the ask made the router
/// treat it as a new turn and move the effort mid-run.
pub(crate) fn last_user_text(input: &[InputItem]) -> (String, bool) {
    for item in input.iter().rev() {
        let InputItem::Message { role, content } = item else {
            continue;
        };
        if role != "user" {
            continue;
        }
        let mut image = false;
        let mut text = String::new();
        for part in content {
            match part {
                ContentPart::InputText(t) => text.push_str(t),
                ContentPart::InputImage(_) => image = true,
            }
        }
        let text = crate::prefix_cache::visible_user_text(&text).to_string();
        if app_written(&text) {
            continue;
        }
        return (text, image);
    }
    (String::new(), false)
}

/// Pictures in the newest ask, the message [`last_user_text`] reads.
fn last_user_images(input: &[InputItem]) -> u32 {
    input
        .iter()
        .rev()
        .find_map(|item| match item {
            InputItem::Message { role, content }
                if role == "user"
                    && last_user_text(std::slice::from_ref(item)) != (String::new(), false) =>
            {
                let pictures = content
                    .iter()
                    .filter(|part| matches!(part, ContentPart::InputImage(_)));
                Some(pictures.count() as u32)
            }
            _ => None,
        })
        .unwrap_or(0)
}

/// A frontier model is signed in and reachable for `session`'s turn, which
/// nothing keeps on this computer.
pub(crate) fn frontier_ready(config_dir: &Path, session: &str, history: &[InputItem]) -> bool {
    cloud_takes_over(config_dir, session, history, false)
}

/// Whether a paid model can take over from a free one ([`frontier_ready`]).
pub(crate) fn paid_ready(config_dir: &Path, session: &str, history: &[InputItem]) -> bool {
    cloud_takes_over(config_dir, session, history, true)
}

fn cloud_takes_over(config_dir: &Path, session: &str, history: &[InputItem], paid: bool) -> bool {
    if super::escalate::local_only(config_dir, session)
        || super::action_escalate::stay_local_from_history(history)
        || super::refusal_retry::held(session)
        || super::adult::ask_explicit(history)
        || super::adult::ask_refusal_prone(history)
        || super::adult::voice_on(history)
        || super::connectivity::state().prefer_local()
        || super::voice_route::active_reply_pref(config_dir).is_some()
    {
        return false;
    }
    let now_ms = nyx_core::now_ms();
    let avail = super::online_availability::snapshot(config_dir, now_ms);
    if paid {
        if !avail.any_paid_available(now_ms) {
            return false;
        }
    } else if !avail.any_available(now_ms) {
        return false;
    }
    let (reg, profiles) = snapshot(config_dir);
    let mut reg = paced(config_dir, reg, now_ms);
    if paid {
        let account = super::quota::standing(config_dir, now_ms).openrouter;
        reg = paid_view(&reg, openrouter_paid(&account));
    }
    let user_bench = super::user_bench::load(config_dir);
    let cloud_ids: Vec<&str> = reg
        .models
        .keys()
        .map(String::as_str)
        .filter(|id| !super::local::is_local_model(&reg, id) && !user_bench.matches_model(id))
        .collect();
    let data = super::providers::call_data(false);
    let spend = Spend {
        providers: super::providers::usable(config_dir, data),
        chatgpt_plan: crate::chatgpt_plan::usable(config_dir, data),
        ..Spend::default()
    };
    super::cloud_reachable(&reg, &profiles, false, &spend, &cloud_ids, now_ms)
}

/// A user-role message the app wrote, not the person.
fn app_written(text: &str) -> bool {
    const TAGS: [&str; 6] = [
        "<cabin-note>",
        "<background-notice>",
        "<harness_ledger>",
        "<standing_rules>",
        "<conversation_summary>",
        "This session is being continued",
    ];
    let t = text.trim_start();
    TAGS.iter().any(|tag| t.starts_with(tag))
}

/// Whether this computer's model can take a turn an online model refused:
/// the same guards the outage fallback to the local model uses (local not
/// benched, no game holding it, chat able to sit beside the Code model).
pub(crate) fn refusal_local_room(
    dir: &Path,
    class: &str,
    session: &str,
    code_local_only: bool,
    user_bench: &super::user_bench::UserBench,
) -> super::refusal_retry::LocalRoom {
    use super::refusal_retry::LocalRoom;
    if !super::local::available() {
        return LocalRoom::Missing;
    }
    if user_bench.blocks_local()
        || (super::auto_route::is_active(code_local_only) && super::gaming::is_active())
    {
        return LocalRoom::Blocked;
    }
    if is_chat_surface(
        class,
        session,
        "",
        code_local_only,
        super::voice_route::active_reply_pref(dir),
        super::voice_route::session_active(),
    ) && super::local_sidecar::code_holds_sidecar()
        && !super::local_resident::can_fit_chat_beside_code(dir)
    {
        return LocalRoom::Blocked;
    }
    LocalRoom::Ready
}

/// Rule id on a step that runs here because an online model refused the task.
pub(crate) const REFUSAL_LOCAL_RULE: &str = "refusal:local_retry";

/// What a free model said before the step moved on to another lane.
struct Spare {
    /// The whole answer, when it was only a weak one.
    turn: Option<TurnOutput>,
    /// What the chat showed of it.
    shown: String,
    model: String,
    effort: Option<String>,
    decision: Decision,
}

/// An online refusal [`stream_routed`] is answering again on this computer's
/// model: kept so a failed local answer still ends the turn on the refusal,
/// as the chat showed it, and logged against the route that refused.
struct Refused {
    err: ClientError,
    /// Its text already showed.
    streamed: bool,
    /// The reply guard that held its text.
    guard: nyx_core::adult_guard::ReplyGuard,
    /// The online model that refused, and whether it is a provider's.
    model: String,
    on_provider: bool,
}

/// The single helper every native model call goes through: the router picks
/// the effort (for a listed class), the request is sent with it, and the route
/// record logs what was sent.
pub fn stream_routed(
    client: &dyn ModelClient,
    req: &ResponsesRequest,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
    class: &str,
) -> Result<TurnOutput, ClientError> {
    let dir = crate::perm::app_config_dir();
    let mut asked = false;
    let turn = crate::free_response_cache::reuse(&dir, class, req, cancel, || {
        asked = true;
        stream_routed_for_turn(client, req, cancel, sink, class, None, None)
    })?;
    if !asked {
        sink(StreamEvent::TextDelta(turn.text.clone()));
    }
    Ok(turn)
}

/// The native turn loop keeps this identity across tool steps, input
/// rewrapping, compactions, and retries. Other callers use the old hash.
pub(crate) fn stream_routed_for_turn(
    client: &dyn ModelClient,
    req: &ResponsesRequest,
    cancel: &CancelToken,
    sink: &mut dyn FnMut(StreamEvent),
    class: &str,
    turn_id: Option<u64>,
    hybrid_text: Option<&str>,
) -> Result<TurnOutput, ClientError> {
    let entered = std::time::Instant::now();
    crate::harness::replay::clear_last();
    let dir = crate::perm::app_config_dir();
    let _vision_helper = super::local_vision::HelperScope::bind(client, cancel);
    // Playbooks 8: a banned ask never leaves the computer, this turn or a later one.
    let mut sent = req.clone();
    super::adult::scrub(&mut sent.input);
    if let Some(held) = super::adult::held_reply(&sent.input) {
        sink(StreamEvent::TextDelta(held.text.clone()));
        return Ok(held);
    }
    // Round 3 item 37: no gameplay advice during a match that bars it.
    if let Some(held) = super::coaching::held_reply(class, &sent.input) {
        sink(StreamEvent::TextDelta(held.text.clone()));
        return Ok(held);
    }
    let (text, needs_image) = last_user_text(&sent.input);
    // Classify each user turn fresh: only an explicit newest ask or an active
    // 18+ voice keeps a chat turn local. Background work still checks the full
    // history so summaries never send explicit history online.
    let ask_adult =
        super::adult::ask_explicit(&sent.input) || super::adult::ask_refusal_prone(&sent.input);
    let must_stay = super::adult::voice_on(&sent.input);
    let background = class.trim().starts_with("background:");
    let turn_adult = if background {
        super::adult::explicit(&sent.input)
    } else {
        ask_adult || must_stay
    };
    let code_local_only = crate::code_panel::call_code_local_only(&req.conversation_id, "");
    let fixed_eval = crate::eval::live::fixed_wire_control();
    let mut call = RouteCall {
        provider: super::PROVIDER_XAI,
        class,
        model: &req.model,
        effort: req.effort.as_deref(),
        session: &req.conversation_id,
        turn_id,
        ctx_tokens: crate::compact::estimate_input_tokens(&req.input),
        text: &text,
        needs_image,
        images: last_user_images(&sent.input),
        guidance_tokens: super::local_fit::guidance_tokens(&req.input),
        request: Some(req),
        needs_tools: !req.tools.is_empty() || req.hosted_search,
        providers: true,
        adult: turn_adult,
        private_text: super::private_text::found(&sent.input),
        code_local_only,
        ..RouteCall::default()
    };
    let now = nyx_core::now_ms();
    let user_bench = super::user_bench::load(&dir);
    // "It tries again on your next message": a person's turn is the retry.
    super::local::retry_for_turn(class);
    super::free_gate::settle_day(&dir, cancel);
    let decision = decide(&dir, &call, now);
    // Casual chat with a local model never leaves, even if a later rule picked cloud.
    let decision = if decision.casual && !call.adult && !decision.paused() && !decision.on_device()
    {
        let mut held = decision;
        held.route.no_route = true;
        if !held.route.rule_ids.iter().any(|r| r == CASUAL_NEEDS_LOCAL) {
            held.route.rule_ids.push(CASUAL_NEEDS_LOCAL.into());
        }
        held
    } else {
        decision
    };
    #[cfg(test)]
    super::replay::note_decision(&decision);
    if decision.paused() {
        route_log(&dir, &call, &decision, &RouteDone::unseen());
        if decision
            .route
            .rule_ids
            .iter()
            .any(|r| r == "chat:code_holds_local")
        {
            let msg = super::CHAT_CODE_HOLDS_LOCAL_MSG.to_string();
            sink(StreamEvent::TextDelta(msg.clone()));
            return Ok(TurnOutput {
                text: msg,
                ..TurnOutput::default()
            });
        }
        return Err(decision.pause_error(&dir, now));
    }
    let effort = decision.send_effort(req.effort.as_deref());
    let mut on_device = decision.on_device();
    let dest = if on_device {
        nyx_core::adult_guard::Dest::Local
    } else if crate::chatgpt_plan::is_model(&decision.send_model(&req.model)) {
        nyx_core::adult_guard::Dest::OpenAi
    } else if decision.on_provider() {
        super::providers::dest(&dir, &decision.send_model(&req.model))
    } else {
        nyx_core::adult_guard::Dest::Xai
    };
    // 18+ asks and 18+ voices run on this computer's model only, never online.
    // A clean turn in a normal chat that had older explicit turns strips those
    // turns before going online so explicit content never leaves the machine
    // and the explicit flag never sticks to later turns.
    let mut forced_adult_local = false;
    if super::adult::to_local(&sent.input, dest) {
        let stripped = !background
            && !must_stay
            && !ask_adult
            && super::adult::leave_adult_out(&mut sent.input);
        if !stripped {
            match super::adult::no_local_notice() {
                None => {
                    if user_bench.blocks_local() {
                        return Err(ClientError::Protocol(
                            "Local models are benched. Unbench them in chat or Settings → AI models to answer on device."
                                .into(),
                        ));
                    }
                    on_device = true;
                    forced_adult_local = true;
                }
                Some(notice) => {
                    note_here(class, &req.conversation_id, false, must_stay);
                    let out = super::adult::notice_answer(class, &notice)?;
                    sink(StreamEvent::TextDelta(out.text.clone()));
                    return Ok(out);
                }
            }
        }
    }
    // Before the model call, so the reply's first spoken piece already uses
    // the right voice.
    note_here(class, &req.conversation_id, on_device, must_stay);
    let comparison = decision.comparison.clone();
    let mut active_decision = decision;
    if forced_adult_local {
        let rule = if ask_adult {
            "adult:local_only"
        } else {
            "adult:voice_local"
        };
        if !active_decision.route.rule_ids.iter().any(|r| r == rule) {
            active_decision.route.rule_ids.push(rule.into());
        }
        if ask_adult
            && !active_decision
                .route
                .rule_ids
                .iter()
                .any(|r| r == "auto:uncensored")
        {
            active_decision
                .route
                .rule_ids
                .push("auto:uncensored".into());
        }
    }
    let mut active_on_device = on_device;
    let mut active_on_provider = active_decision.on_provider() && !active_on_device;
    let mut active_model = if active_on_device && !active_decision.on_device() {
        super::local::live_tier().to_string()
    } else {
        active_decision.send_model(&req.model)
    };
    let mut active_effort = effort;
    if let Some((model, fixed_effort)) = &fixed_eval {
        if active_on_device || active_on_provider || call.adult {
            return Err(ClientError::Protocol(
                "fixed Grok eval control has no eligible Grok route".into(),
            ));
        }
        active_model.clone_from(model);
        active_effort.clone_from(fixed_effort);
    }
    // A task an online model refused stays on this computer's model for the
    // rest of the task (released when the top-level turn ends).
    let mut refusal_note_due = false;
    if fixed_eval.is_none()
        && !active_on_device
        && !background
        && super::refusal_retry::enabled()
        && super::refusal_retry::held(&req.conversation_id)
        && refusal_local_room(
            &dir,
            class,
            &req.conversation_id,
            code_local_only,
            &user_bench,
        ) == super::refusal_retry::LocalRoom::Ready
    {
        active_on_device = true;
        active_on_provider = false;
        active_model = super::local::live_tier().to_string();
        active_decision
            .route
            .rule_ids
            .push(REFUSAL_LOCAL_RULE.into());
        refusal_note_due = super::refusal_retry::take_note_due(&req.conversation_id);
        note_here(class, &req.conversation_id, true, must_stay);
    }
    // A local tier has no effort menu, so the router picks none for it; the
    // sidecar maps the turn's own effort onto what the model's template renders.
    sent.effort = if active_on_device {
        active_effort.clone().or_else(|| req.effort.clone())
    } else {
        active_effort.clone()
    };
    sent.model = active_model.clone();
    // On this computer's model with 18+ on, only the hard limits stay.
    if active_on_device {
        super::adult::unlock_local(&mut sent.input);
    }
    // Read-only preprocessing runs bounded warm local stages. The normal
    // online route and its egress gates still own every external request.
    let hybrid_text = hybrid_text.filter(|ask| *ask == text);
    let mut restore_hybrid = None;
    let mut hybrid_elapsed = None;
    let mut hybrid_rule = None;
    let mut hybrid_full_local = false;
    if let Some(ask) = hybrid_text
        && fixed_eval.is_none()
        && !active_on_device
        && !in_helper()
        && !turn_adult
        && !needs_image
        && !call.sensitive
        && !user_bench.blocks_local()
        && !active_decision.holdout
        && !active_decision
            .route
            .rule_ids
            .iter()
            .any(|rule| rule == "probation:canary")
        && is_chat_surface(
            class,
            &sent.conversation_id,
            "",
            code_local_only,
            super::voice_route::active_reply_pref(&dir),
            super::voice_route::session_active(),
        )
        && crate::code_guard::is_chat_only(&sent.conversation_id)
    {
        let hybrid_at = std::time::Instant::now();
        restore_hybrid = super::hybrid::summary::compress(&mut sent, cancel, ask);
        hybrid_elapsed = Some(hybrid_at.elapsed());
        hybrid_rule = restore_hybrid
            .as_ref()
            .map(super::hybrid::summary::Restore::rule);
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
    }
    // Model and effort show nowhere; only a turn that asks gets told, truthfully.
    let asks_route = super::ask::route_question(&text).any();
    let route_note = |model: &str, effort: Option<&str>, local: bool| {
        let name = local
            .then(|| super::local_sidecar::model_name(&dir))
            .flatten();
        super::ask::route_note(&super::identity::describe(model, name.as_deref()), effort)
    };
    // A turn that asks about the online models or a key gets the live
    // connection check, so the answer is the wire's, never a guess. It
    // rides under the route note (one write: a second would replace it).
    let connections = (!class.trim().starts_with("background:")
        && super::check::connection_question(&text))
    .then(|| {
        super::check::note(&super::check::report_for_turn(
            &dir,
            &req.conversation_id,
            &text,
            call.adult,
        ))
    });
    // A turn that asks why this computer's model isn't ready, or to check its
    // folder, gets the self-check's findings: the answer comes from the files,
    // never "I can't reach your files, check it yourself".
    let local_check = (!class.trim().starts_with("background:")
        && super::local_doctor::question(&text))
    .then(|| super::local_doctor::note(&super::local_doctor::diagnose(&dir)));
    let notes: Vec<String> = asks_route
        .then(|| route_note(&active_model, sent.effort.as_deref(), active_on_device))
        .into_iter()
        .chain(connections)
        .chain(local_check)
        .collect();
    if !notes.is_empty() {
        super::ask::add_route_note(&mut sent.input, &notes.join("\n"));
    }
    let started = std::time::Instant::now();
    timing::record("send:pre_request", started.duration_since(entered));
    let enter = timing::take_enter();
    if let Some(t) = enter {
        timing::record("send:enter_to_request", started.duration_since(t));
    }
    let mut first = false;
    let sink = &mut |ev: StreamEvent| {
        if !first {
            first = true;
            timing::record("send:first_token", entered.elapsed());
            if let Some(t) = enter {
                timing::record("send:enter_to_first_token", t.elapsed());
            }
        }
        sink(ev)
    };
    // Failover PR 7: a switch inside this call tells the chat one plain
    // line — why it moved, never which models. Background work stays silent,
    // like the loading note below, and so does small talk: the line is about
    // the app, not the chat, and it only helps while work is under way.
    let switch_line = |sink: &mut dyn FnMut(StreamEvent), err: &ClientError| {
        if !class.trim().starts_with("background:") && !super::intent::casual_turn(&text) {
            sink(StreamEvent::ReasoningDelta(
                super::handoff::chat_line(super::handoff::stop_rule(err)).into(),
            ));
        }
    };
    // Reply text passes the hard-limit check before the chat shows it.
    let mut reply = nyx_core::adult_guard::ReplyGuard::default();
    let allow_cross_provider_failover =
        super::voice_route::active_reply_pref(&dir).is_none() && !code_local_only;
    let mut failed_hops: Vec<(String, ClientError, Duration)> = Vec::new();
    let mut tried: Vec<String> = Vec::new();
    let mut last_fail_rule: Option<&'static str> = None;
    let mut emitted_fallback_msg = false;
    let mut short_retried = false;
    // This computer's model failed this step, so nothing sends it back here.
    let mut here_failed = false;
    // What a free model said before the step moved on, for when nobody else
    // answers.
    let mut spare: Option<Spare> = None;
    // The refusal this call is answering again here.
    let mut refused: Option<Refused> = None;
    let mut out = Err(ClientError::Protocol("no route".into()));
    let _step = super::free_gate::StepScope::enter();
    super::free_gate::note_placed(active_decision.placed.as_ref());
    let harmless = super::cost_aware::harmless(&text);
    let xai_plan = on_xai_plan(&dir);
    let mut capture = active_decision.capture.take();
    if let Some(c) = capture.as_mut() {
        c.sent_to(&active_model, active_on_device);
    }
    for attempt in 0..5 {
        if let Some(c) = capture.as_mut() {
            c.retries = attempt;
        }
        if active_on_device {
            if let Some(original) = restore_hybrid.take() {
                original.input(&mut sent.input);
                hybrid_full_local = true;
            }
            let reason = super::local_live::local_reason(
                &active_decision.route.rule_ids,
                last_fail_rule,
                forced_adult_local,
                ask_adult,
                must_stay,
            );
            super::local_live::note_route_reason(&req.conversation_id, reason);
            let mut codes = active_decision.route.rule_ids.clone();
            codes.extend(super::route_mode::mode_rules(
                super::route_mode::last_steer(&req.conversation_id),
            ));
            super::local_live::note_reason_code(
                &req.conversation_id,
                &super::route_mode::reason_code(&codes, true),
            );
            super::local_live::note_place(&req.conversation_id, "local");
            // Order 0.104: under-bar marker on the model badge, not a thread note.
            let under_bar = active_decision.route.rule_ids.iter().any(|r| {
                r == "code:local_only:heavy_under_bar"
                    || r == "code:local_only:heavy_weak"
                    || r == "code:local_only:heavy_stand_in"
            });
            super::local_live::note_under_bar(&req.conversation_id, under_bar);
            if !emitted_fallback_msg
                && !class.trim().starts_with("background:")
                && super::local::fallback_active()
            {
                sink(StreamEvent::ReasoningDelta(
                    super::local::LOCAL_FALLBACK_MSG.into(),
                ));
            }
            // The one quiet line a refused task shows: which local model
            // answers it. It stands in for the loading note.
            if refusal_note_due {
                sink(StreamEvent::ReasoningDelta(
                    super::refusal_retry::note(
                        super::refusal_retry::local_model_name(&dir).as_deref(),
                    )
                    .into(),
                ));
            }
            let mut fleet_streamed = false;
            let mut thought_streamed = false;
            // The refusal still on screen: it leaves as this computer's first
            // words show, so they neither follow it nor go with it.
            let mut drop_refusal = refused.as_ref().is_some_and(|r| r.streamed);
            // Light chat on a loaded heavy home must still be free to step
            // down to the small warm model (start-light-work-up).
            let step_out =
                super::local::serve_request_streaming(class, &sent, cancel, &mut |ev| match ev {
                    None => {
                        if !class.trim().starts_with("background:") && !refusal_note_due {
                            sink(StreamEvent::ReasoningDelta(
                                super::local_live::loading_note(Some(reason)).into(),
                            ));
                        }
                    }
                    Some(ev) => {
                        fleet_streamed |= matches!(ev, StreamEvent::TextDelta(_));
                        thought_streamed |= matches!(ev, StreamEvent::ReasoningDelta(_));
                        super::adult::guard(
                            &mut reply,
                            &mut |ev| {
                                if matches!(ev, StreamEvent::TextDelta(_))
                                    && std::mem::take(&mut drop_refusal)
                                {
                                    sink(StreamEvent::DraftDropped);
                                }
                                sink(ev);
                            },
                            ev,
                        );
                    }
                });
            if let Some(c) = capture.as_mut() {
                c.tried_local(&active_model);
            }
            let step_out = match (step_out, refused.take()) {
                // The local model answered without showing a word yet: the
                // refusal's text leaves the chat now.
                (Ok(turn), Some(_)) => {
                    if drop_refusal {
                        sink(StreamEvent::DraftDropped);
                    }
                    Ok(turn)
                }
                // It couldn't: the turn ends on the refusal, as the chat showed
                // it, logged against the online model that refused; the local
                // error is logged against the local model.
                (Err(e), Some(r)) if !matches!(e, ClientError::Cancelled) => {
                    failed_hops.push((active_model.clone(), e, started.elapsed()));
                    if r.streamed && !drop_refusal {
                        // It broke off after its first words: they make way
                        // for the refusal again.
                        sink(StreamEvent::DraftDropped);
                        reply = nyx_core::adult_guard::ReplyGuard::default();
                        let text = StreamEvent::TextDelta(r.guard.shown());
                        super::adult::guard(&mut reply, &mut *sink, text);
                    } else {
                        reply = r.guard;
                    }
                    active_model = r.model;
                    active_on_device = false;
                    active_on_provider = r.on_provider;
                    Err(r.err)
                }
                (step_out, _) => step_out,
            };
            if let Err(err) = step_out {
                let fleet = active_model == super::local::FLEET_GPU_ROUTE_ID;
                let may_leave = !forced_adult_local
                    && !must_stay
                    && !active_decision.casual
                    && allow_cross_provider_failover
                    && fixed_eval.is_none()
                    && active_decision
                        .placed
                        .as_ref()
                        .is_some_and(super::cost_aware::Placed::may_leave_here);
                if (fleet || may_leave || active_decision.casual)
                    && !matches!(err, ClientError::Cancelled)
                    && attempt < 4
                {
                    here_failed |= !fleet;
                    if fleet_streamed {
                        spare = Some(Spare {
                            turn: None,
                            shown: reply.shown(),
                            model: active_model.clone(),
                            effort: active_effort.clone(),
                            decision: active_decision.clone(),
                        });
                    }
                    if fleet_streamed || !reply.shown().trim().is_empty() {
                        sink(StreamEvent::DraftDropped);
                        reply = nyx_core::adult_guard::ReplyGuard::default();
                    }
                    let retry_now = nyx_core::now_ms();
                    let next_dec = decide_retry(&dir, &call, retry_now);
                    let cand_model = next_dec.send_model(&req.model);
                    let cand_local = next_dec.on_device();
                    let cand_provider = next_dec.on_provider() && !cand_local;
                    let cand_dest = if cand_local {
                        nyx_core::adult_guard::Dest::Local
                    } else if cand_provider {
                        super::providers::dest(&dir, &cand_model)
                    } else {
                        nyx_core::adult_guard::Dest::Xai
                    };
                    let offline_now = nyx_core::offline::enabled()
                        || matches!(
                            super::connectivity::state(),
                            super::connectivity::NetState::Offline
                        );
                    let dec_ok = !next_dec.paused()
                        && !(cand_local && here_failed)
                        && !user_bench.matches_model(&cand_model)
                        && cand_model != active_model
                        && (cand_local || !active_decision.casual)
                        && (cand_local
                            || (!offline_now && !super::adult::to_local(&sent.input, cand_dest)));
                    let next = if dec_ok {
                        Some((
                            cand_model,
                            next_dec.send_effort(req.effort.as_deref()),
                            cand_local,
                            cand_provider,
                            Some(next_dec),
                        ))
                    } else if !offline_now
                        && !must_stay
                        && !active_decision.casual
                        && allow_cross_provider_failover
                    {
                        outage_stand_in(&dir, &call, retry_now)
                            .filter(|m| {
                                !tried.contains(m)
                                    && !user_bench.matches_model(m)
                                    && !super::adult::to_local(
                                        &sent.input,
                                        super::providers::dest(&dir, m),
                                    )
                            })
                            .map(|stand_in| (stand_in, active_effort.clone(), false, true, None))
                    } else {
                        None
                    }
                    .or_else(|| {
                        (fleet
                            && !user_bench.blocks_local()
                            && super::local::on_device_installed_ready())
                        .then(|| {
                            (
                                super::local::live_tier().to_string(),
                                sent.effort.clone(),
                                true,
                                false,
                                None,
                            )
                        })
                    });
                    if let Some((
                        next_model,
                        next_effort,
                        next_on_device,
                        next_on_provider,
                        next_dec,
                    )) = next
                    {
                        super::handoff::note_switch(
                            &req.conversation_id,
                            &active_model,
                            &next_model,
                            &err,
                        );
                        last_fail_rule = Some(super::handoff::stop_rule(&err));
                        if fleet {
                            switch_line(&mut *sink, &err);
                        }
                        failed_hops.push((active_model.clone(), err, started.elapsed()));
                        active_model = next_model;
                        active_effort = next_effort;
                        active_on_device = next_on_device;
                        active_on_provider = next_on_provider;
                        short_retried = false;
                        if let Some(d) = next_dec {
                            active_decision = d;
                        }
                        sent.model = active_model.clone();
                        sent.effort = if active_on_device {
                            active_effort.clone().or_else(|| req.effort.clone())
                        } else {
                            active_effort.clone()
                        };
                        continue;
                    }
                }
                out = Err(err);
                break;
            }
            if let Ok(turn) = &step_out {
                if !thought_streamed && !turn.reasoning.is_empty() {
                    sink(StreamEvent::ReasoningDelta(turn.reasoning.clone().into()));
                }
                if !fleet_streamed && !turn.text.is_empty() {
                    super::adult::guard(
                        &mut reply,
                        &mut *sink,
                        StreamEvent::TextDelta(turn.text.clone()),
                    );
                }
            }
            out = step_out;
            break;
        }
        tried.push(active_model.clone());
        let mut streamed = false;
        // A content-filter stop is a refusal only when a local retry is ready
        // for it; otherwise the reply keeps what it streamed.
        let _filter = super::refusal_retry::FilterRetries::set(
            attempt < 4
                && super::refusal_retry::enabled()
                && super::refusal_retry::plan(
                    true,
                    refusal_local_room(
                        &dir,
                        class,
                        &req.conversation_id,
                        code_local_only,
                        &user_bench,
                    ),
                ) == super::refusal_retry::Plan::RetryLocal,
        );
        let step_out = if crate::chatgpt_plan::is_model(&active_model) {
            crate::chatgpt_plan::stream_model(
                &dir,
                &active_model,
                active_effort.as_deref(),
                &sent,
                super::providers::call_data(call.sensitive),
                cancel,
                &mut |ev: StreamEvent| {
                    if matches!(&ev, StreamEvent::TextDelta(t) if !t.is_empty()) {
                        streamed = true;
                    }
                    super::adult::guard(&mut reply, &mut *sink, ev)
                },
            )
        } else if active_on_provider {
            let span_id = format!("{}:{now}:{attempt}", req.conversation_id);
            super::providers::stream_model(
                &dir,
                class,
                &active_model,
                active_effort.as_deref(),
                &sent,
                super::providers::call_data(call.sensitive),
                &span_id,
                cancel,
                &mut |ev: StreamEvent| {
                    if matches!(&ev, StreamEvent::TextDelta(t) if !t.is_empty()) {
                        streamed = true;
                    }
                    super::adult::guard(&mut reply, &mut *sink, ev)
                },
            )
        } else {
            let proxy_turn = client.oauth_bearer().and_then(|oauth_tok| {
                if !crate::providers::grok_cli_proxy::should_try(
                    crate::providers::grok_cli_proxy::is_enabled(),
                    nyx_core::now_ms(),
                ) {
                    return None;
                }
                let proxy = crate::providers::grok_cli_proxy::GrokCliProxyClient::new(
                    oauth_tok,
                    &dir,
                    Duration::from_secs(120),
                );
                let mut proxy_sink = |ev: StreamEvent| {
                    if matches!(&ev, StreamEvent::TextDelta(t) if !t.is_empty()) {
                        streamed = true;
                    }
                    super::adult::guard(&mut reply, &mut *sink, ev);
                };
                match proxy.try_stream(&sent, cancel, &mut proxy_sink) {
                    Ok(turn) => Some(Ok(turn)),
                    Err(e) if streamed || cancel.is_cancelled() => Some(Err(e.client_error())),
                    Err(_) => None,
                }
            });
            match proxy_turn {
                Some(res) => res,
                None => {
                    CLIENT_ON_DEVICE.with(|c| c.set(false));
                    let res = client.stream(&sent, cancel, &mut |ev: StreamEvent| {
                        if matches!(&ev, StreamEvent::TextDelta(t) if !t.is_empty()) {
                            streamed = true;
                        }
                        super::adult::guard(&mut reply, &mut *sink, ev)
                    });
                    if CLIENT_ON_DEVICE.with(|c| c.replace(false)) && res.is_ok() {
                        active_on_device = true;
                    }
                    res
                }
            }
        };
        // A free model the router picked gets one go. An answer that isn't
        // good enough, a limit or a failure moves the step on, quietly.
        let left = (attempt < 4 && allow_cross_provider_failover && !cancel.is_cancelled())
            .then(|| super::cost_aware::exit(&step_out, &active_model, harmless))
            .flatten();
        let mut weak_answer = None;
        let step_out = match step_out {
            Ok(turn) if left.is_some() => {
                weak_answer = Some(turn);
                Err(super::cost_aware::dropped())
            }
            other => other,
        };
        match step_out {
            Ok(turn) => {
                out = Ok(turn);
                break;
            }
            Err(err) => {
                // The capped eval transport owns retries for fixed controls:
                // never turn a control sample into a local or alternate-provider run.
                if fixed_eval.is_some() {
                    out = Err(err);
                    break;
                }
                if left.is_none()
                    && !streamed
                    && attempt < 4
                    && super::free_gate::again(&err, cancel)
                {
                    tried.pop();
                    continue;
                }
                if left.is_none() && !streamed && !short_retried {
                    if let Some(wait) = short_retry_after_wait(&err) {
                        if wait_short_retry(wait, cancel) {
                            short_retried = true;
                            tried.pop();
                            continue;
                        }
                        out = Err(ClientError::Cancelled);
                        break;
                    }
                }
                // An online refusal re-runs here, with the same request,
                // even though no outage rule would move it.
                if matches!(err, ClientError::Refused { .. }) && !cancel.is_cancelled() {
                    // Only a top-level task's own step keeps a hold or a
                    // no-local note: its scope's end clears them.
                    let keeps_refusal_state = !background
                        && !in_helper()
                        && super::refusal_retry::scoped(&req.conversation_id);
                    let room = refusal_local_room(
                        &dir,
                        class,
                        &req.conversation_id,
                        code_local_only,
                        &user_bench,
                    );
                    match super::refusal_retry::plan(true, room) {
                        super::refusal_retry::Plan::RetryLocal if attempt < 4 => {
                            if keeps_refusal_state {
                                super::refusal_retry::hold(&req.conversation_id);
                                refusal_note_due =
                                    super::refusal_retry::take_note_due(&req.conversation_id);
                            }
                            let local = super::local::live_tier().to_string();
                            super::handoff::note_switch(
                                &req.conversation_id,
                                &active_model,
                                &local,
                                &err,
                            );
                            last_fail_rule = Some(super::handoff::stop_rule(&err));
                            refused = Some(Refused {
                                err,
                                streamed,
                                guard: std::mem::take(&mut reply),
                                model: std::mem::replace(&mut active_model, local),
                                on_provider: active_on_provider,
                            });
                            active_on_device = true;
                            active_on_provider = false;
                            active_decision
                                .route
                                .rule_ids
                                .push(REFUSAL_LOCAL_RULE.into());
                            sent.model = active_model.clone();
                            sent.effort = active_effort.clone().or_else(|| req.effort.clone());
                            super::adult::unlock_local(&mut sent.input);
                            note_here(class, &req.conversation_id, true, must_stay);
                            if asks_route {
                                let n = route_note(&active_model, sent.effort.as_deref(), true);
                                super::ask::add_route_note(&mut sent.input, &n);
                            }
                            continue;
                        }
                        super::refusal_retry::Plan::NoLocal if keeps_refusal_state => {
                            super::refusal_retry::note_refused_without_local(&req.conversation_id);
                        }
                        _ => {}
                    }
                }
                let shown_empty = reply.shown().trim().is_empty();
                let active_alt = active_on_provider || crate::chatgpt_plan::is_model(&active_model);
                let retryable = left.is_some()
                    || (attempt < 4
                        && allow_cross_provider_failover
                        && (!streamed
                            || ((policy_refused(&err) || no_endpoint(&err)) && shown_empty))
                        && !matches!(err, ClientError::Cancelled)
                        && if active_alt {
                            provider_fallible(&err)
                        } else {
                            xai_cant_answer(&err)
                        });
                let retry_now = nyx_core::now_ms();
                if weak_answer.is_none()
                    && ((active_alt && provider_fallible(&err))
                        || (!active_alt && xai_cant_answer(&err)))
                {
                    cool_down_for(&dir, &active_model, &err, retry_now);
                    super::online_availability::note_failure(&dir, &active_model, retry_now);
                    if !active_alt {
                        super::grok_skip::note_failure(
                            &dir,
                            &err,
                            client.oauth_bearer().is_some(),
                            retry_now,
                        );
                    }
                }
                if !retryable {
                    out = Err(err);
                    break;
                }
                if let Some(reason) = left {
                    super::free_gate::leave_lane(reason);
                    super::cost_aware::leave_free(chat_key(&call), reason);
                }
                let may_follow = super::free_gate::follower(&active_model, xai_plan);
                let next_dec = decide_retry(&dir, &call, retry_now);
                let cand_model = next_dec.send_model(&req.model);
                let cand_local = next_dec.on_device();
                let cand_provider = next_dec.on_provider() && !cand_local;
                let cand_dest = if cand_local {
                    nyx_core::adult_guard::Dest::Local
                } else if cand_provider {
                    super::providers::dest(&dir, &cand_model)
                } else {
                    nyx_core::adult_guard::Dest::Xai
                };
                // Out of the free lane, a paid OpenRouter model is another place.
                let leave_pool = left.is_none()
                    && leave_failing_pool(
                        &err,
                        &active_model,
                        same_pool_tries(&tried, &active_model),
                    );
                let stays_in_pool =
                    |m: &str| leave_pool && failover_pool(m) == failover_pool(&active_model);
                let dec_ok = !next_dec.paused()
                    && !(cand_local && here_failed)
                    && !user_bench.matches_model(&cand_model)
                    && cand_model != active_model
                    && (cand_local || !active_decision.casual)
                    && (cand_local || !tried.contains(&cand_model))
                    && (cand_local || !super::adult::to_local(&sent.input, cand_dest))
                    && (cand_local || (may_follow(&cand_model) && !stays_in_pool(&cand_model)));
                let mut next = if dec_ok {
                    let cand_effort = next_dec.send_effort(req.effort.as_deref());
                    Some((
                        cand_model,
                        cand_effort,
                        cand_local,
                        cand_provider,
                        Some(next_dec),
                    ))
                } else {
                    None
                };
                if next.is_none() && leave_pool && !active_decision.casual {
                    let off = decide_retry_off_providers(&dir, &call, retry_now);
                    let off_model = off.send_model(&req.model);
                    let off_local = off.on_device();
                    let off_provider = off.on_provider() && !off_local;
                    let off_dest = if off_local {
                        nyx_core::adult_guard::Dest::Local
                    } else if off_provider {
                        super::providers::dest(&dir, &off_model)
                    } else {
                        nyx_core::adult_guard::Dest::Xai
                    };
                    let off_ok = !off.paused()
                        && !(off_local && here_failed)
                        && !user_bench.matches_model(&off_model)
                        && off_model != active_model
                        && (off_local || !tried.contains(&off_model))
                        && (off_local || !super::adult::to_local(&sent.input, off_dest))
                        && (off_local || (may_follow(&off_model) && !stays_in_pool(&off_model)));
                    if off_ok {
                        next = Some((
                            off_model,
                            off.send_effort(req.effort.as_deref()),
                            off_local,
                            off_provider,
                            Some(off),
                        ));
                    }
                }
                if next.is_none() && !active_decision.casual {
                    next = outage_stand_in_among(&dir, &call, retry_now, &may_follow)
                        .filter(|m| {
                            !tried.contains(m)
                                && !user_bench.matches_model(m)
                                && !stays_in_pool(m)
                                && !super::adult::to_local(
                                    &sent.input,
                                    super::providers::dest(&dir, m),
                                )
                        })
                        .map(|stand_in| (stand_in, active_effort.clone(), false, true, None));
                }
                if next.is_none()
                    && !here_failed
                    && !user_bench.blocks_local()
                    && !(super::auto_route::is_active(code_local_only)
                        && super::gaming::is_active())
                    && super::local::available()
                    && (active_on_provider
                        || crate::chatgpt_plan::is_model(&active_model)
                        || xai_falls_to_local(&err))
                {
                    if is_chat_surface(
                        class,
                        &req.conversation_id,
                        "",
                        code_local_only,
                        super::voice_route::active_reply_pref(&dir),
                        super::voice_route::session_active(),
                    ) && super::local_sidecar::code_holds_sidecar()
                        && !super::local_resident::can_fit_chat_beside_code(&dir)
                    {
                        let msg = super::CHAT_CODE_HOLDS_LOCAL_MSG.to_string();
                        sink(StreamEvent::TextDelta(msg.clone()));
                        out = Ok(TurnOutput {
                            text: msg,
                            ..TurnOutput::default()
                        });
                        break;
                    }
                    next = Some((
                        super::local::live_tier().to_string(),
                        sent.effort.clone(),
                        true,
                        false,
                        None,
                    ));
                }
                let Some((next_model, next_effort, next_on_device, next_on_provider, next_dec)) =
                    next
                else {
                    // Nobody else after all: a thin answer beats none.
                    out = weak_answer.ok_or(err);
                    break;
                };
                let was_weak = weak_answer.is_some();
                if left.is_some() {
                    let turn = weak_answer.filter(super::cost_aware::usable);
                    let shown = reply.shown();
                    if turn.is_some() || (!was_weak && !shown.trim().is_empty()) {
                        spare = Some(Spare {
                            turn,
                            shown,
                            model: active_model.clone(),
                            effort: active_effort.clone(),
                            decision: active_decision.clone(),
                        });
                    }
                }
                if streamed {
                    sink(StreamEvent::DraftDropped);
                    reply = nyx_core::adult_guard::ReplyGuard::default();
                }
                super::handoff::note_switch(&req.conversation_id, &active_model, &next_model, &err);
                last_fail_rule = Some(super::handoff::stop_rule(&err));
                let auth_miss = !active_on_provider
                    && !crate::chatgpt_plan::is_model(&active_model)
                    && next_on_device
                    && matches!(
                        &err,
                        ClientError::Auth { .. } | ClientError::KeyOffer { .. }
                    );
                if auth_miss {
                    if !emitted_fallback_msg && !class.trim().starts_with("background:") {
                        emitted_fallback_msg = true;
                        sink(StreamEvent::ReasoningDelta(
                            super::local::LOCAL_FALLBACK_MSG.into(),
                        ));
                    }
                    super::local::note_fallback(true);
                } else if left.is_none() {
                    switch_line(&mut *sink, &err);
                }
                if !was_weak {
                    failed_hops.push((active_model.clone(), err, started.elapsed()));
                }
                active_model = next_model;
                active_effort = next_effort;
                active_on_device = next_on_device;
                active_on_provider = next_on_provider;
                short_retried = false;
                if let Some(d) = next_dec {
                    active_decision = d;
                } else if let Some(reason) = left {
                    active_decision.left_free(reason, active_on_device);
                }
                sent.model = active_model.clone();
                sent.effort = if active_on_device {
                    active_effort.clone().or_else(|| req.effort.clone())
                } else {
                    active_effort.clone()
                };
                if active_on_device {
                    super::adult::unlock_local(&mut sent.input);
                }
                note_here(class, &req.conversation_id, active_on_device, must_stay);
                if asks_route {
                    let n = route_note(&active_model, sent.effort.as_deref(), active_on_device);
                    super::ask::add_route_note(&mut sent.input, &n);
                }
            }
        }
    }
    // Nobody else answered: what the free model said comes back (at most once).
    if out.is_err()
        && !cancel.is_cancelled()
        && reply.shown().trim().is_empty()
        && let Some(spare) = spare.take()
    {
        let text = spare.turn.as_ref().map_or(&spare.shown, |t| &t.text);
        let text = StreamEvent::TextDelta(text.clone());
        super::adult::guard(&mut reply, &mut *sink, text);
        if let Some(turn) = spare.turn
            && let Err(err) = std::mem::replace(&mut out, Ok(turn))
        {
            failed_hops.push((active_model, err, started.elapsed()));
            active_model = spare.model;
            active_effort = spare.effort;
            active_decision = spare.decision;
            active_on_device = false;
            active_on_provider = true;
        }
    }
    let out = out.map_err(super::free_gate::gave_up);
    // The held rest of the reply, or the line that replaced it; what the chat
    // showed is what the history keeps.
    let rest = reply.finish();
    if !rest.is_empty() {
        sink(StreamEvent::TextDelta(rest));
    }
    let out = out.map(|mut turn| {
        turn.text = if reply.replaced() {
            reply.shown()
        } else {
            nyx_core::adult_guard::screen_reply(&turn.text).to_string()
        };
        turn
    });
    timing::record("send:model_call", started.elapsed());
    for (failed_model, err, elapsed) in &failed_hops {
        let mut failed_call = call;
        failed_call.effort = active_effort.as_deref();
        failed_call.model = failed_model;
        note_failure(&dir, &failed_call, err, *elapsed);
    }
    call.effort = active_effort.as_deref();
    call.model = &active_model;
    // The app's own calls (the permission judge, a summary) don't run the
    // step's tools, so they leave the chat step's mark alone.
    note_here(class, &req.conversation_id, active_on_device, must_stay);
    if !class.trim().starts_with("background:") {
        STEP_ON_DEVICE.with(|s| s.set(active_on_device));
        if !in_helper() && matches!(out, Ok(_) | Err(ClientError::FreePool(_))) {
            note_answered(&req.conversation_id, &active_model);
        }
        // The line under the reply names the model that answered the turn's
        // last step: an on-device one keeps its own line (kept by the local
        // route), a cloud one gets its line here. A helper's steps get none.
        if !active_on_device {
            super::local_live::forget_line(&req.conversation_id);
            if out.is_ok() && !in_helper() {
                super::local_live::note_cloud_reply(&req.conversation_id, &active_model);
                let mut codes = active_decision.route.rule_ids.clone();
                codes.extend(super::route_mode::mode_rules(
                    super::route_mode::last_steer(&req.conversation_id),
                ));
                let reason_code = super::route_mode::reason_code(&codes, false);
                super::local_live::note_reason_code(&req.conversation_id, &reason_code);
                if codes
                    .iter()
                    .any(|r| r.starts_with("stage4:") || r == "auto:gaming_online")
                {
                    if let Some(detail) = super::escalate::strike_detail(&req.conversation_id) {
                        super::local_live::note_why(&req.conversation_id, &detail.plain_why());
                    }
                }
                let free = super::providers::is_free_model(&active_model);
                let place = if free { "free" } else { "cloud" };
                super::local_live::note_place(&req.conversation_id, place);
                if let Some(name) = super::free_roster::shown_name(&dir, &active_model) {
                    super::local_live::keep_line(&req.conversation_id, name);
                }
            }
        }
    }
    if active_on_device {
        call.provider = super::local::PROVIDER_LOCAL;
    } else if active_on_provider {
        call.provider =
            split_provider_model(&active_model).map_or(&active_decision.route.provider, |(p, _)| p);
    } else {
        call.provider = super::PROVIDER_XAI;
    }
    // Failover PR 7: the step's hand-off chain learns how this call ended —
    // who served it, or who failed it last — for the resume packet.
    match &out {
        Ok(_) => {
            super::handoff::note_served(&req.conversation_id, call.model);
            if !active_on_device {
                super::online_availability::note_success(&dir, call.model, nyx_core::now_ms());
            }
        }
        Err(e) if !matches!(e, ClientError::Cancelled) => {
            super::handoff::note_failure(&req.conversation_id, call.model, e)
        }
        _ => {}
    }
    let mut done = RouteDone::of(&out, started.elapsed());
    // Only the xAI client queues; a local or provider answer was timed live.
    done.batched = client.batches() && !active_on_device && !active_on_provider;
    active_decision.comparison = comparison;
    active_decision.capture = capture;
    if let Some(t) = hybrid_elapsed {
        active_decision.timing.insert(
            "hybrid:local_worker".into(),
            t.as_micros().min(u32::MAX.into()) as u32,
        );
    }
    if let Some(rule) = hybrid_rule {
        active_decision.route.rule_ids.push(rule.into());
        if hybrid_full_local {
            active_decision
                .route
                .rule_ids
                .push("hybrid:restored_original_for_local".into());
        }
        // A cloud arm must not learn that it answered the original prompt
        // when it only saw excerpts chosen by another model.
        let key = episode_key(&call);
        let turn = call_turn(&call);
        super::bandit::skip(key, turn);
        super::knn::forget_turn(key, turn);
    }
    route_log(&dir, &call, &active_decision, &done);
    if out.is_ok() {
        tell_route(&RouteSeen {
            model: call.model.to_string(),
            effort: call.effort.unwrap_or_default().to_string(),
            why: active_decision.route.reason.clone(),
        });
    }
    out
}

/// xAI's server-side compaction of `req`, when the router would send this
/// compaction to xAI. `None` when it would go to this computer's model or a
/// provider, the router pauses it, the ask is held, or the client has no
/// compaction endpoint: the caller summarizes through [`stream_routed`] instead,
/// which decides again. The call keeps the chat's own model (`req.model`): the
/// compaction item is read back by that model, so the router's pick for the
/// summary class is not used. A success is logged like any routed call.
pub fn compact_routed(
    client: &dyn ModelClient,
    req: &CompactRequest,
    cancel: &CancelToken,
) -> Option<Result<CompactOutput, ClientError>> {
    if !client.compacts_server_side() {
        return None;
    }
    let dir = crate::perm::app_config_dir();
    // Playbooks 8: a banned ask never leaves the computer, here either.
    let mut sent = req.clone();
    super::adult::scrub(&mut sent.input);
    // An 18+ history is never summarized online either.
    if super::adult::held_reply(&sent.input).is_some() || super::adult::explicit(&sent.input) {
        return None;
    }
    let (text, needs_image) = last_user_text(&sent.input);
    let call = RouteCall {
        provider: super::PROVIDER_XAI,
        class: super::CLASS_COMPACT,
        model: &req.model,
        session: &req.conversation_id,
        ctx_tokens: crate::compact::estimate_input_tokens(&req.input),
        text: &text,
        needs_image,
        providers: true,
        ..RouteCall::default()
    };
    let decision = decide(&dir, &call, nyx_core::now_ms());
    if decision.paused()
        || decision.on_device()
        || decision.on_provider()
        || crate::chatgpt_plan::is_model(&decision.send_model(&req.model))
    {
        return None;
    }
    let started = std::time::Instant::now();
    let out = client.compact(&sent, cancel)?;
    if let Ok(done) = &out {
        let turn = Ok(TurnOutput {
            usage: done.usage.clone(),
            ..TurnOutput::default()
        });
        route_log(
            &dir,
            &call,
            &decision,
            &RouteDone::of(&turn, started.elapsed()),
        );
    }
    Some(out)
}

/// Provider name for turns Grok Build runs itself.
pub const PROVIDER_GROK_BUILD: &str = "grok_build";

/// Route one Grok Build turn as it is sent. GB makes the model calls, so the
/// record has no outcome and feeds no health; `text` is read for difficulty
/// only. `sent` is the effort the turn really runs at: GB takes effort per
/// episode at spawn (R0 Step-0: live `set_config_option` is not verified), so a
/// session already running keeps its spawn effort. `None` means this turn spawns
/// fresh and runs at the router's pick, which is returned with the model it
/// spawns with (R2a: Auto's pick from Grok Build's own plan list). A running
/// session keeps the model it spawned with.
/// `origin` is who started the turn: only your own typed turn waits live (R2b).
pub fn route_gb_turn(
    config_dir: &Path,
    model: &str,
    sent: Option<Option<&str>>,
    session: &str,
    text: &str,
    origin: Origin,
) -> (String, Option<String>) {
    let _lap = timing::lap("route:gb_turn");
    if let Some(t) = timing::take_enter() {
        timing::record("send:enter_to_gb_route", t.elapsed());
    }
    let mut call = RouteCall {
        provider: PROVIDER_GROK_BUILD,
        class: DEFAULT_CLASS,
        model,
        session,
        text,
        origin: Some(origin),
        ..RouteCall::default()
    };
    let decision = decide(config_dir, &call, nyx_core::now_ms());
    let (spawn_model, effort) = match sent {
        Some(e) => (model.to_string(), e.map(str::to_string)),
        None if decision.route.no_route => (model.to_string(), decision.route.effort.clone()),
        None => (decision.send_model(model), decision.route.effort.clone()),
    };
    call.effort = effort.as_deref();
    call.model = &spawn_model;
    route_log(config_dir, &call, &decision, &RouteDone::unseen());
    (spawn_model, effort)
}

#[cfg(test)]
mod card_964_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct ShortRetryWaitGuard;

    impl ShortRetryWaitGuard {
        fn capture() -> Self {
            SHORT_RETRY_WAITS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
            Self
        }

        fn recorded(&self) -> Vec<Duration> {
            SHORT_RETRY_WAITS.with(|slot| slot.borrow().clone().unwrap_or_default())
        }
    }

    impl Drop for ShortRetryWaitGuard {
        fn drop(&mut self) {
            SHORT_RETRY_WAITS.with(|slot| *slot.borrow_mut() = None);
        }
    }

    struct SeqClient {
        calls: AtomicUsize,
        models: Mutex<Vec<String>>,
        first_err: Mutex<Option<ClientError>>,
    }

    impl ModelClient for SeqClient {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.models
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(req.model.clone());
            if let Some(err) = self
                .first_err
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                return Err(err);
            }
            sink(StreamEvent::TextDelta("ok".into()));
            Ok(TurnOutput {
                text: "ok".into(),
                ..TurnOutput::default()
            })
        }
    }

    #[test]
    fn short_retry_after_wait_checks_bounds_and_error_kind() {
        let mk = |secs| ClientError::RateLimited {
            retry_after_secs: secs,
            message: "429".into(),
        };
        assert_eq!(
            short_retry_after_wait(&mk(Some(1))),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            short_retry_after_wait(&mk(Some(2))),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            short_retry_after_wait(&mk(Some(SHORT_RETRY_AFTER_SECS))),
            Some(Duration::from_secs(SHORT_RETRY_AFTER_SECS))
        );
        assert_eq!(short_retry_after_wait(&mk(Some(0))), None);
        assert_eq!(
            short_retry_after_wait(&mk(Some(SHORT_RETRY_AFTER_SECS + 1))),
            None
        );
        assert_eq!(short_retry_after_wait(&mk(None)), None);
        assert_eq!(
            short_retry_after_wait(&ClientError::Server {
                status: 503,
                message: "down".into(),
                retry_after_secs: Some(2),
            }),
            None
        );
    }

    #[test]
    fn stream_routed_waits_once_on_short_retry_after_without_cooling_down() {
        let dir = std::env::temp_dir().join(format!(
            "gh-short-retry-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let waits = ShortRetryWaitGuard::capture();

        let client = SeqClient {
            calls: AtomicUsize::new(0),
            models: Mutex::new(Vec::new()),
            first_err: Mutex::new(Some(ClientError::RateLimited {
                retry_after_secs: Some(2),
                message: "burst limit".into(),
            })),
        };
        let req = ResponsesRequest {
            model: "grok-4.3".into(),
            effort: None,
            input: vec![InputItem::Message {
                role: "user".into(),
                content: vec![ContentPart::InputText("hello".into())],
            }],
            conversation_id: "conv-short-retry".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let cancel = CancelToken::new();
        let out = stream_routed(&client, &req, &cancel, &mut |_| {}, "unlisted:test")
            .expect("should succeed after waiting 2s");
        assert_eq!(out.text, "ok");
        assert_eq!(client.calls.load(Ordering::SeqCst), 2);
        let models = client.models.lock().unwrap().clone();
        assert_eq!(models, vec!["grok-4.3", "grok-4.3"]);
        assert_eq!(waits.recorded(), vec![Duration::from_secs(2)]);
        assert!(
            !cooling(&dir, "grok-4.3", nyx_core::now_ms()),
            "model must not be cooled down for 5m after a successful short Retry-After wait"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_auto_voice_session_injects_speed_goal_in_decide() {
        let dir = std::env::temp_dir().join(format!(
            "gh-voice-decide-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _voice = super::super::voice_route::SessionActiveGuard::set(true);

        let call = RouteCall {
            provider: super::super::PROVIDER_XAI,
            class: DEFAULT_CLASS,
            model: "grok-4.3",
            session: "voice-sess-auto",
            text: "what time is the game tonight?",
            ..RouteCall::default()
        };
        let dec = decide(&dir, &call, nyx_core::now_ms());
        let goal = dec
            .goal
            .expect("speed goal injected for active auto voice turn");
        assert_eq!(goal.goal, super::super::goal::Goal::Speed);
        assert_eq!(goal.reason, super::super::voice_route::VOICE_SPEED_REASON);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xai_credit_cooldown_covers_all_xai_models_and_clears() {
        let dir = std::env::temp_dir().join(format!(
            "gh-xai-cool-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = nyx_core::now_ms();
        let err = ClientError::PaymentRequired {
            status: 402,
            message: "spending limit".into(),
        };
        cool_down_for(&dir, "grok-4.3", &err, now);
        assert!(cooling(&dir, "grok-4.3", now + 1_000));
        assert!(cooling(&dir, "grok-3", now + 1_000));
        assert!(crate::credit_guard::in_credit_cooldown(
            "xai:oauth",
            now + 1_000
        ));
        clear_xai_cool(&dir);
        crate::credit_guard::clear_credit_cooldown("xai:oauth");
        assert!(!cooling(&dir, "grok-4.3", now + 1_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handoff_auth_cools_entire_provider_account_and_retry_preserves_steps() {
        let dir = std::env::temp_dir().join(format!(
            "gh-auth-cool-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = nyx_core::now_ms();
        let err = ClientError::Auth {
            status: 401,
            message: "invalid api key".into(),
        };
        cool_down_for(&dir, "openrouter/openai/gpt-5", &err, now);
        assert!(cooling(
            &dir,
            "openrouter/anthropic/claude-opus",
            now + 1_000
        ));
        assert!(cooling(&dir, "openrouter/meta/llama", now + 1_000));

        let call = RouteCall {
            provider: "xai",
            class: "chat:default",
            model: "grok-4.7",
            session: "s-retry",
            episode: "e-retry",
            text: "fix this bug",
            ..RouteCall::default()
        };
        let t = super::super::ladder::turn_hash(call.text);
        let ck = format!("{}\u{1f}chat:default", call.episode);
        let _ = decide(&dir, &call, now);
        assert_eq!(peek_step(&ck, t), 1);
        let _ = decide_retry(&dir, &call, now + 10);
        assert_eq!(peek_step(&ck, t), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn submitted_turn_ids_survive_wire_changes_and_distinguish_identical_asks() {
        let dir = crate::harness::test_dir("distinct-router-turn-ids");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let key = "stable-router-turn";
        let class_key = format!("{key}\u{1f}chat:default");
        let at = nyx_core::now_ms();
        let first = RouteCall {
            provider: super::super::PROVIDER_XAI,
            class: DEFAULT_CLASS,
            model: "grok-4.7",
            session: key,
            text: "Explain how eclipse shadows form.",
            turn_id: Some(new_user_turn_id()),
            ..RouteCall::default()
        };
        let first_id = call_turn(&first);
        let _ = decide(&dir, &first, at);
        assert_eq!(peek_step(&class_key, first_id), 1);

        // Compaction or a request rewrite changes the observable text,
        // but the model turn is still the same. An internal retry adds no step.
        let rebuilt = RouteCall {
            text: "Rebuilt context for the same ask.",
            ..first
        };
        let _ = decide(&dir, &rebuilt, at + 1);
        assert_eq!(sizing_key(&rebuilt), sizing_key(&first));
        assert_eq!(peek_step(&class_key, first_id), 2);
        let _ = decide_retry(&dir, &rebuilt, at + 2);
        assert_eq!(peek_step(&class_key, first_id), 2);

        let second = RouteCall {
            turn_id: Some(new_user_turn_id()),
            ..first
        };
        let second_id = call_turn(&second);
        assert_ne!(first_id, second_id);
        assert_ne!(sizing_key(&first), sizing_key(&second));
        let _ = decide(&dir, &second, at + 3);
        assert_eq!(peek_step(&class_key, second_id), 1);

        let legacy = RouteCall {
            turn_id: None,
            ..first
        };
        assert_eq!(call_turn(&legacy), turn_hash(legacy.text));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_credential_with_active_cli_proxy_ignores_console_team_blocked() {
        use nyx_core::model_registry::profile::ModelProfile;
        use nyx_core::model_registry::quota::{
            OpenRouterQuota, OpenRouterState, QuotaLedger, XaiQuota,
        };
        use nyx_core::model_registry::store::{load_quota, save_quota, save_registry};
        use nyx_core::model_registry::{
            Credential, Listing, ModelMeta, Prices, Registry, SourceKind,
        };

        let _proxy_guard = crate::providers::grok_cli_proxy::tests::test_lock();
        crate::providers::grok_cli_proxy::clear_pause();
        crate::providers::grok_cli_proxy::set_enabled(true);

        let dir = crate::harness::test_dir("plan-proxy-team-blocked");
        super::super::providers::use_vault_for(
            &dir,
            Arc::new(super::super::providers::MemoryVault::default()),
        );
        let now = 1_794_052_800_000;
        super::super::providers::add_provider(
            &dir,
            "https://openrouter.ai/api/v1",
            "sk-abcdefghijklmnopqrstuv",
            now,
        )
        .unwrap();
        crate::harness::grant_destination(
            &dir,
            "openrouter.ai",
            super::super::providers::CALL_DATA,
            crate::harness::UserClick::from_click(),
        )
        .unwrap();

        let xai_meta = ModelMeta {
            id: "grok-4.7".into(),
            context_length: Some(256_000),
            prices: Prices {
                prompt: Some(70_000),
                completion: Some(350_000),
                ..Prices::default()
            },
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            tool_calling: Some(true),
            ..ModelMeta::default()
        };
        let or_meta = ModelMeta {
            id: "openrouter/vendor/paid".into(),
            context_length: Some(128_000),
            prices: Prices {
                prompt: Some(1_000),
                completion: Some(5_000),
                ..Prices::default()
            },
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            tool_calling: Some(true),
            ..ModelMeta::default()
        };
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::Plan;
        reg.apply_refresh(
            &[
                Listing::new(SourceKind::XaiApi, vec![xai_meta.clone()]),
                Listing::new(SourceKind::OpenAiCompatible, vec![or_meta.clone()]),
            ],
            &[],
            1,
        );
        save_registry(&dir, &reg).unwrap();
        for meta in [xai_meta, or_meta] {
            let mut p = ModelProfile::build(
                &meta,
                nyx_core::model_registry::profile::ProbeResult::default(),
                1,
            );
            let _ = nyx_core::model_registry::profile::write_profile(&dir, &mut p);
        }
        save_quota(
            &dir,
            &QuotaLedger {
                xai: XaiQuota {
                    team_blocked: Some(true),
                    checked_at_ms: now,
                    ..XaiQuota::default()
                },
                openrouter: OpenRouterQuota {
                    state: OpenRouterState::Paid,
                    is_free_tier: Some(false),
                    ..OpenRouterQuota::default()
                },
                ..QuotaLedger::default()
            },
        )
        .unwrap();

        let call = RouteCall {
            provider: super::super::PROVIDER_XAI,
            class: "repair:diagnose",
            model: "grok-4.7",
            session: "s-plan-proxy",
            episode: "e-plan-proxy",
            text: "fix the auth check",
            needs_tools: true,
            providers: true,
            ..RouteCall::default()
        };

        let active = decide(&dir, &call, now);
        assert_eq!(
            active.route.model, "grok-4.7",
            "{:?}",
            active.route.rule_ids
        );
        assert!(
            !active.route.rule_ids.iter().any(|r| r == "score:quota:xai"),
            "{:?}",
            active.route.rule_ids
        );
        assert_eq!(load_quota(&dir).xai.team_blocked, Some(true));

        crate::providers::grok_cli_proxy::set_enabled(false);
        let disabled = decide(&dir, &call, now + 10);
        assert!(
            disabled
                .route
                .rule_ids
                .iter()
                .any(|r| r == "score:quota:xai"),
            "{:?}",
            disabled.route.rule_ids
        );

        crate::providers::grok_cli_proxy::set_enabled(true);
        crate::providers::grok_cli_proxy::note_trip(now + 20);
        let paused = decide(&dir, &call, now + 30);
        assert!(
            paused.route.rule_ids.iter().any(|r| r == "score:quota:xai"),
            "{:?}",
            paused.route.rule_ids
        );

        crate::providers::grok_cli_proxy::clear_pause();
        crate::providers::grok_cli_proxy::set_enabled(true);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod chat_warm_tests {
    use super::chat_may_use_warm;
    use crate::route::local_swap::StandIn;

    #[test]
    fn light_chat_takes_only_the_users_own_loaded_pick() {
        assert!(chat_may_use_warm(true, false, Some(None)));
        assert!(chat_may_use_warm(true, false, None));
        assert!(!chat_may_use_warm(false, false, Some(None)));
        assert!(!chat_may_use_warm(true, true, Some(None)));
        assert!(!chat_may_use_warm(
            true,
            false,
            Some(Some(StandIn::LowBattery))
        ));
        assert!(!chat_may_use_warm(true, false, Some(Some(StandIn::Gaming))));
        // Card 2: a warm StartLight stand-in counts as warm for light chat.
        assert!(chat_may_use_warm(
            true,
            false,
            Some(Some(StandIn::StartLight))
        ));
        assert!(!chat_may_use_warm(
            true,
            true,
            Some(Some(StandIn::StartLight))
        ));
    }
}

#[cfg(test)]
mod effort_floor_tests {
    use super::*;

    #[test]
    fn a_floor_raises_a_lower_effort_and_leaves_the_rest() {
        assert_eq!(floored(Some("low".into())), Some("low".into()));
        let _floor = EffortFloor::enter("high");
        assert_eq!(floored(Some("low".into())), Some("high".into()));
        assert_eq!(floored(Some("xhigh".into())), Some("xhigh".into()));
        assert_eq!(floored(None), None);
        {
            let _inner = EffortFloor::enter("max");
            assert_eq!(floored(Some("high".into())), Some("max".into()));
        }
        assert_eq!(floored(Some("medium".into())), Some("high".into()));
    }
}

#[cfg(test)]
mod stall_local_tests {
    use super::*;
    use nyx_core::model_registry::{Credential, Listing, ModelMeta, SourceKind};
    use serde_json::{json, Value};
    use std::sync::Arc;

    struct FakeLocalRt;
    impl super::super::local::LocalRuntime for FakeLocalRt {
        fn classify(&self, _t: &str, l: &[&str]) -> Result<Value, String> {
            Ok(json!({ "label": l[0], "score": 0.9 }))
        }
        fn summarize(&self, _t: &str, _m: u32) -> Result<Value, String> {
            Ok(json!({ "summary": "x" }))
        }
        fn difficulty(&self, _t: &str) -> Result<Value, String> {
            Ok(json!({ "d": 0.4 }))
        }
        fn chat_stream(
            &self,
            _m: &[super::super::local::ChatMessage],
            d: &mut dyn FnMut(&str),
        ) -> Result<String, String> {
            d("ok");
            Ok("ok".into())
        }
        fn warmed(&self) -> bool {
            false
        }
    }

    fn save_mixed_registry(dir: &Path) -> Registry {
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let mut locals: Vec<ModelMeta> = super::super::local::TIERS
            .iter()
            .map(|t| super::super::local::tier_meta(t))
            .collect();
        locals.extend(
            ["qwen2.5-coder-4b", "qwen3-coder-14b"]
                .into_iter()
                .map(|id| ModelMeta {
                    id: id.into(),
                    context_length: Some(32_768),
                    tool_calling: Some(true),
                    ..ModelMeta::default()
                }),
        );
        let cloud = vec![ModelMeta {
            id: "grok-4".into(),
            context_length: Some(256_000),
            prices: nyx_core::model_registry::Prices {
                prompt: Some(120_000),
                cached: Some(30_000),
                completion: Some(600_000),
                ..nyx_core::model_registry::Prices::default()
            },
            efforts: Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
            ]),
            tool_calling: Some(true),
            api_shape: Some("responses".into()),
            ..ModelMeta::default()
        }];
        reg.apply_refresh(
            &[
                Listing::new(SourceKind::Local, locals),
                Listing::new(SourceKind::XaiApi, cloud),
            ],
            &[],
            1,
        );
        for rec in reg.models.values_mut() {
            rec.state = nyx_core::model_registry::ModelState::Live;
        }
        nyx_core::model_registry::store::save_registry(dir, &reg).unwrap();
        super::super::table::rebuild(dir, None, true, 999_998);
        reg
    }

    #[test]
    fn stall_recovery_4b_to_14b_local_is_honored_by_live_decide() {
        let dir = crate::harness::test_dir("live-stall-4b-14b");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _online = nyx_core::offline::force_for_thread(false);
        let _local = super::super::local::ForceOn::with(Some(Arc::new(FakeLocalRt)));
        let _gaming = super::super::gaming::ForceGamingGuard::set(Some(false));
        let _contend = super::super::contention::ForceContendedGuard::set(false);
        let reg = save_mixed_registry(&dir);
        let _esc_reg = super::super::escalate::RegistryForTests::set(reg);

        let history = vec![crate::InputItem::Message {
            role: "user".into(),
            content: vec![crate::ContentPart::InputText(
                "fix the bug in src/main.rs".into(),
            )],
        }];
        let next = super::super::escalate::stronger_route_for_history(
            "s-stall-local",
            "qwen2.5-coder-4b",
            &history,
        );
        assert_eq!(next.as_deref(), Some("qwen3-coder-14b"));

        let call = RouteCall {
            provider: super::super::PROVIDER_XAI,
            class: "chat:default",
            model: "grok-4",
            episode: "ep-stall-local",
            session: "s-stall-local",
            text: "fix the bug in src/main.rs",
            needs_tools: true,
            ..RouteCall::default()
        };
        {
            let _turn = super::super::escalate::TurnScope::begin("s-stall-local");
            super::super::escalate::hold("s-stall-local", next.as_deref().unwrap());
            let d = decide(&dir, &call, 1_000_000);
            assert_eq!(d.route.model, "qwen3-coder-14b", "{:?}", d.route.rule_ids);
            assert_eq!(d.route.provider, super::super::local::PROVIDER_LOCAL);
            assert!(d.on_device(), "{:?}", d.route.rule_ids);
            assert!(
                d.route.rule_ids.iter().any(|r| r == "escalate:held_local"),
                "{:?}",
                d.route.rule_ids
            );
        }
        assert_eq!(super::super::escalate::held("s-stall-local"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn held_cloud_stall_model_never_bypasses_casual_privacy_or_local_only() {
        let dir = crate::harness::test_dir("live-stall-cloud-guard");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _local = super::super::local::ForceOn::with(Some(Arc::new(FakeLocalRt)));
        let _gaming = super::super::gaming::ForceGamingGuard::set(Some(false));
        let _contend = super::super::contention::ForceContendedGuard::set(false);
        let _reg = save_mixed_registry(&dir);

        // Baseline: online non-casual non-private coding turn honors held grok-4.
        {
            let _online = nyx_core::offline::force_for_thread(false);
            let _turn = super::super::escalate::TurnScope::begin("s-guard-baseline");
            super::super::escalate::hold("s-guard-baseline", "grok-4");
            let call = RouteCall {
                provider: super::super::PROVIDER_XAI,
                class: "chat:default",
                model: "grok-4",
                episode: "ep-guard-baseline",
                session: "s-guard-baseline",
                text: "fix the bug in src/main.rs",
                needs_tools: true,
                ..RouteCall::default()
            };
            let d = decide(&dir, &call, 999_999);
            assert_eq!(d.route.model, "grok-4", "{:?}", d.route.rule_ids);
            assert!(!d.paused(), "{:?}", d.route.rule_ids);
        }

        // (a) Casual chat with local installed stays local even if cloud is held.
        {
            let _online = nyx_core::offline::force_for_thread(false);
            let _turn = super::super::escalate::TurnScope::begin("s-guard-casual");
            super::super::escalate::hold("s-guard-casual", "grok-4");
            let call = RouteCall {
                provider: super::super::PROVIDER_XAI,
                class: "chat:default",
                model: "grok-4",
                episode: "ep-guard-casual",
                session: "s-guard-casual",
                text: "hey how is your day going",
                ..RouteCall::default()
            };
            let d = decide(&dir, &call, 1_000_000);
            assert!(
                d.on_device() && !d.paused() && d.route.model != "grok-4",
                "casual must route on-device: paused={} on_device={} model={} rules={:?}",
                d.paused(),
                d.on_device(),
                d.route.model,
                d.route.rule_ids
            );
            assert!(
                !d.route.rule_ids.iter().any(|r| r == "task:model"),
                "held cloud model must be filtered for casual chat: {:?}",
                d.route.rule_ids
            );
        }

        // (b) Private/sensitive turn without cloud grant never uses held cloud model.
        {
            let _online = nyx_core::offline::force_for_thread(false);
            let _turn = super::super::escalate::TurnScope::begin("s-guard-private");
            super::super::escalate::hold("s-guard-private", "grok-4");
            let chat_call = RouteCall {
                provider: super::super::PROVIDER_XAI,
                class: "chat:default",
                model: "grok-4",
                episode: "ep-guard-private-chat",
                session: "s-guard-private",
                text: "summarize my tax return notes",
                sensitive: true,
                cloud_grant: false,
                ..RouteCall::default()
            };
            let d = decide(&dir, &chat_call, 1_000_001);
            assert!(
                d.paused() && d.route.rule_ids.iter().any(|r| r == "privacy:no_local"),
                "online private chat must pause with privacy:no_local: paused={} on_device={} model={} rules={:?}",
                d.paused(),
                d.on_device(),
                d.route.model,
                d.route.rule_ids
            );
            assert!(
                !d.route.rule_ids.iter().any(|r| r == "task:model"),
                "held cloud model must be filtered for private turns: {:?}",
                d.route.rule_ids
            );

            let bg_call = RouteCall {
                provider: super::super::PROVIDER_XAI,
                class: "background:summarize",
                model: "grok-4",
                episode: "ep-guard-private-bg",
                session: "s-guard-private",
                text: "summarize my tax return notes",
                sensitive: true,
                cloud_grant: false,
                ..RouteCall::default()
            };
            let d_bg = decide(&dir, &bg_call, 1_000_001);
            assert!(
                d_bg.on_device() && !d_bg.paused() && d_bg.route.model != "grok-4",
                "private background turn must route on-device: paused={} on_device={} model={} rules={:?}",
                d_bg.paused(),
                d_bg.on_device(),
                d_bg.route.model,
                d_bg.route.rule_ids
            );
            assert!(
                !d_bg.route.rule_ids.iter().any(|r| r == "task:model"),
                "held cloud model must be filtered for private background turns: {:?}",
                d_bg.route.rule_ids
            );
        }

        // (c) Offline / local-only turn stays local.
        {
            let _off = nyx_core::offline::force_for_thread(true);
            let _turn = super::super::escalate::TurnScope::begin("s-guard-offline");
            super::super::escalate::hold("s-guard-offline", "grok-4");
            let call = RouteCall {
                provider: super::super::PROVIDER_XAI,
                class: "chat:default",
                model: "grok-4",
                episode: "ep-guard-offline",
                session: "s-guard-offline",
                text: "fix the bug in src/main.rs",
                needs_tools: true,
                ..RouteCall::default()
            };
            let d = decide(&dir, &call, 1_000_002);
            assert!(
                d.on_device() && !d.paused() && d.route.model != "grok-4",
                "offline turn must route on-device: paused={} on_device={} model={} rules={:?}",
                d.paused(),
                d.on_device(),
                d.route.model,
                d.route.rule_ids
            );
            assert!(
                !d.route.rule_ids.iter().any(|r| r == "task:model"),
                "held cloud model must be filtered for offline turns: {:?}",
                d.route.rule_ids
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_turn_rejects_text_only_held_local_model_and_keeps_vision_route() {
        let dir = crate::harness::test_dir("live-stall-image-text-only");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _online = nyx_core::offline::force_for_thread(false);
        let _local = super::super::local::ForceOn::with(Some(Arc::new(FakeLocalRt)));
        let _gaming = super::super::gaming::ForceGamingGuard::set(Some(false));
        let _contend = super::super::contention::ForceContendedGuard::set(false);

        // Case 1: explicit text-only local model is rejected by policy::fits_any_cost.
        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let mut locals: Vec<ModelMeta> = super::super::local::TIERS
            .iter()
            .map(|t| super::super::local::tier_meta(t))
            .collect();
        locals.push(ModelMeta {
            id: "qwen2.5-coder-4b".into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            input_modalities: Some(vec!["text".into()]),
            ..ModelMeta::default()
        });
        locals.push(ModelMeta {
            id: "qwen3-coder-14b".into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            input_modalities: Some(vec!["text".into()]),
            ..ModelMeta::default()
        });
        // Case 2: catalog-style local model with input_modalities: None also yields
        // to an online vision-capable route on an image turn.
        locals.push(ModelMeta {
            id: "coder-unknown-vision-14b".into(),
            context_length: Some(32_768),
            tool_calling: Some(true),
            input_modalities: None,
            ..ModelMeta::default()
        });
        let cloud = vec![ModelMeta {
            id: "grok-4".into(),
            context_length: Some(256_000),
            prices: nyx_core::model_registry::Prices {
                prompt: Some(120_000),
                cached: Some(30_000),
                completion: Some(600_000),
                ..nyx_core::model_registry::Prices::default()
            },
            efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
            tool_calling: Some(true),
            input_modalities: Some(vec!["text".into(), "image".into()]),
            api_shape: Some("responses".into()),
            ..ModelMeta::default()
        }];
        reg.apply_refresh(
            &[
                Listing::new(SourceKind::Local, locals),
                Listing::new(SourceKind::XaiApi, cloud),
            ],
            &[],
            1,
        );
        for rec in reg.models.values_mut() {
            rec.state = nyx_core::model_registry::ModelState::Live;
        }
        nyx_core::model_registry::store::save_registry(&dir, &reg).unwrap();
        super::super::table::rebuild(&dir, None, true, 999_998);

        for (session, ep, held) in [
            ("s-img-text-only", "ep-img-text-only", "qwen3-coder-14b"),
            (
                "s-img-unknown",
                "ep-img-unknown",
                "coder-unknown-vision-14b",
            ),
        ] {
            let _turn = super::super::escalate::TurnScope::begin(session);
            super::super::escalate::hold(session, held);
            let call = RouteCall {
                provider: super::super::PROVIDER_XAI,
                class: "chat:default",
                model: "grok-4",
                episode: ep,
                session,
                text: "fix the layout bug shown in this screenshot in src/main.rs",
                needs_tools: true,
                needs_image: true,
                images: 1,
                ..RouteCall::default()
            };
            let d = decide(&dir, &call, 1_000_010);
            assert_eq!(d.route.model, "grok-4", "{held}: {:?}", d.route.rule_ids);
            assert!(!d.on_device(), "{held}: {:?}", d.route.rule_ids);
            assert!(
                !d.route.rule_ids.iter().any(|r| r == "escalate:held_local"),
                "{held}: {:?}",
                d.route.rule_ids
            );
            assert!(
                !d.route
                    .rule_ids
                    .iter()
                    .any(|r| r == super::super::task_steer::MODEL_MISSING_RULE),
                "{held}: {:?}",
                d.route.rule_ids
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unusable_held_local_profile_keeps_router_fallback() {
        let dir = crate::harness::test_dir("live-stall-unusable-profile");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _online = nyx_core::offline::force_for_thread(false);
        let _local = super::super::local::ForceOn::with(Some(Arc::new(FakeLocalRt)));
        let _gaming = super::super::gaming::ForceGamingGuard::set(Some(false));
        let _contend = super::super::contention::ForceContendedGuard::set(false);
        let reg = save_mixed_registry(&dir);

        let meta = reg.get("qwen3-coder-14b").unwrap().meta.clone();
        let probe = nyx_core::model_registry::profile::ProbeResult {
            failure: Some("probe failed".into()),
            ..nyx_core::model_registry::profile::ProbeResult::default()
        };
        let mut profile =
            nyx_core::model_registry::profile::ModelProfile::build(&meta, probe, 999_999);
        assert!(!profile.usable);
        nyx_core::model_registry::profile::write_profile(&dir, &mut profile).unwrap();

        let _turn = super::super::escalate::TurnScope::begin("s-unusable-local");
        super::super::escalate::hold("s-unusable-local", "qwen3-coder-14b");
        let call = RouteCall {
            provider: super::super::PROVIDER_XAI,
            class: "chat:default",
            model: "grok-4",
            episode: "ep-unusable-local",
            session: "s-unusable-local",
            text: "fix the bug in src/main.rs",
            needs_tools: true,
            ..RouteCall::default()
        };
        let d = decide(&dir, &call, 1_000_020);
        assert_ne!(
            d.route.model, "qwen3-coder-14b",
            "unusable profile must not replace fallback: {:?}",
            d.route.rule_ids
        );
        assert!(
            d.route.model == "grok-4"
                || (d.route.model == "qwen2.5-coder-4b"
                    && d.route.rule_ids.iter().any(|r| r == "stage3:cold_load")),
            "unexpected fallback route {}: {:?}",
            d.route.model,
            d.route.rule_ids
        );
        assert!(!d.paused(), "{:?}", d.route.rule_ids);
        assert!(
            !d.route.rule_ids.iter().any(|r| r == "escalate:held_local"),
            "{:?}",
            d.route.rule_ids
        );
        assert!(
            !d.route
                .rule_ids
                .iter()
                .any(|r| r == super::super::task_steer::MODEL_MISSING_RULE),
            "{:?}",
            d.route.rule_ids
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_local_models_casual_turn_honors_held_cloud_model() {
        let dir = crate::harness::test_dir("live-stall-casual-no-local");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _online = nyx_core::offline::force_for_thread(false);
        let _gaming = super::super::gaming::ForceGamingGuard::set(Some(false));
        let _contend = super::super::contention::ForceContendedGuard::set(false);
        assert!(!super::super::escalate::local_resident());

        let mut reg = Registry::default();
        reg.entitlement.credential = Credential::ApiKey;
        let cloud = vec![
            ModelMeta {
                id: "grok-3".into(),
                context_length: Some(128_000),
                prices: nyx_core::model_registry::Prices {
                    prompt: Some(30_000),
                    cached: Some(10_000),
                    completion: Some(150_000),
                    ..nyx_core::model_registry::Prices::default()
                },
                efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
                tool_calling: Some(true),
                api_shape: Some("responses".into()),
                ..ModelMeta::default()
            },
            ModelMeta {
                id: "grok-4".into(),
                context_length: Some(256_000),
                prices: nyx_core::model_registry::Prices {
                    prompt: Some(120_000),
                    cached: Some(30_000),
                    completion: Some(600_000),
                    ..nyx_core::model_registry::Prices::default()
                },
                efforts: Some(vec!["low".into(), "medium".into(), "high".into()]),
                tool_calling: Some(true),
                api_shape: Some("responses".into()),
                ..ModelMeta::default()
            },
        ];
        reg.apply_refresh(&[Listing::new(SourceKind::XaiApi, cloud)], &[], 1);
        for rec in reg.models.values_mut() {
            rec.state = nyx_core::model_registry::ModelState::Live;
        }
        nyx_core::model_registry::store::save_registry(&dir, &reg).unwrap();
        super::super::table::rebuild(&dir, None, true, 999_998);

        let _turn = super::super::escalate::TurnScope::begin("s-casual-cloud-hold");
        super::super::escalate::hold("s-casual-cloud-hold", "grok-4");
        let call = RouteCall {
            provider: super::super::PROVIDER_XAI,
            class: "chat:default",
            model: "grok-3",
            episode: "ep-casual-cloud-hold",
            session: "s-casual-cloud-hold",
            text: "hey how is your day going",
            ..RouteCall::default()
        };
        let d = decide(&dir, &call, 1_000_030);
        assert_eq!(d.route.model, "grok-4", "{:?}", d.route.rule_ids);
        assert!(!d.on_device(), "{:?}", d.route.rule_ids);
        assert!(!d.paused(), "{:?}", d.route.rule_ids);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
