//! The `route` record on each model-call span.
//! Records hold ids, counts and one plain sentence. Never prompt text, never secrets.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use nyx_core::model_registry::profile::RuntimeSettings;

use crate::harness::{span_path, Span, SpanTail};

/// Span session for model calls (shared with [`super::cabin::MODEL_TRACE`]).
pub const ROUTE_TRACE: &str = super::cabin::MODEL_TRACE;

/// Provider, model and effort.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub provider: String,
    pub model: String,
    /// `None` sends no reasoning field.
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouteSignals {
    pub failures: u32,
    /// VerifyGate's last word on this episode (`ok` / `reject`), or `null`.
    pub verify: Option<String>,
    pub origin: Option<String>,
    /// This call's wall time, ms.
    pub latency: Option<u64>,
    /// `local_only` when sensitive data with no cloud grant kept the step on the device (R3a; off by default).
    pub privacy: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteTokens {
    #[serde(rename = "in")]
    pub input: u64,
    pub cached: u64,
    pub out: u64,
    pub reasoning: u64,
}

/// Cost of a model switch on this call: uncached tokens re-read, load time,
/// and a short reason id. Numbers and ids only — never prompt text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteSwitch {
    /// Prompt tokens that were not served from cache after the switch.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub reuncached_tokens: u64,
    /// How long the on-device model took to load or swap, ms.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub load_ms: u64,
    /// Why the switch happened (`model_switch`, a free-switch rule such as
    /// `switch:cold`, a pin rule, a handoff rule).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl RouteSwitch {
    pub fn is_empty(&self) -> bool {
        self.reuncached_tokens == 0 && self.load_ms == 0 && self.reason.is_empty()
    }
}

/// On-device runtime stats for one call, from llama-server timings and the
/// launch that answered. Fixed-size numbers and short labels only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouteLocal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decode_tps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ngl: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_cpu_moe: Option<u32>,
    /// KV cache type label (`q8_0`, `q4_0`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kv: String,
    /// GPU/CPU backend label (`CUDA`, `Vulkan`, `CPU`, …).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub backend: String,
    /// Share of drafted tokens accepted this reply, 0–1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_accept: Option<f64>,
}

