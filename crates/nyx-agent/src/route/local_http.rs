//! OpenAI-compatible HTTP client for an on-device [`LocalRuntime`].
//!
//! Talks to llama-server (or a test fake) at a loopback base URL with a
//! bearer token. Background helpers ask for JSON; [`LocalRuntime::chat_stream`]
//! streams SSE deltas when the server sends them, else one full message.

use std::io::{BufRead, BufReader};
use std::sync::Arc;

use serde_json::{json, Value};

use super::local::{ChatMessage, LocalRuntime};
use super::local_calls::{settle_turn, Reader, Settled};
use crate::client::{CancelToken, InputItem, ResponsesRequest, StreamEvent, TurnOutput};
use crate::local_harness::repair;
use crate::prompt::local as lp;
use crate::route::providers::{openai_body, parse_openai_reply};

/// Runtime that posts to `{base}/v1/chat/completions`.
#[derive(Clone)]
pub struct HttpLocalRuntime {
    base_url: String,
    token: String,
    model: String,
    /// How the model's template thinks, from the server's `/props`.
    thinking: super::local_effort::Thinking,
    /// Keeps the global sidecar's request count up while this runtime lives.
    busy: Option<Arc<super::local_sidecar::Busy>>,
    /// Server slots; past one, slot 0 is left to the chat on screen.
    slots: u32,
    /// Busy slots split one KV pool's context.
    unified: bool,
    /// Requests on the server this runtime talks to.
    in_flight: Option<Arc<std::sync::atomic::AtomicUsize>>,
    /// The server loaded its vision projector, so it reads pictures.
    sees_pictures: bool,
    /// The server drafts, so it takes no [`structured`] request.
    drafting: bool,
    /// True when talking to a router-mode server (`--models-preset`).
    routed: bool,
    /// Friendly model name used in plain-English overflow messages.
    display_name: Option<String>,
}

impl std::fmt::Debug for HttpLocalRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpLocalRuntime")
            .field("base_url", &self.base_url)
            .field("token", &"[redacted]")
            .field("model", &self.model)
            .field("thinking", &self.thinking)
            .finish()
    }
}

impl HttpLocalRuntime {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        Self {
            base_url,
            token: token.into(),
            model: "local".into(),
            thinking: Default::default(),
            busy: None,
            slots: 1,
            unified: false,
            in_flight: None,
            sees_pictures: false,
            drafting: false,
            routed: false,
            display_name: None,
        }
    }

    /// The server loaded its vision projector (see
    /// [`LocalRuntime::sees_pictures`]).
    pub fn with_sight(mut self, sees_pictures: bool) -> Self {
        self.sees_pictures = sees_pictures;
        self
    }

    /// The server loaded a draft model.
    pub fn with_draft(mut self, drafting: bool) -> Self {
        self.drafting = drafting;
        self
    }

    /// Refuse a [`structured`] body on a server that drafts. Callers note
    /// tool use before they ask for a server, which restarts it without its
    /// drafter; this catches one that didn't, and starts that restart.
    fn refuse_drafted(&self, body: &Value) -> Result<(), String> {
        if !self.drafting || !structured(body) {
            return Ok(());
        }
        super::local_spec::note_tools();
        super::local_gov::request_restart();
        Err(super::local_sidecar::DROPPING_DRAFT.into())
    }

    /// Mark whether the server runs in `--models-preset` router mode.
    pub fn with_routed(mut self, routed: bool) -> Self {
        self.routed = routed;
        self
    }

    /// Set a human-readable model name for plain-English context errors.
    pub fn with_display_name(mut self, name: impl Into<String>) -> Self {
        self.display_name = Some(name.into());
        self
    }

    /// The server's slots and request count, for [`Self::share_of`] and
    /// [`Self::background_slot`].
    pub fn with_slots(
        mut self,
        slots: u32,
        unified: bool,
        in_flight: Arc<std::sync::atomic::AtomicUsize>,
    ) -> Self {
        self.slots = slots.max(1);
        self.unified = unified;
        self.in_flight = Some(in_flight);
        self
    }

    fn meter(&self) -> super::local_metrics::Request {
        super::local_metrics::Request::begin(self.metered(), self.display_name.as_deref())
    }

    fn metered(&self) -> bool {
        self.busy.as_ref().is_some_and(|b| !b.is_background()) || super::local_metrics::forced()
    }

    /// A request guard for one call, unless this runtime already holds one
    /// for its whole life: each request counts once.
    fn call_busy(&self) -> Option<super::local_sidecar::Busy> {
        self.busy.is_none().then(super::local_sidecar::busy)
    }

    /// One busy slot's part of `n_ctx` for interactive chat (slot 0 keeps the
    /// full launched context even when background calls are in-flight).
    fn share_of(&self, n_ctx: u64) -> u64 {
        n_ctx
    }

    /// Equal share among active requests on a unified pool for background calls.
    #[cfg(test)]
    fn background_share_of(&self, n_ctx: u64) -> u64 {
        if !self.unified || self.slots <= 1 {
            return n_ctx;
        }
        let active = self
            .in_flight
            .as_ref()
            .map_or(1, |n| n.load(std::sync::atomic::Ordering::SeqCst))
            .clamp(1, self.slots as usize);
        n_ctx / active as u64
    }

    /// The slot a background call takes: never slot 0, which stays free (and
    /// keeps its cached prefix) for the chat on screen; `None` with one slot.
    fn background_slot(&self) -> Option<u32> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        (self.slots > 1).then(|| 1 + NEXT.fetch_add(1, Ordering::Relaxed) % (self.slots - 1))
    }

    /// What `/props` said about thinking (see [`super::local_effort`]).
    pub fn with_thinking(mut self, thinking: super::local_effort::Thinking) -> Self {
        self.thinking = thinking;
        self
    }

    /// What to send for the turn's effort: a level the model renders, and
    /// thinking on or off where its template has the switch.
    fn effort(&self, want: Option<&str>) -> super::local_effort::Sent {
        self.thinking.plan(want)
    }

    /// Reject non-loopback bases so a mis-set URL never leaves the device.
    pub fn loopback_ok(&self) -> bool {
        loopback_base(&self.base_url)
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// File name the sampling limits follow, else this runtime's model id.
    fn sample_key(&self) -> String {
        let loaded = super::local_sidecar::loaded().and_then(|running| {
            running
                .model
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        super::local_repeat::sample_model(&self.model, loaded.as_deref()).into_owned()
    }

    /// The execution profile of the model this server runs.
    fn profile(
        &self,
        req: &ResponsesRequest,
        caps: &lp::Caps,
    ) -> Option<Arc<nyx_core::local_facts::routing::ExecutionProfile>> {
        use super::local_repeat::profile_for;
        if let Some(path) = caps.model_path.as_deref() {
            // The server named its file, so the requested id can't overrule it.
            return profile_for(path).or_else(|| profile_for(&self.model));
        }
        let loaded = self
            .busy
            .is_some()
            .then(super::local_sidecar::loaded)
            .flatten();
        match loaded {
            Some(l) => profile_for(&l.model.to_string_lossy()),
            None => profile_for(&self.model).or_else(|| profile_for(&req.model)),
        }
    }

    /// Sampling, effort and reply room for one request.
    fn execution(&self, req: &ResponsesRequest, caps: &lp::Caps) -> Execution {
        use super::local_effort::{self as effort, Room, Thinking};
        use super::local_repeat::family_sampling;
        use nyx_core::local_facts::routing::{Domain, Level};

        let whole = super::local::whole_call();
        let asked = req.effort.as_deref();
        let task = if whole {
            effort::Task {
                level: Level::Standard,
                domain: Domain::Chat,
            }
        } else {
            effort::task_for(req)
        };
        let named = if whole {
            asked.map(str::to_string)
        } else {
            effort::named_effort(req)
        };
        let chosen = effort::effort_for(task.level, asked, named.as_deref());
        let profile = self.profile(req, caps);
        let from_caps = Thinking {
            levels: caps.reasoning_levels.clone(),
            switch: caps.thinking_switch,
        };
        let template = caps.template.as_deref().filter(|t| !t.trim().is_empty());
        let seen = if self.thinking != Thinking::default() {
            Some(&self.thinking)
        } else if template.is_some() || from_caps != Thinking::default() {
            Some(&from_caps)
        } else {
            None
        };
        let control = effort::control(chosen, profile.as_deref(), seen, template);
        let sampling = profile
            .as_deref()
            .and_then(|p| family_sampling(p, control.thinks, task.domain));
        let retry_sampling = profile
            .as_deref()
            .filter(|_| control.thinks && caps.thinking_switch.is_some())
            .and_then(|p| family_sampling(p, false, task.domain));

        let window = caps
            .n_ctx
            .or_else(|| {
                props_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(self.base_url.clone(), self.model.clone()))
                    .and_then(|(n, _)| *n)
            })
            .or_else(|| {
                self.busy
                    .is_some()
                    .then(super::local_sidecar::loaded)
                    .flatten()
                    .and_then(|l| l.launch)
                    .map(|a| u64::from(a.ctx))
                    .filter(|&c| c > 0)
            })
            // A server that says nothing about itself keeps the fixed cap.
            .or_else(|| (caps.llama || profile.is_some()).then_some(UNKNOWN_WINDOW));
        let budget = if whole {
            // Background calls keep the limits they were written for.
            Some(effort::budget_within(
                super::local::WHOLE_REPLY_TOKENS,
                lp::thinking_limit(asked) as u64,
            ))
        } else {
            window.map(|window| {
                let writes = task.level > Level::Light
                    && super::local_harmony::offered_tool_names(&req.tools)
                        .iter()
                        .any(|t| WRITING_TOOLS.contains(t));
                effort::budget(&Room {
                    task,
                    effort: chosen,
                    thinks: control.thinks || control.unknown,
                    writes,
                    card: profile.as_deref().map(|p| u64::from(p.output_tokens)),
                    window,
                    prompt: super::local_fit::request_tokens(req),
                    tok_s: cached_speed(self.model_label()).and_then(|s| s.decode_tps),
                })
            })
        };
        let prepare_effort = if whole || (budget.is_none() && asked.is_none()) {
            asked.map(str::to_string)
        } else {
            Some(chosen.rung.to_string())
        };
        // The same order `profile` reads the ids in.
        let loaded = (caps.model_path.is_none() && self.busy.is_some())
            .then(super::local_sidecar::loaded)
            .flatten()
            .map(|l| l.model.to_string_lossy().into_owned());
        let ids = match (&caps.model_path, &loaded) {
            (Some(_), _) => vec![self.model.as_str()],
            (None, Some(path)) => vec![path.as_str()],
            (None, None) => vec![self.model.as_str(), req.model.as_str()],
        };
        let shape = lp::Shape::of(caps, profile, &ids);
        Execution {
            shape,
            control,
            sampling,
            retry_sampling,
            budget,
            prepare_effort,
            slack: !whole,
            code: task.domain == Domain::Code,
        }
    }

    /// A throttled model (sharing the GPU with a game, or on battery) can take
    /// minutes over a long answer; Stop and the router's own call timeout still
    /// end a turn, so the socket read waits well past the old two minutes.
    pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

    fn agent() -> nyx_core::http::Agent {
        Self::agent_with(nyx_core::http::Opts {
            connect: std::time::Duration::from_secs(5),
            read: Some(Self::READ_TIMEOUT),
            redirects: 0,
            resolve: Some(nyx_core::http::loopback_only_resolve),
            ..Default::default()
        })
    }

    fn agent_with(opts: nyx_core::http::Opts) -> nyx_core::http::Agent {
        nyx_core::http::agent(opts)
    }

    fn new_watchdog(&self, prompt_tokens: u64) -> CallWatchdog {
        #[cfg(test)]
        if let Some(ov) = test_watchdog_override() {
            return CallWatchdog::new(prompt_tokens, ov.speed, ov.policy);
        }
        let speed = cached_speed(self.model_label()).unwrap_or_default();
        CallWatchdog::new(prompt_tokens, speed, WatchdogPolicy::production())
    }

    fn post_chat(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        effort: Option<&str>,
        slot: Option<u32>,
        lean: Option<&Lean>,
    ) -> Result<nyx_core::http::Response, String> {
        self.post_chat_watched(messages, stream, effort, slot, lean, None)
    }

    fn post_chat_watched(
        &self,
        messages: &[ChatMessage],
        stream: bool,
        effort: Option<&str>,
        slot: Option<u32>,
        lean: Option<&Lean>,
        watched: Option<(&nyx_core::http::StopSwitch, &CallWatchdog)>,
    ) -> Result<nyx_core::http::Response, String> {
        if !self.loopback_ok() {
            return Err("local model URL must be loopback (127.0.0.1 / localhost)".into());
        }
        let cb_key = format!("local:{}", self.base_url);
        crate::circuit_breaker::global()
            .check(&cb_key)
            .map_err(|e| e.to_string())?;
        super::local_sidecar::touch_global();
        let mut body = chat_body(&self.model, messages, stream, &self.effort(effort));
        super::local_repeat::apply_sample(&mut body, &self.sample_key());
        if let Some(id) = slot {
            body["id_slot"] = json!(id);
        }
        if let Some(lean) = lean {
            lean.apply(&mut body);
        }
        self.refuse_drafted(&body)?;
        // Ollama only: size options.num_ctx so the server does not keep a 4k
        // default and drop the prompt. Llama-server bases are unchanged.
        let prompt_tokens = messages_prompt_tokens(messages);
        let reply = super::local_fit::reply_reserve(super::local::ctx_cap());
        let _ = super::local::apply_ollama_request_num_ctx(
            &self.base_url,
            &mut body,
            prompt_tokens,
            reply,
        );
        if stream && self.metered() {
            super::local_metrics::ask_live(&mut body);
            super::local_metrics::sent();
        }
        let send = || {
            Self::agent()
                .post(&format!("{}/v1/chat/completions", self.base_url))
                .header("Authorization", &format!("Bearer {}", self.token))
                .header("Content-Type", "application/json")
                .send_json(body)
        };
        let sent = match watched {
            Some((stop, _)) => nyx_core::http::with_stop(stop, send),
            None => send(),
        };
        match sent {
            Ok(resp) if resp.status() >= 500 => {
                crate::circuit_breaker::global().record_failure(&cb_key);
                Ok(resp)
            }
            Ok(resp) if (300..400).contains(&resp.status()) => {
                crate::circuit_breaker::global().record_failure(&cb_key);
                reject_redirect(resp)
            }
            Ok(resp) => {
                crate::circuit_breaker::global().record_success(&cb_key);
                Ok(resp)
            }
            Err(err) => {
                if let Some((_, wd)) = watched
                    && wd.tripped()
                {
                    return Err(watchdog_trip_err());
                }
                crate::circuit_breaker::global().record_failure(&cb_key);
                if let nyx_core::http::Error::Status { code, body, .. } = &err {
                    self.note_chat_load_error(*code, body);
                }
                Err(request_failed_http(err))
            }
        }
    }

    fn note_chat_load_error(&self, code: u16, body: &str) {
        if self.routed
            && self.busy.is_some()
            && self.model == super::local_preset::SLOT_CHAT
            && is_lazy_chat_load_error(code, body)
        {
            super::local_sidecar::note_lazy_chat_allocation_failure(&self.token);
        }
    }

    fn chat_once(
        &self,
        messages: &[ChatMessage],
        slot: Option<u32>,
        effort: Option<&str>,
        lean: Option<&Lean>,
    ) -> Result<String, String> {
        let _busy = self.call_busy();
        let resp = self.post_chat(messages, false, effort, slot, lean)?;
        if resp.status() >= 300 {
            let status = resp.status();
            let body = resp.into_string().unwrap_or_default();
            self.note_chat_load_error(status, &body);
            return Err(status_message(status, &body));
        }
        let v: Value = resp
            .into_json()
            .map_err(|e| format!("local model JSON: {e}"))?;
        note_timings(&v);
        content_from_completion(&v).ok_or_else(|| "local model returned no content".into())
    }

    fn ask_json(&self, system: &str, user: &str, lean: &Lean) -> Result<Value, String> {
        let messages = [
            ChatMessage {
                role: "system".into(),
                content: system.into(),
            },
            ChatMessage {
                role: "user".into(),
                content: user.into(),
            },
        ];
        let slot = self
            .background_slot()
            .or_else(|| super::local_kv::side_slot(&self.token, false));
        let text = self.chat_once(&messages, slot, None, Some(lean))?;
        parse_json_object(&text).ok_or_else(|| format!("local model did not return JSON: {text}"))
    }

    /// Call the OpenAI-compatible `{base_url}/v1/embeddings` endpoint on the
    /// loopback `llama-server` (router-mode managed embeddings slot).
    pub fn embed(&self, inputs: &[String], model: Option<&str>) -> Result<Vec<Vec<f32>>, String> {
        if !self.loopback_ok() {
            return Err("local model URL must be loopback (127.0.0.1 / localhost)".into());
        }
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let _busy = self.call_busy();
        super::local_sidecar::touch_global();
        let body = json!({
            "model": model.unwrap_or(&self.model),
            "input": inputs,
        });
        let resp = Self::agent()
            .post(&format!("{}/v1/embeddings", self.base_url))
            .header("Authorization", &format!("Bearer {}", self.token))
            .header("Content-Type", "application/json")
            .send_json(body)
            .map_err(request_failed_http)?;
        if resp.status() >= 300 {
            let status = resp.status();
            let err_body = resp.into_string().unwrap_or_default();
            return Err(status_message(status, &err_body));
        }
        let v: Value = resp
            .into_json()
            .map_err(|e| format!("local embeddings JSON: {e}"))?;
        parse_embeddings(&v)
    }
}

/// A side call on another router slot: the same lean JSON as
/// [`HttpLocalRuntime`]'s, without touching the chat model's KV cache
/// bookkeeping, tuning or circuit breaker.
pub(crate) struct SideRuntime {
    base_url: String,
    token: String,
    model: &'static str,
    _busy: Option<super::local_sidecar::Busy>,
}

impl SideRuntime {
    pub(crate) fn new(
        base_url: String,
        token: String,
        model: &'static str,
        busy: Option<super::local_sidecar::Busy>,
    ) -> Self {
        Self {
            base_url,
            token,
            model,
            _busy: busy,
        }
    }

    fn ask(&self, system: &str, user: &str, lean: &Lean) -> Result<Value, String> {
        if !loopback_base(&self.base_url) {
            return Err("local model URL must be loopback (127.0.0.1 / localhost)".into());
        }
        let messages = [
            ChatMessage {
                role: "system".into(),
                content: system.into(),
            },
            ChatMessage {
                role: "user".into(),
                content: user.into(),
            },
        ];
        let mut body = chat_body(
            self.model,
            &messages,
            false,
            &super::local_effort::Sent::default(),
        );
        lean.apply(&mut body);
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            connect: std::time::Duration::from_secs(2),
            read: Some(std::time::Duration::from_secs(60)),
            overall: Some(std::time::Duration::from_secs(90)),
            redirects: 0,
            resolve: Some(nyx_core::http::loopback_only_resolve),
            ..Default::default()
        });
        let resp = agent
            .post(&format!("{}/v1/chat/completions", self.base_url))
            .header("Authorization", &format!("Bearer {}", self.token))
            .header("Content-Type", "application/json")
            .send_json(body)
            .map_err(request_failed_http)?;
        let v: Value = reject_redirect(resp)?
            .into_json()
            .map_err(|e| format!("local side model JSON: {e}"))?;
        let text = content_from_completion(&v).unwrap_or_default();
        parse_json_object(&text).ok_or_else(|| "local side model did not return JSON".into())
    }
}

impl LocalRuntime for SideRuntime {
    fn classify(&self, text: &str, labels: &[&str]) -> Result<Value, String> {
        let labels_csv = labels.join(", ");
        let system = format!(
            "Reply with one JSON object only: {{\"label\": \"<one of: {labels_csv}>\", \"score\": <0.0-1.0>}}. No markdown."
        );
        let v = self.ask(&system, text, &Lean::classify(labels))?;
        if v["label"].as_str().is_some_and(|l| labels.contains(&l)) {
            Ok(v)
        } else {
            Err("local side model named no known label".into())
        }
    }

    fn summarize(&self, text: &str, max_words: u32) -> Result<Value, String> {
        let system = format!(
            "Reply with one JSON object only: {{\"summary\": \"...\"}} of at most {max_words} words. No markdown."
        );
        let v = self.ask(&system, text, &Lean::summarize(max_words))?;
        if v["summary"].as_str().is_some_and(|s| !s.trim().is_empty()) {
            Ok(v)
        } else {
            Err("local side model returned no summary".into())
        }
    }

    fn difficulty(&self, text: &str) -> Result<Value, String> {
        let system =
            "Reply with one JSON object only: {\"d\": <0.0-1.0>} for task difficulty. No markdown.";
        self.ask(system, text, &Lean::difficulty())
    }
}

/// Request embeddings from the running sidecar's managed local embeddings slot
/// (router mode). `Err` when there is none, or no room for it beside the chat
/// model.
pub fn embed_local(inputs: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let (base_url, token, model_id) = super::local_sidecar::sidecar_embedding_endpoint()?;
    HttpLocalRuntime::new(base_url, token)
        .with_model(model_id.clone())
        .embed(inputs, Some(&model_id))
}

