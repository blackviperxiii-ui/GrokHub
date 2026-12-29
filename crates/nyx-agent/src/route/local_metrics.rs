//! Live speed, time to first token and memory use of the on-device model.
//!
//! Each streamed chat request is metered as its chunks arrive. [`snapshot`]
//! adds the server's `/metrics` (or `/slots`) and the machine's memory and
//! GPU use, read at most once a second.

use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use crate::device::usage::{Sampler, Usage};

pub const FLAG: &str = "--metrics";
pub const MIN_INTERVAL: Duration = Duration::from_secs(1);
const HISTORY: usize = 60;
const PROBE: Duration = Duration::from_millis(400);

/// Turn on the engine's `/metrics` endpoint when this build has it.
pub fn enable(args: &mut Vec<String>, options: &BTreeSet<String>) {
    if options.contains(FLAG) && !args.iter().any(|a| a == FLAG) {
        args.push(FLAG.into());
    }
}

/// Ask llama-server for prompt progress and per-token timings on a stream.
pub(super) fn ask_live(body: &mut Value) {
    body["timings_per_token"] = json!(true);
    body["return_progress"] = json!(true);
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Idle,
    Prefill,
    Decode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Speed {
    pub phase: Phase,
    pub prefill_tps: Option<f64>,
    pub decode_tps: Option<f64>,
    pub ttft_ms: Option<u64>,
    /// Counts metered requests, so a reader can tell a new one began.
    pub request: u64,
    /// How long ago that request went out, as of the snapshot.
    pub age_ms: Option<u64>,
}

fn rate(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n > 0.0)
}

fn per_second(tokens: f64, secs: f64) -> Option<f64> {
    (tokens > 0.0 && secs > 0.0).then_some(tokens / secs)
}

struct Meter {
    speed: Speed,
    sent: Instant,
    first: Option<Instant>,
    deltas: u64,
    engine_decode: bool,
}

impl Meter {
    fn new(request: u64, sent: Instant) -> Self {
        Self {
            speed: Speed {
                phase: Phase::Prefill,
                request,
                ..Speed::default()
            },
            sent,
            first: None,
            deltas: 0,
            engine_decode: false,
        }
    }

    /// Returns the time to first token the moment it is known.
    fn chunk(&mut self, v: &Value, now: Instant) -> Option<u64> {
        let progress = &v["prompt_progress"];
        if let (Some(done), Some(ms)) =
            (progress["processed"].as_f64(), progress["time_ms"].as_f64())
        {
            let cached = progress["cache"].as_f64().unwrap_or(0.0);
            if let Some(r) = per_second(done - cached, ms / 1000.0) {
                self.speed.prefill_tps = Some(r);
            }
        }
        let t = &v["timings"];
        if let Some(r) = rate(&t["prompt_per_second"]) {
            self.speed.prefill_tps = Some(r);
        }
        let delta = &v["choices"][0]["delta"];
        let token = delta["content"].as_str().is_some_and(|s| !s.is_empty())
            || delta["tool_calls"]
                .as_array()
                .is_some_and(|c| !c.is_empty())
            || !super::providers::openai_reasoning(delta).text.is_empty()
            || (self.first.is_none() && t["predicted_n"].as_u64().is_some_and(|n| n > 0));
        let mut ttft = None;
        if token {
            match self.first {
                None => {
                    let ms = now.saturating_duration_since(self.sent).as_millis() as u64;
                    self.first = Some(now);
                    self.speed.ttft_ms = Some(ms);
                    self.speed.phase = Phase::Decode;
                    ttft = Some(ms);
                }
                Some(first) => {
                    self.deltas += 1;
                    if !self.engine_decode {
                        let secs = now.saturating_duration_since(first).as_secs_f64();
                        if let Some(r) = per_second(self.deltas as f64, secs) {
                            self.speed.decode_tps = Some(r);
                        }
                    }
                }
            }
        }
        if let Some(r) = rate(&t["predicted_per_second"]) {
            self.speed.decode_tps = Some(r);
            self.engine_decode = true;
        }
        ttft
    }
}

struct Live {
    speed: Speed,
    sent: Option<Instant>,
    active: bool,
    next: u64,
}