impl RouteLocal {
    pub fn is_empty(&self) -> bool {
        self.decode_tps.is_none()
            && self.prompt_tps.is_none()
            && self.ctx.is_none()
            && self.ngl.is_none()
            && self.n_cpu_moe.is_none()
            && self.kv.is_empty()
            && self.backend.is_empty()
            && self.draft_accept.is_none()
    }
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

fn switch_none(s: &Option<RouteSwitch>) -> bool {
    s.as_ref().is_none_or(RouteSwitch::is_empty)
}

fn local_none(l: &Option<RouteLocal>) -> bool {
    l.as_ref().is_none_or(RouteLocal::is_empty)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouteOutcome {
    pub ok: bool,
    pub verify: Option<String>,
    pub tokens: RouteTokens,
    pub cost_usd: f64,
    /// R2b: the call hit the plan's usage limit (429 `free-usage-exhausted`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub limit: bool,
    /// Hosted search the reply ran and was billed for.
    #[serde(default, skip_serializing_if = "crate::client::HostedUsage::is_empty")]
    pub hosted: crate::client::HostedUsage,
    /// Pages the reply cited.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sources: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `{span_id, episode, step, class, d, ctx_tokens, signals, candidates_n,
/// chosen, prev, rule_ids, reason, outcome}` plus `used` (what the call
/// really sent) and `settings` (the profile's runtime settings for `chosen`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RouteRecord {
    #[serde(default)]
    pub span_id: String,
    #[serde(default)]
    pub episode: String,
    #[serde(default)]
    pub step: u32,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub d: f64,
    #[serde(default)]
    pub ctx_tokens: u64,
    #[serde(default)]
    pub signals: RouteSignals,
    #[serde(default)]
    pub candidates_n: u32,
    /// What the router picked. Its model and effort are sent for listed classes.
    #[serde(default)]
    pub chosen: Chosen,
    /// The previous route's pick in the same episode, if any.
    #[serde(default)]
    pub prev: Option<Chosen>,
    #[serde(default)]
    pub rule_ids: Vec<String>,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub outcome: Option<RouteOutcome>,
    /// What the call actually sent.
    #[serde(default)]
    pub used: Chosen,
    /// The pick was logged only (an unlisted class, or an R0 record).
    #[serde(default)]
    pub shadow: bool,
    /// The episode is in the accuracy guard's internal control arm. Never shown.
    #[serde(default)]
    pub holdout: bool,
    #[serde(default)]
    pub settings: Option<RuntimeSettings>,
    /// R2b: the sent route's cost class (`included`, `autonomous_premium`, `premium`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cost_class: String,
    /// R3a self-tuning: `canary:<candidate>` when a canary served the step,
    /// `shadow:<candidate>` when one was computed next to it (`!` when it broke a filter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune: Option<String>,
    /// How long the router's decision took, per step (µs). Speed only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub timing_us: BTreeMap<String, u32>,
    /// Brain 2: the turn's goal (`speed`, `quality`, `cost`, `balanced`) and
    /// the policy row's reason, empty when no Brief named one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal_reason: String,
    /// An on-device step: the governor's level (`normal`, `throttle`,
    /// `ramp_up`) and the installed model's hardware tier (`T1`…`T5`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gov_state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier: String,
    /// This request rewrote the cached prompt prefix: where, and why. Its
    /// cache share drops with it, so the cause sits next to the numbers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_break: Option<BreakNote>,
    /// The exact request this call sent, by hash (`harness::replay`); empty
    /// when none was stored (no learned-tier key, the store switched off, or
    /// an on-device step).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request: String,
    /// Failover PR 7: models that stopped inside this call and the ones that
    /// took over, in order. Empty on any call that never switched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoffs: Vec<HandoffLine>,
    /// Model-switch cost on this call (re-read tokens, load ms, reason).
    #[serde(default, skip_serializing_if = "switch_none")]
    pub switch: Option<RouteSwitch>,
    /// On-device runtime for this call (tok/s, placement, draft accept).
    #[serde(default, skip_serializing_if = "local_none")]
    pub local: Option<RouteLocal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<RouteComparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<RouteExecution>,
    /// Turn outcome, swap cost and fallback reason, as telemetry keeps them.
    /// Set by `route_log` on calls of a user turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<nyx_core::route_telemetry::TurnDetail>,
}

/// Policy-weighted alternatives evaluated with the same live eligibility
/// snapshot. They were never sent and have no measured answer or cost.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteComparison {
    pub cost_weighted: Option<Chosen>,
    pub quality_weighted: Option<Chosen>,
    /// The warm-runtime admission signal, not a clearance for every model.
    pub warm_local_eligible: bool,
}

/// Transport status is not answer correctness; verification is separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteExecution {
    Completed,
    Failed,
    Unobserved,
}

/// One model switch inside a call (failover PR 7): the model that stopped,
/// the one that took over, and the rule that names why it stopped
/// (`handoff:limit`, `handoff:credit`, `handoff:outage`, …). Ids and a rule
/// only — never prompt text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffLine {
    pub from: String,
    pub to: String,
    pub rule: String,
}

/// Where a request first stopped repeating the one before it, and why
/// ([`crate::prefix_guard::PrefixBreak`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakNote {
    /// `system`, `tools` or `input`.
    pub part: String,
    /// Segment index in cache order.
    pub index: u32,
    /// `compaction`, `trim`, `model_switch`, `effort_switch`, `tools_appended` or `unexpected`.
    pub reason: String,
}

impl From<&crate::prefix_guard::PrefixBreak> for BreakNote {
    fn from(b: &crate::prefix_guard::PrefixBreak) -> Self {
        Self {
            part: b.part.as_str().to_string(),
            index: u32::try_from(b.index).unwrap_or(u32::MAX),
            reason: b.reason.as_str().to_string(),
        }
    }
}

/// Last on-device load/swap duration, ms. Set by the sidecar; taken once into
/// the route record for the call that paid it.
static LAST_LOAD_MS: AtomicU64 = AtomicU64::new(0);
static LAST_REPLY_TIMINGS: Mutex<Option<serde_json::Value>> = Mutex::new(None);

/// Record how long the sidecar took to become ready (ms).
pub fn note_load_ms(ms: u64) {
    if ms > 0 {
        LAST_LOAD_MS.store(ms, Ordering::SeqCst);
    }
}

/// Take the pending load duration, clearing it. `0` when none.
pub fn take_load_ms() -> u64 {
    LAST_LOAD_MS.swap(0, Ordering::SeqCst)
}

/// Stash llama-server `timings` from the reply that just finished.
pub fn note_reply_timings(timings: &serde_json::Value) {
    if timings.is_null() || !timings.is_object() {
        return;
    }
    *LAST_REPLY_TIMINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some(timings.clone());
}

