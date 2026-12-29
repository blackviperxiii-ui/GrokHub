//! Isolated unofficial Grok subscription proxy (`cli-chat-proxy.grok.com`).
//!
//! Sends chat turns using ONLY Nyx Agent's own keychain OAuth token (`xai_keychain`)
//! so a SuperGrok subscriber can route through the CLI proxy while keeping the
//! official `api.x.ai` path (`XaiClient`) completely untouched as fallback.
//! Never reads `~/.grok`, Grok CLI credential files, or browser cookies, and
//! never logs or returns raw Bearer tokens.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use nyx_core::http;
use nyx_core::offline;
use serde_json::Value;

use crate::client::{
    classify_transport, idle_for, loopback_http, map_http_status, read_error_parts, read_sse,
    responses_body, retry_after_header, AuthKind, CancelToken, ClientError, ModelClient,
    ResponsesRequest, StreamEvent, TurnOutput, USER_AGENT,
};
use crate::harness::{guard_egress, DataClass, EgressReq, GateOutcome};

/// Single-line hard kill switch. Flip to `false` to disable this route for everyone.
pub const GROK_CLI_PROXY_ALLOWED: bool = true;

/// Unofficial Grok CLI proxy base URL; isolated to this module.
pub const GROK_CLI_PROXY_BASE: &str = "https://cli-chat-proxy.grok.com/v1";

/// Static CLI version header required by the proxy; fixed constant so it is never fetched dynamically.
pub const GROK_CLI_VERSION_HEADER: (&str, &str) = ("x-grok-client-version", "1.0.45");
pub const GROK_CLI_TOKEN_AUTH_HEADER: (&str, &str) = ("X-XAI-Token-Auth", "xai-grok-cli");
pub const GROK_CLI_AUTH_RESPONSE_HEADER: (&str, &str) =
    ("x-authenticateresponse", "authenticate-response");
pub const GROK_CLI_CLIENT_ID_HEADER: (&str, &str) = ("x-grok-client-identifier", "grok-shell");
pub const GROK_CLI_CLIENT_MODE_HEADER: (&str, &str) = ("x-grok-client-mode", "interactive");

/// Automatic pause duration (24 hours) after redirects, 401/403/404/426, or non-JSON responses.
pub const AUTO_TRIP_MS: u64 = 24 * 60 * 60 * 1000;

/// Quiet note shown in Settings when the auto-trip pause is active.
pub const PAUSED_SETTINGS_NOTE: &str = "Grok CLI route paused: xAI changed something";

/// Settings toggle note explaining unofficial status and terms.
pub const SETTINGS_TOGGLE_NOTE: &str = "Unofficial: uses the Grok CLI's endpoint so your SuperGrok subscription pays. xAI may change or block this at any time, and it may not follow xAI's terms. The official API stays the default.";

static ENABLED: AtomicBool = AtomicBool::new(true);
static PAUSED_UNTIL_MS: Mutex<Option<u64>> = Mutex::new(None);

/// Sync the user's Settings toggle (`grokCliProxy`, default `true`) into the runtime flag.
pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::SeqCst);
}

/// Current user toggle state (default `true`).
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// True while the automatic 24-hour trip is active at `now_ms`.
pub fn is_paused(now_ms: u64) -> bool {
    let guard = PAUSED_UNTIL_MS.lock().unwrap_or_else(|e| e.into_inner());
    guard.is_some_and(|until| now_ms < until)
}

/// Trip the proxy kill switch for 24 hours from `now_ms`.
pub fn note_trip(now_ms: u64) {
    let until = now_ms.saturating_add(AUTO_TRIP_MS);
    let mut guard = PAUSED_UNTIL_MS.lock().unwrap_or_else(|e| e.into_inner());
    let next = guard.map_or(until, |prev| prev.max(until));
    *guard = Some(next);
}

