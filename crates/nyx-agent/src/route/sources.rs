//! The real catalog sources and the probe transport: the only router code that
//! touches the network or runs `grok`. Every request goes through
//! `guard_egress` to api.x.ai with the bearer the native engine already loads
//! (a Sign in with Grok token or the console key). Never Grok Build's
//! credentials, never `~/.grok`: `grok models` runs in the cabin Grok home.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use nyx_core::model_registry::cost_class::CostClass;
use nyx_core::model_registry::discover::{parse_xai_catalog, CatalogSource, Listing};
use nyx_core::model_registry::probe::{
    run_probe, speed_call, ProbeCall, ProbeEnv, ProbeReply, ProbeTransport,
};
use nyx_core::model_registry::profile::ProbeResult;
use nyx_core::model_registry::{ModelMeta, SourceKind};

use crate::client::{RESPONSES_URL, USER_AGENT};
use crate::harness::{
    append_span, guard_egress, AccessMode, EgressReq, GateOutcome, ModelUsage, Origin, OriginScope,
    Span,
};

pub const XAI_MODELS_URL: &str = crate::models::XAI_MODELS_URL;
pub const XAI_LANGUAGE_MODELS_URL: &str = "https://api.x.ai/v1/language-models";
pub const XAI_API_KEY_URL: &str = "https://api.x.ai/v1/api-key";

/// `GET /v1/api-key` with the sign-in's own bearer: the key's blocked
/// flags, for the quota ledger (parsed in
/// `nyx_core::model_registry::quota`). Same guard as the catalog
/// reads; carries no user data.
pub fn fetch_xai_api_key(config_dir: &Path, bearer: &str) -> Result<Value, String> {
    let bearer = bearer.trim();
    if bearer.is_empty() {
        return Err("not signed in".into());
    }
    guard(config_dir, XAI_API_KEY_URL)?;
    let resp = agent(Duration::from_secs(30))
        .get(XAI_API_KEY_URL)
        .header("Authorization", &format!("Bearer {bearer}"))
        .header("User-Agent", USER_AGENT)
        .any_status()
        .call()
        .map_err(|e| e.to_string())?;
    if !success_status(resp.status()) {
        return Err(format!("HTTP {}", resp.status()));
    }
    let body = read_capped(resp)?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}
/// Probe call spans go here, beside the model-call spans.
pub const PROBE_TOOL: &str = "model.probe";
pub const PROBE_CLASS: &str = "background:probe";
/// A listing body larger than this is refused.
const BODY_CAP: u64 = 4 * 1024 * 1024;

fn agent_opts(timeout: Duration) -> nyx_core::http::Opts {
    nyx_core::http::Opts {
        connect: Duration::from_secs(15),
        overall: Some(timeout),
        redirects: 0,
        public_only: true,
        ..Default::default()
    }
}

fn agent(timeout: Duration) -> nyx_core::http::Agent {
    nyx_core::http::agent(agent_opts(timeout))
}

fn success_status(status: u16) -> bool {
    (200..300).contains(&status)
}