fn parse_embeddings(v: &Value) -> Result<Vec<Vec<f32>>, String> {
    let data = v
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| "local embeddings response missing data array".to_string())?;
    let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
    for (fallback_idx, item) in data.iter().enumerate() {
        let idx = item
            .get("index")
            .and_then(|i| i.as_u64())
            .map(|i| i as usize)
            .unwrap_or(fallback_idx);
        let arr = item
            .get("embedding")
            .and_then(|e| e.as_array())
            .ok_or_else(|| format!("local embeddings item {idx} missing embedding vector"))?;
        let mut vec = Vec::with_capacity(arr.len());
        for num in arr {
            let f = num
                .as_f64()
                .ok_or_else(|| format!("local embeddings item {idx} has non-numeric entry"))?;
            vec.push(f as f32);
        }
        indexed.push((idx, vec));
    }
    indexed.sort_by_key(|(idx, _)| *idx);
    Ok(indexed.into_iter().map(|(_, v)| v).collect())
}

/// What a background call asks the server for: no thinking, a short reply,
/// and JSON in one shape only (the server turns the schema into a grammar),
/// so a label costs a few tokens instead of a thought-out answer.
struct Lean {
    max_tokens: u32,
    schema: Value,
    temperature: Option<f32>,
}

/// Room for a JSON label and score, or a difficulty.
const LABEL_TOKENS: u32 = 48;

impl Lean {
    fn classify(labels: &[&str]) -> Self {
        Lean {
            max_tokens: LABEL_TOKENS,
            temperature: None,
            schema: json!({
                "type": "object",
                "properties": {
                    "label": { "type": "string", "enum": labels },
                    "score": { "type": "number" },
                },
                "required": ["label", "score"],
                "additionalProperties": false,
            }),
        }
    }

    /// About two tokens a word, plus the JSON around it.
    fn summarize(max_words: u32) -> Self {
        Lean {
            max_tokens: max_words.saturating_mul(2).saturating_add(32),
            temperature: None,
            schema: json!({
                "type": "object",
                "properties": { "summary": { "type": "string" } },
                "required": ["summary"],
                "additionalProperties": false,
            }),
        }
    }

    fn difficulty() -> Self {
        Lean {
            max_tokens: LABEL_TOKENS,
            temperature: None,
            schema: json!({
                "type": "object",
                "properties": { "d": { "type": "number" } },
                "required": ["d"],
                "additionalProperties": false,
            }),
        }
    }

    fn custom(schema: Value, max_tokens: u32, temperature: f32) -> Self {
        Lean {
            max_tokens,
            temperature: Some(temperature),
            schema: crate::local_harness::grammar::sanitize(&schema),
        }
    }

    fn apply(&self, body: &mut Value) {
        let Some(o) = body.as_object_mut() else {
            return;
        };
        o.remove("reasoning_effort");
        o.insert("max_tokens".into(), json!(self.max_tokens));
        if let Some(temp) = self.temperature {
            o.insert("temperature".into(), json!(temp));
        }
        o.insert(
            "response_format".into(),
            json!({
                "type": "json_schema",
                "json_schema": { "name": "reply", "strict": true, "schema": self.schema },
            }),
        );
        let kwargs = o.entry("chat_template_kwargs").or_insert_with(|| json!({}));
        if let Some(k) = kwargs.as_object_mut() {
            k.insert("enable_thinking".into(), json!(false));
        }
    }
}

/// How long a `/props` answer (or its absence) is trusted before asking again.
const PROPS_TTL: std::time::Duration = std::time::Duration::from_secs(60);

type PropsCacheKey = (String, String);

type PropsCache =
    std::sync::Mutex<std::collections::HashMap<PropsCacheKey, (Option<u64>, std::time::Instant)>>;

fn props_cache() -> &'static PropsCache {
    static CACHE: std::sync::OnceLock<PropsCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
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

/// `n_ctx` from a llama-server `/props` body: the per-slot window.
fn n_ctx_from_props(v: &Value) -> Option<u64> {
    v.pointer("/default_generation_settings/n_ctx")
        .or_else(|| v.get("n_ctx"))
        .and_then(Value::as_u64)
        .filter(|&n| n >= 256)
}

impl HttpLocalRuntime {
    fn model_label(&self) -> &str {
        self.display_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.model)
    }

    fn context_overflow_error(&self) -> String {
        format!(
            "This prompt is too large for {}'s current context window. Raise Context size in Settings → Local AI, or pick a smaller model.",
            self.model_label()
        )
    }

    fn props_url(&self) -> String {
        if self.routed {
            format!(
                "{}/props?model={}",
                self.base_url,
                encode_query_component(&self.model)
            )
        } else {
            format!("{}/props", self.base_url)
        }
    }

    fn prompt_key(&self) -> String {
        crate::prompt::local::server_key(&self.base_url, &self.model, &self.token)
    }

    fn fetch_props(&self) -> Option<Value> {
        if !self.loopback_ok() {
            return None;
        }
        let agent = nyx_core::http::agent(nyx_core::http::Opts {
            connect: std::time::Duration::from_secs(2),
            read: Some(std::time::Duration::from_secs(2)),
            redirects: 0,
            resolve: Some(nyx_core::http::loopback_only_resolve),
            ..Default::default()
        });
        let v: Option<Value> = agent
            .get(&self.props_url())
            .header("Authorization", &format!("Bearer {}", self.token))
            .call()
            .ok()
            .and_then(|r| reject_redirect(r).ok())
            .and_then(|r| r.into_json().ok());
        crate::prompt::local::remember_props(&self.prompt_key(), v.as_ref(), &self.sample_key());
        v
    }

    fn fetch_n_ctx(&self) -> Option<u64> {
        n_ctx_from_props(&self.fetch_props()?)
    }

    /// Prompt budget for tool results: the slot's context minus the reply
    /// reserve. `0` when this body has no tool results, so a plain turn
    /// does not ask `/props`.
    fn tool_budget(&self, body: &Value) -> u64 {
        if !has_tool_results(body) {
            return 0;
        }
        let n_ctx = self
            .context_tokens()
            .unwrap_or_else(|| super::local_perf::current_defaults().ctx);
        n_ctx.saturating_sub(super::local_fit::reply_reserve(n_ctx))
    }

    fn send_tools(
        &self,
        body: &Value,
        stop: &nyx_core::http::StopSwitch,
        cancel: &CancelToken,
        watchdog: &CallWatchdog,
    ) -> Result<Result<nyx_core::http::Response, StatusBody>, String> {
        self.refuse_drafted(body)?;
        let state = local_prompt_state();
        let name_first = state
            .as_ref()
            .is_some_and(|s| s.prepared.mode == lp::Mode::Constrained);
        let raw = match state {
            Some(mut state) if state.prepared.raw => {
                let raw = crate::prompt::local::raw_completion(body, &mut state.prepared)?;
                store_local_prompt(state);
                Some(raw)
            }
            _ => None,
        };
        let (endpoint, payload) = match &raw {
            Some(raw) => ("completions", raw),
            None => ("chat/completions", body),
        };
        super::local_metrics::sent();
        let sent = nyx_core::http::with_stop(stop, || {
            let post = Self::agent()
                .post(&format!("{}/v1/{endpoint}", self.base_url))
                .header("Authorization", &format!("Bearer {}", self.token))
                .header("Content-Type", "application/json");
            if name_first {
                post.send_json(crate::local_harness::grammar::NameFirst(payload))
            } else {
                post.send_json(payload)
            }
        });
        if sent.is_err() && cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let result = match sent {
            Ok(resp) if resp.status() >= 300 => {
                let code = resp.status();
                let body = resp.into_string().unwrap_or_default();
                Err(StatusBody { code, body })
            }
            Ok(resp) => return Ok(Ok(resp)),
            Err(nyx_core::http::Error::Status { code, body, .. }) => Err(StatusBody { code, body }),
            Err(other) => {
                if watchdog.tripped() {
                    return Err(watchdog_trip_err());
                }
                return Err(request_failed_http(other));
            }
        };
        if let Err(status) = &result {
            self.note_chat_load_error(status.code, &status.body);
        }
        Ok(result)
    }
}

/// `body` offers tools or asks for JSON in one shape: the engine answers it
/// under a grammar, which must never meet a draft model.
pub(super) fn structured(body: &Value) -> bool {
    let set = |key: &str| body.get(key).is_some_and(|v| !v.is_null());
    let json = body
        .pointer("/response_format/type")
        .and_then(Value::as_str)
        .is_some_and(|t| t != "text");
    let tools = body
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|t| !t.is_empty());
    tools || json || set("json_schema") || set("grammar")
}

fn is_lazy_chat_load_error(code: u16, body: &str) -> bool {
    if code != 500 {
        return false;
    }
    serde_json::from_str::<Value>(body).is_ok_and(|body| {
        body.pointer("/error/message").and_then(Value::as_str)
            == Some("model name=chat failed to load")
    })
}

impl LocalRuntime for HttpLocalRuntime {
    fn sees_pictures(&self) -> bool {
        self.sees_pictures
    }

    fn classify(&self, text: &str, labels: &[&str]) -> Result<Value, String> {
        let labels_csv = labels.join(", ");
        let system = format!(
            "Reply with one JSON object only: {{\"label\": \"<one of: {labels_csv}>\", \"score\": <0.0-1.0>}}. No markdown."
        );
        self.ask_json(&system, text, &Lean::classify(labels))
    }

    fn summarize(&self, text: &str, max_words: u32) -> Result<Value, String> {
        let system = format!(
            "Reply with one JSON object only: {{\"summary\": \"...\"}} of at most {max_words} words. No markdown."
        );
        self.ask_json(&system, text, &Lean::summarize(max_words))
    }

    fn difficulty(&self, text: &str) -> Result<Value, String> {
        let system =
            "Reply with one JSON object only: {\"d\": <0.0-1.0>} for task difficulty. No markdown.";
        self.ask_json(system, text, &Lean::difficulty())
    }

    fn structured_json(
        &self,
        system: &str,
        user: &str,
        schema: &Value,
        max_tokens: u32,
        temperature: f32,
        cancel: &CancelToken,
    ) -> Result<String, String> {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let messages = [
            ChatMessage {
                role: "system".into(),
                content: system.into(),
            },
            ChatMessage {
                role: "user".into(),
                content: user.into(),
            },
        ];
        let slot = self
            .background_slot()
            .or_else(|| super::local_kv::side_slot(&self.token, false));
        let lean = Lean::custom(schema.clone(), max_tokens, temperature);
        let text = self.chat_once(&messages, slot, Some("none"), Some(&lean))?;
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        Ok(text)
    }

    fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.chat_stream_at(messages, None, on_delta)
    }

    fn chat_stream_at(
        &self,
        messages: &[ChatMessage],
        effort: Option<&str>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let _busy = self.call_busy();
        let prefix = super::local_kv::prefix_key(
            &json!([messages
                .first()
                .map(|m| json!({"role": m.role, "content": m.content}))]),
            &Value::Null,
        );
        let chat = super::local_kv::begin_chat(&self.token, &prefix, &|| false);
        let _meter = self.meter();
        let prompt_tokens = messages_prompt_tokens(messages);
        let watchdog = self.new_watchdog(prompt_tokens);
        let call_stop = watchdog.stop_switch(None);
        let resp = self.post_chat_watched(
            messages,
            true,
            effort,
            chat.id(),
            None,
            Some((&call_stop, &watchdog)),
        )?;
        if resp.status() >= 300 {
            let status = resp.status();
            let body = resp.into_string().unwrap_or_default();
            self.note_chat_load_error(status, &body);
            return Err(status_message(status, &body));
        }
        let ctype = resp.content_type().to_string();
        if ctype.contains("text/event-stream") || ctype.contains("stream") {
            let body = nyx_core::http::with_stop(&call_stop, || resp.into_reader());
            let out = read_sse_reader(
                BufReader::new(body),
                on_delta,
                &self.token,
                &|| false,
                Some(&watchdog),
            );
            watchdog.save_speed(self.model_label());
            return out;
        }
        // Non-streaming servers (and the fake): one JSON body.
        let v: Value = resp
            .into_json()
            .map_err(|e| format!("local model JSON: {e}"))?;
        note_chat_timings(&v, Some(&self.token));
        let text = content_from_completion(&v)
            .ok_or_else(|| "local model returned no content".to_string())?;
        if !text.is_empty() {
            on_delta(&text);
        }
        Ok(text)
    }

    fn context_tokens(&self) -> Option<u64> {
        let now = std::time::Instant::now();
        let cache_key = (self.base_url.clone(), self.model.clone());
        if let Some((n, at)) = props_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
        {
            if now.duration_since(*at) < PROPS_TTL {
                return n.map(|n| self.share_of(n));
            }
        }
        let n = self.fetch_n_ctx();
        props_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(cache_key, (n, now));
        n.map(|n| self.share_of(n))
    }

    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        self.chat_tools_stream(req, cancel, &mut |_| {})
    }

    /// Only the thinking goes out live: the words can still turn out to be a
    /// tool call written as text, so they wait for the whole reply.
    fn chat_tools_stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        let on_event = &mut |ev| {
            if matches!(ev, StreamEvent::ReasoningDelta(_)) {
                on_event(ev);
            }
        };
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        if !self.loopback_ok() {
            return Err("local model URL must be loopback (127.0.0.1 / localhost)".into());
        }
        let _busy = self.call_busy();
        super::local_sidecar::touch_global();
        // Streamed, so Stop (and a game starting) can end the turn between
        // tokens: dropping the stream closes the socket and the server stops
        // generating. The deltas are put back together into one reply.
        let mut body = openai_body(&self.model, None, req);
        // A picture step must call the picture tool, its only one. A repair
        // retry after an unbacked announcement must call a tool too.
        if super::local_image::forced() || require_tool() {
            body["tool_choice"] = json!("required");
        }
        body["stream"] = json!(true);
        body["stream_options"] = json!({ "include_usage": true });
        if self.metered() {
            super::local_metrics::ask_live(&mut body);
        }
        super::local_repeat::apply_sample(&mut body, &self.sample_key());
        // Ollama only: options.num_ctx from prompt + reply budget. Sidecar
        // llama-server bases skip this.
        let prompt_tokens = crate::compact::estimate_input_tokens(&req.input);
        let reply = super::local_fit::reply_reserve(super::local::ctx_cap());
        let _ = super::local::apply_ollama_request_num_ctx(
            &self.base_url,
            &mut body,
            prompt_tokens,
            reply,
        );
        // llama-server reads `content` as a string. An assistant turn that
        // is only tool calls leaves it null, and the next completion is the
        // first request that carries that message.
        string_content(&mut body);
        let budget = self.tool_budget(&body);
        let stop = cancel.stop_switch();
        let key = self.prompt_key();
        let mut caps = lp::cached_caps(&key);
        if caps.is_none() && !self.routed {
            caps = lp::startup_caps(&self.base_url, &self.token, &self.sample_key());
        }
        if caps.is_none()
            && (body["tools"].as_array().is_some_and(|t| !t.is_empty())
                || req.text_format.is_some())
        {
            nyx_core::http::with_stop(&stop, || self.fetch_props());
            caps = lp::cached_caps(&key);
        }
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let caps = caps.unwrap_or_default();
        let original = body["messages"].as_array().cloned().unwrap_or_default();
        let saved = lp::restore_tool_results(&mut body, &key, &req.conversation_id);
        if budget > 0 {
            shrink_tool_results(&mut body, budget);
        }
        lp::save_tool_results(&body, &original, &saved);
        // A pooled server's startup read is of its chat model.
        let pooled = (self.routed
            && caps.template.is_none()
            && self.model == super::local_preset::SLOT_CHAT)
            .then(|| lp::startup_caps(&self.base_url, &self.token, &self.sample_key()))
            .flatten();
        let mut run = self.execution(req, pooled.as_ref().unwrap_or(&caps));
        let repairs = caps.llama
            && !super::local::whole_call()
            && !super::local_harmony::offered_tool_names(&req.tools).is_empty();
        if repairs && repair::begin(&req.conversation_id) {
            run.shape.constrain = lp::Constrain::Always;
        }
        run.control.sent.apply(&mut body);
        if let Some(sampling) = &run.sampling {
            super::local_repeat::apply_family_sampling(&mut body, sampling);
        }
        let prepared = lp::prepare_shaped(
            &mut body,
            &caps,
            lp::RequestInfo {
                server: key,
                conversation: &req.conversation_id,
                model: &self.model,
                effort: run.prepare_effort.as_deref(),
                format: req.text_format,
            },
            &run.shape,
        )?;
        let mut prepared = prepared;
        prepared.saved = saved;
        prepared.original = original;
        prepared.retry_sampling = run.retry_sampling;
        prepared.code = run.code;
        if let Some(budget) = run.budget {
            body["max_tokens"] = json!(budget.max_tokens);
            if caps.llama {
                body["reasoning_budget_tokens"] = json!(budget.thinking);
            }
            let enforced = caps.llama && !prepared.raw && run.slack;
            prepared.thinking_limit = lp::thinking_guard_limit(budget.thinking, enforced);
        }
        let chat = if super::local::whole_call() {
            body["max_tokens"] = json!(super::local::WHOLE_REPLY_TOKENS);
            let side = self
                .background_slot()
                .or_else(|| super::local_kv::side_slot(&self.token, false));
            if let Some(id) = side {
                body["id_slot"] = json!(id);
            }
            None
        } else {
            let prefix = super::local_kv::prefix_key(&body["messages"], &body["tools"]);
            Some(nyx_core::http::with_stop(&stop, || {
                super::local_kv::begin_chat(&self.token, &prefix, &|| cancel.is_cancelled())
            }))
        };
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        if let Some(id) = chat.as_ref().and_then(|c| c.id()) {
            body["id_slot"] = json!(id);
        }
        let repair_caps = caps.clone();
        let _prompt = LocalPromptGuard::set(LocalPromptState {
            prepared,
            caps,
            exceeded: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            retried_thinking: false,
        });
        // Stop also hangs up while the server is still reading the prompt,
        // before any token, so the GPU goes back to the game at once.
        let sent = self.send_and_read_tools(&mut body, budget, &stop, cancel, on_event);
        if repairs {
            let mut engine = RepairEngine {
                rt: self,
                budget,
                stop: &stop,
                cancel,
                on_event,
            };
            let turn = repair::recover(
                &mut engine,
                &body,
                &repair_caps,
                &req.tools,
                &req.conversation_id,
                sent,
            )?;
            return Ok(self.keep_thinking(turn));
        }
        let sent = sent.map(|turn| settle(turn, &req.tools));
        let mut kept = None;
        let why = match sent {
            Ok((turn, Settled::None | Settled::Recovered(_))) => {
                let dropped = local_prompt_state().and_then(|s| s.prepared.dropped_argument(&turn));
                if dropped.is_none() || cancel.is_cancelled() {
                    return Ok(self.keep_thinking(turn));
                }
                kept = Some(turn);
                dropped
            }
            Ok((_, Settled::Malformed(why))) => Some(why),
            Err(err) => {
                if super::local_harmony::offered_tool_names(&req.tools).is_empty()
                    || cancel.is_cancelled()
                    || super::local_sidecar::cut_reason().is_some()
                    || !super::local_harmony::is_tool_parse_error(&err)
                {
                    return Err(err);
                }
                None
            }
        };
        let mut retry_body =
            super::local_harmony::retry_body_for_parse_failure(&body, why.as_deref());
        if let Some(mut state) = local_prompt_state() {
            state
                .prepared
                .fit_retry(&body, &mut retry_body, &state.caps);
            store_local_prompt(state);
        }
        let retried = self.send_and_read_tools(&mut retry_body, budget, &stop, cancel, on_event);
        // A call that only lacked an argument still beats no answer: the tool
        // says what is missing.
        if let Some(kept) = kept {
            let better = match retried {
                Ok(turn) => match settle(turn, &req.tools) {
                    (turn, Settled::None | Settled::Recovered(_))
                        if !turn.calls.is_empty() || !turn.text.trim().is_empty() =>
                    {
                        turn
                    }
                    _ => kept,
                },
                Err(err)
                    if cancel.is_cancelled() || super::local_sidecar::cut_reason().is_some() =>
                {
                    return Err(err)
                }
                Err(_) => kept,
            };
            return Ok(self.keep_thinking(better));
        }
        let retried = retried?;
        // Markup that still can't be read is an error, so it never reaches the
        // chat as the model's words.
        match settle(retried, &req.tools) {
            (_, Settled::Malformed(why)) => Err(format!(
                "{}: {why}",
                super::local_harmony::UNREADABLE_TOOL_CALL
            )),
            (turn, _) => Ok(self.keep_thinking(turn)),
        }
    }
}

/// The window a reply is sized for when the server didn't report one.
const UNKNOWN_WINDOW: u64 = 8_192;

/// Tools whose arguments can carry a whole file.
const WRITING_TOOLS: &[&str] = &[
    "write",
    "write_file",
    "create_file",
    "search_replace",
    "multi_edit",
    "apply_patch",
    "edit_file",
];

/// How one local request is run.
struct Execution {
    shape: lp::Shape,
    control: super::local_effort::Control,
    sampling: Option<nyx_core::local_facts::routing::Sampling>,
    retry_sampling: Option<nyx_core::local_facts::routing::Sampling>,
    budget: Option<super::local_effort::Budget>,
    prepare_effort: Option<String>,
    slack: bool,
    code: bool,
}

