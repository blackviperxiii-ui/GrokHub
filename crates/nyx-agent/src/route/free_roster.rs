//! "Free — automatic", the I/O side of
//! [`nyx_core::model_registry::free_roster`]:
//!
//! - [`refresh`] reads OpenRouter's list of free models (metadata only: it
//!   never asks one for an answer) and keeps the last good one;
//! - [`choose`] is the model a turn starts on, [`next`] the ones it may move
//!   on to when that one is gone or down;
//! - [`check_send`] is the last look at a request before the wire. While
//!   free models only is picked, nothing that could cost money leaves.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nyx_core::model_registry::free_budget::FreeStop;
use nyx_core::model_registry::free_roster::{
    self as roster, chain, is_free_wire, Need, Privacy, Standing,
};
use nyx_core::model_registry::quota::OpenRouterQuota;
use nyx_core::model_registry::{provider_model_id, split_provider_model, Registry};
use serde::Serialize;
use serde_json::Value;

use super::cost_aware;
use super::providers::{self, openrouter};
use crate::client::{ClientError, ContentPart, InputItem, ResponsesRequest};
use crate::harness::{egress_dest, guard_provider, EgressReq, GateOutcome};

/// What a stopped request says.
pub const PAID_STOPPED: &str = "This request was stopped because it would have used a paid model.";
const NONE_SEES: &str =
    "None of the free models that can read images is available right now. Try again in a few minutes, or pick another model.";
const NONE_FITS: &str =
    "No free model is available right now. Try again in a few minutes, or pick another model.";
const OFF_ALONE: &str = "Free cloud models are turned off. Turn them on in Settings → AI models, or pick another model.";
/// The route rule of a turn the free order placed.
pub const RULE: &str = "openrouter:free_chain";
/// The route rule of a turn sent to the paid model the person picked.
pub const PICK_RULE: &str = "openrouter:pick";
const NO_VISION_RULE: &str = "openrouter:free_no_vision";
const NO_FIT_RULE: &str = "openrouter:free_none";
const DAY_SPENT_RULE: &str = "openrouter:free_day_spent";

/// OpenRouter takes a short `models` list; more free models than this are
/// reached by asking again.
const MODELS_PER_REQUEST: usize = 3;
/// A list that couldn't be read is asked for again after this.
const RETRY_MS: u64 = 5 * 60_000;
const READ_LIMIT: Duration = Duration::from_secs(20);

/// Whether only free models may answer ("Free — automatic", or a free model
/// you picked). It is the app's setting, in an agent's own folder too.
pub fn on(config_dir: &Path) -> bool {
    let app = nyx_core::agent_team::whose_home(config_dir).map(|(root, _)| root);
    openrouter::free_only(app.as_deref().unwrap_or(config_dir))
}

/// What the account and your settings let a free model do with a prompt.
pub fn privacy(config_dir: &Path) -> Privacy {
    let account = super::quota::standing(config_dir, nyx_core::now_ms()).openrouter;
    let routing = providers::routing();
    Privacy::new(
        account.free_training_disabled,
        &routing.data,
        routing.retain,
    )
}

/// What `req` needs of the model that takes it.
pub(super) fn need_of(req: &ResponsesRequest) -> Need {
    Need {
        tools: !req.tools.is_empty(),
        vision: req.input.iter().any(|i| {
            matches!(i, InputItem::Message { content, .. }
                if content.iter().any(|c| matches!(c, ContentPart::InputImage(_))))
        }),
        structured: req.text_format.is_some(),
        ctx_tokens: super::local_fit::request_tokens(req),
    }
}

/// The free models that may take a step now, first to last: `first` leads
/// when it can take it. One that just failed waits its turn out. Behind
/// `first`, `private` text goes only where nobody trains on it.
pub(super) fn next(
    config_dir: &Path,
    need: &Need,
    first: Option<&str>,
    private: bool,
    now_ms: u64,
) -> Vec<String> {
    let mut order = chain(&roster::load(config_dir), &privacy(config_dir), need, first);
    let benched = super::user_bench::load(config_dir);
    order.retain(|wire| {
        let id = provider_model_id(openrouter::ID, wire);
        !benched.matches_model(&id)
            && !super::live::cooling(config_dir, &id, now_ms)
            && (!private || Some(wire.as_str()) == first || cost_aware::keeps_quiet(wire))
    });
    order
}

/// The whole free order as your settings have it, whatever rests right now.
pub(crate) fn standing_order(config_dir: &Path) -> Vec<String> {
    chain(
        &roster::load(config_dir),
        &privacy(config_dir),
        &Need::default(),
        openrouter::pick(config_dir).as_deref(),
    )
}