fn read_capped(resp: nyx_core::http::Response) -> Result<String, String> {
    let mut buf = String::new();
    resp.into_reader()
        .take(BODY_CAP)
        .read_to_string(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

/// The guard in front of every router request. Listings and probes carry no user data.
fn guard(config_dir: &Path, url: &str) -> Result<(), String> {
    match guard_egress(config_dir, &EgressReq::new(url, &[])) {
        GateOutcome::Allow | GateOutcome::AutoBackup { .. } => Ok(()),
        GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } => Err(reason),
    }
}

/// `GET /v1/models` + `/v1/language-models`, scoped to the user's own sign-in or key.
pub struct XaiApiSource {
    pub config_dir: PathBuf,
    pub bearer: String,
}

impl XaiApiSource {
    fn get(&self, url: &str) -> Result<String, String> {
        guard(&self.config_dir, url)?;
        let bearer = self.bearer.trim();
        let resp = agent(Duration::from_secs(30))
            .get(url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .header("User-Agent", USER_AGENT)
            .any_status()
            .call()
            .map_err(|e| e.to_string())?;
        if !success_status(resp.status()) {
            return Err(format!("HTTP {}", resp.status()));
        }
        read_capped(resp)
    }
}

impl CatalogSource for XaiApiSource {
    fn kind(&self) -> SourceKind {
        SourceKind::XaiApi
    }

    fn fetch(&self) -> Result<Listing, String> {
        if self.bearer.trim().is_empty() {
            return Err("not signed in".into());
        }
        let models = self.get(XAI_MODELS_URL);
        let language = self.get(XAI_LANGUAGE_MODELS_URL);
        if let (Err(a), Err(_)) = (&models, &language) {
            return Err(a.clone());
        }
        let rows = parse_xai_catalog(models.as_deref().ok(), language.as_deref().ok())?;
        Ok(Listing::new(SourceKind::XaiApi, rows))
    }
}

/// Every source that answered. A failed source is skipped (it changes nothing).
pub fn fetch_all(sources: &[&dyn CatalogSource]) -> (Vec<Listing>, Vec<String>) {
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for s in sources {
        match s.fetch() {
            Ok(l) => ok.push(l),
            Err(e) => errors.push(format!("{}: {e}", s.kind().as_str())),
        }
    }
    (ok, errors)
}

/// The probe's wire: `POST /v1/responses`, not streamed, one call at a time.
pub struct XaiProbeTransport {
    pub bearer: String,
}

fn reply_of(v: &Value) -> (String, Vec<(String, String)>) {
    let mut text = String::new();
    let mut calls = Vec::new();
    for item in v["output"].as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("function_call") => calls.push((
                item["name"].as_str().unwrap_or("").to_string(),
                item["arguments"].as_str().unwrap_or("").to_string(),
            )),
            Some("message") => {
                for part in item["content"].as_array().into_iter().flatten() {
                    text.push_str(part["text"].as_str().unwrap_or(""));
                }
            }
            _ => {}
        }
    }
    (text, calls)
}

fn parse_probe_body_result(
    status: u16,
    latency_ms: u64,
    body_res: Result<String, String>,
) -> Result<ProbeReply, String> {
    let body = match body_res {
        Ok(b) => b,
        Err(err) => {
            if err.to_ascii_lowercase().contains("timed out") {
                return Ok(ProbeReply {
                    timed_out: true,
                    latency_ms,
                    ..ProbeReply::default()
                });
            }
            return Err(err);
        }
    };
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let u = super::cabin::xai_usage(&v);
    let (text, tool_calls) = reply_of(&v);
    Ok(ProbeReply {
        status,
        timed_out: false,
        latency_ms,
        served_model: v["model"].as_str().map(str::to_string),
        input_tokens: u.input_tokens,
        cached_tokens: u.cached_tokens,
        output_tokens: u.output_tokens,
        reasoning_tokens: u.reasoning_tokens,
        cost_ticks: u.cost_in_usd_ticks,
        text,
        tool_calls,
    })
}

impl ProbeTransport for XaiProbeTransport {
    fn send(&mut self, call: &ProbeCall) -> Result<ProbeReply, String> {
        let bearer = self.bearer.trim();
        if bearer.is_empty() {
            return Err("xAI bearer is empty".into());
        }
        nyx_core::offline::check_url(RESPONSES_URL)?;
        let started = Instant::now();
        let resp = agent(Duration::from_secs(call.timeout_secs))
            .post(RESPONSES_URL)
            .header("Authorization", &format!("Bearer {bearer}"))
            .header("User-Agent", USER_AGENT)
            .any_status()
            .send_json(call.body.clone());
        let resp = match resp {
            Ok(r) if !success_status(r.status()) => {
                return Ok(ProbeReply {
                    status: r.status(),
                    latency_ms: started.elapsed().as_millis() as u64,
                    ..ProbeReply::default()
                })
            }
            Ok(r) => r,
            Err(t) => {
                let timed_out = t.to_string().to_ascii_lowercase().contains("timed out");
                return Ok(ProbeReply {
                    timed_out,
                    latency_ms: started.elapsed().as_millis() as u64,
                    ..ProbeReply::default()
                });
            }
        };
        let status = resp.status();
        let body_res = read_capped(resp);
        let latency_ms = started.elapsed().as_millis() as u64;
        parse_probe_body_result(status, latency_ms, body_res)
    }
}