/// The server of one step, for [`repair::recover`].
struct RepairEngine<'a> {
    rt: &'a HttpLocalRuntime,
    budget: u64,
    stop: &'a nyx_core::http::StopSwitch,
    cancel: &'a CancelToken,
    on_event: &'a mut dyn FnMut(StreamEvent),
}

impl repair::Engine for RepairEngine<'_> {
    /// Exactly one generation: the repair budget counts each.
    fn generate(&mut self, body: &mut Value) -> Result<TurnOutput, String> {
        let out = self.rt.send_and_read_tools_once(
            body,
            self.budget,
            self.stop,
            self.cancel,
            self.on_event,
        );
        if self.cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        if let Some(why) = super::local_sidecar::cut_reason() {
            return Err(why.to_string());
        }
        let over = local_prompt_state()
            .is_some_and(|s| s.exceeded.swap(false, std::sync::atomic::Ordering::SeqCst));
        if over {
            return Err(lp::THINKING_EXCEEDED.into());
        }
        out
    }

    fn prepared(&self) -> lp::Prepared {
        local_prompt_state()
            .map(|s| s.prepared)
            .expect("a repair runs inside its step")
    }

    fn set_prepared(&mut self, prepared: lp::Prepared) {
        if let Some(mut state) = local_prompt_state() {
            state.prepared = prepared;
            store_local_prompt(state);
        }
    }

    fn stopped(&self) -> bool {
        self.cancel.is_cancelled() || super::local_sidecar::cut_reason().is_some()
    }
}

/// Moves the thinking and the calls this turn wrote as text where they belong.
fn settle(mut turn: TurnOutput, tools: &[Value]) -> (TurnOutput, Settled) {
    let reader = local_prompt_state().map(|state| Reader {
        family: state.prepared.known,
        json_only: state.prepared.mode != lp::Mode::Native,
    });
    let settled = settle_turn(&mut turn, tools, reader.unwrap_or_default());
    (turn, settled)
}

impl HttpLocalRuntime {
    /// Puts this step's thinking in the history, for this model alone, so the
    /// next step can send it back ([`lp::prepare_shaped`]).
    fn keep_thinking(&self, mut turn: TurnOutput) -> TurnOutput {
        turn.reasoning_items = Some(turn.reasoning.trim())
            .filter(|text| !text.is_empty())
            .and_then(|text| {
                let details = json!([{"type": "reasoning.text", "text": text}]);
                InputItem::provider_reasoning(&details, &self.model)
            })
            .into_iter()
            .collect();
        turn
    }

    fn send_and_read_tools(
        &self,
        body: &mut Value,
        budget: u64,
        stop: &nyx_core::http::StopSwitch,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        let result = self.send_and_read_tools_once(body, budget, stop, cancel, on_event);
        let Some(mut state) = local_prompt_state() else {
            return result;
        };
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        if state
            .exceeded
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            if let Some(why) = super::local_sidecar::cut_reason() {
                return Err(why.to_string());
            }
            if state.retried_thinking {
                return Err(lp::THINKING_EXCEEDED.into());
            }
            state.retried_thinking = true;
            lp::disable_thinking(body, &state.caps);
            if let Some(sampling) = &state.prepared.retry_sampling {
                super::local_repeat::apply_family_sampling(body, sampling);
            }
            store_local_prompt(state);
            return self.send_and_read_tools(body, budget, stop, cancel, on_event);
        }
        result.map(|mut turn| {
            lp::decode_fallback(&mut turn, &state.prepared);
            turn
        })
    }

    fn send_and_read_tools_once(
        &self,
        body: &mut Value,
        budget: u64,
        stop: &nyx_core::http::StopSwitch,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        let _meter = self.meter();
        let mut watchdog = self.new_watchdog(body_tokens(body));
        let mut call_stop = watchdog.stop_switch(Some(cancel));
        let mut sent = self.send_tools(body, &call_stop, cancel, &watchdog)?;
        if let Err(status) = &sent
            && matches!(status.code, 400 | 422 | 500)
            && crate::prompt::local::is_template_error(&status.body)
            && let Some(mut state) = local_prompt_state()
            && state.caps.llama
            && !state.prepared.raw
            && !body["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|m| m["content"].is_array())
        {
            state.prepared.raw = true;
            store_local_prompt(state);
            watchdog = self.new_watchdog(body_tokens(body));
            call_stop = watchdog.stop_switch(Some(cancel));
            sent = self.send_tools(body, &call_stop, cancel, &watchdog)?;
        }
        let resp = match sent {
            Ok(resp) => resp,
            Err(status) => {
                if let Some(why) = super::local_sidecar::cut_reason() {
                    return Err(why.to_string());
                }
                if !context_overflow(&status.body) {
                    return Err(status_outcome(&status));
                }
                let parsed_ctx = parse_available_ctx(&status.body);
                if let Some(real) = parsed_ctx {
                    let cache_key = (self.base_url.clone(), self.model.clone());
                    props_cache()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(cache_key, (Some(real), std::time::Instant::now()));
                }
                let real_ctx = parsed_ctx
                    .or_else(|| self.context_tokens())
                    .unwrap_or(4_096);
                let trim = |body: &mut Value| {
                    (budget > 0 && compact_old_tool_results(body, budget / 2))
                        || trim_body_for_ctx(body, real_ctx)
                };
                let constrained =
                    local_prompt_state().is_some_and(|s| s.prepared.mode == lp::Mode::Constrained);
                let trimmed = if constrained {
                    lp::trim_constrained(body, trim)
                } else {
                    trim(body)
                };
                if trimmed && let Some(state) = local_prompt_state() {
                    crate::prompt::local::update_tool_results(body, &state.prepared);
                }
                if !trimmed {
                    return Err(self.context_overflow_error());
                }
                watchdog = self.new_watchdog(body_tokens(body));
                call_stop = watchdog.stop_switch(Some(cancel));
                match self.send_tools(body, &call_stop, cancel, &watchdog)? {
                    Ok(resp) => resp,
                    Err(status2) => {
                        if let Some(why) = super::local_sidecar::cut_reason() {
                            return Err(why.to_string());
                        }
                        if context_overflow(&status2.body) {
                            return Err(self.context_overflow_error());
                        }
                        return Err(status_outcome(&status2));
                    }
                }
            }
        };
        let out = read_tool_reply(
            resp,
            cancel,
            stop,
            &call_stop,
            &watchdog,
            &self.token,
            on_event,
        );
        watchdog.save_speed(self.model_label());
        out
    }
}

thread_local! {
    static REQUIRE_TOOL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCAL_PROMPT: std::cell::RefCell<Option<LocalPromptState>> =
        const { std::cell::RefCell::new(None) };
}

#[derive(Clone)]
struct LocalPromptState {
    prepared: crate::prompt::local::Prepared,
    caps: crate::prompt::local::Caps,
    exceeded: Arc<std::sync::atomic::AtomicBool>,
    retried_thinking: bool,
}

struct LocalPromptGuard(Option<LocalPromptState>);

impl LocalPromptGuard {
    fn set(state: LocalPromptState) -> Self {
        Self(LOCAL_PROMPT.with(|s| s.replace(Some(state))))
    }
}

impl Drop for LocalPromptGuard {
    fn drop(&mut self) {
        LOCAL_PROMPT.with(|s| {
            s.replace(self.0.take());
        });
    }
}

fn local_prompt_state() -> Option<LocalPromptState> {
    LOCAL_PROMPT.with(|s| s.borrow().clone())
}

fn store_local_prompt(state: LocalPromptState) {
    LOCAL_PROMPT.with(|s| {
        s.replace(Some(state));
    });
}

/// While held, this thread's on-device tool call sends `tool_choice: "required"`.
/// The loop sets it for the one announced-repair retry.
pub struct RequireToolGuard {
    prev: bool,
}

impl RequireToolGuard {
    pub fn set() -> Self {
        Self {
            prev: REQUIRE_TOOL.with(|flag| flag.replace(true)),
        }
    }
}

impl Drop for RequireToolGuard {
    fn drop(&mut self) {
        REQUIRE_TOOL.with(|flag| flag.set(self.prev));
    }
}

fn require_tool() -> bool {
    REQUIRE_TOOL.with(std::cell::Cell::get)
}

fn read_tool_reply(
    resp: nyx_core::http::Response,
    cancel: &CancelToken,
    stop: &nyx_core::http::StopSwitch,
    call_stop: &nyx_core::http::StopSwitch,
    watchdog: &CallWatchdog,
    token: &str,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<TurnOutput, String> {
    // Thinking written in the reply text goes out live as well. The folded text
    // is only shown: the whole reply is taken apart once it is all here.
    let mut inline = nyx_core::ThinkTagFold::new();
    let on_event = &mut |event| {
        if let StreamEvent::TextDelta(text) = &event {
            let thought = inline.push(text).thought;
            if !thought.is_empty() {
                on_event(StreamEvent::ReasoningDelta(thought.into()));
            }
        }
        on_event(event);
    };
    let state = local_prompt_state();
    let raw = state.as_ref().is_some_and(|s| s.prepared.raw);
    let text = if resp.content_type().contains("event-stream") {
        let body = nyx_core::http::with_stop(call_stop, || resp.into_reader());
        let cancelled = &|| cancel.is_cancelled();
        let (reply, _) = match &state {
            Some(state) => assemble_sse_deltas_watched(
                lp::GuardedStream::new(
                    body,
                    state.prepared.thinking_limit,
                    state.exceeded.clone(),
                    raw,
                ),
                cancelled,
                Some(watchdog),
                on_event,
            )?,
            None => assemble_sse_deltas_watched(
                BufReader::new(body),
                cancelled,
                Some(watchdog),
                on_event,
            )?,
        };
        note_chat_timings(&reply, Some(token));
        reply.to_string()
    } else {
        // A server (or the test fake) that answers in one body.
        let text = nyx_core::http::with_stop(stop, || resp.into_string())
            .map_err(|e| format!("local model read: {e}"))?;
        match &state {
            Some(state) => match serde_json::from_str::<Value>(&text) {
                Ok(v) => {
                    let v = if raw {
                        lp::translate_full_completion(v)
                    } else {
                        v
                    };
                    if lp::ThinkGuard::new(state.prepared.thinking_limit).check_reply(&v) {
                        state
                            .exceeded
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        return Err(lp::THINKING_EXCEEDED.into());
                    }
                    if raw {
                        v.to_string()
                    } else {
                        text
                    }
                }
                Err(_) => text,
            },
            None => text,
        }
    };
    parse_openai_reply(&text).map_err(|e| e.to_string())
}

/// A 4xx/5xx body, already capped when it arrived as [`nyx_core::http::Error::Status`].
struct StatusBody {
    code: u16,
    body: String,
}

/// What the person sees for a local HTTP failure. A context rejection says
/// the window is full and still carries the server's text.
fn status_outcome(status: &StatusBody) -> String {
    let http = status_message(status.code, &status.body);
    if context_overflow(&status.body) {
        format!("{CONTEXT_FULL} {http}")
    } else {
        http
    }
}

/// Plain line when the prompt still does not fit after one shorter retry.
const CONTEXT_FULL: &str = "The on-device context is full.";

fn context_overflow(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("exceeds the available context size") || lower.contains("exceed_context_size")
}

/// Extract the reported available context size from llama.cpp's overflow body,
/// e.g. `request (6030 tokens) exceeds the available context size (4096 tokens)`
/// or JSON `{"error":{"n_ctx":4096,...}}`.
fn parse_available_ctx(body: &str) -> Option<u64> {
    if let Ok(v) = serde_json::from_str::<Value>(body)
        && let Some(n) = v
            .pointer("/error/n_ctx")
            .or_else(|| v.get("n_ctx"))
            .and_then(Value::as_u64)
            .filter(|&n| n >= 256)
    {
        return Some(n);
    }
    let lower = body.to_ascii_lowercase();
    let idx = lower.find("available context size (")?;
    let after = &lower[idx + "available context size (".len()..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u64>().ok().filter(|&n| n >= 256)
}

/// Next oldest removable message range in `messages`, dropping whole user
/// turns or `[assistant, tool...]` sequences atomically so tool-call /
/// tool-result pairs are never orphaned and the opening active user turn stays
/// intact when only one user message exists.
fn oldest_trimmable_span(messages: &[Value]) -> Option<std::ops::Range<usize>> {
    let first_non_sys = messages
        .iter()
        .position(|m| m.get("role").and_then(Value::as_str) != Some("system"))?;
    let role = messages[first_non_sys].get("role").and_then(Value::as_str);
    let has_later_user = messages[first_non_sys + 1..]
        .iter()
        .any(|m| m.get("role").and_then(Value::as_str) == Some("user"));
    let (start, mut end) = if role == Some("user") && !has_later_user {
        // Keep the only user ask intact; trim the oldest intermediate step after it.
        (first_non_sys + 1, first_non_sys + 2)
    } else {
        (first_non_sys, first_non_sys + 1)
    };
    if end >= messages.len() {
        return None;
    }
    if role == Some("user") && has_later_user {
        while end < messages.len()
            && messages[end].get("role").and_then(Value::as_str) != Some("user")
        {
            end += 1;
        }
    } else {
        while end < messages.len()
            && messages[end].get("role").and_then(Value::as_str) == Some("tool")
        {
            end += 1;
        }
    }
    (end < messages.len()).then_some(start..end)
}

/// Trim tool results, optional tools, and oldest non-system turns once so a
/// retry fits inside `n_ctx`. Returns `true` if the payload shrank.
fn trim_body_for_ctx(body: &mut Value, n_ctx: u64) -> bool {
    // Generated turn context is not a user request and must not make the
    // latest real request eligible for removal.
    let context = if local_prompt_state().is_some_and(|s| s.prepared.moved_context) {
        body.get_mut("messages")
            .and_then(Value::as_array_mut)
            .and_then(Vec::pop)
    } else {
        None
    };
    let Some(context) = context else {
        return trim_conversation_for_ctx(
            body,
            n_ctx.saturating_sub(super::local_fit::reply_reserve(n_ctx)),
        );
    };
    let context_tokens = (context.to_string().len() as u64).div_ceil(4);
    let budget = n_ctx
        .saturating_sub(super::local_fit::reply_reserve(n_ctx))
        .saturating_sub(context_tokens);
    let changed = trim_conversation_for_ctx(body, budget);
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        messages.push(context);
    }
    changed
}

fn trim_conversation_for_ctx(body: &mut Value, budget: u64) -> bool {
    let mut changed = compact_old_tool_results(body, budget);
    if body_tokens(body) <= budget {
        return changed;
    }
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        let before = tools.len();
        tools.retain(|t| {
            let name = t
                .pointer("/function/name")
                .or_else(|| t.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            !super::local_fit::SPARE_TOOLS.contains(&name)
        });
        changed |= tools.len() != before;
    }
    if body_tokens(body) <= budget {
        return changed;
    }
    loop {
        if body_tokens(body) <= budget {
            break;
        }
        let remove_range = body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| oldest_trimmable_span(messages));
        let Some(range) = remove_range else {
            break;
        };
        if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
            messages.drain(range);
            changed = true;
        }
    }
    changed
}

/// The zero-hop HTTP facade returns redirect responses for callers to inspect.
pub(super) fn reject_redirect(
    response: nyx_core::http::Response,
) -> Result<nyx_core::http::Response, String> {
    if (300..400).contains(&response.status()) {
        return Err(format!(
            "local model HTTP {}: redirect refused",
            response.status()
        ));
    }
    Ok(response)
}

fn status_message(code: u16, body: &str) -> String {
    format!("local model HTTP {code}: {}", capped_status_body(body))
}

fn capped_status_body(body: &str) -> &str {
    if body.len() <= nyx_core::http::STATUS_BODY_CAP {
        return body;
    }
    let mut end = nyx_core::http::STATUS_BODY_CAP;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    &body[..end]
}

/// A failed request's message; a game cutting the server says so.
fn request_failed_http(e: nyx_core::http::Error) -> String {
    match super::local_sidecar::cut_reason() {
        Some(why) => why.to_string(),
        None => match e {
            nyx_core::http::Error::Status { code, body, .. } => status_message(code, &body),
            other => format!("local model request failed: {other}"),
        },
    }
}

fn request_failed_io(e: impl std::fmt::Display) -> String {
    match super::local_sidecar::cut_reason() {
        Some(why) => why.to_string(),
        None => format!("local model request failed: {e}"),
    }
}

fn has_tool_results(body: &Value) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| {
            messages
                .iter()
                .any(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        })
}

/// llama-server rejects a null `content`. Every message gets a string.
fn string_content(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages {
        if message.get("content").is_none_or(Value::is_null) {
            message["content"] = json!("");
        }
    }
}

const TOOL_CUT_NOTE: &str = "\n[… tool result left out to fit the on-device model …]\n";
/// Shortest tool result `compact_old_tool_results` will leave, note included.
const TOOL_RESULT_FLOOR: usize = 480;

fn body_tokens(body: &Value) -> u64 {
    serde_json::to_string(body)
        .map(|text| (text.len() as u64).div_ceil(4))
        .unwrap_or(u64::MAX)
}

/// Shrink a body over `budget` to fit it. Results from before the last tool
/// step give way first, down to three quarters of `budget`: the steps after
/// this one then only add to the prompt, so the server keeps its cache up to
/// the last tool result instead of re-reading from an older one each time.
fn shrink_tool_results(body: &mut Value, budget: u64) -> bool {
    if body_tokens(body) <= budget {
        return false;
    }
    let last_step = body["messages"]
        .as_array()
        .and_then(|m| {
            m.iter()
                .rposition(|m| m["tool_calls"].as_array().is_some_and(|c| !c.is_empty()))
        })
        .unwrap_or(0);
    let older = compact_tool_results(body, budget / 4 * 3, last_step);
    compact_old_tool_results(body, budget) || older
}

/// Shrink tool results, oldest first, until the body fits `budget` tokens
/// with the reply reserve already taken out of `budget`. Returns whether
/// any result changed.
fn compact_old_tool_results(body: &mut Value, budget: u64) -> bool {
    compact_tool_results(body, budget, usize::MAX)
}

/// [`compact_old_tool_results`] for the results before message `end`.
fn compact_tool_results(body: &mut Value, budget: u64, end: usize) -> bool {
    let mut changed = false;
    // A result already at the floor cannot get shorter. Skip it and cut the
    // next oldest, instead of stopping the whole pass on that one.
    let mut stuck = Vec::new();
    let max_iters = body
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
        .saturating_mul(2)
        .max(64);
    for _ in 0..max_iters {
        if body_tokens(body) <= budget {
            return changed;
        }
        let Some(index) = body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| {
                messages
                    .iter()
                    .enumerate()
                    .take(end)
                    .find_map(|(index, message)| {
                        (!stuck.contains(&index)
                            && message.get("role").and_then(Value::as_str) == Some("tool")
                            && message
                                .get("content")
                                .and_then(Value::as_str)
                                .is_some_and(|text| text.len() > TOOL_RESULT_FLOOR))
                        .then_some(index)
                    })
            })
        else {
            return changed;
        };
        let text = body["messages"][index]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let over = body_tokens(body).saturating_sub(budget);
        let cut = (over as usize).saturating_mul(4).max(text.len() / 2).max(1);
        let next = clip_tool_result(&text, cut);
        if next.len() >= text.len() {
            stuck.push(index);
            continue;
        }
        body["messages"][index]["content"] = json!(next);
        changed = true;
    }
    changed
}

fn clip_tool_result(text: &str, cut: usize) -> String {
    let keep = text
        .len()
        .saturating_sub(cut)
        .max(TOOL_RESULT_FLOOR.min(text.len()));
    if keep >= text.len() {
        return text.to_string();
    }
    let mut head = keep / 2;
    while head > 0 && !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - (keep - head);
    while tail < text.len() && !text.is_char_boundary(tail) {
        tail += 1;
    }
    if tail <= head {
        return text.to_string();
    }
    format!("{}{TOOL_CUT_NOTE}{}", &text[..head], &text[tail..])
}

/// One streamed tool call being put back together.
#[derive(Default)]
struct CallParts {
    id: String,
    name: String,
    arguments: String,
}

/// Marker error returned when a local streaming model call makes no progress
/// within its first-progress deadline or no-progress watchdog window.
pub(crate) const LOCAL_NO_PROGRESS_ERR: &str = "local model made no progress";

/// True when `err` is a local streaming call watchdog trip.
pub(crate) fn is_local_no_progress(err: &crate::client::ClientError) -> bool {
    matches!(err, crate::client::ClientError::Protocol(msg) if msg == LOCAL_NO_PROGRESS_ERR)
}

fn watchdog_trip_err() -> String {
    match super::local_sidecar::cut_reason() {
        Some(why) => why.to_string(),
        None => LOCAL_NO_PROGRESS_ERR.into(),
    }
}

fn messages_prompt_tokens(messages: &[ChatMessage]) -> u64 {
    messages
        .iter()
        .map(|m| {
            crate::tokens::estimate_tokens(&m.role) + crate::tokens::estimate_tokens(&m.content)
        })
        .sum()
}

/// Measured speeds and recent progress spacing used to scale watchdog timers
/// to the user's hardware without fixed per-machine tuning.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct WatchdogSpeed {
    pub(crate) decode_tps: Option<f64>,
    pub(crate) prefill_tps: Option<f64>,
    pub(crate) ttft_ms: Option<u64>,
    pub(crate) recent_gap: Option<std::time::Duration>,
}