/// The window every model of the free order has: what a chat can count on
/// whichever of them answers. `None` when none may.
pub fn window(config_dir: &Path) -> Option<u64> {
    let wires = standing_order(config_dir);
    (!wires.is_empty()).then(|| roster::limits(&roster::load(config_dir), &wires).context)
}

/// The free models the router may give a step on its own, first to last.
/// `account` and `providers` are what this decision already read.
///
/// When OpenRouter's list has been fetched, that order wins. Until then, free
/// models already in the local registry are enough: routing never waits on a
/// network probe for availability.
pub(super) fn lane_models(
    config_dir: &Path,
    need: &Need,
    private: bool,
    account: &OpenRouterQuota,
    providers: &[String],
    now_ms: u64,
) -> Vec<String> {
    let ready = providers.iter().any(|id| id == openrouter::ID)
        && account.permits(true)
        && account.limited_until_ms <= now_ms;
    if !ready {
        return Vec::new();
    }
    let need = cost_aware::with_room(*need);
    let mut order = next(config_dir, &need, None, private, now_ms);
    order.retain(|wire| cost_aware::may_send(wire, &need, private));
    if read_at(config_dir) > 0 {
        return order;
    }
    // Bundled list only: keep models the registry already knows, and add any
    // other free OpenRouter rows already saved so a just-connected account
    // still gets free-before-paid without a listing fetch.
    let reg = nyx_core::model_registry::store::load_registry(config_dir);
    let prefix = format!("{}/", openrouter::ID);
    let mut known: Vec<String> = reg
        .models
        .keys()
        .filter_map(|id| {
            let wire = id.strip_prefix(&prefix)?;
            providers::is_free_model(id)
                .then(|| wire.to_string())
                .filter(|w| cost_aware::may_send(w, &need, private))
        })
        .collect();
    order.retain(|w| known.iter().any(|k| k == w));
    for w in known.drain(..) {
        if !order.iter().any(|o| o == &w) {
            order.push(w);
        }
    }
    order
}

/// The models from the front of `order` that go in one request: they share
/// one privacy setting, which a request states once.
pub(super) fn request_models(config_dir: &Path, order: &[String]) -> Vec<String> {
    let privacy = privacy(config_dir);
    let collects = order.first().is_some_and(|id| privacy.collects(id));
    order
        .iter()
        .take_while(|id| privacy.collects(id) == collects)
        .take(MODELS_PER_REQUEST)
        .cloned()
        .collect()
}

/// Whether a request to exactly these models may use providers that keep
/// prompts. Only ever for free models your settings allow that for.
pub(super) fn collects(config_dir: &Path, sent: &[&str]) -> bool {
    if !sent.iter().all(|id| is_free_wire(id)) {
        return false;
    }
    let privacy = privacy(config_dir);
    sent.iter()
        .all(|id| privacy.allows(id) && privacy.collects(id))
}

/// How a failed free model is passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Skip {
    /// The model asked for is gone: OpenRouter tried no other.
    One,
    /// The model that was answering failed, and no other was tried.
    Answering,
    /// OpenRouter tried every model of the request.
    All,
}

/// Whether the next free model may take a call that failed with `err`.
/// `None`: the next would fail the same way (the account, the prompt, a stop).
pub(super) fn skip(err: &ClientError) -> Option<Skip> {
    match err {
        _ if super::live::policy_refused(err) || super::live::no_endpoint(err) => Some(Skip::One),
        ClientError::Protocol(m)
            if m.starts_with("HTTP 404") || m.contains("not a valid model") =>
        {
            Some(Skip::One)
        }
        ClientError::Server { status: 404, .. } => Some(Skip::One),
        ClientError::Server {
            status: 500..=599, ..
        } => Some(Skip::All),
        // The model's own provider is full. A limit on every free model is
        // `FreePool`, and the gate's to wait out.
        ClientError::FreeModelBusy { .. } => Some(Skip::All),
        // It began to answer, and stopped before it was done.
        ClientError::CutOff(_) | ClientError::Disconnect | ClientError::IdleTimeout => {
            Some(Skip::Answering)
        }
        ClientError::Protocol(m) if m.starts_with("provider reply") => Some(Skip::Answering),
        _ => None,
    }
}

// ---- The pick -----------------------------------------------------------------