/// Clear any active 24-hour pause (used when resetting or in tests).
pub fn clear_pause() {
    *PAUSED_UNTIL_MS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Testable gate combining `allowed`, the Settings toggle, and the 24h pause timer.
pub fn should_try_with_allowed(allowed: bool, setting_enabled: bool, now_ms: u64) -> bool {
    allowed && setting_enabled && !is_paused(now_ms)
}

/// True when the compile-time kill switch, user toggle, and 24h timer all permit trying the proxy.
pub fn should_try(setting_enabled: bool, now_ms: u64) -> bool {
    should_try_with_allowed(GROK_CLI_PROXY_ALLOWED, setting_enabled, now_ms)
}

fn is_auto_trip_status(status: u16) -> bool {
    matches!(status, 401 | 403 | 404 | 426)
}

/// Strip `Bearer <token>` / `Authorization: ...` substrings and delegate to `redact_secrets`
/// so no `Bearer` token or literal `"Bearer"` prefix can appear in logs or errors.
pub fn redact_bearer(text: &str) -> String {
    let base = nyx_core::redact_secrets(text);
    let mut out = String::with_capacity(base.len());
    let lower = base.to_ascii_lowercase();
    let bytes = base.as_bytes();
    let lower_bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if lower_bytes[i..].starts_with(b"bearer")
            && bytes
                .get(i + b"bearer".len())
                .is_some_and(|b| matches!(*b, b' ' | b'\t'))
        {
            out.push_str("[redacted]");
            i += b"bearer".len();
            while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
                i += 1;
            }
            while i < bytes.len()
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}')
            {
                i += 1;
            }
            continue;
        }
        let ch = base[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Outcome of probing or calling `cli-chat-proxy.grok.com`.
#[derive(Debug)]
pub enum ProxyError {
    /// Failed with a status or non-JSON reply that tripped the 24h pause; silently fall through.
    Tripped { status: u16, message: String },
    /// Failed without tripping the 24h pause (e.g. disabled, offline, transient error).
    Fallback(ClientError),
}

impl ProxyError {
    pub fn client_error(self) -> ClientError {
        match self {
            Self::Tripped { message, .. } => ClientError::Protocol(redact_bearer(&message)),
            Self::Fallback(err) => err,
        }
    }
}

struct PrefixedReader<R> {
    prefix: Vec<u8>,
    pos: usize,
    rest: R,
}

impl<R: Read> Read for PrefixedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos < self.prefix.len() {
            let n = buf.len().min(self.prefix.len() - self.pos);
            buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.rest.read(buf)
    }
}

/// Client for the unofficial Grok CLI proxy endpoint (`https://cli-chat-proxy.grok.com/v1`).
pub struct GrokCliProxyClient {
    agent: http::Agent,
    bearer: String,
    base_url: String,
    config_dir: PathBuf,
    idle: Duration,
}

impl GrokCliProxyClient {
    pub fn new(bearer: impl Into<String>, config_dir: &Path, idle: Duration) -> Self {
        let agent = http::agent(http::Opts {
            connect: Duration::from_secs(20),
            read: Some(idle.saturating_mul(5) / 2 + Duration::from_secs(5)),
            redirects: 0,
            ..Default::default()
        });
        Self {
            agent,
            bearer: bearer.into(),
            base_url: GROK_CLI_PROXY_BASE.to_string(),
            config_dir: config_dir.to_path_buf(),
            idle,
        }
    }

    /// Redirect requests to a plain-http loopback mock server for unit tests only.
    pub fn with_loopback_base(mut self, base: &str) -> Result<Self, String> {
        let clean = base.trim().trim_end_matches('/');
        if !loopback_http(clean) {
            return Err(format!("not a loopback base URL: {base}"));
        }
        self.base_url = clean.to_string();
        Ok(self)
    }

    fn responses_url(&self) -> String {
        format!("{}/responses", self.base_url.trim_end_matches('/'))
    }