const NO_PROGRESS_FLOOR: std::time::Duration = std::time::Duration::from_secs(120);
const NO_PROGRESS_DEFAULT: std::time::Duration = std::time::Duration::from_secs(180);
const NO_PROGRESS_CEILING: std::time::Duration = std::time::Duration::from_secs(480);
const NO_PROGRESS_SCALE_TOKENS: f64 = 600.0;
const NO_PROGRESS_GAP_MULT: u32 = 6;

const FIRST_PROGRESS_FLOOR: std::time::Duration = std::time::Duration::from_secs(150);
const FIRST_PROGRESS_DEFAULT: std::time::Duration = std::time::Duration::from_secs(180);
const FIRST_PROGRESS_CEILING: std::time::Duration = std::time::Duration::from_secs(540);
const FIRST_PROGRESS_PREFILL_MULT: f64 = 3.0;
const FIRST_PROGRESS_FALLBACK_PREFILL_TPS: f64 = 100.0;
const FIRST_PROGRESS_TTFT_MULT: u64 = 4;

#[derive(Debug, Clone, Copy)]
struct WatchdogPolicy {
    no_progress_floor: std::time::Duration,
    no_progress_default: std::time::Duration,
    no_progress_ceiling: std::time::Duration,
    no_progress_scale_tokens: f64,
    first_progress_floor: std::time::Duration,
    first_progress_default: std::time::Duration,
    first_progress_ceiling: std::time::Duration,
    first_progress_prefill_mult: f64,
    first_progress_fallback_prefill_tps: f64,
    time_scale: f64,
}

impl WatchdogPolicy {
    const fn production() -> Self {
        Self {
            no_progress_floor: NO_PROGRESS_FLOOR,
            no_progress_default: NO_PROGRESS_DEFAULT,
            no_progress_ceiling: NO_PROGRESS_CEILING,
            no_progress_scale_tokens: NO_PROGRESS_SCALE_TOKENS,
            first_progress_floor: FIRST_PROGRESS_FLOOR,
            first_progress_default: FIRST_PROGRESS_DEFAULT,
            first_progress_ceiling: FIRST_PROGRESS_CEILING,
            first_progress_prefill_mult: FIRST_PROGRESS_PREFILL_MULT,
            first_progress_fallback_prefill_tps: FIRST_PROGRESS_FALLBACK_PREFILL_TPS,
            time_scale: 1.0,
        }
    }

    #[cfg(test)]
    fn scaled(scale: f64) -> Self {
        let s = scale.max(1e-6);
        Self {
            no_progress_floor: NO_PROGRESS_FLOOR.mul_f64(s),
            no_progress_default: NO_PROGRESS_DEFAULT.mul_f64(s),
            no_progress_ceiling: NO_PROGRESS_CEILING.mul_f64(s),
            no_progress_scale_tokens: NO_PROGRESS_SCALE_TOKENS * s,
            first_progress_floor: FIRST_PROGRESS_FLOOR.mul_f64(s),
            first_progress_default: FIRST_PROGRESS_DEFAULT.mul_f64(s),
            first_progress_ceiling: FIRST_PROGRESS_CEILING.mul_f64(s),
            first_progress_prefill_mult: FIRST_PROGRESS_PREFILL_MULT,
            first_progress_fallback_prefill_tps: FIRST_PROGRESS_FALLBACK_PREFILL_TPS,
            time_scale: s,
        }
    }

    #[cfg(test)]
    fn fixed(first_progress: std::time::Duration, no_progress: std::time::Duration) -> Self {
        Self {
            no_progress_floor: no_progress,
            no_progress_default: no_progress,
            no_progress_ceiling: no_progress,
            no_progress_scale_tokens: 0.0,
            first_progress_floor: first_progress,
            first_progress_default: first_progress,
            first_progress_ceiling: first_progress,
            first_progress_prefill_mult: 0.0,
            first_progress_fallback_prefill_tps: FIRST_PROGRESS_FALLBACK_PREFILL_TPS,
            time_scale: 0.0,
        }
    }
}

fn positive_finite(v: Option<f64>) -> Option<f64> {
    v.filter(|n| n.is_finite() && *n > 0.0)
}

#[cfg(test)]
fn no_progress_window(speed: WatchdogSpeed) -> std::time::Duration {
    no_progress_window_with(speed, WatchdogPolicy::production())
}

fn no_progress_window_with(speed: WatchdogSpeed, policy: WatchdogPolicy) -> std::time::Duration {
    let floor = policy.no_progress_floor;
    let ceiling = policy.no_progress_ceiling.max(floor);
    let floor_secs = floor.as_secs_f64();
    let ceiling_secs = ceiling.as_secs_f64();
    let base_secs = match positive_finite(speed.decode_tps) {
        Some(tps) => {
            let scaled = policy.no_progress_scale_tokens / tps;
            if scaled.is_finite() && scaled > 0.0 {
                (floor_secs + scaled).min(ceiling_secs)
            } else {
                ceiling_secs
            }
        }
        None => policy.no_progress_default.as_secs_f64(),
    };
    let mut window = std::time::Duration::from_secs_f64(base_secs.clamp(floor_secs, ceiling_secs));
    if let Some(gap) = speed.recent_gap
        && !gap.is_zero()
    {
        window = window.max(gap.saturating_mul(NO_PROGRESS_GAP_MULT));
    }
    window.clamp(floor, ceiling)
}

#[cfg(test)]
fn first_progress_deadline(prompt_tokens: u64, speed: WatchdogSpeed) -> std::time::Duration {
    first_progress_deadline_with(prompt_tokens, speed, WatchdogPolicy::production())
}

fn first_progress_deadline_with(
    prompt_tokens: u64,
    speed: WatchdogSpeed,
    policy: WatchdogPolicy,
) -> std::time::Duration {
    let floor = policy.first_progress_floor;
    let ceiling = policy.first_progress_ceiling.max(floor);
    let floor_secs = floor.as_secs_f64();
    let ceiling_secs = ceiling.as_secs_f64();
    let mut prefill_secs = match positive_finite(speed.prefill_tps) {
        Some(tps) => {
            floor_secs
                + (prompt_tokens as f64 / tps)
                    * policy.first_progress_prefill_mult
                    * policy.time_scale
        }
        None => {
            policy.first_progress_default.as_secs_f64()
                + (prompt_tokens as f64 / policy.first_progress_fallback_prefill_tps)
                    * policy.time_scale
        }
    };
    if let Some(dtps) = positive_finite(speed.decode_tps) {
        let first_tok = (10.0 / dtps).min(60.0) * policy.time_scale;
        if first_tok.is_finite() && first_tok > 0.0 {
            prefill_secs += first_tok;
        }
    }
    let mut deadline = std::time::Duration::from_secs_f64(if prefill_secs.is_finite() {
        prefill_secs.clamp(floor_secs, ceiling_secs)
    } else {
        ceiling_secs
    });
    if let Some(ms) = speed.ttft_ms.filter(|&m| m > 0) {
        let ttft_budget =
            std::time::Duration::from_millis(ms.saturating_mul(FIRST_PROGRESS_TTFT_MULT));
        deadline = deadline.max(ttft_budget);
    }
    deadline.clamp(floor, ceiling)
}

type SpeedCache = std::sync::Mutex<std::collections::HashMap<String, WatchdogSpeed>>;

fn speed_cache() -> &'static SpeedCache {
    static CACHE: std::sync::OnceLock<SpeedCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn cached_speed(model: &str) -> Option<WatchdogSpeed> {
    if let Some(speed) = speed_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(model)
        .copied()
    {
        return Some(speed);
    }
    let history = super::local_history::load(&crate::perm::app_config_dir());
    let run = history
        .models
        .iter()
        .find(|m| m.model == model)
        .and_then(|m| m.runs.last())?;
    Some(WatchdogSpeed {
        decode_tps: positive_finite(Some(run.decode_tps)),
        prefill_tps: positive_finite(run.prefill_tps),
        ttft_ms: run.ttft_ms,
        recent_gap: None,
    })
}

fn record_speed(model: &str, observed: WatchdogSpeed) {
    if observed.decode_tps.is_none()
        && observed.prefill_tps.is_none()
        && observed.ttft_ms.is_none()
        && observed.recent_gap.is_none()
    {
        return;
    }
    let mut cache = speed_cache().lock().unwrap_or_else(|e| e.into_inner());
    let entry = cache.entry(model.to_string()).or_default();
    if observed.decode_tps.is_some() {
        entry.decode_tps = observed.decode_tps;
    }
    if observed.prefill_tps.is_some() {
        entry.prefill_tps = observed.prefill_tps;
    }
    if observed.ttft_ms.is_some() {
        entry.ttft_ms = observed.ttft_ms;
    }
    if observed.recent_gap.is_some() {
        entry.recent_gap = observed.recent_gap;
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy)]
struct TestWatchdogOverride {
    policy: WatchdogPolicy,
    speed: WatchdogSpeed,
}

#[cfg(test)]
thread_local! {
    static TEST_WATCHDOG_OVERRIDE: std::cell::RefCell<Option<TestWatchdogOverride>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_watchdog_override() -> Option<TestWatchdogOverride> {
    TEST_WATCHDOG_OVERRIDE.with(|cell| *cell.borrow())
}

#[cfg(test)]
pub(crate) struct WatchdogTestGuard(Option<TestWatchdogOverride>);

#[cfg(test)]
impl WatchdogTestGuard {
    pub(crate) fn fixed(
        first_progress: std::time::Duration,
        no_progress: std::time::Duration,
    ) -> Self {
        let ov = TestWatchdogOverride {
            policy: WatchdogPolicy::fixed(first_progress, no_progress),
            speed: WatchdogSpeed::default(),
        };
        Self(TEST_WATCHDOG_OVERRIDE.with(|cell| cell.replace(Some(ov))))
    }

    pub(crate) fn scaled(scale: f64, speed: Option<WatchdogSpeed>) -> Self {
        let ov = TestWatchdogOverride {
            policy: WatchdogPolicy::scaled(scale),
            speed: speed.unwrap_or_default(),
        };
        Self(TEST_WATCHDOG_OVERRIDE.with(|cell| cell.replace(Some(ov))))
    }
}

#[cfg(test)]
impl Drop for WatchdogTestGuard {
    fn drop(&mut self) {
        TEST_WATCHDOG_OVERRIDE.with(|cell| cell.replace(self.0.take()));
    }
}

struct WatchdogState {
    started: std::time::Instant,
    last_progress: std::time::Instant,
    saw_progress: bool,
    last_prompt_processed: Option<u64>,
    prompt_tokens: u64,
    speed: WatchdogSpeed,
    policy: WatchdogPolicy,
    tripped: bool,
}

impl WatchdogState {
    fn check_at(&mut self, now: std::time::Instant) -> bool {
        if self.tripped {
            return true;
        }
        let expired = if self.saw_progress {
            now.saturating_duration_since(self.last_progress)
                >= no_progress_window_with(self.speed, self.policy)
        } else {
            now.saturating_duration_since(self.started)
                >= first_progress_deadline_with(self.prompt_tokens, self.speed, self.policy)
        };
        if expired {
            self.tripped = true;
        }
        self.tripped
    }
}

struct CallWatchdog {
    state: Arc<std::sync::Mutex<WatchdogState>>,
}

impl CallWatchdog {
    fn new(prompt_tokens: u64, speed: WatchdogSpeed, policy: WatchdogPolicy) -> Self {
        let now = std::time::Instant::now();
        Self {
            state: Arc::new(std::sync::Mutex::new(WatchdogState {
                started: now,
                last_progress: now,
                saw_progress: false,
                last_prompt_processed: None,
                prompt_tokens,
                speed,
                policy,
                tripped: false,
            })),
        }
    }

    fn stop_switch(&self, user_cancel: Option<&CancelToken>) -> nyx_core::http::StopSwitch {
        let state = Arc::clone(&self.state);
        let cancel = user_cancel.cloned();
        nyx_core::http::StopSwitch::new(move || {
            if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return true;
            }
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.check_at(std::time::Instant::now())
        })
    }

    fn note_chunk(&self, v: &Value, now: std::time::Instant) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let progress = &v["prompt_progress"];
        let mut prompt_advanced = false;
        let processed = progress["processed"].as_u64().or_else(|| {
            progress["processed"]
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map(|n| n as u64)
        });
        if let Some(done) = processed
            && done > 0
            && s.last_prompt_processed.is_none_or(|prev| done > prev)
        {
            s.last_prompt_processed = Some(done);
            prompt_advanced = true;
        }
        if let (Some(done), Some(ms)) =
            (progress["processed"].as_f64(), progress["time_ms"].as_f64())
        {
            let cached = progress["cache"].as_f64().unwrap_or(0.0);
            let secs = ms / 1000.0;
            if done > cached && secs > 0.0 {
                s.speed.prefill_tps = positive_finite(Some((done - cached) / secs));
            }
        }
        let timings = &v["timings"];
        if let Some(r) = positive_finite(timings["prompt_per_second"].as_f64()) {
            s.speed.prefill_tps = Some(r);
        }
        if let Some(r) = positive_finite(timings["predicted_per_second"].as_f64()) {
            s.speed.decode_tps = Some(r);
        }
        let delta = &v["choices"][0]["delta"];
        let content_delta = delta["content"].as_str().is_some_and(|t| !t.is_empty());
        let reasoning_delta = !super::providers::openai_reasoning(delta).text.is_empty();
        let tool_call_delta = delta["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| {
                c["function"]["name"]
                    .as_str()
                    .is_some_and(|t| !t.is_empty())
                    || c["function"]["arguments"]
                        .as_str()
                        .is_some_and(|t| !t.is_empty())
            });
        let token_delta = content_delta || reasoning_delta || tool_call_delta;
        if token_delta || prompt_advanced {
            if s.saw_progress {
                let gap = now.saturating_duration_since(s.last_progress);
                s.speed.recent_gap = Some(match s.speed.recent_gap {
                    Some(prev) => prev.mul_f64(0.7) + gap.mul_f64(0.3),
                    None => gap,
                });
            } else if token_delta {
                s.speed.ttft_ms = Some(now.saturating_duration_since(s.started).as_millis() as u64);
            }
            s.saw_progress = true;
            s.last_progress = now;
            return true;
        }
        false
    }

    fn check(&self) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.check_at(std::time::Instant::now())
    }

    fn tripped(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).tripped
    }

    fn save_speed(&self, model: &str) {
        #[cfg(test)]
        if test_watchdog_override().is_some() {
            return;
        }
        let speed = self.state.lock().unwrap_or_else(|e| e.into_inner()).speed;
        record_speed(model, speed);
    }
}

/// Put a streamed `/v1/chat/completions` reply back into the one-body shape
/// [`parse_openai_reply`] reads: content, reasoning and tool calls joined
/// from their deltas (a call's arguments arrive in pieces, keyed by
/// `index`), plus the last chunk's usage and timings. `cancelled` is asked
/// between chunks; returning stops reading, which closes the stream.
///
/// The words and the thinking also go to `on_event` as they arrive. The flag
/// says whether the stream ended the way it should.
fn assemble_sse_deltas(
    reader: impl BufRead,
    cancelled: &dyn Fn() -> bool,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<(Value, bool), String> {
    assemble_sse_deltas_watched(reader, cancelled, None, on_event)
}

fn assemble_sse_deltas_watched(
    reader: impl BufRead,
    cancelled: &dyn Fn() -> bool,
    watchdog: Option<&CallWatchdog>,
    on_event: &mut dyn FnMut(StreamEvent),
) -> Result<(Value, bool), String> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: Vec<CallParts> = Vec::new();
    let mut finish = Value::Null;
    let mut usage = Value::Null;
    let mut timings = Value::Null;
    let mut saw_done = false;
    let code = LOCAL_PROMPT.with(|s| s.borrow().as_ref().is_some_and(|s| s.prepared.code));
    let mut content_guard = if code {
        super::local_repeat::LoopGuard::for_code()
    } else {
        super::local_repeat::LoopGuard::default()
    };
    let mut reason_guard = super::local_repeat::LoopGuard::default();
    for line in reader.lines() {
        if cancelled() {
            return Err("cancelled".into());
        }
        let line = match line {
            Ok(line) => line,
            Err(err) => {
                if cancelled() {
                    return Err("cancelled".into());
                }
                if let Some(why) = super::local_sidecar::cut_reason() {
                    return Err(why.to_string());
                }
                if watchdog.is_some_and(CallWatchdog::tripped) {
                    return Err(watchdog_trip_err());
                }
                return Err(request_failed_io(err));
            }
        };
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        };
        if data.is_empty() {
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        }
        if data == "[DONE]" {
            saw_done = true;
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        };
        if let Some(e) = v.get("error") {
            return Err(format!("local model error: {e}"));
        }
        super::local_metrics::observe(&v);
        if let Some(wd) = watchdog {
            wd.note_chunk(&v, std::time::Instant::now());
            if wd.check() {
                return Err(watchdog_trip_err());
            }
        }
        if !v["usage"].is_null() {
            usage = v["usage"].clone();
        }
        if !v["timings"].is_null() && super::local_metrics::final_timings(&v) {
            timings = v["timings"].clone();
        }
        let choice = &v["choices"][0];
        if !choice["finish_reason"].is_null() {
            finish = choice["finish_reason"].clone();
        }
        let delta = &choice["delta"];
        if let Some(t) = delta["content"].as_str() {
            let kept = super::local_repeat::keep_prefix(&mut content_guard, t);
            if !kept.is_empty() {
                on_event(StreamEvent::TextDelta(kept.to_string()));
                content.push_str(kept);
            }
        }
        // llama-server says `reasoning_content`; Ollama says `reasoning`.
        let thought = super::providers::openai_reasoning(delta);
        let kept = super::local_repeat::keep_prefix(&mut reason_guard, &thought.text);
        if !kept.is_empty() {
            on_event(StreamEvent::ReasoningDelta(kept.into()));
            reasoning.push_str(kept);
        }
        for c in delta["tool_calls"].as_array().into_iter().flatten() {
            const MAX_TOOL_CALL_INDEX: usize = 256;
            let at = c["index"]
                .as_u64()
                .and_then(|i| usize::try_from(i).ok())
                .unwrap_or(calls.len());
            if at >= MAX_TOOL_CALL_INDEX {
                continue;
            }
            if calls.len() <= at {
                calls.resize_with(at + 1, CallParts::default);
            }
            let part = &mut calls[at];
            if let Some(id) = c["id"].as_str().filter(|i| !i.is_empty()) {
                part.id = id.to_string();
            }
            if let Some(n) = c["function"]["name"].as_str() {
                part.name.push_str(n);
            }
            if let Some(a) = c["function"]["arguments"].as_str() {
                part.arguments.push_str(a);
            }
        }
        if content_guard.stopped() || reason_guard.stopped() {
            break;
        }
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    if watchdog.is_some_and(CallWatchdog::tripped) {
        return Err(watchdog_trip_err());
    }
    let cut = content_guard.stopped() || reason_guard.stopped();
    super::local_repeat::with_note(&mut content, cut);
    if cut && finish.is_null() {
        finish = json!("stop");
    }
    let calls: Vec<Value> = calls
        .into_iter()
        // A call with no name stays, so it is reported and not lost.
        .filter(|c| !c.name.is_empty() || !c.arguments.is_empty())
        .map(|c| {
            json!({
                "id": c.id,
                "type": "function",
                "function": { "name": c.name, "arguments": c.arguments },
            })
        })
        .collect();
    if content.is_empty() && reasoning.is_empty() && calls.is_empty() {
        if let Some(why) = super::local_sidecar::cut_reason() {
            return Err(why.to_string());
        }
        return Err("local model stream ended with no content".into());
    }
    let mut message = json!({ "role": "assistant", "content": content });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    let mut reply = json!({
        "choices": [{ "index": 0, "message": message, "finish_reason": finish }],
        "usage": usage,
    });
    if !timings.is_null() {
        reply["timings"] = timings;
    }
    Ok((reply, saw_done || !finish.is_null()))
}

/// A `/v1/chat/completions` body with what [`super::local_effort::Thinking::plan`]
/// sends for the turn's effort (`reasoning_effort`, `chat_template_kwargs`).
fn chat_body(
    model: &str,
    messages: &[ChatMessage],
    stream: bool,
    effort: &super::local_effort::Sent,
) -> Value {
    let mut body = json!({
        "model": model,
        "stream": stream,
        "messages": messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
    });
    effort.apply(&mut body);
    body
}

fn loopback_base(base: &str) -> bool {
    let trimmed = base.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    nyx_core::http::dialed_host(trimmed)
        .as_deref()
        .is_some_and(super::local_sidecar::is_loopback_host)
}