/// Where the person's choice sends a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Choice {
    /// To this model (its registry id), under this route rule.
    Model(String, &'static str),
    /// Nowhere: no free model can take it, for this rule's reason.
    None(&'static str),
}

/// The turn a choice is made for.
#[derive(Debug, Clone, Copy)]
pub(super) struct Step {
    pub need: Need,
    pub sensitive: bool,
    /// Its text holds something private.
    pub private: bool,
    /// A person waits for the answer (a paid pick answers only those).
    pub facing: bool,
    /// The router already gave the step to this computer's own model.
    pub local: bool,
}

/// The model your choice in the model selector gives `step`. `None`: the
/// router's own pick stands.
pub(super) fn choose(config_dir: &Path, step: &Step, now_ms: u64) -> Option<Choice> {
    let free = on(config_dir);
    let pick = openrouter::pick(config_dir);
    let asked_for = pick.is_some() && step.facing;
    if !asked_for && (!free || step.local) {
        return None;
    }
    let ready = providers::usable(config_dir, providers::call_data(step.sensitive))
        .iter()
        .any(|id| id == openrouter::ID);
    let account = super::quota::standing(config_dir, now_ms).openrouter;
    let ready = ready && account.permits(free) && account.limited_until_ms <= now_ms;
    if !free {
        let id = provider_model_id(openrouter::ID, &pick?);
        return (ready && !super::live::cooling(config_dir, &id, now_ms))
            .then_some(Choice::Model(id, PICK_RULE));
    }
    // What is too long for a model is made to fit before it goes (`free_fit`).
    let need = Need {
        ctx_tokens: 0,
        ..step.need
    };
    let first = ready
        .then(|| next(config_dir, &need, pick.as_deref(), step.private, now_ms))
        .and_then(|order| order.into_iter().next());
    if first.is_none() && step.local {
        return None;
    }
    Some(match first {
        Some(wire) => Choice::Model(provider_model_id(openrouter::ID, &wire), RULE),
        None if account.free_daily_remaining == Some(0) => Choice::None(DAY_SPENT_RULE),
        None if step.need.vision => Choice::None(NO_VISION_RULE),
        None => Choice::None(NO_FIT_RULE),
    })
}

/// Put `choice` on the route the router made.
pub(super) fn apply(choice: &Choice, route: &mut super::Route, reg: &Registry) {
    route.effort = None;
    route.base = None;
    route.settings = None;
    route.needs_confirm = None;
    match choice {
        Choice::Model(id, rule) => {
            let name = reg.get(id).map_or(id.as_str(), |r| r.meta.id.as_str());
            route.reason = if *rule == PICK_RULE {
                format!("You picked {name}.")
            } else if *rule != RULE {
                format!("{name} is the cheapest model that can take this.")
            } else {
                format!("Free models only is on, and {name} is the first one that can take this.")
            };
            route.provider = openrouter::ID.into();
            route.model.clone_from(id);
            route.cost_class = super::CostClass::NewProvider;
            route.no_route = false;
            route.replaced = None;
            route.rule_ids.push((*rule).into());
        }
        Choice::None(rule) => {
            route.no_route = true;
            route.rule_ids.push((*rule).into());
        }
    }
}

/// What a call says when no free model is left to take it.
pub(super) fn none_left(need: &Need) -> &'static str {
    if need.vision {
        NONE_SEES
    } else {
        NONE_FITS
    }
}

/// What a turn no free model could take says, by its route rule.
pub(super) fn pause_text(rule: &str) -> Option<&'static str> {
    match rule {
        NO_VISION_RULE => Some(NONE_SEES),
        NO_FIT_RULE => Some(NONE_FITS),
        cost_aware::OFF_RULE => Some(OFF_ALONE),
        // The line the gate stops a turn with, which the chat knows.
        DAY_SPENT_RULE => Some(FreeStop::DailyCap { until_ms: 0 }.message()),
        _ => None,
    }
}

// ---- The last look ------------------------------------------------------------

fn stopped() -> ClientError {
    ClientError::Protocol(PAID_STOPPED.into())
}

/// Refuse a request to a paid service (`url`) while only free models may
/// answer. A server on this computer costs nothing.
pub(crate) fn check_paid_service(config_dir: &Path, url: &str) -> Result<(), ClientError> {
    if on(config_dir) && !crate::client::loopback_http(url) {
        return Err(stopped());
    }
    Ok(())
}

/// The last look at a provider request, right before it is sent: while only
/// free models may answer, it must name free models and nothing that is
/// billed apart from the model.
pub(super) fn check_send(config_dir: &Path, url: &str, body: &Value) -> Result<(), ClientError> {
    // A free model the router picked is held to the same: its request never
    // names a paid model, so a paid answer is always a decision of its own.
    let free = body["model"].as_str().is_some_and(providers::is_free_model);
    let strict = on(config_dir) || (free && super::free_gate::routed().is_some());
    if !strict || crate::client::loopback_http(url) || costs_nothing(url, body) {
        return Ok(());
    }
    Err(stopped())
}