/// The span one probe call writes: origin `self_manage`, class `background:probe`, counts only.
pub fn probe_span(call: &ProbeCall, reply: &ProbeReply) -> Span {
    let args = serde_json::json!({
        "class": PROBE_CLASS,
        "model": call.model,
        "effort": call.effort.clone().unwrap_or_default(),
        "check": call.kind.as_str(),
    })
    .to_string();
    let ok = (200..300).contains(&reply.status);
    let mut span = Span::soft_allow(
        super::cabin::MODEL_TRACE,
        PROBE_TOOL,
        &args,
        if ok { "ok" } else { "error" },
        "",
        AccessMode::Supervised,
        "xai",
    )
    .from_origin(Origin::SelfManage)
    .on_path("model");
    span.access = String::new();
    span.usage = Some(ModelUsage {
        input_tokens: reply.input_tokens,
        cached_tokens: reply.cached_tokens,
        output_tokens: reply.output_tokens,
        reasoning_tokens: reply.reasoning_tokens,
        cost_in_usd_ticks: reply.cost_ticks,
    });
    span
}

/// Probe one model for real: guarded, spanned, with the gap between calls slept.
pub fn probe_model(
    config_dir: &Path,
    bearer: &str,
    meta: &ModelMeta,
    cost: CostClass,
) -> ProbeResult {
    let _lap = crate::timing::lap("route:onboarding_probe");
    let _origin = OriginScope::enter(Origin::SelfManage);
    let mut transport = XaiProbeTransport {
        bearer: bearer.to_string(),
    };
    let mut guard_fn = || guard(config_dir, RESPONSES_URL).is_ok();
    let mut wait = |ms: u64| std::thread::sleep(Duration::from_millis(ms));
    let mut on_call = |call: &ProbeCall, reply: &ProbeReply| {
        let _ = append_span(config_dir, &probe_span(call, reply));
    };
    run_probe(
        meta,
        cost,
        ProbeEnv {
            transport: &mut transport,
            guard: &mut guard_fn,
            wait: &mut wait,
            on_call: &mut on_call,
        },
    )
}

/// One small call to `meta`, for a no-route wait ([`super::wait`]): true when
/// it answered. Guarded and spanned like the probe; a plan sign-in only.
pub fn ping_model(config_dir: &Path, bearer: &str, meta: &ModelMeta) -> bool {
    let _origin = OriginScope::enter(Origin::SelfManage);
    if guard(config_dir, RESPONSES_URL).is_err() {
        return false;
    }
    let call = speed_call(&meta.id, None);
    let mut transport = XaiProbeTransport {
        bearer: bearer.to_string(),
    };
    let Ok(reply) = transport.send(&call) else {
        return false;
    };
    let _ = append_span(config_dir, &probe_span(&call, &reply));
    (200..300).contains(&reply.status) && !reply.timed_out
}

/// Rebuild the routing table when the model list or a profile changed
/// (`force`: a provider or Local AI was just set up). With a plan sign-in, today's eval
/// build runs on the real wire: guarded, spanned as `background:eval`
/// (origin `self_manage`), only on `included` routes.
pub fn rebuild_table(
    config_dir: &Path,
    plan_bearer: Option<&str>,
    force: bool,
    now_ms: u64,
) -> super::table::Rebuilt {
    let _lap = crate::timing::lap("route:table_rebuild");
    let _origin = OriginScope::enter(Origin::SelfManage);
    let Some(bearer) = plan_bearer.map(str::trim).filter(|b| !b.is_empty()) else {
        return super::table::rebuild(config_dir, None, force, now_ms);
    };
    let mut transport = XaiProbeTransport {
        bearer: bearer.to_string(),
    };
    let mut guard_fn = || guard(config_dir, RESPONSES_URL).is_ok();
    let mut on_call = |call: &ProbeCall, reply: &ProbeReply| {
        let _ = append_span(config_dir, &eval_span(call, reply));
    };
    let env = super::table::EvalEnv {
        transport: &mut transport,
        guard: &mut guard_fn,
        on_call: &mut on_call,
    };
    super::table::rebuild(config_dir, Some(env), force, now_ms)
}