fn content_from_completion(v: &Value) -> Option<String> {
    v.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            v.get("choices")
                .and_then(|c| c.get(0))
                .and_then(|c| c.get("delta"))
                .and_then(|d| d.get("content"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

fn parse_json_object(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        if v.is_object() {
            return Some(v);
        }
    }
    let start = t.find('{')?;
    let end = t.rfind('}')?;
    if start > end {
        return None;
    }
    serde_json::from_str(&t[start..=end]).ok()
}

fn read_sse_reader(
    reader: impl BufRead,
    on_delta: &mut dyn FnMut(&str),
    token: &str,
    cancelled: &dyn Fn() -> bool,
    watchdog: Option<&CallWatchdog>,
) -> Result<String, String> {
    let mut full = String::new();
    let mut guard = super::local_repeat::LoopGuard::default();
    // llama-server puts the reply's timings on its last chunk.
    let mut timings = None;
    for line in reader.lines() {
        if cancelled() {
            return Err("cancelled".into());
        }
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                if cancelled() {
                    return Err("cancelled".into());
                }
                if let Some(why) = super::local_sidecar::cut_reason() {
                    return Err(why.to_string());
                }
                if watchdog.is_some_and(CallWatchdog::tripped) {
                    return Err(watchdog_trip_err());
                }
                return Err(format!("local model stream: {e}"));
            }
        };
        let Some(data) = line.strip_prefix("data:") else {
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            if watchdog.is_some_and(CallWatchdog::check) {
                return Err(watchdog_trip_err());
            }
            continue;
        };
        if let Some(e) = v.get("error") {
            return Err(format!("local model error: {e}"));
        }
        super::local_metrics::observe(&v);
        if let Some(wd) = watchdog {
            wd.note_chunk(&v, std::time::Instant::now());
            if wd.check() {
                return Err(watchdog_trip_err());
            }
        }
        if v.get("timings").is_some() && super::local_metrics::final_timings(&v) {
            timings = Some(v.clone());
        }
        if let Some(piece) = v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("delta"))
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
        {
            let kept = super::local_repeat::keep_prefix(&mut guard, piece);
            if !kept.is_empty() {
                on_delta(kept);
                full.push_str(kept);
            }
            if guard.stopped() {
                break;
            }
        }
    }
    if cancelled() {
        return Err("cancelled".into());
    }
    if watchdog.is_some_and(CallWatchdog::tripped) {
        return Err(watchdog_trip_err());
    }
    if guard.stopped() {
        on_delta(super::local_repeat::REPEAT_NOTE);
        full.push_str(super::local_repeat::REPEAT_NOTE);
    }
    if let Some(v) = timings {
        note_chat_timings(&v, Some(token));
    }
    if full.is_empty() {
        if let Some(why) = super::local_sidecar::cut_reason() {
            return Err(why.to_string());
        }
        return Err("local model stream ended with no content".into());
    }
    Ok(full)
}

/// Count a finished reply toward the live draft check.
fn note_timings(v: &Value) {
    if let Some(t) = nyx_core::local_draft::timings_of(v) {
        super::local_spec::note_reply(&t);
    }
}

/// [`note_timings`] for a chat reply, which also scores the auto-tune arm
/// the server runs (a background label is too short to say much).
fn note_chat_timings(v: &Value, token: Option<&str>) {
    note_timings(v);
    if let Some((ms, prompt_n, cache_n)) = super::local_warm::take_first_reply(v) {
        let detail = super::local_warm::first_reply_detail(prompt_n, cache_n);
        super::local_health::log_ms("first_reply", Some(&detail), Some(ms));
        super::local_kv::judge_restore(prompt_n, cache_n);
    }
    let t = &v["timings"];
    // Route metrics: stash for the model-call span that closes this turn.
    super::log::note_reply_timings(t);
    if let Some(token) = token
        && super::local_sidecar::confirm_loaded_backend(token).is_some()
        && let Some(tok_s) = t["predicted_per_second"].as_f64()
        && let Some(prompt_tokens) = t["prompt_n"].as_u64()
    {
        super::local_tune::observe_chat(
            token,
            tok_s,
            t["prompt_per_second"].as_f64().unwrap_or(0.0),
            prompt_tokens,
            t["predicted_n"].as_u64().unwrap_or(0),
        );
    }
}

/// Build a runtime from a running sidecar endpoint, if any: the server the
/// request was admitted to, so a warm relaunch never moves it mid-call.
pub fn from_global_sidecar(busy: super::local_sidecar::Busy) -> Option<Arc<dyn LocalRuntime>> {
    let end = match busy.endpoint() {
        Some(end) => end.clone(),
        None => super::local_sidecar::global_endpoint()?,
    };
    let mut rt = HttpLocalRuntime::new(end.base_url, end.token)
        .with_thinking(end.thinking)
        .with_slots(end.slots, end.unified, end.in_flight)
        .with_sight(end.sees_pictures)
        .with_draft(end.drafting)
        .with_routed(end.routed)
        .with_display_name(end.model_name);
    if end.routed {
        rt = rt.with_model(super::local_preset::SLOT_CHAT);
    }
    rt.busy = Some(Arc::new(busy));
    Some(Arc::new(rt))
}

/// Response returned by [`proxy_chat_completions`] from local `llama-server`.
pub enum ProxyCompletion {
    Json {
        status: u16,
        body: Value,
    },
    Stream {
        status: u16,
        reader: Box<dyn std::io::Read + Send>,
    },
}

/// Proxy `GET /v1/models` to the loopback `llama-server` with `stop` abort wiring.
pub fn proxy_models(
    base_url: &str,
    token: &str,
    stop: &nyx_core::http::StopSwitch,
) -> Result<(u16, Value), String> {
    if !loopback_base(base_url) {
        return Err("local model URL must be loopback (127.0.0.1 / localhost)".into());
    }
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v1/models");
    let auth = format!("Bearer {token}");
    let resp = nyx_core::http::with_stop(stop, || {
        HttpLocalRuntime::agent()
            .get(&url)
            .header("Authorization", &auth)
            .any_status()
            .call()
    })
    .map_err(request_failed_http)?;
    let status = resp.status();
    let text = nyx_core::http::with_stop(stop, || resp.into_string()).map_err(request_failed_io)?;
    let body = serde_json::from_str::<Value>(&text)
        .unwrap_or_else(|_| json!({ "ok": status < 400, "error": status_message(status, &text) }));
    Ok((status, body))
}

/// Proxy `POST /v1/chat/completions` to the loopback `llama-server` on non-zero `slot`
/// (`slot >= 1`; slot 0 stays reserved for host interactive chat), aborting immediately when `stop` trips.
pub fn proxy_chat_completions(
    base_url: &str,
    token: &str,
    mut body: Value,
    slot: u32,
    stop: &nyx_core::http::StopSwitch,
) -> Result<ProxyCompletion, String> {
    if !loopback_base(base_url) {
        return Err("local model URL must be loopback (127.0.0.1 / localhost)".into());
    }
    if slot == 0 {
        return Err("slot 0 is reserved for host interactive chat".into());
    }
    if !body.is_object() {
        return Err("Request body must be a JSON object.".into());
    }
    string_content(&mut body);
    body["id_slot"] = json!(slot);
    super::local_pool::aim(token, &mut body, false);
    let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v1/chat/completions");
    let auth = format!("Bearer {token}");

    enum Inner {
        Json(u16, String),
        Stream(u16, Box<dyn std::io::Read + Send>),
    }

    let inner = nyx_core::http::with_stop(stop, || -> Result<Inner, nyx_core::http::Error> {
        let resp = HttpLocalRuntime::agent()
            .post(&url)
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .any_status()
            .send_json(body)?;
        let status = resp.status();
        if stream && status == 200 {
            Ok(Inner::Stream(status, Box::new(resp.into_reader())))
        } else {
            let text = resp.into_string().unwrap_or_default();
            Ok(Inner::Json(status, text))
        }
    })
    .map_err(request_failed_http)?;

    match inner {
        Inner::Stream(status, reader) => Ok(ProxyCompletion::Stream { status, reader }),
        Inner::Json(status, text) => {
            let body = serde_json::from_str::<Value>(&text).unwrap_or_else(
                |_| json!({ "ok": status < 400, "error": status_message(status, &text) }),
            );
            Ok(ProxyCompletion::Json { status, body })
        }
    }
}

/// Default connect timeout (`2s`) for remote paired Fleet GPU requests so slow or sleeping
/// hosts fail over quickly instead of stalling chat.
pub const FLEET_GPU_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Default per-chunk / socket read idle timeout (`15s`) for remote paired Fleet GPU streams.
pub const FLEET_GPU_STREAM_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Remote [`LocalRuntime`] client that borrows a paired `T2+` Fleet host's GPU
/// via `POST /v1/compute/chat/completions` over pinned TLS (or Cloudflare Access HTTPS).
#[derive(Clone)]
pub struct FleetGpuRuntime {
    peer: super::fleet_compute::FleetGpuPeer,
    model: String,
    connect_timeout: std::time::Duration,
    idle_timeout: std::time::Duration,
}

impl std::fmt::Debug for FleetGpuRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FleetGpuRuntime")
            .field("hub_id", &self.peer.hub_id)
            .field("hub_name", &self.peer.hub_name)
            .field("base_url", &self.peer.base_url)
            .field("model", &self.model)
            .finish()
    }
}

impl FleetGpuRuntime {
    pub fn new(peer: super::fleet_compute::FleetGpuPeer) -> Self {
        let model = peer
            .status
            .models
            .first()
            .cloned()
            .unwrap_or_else(|| "local".to_string());
        Self {
            peer,
            model,
            connect_timeout: FLEET_GPU_CONNECT_TIMEOUT,
            idle_timeout: FLEET_GPU_STREAM_IDLE_TIMEOUT,
        }
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let trimmed = model.into();
        if !trimmed.is_empty() {
            self.model = trimmed;
        }
        self
    }

    pub fn with_timeouts(
        mut self,
        connect: std::time::Duration,
        idle: std::time::Duration,
    ) -> Self {
        self.connect_timeout = connect;
        self.idle_timeout = idle;
        self
    }

    fn fail_peer(&self, err: String) -> String {
        super::fleet_compute::mark_fleet_gpu_failed(
            &self.peer.hub_id,
            super::fleet_compute::unix_ms_now(),
        );
        err
    }

    fn agent(&self) -> Result<nyx_core::http::Agent, String> {
        let trimmed = self.peer.base_url.trim();
        if !trimmed.to_ascii_lowercase().starts_with("https://") {
            return Err("fleet compute URL must be https://".into());
        }
        let opts = nyx_core::http::Opts {
            connect: self.connect_timeout,
            read: Some(self.idle_timeout),
            redirects: 0,
            ..Default::default()
        };
        if let Some(fp) = self.peer.cert_fingerprint.as_deref() {
            return nyx_core::http::agent_pinned_tls(opts, fp);
        }
        if !super::fleet_compute::is_cloudflare_url(trimmed) {
            return Err("fleet compute host missing pinned TLS certificate fingerprint".into());
        }
        if nyx_core::offline::enabled() {
            return Err("offline mode blocks Cloudflare Fleet tunnel".into());
        }
        Ok(HttpLocalRuntime::agent_with(nyx_core::http::Opts {
            public_only: true,
            ..opts
        }))
    }

    fn post_compute(
        &self,
        body: &Value,
        stop: Option<&nyx_core::http::StopSwitch>,
    ) -> Result<nyx_core::http::Response, String> {
        let agent = self.agent()?;
        let url = format!(
            "{}/v1/compute/chat/completions",
            self.peer.base_url.trim_end_matches('/')
        );
        let auth = format!("Bearer {}", self.peer.token);
        let cf = self.peer.cf_access.clone();
        let payload = body.clone();
        let send = || {
            let mut req = agent
                .post(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json");
            if let Some((cid, csec)) = cf.as_ref() {
                req = req
                    .header("CF-Access-Client-Id", cid)
                    .header("CF-Access-Client-Secret", csec);
            }
            req.any_status().send_json(payload)
        };
        let res = match stop {
            Some(sw) => nyx_core::http::with_stop(sw, send),
            None => send(),
        };
        match res {
            Ok(resp) if !(200..300).contains(&resp.status()) => {
                let code = resp.status();
                let text = resp.into_string().unwrap_or_default();
                Err(self.fail_peer(status_message(code, &text)))
            }
            Ok(resp) => Ok(resp),
            Err(nyx_core::http::Error::Status { code, body, .. }) => {
                Err(self.fail_peer(status_message(code, &body)))
            }
            Err(err) => Err(self.fail_peer(request_failed_http(err))),
        }
    }

    fn ask_json(&self, system: &str, text: &str, lean: &Lean) -> Result<Value, String> {
        let messages = [
            ChatMessage {
                role: "system".into(),
                content: system.into(),
            },
            ChatMessage {
                role: "user".into(),
                content: text.into(),
            },
        ];
        let mut body = chat_body(
            &self.model,
            &messages,
            false,
            &super::local_effort::Sent::default(),
        );
        lean.apply(&mut body);
        let resp = self.post_compute(&body, None)?;
        let v: Value = resp
            .into_json()
            .map_err(|e| self.fail_peer(format!("fleet compute JSON: {e}")))?;
        let raw = content_from_completion(&v)
            .ok_or_else(|| self.fail_peer("fleet compute returned no content".into()))?;
        parse_json_object(&raw)
            .ok_or_else(|| self.fail_peer(format!("fleet compute non-JSON output: {raw}")))
    }

    /// Stream an OpenAI-format tool/text turn from the paired Fleet GPU host,
    /// firing `on_event` on each arriving chunk and failing closed if the host
    /// disconnects before `[DONE]`/`finish_reason` or hits an idle timeout.
    pub fn chat_tools_stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let mut body = openai_body(&self.model, None, req);
        if super::local_image::forced() || require_tool() {
            body["tool_choice"] = json!("required");
        }
        body["stream"] = json!(true);
        body["stream_options"] = json!({ "include_usage": true });
        string_content(&mut body);
        let stop = cancel.stop_switch();
        let resp = self.post_compute(&body, Some(&stop))?;
        let text = if resp.content_type().contains("event-stream")
            || resp.content_type().contains("stream")
        {
            let reader = nyx_core::http::with_stop(&stop, || resp.into_reader());
            let (reply, finished) =
                assemble_sse_deltas(BufReader::new(reader), &|| cancel.is_cancelled(), on_event)
                    .map_err(|e| {
                        if cancel.is_cancelled() {
                            e
                        } else {
                            self.fail_peer(e)
                        }
                    })?;
            if !finished {
                return Err(self.fail_peer("fleet GPU host disconnected before completion".into()));
            }
            note_chat_timings(&reply, None);
            reply.to_string()
        } else {
            resp.into_string()
                .map_err(|e| self.fail_peer(format!("fleet compute read: {e}")))?
        };
        let mut turn = parse_openai_reply(&text).map_err(|e| self.fail_peer(e.to_string()))?;
        let reader = Reader {
            family: lp::Family::known("", &self.model),
            json_only: false,
        };
        match settle_turn(&mut turn, &req.tools, reader) {
            Settled::Malformed(why) => Err(format!(
                "{}: {why}",
                super::local_harmony::UNREADABLE_TOOL_CALL
            )),
            Settled::None | Settled::Recovered(_) => Ok(turn),
        }
    }
}

impl LocalRuntime for FleetGpuRuntime {
    fn classify(&self, text: &str, labels: &[&str]) -> Result<Value, String> {
        let labels_csv = labels.join(", ");
        let system = format!(
            "Reply with one JSON object only: {{\"label\": \"<one of: {labels_csv}>\", \"score\": <0.0-1.0>}}. No markdown."
        );
        self.ask_json(&system, text, &Lean::classify(labels))
    }

    fn summarize(&self, text: &str, max_words: u32) -> Result<Value, String> {
        let system = format!(
            "Reply with one JSON object only: {{\"summary\": \"...\"}} of at most {max_words} words. No markdown."
        );
        self.ask_json(&system, text, &Lean::summarize(max_words))
    }

    fn difficulty(&self, text: &str) -> Result<Value, String> {
        let system =
            "Reply with one JSON object only: {\"d\": <0.0-1.0>} for task difficulty. No markdown.";
        self.ask_json(system, text, &Lean::difficulty())
    }

    fn chat_stream(
        &self,
        messages: &[ChatMessage],
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        self.chat_stream_at(messages, None, on_delta)
    }

    fn chat_stream_at(
        &self,
        messages: &[ChatMessage],
        effort: Option<&str>,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<String, String> {
        let mut body = chat_body(
            &self.model,
            messages,
            true,
            &super::local_effort::Thinking::default().plan(effort),
        );
        body["stream_options"] = json!({ "include_usage": true });
        let resp = self.post_compute(&body, None)?;
        let ctype = resp.content_type().to_string();
        if ctype.contains("text/event-stream") || ctype.contains("stream") {
            let on_text = &mut |ev| {
                if let StreamEvent::TextDelta(t) = ev {
                    on_delta(&t);
                }
            };
            let (reply, finished) =
                assemble_sse_deltas(BufReader::new(resp.into_reader()), &|| false, on_text)
                    .map_err(|e| self.fail_peer(e))?;
            if !finished {
                return Err(self.fail_peer("fleet GPU host disconnected before completion".into()));
            }
            note_chat_timings(&reply, None);
            return reply["choices"][0]["message"]["content"]
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| self.fail_peer("fleet GPU stream ended with no content".into()));
        }
        let v: Value = resp
            .into_json()
            .map_err(|e| self.fail_peer(format!("fleet compute JSON: {e}")))?;
        note_chat_timings(&v, None);
        let text = content_from_completion(&v)
            .ok_or_else(|| self.fail_peer("fleet compute returned no content".into()))?;
        if !text.is_empty() {
            on_delta(&text);
        }
        Ok(text)
    }

    fn chat_tools(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
    ) -> Result<TurnOutput, String> {
        self.chat_tools_stream(req, cancel, &mut |_| {})
    }