static LIVE: Mutex<Live> = Mutex::new(Live {
    speed: Speed {
        phase: Phase::Idle,
        prefill_tps: None,
        decode_tps: None,
        ttft_ms: None,
        request: 0,
        age_ms: None,
    },
    sent: None,
    active: false,
    next: 0,
});

fn live() -> std::sync::MutexGuard<'static, Live> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    static METER: RefCell<Option<Meter>> = const { RefCell::new(None) };
    static LAST_TTFT_MS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    #[cfg(test)]
    static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    #[cfg(test)]
    static LOG_DIR: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
}

pub(super) fn forced() -> bool {
    #[cfg(test)]
    return FORCED.with(std::cell::Cell::get);
    #[cfg(not(test))]
    false
}

/// Meters the request this thread sends until dropped. The first send is
/// timed by [`sent`].
pub(super) struct Request {
    on: bool,
    model: Option<String>,
}

impl Request {
    pub(super) fn begin(on: bool, model: Option<&str>) -> Self {
        if on {
            METER.with(|m| *m.borrow_mut() = Some(Meter::new(0, Instant::now())));
        }
        Self {
            on,
            model: model.filter(|_| on).map(str::to_string),
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if !self.on {
            return;
        }
        if let Some(m) = METER.with(|m| m.borrow_mut().take()) {
            let mut l = live();
            if l.active && l.speed.request == m.speed.request {
                l.active = false;
                l.speed.phase = Phase::Idle;
            }
            drop(l);
            if m.speed.ttft_ms.is_some() {
                LAST_TTFT_MS.with(|c| c.set(m.speed.ttft_ms));
            }
            if let (Some(model), Some(decode)) = (&self.model, m.speed.decode_tps)
                && !super::local_history::quiet()
            {
                let run =
                    super::local_history::Run::chat(decode, m.speed.prefill_tps, m.speed.ttft_ms);
                #[cfg(not(test))]
                let _ = super::local_history::record(&crate::perm::app_config_dir(), model, run);
                #[cfg(test)]
                if let Some(dir) = LOG_DIR.with(|d| d.borrow().clone()) {
                    let _ = super::local_history::record(&dir, model, run);
                }
            }
        }
    }
}

/// Drains the last metered local request's TTFT (ms) on this thread.
pub(super) fn take_last_ttft_ms() -> Option<u64> {
    LAST_TTFT_MS.with(std::cell::Cell::take)
}

/// Start the clock as the metered request goes out.
pub(super) fn sent() {
    METER.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(prev) = cell.as_ref() else {
            return;
        };
        let mut l = live();
        l.next += 1;
        let meter = Meter::new(l.next, Instant::now());
        if !l.active || l.speed.request == prev.speed.request {
            l.active = true;
            l.speed = meter.speed;
            l.sent = Some(meter.sent);
        }
        *cell = Some(meter);
    });
}

/// Whether `v`'s timings are the reply's final ones. A metered stream carries
/// timings on every chunk, and only the finishing chunk's count for tuning.
pub(super) fn final_timings(v: &Value) -> bool {
    let metered = METER.with(|cell| cell.borrow().as_ref().is_some_and(|m| m.speed.request > 0));
    if !metered {
        return true;
    }
    let choices = v["choices"].as_array();
    choices.is_none_or(|c| c.is_empty()) || !v["choices"][0]["finish_reason"].is_null()
}

/// One streamed chunk of the request this thread is metering.
pub(super) fn observe(v: &Value) {
    let seen = METER.with(|cell| {
        let mut cell = cell.borrow_mut();
        let m = cell.as_mut().filter(|m| m.speed.request > 0)?;
        let ttft = m.chunk(v, Instant::now());
        Some((m.speed, ttft))
    });
    let Some((speed, ttft)) = seen else {
        return;
    };
    {
        let mut l = live();
        if l.active && l.speed.request == speed.request {
            l.speed = speed;
        }
    }
    if let Some(ms) = ttft {
        #[cfg(not(test))]
        log_ttft(&crate::perm::app_config_dir(), ms, speed.prefill_tps);
        #[cfg(test)]
        if let Some(dir) = LOG_DIR.with(|d| d.borrow().clone()) {
            log_ttft(&dir, ms, speed.prefill_tps);
        }
    }
}