    pub fn try_stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ProxyError> {
        let now_ms = nyx_core::now_ms();
        if !should_try(is_enabled(), now_ms) {
            return Err(ProxyError::Fallback(ClientError::Protocol(
                "Grok CLI proxy disabled or paused".into(),
            )));
        }
        if cancel.is_cancelled() {
            return Err(ProxyError::Fallback(ClientError::Cancelled));
        }
        let token = self.bearer.trim();
        if token.is_empty() {
            return Err(ProxyError::Fallback(ClientError::Auth {
                status: 401,
                message: "missing Grok OAuth bearer".into(),
            }));
        }
        let url = self.responses_url();
        offline::check_url(&url)
            .map_err(|e| ProxyError::Fallback(ClientError::Transport(e.to_string())))?;
        crate::route::free_roster::check_paid_service(&self.config_dir, &url)
            .map_err(ProxyError::Fallback)?;
        let data = [DataClass::Chat, DataClass::Personal];
        if let GateOutcome::Park { reason, .. } | GateOutcome::Refuse { reason } =
            guard_egress(&self.config_dir, &EgressReq::new(&url, &data))
        {
            return Err(ProxyError::Fallback(ClientError::Protocol(redact_bearer(
                &reason,
            ))));
        }

        let body: Value = responses_body(req);
        let sent_model = body
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::client::DEFAULT_MODEL)
            .to_string();
        let auth_value = format!("Bearer {token}");
        let conv = crate::subagent::cache_key(req.conversation_id.trim());
        let mut call = self
            .agent
            .post(&url)
            .header("Authorization", &auth_value)
            .header("User-Agent", USER_AGENT)
            .header(GROK_CLI_TOKEN_AUTH_HEADER.0, GROK_CLI_TOKEN_AUTH_HEADER.1)
            .header(
                GROK_CLI_AUTH_RESPONSE_HEADER.0,
                GROK_CLI_AUTH_RESPONSE_HEADER.1,
            )
            .header(GROK_CLI_VERSION_HEADER.0, GROK_CLI_VERSION_HEADER.1)
            .header(GROK_CLI_CLIENT_ID_HEADER.0, GROK_CLI_CLIENT_ID_HEADER.1)
            .header(GROK_CLI_CLIENT_MODE_HEADER.0, GROK_CLI_CLIENT_MODE_HEADER.1)
            .header("x-grok-model-override", &sent_model)
            .header("x-grok-conv-id", &conv)
            .header("Accept", "text/event-stream")
            .any_status();
        if let Some(limit) = req.call_timeout {
            call = call.timeout(limit);
        }
        let stop = cancel.stop_switch();
        let response = http::with_stop(&stop, || call.send_json(body)).map_err(|e| {
            if cancel.is_cancelled() {
                ProxyError::Fallback(ClientError::Cancelled)
            } else {
                ProxyError::Fallback(classify_transport(redact_bearer(&e.to_string())))
            }
        })?;

        let status = response.status();
        if (300..400).contains(&status) {
            note_trip(nyx_core::now_ms());
            return Err(ProxyError::Tripped {
                status,
                message: "Grok CLI proxy redirects are not allowed".into(),
            });
        }
        if status >= 400 {
            let retry_after = retry_after_header(&response);
            let parsed = read_error_parts(response);
            let clean = redact_bearer(&parsed.message);
            if is_auto_trip_status(status) {
                note_trip(nyx_core::now_ms());
                return Err(ProxyError::Tripped {
                    status,
                    message: clean,
                });
            }
            return Err(ProxyError::Fallback(map_http_status(
                status,
                &clean,
                retry_after,
                AuthKind::OAuth,
            )));
        }

        let is_html = response
            .header("content-type")
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/html"));
        let mut reader = http::with_stop(&stop, || response.into_reader());
        let mut head = vec![0u8; 512];
        let mut read_len = 0usize;
        while read_len < head.len() {
            match reader.read(&mut head[read_len..]) {
                Ok(0) => break,
                Ok(n) => {
                    read_len += n;
                    let slice = &head[..read_len];
                    if let Some(first_non_ws) = slice.iter().position(|b| !b.is_ascii_whitespace())
                        && slice[first_non_ws..].contains(&b'\n')
                    {
                        break;
                    }
                }
                Err(err) => {
                    if cancel.is_cancelled() {
                        return Err(ProxyError::Fallback(ClientError::Cancelled));
                    }
                    return Err(ProxyError::Fallback(classify_transport(redact_bearer(
                        &err.to_string(),
                    ))));
                }
            }
        }
        if cancel.is_cancelled() {
            return Err(ProxyError::Fallback(ClientError::Cancelled));
        }
        head.truncate(read_len);
        let preview = String::from_utf8_lossy(&head);
        let trimmed = preview.trim_start();
        let looks_like_sse_or_json = !is_html
            && !trimmed.is_empty()
            && (trimmed.starts_with("data:")
                || trimmed.starts_with("event:")
                || trimmed.starts_with(':')
                || trimmed.starts_with('{')
                || trimmed.starts_with('['));
        if !looks_like_sse_or_json {
            note_trip(nyx_core::now_ms());
            return Err(ProxyError::Tripped {
                status,
                message: "Grok CLI proxy returned a non-JSON response".into(),
            });
        }