/// Take the pending reply timings, clearing them.
pub fn take_reply_timings() -> Option<serde_json::Value> {
    LAST_REPLY_TIMINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// Short switch reason from prefix-break, handoffs, or pin/escalation rules.
pub fn switch_reason(
    prefix_break: Option<&BreakNote>,
    handoffs: &[HandoffLine],
    rule_ids: &[String],
) -> String {
    if let Some(b) = prefix_break.filter(|b| !b.reason.is_empty()) {
        return b.reason.clone();
    }
    if let Some(h) = handoffs.last().filter(|h| !h.rule.is_empty()) {
        return h.rule.clone();
    }
    for id in rule_ids {
        if id.starts_with("switch:")
            || id.starts_with("pin:")
            || id.starts_with("handoff:")
            || id == "model:stronger"
            || id == "model:next"
            || id.starts_with("local:escalate")
            || id.contains("model_switch")
        {
            return id.clone();
        }
    }
    String::new()
}

/// Build [`RouteSwitch`] when the call changed models or paid a load.
pub fn switch_cost(
    prev: Option<&Chosen>,
    used: &Chosen,
    tokens: &RouteTokens,
    load_ms: u64,
    reason: &str,
) -> Option<RouteSwitch> {
    let switched = prev.is_some_and(|p| !p.model.is_empty() && p.model != used.model);
    if !switched && load_ms == 0 {
        return None;
    }
    let reuncached = if switched {
        tokens.input.saturating_sub(tokens.cached)
    } else {
        0
    };
    let reason = if reason.is_empty() && switched {
        "model_switch".to_string()
    } else {
        reason.to_string()
    };
    let s = RouteSwitch {
        reuncached_tokens: reuncached,
        load_ms,
        reason,
    };
    (!s.is_empty()).then_some(s)
}

/// Fill [`RouteLocal`] from a llama-server reply's `timings` object and
/// optional launch placement. Returns `None` when nothing useful is present.
pub fn local_from_timings(
    timings: &serde_json::Value,
    ctx: Option<u32>,
    ngl: Option<u32>,
    n_cpu_moe: Option<u32>,
    kv: &str,
    backend: &str,
) -> Option<RouteLocal> {
    let decode = timings
        .get("predicted_per_second")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite() && *n > 0.0);
    let prompt = timings
        .get("prompt_per_second")
        .and_then(|v| v.as_f64())
        .filter(|n| n.is_finite() && *n > 0.0);
    let drafted = timings.get("draft_n").and_then(|v| v.as_u64()).unwrap_or(0);
    let accepted = timings
        .get("draft_n_accepted")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let draft_accept = (drafted > 0).then(|| accepted.min(drafted) as f64 / drafted as f64);
    let local = RouteLocal {
        decode_tps: decode,
        prompt_tps: prompt,
        ctx,
        ngl,
        n_cpu_moe,
        kv: kv.to_string(),
        backend: backend.to_string(),
        draft_accept,
    };
    (!local.is_empty()).then_some(local)
}

// `d` and `cost_usd` are finite (rounded rules and token math), so equality is total.
impl Eq for RouteRecord {}

/// A multi-turn task should get at least this share of its prompt from the cache.
pub const CACHE_FLOOR_PCT: u64 = 80;

/// Lines of the model-call log kept followed in memory: the most any reader
/// scans (the week's spend and the accuracy guard).
pub const ROUTE_TAIL_LINES: usize = 20_000;

static ROUTE_TAIL: Mutex<Option<SpanTail<(u64, RouteRecord)>>> = Mutex::new(None);

fn keep_route(s: Span) -> Option<(u64, RouteRecord)> {
    s.route.map(|r| (s.ts_ms, *r))
}

/// Route records in the newest `lines` lines of the model-call log,
/// `(ts_ms, record)`, oldest first: what `read_spans_tail` over the log
/// returns, from a tail kept in memory that parses only lines appended since
/// the last read.
pub fn route_records(config_dir: &Path, lines: usize) -> Vec<(u64, RouteRecord)> {
    with_route_records(config_dir, lines, |records| records.cloned().collect())
}

/// [`route_records`] borrowed: `f` reads them in place, with no copy.
pub fn with_route_records<R>(
    config_dir: &Path,
    lines: usize,
    f: impl FnOnce(&mut dyn Iterator<Item = &(u64, RouteRecord)>) -> R,
) -> R {
    let path = span_path(config_dir, ROUTE_TRACE);
    let mut slot = ROUTE_TAIL.lock().unwrap_or_else(|e| e.into_inner());
    let tail = match slot.take() {
        Some(t) if t.path() == path => slot.insert(t),
        _ => slot.insert(SpanTail::new(path, ROUTE_TAIL_LINES, keep_route)),
    };
    tail.refresh();
    let mut records = tail.newest_iter(lines.min(ROUTE_TAIL_LINES));
    f(&mut records)
}