/// One line per request, kept apart from `local_health.jsonl` so a long
/// session doesn't push its events out.
pub const TTFT_LOG: &str = "local_ttft.jsonl";
const TTFT_LOG_MAX: u64 = 256 * 1024;
static TTFT_LOCK: Mutex<()> = Mutex::new(());

fn log_ttft(config_dir: &std::path::Path, ms: u64, prefill: Option<f64>) {
    let _lock = TTFT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let file = nyx_core::model_registry::store::models_dir(config_dir).join(TTFT_LOG);
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > TTFT_LOG_MAX) {
        let _ = std::fs::rename(&file, file.with_extension("jsonl.1"));
    }
    let line = json!({
        "ts_ms": nyx_core::now_ms(),
        "ttft_ms": ms,
        "prefill_tps": prefill,
    });
    let _ = nyx_core::model_registry::store::append_line(&file, &line);
}

/// What one look at the server's `/metrics` said.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Counters {
    prompt_tokens: f64,
    prompt_secs: f64,
    decoded: f64,
    decode_secs: f64,
    processing: u32,
}

fn parse_metrics(text: &str) -> Option<Counters> {
    let mut c = Counters::default();
    let mut any = false;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Some(name) = name.strip_prefix("llamacpp:") else {
            continue;
        };
        let Ok(value) = value.parse::<f64>() else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        any = true;
        match name {
            "prompt_tokens_total" => c.prompt_tokens = value,
            "prompt_seconds_total" => c.prompt_secs = value,
            "tokens_predicted_total" => c.decoded = value,
            "tokens_predicted_seconds_total" => c.decode_secs = value,
            "requests_processing" => c.processing = value.max(0.0) as u32,
            _ => {}
        }
    }
    any.then_some(c)
}

/// The busiest slot's progress from `/slots`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    task: u64,
    prompt: u64,
    decoded: u64,
}