        let combined = PrefixedReader {
            prefix: head,
            pos: 0,
            rest: reader,
        };
        let idle = idle_for(req.effort.as_deref(), self.idle);
        let mut turn = read_sse(combined, cancel, idle, sink).map_err(|err| {
            let msg = redact_bearer(&err.to_string());
            ProxyError::Fallback(match err {
                ClientError::Protocol(_) => ClientError::Protocol(msg),
                other => other,
            })
        })?;
        for item in &mut turn.reasoning_items {
            if let crate::InputItem::Reasoning { model, .. } = item {
                *model = sent_model.clone();
            }
        }
        Ok(turn)
    }
}

impl ModelClient for GrokCliProxyClient {
    fn stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        self.try_stream(req, cancel, sink)
            .map_err(ProxyError::client_error)
    }

    fn auth_kind(&self) -> Option<AuthKind> {
        Some(AuthKind::OAuth)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use nyx_core::wire::Thought;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    static TEST_GUARD: Mutex<()> = Mutex::new(());

    pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reset_state() {
        clear_pause();
        set_enabled(true);
    }

    fn temp_config() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("grokhub-proxy-test-{}", nyx_core::now_ms()));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn sample_req() -> ResponsesRequest {
        ResponsesRequest {
            model: "grok-4.3".into(),
            effort: None,
            input: vec![crate::InputItem::Message {
                role: "user".into(),
                content: vec![crate::ContentPart::InputText("hello".into())],
            }],
            conversation_id: "conv-proxy-test".into(),
            tools: Vec::new(),
            hosted_search: false,
            call_timeout: Some(Duration::from_secs(5)),
            text_format: None,
        }
    }

    fn spawn_mock(status: u16, content_type: &str, body: &str) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let ct = content_type.to_string();
        let body = body.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(3) {
                let Ok(mut stream) = stream else { break };
                hits_clone.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
                if content_len > 0 {
                    let mut sink = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut sink);
                }
                let reason = match status {
                    200 => "OK",
                    426 => "Upgrade Required",
                    _ => "Error",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (format!("http://{addr}"), hits)
    }

    #[test]
    fn toggle_defaults_on_and_off_makes_zero_proxy_hits() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_state();
        assert!(is_enabled());

        let (base, hits) = spawn_mock(
            200,
            "text/event-stream",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":1},\"output\":[]}}\n\n",
        );
        let dir = temp_config();
        let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&base)
            .unwrap();

        set_enabled(false);
        let mut sink = |_| {};
        let res = client.try_stream(&sample_req(), &CancelToken::new(), &mut sink);
        assert!(res.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        reset_state();
    }

    #[test]
    fn enabled_mock_200_answers_cleanly_without_official_call() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_state();

        let sse = concat!(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hello from proxy\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":2,\"output_tokens\":3},\"output\":[]}}\n\n",
        );
        let (base, proxy_hits) = spawn_mock(200, "text/event-stream", sse);
        let dir = temp_config();
        let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&base)
            .unwrap();

        let official_calls = AtomicUsize::new(0);
        let mut seen = String::new();
        let out = client.try_stream(&sample_req(), &CancelToken::new(), &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                seen.push_str(&t);
            }
        });
        if out.is_err() {
            official_calls.fetch_add(1, Ordering::SeqCst);
        }
        assert!(out.is_ok(), "{out:?}");
        assert_eq!(seen, "Hello from proxy");
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
        assert_eq!(official_calls.load(Ordering::SeqCst), 0);
        reset_state();
    }

    /// Grok sends its summary live, or only on the finished item.
    #[test]
    fn a_proxied_reply_shows_its_reasoning_live_or_from_the_finished_item() {
        let _lock = TEST_GUARD.lock().unwrap();
        let item = r#"data: {"type":"response.output_item.done","item":{"id":"rs_1","type":"reasoning","summary":[{"type":"summary_text","text":"Say hi."}],"encrypted_content":"enc-1"}}"#;
        let live = concat!(
            r#"data: {"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"Say "}"#,
            "\n\n",
            r#"data: {"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"hi."}"#,
            "\n\n",
        );
        let end = concat!(
            r#"data: {"type":"response.output_text.delta","delta":"Hi."}"#,
            "\n\n",
            r#"data: {"type":"response.completed","response":{"usage":{"input_tokens":2,"output_tokens":3},"output":[]}}"#,
            "\n\n",
        );
        for (deltas, want) in [(live, vec!["Say ", "hi."]), ("", vec!["Say hi."])] {
            reset_state();
            let (base, _) = spawn_mock(
                200,
                "text/event-stream",
                &format!("{deltas}{item}\n\n{end}"),
            );
            let dir = temp_config();
            let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
                .with_loopback_base(&base)
                .unwrap();
            let mut seen = Vec::new();
            let turn = client
                .try_stream(&sample_req(), &CancelToken::new(), &mut |ev| {
                    if let StreamEvent::ReasoningDelta(Thought { text: t, .. }) = ev {
                        seen.push(t);
                    }
                })
                .expect("proxied reply");
            assert_eq!(seen, want);
            assert_eq!(turn.reasoning, "Say hi.");
            assert_eq!(turn.reasoning_items.len(), 1);
            assert_eq!(turn.text, "Hi.");
            let _ = std::fs::remove_dir_all(&dir);
        }
        reset_state();
    }

    #[test]
    fn mocked_307_refuses_location_trips_pause_and_skips_next_ask() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_state();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let destination = TcpListener::bind("127.0.0.1:0").unwrap();
        destination.set_nonblocking(true).unwrap();
        let location = format!("http://{}/unchecked", destination.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let request = crate::route::local_sidecar::fake_server::read_http_request(&mut stream);
            assert!(request.is_ok());
            write!(
                stream,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let client =
            GrokCliProxyClient::new("oauth-tok-test", &temp_config(), Duration::from_secs(1))
                .with_loopback_base(&base)
                .unwrap();
        let first = client.try_stream(&sample_req(), &CancelToken::new(), &mut |_| {});
        let paused = is_paused(nyx_core::now_ms());
        let second = client.try_stream(&sample_req(), &CancelToken::new(), &mut |_| {});
        reset_state();

        assert!(matches!(
            first,
            Err(ProxyError::Tripped { status: 307, .. })
        ));
        assert!(paused);
        assert!(matches!(
            second,
            Err(ProxyError::Fallback(ClientError::Protocol(_)))
        ));
        server.join().unwrap();
        assert_eq!(
            destination.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn mocked_426_trips_24h_pause_and_skips_next_ask() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_state();

        let (proxy_base, proxy_hits) = spawn_mock(
            426,
            "application/json",
            r#"{"code":"upgrade_required","error":"Update CLI version"}"#,
        );
        let dir = temp_config();
        let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&proxy_base)
            .unwrap();

        let mut sink = |_| {};
        let first = client.try_stream(&sample_req(), &CancelToken::new(), &mut sink);
        assert!(matches!(
            first,
            Err(ProxyError::Tripped { status: 426, .. })
        ));
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);

        let now = nyx_core::now_ms();
        assert!(is_paused(now));
        assert!(is_paused(now + AUTO_TRIP_MS - 10_000));

        // Second ask during 24h pause must make 0 proxy hits.
        let second = client.try_stream(&sample_req(), &CancelToken::new(), &mut sink);
        assert!(matches!(second, Err(ProxyError::Fallback(_))));
        assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
        reset_state();
    }

    #[test]
    fn allowed_false_kill_switch_disables_even_when_toggle_on() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_state();
        assert!(should_try_with_allowed(true, true, 1_000));
        assert!(!should_try_with_allowed(false, true, 1_000));
        reset_state();
    }

    #[test]
    fn redacts_bearer_token_completely_from_logs_and_errors() {
        let raw = "POST failed with Authorization: Bearer super-secret-oauth-jwt-12345 and bearer another_tok and Bearer  spaced_tok and Bearer\ttab_tok";
        let clean = redact_bearer(raw);
        assert!(!clean.contains("Bearer"), "{clean}");
        assert!(!clean.contains("super-secret-oauth-jwt-12345"), "{clean}");
        assert!(!clean.contains("another_tok"), "{clean}");
        assert!(!clean.contains("spaced_tok"), "{clean}");
        assert!(!clean.contains("tab_tok"), "{clean}");
    }

    #[test]
    fn cancelled_empty_response_returns_cancelled_and_never_trips_pause() {
        let _lock = TEST_GUARD.lock().unwrap();
        reset_state();

        let (base, _) = spawn_mock(200, "text/event-stream", "");
        let dir = temp_config();
        let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&base)
            .unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();

        let err = client
            .try_stream(&sample_req(), &cancel, &mut |_| {})
            .unwrap_err();
        assert!(matches!(err, ProxyError::Fallback(ClientError::Cancelled)));
        assert!(!is_paused(nyx_core::now_ms()));

        // Now test cancellation happening during the head read on a delayed body.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let cancel2 = CancelToken::new();
        let cancel2_bg = cancel2.clone();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                );
                let _ = stream.flush();
                cancel2_bg.cancel();
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let client2 = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&format!("http://{addr}"))
            .unwrap();
        let err2 = client2
            .try_stream(&sample_req(), &cancel2, &mut |_| {})
            .unwrap_err();
        assert!(
            matches!(err2, ProxyError::Fallback(ClientError::Cancelled)),
            "{err2:?}"
        );
        assert!(!is_paused(nyx_core::now_ms()));
        reset_state();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proxy_request_sends_required_token_auth_version_and_model_headers() {
        let _lock = test_lock();
        reset_state();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let captured: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_bg = Arc::clone(&captured);
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut content_len = 0usize;
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        let k = name.trim().to_ascii_lowercase();
                        let v = value.trim().to_string();
                        if k == "content-length" {
                            content_len = v.parse().unwrap_or(0);
                        }
                        headers.push((k, v));
                    }
                }
                if content_len > 0 {
                    let mut sink = vec![0u8; content_len];
                    let _ = reader.read_exact(&mut sink);
                }
                *captured_bg.lock().unwrap() = headers;
                let body = "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":1},\"output\":[]}}\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let dir = temp_config();
        let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&format!("http://{addr}"))
            .unwrap();
        let out = client.try_stream(&sample_req(), &CancelToken::new(), &mut |_| {});
        assert!(out.is_ok(), "{out:?}");

        let headers = captured.lock().unwrap().clone();
        let has = |k: &str, v: &str| {
            headers
                .iter()
                .any(|(hk, hv)| hk == k && hv.eq_ignore_ascii_case(v))
        };
        assert!(has("authorization", "Bearer oauth-tok-test"), "{headers:?}");
        assert!(has("x-xai-token-auth", "xai-grok-cli"), "{headers:?}");
        assert!(
            has("x-authenticateresponse", "authenticate-response"),
            "{headers:?}"
        );
        assert!(has("x-grok-client-version", "1.0.45"), "{headers:?}");
        assert!(has("x-grok-client-identifier", "grok-shell"), "{headers:?}");
        assert!(has("x-grok-client-mode", "interactive"), "{headers:?}");
        assert!(has("x-grok-model-override", "grok-4.3"), "{headers:?}");
        assert!(
            !headers.iter().any(|(k, _)| k == "x-grok-cli-version"),
            "legacy header must not be sent: {headers:?}"
        );

        reset_state();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leading_blank_sse_line_does_not_trip_pause_and_stamps_reasoning_model() {
        let _lock = test_lock();
        reset_state();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let sse_rest = concat!(
            "data: {\"type\":\"response.output_item.done\",\"item\":{\"id\":\"rs_1\",\"summary\":[],\"type\":\"reasoning\",\"status\":\"completed\",\"encrypted_content\":\"enc-1\"}}\n\n",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":1},\"output\":[]}}\n\n",
        );
        let total_len = 2 + sse_rest.len();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut content_len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
            if content_len > 0 {
                let mut discard = vec![0u8; content_len];
                let _ = std::io::Read::read_exact(&mut reader, &mut discard);
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {total_len}\r\nConnection: close\r\n\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(20));
            let _ = stream.write_all(sse_rest.as_bytes());
            let _ = stream.flush();
        });
        let base = format!("http://{addr}");
        let dir = temp_config();
        let client = GrokCliProxyClient::new("oauth-tok-test", &dir, Duration::from_secs(5))
            .with_loopback_base(&base)
            .unwrap();
        let turn = client
            .try_stream(&sample_req(), &CancelToken::new(), &mut |_| {})
            .expect("leading blank SSE line should still succeed");
        assert!(!is_paused(nyx_core::now_ms()));
        assert_eq!(turn.text, "ok");
        assert!(
            matches!(
                turn.reasoning_items.as_slice(),
                [crate::InputItem::Reasoning { model, .. }] if model == "grok-4.3"
            ),
            "expected reasoning item stamped with sent model, got {:?}",
            turn.reasoning_items
        );

        reset_state();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