/// Whether OpenRouter bills nothing for `body` sent to `url`: every model it
/// may use is free, and it asks for no add-on. A field this app doesn't know
/// to be free counts as one.
fn costs_nothing(url: &str, body: &Value) -> bool {
    const FIELDS: &[&str] = &[
        "model",
        "models",
        "messages",
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "provider",
        "session_id",
        "stream",
        "stream_options",
        "usage",
        "max_tokens",
        "max_completion_tokens",
        "temperature",
        "top_p",
        "top_k",
        "min_p",
        "seed",
        "stop",
        "frequency_penalty",
        "presence_penalty",
        "repetition_penalty",
        "reasoning",
        "reasoning_effort",
        "include_reasoning",
        "response_format",
        "structured_outputs",
    ];
    let openrouter = url.starts_with("https://")
        && providers::is_openrouter_host(&egress_dest(url))
        && url.ends_with("/chat/completions");
    let free = |id: &Value| id.as_str().is_some_and(is_free_wire);
    let list = |name: &str, ok: &dyn Fn(&Value) -> bool| match &body[name] {
        Value::Null => true,
        Value::Array(all) => all.iter().all(ok),
        _ => false,
    };
    openrouter
        && body
            .as_object()
            .is_some_and(|b| b.keys().all(|k| FIELDS.contains(&k.as_str())))
        && free(&body["model"])
        && list("models", &free)
        // Any other kind is a tool OpenRouter runs, and bills.
        && list("tools", &|t| t["type"] == "function")
        // A PDF goes through a parser that is billed by the page.
        && list("messages", &|m| {
            m["content"].as_array().is_none_or(|parts| {
                parts
                    .iter()
                    .all(|p| matches!(p["type"].as_str(), Some("text" | "image_url")))
            })
        })
}

// ---- What the pickers show ----------------------------------------------------

/// Why "Free — automatic" passes a model over, or that it needs a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Note {
    /// The OpenRouter account keeps out models that may train on prompts.
    AccountPrivacy,
    /// This app's own privacy settings do.
    AppPrivacy,
    /// It just failed, and is tried again soon.
    Resting,
    /// OpenRouter reports trouble with every free server it has.
    Degraded,
    /// A name that moves to a newer model without notice.
    Alias,
}

/// One free model, as the model selector and Settings list it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub tools: bool,
    pub vision: bool,
    /// Whether its providers train on prompts. `None`: nobody says.
    pub trains: Option<bool>,
    /// Whether they keep prompts.
    pub retains: Option<bool>,
    /// Its place in the automatic order, from 1. `None`: not in it.
    pub place: Option<usize>,
    pub note: Option<Note>,
}

/// The free models as saved: the automatic order first, then the others by
/// name.
pub fn listed(config_dir: &Path, now_ms: u64) -> Vec<Listed> {
    let saved = roster::load(config_dir);
    let privacy = privacy(config_dir);
    let order = chain(&saved, &privacy, &Need::default(), None);
    let mut rows: Vec<Listed> = saved
        .models
        .iter()
        .map(|m| {
            let (trains, retains) = roster::data_use(&m.id);
            let resting = || {
                super::live::cooling(
                    config_dir,
                    &provider_model_id(openrouter::ID, &m.id),
                    now_ms,
                )
            };
            let note = if !privacy.allows(&m.id) {
                Some(
                    if privacy.account_blocks_training && trains != Some(false) {
                        Note::AccountPrivacy
                    } else {
                        Note::AppPrivacy
                    },
                )
            } else {
                match m.standing {
                    Standing::Alias => Some(Note::Alias),
                    Standing::Degraded => Some(Note::Degraded),
                    Standing::Ok | Standing::Unchecked => resting().then_some(Note::Resting),
                }
            };
            Listed {
                id: m.id.clone(),
                name: m.name.clone(),
                tools: m.tools,
                vision: m.vision,
                trains,
                retains,
                place: order.iter().position(|id| *id == m.id).map(|i| i + 1),
                note,
            }
        })
        .collect();
    rows.sort_by_cached_key(|r| (r.place.unwrap_or(usize::MAX), r.name.to_lowercase()));
    rows
}

/// When OpenRouter's list was last read. 0: only the bundled one is known.
pub fn read_at(config_dir: &Path) -> u64 {
    roster::load(config_dir).fetched_ms
}