/// The model and `provider/class` label of `episode`'s newest call at or
/// after `since_ms`, from `(ts_ms, record)` pairs oldest first: what produced
/// that chat's reply. Another chat's calls never count, however recent. A
/// part the record leaves empty is `None`.
pub fn turn_route<'a>(
    records: impl IntoIterator<Item = &'a (u64, RouteRecord)>,
    episode: &str,
    since_ms: u64,
) -> (Option<String>, Option<String>) {
    let Some((_, r)) = records
        .into_iter()
        .filter(|(ts_ms, r)| *ts_ms >= since_ms && r.episode == episode)
        .last()
    else {
        return (None, None);
    };
    let pick = |used: &str, chosen: &str| {
        let s = if used.is_empty() { chosen } else { used };
        (!s.is_empty()).then(|| s.to_string())
    };
    let model = pick(&r.used.model, &r.chosen.model);
    let label = match (pick(&r.used.provider, &r.chosen.provider), r.class.as_str()) {
        (None, "") => None,
        (None, class) => Some(class.to_string()),
        (Some(provider), "") => Some(provider),
        (Some(provider), class) => Some(format!("{provider}/{class}")),
    };
    (model, label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(episode: &str, model: &str) -> RouteRecord {
        RouteRecord {
            episode: episode.into(),
            class: "chat:default".into(),
            used: Chosen {
                provider: "xai".into(),
                model: model.into(),
                effort: None,
            },
            ..RouteRecord::default()
        }
    }

    #[test]
    fn turn_route_takes_this_chats_record_only() {
        // Two chats run at once: B's call lands after A's.
        let records = vec![
            (90, rec("shell-a", "grok-old")),
            (100, rec("shell-a", "grok-4.7")),
            (105, rec("shell-b", "grok-4.3")),
        ];
        assert_eq!(
            turn_route(&records, "shell-a", 100),
            (Some("grok-4.7".into()), Some("xai/chat:default".into()))
        );
        assert_eq!(
            turn_route(&records, "shell-b", 100),
            (Some("grok-4.3".into()), Some("xai/chat:default".into()))
        );
        // A call from before this turn started is not this turn's.
        assert_eq!(turn_route(&records, "shell-a", 101), (None, None));
    }

    #[test]
    fn legacy_route_record_with_budget_pct_loads_and_keeps_cost_usd() {
        let legacy = r#"{"episode":"ep-1","class":"chat:default","signals":{"failures":0,"verify":null,"origin":"user","latency":120,"budget_pct":85,"privacy":null},"outcome":{"ok":true,"tokens":{"in":100,"cached":0,"out":50,"reasoning":0},"cost_usd":0.42}}"#;
        let parsed: RouteRecord = serde_json::from_str(legacy).expect("legacy route record loads");
        assert_eq!(parsed.episode, "ep-1");
        assert_eq!(parsed.signals.origin.as_deref(), Some("user"));
        assert!((parsed.outcome.expect("outcome").cost_usd - 0.42).abs() < 1e-9);
        assert_eq!(parsed.switch, None);
        assert_eq!(parsed.local, None);
    }

    #[test]
    fn old_route_records_without_switch_or_local_still_deserialize() {
        let old = r#"{
            "span_id":"s1","episode":"ep","step":1,"class":"chat:default","d":0.5,
            "ctx_tokens":100,"signals":{"failures":0},"candidates_n":1,
            "chosen":{"provider":"xai","model":"grok-4.7","effort":null},
            "prev":null,"rule_ids":[],"reason":"ok","outcome":null,
            "used":{"provider":"xai","model":"grok-4.7","effort":null},
            "shadow":false,"holdout":false,"settings":null
        }"#;
        let r: RouteRecord = serde_json::from_str(old).expect("old record");
        assert_eq!(r.switch, None);
        assert_eq!(r.local, None);
        assert_eq!(r.episode, "ep");
    }

    #[test]
    fn switch_and_local_fields_round_trip() {
        let mut r = rec("ep-rt", "local:qwen");
        r.switch = Some(RouteSwitch {
            reuncached_tokens: 1_200,
            load_ms: 850,
            reason: "pin:upgrade".into(),
        });
        r.local = Some(RouteLocal {
            decode_tps: Some(42.5),
            prompt_tps: Some(310.2),
            ctx: Some(16_384),
            ngl: Some(33),
            n_cpu_moe: Some(4),
            kv: "q8_0".into(),
            backend: "CUDA".into(),
            draft_accept: Some(0.65),
        });
        let json = serde_json::to_string(&r).unwrap();
        let back: RouteRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back.switch, r.switch);
        assert_eq!(back.local.as_ref().unwrap().decode_tps, Some(42.5));
        assert_eq!(back.local.as_ref().unwrap().prompt_tps, Some(310.2));
        assert_eq!(back.local.as_ref().unwrap().draft_accept, Some(0.65));
        assert_eq!(back.local.as_ref().unwrap().ctx, Some(16_384));
        assert!(!json.contains("PROMPT"));
        let plain = rec("ep-plain", "grok-4.7");
        let plain_json = serde_json::to_string(&plain).unwrap();
        assert!(!plain_json.contains("\"switch\""));
        assert!(!plain_json.contains("\"local\""));
        assert!(!plain_json.contains("decode_tps"));
    }

    #[test]
    fn fake_local_reply_timings_fill_decode_and_prompt_tps() {
        let timings = serde_json::json!({
            "predicted_per_second": 42.5,
            "prompt_per_second": 310.2,
            "draft_n": 100,
            "draft_n_accepted": 65
        });
        let local = local_from_timings(&timings, Some(8192), Some(33), Some(2), "q4_0", "Vulkan")
            .expect("timings fill local");
        assert_eq!(local.decode_tps, Some(42.5));
        assert_eq!(local.prompt_tps, Some(310.2));
        assert_eq!(local.ctx, Some(8192));
        assert_eq!(local.ngl, Some(33));
        assert_eq!(local.n_cpu_moe, Some(2));
        assert_eq!(local.kv, "q4_0");
        assert_eq!(local.backend, "Vulkan");
        assert_eq!(local.draft_accept, Some(0.65));
    }

    #[test]
    fn a_swap_fills_load_ms_and_reuncached_tokens() {
        let prev = Chosen {
            provider: "local".into(),
            model: "local:light".into(),
            effort: None,
        };
        let used = Chosen {
            provider: "local".into(),
            model: "local:standard".into(),
            effort: None,
        };
        let tokens = RouteTokens {
            input: 4_000,
            cached: 500,
            out: 80,
            reasoning: 0,
        };
        let s = switch_cost(Some(&prev), &used, &tokens, 1_250, "model_switch")
            .expect("swap fills switch");
        assert_eq!(s.load_ms, 1_250);
        assert_eq!(s.reuncached_tokens, 3_500);
        assert_eq!(s.reason, "model_switch");
        assert!(switch_cost(Some(&used), &used, &tokens, 0, "").is_none());
    }

    #[test]
    fn stash_load_ms_and_reply_timings_round_trip_into_fields() {
        let _ = take_load_ms();
        let _ = take_reply_timings();
        note_load_ms(987);
        note_reply_timings(&serde_json::json!({
            "predicted_per_second": 55.0,
            "prompt_per_second": 200.0,
            "draft_n": 40,
            "draft_n_accepted": 30
        }));
        assert_eq!(take_load_ms(), 987);
        assert_eq!(take_load_ms(), 0);
        let t = take_reply_timings().expect("timings stashed");
        let local = local_from_timings(&t, Some(4096), Some(16), None, "q8_0", "CPU")
            .expect("local from stash");
        assert_eq!(local.decode_tps, Some(55.0));
        assert_eq!(local.prompt_tps, Some(200.0));
        assert_eq!(local.draft_accept, Some(0.75));
        assert!(take_reply_timings().is_none());
    }

    #[test]
    fn filled_switch_and_local_hold_no_prompt_text() {
        let secret = "PROMPT-FIXTURE bank PIN QZXW-PIN";
        let mut r = rec("ep-safe", "local:qwen");
        r.reason = "balanced · Low".into();
        r.switch = Some(RouteSwitch {
            reuncached_tokens: 100,
            load_ms: 50,
            reason: "pin:upgrade".into(),
        });
        r.local = Some(RouteLocal {
            decode_tps: Some(10.0),
            prompt_tps: Some(20.0),
            ctx: Some(2048),
            ngl: Some(8),
            n_cpu_moe: None,
            kv: "q4_0".into(),
            backend: "Vulkan".into(),
            draft_accept: Some(0.5),
        });
        let json = serde_json::to_string(&r).unwrap();
        for needle in ["PROMPT-FIXTURE", "QZXW-PIN", "bank", secret] {
            assert!(!json.contains(needle), "{needle} leaked: {json}");
        }
    }
}