    fn chat_tools_stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        on_event: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, String> {
        FleetGpuRuntime::chat_tools_stream(self, req, cancel, on_event)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_pinned_router_chat_load_failure_is_an_oom_candidate() {
        let response = |message| {
            serde_json::json!({
                "error": {"message": message, "type": "server_error"}
            })
            .to_string()
        };
        assert!(is_lazy_chat_load_error(
            500,
            &response("model name=chat failed to load")
        ));
        assert!(!is_lazy_chat_load_error(
            500,
            &response("model name=embed failed to load")
        ));
        assert!(!is_lazy_chat_load_error(
            503,
            &response("model name=chat failed to load")
        ));
        assert!(!is_lazy_chat_load_error(
            500,
            &response("inference failed after chat had loaded")
        ));
    }

    use super::*;
    use crate::route::local_sidecar::fake_server::FakeServer;
    use nyx_core::wire::Thought;

    fn assemble_sse(reader: impl BufRead, cancelled: &dyn Fn() -> bool) -> Result<Value, String> {
        assemble_sse_deltas(reader, cancelled, &mut |_| {}).map(|(reply, _)| reply)
    }

    fn sse(lines: &[&str]) -> std::io::Cursor<Vec<u8>> {
        let text: String = lines.iter().map(|l| format!("data: {l}\n\n")).collect();
        std::io::Cursor::new(text.into_bytes())
    }

    #[test]
    fn a_streamed_tool_turn_is_put_back_together_from_its_deltas() {
        let stream = sse(&[
            r#"{"choices":[{"delta":{"reasoning_content":"look "}}]}"#,
            r#"{"choices":[{"delta":{"reasoning_content":"it up"}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.rs\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"c2","function":{"name":"ls","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":12,"completion_tokens":7}}"#,
            "[DONE]",
        ]);
        let reply = assemble_sse(stream, &|| false).unwrap();
        let msg = &reply["choices"][0]["message"];
        assert_eq!(msg["reasoning_content"], "look it up");
        assert_eq!(msg["tool_calls"][0]["id"], "c1");
        assert_eq!(msg["tool_calls"][0]["function"]["name"], "read_file");
        assert_eq!(
            msg["tool_calls"][0]["function"]["arguments"],
            r#"{"path":"a.rs"}"#
        );
        assert_eq!(msg["tool_calls"][1]["function"]["name"], "ls");
        assert_eq!(reply["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(reply["usage"]["prompt_tokens"], 12);
        let out = parse_openai_reply(&reply.to_string()).unwrap();
        assert_eq!(out.calls.len(), 2);
        assert_eq!(out.calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(out.reasoning, "look it up");
    }

    /// llama-server names a model's thinking `reasoning_content`, and some
    /// builds `reasoning`. The words wait: they may be a tool call as text.
    #[test]
    fn a_local_tool_turn_shows_its_thinking_as_it_arrives() {
        use std::io::Write;
        for field in ["reasoning_content", "reasoning"] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let (shown_tx, shown_rx) = std::sync::mpsc::channel::<()>();
            let server = std::thread::spawn(move || {
                let mut live = false;
                for conn in listener.incoming() {
                    let mut stream = conn.unwrap();
                    let request =
                        crate::route::local_sidecar::fake_server::read_http_request(&mut stream)
                            .unwrap();
                    if !request.contains("chat/completions") {
                        write_status(&mut stream, 200, r#"{"n_ctx":8192}"#);
                        continue;
                    }
                    let first = format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"{field}\":\"look \"}}}}]}}\n\n"
                    );
                    let rest = format!(
                        "data: {{\"choices\":[{{\"delta\":{{\"{field}\":\"it up\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"4C.\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                    );
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{first}", first.len() + rest.len()).unwrap();
                    stream.flush().unwrap();
                    // The rest goes only once the first thought was shown.
                    live = shown_rx
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .is_ok();
                    stream.write_all(rest.as_bytes()).unwrap();
                    break;
                }
                live
            });
            let rt = HttpLocalRuntime::new(&base, "t");
            let mut seen = Vec::new();
            let out = rt
                .chat_tools_stream(
                    &tool_followup(vec![("c1", "4C".into())]),
                    &CancelToken::new(),
                    &mut |ev| {
                        if let StreamEvent::ReasoningDelta(Thought { text: t, .. }) = ev {
                            seen.push(t);
                            let _ = shown_tx.send(());
                        }
                    },
                )
                .unwrap();
            assert!(
                server.join().unwrap(),
                "{field}: shown before the reply ended"
            );
            assert_eq!(seen, ["look ", "it up"], "{field}");
            assert_eq!(out.reasoning, "look it up", "{field}");
            assert_eq!(out.text, "4C.", "{field}");
        }
    }

    #[test]
    fn a_streamed_turn_stops_reading_once_cancelled_and_an_empty_one_errs() {
        let stream = sse(&[r#"{"choices":[{"delta":{"content":"hi"}}]}"#]);
        assert_eq!(
            assemble_sse(stream, &|| true).err(),
            Some("cancelled".into())
        );
        let empty = sse(&["[DONE]"]);
        assert_eq!(
            assemble_sse(empty, &|| false).err(),
            Some("local model stream ended with no content".into())
        );
        let text = sse(&[
            r#"{"choices":[{"delta":{"content":"he"}}]}"#,
            r#"{"choices":[{"delta":{"content":"llo"}}]}"#,
        ]);
        let reply = assemble_sse(text, &|| false).unwrap();
        assert_eq!(reply["choices"][0]["message"]["content"], "hello");
        assert!(reply["choices"][0]["message"].get("tool_calls").is_none());
    }

    #[test]
    fn a_repeated_emoji_stream_is_cut_at_32_and_a_normal_one_is_not() {
        let mut lines = Vec::new();
        for _ in 0..80 {
            lines.push(r#"{"choices":[{"delta":{"content":"😀"}}]}"#.to_string());
        }
        lines.push(r#"{"choices":[{"delta":{"content":"TAIL"}}]}"#.to_string());
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let reply = assemble_sse(sse(&refs), &|| false).unwrap();
        let content = reply["choices"][0]["message"]["content"].as_str().unwrap();
        assert_eq!(content.chars().filter(|ch| *ch == '😀').count(), 32);
        assert!(!content.contains("TAIL"));
        assert!(content.ends_with("(Stopped. This reply was repeating.)"));
        assert_eq!(reply["choices"][0]["finish_reason"], "stop");

        let prose = sse(&[
            r#"{"choices":[{"delta":{"content":"I went to the store "}}]}"#,
            r#"{"choices":[{"delta":{"content":"and then I went home."}}]}"#,
        ]);
        let reply = assemble_sse(prose, &|| false).unwrap();
        assert_eq!(
            reply["choices"][0]["message"]["content"],
            "I went to the store and then I went home."
        );
    }

    /// Stop while the local server still reads a long prompt (no token
    /// yet): the turn ends at once and the socket closes, so the server
    /// stops and the GPU goes back to the game.
    #[test]
    fn stop_during_a_long_prompt_hangs_up_the_local_server() {
        use std::io::Read;
        use std::time::{Duration, Instant};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = [0u8; 4096];
            // Read the request and keep reading: a hang-up reads as EOF.
            loop {
                match c.read(&mut buf) {
                    Ok(0) => return true,
                    Ok(_) => {}
                    Err(e) => return e.kind() == std::io::ErrorKind::ConnectionReset,
                }
            }
        });
        let rt = HttpLocalRuntime::new(&base, "t");
        let cancel = CancelToken::new();
        let pressed = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            pressed.cancel();
        });
        let req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: Vec::new(),
            conversation_id: "c".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let started = Instant::now();
        let out = rt.chat_tools(&req, &cancel);
        assert_eq!(out.err(), Some("cancelled".into()));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert!(server.join().unwrap(), "the server saw the hang-up");
    }

    #[test]
    fn http_runtime_reads_json_helpers_from_fake() {
        let fake = FakeServer::start(None);
        let rt = HttpLocalRuntime::new(fake.base_url(), fake.token.clone());
        let d = rt.difficulty("hard bug").expect("d");
        assert_eq!(d["d"], 0.5);
    }

    #[test]
    fn the_device_window_comes_from_props() {
        let fake = FakeServer::start(None);
        let rt = HttpLocalRuntime::new(fake.base_url(), fake.token.clone());
        assert_eq!(rt.context_tokens(), Some(8_192));
        let wrong = HttpLocalRuntime::new(fake.base_url(), "not-the-token");
        assert_eq!(wrong.fetch_n_ctx(), None);
    }

    /// Answers `n` chat requests with a JSON object and hands back each body.
    fn capture_server(n: usize) -> (String, std::thread::JoinHandle<Vec<Value>>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            while bodies.len() < n {
                let (mut c, _) = l.accept().unwrap();
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut len = 0usize;
                let mut props = false;
                loop {
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if line.starts_with("GET /props") {
                        props = true;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                if props {
                    write_status(&mut c, 404, "{}");
                    continue;
                }
                let mut body = vec![0u8; len];
                r.read_exact(&mut body).unwrap();
                bodies.push(serde_json::from_slice(&body).unwrap());
                let reply = r#"{"choices":[{"message":{"content":"{\"ok\":true}"}}]}"#;
                write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
            }
            bodies
        });
        (base, h)
    }

    #[test]
    fn a_picture_step_must_call_a_tool_and_other_steps_choose() {
        let (base, server) = capture_server(2);
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: Vec::new(),
            conversation_id: "c".into(),
            tools: vec![
                json!({"name": "image_generate", "description": "Generate images.", "parameters": {"type": "object"}}),
            ],
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        {
            let _force = super::super::local_image::ForceGuard::set();
            let _ = rt.chat_tools(&req, &CancelToken::new());
        }
        let _ = rt.chat_tools(&req, &CancelToken::new());
        let bodies = server.join().unwrap();
        assert_eq!(bodies[0]["tool_choice"], json!("required"));
        assert_eq!(bodies[1].get("tool_choice"), None);
    }

    #[test]
    fn a_repair_retry_requires_a_tool_call_and_the_next_step_chooses() {
        let (base, server) = capture_server(2);
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: Vec::new(),
            conversation_id: "c".into(),
            tools: vec![json!({
                "type": "function",
                "name": "read_file",
                "description": "Read a file.",
                "parameters": {"type": "object"}
            })],
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        {
            let _force = RequireToolGuard::set();
            let _ = rt.chat_tools(&req, &CancelToken::new());
        }
        let _ = rt.chat_tools(&req, &CancelToken::new());
        let bodies = server.join().unwrap();
        assert_eq!(bodies[0]["tool_choice"], json!("required"));
        assert_eq!(bodies[1].get("tool_choice"), None);
    }

    #[test]
    fn a_local_tool_call_sends_the_argument_schema_and_not_a_json_reply() {
        let (base, server) = capture_server(1);
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: Vec::new(),
            conversation_id: "c".into(),
            tools: vec![json!({
                "type": "function",
                "name": "read_file",
                "description": "Read a file.",
                "parameters": {
                    "type": "object",
                    "properties": {"target_file": {"type": "string"}},
                    "required": ["target_file"],
                    "additionalProperties": false
                }
            })],
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let _ = rt.chat_tools(&req, &CancelToken::new());
        let bodies = server.join().unwrap();
        assert_eq!(
            bodies[0]["tools"][0]["function"]["parameters"]["required"],
            json!(["target_file"])
        );
        assert_eq!(bodies[0].get("response_format"), None);
        assert_eq!(bodies[0].get("tool_choice"), None);
    }

    #[test]
    fn a_drafting_server_is_never_sent_tools_or_a_json_reply() {
        use super::super::local_sidecar::DROPPING_DRAFT;
        let (base, server) = capture_server(1);
        let rt = HttpLocalRuntime::new(&base, "t").with_draft(true);
        assert_eq!(
            rt.ask_json("s", "u", &Lean::difficulty()),
            Err(DROPPING_DRAFT.into())
        );
        let tools = json!({"messages": [], "tools": [{"type": "function"}]});
        assert_eq!(rt.refuse_drafted(&tools), Err(DROPPING_DRAFT.to_string()));
        // Plain chat goes through, and is the only request the server saw.
        let hello = ChatMessage {
            role: "user".into(),
            content: "hello".into(),
        };
        let _ = rt.chat_once(&[hello], None, None, None);
        let bodies = server.join().unwrap();
        assert_eq!(bodies[0]["messages"][0]["content"], "hello");
        super::super::local_gov::reset_for_test();
    }

    #[test]
    fn a_body_under_a_grammar_is_structured_and_plain_chat_is_not() {
        for body in [
            json!({"tools": [{"type": "function"}]}),
            json!({"response_format": {"type": "json_schema"}}),
            json!({"response_format": {"type": "json_object"}}),
            json!({"json_schema": {"type": "object"}}),
            json!({"grammar": "root ::= \"a\""}),
        ] {
            assert!(structured(&body), "{body}");
        }
        for body in [
            json!({"messages": []}),
            json!({"tools": [], "grammar": null}),
            json!({"response_format": {"type": "text"}}),
        ] {
            assert!(!structured(&body), "{body}");
        }
    }

    #[test]
    fn background_calls_never_take_the_chats_slot_and_one_slot_pins_nothing() {
        let (base, server) = capture_server(5);
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rt = HttpLocalRuntime::new(&base, "t").with_slots(3, true, n.clone());
        for _ in 0..4 {
            assert_eq!(
                rt.ask_json("s", "u", &Lean::difficulty()).unwrap(),
                json!({"ok": true})
            );
        }
        let single = HttpLocalRuntime::new(&base, "t").with_slots(1, false, n);
        single.ask_json("s", "u", &Lean::difficulty()).unwrap();
        let bodies = server.join().unwrap();
        let slots: Vec<u64> = bodies[..4]
            .iter()
            .map(|b| b["id_slot"].as_u64().unwrap())
            .collect();
        assert!(slots.iter().all(|s| *s == 1 || *s == 2), "{slots:?}");
        assert!(slots.contains(&1) && slots.contains(&2), "{slots:?}");
        assert_eq!(bodies[4].get("id_slot"), None);
    }

    #[test]
    fn background_calls_think_not_answer_short_and_only_in_their_json_shape() {
        let (base, server) = capture_server(3);
        let rt = HttpLocalRuntime::new(&base, "t");
        rt.classify("hello", &["routine", "sensitive"]).unwrap();
        rt.summarize("long text", 40).unwrap();
        rt.difficulty("hard bug").unwrap();
        let bodies = server.join().unwrap();
        for b in &bodies {
            assert_eq!(b["chat_template_kwargs"]["enable_thinking"], json!(false));
            assert_eq!(b["stream"], json!(false));
            assert_eq!(b.get("reasoning_effort"), None);
            assert_eq!(b["response_format"]["type"], json!("json_schema"));
        }
        assert_eq!(bodies[0]["max_tokens"], json!(48));
        assert_eq!(
            bodies[0]["response_format"]["json_schema"]["schema"]["properties"]["label"]["enum"],
            json!(["routine", "sensitive"])
        );
        assert_eq!(bodies[1]["max_tokens"], json!(112));
        assert_eq!(
            bodies[1]["response_format"]["json_schema"]["schema"]["required"],
            json!(["summary"])
        );
        assert_eq!(bodies[2]["max_tokens"], json!(48));
        assert_eq!(
            bodies[2]["response_format"]["json_schema"]["schema"]["required"],
            json!(["d"])
        );
    }

    #[test]
    fn busy_slots_in_one_pool_split_its_context_and_separate_slots_keep_theirs() {
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rt = HttpLocalRuntime::new("http://127.0.0.1:9", "t").with_slots(4, true, n.clone());
        assert_eq!(rt.share_of(16_384), 16_384, "nothing running yet");
        n.store(3, std::sync::atomic::Ordering::SeqCst);
        // Interactive chat (slot 0) keeps the full unified context even with 3 background calls.
        assert_eq!(rt.share_of(16_384), 16_384);
        assert_eq!(rt.background_share_of(32_768), 10_922);
        n.store(9, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            rt.background_share_of(32_768),
            8_192,
            "at most one request per slot"
        );
        let own = HttpLocalRuntime::new("http://127.0.0.1:9", "t").with_slots(4, false, n.clone());
        assert_eq!(own.share_of(8_192), 8_192);
        let plain = HttpLocalRuntime::new("http://127.0.0.1:9", "t");
        assert_eq!(plain.share_of(8_192), 8_192);
    }

    #[test]
    fn n_ctx_reads_both_props_shapes_and_ignores_nonsense() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(
            n_ctx_from_props(&v(r#"{"default_generation_settings":{"n_ctx":4096}}"#)),
            Some(4_096)
        );
        assert_eq!(n_ctx_from_props(&v(r#"{"n_ctx":16384}"#)), Some(16_384));
        assert_eq!(n_ctx_from_props(&v(r#"{"n_ctx":0}"#)), None);
        assert_eq!(n_ctx_from_props(&v(r#"{"model":"x"}"#)), None);
    }

    #[test]
    fn the_turns_effort_goes_out_only_as_a_level_the_model_renders() {
        let user = [ChatMessage {
            role: "user".into(),
            content: "hi".into(),
        }];
        let rt = HttpLocalRuntime::new("http://127.0.0.1:9", "t").with_thinking(
            super::super::local_effort::Thinking {
                levels: vec!["low".into(), "high".into()],
                switch: None,
            },
        );
        let sent = |want| chat_body("local", &user, true, &rt.effort(want));
        assert_eq!(
            sent(Some("xhigh")),
            json!({
                "model": "local",
                "stream": true,
                "messages": [{"role": "user", "content": "hi"}],
                "reasoning_effort": "high"
            })
        );
        // The template's own default (between low and high), and no effort.
        assert_eq!(sent(Some("medium")).get("reasoning_effort"), None);
        assert_eq!(sent(None).get("reasoning_effort"), None);
        // A model whose template renders no level never gets one.
        let plain = HttpLocalRuntime::new("http://127.0.0.1:9", "t");
        assert_eq!(plain.effort(Some("high")).effort, None);
    }

    #[test]
    fn a_fallback_turn_at_no_effort_turns_a_template_switch_off() {
        let user = [ChatMessage {
            role: "user".into(),
            content: "hi".into(),
        }];
        let rt = HttpLocalRuntime::new("http://127.0.0.1:9", "t").with_thinking(
            super::super::local_effort::Thinking {
                levels: Vec::new(),
                switch: Some("enable_thinking"),
            },
        );
        assert_eq!(
            chat_body("local", &user, false, &rt.effort(Some("none"))),
            json!({
                "model": "local",
                "stream": false,
                "messages": [{"role": "user", "content": "hi"}],
                "chat_template_kwargs": {"enable_thinking": false}
            })
        );
        assert_eq!(
            chat_body("local", &user, false, &rt.effort(Some("high")))["chat_template_kwargs"],
            json!({"enable_thinking": true})
        );
    }

    #[test]
    fn effort_levels_are_read_from_props_with_the_api_key() {
        let fake = FakeServer::start(None);
        assert_eq!(
            super::super::local_effort::fetch_thinking(
                &fake.host,
                fake.port,
                &fake.token,
                super::super::local_effort::PROPS_TIMEOUT
            )
            .levels,
            ["low", "high"]
        );
        assert_eq!(
            super::super::local_effort::fetch_thinking(
                &fake.host,
                fake.port,
                "sk-abcdefghijklmnopqrstuv",
                super::super::local_effort::PROPS_TIMEOUT
            ),
            super::super::local_effort::Thinking::default()
        );
    }

    /// The hangout request carries a penalty and a cap taken from the model name.
    #[test]
    fn a_local_chat_sends_repetition_penalty_and_max_tokens_for_that_model() {
        fn sent(model: &str) -> Value {
            use std::io::{Read, Write};
            use std::time::Duration;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut sock, _) = listener.accept().unwrap();
                sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    match sock.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            raw.extend_from_slice(&buf[..n]);
                            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                let header = String::from_utf8_lossy(&raw[..pos]);
                                let len = header.lines().find_map(|line| {
                                    line.split_once(':')
                                        .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                                });
                                let body_at = pos + 4;
                                if len.is_some_and(|len| raw.len() >= body_at + len) {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                let answer = r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"ok"}}]}"#;
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = sock.write_all(http.as_bytes());
                String::from_utf8(raw).unwrap_or_default()
            });
            let rt = HttpLocalRuntime::new(format!("http://{addr}"), "t").with_model(model);
            let req = ResponsesRequest {
                model: "local".into(),
                effort: None,
                input: Vec::new(),
                conversation_id: "c".into(),
                tools: Vec::new(),
                hosted_search: false,
                call_timeout: None,
                text_format: None,
            };
            let out = rt.chat_tools(&req, &CancelToken::new()).unwrap();
            assert_eq!(out.text, "ok");
            let raw = server.join().unwrap();
            let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
            serde_json::from_str(body).unwrap()
        }

        let hermes = sent("Hermes-4-14B-Q4_K_M.gguf");
        assert_eq!(hermes["model"], "Hermes-4-14B-Q4_K_M.gguf");
        assert_eq!(hermes["repetition_penalty"].as_f64(), Some(1.15));
        assert_eq!(hermes["repeat_penalty"].as_f64(), Some(1.15));
        assert_eq!(hermes["max_tokens"], json!(1024));

        let plain = sent("local");
        assert_eq!(plain["repetition_penalty"].as_f64(), Some(1.1));
        assert_eq!(plain["repeat_penalty"].as_f64(), Some(1.1));
        assert_eq!(plain["max_tokens"], json!(2048));
    }

    #[test]
    fn http_runtime_debug_redacts_token() {
        let dbg = format!(
            "{:?}",
            HttpLocalRuntime::new("http://127.0.0.1:9", "super-secret-token")
        );
        assert!(dbg.contains("[redacted]"), "{dbg}");
        assert!(!dbg.contains("super-secret-token"), "{dbg}");
    }

    #[test]
    fn embeddings_endpoint_parses_vectors_in_index_order() {
        use std::io::{BufRead, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Read the whole request, body included. A server that closes
            // with bytes unread resets the connection on Windows before the
            // client reads the reply.
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut req = String::new();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                req.push_str(&line);
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0u8; len];
            reader.read_exact(&mut body).unwrap();
            assert!(req.starts_with("POST /v1/embeddings HTTP/1.1"), "{req}");
            assert!(
                req.to_ascii_lowercase()
                    .contains("authorization: bearer tok-embed"),
                "{req}"
            );
            let body = r#"{"data":[{"index":1,"embedding":[0.25,0.75]},{"index":0,"embedding":[0.5,0.5]}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let rt = HttpLocalRuntime::new(format!("http://{addr}"), "tok-embed").with_model("embed");
        let vecs = rt
            .embed(&["first".into(), "second".into()], Some("embed"))
            .unwrap();
        handle.join().unwrap();
        assert_eq!(vecs, vec![vec![0.5, 0.5], vec![0.25, 0.75]]);
    }

    #[test]
    fn local_embeddings_refuse_307_without_replaying_the_request() {
        use std::io::{BufRead, Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", source.local_addr().unwrap());
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let location = format!("http://{}/unexpected", target.local_addr().unwrap());

        // If a regression follows the redirect, reply with valid embeddings
        // so the test fails promptly instead of waiting for a long read timeout.
        let target_thread = std::thread::spawn(move || {
            let Some(mut tcp) = accept_fixture(&target) else {
                return false;
            };
            tcp.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            tcp.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
            read_request(&mut tcp);
            write_status(&mut tcp, 200, r#"{"data":[{"index":0,"embedding":[0.5]}]}"#);
            true
        });
        fn read_request(tcp: &mut std::net::TcpStream) {
            let mut reader = std::io::BufReader::new(tcp);
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            reader.read_exact(&mut vec![0; len]).unwrap();
        }
        let source_thread = std::thread::spawn(move || {
            let mut tcp = accept_fixture(&source).expect("embedding client did not connect");
            tcp.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
            tcp.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
            read_request(&mut tcp);
            let body = r#"{"data":[{"index":0,"embedding":[0.5]}]}"#;
            write!(
                tcp,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            )
            .unwrap();
        });
        let rt = HttpLocalRuntime::new(base, "test-token").with_model("embed");
        let result = rt.embed(&["test".into()], Some("embed"));
        source_thread.join().unwrap();
        assert!(
            !target_thread.join().unwrap(),
            "redirect target was contacted"
        );
        assert!(result.unwrap_err().contains("307"));
    }

    const CONTEXT_400: &str =
        r#"{"error":{"message":"the request exceeds the available context size"}}"#;

    fn write_status(stream: &mut std::net::TcpStream, status: u16, body: &str) {
        use std::io::Write;
        let reason = if status == 200 { "OK" } else { "Bad Request" };
        let resp = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(resp.as_bytes()).unwrap();
    }

    /// `n` connections. Each call gets the request line and body.
    fn http_hits(
        n: usize,
        on: impl Fn(&str, &str) -> (u16, String) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
        http_hits_with(n, false, on)
    }

    /// A server without `/props`; only the other requests count toward `n`.
    fn legacy_http_hits(
        n: usize,
        on: impl Fn(&str, &str) -> (u16, String) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
        http_hits_with(n, true, on)
    }

    fn http_hits_with(
        n: usize,
        legacy: bool,
        on: impl Fn(&str, &str) -> (u16, String) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
        use std::io::{BufRead, Read};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut hits = Vec::new();
            while hits.len() < n {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0u8; len];
                if len > 0 {
                    reader.read_exact(&mut body).unwrap();
                }
                let path = head.lines().next().unwrap_or("").to_string();
                let body = String::from_utf8_lossy(&body).into_owned();
                if legacy && path.starts_with("GET /props") {
                    write_status(&mut stream, 404, "{}");
                    continue;
                }
                let (status, reply) = on(&path, &body);
                write_status(&mut stream, status, &reply);
                hits.push((path, body));
            }
            hits
        });
        (base, handle)
    }

    #[test]
    fn side_runtime_asks_the_small_router_slot_for_json() {
        let (base, server) = http_hits_with(2, false, |_, body| {
            let content = if body.contains("summary") {
                json!({"summary": "short"}).to_string()
            } else {
                json!({"label": "other", "score": 0.5}).to_string()
            };
            let reply =
                json!({"choices": [{"message": {"role": "assistant", "content": content}}]});
            (200, reply.to_string())
        });
        let side = SideRuntime::new(base, "t".into(), "small", None);
        assert_eq!(
            side.summarize("long text", 20),
            Ok(json!({"summary": "short"}))
        );
        assert_eq!(
            side.classify("text", &["a", "b"]),
            Err("local side model named no known label".into())
        );
        let hits = server.join().unwrap();
        let sent: Value = serde_json::from_str(&hits[0].1).unwrap();
        assert_eq!(sent["model"], "small");
        assert_eq!(sent["response_format"]["type"], "json_schema");
        assert_eq!(sent.get("id_slot"), None);
    }

    fn tool_followup(outputs: Vec<(&str, String)>) -> ResponsesRequest {
        use crate::client::{ContentPart, InputItem};
        let mut input = vec![InputItem::Message {
            role: "user".into(),
            content: vec![ContentPart::InputText("read these files".into())],
        }];
        for (id, output) in outputs {
            input.push(InputItem::FunctionCall {
                call_id: id.into(),
                name: "read_file".into(),
                arguments: format!(r#"{{"path":"{id}.rs"}}"#),
            });
            input.push(InputItem::FunctionCallOutput {
                call_id: id.into(),
                output,
            });
        }
        ResponsesRequest {
            model: "local".into(),
            effort: None,
            input,
            conversation_id: "code".into(),
            tools: vec![json!({
                "type": "function",
                "name": "read_file",
                "description": "Read a file.",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
            })],
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        }
    }

    /// Turns after the first over-budget one must leave every earlier message
    /// as it was sent, or the server's cache ends at the first changed one.
    #[test]
    fn after_a_trim_the_next_tool_steps_only_add_to_the_prompt() {
        let step = |id: usize| {
            [
                json!({"role": "assistant", "content": "", "tool_calls": [{"id": format!("c{id}")}]}),
                json!({"role": "tool", "tool_call_id": format!("c{id}"),
                       "content": format!("{id}{}", "x".repeat(3_000))}),
            ]
        };
        let mut body = json!({"messages": [{"role": "user", "content": "read these"}]});
        let budget = 8_000;
        let mut kept_after_trim = Vec::new();
        for id in 0..24 {
            let messages = body["messages"].as_array_mut().unwrap();
            let sent = messages.clone();
            messages.extend(step(id));
            let trimmed = shrink_tool_results(&mut body, budget);
            assert!(body_tokens(&body) <= budget, "step {id}");
            let last = body["messages"].as_array().unwrap().last().unwrap();
            assert!(
                last["content"].as_str().unwrap().len() > 3_000,
                "the newest result stays whole"
            );
            let same = body["messages"].as_array().unwrap()[..sent.len()] == sent[..];
            assert_eq!(same, !trimmed, "step {id}");
            kept_after_trim.push(same);
        }
        let first = kept_after_trim
            .iter()
            .position(|k| !k)
            .expect("the budget was hit");
        // One trim makes room for the next steps.
        assert_eq!(kept_after_trim[first + 1..first + 3], [true, true]);
    }

    fn large_read() -> String {
        let mut text = "HEAD-".to_string();
        text.push_str(&"a".repeat(12_000));
        text.push_str("the-middle-of-a-large-file");
        text.push_str(&"b".repeat(12_000));
        text.push_str("-TAIL");
        text
    }

    #[test]
    fn a_tool_followup_sends_string_arguments_a_matching_id_and_string_content() {
        let (base, server) = http_hits(2, |path, _| {
            if path.contains("GET /props") {
                return (200, r#"{"n_ctx":8192}"#.into());
            }
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#.into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t");
        let out = rt
            .chat_tools(
                &tool_followup(vec![("c1", "fn main() {}".into())]),
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(out.text, "ok");
        let hits = server.join().unwrap();
        let body: Value = serde_json::from_str(&hits[1].1).unwrap();
        let messages = body["messages"].as_array().unwrap();
        let assistant = messages.iter().find(|m| m["role"] == "assistant").unwrap();
        assert_eq!(
            assistant["tool_calls"][0]["function"]["arguments"],
            json!(r#"{"path":"c1.rs"}"#)
        );
        assert!(assistant["tool_calls"][0]["function"]["arguments"].is_string());
        assert!(!assistant["content"].is_null());
        assert_eq!(assistant["content"], json!(""));
        let tool = messages.iter().find(|m| m["role"] == "tool").unwrap();
        assert_eq!(tool["tool_call_id"], json!("c1"));
        assert_eq!(tool["content"], json!("fn main() {}"));
        assert!(messages.iter().all(|m| !m["content"].is_null()));
    }

    #[test]
    fn context_overflow_without_trimmable_room_returns_plain_english_and_non_overflow_keeps_server_body(
    ) {
        let (base, server) = http_hits(1, |_, _| {
            (
                400,
                "request (6030 tokens) exceeds the available context size (4096 tokens), try increasing it".into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t").with_display_name("Qwen3.8-Flash-Next");
        let err = rt
            .chat_tools(
                &ResponsesRequest {
                    model: "local".into(),
                    effort: None,
                    input: Vec::new(),
                    conversation_id: "c".into(),
                    tools: Vec::new(),
                    hosted_search: false,
                    call_timeout: None,
                    text_format: None,
                },
                &CancelToken::new(),
            )
            .unwrap_err();
        assert_eq!(
            err,
            "This prompt is too large for Qwen3.8-Flash-Next's current context window. Raise Context size in Settings → Local AI, or pick a smaller model."
        );
        assert!(!err.contains("request ("), "{err}");
        assert!(!err.contains("local model HTTP 400"), "{err}");
        server.join().unwrap();

        let (base, server) = http_hits(1, |_, _| (400, "stream broke".into()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let err = rt
            .chat_stream(
                &[ChatMessage {
                    role: "user".into(),
                    content: "hi".into(),
                }],
                &mut |_| {},
            )
            .unwrap_err();
        assert_eq!(err, "local model HTTP 400: stream broke");
        server.join().unwrap();

        let (base, server) = http_hits(1, |_, _| (500, "embed broke".into()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let err = rt.embed(&["hi".into()], Some("embed")).unwrap_err();
        assert_eq!(err, "local model HTTP 500: embed broke");
        server.join().unwrap();
    }

    #[test]
    fn a_long_error_body_is_capped() {
        let marker = "UNIQUE_TAIL_MARKER";
        let body = format!("{}{marker}", "x".repeat(nyx_core::http::STATUS_BODY_CAP));
        let (base, server) = http_hits(1, move |_, _| (400, body.clone()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let err = rt
            .chat_stream(
                &[ChatMessage {
                    role: "user".into(),
                    content: "hi".into(),
                }],
                &mut |_| {},
            )
            .unwrap_err();
        assert!(err.starts_with("local model HTTP 400: "), "{err}");
        assert!(!err.contains(marker), "{err}");
        assert!(err.len() <= "local model HTTP 400: ".len() + nyx_core::http::STATUS_BODY_CAP);
        server.join().unwrap();
    }

    #[test]
    fn a_game_cut_still_names_the_game() {
        super::super::local_sidecar::set_cut_for_test(true);
        let (base, server) = http_hits(1, |_, _| (400, "status code 400".into()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let err = rt.chat_stream(
            &[ChatMessage {
                role: "user".into(),
                content: "hi".into(),
            }],
            &mut |_| {},
        );
        super::super::local_sidecar::set_cut_for_test(false);
        assert_eq!(
            err.unwrap_err(),
            "the on-device model stopped because a game started"
        );
        server.join().unwrap();
    }

    #[test]
    fn three_large_reads_fit_and_the_next_completion_continues() {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (base, server) = http_hits(3, move |path, body| {
            if path.contains("GET /props") {
                return (200, r#"{"n_ctx":4096}"#.into());
            }
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 || body.contains("the-middle-of-a-large-file") {
                return (400, CONTEXT_400.into());
            }
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"next"}}]}"#.into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(vec![
            ("cargo", large_read()),
            ("mcp", large_read()),
            ("idem", large_read()),
        ]);
        let out = rt.chat_tools(&req, &CancelToken::new()).unwrap();
        assert_eq!(out.text, "next");
        let hits = server.join().unwrap();
        let posts: Vec<_> = hits
            .iter()
            .filter(|(path, _)| path.contains("POST /v1/chat/completions"))
            .collect();
        assert_eq!(
            posts.len(),
            2,
            "{:?}",
            hits.iter().map(|(p, _)| p).collect::<Vec<_>>()
        );
        assert!(
            !posts[0].1.contains("the-middle-of-a-large-file"),
            "first request still carried the unread middle"
        );
        assert!(!posts[1].1.contains("the-middle-of-a-large-file"));
    }

    #[test]
    fn a_context_rejection_that_still_does_not_fit_returns_plain_english_guidance() {
        let (base, server) = http_hits(3, |path, _| {
            if path.contains("GET /props") {
                return (200, r#"{"n_ctx":4096}"#.into());
            }
            (
                400,
                "request (6030 tokens) exceeds the available context size (4096 tokens), try increasing it".into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t").with_display_name("Qwen3.8-Flash-Next");
        let req = tool_followup(vec![
            ("cargo", large_read()),
            ("mcp", large_read()),
            ("idem", large_read()),
        ]);
        let err = rt.chat_tools(&req, &CancelToken::new()).unwrap_err();
        assert_eq!(
            err,
            "This prompt is too large for Qwen3.8-Flash-Next's current context window. Raise Context size in Settings → Local AI, or pick a smaller model."
        );
        assert!(!err.contains("request ("), "{err}");
        assert!(!err.contains("local model HTTP 400"), "{err}");
        let hits = server.join().unwrap();
        let posts = hits
            .iter()
            .filter(|(path, _)| path.contains("POST /v1/chat/completions"))
            .count();
        assert_eq!(posts, 2);
    }

    #[test]
    fn router_child_props_window_differs_from_parent_and_6k_prompt_succeeds_at_16k() {
        let (base, server) = http_hits(3, |path, body| {
            if path.starts_with("GET /props?model=chat") {
                return (
                    200,
                    r#"{"default_generation_settings":{"n_ctx":4096}}"#.into(),
                );
            }
            if path.starts_with("GET /props") {
                return (
                    200,
                    r#"{"default_generation_settings":{"n_ctx":16384}}"#.into(),
                );
            }
            let est_tokens = body.len() / 4;
            if est_tokens > 16_384 {
                return (
                    400,
                    format!(
                        "request ({est_tokens} tokens) exceeds the available context size (16384 tokens)"
                    ),
                );
            }
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"ok"}}]}"#.into(),
            )
        });
        let routed = HttpLocalRuntime::new(&base, "t")
            .with_model("chat")
            .with_routed(true);
        assert_eq!(routed.context_tokens(), Some(4_096));

        let big = HttpLocalRuntime::new(&base, "t");
        assert_eq!(big.context_tokens(), Some(16_384));
        // ~6K tokens (~24K bytes) succeeds when the server runs a 16K window.
        let req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: vec![crate::client::InputItem::Message {
                role: "user".into(),
                content: vec![crate::client::ContentPart::InputText("x".repeat(24_000))],
            }],
            conversation_id: "c-6k".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let out = big.chat_tools(&req, &CancelToken::new()).unwrap();
        assert_eq!(out.text, "ok");
        server.join().unwrap();
    }

    #[test]
    fn parse_json_object_handles_reversed_braces() {
        assert!(parse_json_object("} {").is_none());
        assert!(parse_json_object("}} trailing {").is_none());
        assert_eq!(
            parse_json_object("prefix {\"ok\": true} suffix"),
            Some(json!({"ok": true}))
        );
    }

    #[test]
    fn loopback_base_accepts_ipv6_and_rejects_userinfo_bypass() {
        assert!(loopback_base("http://127.0.0.1:8080"));
        assert!(loopback_base("http://localhost:8080"));
        assert!(loopback_base("http://[::1]:8080"));
        assert!(loopback_base("HTTP://LOCALHOST:8080"));
        assert!(!loopback_base("http://localhost:80@evil.com"));
        assert!(!loopback_base("http://127.0.0.1@evil.com:8080"));
        assert!(!loopback_base("ftp://127.0.0.1:8080"));
        assert!(!loopback_base("http://192.168.1.10:8080"));
    }

    #[test]
    fn assemble_sse_ignores_huge_tool_index_and_surfaces_game_cut_on_empty_eof() {
        let huge = sse(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":18446744073709551615,"id":"x","function":{"name":"bad","arguments":"{}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"content":"ok"}}]}"#,
        ]);
        let reply = assemble_sse(huge, &|| false).unwrap();
        assert_eq!(reply["choices"][0]["message"]["content"], "ok");
        assert!(reply["choices"][0]["message"].get("tool_calls").is_none());

        super::super::local_sidecar::set_cut_for_test(true);
        let empty = sse(&["[DONE]"]);
        let err = assemble_sse(empty, &|| false).unwrap_err();
        super::super::local_sidecar::set_cut_for_test(false);
        assert_eq!(err, "the on-device model stopped because a game started");
    }

    #[test]
    fn read_sse_surfaces_error_chunk_from_local_server() {
        let (base, server) = {
            use std::io::{BufRead, Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let handle = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0u8; len];
                if len > 0 {
                    reader.read_exact(&mut body).unwrap();
                }
                let sse_body = "data: {\"error\":{\"message\":\"context full\"}}\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                    sse_body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            });
            (base, handle)
        };
        let rt = HttpLocalRuntime::new(&base, "t");
        let err = rt
            .chat_stream(
                &[ChatMessage {
                    role: "user".into(),
                    content: "hi".into(),
                }],
                &mut |_| {},
            )
            .unwrap_err();
        server.join().unwrap();
        assert!(
            err.contains("local model error:") && err.contains("context full"),
            "{err}"
        );
    }

    #[test]
    fn chat_tools_retries_once_on_llama_server_tool_parse_error_and_succeeds() {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (base, server) = legacy_http_hits(2, move |_, _| {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                return (
                    500,
                    r#"{"error":{"code":500,"message":"Failed to parse input at pos 142: unexpected token in harmony"}}"#
                        .into(),
                );
            }
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"src/lib.rs\"}"}}]}}]}"#
                    .into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(Vec::new());
        let out = rt.chat_tools(&req, &CancelToken::new()).unwrap();
        assert_eq!(out.calls.len(), 1);
        assert_eq!(out.calls[0].name, "read_file");
        assert_eq!(out.calls[0].arguments, r#"{"path":"src/lib.rs"}"#);
        let hits = server.join().unwrap();
        let posts: Vec<_> = hits
            .iter()
            .filter(|(path, _)| path.contains("POST /v1/chat/completions"))
            .collect();
        assert_eq!(posts.len(), 2);
        assert!(posts[1]
            .1
            .contains(super::super::local_harmony::PARSE_RETRY_PROMPT));
    }

    #[test]
    fn chat_tools_errors_when_the_retry_is_still_unreadable_tool_markup() {
        let markup =
            "<|channel|>commentary to=functions.read_file <|constrain|>json<|message|>{\"path\":";
        let reply =
            json!({"choices": [{"message": {"role": "assistant", "content": markup}}]}).to_string();
        let (base, server) = legacy_http_hits(2, move |_, _| (200, reply.clone()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(Vec::new());
        let err = rt.chat_tools(&req, &CancelToken::new()).unwrap_err();
        assert_eq!(
            err,
            "the on-device model produced an unreadable tool call: the arguments of read_file are not valid JSON (EOF while parsing a value at line 1 column 8)"
        );
        let hits = server.join().unwrap();
        let posts: Vec<_> = hits
            .iter()
            .filter(|(path, _)| path.contains("POST /v1/chat/completions"))
            .collect();
        assert_eq!(posts.len(), 2);
    }

    #[test]
    fn chat_tools_retries_once_on_parse_error_and_surfaces_second_failure() {
        let (base, server) = legacy_http_hits(2, |_, _| {
            (
                500,
                r#"{"error":{"code":500,"message":"Failed to parse input at pos 88: harmony"}}"#
                    .into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(Vec::new());
        let err = rt.chat_tools(&req, &CancelToken::new()).unwrap_err();
        assert!(err.contains("Failed to parse input at pos 88"), "{err}");
        let hits = server.join().unwrap();
        let posts = hits
            .iter()
            .filter(|(path, _)| path.contains("POST /v1/chat/completions"))
            .count();
        assert_eq!(posts, 2);
    }

    #[test]
    fn chat_tools_does_not_retry_non_parse_server_error() {
        let (base, server) = legacy_http_hits(1, |_, _| (500, "internal server error".into()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(Vec::new());
        let err = rt.chat_tools(&req, &CancelToken::new()).unwrap_err();
        assert_eq!(err, "local model HTTP 500: internal server error");
        let hits = server.join().unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn chat_tools_recovers_raw_harmony_tool_call_without_extra_round_trip() {
        let raw = r#"{"choices":[{"message":{"role":"assistant","content":"<|channel|>analysis<|message|>inspecting<|end|><|start|>assistant<|channel|>commentary to=functions.read_file <|constrain|>json<|message|>{\"path\":\"src/lib.rs\"}<|call|>"}}]}"#;
        let (base, server) = legacy_http_hits(1, move |_, _| (200, raw.into()));
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(Vec::new());
        let out = rt.chat_tools(&req, &CancelToken::new()).unwrap();
        assert_eq!(out.calls.len(), 1);
        assert!(out.calls[0].call_id.starts_with("local_call_"));
        assert_eq!(out.calls[0].name, "read_file");
        assert_eq!(out.calls[0].arguments, r#"{"path":"src/lib.rs"}"#);
        assert_eq!(out.text, "");
        assert_eq!(out.reasoning, "inspecting");
        let hits = server.join().unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn chat_tools_retries_once_on_malformed_harmony_content() {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (base, server) = legacy_http_hits(2, move |_, _| {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                return (
                    200,
                    r#"{"choices":[{"message":{"role":"assistant","content":"<|channel|>commentary to=functions.read_file <|constrain|>json<|message|>{\"path\":"}}]}"#
                        .into(),
                );
            }
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"call_2","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"Cargo.toml\"}"}}]}}]}"#
                    .into(),
            )
        });
        let rt = HttpLocalRuntime::new(&base, "t");
        let req = tool_followup(Vec::new());
        let out = rt.chat_tools(&req, &CancelToken::new()).unwrap();
        assert_eq!(out.calls.len(), 1);
        assert_eq!(out.calls[0].name, "read_file");
        assert_eq!(out.calls[0].arguments, r#"{"path":"Cargo.toml"}"#);
        let hits = server.join().unwrap();
        assert_eq!(hits.len(), 2);
    }

    /// A failed client setup must not leave a fixture blocking forever in accept.
    fn accept_fixture(listener: &std::net::TcpListener) -> Option<std::net::TcpStream> {
        use std::io::ErrorKind;
        use std::time::{Duration, Instant};

        listener.set_nonblocking(true).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match listener.accept() {
                Ok((tcp, _)) => {
                    tcp.set_nonblocking(false).unwrap();
                    return Some(tcp);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if Instant::now() >= until {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("fixture accept: {e}"),
            }
        }
    }

    #[test]
    fn fleet_gpu_runtime_refuses_redirect_without_dialing_the_target() {
        use std::io::{BufRead, Read, Write};
        use std::sync::Arc;
        use std::time::Duration;

        let _guard = super::super::fleet_compute::client_registry_test_lock();
        let made = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
        let fingerprint = nyx_core::http::cert_sha256_fingerprint(made.cert.der());
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = Arc::new(
            rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![made.cert.der().clone()], key.into())
                .unwrap(),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("https://{}", listener.local_addr().unwrap());
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let location = format!("https://{}/unexpected", target.local_addr().unwrap());
        let serve = std::thread::spawn(move || {
            let tcp = accept_fixture(&listener).expect("Fleet runtime did not connect");
            tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            tcp.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
            let conn = rustls::ServerConnection::new(config).unwrap();
            let mut stream = std::io::BufReader::new(rustls::StreamOwned::new(conn, tcp));
            let mut len = 0;
            loop {
                let mut line = String::new();
                assert_ne!(stream.read_line(&mut line).unwrap(), 0);
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            stream.read_exact(&mut vec![0; len]).unwrap();
            let body = r#"{"choices":[{"message":{"content":"not a success"}}]}"#;
            write!(
                stream.get_mut(),
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            )
            .unwrap();
            stream.get_mut().flush().unwrap();
        });

        let rt = FleetGpuRuntime::new(super::super::fleet_compute::FleetGpuPeer {
            hub_id: "redirect-test".into(),
            hub_name: "test".into(),
            base_url,
            token: "test-token".into(),
            cert_fingerprint: Some(fingerprint),
            cf_access: None,
            status: nyx_core::fleet::ComputeStatus {
                tier: "T3".into(),
                models: vec!["test-model".into()],
                available_slots: 1,
                busy: false,
                paused_for_game: false,
            },
            seen_at_ms: 0,
        })
        .with_timeouts(Duration::from_secs(1), Duration::from_secs(1));
        let err = rt
            .post_compute(&json!({"messages":[]}), None)
            .err()
            .unwrap();
        serve.join().unwrap();
        assert!(err.contains("307"), "{err}");
        assert!(matches!(
            target.accept(),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
        ));
    }

    #[test]
    fn fleet_gpu_runtime_rejects_unpinned_lan_and_plaintext_and_marks_cooldown() {
        let _guard = super::super::fleet_compute::client_registry_test_lock();
        super::super::fleet_compute::clear_fleet_gpu_peers();

        let status = nyx_core::fleet::ComputeStatus {
            tier: "T3".into(),
            models: vec!["gemma-4-26b".into()],
            available_slots: 1,
            busy: false,
            paused_for_game: false,
        };
        let peer_http = super::super::fleet_compute::FleetGpuPeer {
            hub_id: "hub-plain".into(),
            hub_name: "Desk".into(),
            base_url: "http://192.168.1.50:18766".into(),
            token: "tok".into(),
            cert_fingerprint: Some("ab".repeat(32)),
            cf_access: None,
            status: status.clone(),
            seen_at_ms: u64::MAX / 2,
        };
        let err_http = FleetGpuRuntime::new(peer_http)
            .chat_tools(&tool_followup(Vec::new()), &CancelToken::new())
            .expect_err("plaintext http must fail");
        assert!(err_http.contains("https://"), "{err_http}");

        let peer_unpinned = super::super::fleet_compute::FleetGpuPeer {
            hub_id: "hub-unpinned".into(),
            hub_name: "Desk".into(),
            base_url: "https://192.168.1.50:18766".into(),
            token: "tok".into(),
            cert_fingerprint: None,
            cf_access: None,
            status,
            seen_at_ms: u64::MAX / 2,
        };
        let err_pin = FleetGpuRuntime::new(peer_unpinned)
            .chat_tools(&tool_followup(Vec::new()), &CancelToken::new())
            .expect_err("unpinned LAN must fail closed");
        assert!(err_pin.contains("fingerprint"), "{err_pin}");
    }

    #[test]
    fn context_overflow_without_tool_results_trims_history_and_recovers() {
        use crate::client::{ContentPart, InputItem};
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (base, server) = http_hits(2, move |_, _| {
            let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                return (
                    400,
                    "request (6030 tokens) exceeds the available context size (4096 tokens), try increasing it"
                        .into(),
                );
            }
            (
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":"recovered"}}]}"#.into(),
            )
        });
        let req = ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: vec![
                InputItem::Message {
                    role: "system".into(),
                    content: vec![ContentPart::InputText("You are Nyx.".into())],
                },
                InputItem::Message {
                    role: "user".into(),
                    content: vec![ContentPart::InputText("old question ".repeat(800))],
                },
                InputItem::Message {
                    role: "assistant".into(),
                    content: vec![ContentPart::InputText("old reply ".repeat(800))],
                },
                InputItem::Message {
                    role: "user".into(),
                    content: vec![ContentPart::InputText("latest question".into())],
                },
            ],
            conversation_id: "c".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        };
        let rt = HttpLocalRuntime::new(&base, "t");
        let out = rt.chat_tools(&req, &CancelToken::new()).unwrap();
        assert_eq!(out.text, "recovered");
        let hits = server.join().unwrap();
        assert_eq!(hits.len(), 2);
        let retry_body: Value = serde_json::from_str(&hits[1].1).unwrap();
        let msgs = retry_body["messages"].as_array().unwrap();
        assert!(
            msgs.len() < 4,
            "expected oldest history to trim before retry, got {} msgs",
            msgs.len()
        );
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs.last().unwrap()["content"], "latest question");
    }

    #[test]
    fn trim_body_for_ctx_drops_tool_pairs_atomically_without_orphaning() {
        let big_user = "old ask ".repeat(2_000);
        let big_tool = "result ".repeat(2_000);
        let mut body = json!({
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "user", "content": big_user},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c1"}]},
                {"role": "tool", "tool_call_id": "c1", "content": big_tool},
                {"role": "user", "content": "ask 2"}
            ]
        });
        assert!(trim_body_for_ctx(&mut body, 4_096));
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2, "expected [system, ask 2], got {msgs:?}");
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["content"], "ask 2");

        // Single-user multi-step tool loop keeps user1 intact and drops [assistant1, tool1] together.
        let mut chain = json!({
            "messages": [
                {"role": "system", "content": "sys"},
                {"role": "user", "content": "only ask"},
                {"role": "assistant", "content": "working ".repeat(2_000), "tool_calls": [{"id": "c1"}]},
                {"role": "tool", "tool_call_id": "c1", "content": "ok"},
                {"role": "assistant", "content": "", "tool_calls": [{"id": "c2"}]},
                {"role": "tool", "tool_call_id": "c2", "content": "small"}
            ]
        });
        assert!(trim_body_for_ctx(&mut chain, 4_096));
        let msgs = chain["messages"].as_array().unwrap();
        assert_eq!(
            msgs.len(),
            4,
            "expected [system, user, c2, tool2], got {msgs:?}"
        );
        assert_eq!(msgs[1]["content"], "only ask");
        assert_eq!(msgs[2]["tool_calls"][0]["id"], "c2");
        assert_eq!(msgs[3]["tool_call_id"], "c2");
    }

    #[test]
    fn trimming_keeps_the_latest_user_request_before_generated_context() {
        let caps = lp::Caps::from_props(
            &json!({"chat_template": "<|im_start|>", "chat_template_caps": {"supports_tools": true}}),
            "qwen3",
        );
        let ask = "latest request ".repeat(800);
        let mut body = json!({"messages": [
            {"role": "system", "content": "Be brief.\n\n<turn-context>\nCurrent time: 10:00\n</turn-context>"},
            {"role": "user", "content": ask},
        ]});
        let prepared = lp::prepare(
            &mut body,
            &caps,
            lp::RequestInfo {
                server: "trim-test".into(),
                conversation: "trim-test",
                model: "qwen3",
                effort: None,
                format: None,
            },
        )
        .unwrap();
        let _guard = LocalPromptGuard::set(LocalPromptState {
            prepared,
            caps,
            exceeded: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            retried_thinking: false,
        });
        assert!(!trim_body_for_ctx(&mut body, 4096));
        assert_eq!(body["messages"][1]["content"], ask);

        body["messages"].as_array_mut().unwrap().insert(
            1,
            json!({"role": "user", "content": "old request ".repeat(2000)}),
        );
        body["messages"][2]["content"] = json!("latest request");
        assert!(trim_body_for_ctx(&mut body, 4096));
        assert_eq!(
            body["messages"],
            json!([
                {"role": "system", "content": "Be brief."},
                {"role": "user", "content": "latest request"},
                {"role": "user", "content": "<turn-context>\nCurrent time: 10:00\n</turn-context>"}
            ])
        );
    }

    fn watchdog_req(text: &str) -> ResponsesRequest {
        ResponsesRequest {
            model: "local".into(),
            effort: None,
            input: vec![InputItem::Message {
                role: "user".into(),
                content: vec![crate::client::ContentPart::InputText(text.into())],
            }],
            conversation_id: "watchdog-test".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: None,
            text_format: None,
        }
    }

    fn sse_response_headers() -> &'static str {
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    }

    fn read_until_chat_request(
        listener: &std::net::TcpListener,
    ) -> std::io::Result<std::net::TcpStream> {
        loop {
            let (mut stream, _) = listener.accept()?;
            let request = crate::route::local_sidecar::fake_server::read_http_request(&mut stream)
                .unwrap_or_default();
            if request.contains("chat/completions") {
                return Ok(stream);
            }
            write_status(&mut stream, 404, "{}");
        }
    }

    /// AC-1: keep-alives and empty deltas after an initial reasoning token do
    /// not count as progress; both tool-call and plain chat streams trip and
    /// close the socket promptly.
    #[test]
    fn watchdog_trips_on_keepalive_and_empty_delta_trickle_in_tool_stream() {
        use std::io::Write;
        use std::time::{Duration, Instant};

        let _wd = WatchdogTestGuard::fixed(Duration::from_millis(200), Duration::from_millis(250));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener).unwrap();
            let _ = stream.write_all(sse_response_headers().as_bytes());
            let _ = stream.write_all(
                b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\n",
            );
            let _ = stream.flush();
            let start = Instant::now();
            let mut disconnected = false;
            let mut i = 0usize;
            while start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(40));
                let frame = if i.is_multiple_of(2) {
                    ": keep-alive\n\n"
                } else {
                    "data: {\"choices\":[{\"delta\":{}}]}\n\n"
                };
                i += 1;
                if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                    disconnected = true;
                    break;
                }
            }
            (disconnected, start.elapsed())
        });