/// Your privacy setting changed: what it refused before may go now.
pub fn privacy_changed(config_dir: &Path) {
    super::live::clear_free_cool(config_dir);
    let _ = crate::free_response_cache::clear(config_dir);
}

// ---- Reading the list ---------------------------------------------------------

/// One folder's reads: one at a time, and how the last one ended.
#[derive(Default)]
struct Reads {
    ended: Option<(Instant, Result<(), String>)>,
    tried_ms: u64,
}

fn reads(config_dir: &Path) -> Arc<Mutex<Reads>> {
    static READS: Mutex<BTreeMap<PathBuf, Arc<Mutex<Reads>>>> = Mutex::new(BTreeMap::new());
    READS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(config_dir.to_path_buf())
        .or_default()
        .clone()
}

/// Read OpenRouter's free models now. A caller that arrives while another
/// is reading waits and takes that answer. On an error the saved list stands.
pub fn refresh(config_dir: &Path, now_ms: u64) -> Result<(), String> {
    let asked = Instant::now();
    let reads = reads(config_dir);
    let mut last = reads.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((ended, result)) = &last.ended
        && *ended >= asked
    {
        return result.clone();
    }
    let result = read_now(config_dir, now_ms);
    last.tried_ms = now_ms;
    last.ended = Some((Instant::now(), result.clone()));
    result
}

/// [`refresh`], when the saved list is over four hours old or from before
/// this key was connected. `force` reads it whatever its age (back online).
/// Quiet: a failure is tried again in five minutes.
pub fn refresh_if_due(config_dir: &Path, force: bool, now_ms: u64) {
    let Some(p) = providers::provider(config_dir, openrouter::ID) else {
        return;
    };
    if openrouter::link(config_dir) != openrouter::Link::On {
        return;
    }
    let saved = roster::load(config_dir);
    let due = force || saved.stale(now_ms) || p.added_at > saved.fetched_ms;
    let waiting = {
        let reads = reads(config_dir);
        let last = reads.lock().unwrap_or_else(|e| e.into_inner());
        let failed = matches!(&last.ended, Some((_, Err(_))));
        failed && now_ms.saturating_sub(last.tried_ms) < RETRY_MS && p.added_at <= last.tried_ms
    };
    if due && (force || !waiting) {
        let _ = refresh(config_dir, now_ms);
    }
}

fn read_now(config_dir: &Path, now_ms: u64) -> Result<(), String> {
    let p = providers::provider(config_dir, openrouter::ID).ok_or("OpenRouter isn't connected")?;
    let key = providers::key(config_dir, &p.id).ok_or("no OpenRouter key")?;
    let headers = p.headers(&key);
    let get = |path: &str| {
        let url = format!("{}{path}", p.api_root());
        if let GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } =
            guard_provider(config_dir, &EgressReq::new(&url, &[]))
        {
            return Err(reason);
        }
        let r = providers::transport_for(config_dir).get_within(&url, &headers, READ_LIMIT)?;
        Ok((r.status, r.body))
    };
    let (read, listing) = roster::read(&get, &roster::load(config_dir), now_ms)?;
    roster::save(config_dir, &read)?;
    let _ = providers::keep_listing(config_dir, &p, &listing, now_ms);
    super::live::clear_free_cool(config_dir);
    Ok(())
}

/// `model` (a registry id) as OpenRouter's own id when it is free there.
pub(super) fn free_wire(model: &str) -> Option<&str> {
    split_provider_model(model)
        .filter(|(provider, wire)| *provider == openrouter::ID && is_free_wire(wire))
        .map(|(_, wire)| wire)
}

thread_local! {
    static SERVED: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

/// The model a reply on this thread says wrote it, for [`shown_name`].
pub(super) fn note_served(model: &str) {
    SERVED.with(|s| s.set(Some(model.to_string())));
}

/// What the chat calls the free model that answered: the one OpenRouter says it
/// used, when a request named several, else `model`. Without the maker and the
/// "(free)" OpenRouter puts around it.
pub(super) fn shown_name(config_dir: &Path, model: &str) -> Option<String> {
    let asked = free_wire(model)?;
    let served = SERVED.with(|s| s.take());
    let models = roster::load(config_dir).models;
    let named = |id: &str| {
        models
            .iter()
            .find(|m| m.id == id || m.id.strip_suffix(":free") == Some(id))
    };
    let name = &served
        .as_deref()
        .and_then(named)
        .or_else(|| named(asked))?
        .name;
    let name = name.trim().trim_end_matches("(free)").trim_end();
    Some(name.split_once(": ").map_or(name, |(_, n)| n).to_string())
}

#[cfg(test)]
#[path = "free_roster_tests.rs"]
mod tests;