/// One eval call's span: like a probe's, with class `background:eval`.
pub fn eval_span(call: &ProbeCall, reply: &ProbeReply) -> Span {
    let mut span = probe_span(call, reply);
    span.args_redacted = serde_json::json!({
        "class": super::table::EVAL_CLASS,
        "model": call.model,
        "effort": call.effort.clone().unwrap_or_default(),
    })
    .to_string();
    span
}

#[cfg(test)]
mod tests {
    #[test]
    fn catalog_agent_refuses_private_ips_and_redirects() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let timeout = Duration::from_secs(2);
        let opts = agent_opts(timeout);
        assert!(opts.public_only);
        assert_eq!(opts.redirects, 0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        assert!(agent(timeout).get(&url).call().is_err());
        listener.set_nonblocking(true).unwrap();
        assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
        drop(listener);

        // Same options, with the resolver permitted to reach only our fixture.
        let fixture_agent = nyx_core::http::agent(nyx_core::http::Opts {
            public_only: false,
            ..agent_opts(timeout)
        });
        for status in [301, 307, 308] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/models", listener.local_addr().unwrap());
            let task = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 {status} Redirect\r\nLocation: /unauthorized-hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            });
            let resp = fixture_agent.get(&url).any_status().call().unwrap();
            assert_eq!(resp.status(), status);
            assert!(!success_status(resp.status()));
            task.join().unwrap();
        }
        assert!(success_status(200));
    }

    use super::*;
    use nyx_core::model_registry::probe::{tool_call, ProbeKind};

    #[test]
    fn reply_of_reads_text_and_function_calls() {
        let v = serde_json::json!({"output": [
            {"type": "function_call", "name": "probe_echo", "arguments": "{\"word\":\"ping\"}"},
            {"type": "message", "content": [{"type": "output_text", "text": "{\"a\":\"ok\"}"}]}
        ]});
        let (text, calls) = reply_of(&v);
        assert_eq!(text, "{\"a\":\"ok\"}");
        assert_eq!(
            calls,
            vec![("probe_echo".to_string(), "{\"word\":\"ping\"}".to_string())]
        );
    }

    #[test]
    fn a_probe_span_is_self_manage_background_probe_with_counts_and_no_text() {
        let call = tool_call("grok-4.7", Some("low"));
        assert_eq!(call.kind, ProbeKind::Tool);
        let reply = ProbeReply {
            status: 200,
            input_tokens: 70,
            output_tokens: 9,
            cost_ticks: 1_500,
            text: "secret".into(),
            ..ProbeReply::default()
        };
        let span = probe_span(&call, &reply);
        assert_eq!(span.origin, Origin::SelfManage);
        assert_eq!(
            span.args_redacted,
            r#"{"check":"tool","class":"background:probe","effort":"low","model":"grok-4.7"}"#
        );
        assert_eq!(span.usage.unwrap().input_tokens, 70);
        assert!(!serde_json::to_string(&span).unwrap().contains("secret"));
    }

    struct Down(SourceKind);
    impl CatalogSource for Down {
        fn kind(&self) -> SourceKind {
            self.0
        }
        fn fetch(&self) -> Result<Listing, String> {
            Err("offline".into())
        }
    }

    #[test]
    fn a_failed_source_is_skipped_and_named() {
        let (ok, errors) = fetch_all(&[&Down(SourceKind::XaiApi), &Down(SourceKind::GrokBuild)]);
        assert!(ok.is_empty());
        assert_eq!(
            errors,
            vec![
                "xai_api: offline".to_string(),
                "grok_build: offline".to_string()
            ]
        );
    }

    #[test]
    fn xai_probe_rejects_blank_bearer_and_maps_body_timeout_and_status() {
        let mut t = XaiProbeTransport {
            bearer: "   ".into(),
        };
        let call = tool_call("grok-4.7", Some("low"));
        assert!(t.send(&call).is_err());

        let timed = parse_probe_body_result(200, 123, Err("stream timed out".into())).unwrap();
        assert!(timed.timed_out);
        assert_eq!(timed.latency_ms, 123);

        let reply = parse_probe_body_result(201, 45, Ok(r#"{"model":"grok-4.7"}"#.into())).unwrap();
        assert_eq!((reply.status, reply.latency_ms), (201, 45));
    }
}