        let rt = HttpLocalRuntime::new(&base, "t");
        let started = Instant::now();
        let err = rt
            .chat_tools_stream(&watchdog_req("hi"), &CancelToken::new(), &mut |_| {})
            .unwrap_err();
        let elapsed = started.elapsed();
        let (disconnected, server_elapsed) = server.join().unwrap();

        assert_eq!(err, LOCAL_NO_PROGRESS_ERR);
        assert!(elapsed < Duration::from_millis(1500), "elapsed={elapsed:?}");
        assert!(
            disconnected,
            "server should observe disconnect before its 3s cap (ran {server_elapsed:?})"
        );
    }

    #[test]
    fn watchdog_trips_on_keepalive_trickle_in_chat_stream() {
        use std::io::Write;
        use std::time::{Duration, Instant};

        let _wd = WatchdogTestGuard::fixed(Duration::from_millis(200), Duration::from_millis(250));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener).unwrap();
            let _ = stream.write_all(sse_response_headers().as_bytes());
            let _ =
                stream.write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"start\"}}]}\n\n");
            let _ = stream.flush();
            let start = Instant::now();
            let mut disconnected = false;
            while start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(40));
                if stream.write_all(b": keep-alive\n\n").is_err() || stream.flush().is_err() {
                    disconnected = true;
                    break;
                }
            }
            (disconnected, start.elapsed())
        });

        let rt = HttpLocalRuntime::new(&base, "t");
        let msgs = [ChatMessage {
            role: "user".into(),
            content: "hi".into(),
        }];
        let started = Instant::now();
        let err = rt.chat_stream_at(&msgs, None, &mut |_| {}).unwrap_err();
        let elapsed = started.elapsed();
        let (disconnected, server_elapsed) = server.join().unwrap();

        assert_eq!(err, LOCAL_NO_PROGRESS_ERR);
        assert!(elapsed < Duration::from_millis(1500), "elapsed={elapsed:?}");
        assert!(
            disconnected,
            "server should observe disconnect before its 3s cap (ran {server_elapsed:?})"
        );
    }

    /// AC-2: a completely silent server (before or after response headers)
    /// trips the first-progress deadline, scaled by measured prefill speed.
    #[test]
    fn watchdog_first_progress_deadline_trips_on_silent_stream_and_scales_with_speed() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};

        fn run_silent(speed: WatchdogSpeed, send_headers: bool) -> (String, Duration, bool) {
            let _wd = WatchdogTestGuard::scaled(0.001, Some(speed));
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let mut stream = read_until_chat_request(&listener).unwrap();
                if send_headers {
                    let _ = stream.write_all(sse_response_headers().as_bytes());
                    let _ = stream.flush();
                }
                let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                let start = Instant::now();
                let mut buf = [0u8; 256];
                while start.elapsed() < Duration::from_secs(3) {
                    match stream.read(&mut buf) {
                        Ok(0) => return true,
                        Ok(_) => {}
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => return true,
                    }
                }
                false
            });
            let rt = HttpLocalRuntime::new(&base, "t");
            let prompt = "word ".repeat(1000);
            let started = Instant::now();
            let err = rt
                .chat_tools_stream(&watchdog_req(&prompt), &CancelToken::new(), &mut |_| {})
                .unwrap_err();
            let elapsed = started.elapsed();
            let disconnected = server.join().unwrap();
            (err, elapsed, disconnected)
        }

        let fast = WatchdogSpeed {
            prefill_tps: Some(2000.0),
            decode_tps: Some(50.0),
            ttft_ms: None,
            recent_gap: None,
        };
        let slow = WatchdogSpeed {
            prefill_tps: Some(5.0),
            decode_tps: Some(2.0),
            ttft_ms: None,
            recent_gap: None,
        };

        let (err_fast, elapsed_fast, disc_fast) = run_silent(fast, false);
        assert_eq!(err_fast, LOCAL_NO_PROGRESS_ERR);
        assert!(disc_fast, "pre-headers silent server saw disconnect");

        let (err_slow, elapsed_slow, disc_slow) = run_silent(slow, true);
        assert_eq!(err_slow, LOCAL_NO_PROGRESS_ERR);
        assert!(disc_slow, "post-headers silent server saw disconnect");
        assert!(
            elapsed_slow > elapsed_fast + Duration::from_millis(120),
            "expected slow ({elapsed_slow:?}) > fast ({elapsed_fast:?}) + 120ms"
        );
    }

    /// AC-3: a slow stream whose tokens keep arriving inside the window is
    /// never cut even when total duration exceeds multiple windows.
    #[test]
    fn watchdog_never_cuts_slow_progressing_stream() {
        use std::io::Write;
        use std::time::Duration;

        let _wd = WatchdogTestGuard::fixed(Duration::from_millis(250), Duration::from_millis(250));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener).unwrap();
            stream.write_all(sse_response_headers().as_bytes()).unwrap();
            stream.flush().unwrap();
            for i in 0..7 {
                std::thread::sleep(Duration::from_millis(80));
                let chunk = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"r{i} \"}}}}]}}\n\n"
                );
                stream.write_all(chunk.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
            stream
                .write_all(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"complete\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
                .unwrap();
            stream.flush().unwrap();
        });

        let rt = HttpLocalRuntime::new(&base, "t");
        let out = rt
            .chat_tools_stream(&watchdog_req("slow ok"), &CancelToken::new(), &mut |_| {})
            .expect("slow progressing stream must complete");
        server.join().unwrap();
        assert_eq!(out.text, "complete");
        assert!(out.reasoning.contains("r6"));

        let listener2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base2 = format!("http://{}", listener2.local_addr().unwrap());
        let server2 = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener2).unwrap();
            stream.write_all(sse_response_headers().as_bytes()).unwrap();
            stream.flush().unwrap();
            for i in 0..7 {
                std::thread::sleep(Duration::from_millis(80));
                let chunk =
                    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"c{i}\"}}}}]}}\n\n");
                stream.write_all(chunk.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
            stream.write_all(b"data: [DONE]\n\n").unwrap();
            stream.flush().unwrap();
        });

        let rt2 = HttpLocalRuntime::new(&base2, "t");
        let msgs = [ChatMessage {
            role: "user".into(),
            content: "slow chat".into(),
        }];
        let text = rt2
            .chat_stream_at(&msgs, None, &mut |_| {})
            .expect("slow chat stream must complete");
        server2.join().unwrap();
        assert_eq!(text, "c0c1c2c3c4c5c6");
    }

    /// AC-4: advancing `prompt_progress` keeps a prefilling call alive past the
    /// deadline/window, while a stuck `prompt_progress` count trips the watchdog.
    #[test]
    fn watchdog_allows_advancing_prompt_progress_and_trips_when_stalled() {
        use std::io::Write;
        use std::time::{Duration, Instant};

        let _wd = WatchdogTestGuard::fixed(Duration::from_millis(220), Duration::from_millis(220));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener).unwrap();
            stream.write_all(sse_response_headers().as_bytes()).unwrap();
            stream.flush().unwrap();
            for step in 1..=6 {
                std::thread::sleep(Duration::from_millis(70));
                let chunk = format!(
                    "data: {{\"choices\":[{{\"delta\":{{}}}}],\"prompt_progress\":{{\"processed\":{},\"cache\":0,\"time_ms\":{}}}}}\n\n",
                    step * 512,
                    step * 70
                );
                stream.write_all(chunk.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
            stream
                .write_all(
                    b"data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
                .unwrap();
            stream.flush().unwrap();
        });

        let rt = HttpLocalRuntime::new(&base, "t");
        let out = rt
            .chat_tools_stream(&watchdog_req("prefill"), &CancelToken::new(), &mut |_| {})
            .expect("advancing prompt_progress must not trip watchdog");
        server.join().unwrap();
        assert_eq!(out.text, "done");

        let listener2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base2 = format!("http://{}", listener2.local_addr().unwrap());
        let server2 = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener2).unwrap();
            let _ = stream.write_all(sse_response_headers().as_bytes());
            let _ = stream.flush();
            let start = Instant::now();
            let mut disconnected = false;
            while start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(50));
                let chunk = "data: {\"choices\":[{\"delta\":{}}],\"prompt_progress\":{\"processed\":512,\"cache\":0,\"time_ms\":100}}\n\n";
                if stream.write_all(chunk.as_bytes()).is_err() || stream.flush().is_err() {
                    disconnected = true;
                    break;
                }
            }
            disconnected
        });

        let rt2 = HttpLocalRuntime::new(&base2, "t");
        let started = Instant::now();
        let err = rt2
            .chat_tools_stream(&watchdog_req("stuck"), &CancelToken::new(), &mut |_| {})
            .unwrap_err();
        let disconnected = server2.join().unwrap();
        assert_eq!(err, LOCAL_NO_PROGRESS_ERR);
        assert!(started.elapsed() < Duration::from_millis(1500));
        assert!(disconnected, "stalled prompt_progress should disconnect");
    }

    /// AC-5: pure speed-scaling window and deadline unit tests.
    #[test]
    fn watchdog_window_scales_with_measured_speeds_and_respects_bounds() {
        use std::time::Duration;

        let speed = |decode_tps, prefill_tps, ttft_ms, recent_gap| WatchdogSpeed {
            decode_tps,
            prefill_tps,
            ttft_ms,
            recent_gap,
        };

        let unknown = no_progress_window(WatchdogSpeed::default());
        assert!(unknown >= NO_PROGRESS_FLOOR);
        assert!(unknown <= NO_PROGRESS_CEILING);

        let fast = no_progress_window(speed(Some(50.0), None, None, None));
        let medium = no_progress_window(speed(Some(10.0), None, None, None));
        let slow = no_progress_window(speed(Some(2.0), None, None, None));
        let tiny = no_progress_window(speed(Some(0.1), None, None, None));
        assert!(fast >= NO_PROGRESS_FLOOR);
        assert!(medium > fast);
        assert!(slow > medium);
        assert_eq!(tiny, NO_PROGRESS_CEILING);

        let invalid = no_progress_window(speed(Some(f64::NAN), None, None, None));
        assert_eq!(invalid, unknown);
        let zero = no_progress_window(speed(Some(0.0), None, None, None));
        assert_eq!(zero, unknown);
        let negative = no_progress_window(speed(Some(-5.0), None, None, None));
        assert_eq!(negative, unknown);

        let wide_gap =
            no_progress_window(speed(Some(50.0), None, None, Some(Duration::from_secs(40))));
        assert!(wide_gap > fast);
        assert!(wide_gap <= NO_PROGRESS_CEILING);

        let short_prompt = first_progress_deadline(100, speed(None, Some(100.0), None, None));
        let long_prompt = first_progress_deadline(8_000, speed(None, Some(100.0), None, None));
        let slow_prefill = first_progress_deadline(8_000, speed(None, Some(20.0), None, None));
        let high_ttft = first_progress_deadline(100, speed(None, Some(500.0), Some(60_000), None));
        assert!(short_prompt >= FIRST_PROGRESS_FLOOR);
        assert!(long_prompt > short_prompt);
        assert!(slow_prefill > long_prompt);
        assert!(high_ttft >= Duration::from_secs(240));
        assert!(slow_prefill <= FIRST_PROGRESS_CEILING);
    }

    /// AC-8: user Stop cancels immediately even with a long watchdog window.
    #[test]
    fn user_stop_ends_hung_local_call_promptly_before_watchdog() {
        use std::io::Write;
        use std::time::{Duration, Instant};

        let _wd = WatchdogTestGuard::fixed(Duration::from_secs(30), Duration::from_secs(30));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut stream = read_until_chat_request(&listener).unwrap();
            let _ = stream.write_all(sse_response_headers().as_bytes());
            let _ = stream.flush();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(3) {
                std::thread::sleep(Duration::from_millis(40));
                if stream.write_all(b": keep-alive\n\n").is_err() || stream.flush().is_err() {
                    return true;
                }
            }
            false
        });

        let rt = HttpLocalRuntime::new(&base, "t");
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            trigger.cancel();
        });
        let started = Instant::now();
        let err = rt
            .chat_tools_stream(&watchdog_req("stop me"), &cancel, &mut |_| {})
            .unwrap_err();
        let elapsed = started.elapsed();
        let disconnected = server.join().unwrap();

        assert_eq!(err, "cancelled");
        assert!(elapsed < Duration::from_millis(1500), "elapsed={elapsed:?}");
        assert!(disconnected, "user Stop should close the socket promptly");
    }
}