fn parse_slots(text: &str) -> Option<Option<Slot>> {
    let v: Value = serde_json::from_str(text).ok()?;
    let slots = v.as_array()?;
    Some(
        slots
            .iter()
            .find(|s| s["is_processing"].as_bool() == Some(true))
            .map(|s| {
                let next = &s["next_token"];
                let next = if next.is_array() { &next[0] } else { next };
                Slot {
                    task: s["id_task"].as_u64().unwrap_or(0),
                    prompt: s["n_prompt_tokens_processed"].as_u64().unwrap_or(0),
                    decoded: next["n_decoded"].as_u64().unwrap_or(0),
                }
            }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Point {
    pub vram_pct: Option<f64>,
    pub ram_pct: Option<f64>,
    pub gpu_pct: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub speed: Speed,
    pub usage: Usage,
    pub history: Vec<Point>,
    /// Requests the server says it is running.
    pub processing: u32,
}

pub(super) struct Server {
    pub base_url: String,
    pub token: String,
    pub routed: bool,
}

fn get(server: &Server, path: &str) -> Option<String> {
    let query = if server.routed {
        format!("?model={}&autoload=false", super::local_preset::SLOT_CHAT)
    } else {
        String::new()
    };
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: PROBE,
        read: Some(PROBE),
        overall: Some(PROBE),
        redirects: 0,
        resolve: Some(nyx_core::http::loopback_only_resolve),
        ..Default::default()
    });
    let resp = agent
        .get(&format!("{}{path}{query}", server.base_url))
        .header("Authorization", &format!("Bearer {}", server.token))
        .call()
        .ok()?;
    if resp.status() != 200 {
        return None;
    }
    let mut body = String::new();
    resp.into_reader()
        .take(1024 * 1024)
        .read_to_string(&mut body)
        .ok()?;
    Some(body)
}

#[derive(Default)]
struct Poller {
    token: String,
    sampler: Sampler,
    last: Option<(Instant, Snapshot)>,
    counters: Option<Counters>,
    slot: Option<(Instant, Slot)>,
    fallback: Speed,
    history: VecDeque<Point>,
}

impl Poller {
    fn poll(
        &mut self,
        server: &Server,
        now: Instant,
        speed: Speed,
        busy: bool,
        usage: impl FnOnce(&mut Sampler) -> Usage,
    ) -> Snapshot {
        if self.token != server.token {
            *self = Self {
                token: server.token.clone(),
                ..Self::default()
            };
        }
        if let Some((at, snap)) = &self.last
            && now.saturating_duration_since(*at) < MIN_INTERVAL
        {
            return snap.clone();
        }
        let unmeasured = busy && speed.prefill_tps.is_none() && speed.decode_tps.is_none();
        let processing = self.server(server, now, unmeasured);
        let usage = usage(&mut self.sampler);
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Point {
            vram_pct: usage.vram.map(|m| m.pct()),
            ram_pct: usage.ram.map(|m| m.pct()),
            gpu_pct: usage.gpu_pct,
        });
        let snap = Snapshot {
            speed: merge(speed, self.fallback),
            usage,
            history: self.history.iter().copied().collect(),
            processing,
        };
        self.last = Some((now, snap.clone()));
        snap
    }

    fn server(&mut self, server: &Server, now: Instant, busy: bool) -> u32 {
        let counters = get(server, "/metrics").and_then(|t| parse_metrics(&t));
        let mut processing = 0;
        if let Some(c) = counters {
            processing = c.processing;
            let prev = self.counters.unwrap_or_default();
            if let Some(r) = per_second(
                c.prompt_tokens - prev.prompt_tokens,
                c.prompt_secs - prev.prompt_secs,
            ) {
                self.fallback.prefill_tps = Some(r);
            }
            if let Some(r) = per_second(c.decoded - prev.decoded, c.decode_secs - prev.decode_secs)
            {
                self.fallback.decode_tps = Some(r);
            }
            self.counters = Some(c);
        }
        // `/slots` counts as a task and would wake a sleeping server, so it is
        // only read while a request runs.
        if busy {
            if let Some(slot) = get(server, "/slots").and_then(|t| parse_slots(&t)) {
                if counters.is_none() {
                    processing = u32::from(slot.is_some());
                }
                if let (Some(s), Some((at, p))) = (slot, self.slot)
                    && s.task == p.task
                {
                    let secs = now.saturating_duration_since(at).as_secs_f64();
                    if s.decoded > p.decoded && p.decoded > 0 {
                        self.fallback.decode_tps = per_second((s.decoded - p.decoded) as f64, secs);
                    } else if s.decoded == 0 && s.prompt > p.prompt {
                        self.fallback.prefill_tps = per_second((s.prompt - p.prompt) as f64, secs);
                    }
                }
                self.slot = slot.map(|s| (now, s));
            }
        } else {
            self.slot = None;
        }
        processing
    }
}

fn merge(speed: Speed, fallback: Speed) -> Speed {
    if speed.request > 0 {
        return speed;
    }
    Speed {
        prefill_tps: fallback.prefill_tps,
        decode_tps: fallback.decode_tps,
        ..speed
    }
}

static POLLER: Mutex<Option<Poller>> = Mutex::new(None);

/// The loaded model's live metrics, or `None` with no model loaded. Calls
/// within [`MIN_INTERVAL`] of the last read get that read again.
pub fn snapshot() -> Option<Snapshot> {
    let mut slot = POLLER.lock().unwrap_or_else(|e| e.into_inner());
    let server = match super::local_sidecar::metrics_server() {
        Ok(Some(server)) => server,
        Ok(None) => {
            *slot = None;
            let mut l = live();
            if !l.active {
                l.speed = Speed::default();
            }
            return None;
        }
        Err(()) => return slot.as_ref()?.last.as_ref().map(|(_, s)| s.clone()),
    };
    let poller = slot.get_or_insert_with(Poller::default);
    let speed = {
        let mut l = live();
        if poller.token != server.token && !poller.token.is_empty() && !l.active {
            l.speed = Speed::default();
        }
        let age_ms = l
            .sent
            .filter(|_| l.speed.request > 0)
            .map(|t| t.elapsed().as_millis() as u64);
        Speed { age_ms, ..l.speed }
    };
    let busy = super::local_sidecar::in_flight() > super::local_sidecar::background_in_flight();
    Some(poller.poll(&server, Instant::now(), speed, busy, Sampler::sample))
}

#[cfg(test)]
#[path = "local_metrics_tests.rs"]
mod tests;
