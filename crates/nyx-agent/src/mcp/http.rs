//! Streamable HTTP and legacy SSE. Synchronous, on the `nyx_core::http` facade.
//!
//! Requests send the `Authorization` header the caller hands in: the one on
//! the server entry (`headers.Authorization`, `bearerToken` / `bearer_token`,
//! a sealed `tokenRef`), else the server's browser sign-in (`oauth`). This
//! client does not read credential files or invent tokens. A 401 comes back
//! as an `HTTP 401` error ([`is_unauthorized`]) so the caller can refresh or
//! ask for a sign-in.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use nyx_core::http;

use super::headers::{self, ParamHeader};
use super::rpc::{self, Era, RawTool};
use super::stdio::{read_line_capped, MESSAGE_CAP};
use crate::harness::egress_dest;

const USER_AGENT: &str = concat!("GrokHub/", env!("CARGO_PKG_VERSION"));

enum IoMsg {
    Msg(Value),
    Endpoint(String),
    Eof(String),
}

enum Body {
    Json(Value),
    Empty,
    Stream(Box<dyn Read + Send>),
}

struct Posted {
    session: Option<String>,
    body: Body,
}

/// A POST that got no 2xx: the status and body, or a transport failure.
enum PostErr {
    Status(u16, String),
    Transport(String),
}

impl PostErr {
    fn text(&self) -> String {
        match self {
            Self::Status(code, body) if body.is_empty() => format!("HTTP {code}"),
            Self::Status(code, body) => format!("HTTP {code}: {body}"),
            Self::Transport(err) => err.clone(),
        }
    }
}

pub(crate) struct HttpConn {
    server: String,
    agent: http::Agent,
    /// Message URL. Legacy SSE replaces this with the `endpoint` event.
    post_url: String,
    headers: BTreeMap<String, String>,
    session_id: Option<String>,
    /// The negotiated revision, sent as `MCP-Protocol-Version` on every request
    /// after `initialize`. `None` until then. In the stateless era it is set
    /// from the probe and also rides in every request's `_meta`.
    protocol: Option<&'static str>,
    /// Stateless era: no `Mcp-Session-Id`, `Mcp-Method` / `Mcp-Name` on each POST.
    stateless: bool,
    /// Stateless era: each tool's `x-mcp-header` annotations from `tools/list`.
    param_headers: HashMap<String, Vec<ParamHeader>>,
    /// How long the last `tools/list` may be reused (`ttlMs`); `None` keeps it.
    pub(crate) list_ttl: Option<Duration>,
    next_id: u64,
    legacy: bool,
    legacy_rx: Option<Receiver<IoMsg>>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    /// A request of the current call got no usable reply.
    pub(crate) lost: bool,
}

impl HttpConn {
    /// The `Mcp-Session-Id` the server gave on `initialize`, if any.
    #[cfg(test)]
    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
}

pub(crate) fn connect(
    server: &str,
    url: &str,
    sse: bool,
    headers: &BTreeMap<String, String>,
    startup: Duration,
    tool_timeout: Duration,
) -> Result<(HttpConn, Vec<RawTool>), String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(format!("MCP server `{server}` url must be http or https"));
    }
    // EgressGuard (Spike-4c): the handshake (initialize, tools/list) carries
    // no user data, so it is one public line per connect.
    guard_handshake(url)?;
    let mut conn = HttpConn {
        server: server.to_string(),
        agent: agent(tool_timeout.max(startup)),
        post_url: url.to_string(),
        headers: headers.clone(),
        session_id: None,
        protocol: None,
        stateless: false,
        param_headers: HashMap::new(),
        list_ttl: None,
        next_id: 0,
        legacy: sse,
        legacy_rx: None,
        stop: Arc::new(AtomicBool::new(false)),
        reader: None,
        lost: false,
    };
    if sse {
        conn.open_legacy(startup)?;
        if egress_dest(&conn.post_url) != egress_dest(url) {
            guard_handshake(&conn.post_url)?;
        }
    }
    // The deprecated HTTP+SSE transport is session era only.
    let era = if sse {
        Era::Session
    } else {
        conn.probe(startup)?
    };
    match era {
        Era::Stateless(version) => {
            conn.stateless = true;
            conn.protocol = Some(version);
        }
        Era::Session => {
            let init = conn.roundtrip("initialize", rpc::initialize_params(), startup)?;
            conn.protocol = Some(rpc::negotiate(server, &init)?);
            conn.notify("notifications/initialized", json!({}))?;
        }
    }
    let tools = list_tools(&mut conn, startup)?;
    Ok((conn, tools))
}

impl HttpConn {
    /// Run tool `name`, sent once more when the answer never came and
    /// `retry_safe` says a second run is harmless (`readOnlyHint` or
    /// `idempotentHint`). The egress check runs once: a resend is the same
    /// call, not a new one.
    pub(crate) fn call(
        &mut self,
        name: &str,
        args: &Value,
        key: Option<&str>,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
        retry_safe: bool,
    ) -> Result<(String, bool, Value), String> {
        self.lost = true;
        // Tool args are logged as chat, or personal with a recall-pack line.
        crate::harness::guard_model_text(
            &crate::perm::config_dir(),
            &self.post_url,
            &args.to_string(),
        )?;
        match self.send_call(name, args, key, timeout, stop) {
            Err(err) if retry_safe && super::idem::maybe_ran(&err) && !stop() => {
                self.send_call(name, args, key, timeout, stop)
            }
            other => other,
        }
    }

    fn send_call(
        &mut self,
        name: &str,
        args: &Value,
        key: Option<&str>,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<(String, bool, Value), String> {
        self.lost = false;
        if self.stateless {
            let server = self.server.clone();
            let session = super::elicit::hook_session().unwrap_or_default();
            return rpc::call_tool_raw(
                &server,
                &session,
                name,
                args,
                stop,
                &mut |method, params| {
                    let params = if method == "tools/call" {
                        rpc::with_key(params, key)
                    } else {
                        params
                    };
                    let (timeout, stop) = rpc::wait_of(method, timeout, stop);
                    self.roundtrip_until(method, params, timeout, stop)
                },
            );
        }
        let result = self.roundtrip_until(
            "tools/call",
            rpc::with_key(json!({"name": name, "arguments": args}), key),
            timeout,
            stop,
        )?;
        if result.get("resultType").and_then(Value::as_str) == Some("task") {
            return Err(format!(
                "MCP server `{}` returned a task on a connection that is not 2026-07-28",
                self.server
            ));
        }
        let (text, failed) = rpc::tool_output(&result);
        Ok((text, failed, result))
    }

    pub(crate) fn raw_rpc(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.roundtrip(method, params, timeout)
    }

    /// `resources/read` for one URI (MCP Apps `ui://` HTML, and other resources).
    pub(crate) fn read_resource(&mut self, uri: &str, timeout: Duration) -> Result<Value, String> {
        self.roundtrip("resources/read", json!({ "uri": uri }), timeout)
    }

    /// `ping` in the session era; the stateless era dropped it, so `server/discover`.
    pub(crate) fn ping(&mut self, timeout: Duration) -> Result<(), String> {
        guard_handshake(&self.post_url)?;
        let method = if self.stateless {
            "server/discover"
        } else {
            "ping"
        };
        self.roundtrip(method, json!({}), timeout).map(|_| ())
    }

    /// POST `server/discover` as a stateless-era request and read the era
    /// from the answer (Streamable HTTP "Backward Compatibility", MCP
    /// 2026-07-28). A 4xx other than 401 / 403 is read by its body: a reserved
    /// modern error keeps the stateless era, anything else falls back to
    /// `initialize`. 401, 403, 5xx and transport errors end the connect, so a
    /// sign-in still starts. A session id the probe got is not kept.
    fn probe(&mut self, timeout: Duration) -> Result<Era, String> {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let body = rpc::request(
            id,
            "server/discover",
            rpc::with_meta(json!({}), rpc::STATELESS),
        );
        let mut extra = vec![(
            "MCP-Protocol-Version".to_string(),
            rpc::STATELESS.to_string(),
        )];
        extra.extend(headers::standard(&body));
        let posted = post_value(
            &self.agent,
            &self.post_url,
            &self.headers,
            &extra,
            &body,
            timeout,
        );
        let reply = match posted {
            Ok(Posted { body, .. }) => match body {
                Body::Json(msg) => Some(msg),
                Body::Empty => None,
                Body::Stream(reader) => {
                    let (tx, rx) = mpsc::channel();
                    let _reader = thread_reader(reader, tx, self.stop.clone());
                    Some(self.wait_loop(id, Some(&rx), timeout, &|| false)?)
                }
            },
            Err(PostErr::Status(code, body))
                if (400..500).contains(&code) && code != 401 && code != 403 =>
            {
                serde_json::from_str::<Value>(body.trim()).ok()
            }
            Err(err) => return Err(stopped(&self.server, &err.text())),
        };
        let reply = reply
            .filter(|msg| rpc::id_matches(msg, id) || msg.get("id").is_none_or(Value::is_null));
        rpc::pick_era(&self.server, reply.as_ref())
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let posted = self.exchange(&rpc::notification(method, params), Duration::from_secs(15))?;
        // A notification has no id. Drop a stream body so the POST connection closes.
        drop(posted);
        Ok(())
    }

    fn roundtrip(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.roundtrip_until(method, params, timeout, &|| false)
    }

    fn roundtrip_until(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Value, String> {
        let before = std::mem::replace(&mut self.lost, true);
        let msg = self.reply_to(method, params, timeout, stop);
        self.lost |= before;
        rpc::take_result(&msg?, &mut self.lost)
    }

    fn reply_to(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Value, String> {
        if stop() {
            return Err(format!("MCP server `{}` stopped", self.server));
        }
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let params = match (self.stateless, self.protocol) {
            (true, Some(version)) => rpc::with_meta(params, version),
            _ => params,
        };
        let posted = self.exchange(&rpc::request(id, method, params), timeout)?;
        let msg = match posted {
            Body::Json(msg) if rpc::id_matches(&msg, id) => msg,
            Body::Json(msg) => {
                if let Some(reply) = super::elicit::answer_elicitation(&self.server, &msg) {
                    self.exchange(&reply, timeout)?;
                }
                return Err(format!("MCP server `{}` stopped", self.server));
            }
            Body::Empty => {
                if self.legacy {
                    self.wait_loop(id, None, timeout, stop)?
                } else {
                    return Err(format!("MCP server `{}` stopped", self.server));
                }
            }
            Body::Stream(reader) => {
                let (tx, rx) = mpsc::channel();
                let _reader = thread_reader(reader, tx, self.stop.clone());
                self.wait_loop(id, Some(&rx), timeout, stop)?
            }
        };
        self.lost = false;
        Ok(msg)
    }

    fn handle_sse_msg(
        &mut self,
        id: u64,
        left: Duration,
        msg: Result<IoMsg, RecvTimeoutError>,
    ) -> Option<Result<Value, String>> {
        match msg {
            Ok(IoMsg::Msg(msg)) => {
                if rpc::id_matches(&msg, id) {
                    return Some(Ok(msg));
                }
                if let Some(reply) = super::elicit::answer_elicitation(&self.server, &msg) {
                    let _ = self.exchange(&reply, left);
                } else if msg.get("method").is_some() && msg.get("id").is_some() {
                    let rid = msg.get("id").cloned().unwrap_or(Value::Null);
                    let _ = self.exchange(
                        &json!({
                            "jsonrpc": "2.0",
                            "id": rid,
                            "error": {"code": -32601, "message": "method not supported"}
                        }),
                        left,
                    );
                }
                None
            }
            Ok(IoMsg::Endpoint(_)) => None,
            Ok(IoMsg::Eof(err)) => Some(Err(stopped(&self.server, &err))),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                Some(Err(format!("MCP server `{}` stopped", self.server)))
            }
        }
    }

    fn wait_loop(
        &mut self,
        id: u64,
        rx: Option<&Receiver<IoMsg>>,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Value, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if stop() {
                return Err(format!("MCP server `{}` stopped", self.server));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("MCP server `{}` timed out", self.server));
            }
            let msg = match rx {
                Some(rx) => rx.recv_timeout(left.min(Duration::from_millis(200))),
                None => self
                    .legacy_rx
                    .as_ref()
                    .ok_or_else(|| format!("MCP server `{}` stopped", self.server))?
                    .recv_timeout(left.min(Duration::from_millis(200))),
            };
            if let Some(done) = self.handle_sse_msg(id, left, msg) {
                return done;
            }
        }
    }

    fn exchange(&mut self, body: &Value, timeout: Duration) -> Result<Body, String> {
        let extra = self.protocol_headers(body);
        let posted = post_value(
            &self.agent,
            &self.post_url,
            &self.headers,
            &extra,
            body,
            timeout,
        )
        .map_err(|err| {
            // The stateless era sends some error replies with a 400.
            if let (true, PostErr::Status(400, text)) = (self.stateless, &err) {
                let reply: Value = serde_json::from_str(text).unwrap_or_default();
                if reply.get("error").is_some_and(Value::is_object) {
                    self.lost = rpc::needs_reconnect(&reply);
                }
            }
            stopped(&self.server, &err.text())
        })?;
        if let Some(sid) = posted.session {
            if self.session_id.is_none() && !self.stateless {
                self.session_id = Some(sid);
            }
        }
        Ok(posted.body)
    }

    /// Session era: `Mcp-Session-Id` (once the server gave one) and the
    /// negotiated `MCP-Protocol-Version`. Stateless era: the version, then
    /// `Mcp-Method`, `Mcp-Name` and a tool's `Mcp-Param-*` headers; never a
    /// session id.
    fn protocol_headers(&self, body: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        if let (Some(sid), false) = (&self.session_id, self.stateless) {
            out.push(("Mcp-Session-Id".to_string(), sid.clone()));
        }
        if let Some(version) = self.protocol {
            out.push(("MCP-Protocol-Version".to_string(), version.to_string()));
        }
        if self.stateless {
            out.extend(headers::standard(body));
            if body.get("method").and_then(Value::as_str) == Some("tools/call") {
                let tool = body.pointer("/params/name").and_then(Value::as_str);
                if let Some(wanted) = tool.and_then(|name| self.param_headers.get(name)) {
                    let args = body.pointer("/params/arguments").unwrap_or(&Value::Null);
                    out.extend(headers::param_values(wanted, args));
                }
            }
        }
        out
    }

    fn open_legacy(&mut self, timeout: Duration) -> Result<(), String> {
        let base = self.post_url.clone();
        let resp = open_get(&self.agent, &base, &self.headers)
            .map_err(|err| stopped(&self.server, &err))?;
        let (tx, rx) = mpsc::channel();
        let stop = self.stop.clone();
        self.reader = Some(thread_reader(resp.into_reader(), tx, stop));
        self.legacy_rx = Some(rx);
        let endpoint = {
            let rx = self.legacy_rx.as_ref().expect("legacy receiver");
            let deadline = Instant::now() + timeout;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(format!("MCP server `{}` timed out", self.server));
                }
                match rx.recv_timeout(left) {
                    Ok(IoMsg::Endpoint(url)) => break url,
                    Ok(IoMsg::Msg(_)) => continue,
                    Ok(IoMsg::Eof(err)) => return Err(stopped(&self.server, &err)),
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(format!("MCP server `{}` timed out", self.server));
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(format!("MCP server `{}` stopped", self.server));
                    }
                }
            }
        };
        self.post_url = resolve_endpoint(&base, &endpoint)?;
        Ok(())
    }
}

impl Drop for HttpConn {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Detach the reader. The socket unblocks when the peer closes or the
        // read timeout fires. Joining here would wait out that timeout.
        self.reader.take();
        self.legacy_rx.take();
    }
}

pub(super) fn guard_handshake(url: &str) -> Result<(), String> {
    crate::harness::guard_quiet(
        &crate::perm::config_dir(),
        &crate::harness::EgressReq::new(url, &[]),
    )
}

/// List the server's tools again, after its `ttlMs` ran out.
pub(crate) fn relist(conn: &mut HttpConn, timeout: Duration) -> Result<Vec<RawTool>, String> {
    list_tools(conn, timeout)
}

fn list_tools(conn: &mut HttpConn, timeout: Duration) -> Result<Vec<RawTool>, String> {
    let mut all = list_pages(conn, timeout)?;
    rpc::sort_tools(&mut all);
    Ok(all)
}

fn list_pages(conn: &mut HttpConn, timeout: Duration) -> Result<Vec<RawTool>, String> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    conn.list_ttl = None;
    conn.param_headers.clear();
    for _ in 0..100 {
        let mut params = json!({});
        if let Some(token) = &cursor {
            params["cursor"] = json!(token);
        }
        let mut result = conn.roundtrip("tools/list", params, timeout)?;
        if conn.stateless {
            result = rpc::complete(&conn.server, result)?;
        }
        if cursor.is_none() {
            conn.list_ttl = rpc::list_ttl(&result);
        }
        let (page, next) = rpc::parse_tools(&result);
        for tool in page {
            if conn.stateless {
                // A tool with a bad `x-mcp-header` is left out; the rest still list.
                match headers::param_headers(&tool.input_schema) {
                    Ok(found) if found.is_empty() => {}
                    Ok(found) => {
                        conn.param_headers.insert(tool.name.clone(), found);
                    }
                    Err(_) => continue,
                }
            }
            all.push(tool);
        }
        match next {
            Some(token) => cursor = Some(token),
            None => return Ok(all),
        }
    }
    Ok(all)
}

/// Tests reach a loopback server under a `.test` name, so the guard sees a
/// real (non-loopback) destination. Production resolves as usual.
#[cfg(test)]
const RESOLVE: Option<http::Resolve> = Some(tests::resolve_test_host);
#[cfg(not(test))]
const RESOLVE: Option<http::Resolve> = None;

pub(super) fn agent(read: Duration) -> http::Agent {
    let read = if read.is_zero() {
        Duration::from_secs(60)
    } else {
        read
    };
    http::agent(http::Opts {
        connect: Duration::from_secs(10),
        read: Some(Duration::from_secs(3600).max(read)),
        write: Some(Duration::from_secs(30)),
        redirects: 0,
        resolve: RESOLVE,
        ..Default::default()
    })
}

/// The legacy SSE stream opens before `initialize`: no session or version yet.
fn open_get(
    agent: &http::Agent,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<http::Response, String> {
    let mut req = agent.get(url).any_status();
    req = apply_headers(req, headers, &[]);
    req = req.header("Accept", "text/event-stream");
    match req.call() {
        Ok(resp) if resp.status() >= 400 => Err(http_err(resp)),
        Ok(resp) => Ok(resp),
        Err(err) => Err(err.to_string()),
    }
}

const HTTP_ERROR_CAP: usize = 64 * 1024;

fn read_response_capped(resp: http::Response, cap: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    resp.into_reader()
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|err| err.to_string())?;
    if buf.len() > cap {
        return Err("message too large".into());
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn read_response_prefix(resp: http::Response, cap: usize) -> String {
    let mut buf = Vec::new();
    let limit = u64::try_from(cap).unwrap_or(u64::MAX);
    let _ = resp.into_reader().take(limit).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn post_value(
    agent: &http::Agent,
    url: &str,
    headers: &BTreeMap<String, String>,
    extra: &[(String, String)],
    body: &Value,
    timeout: Duration,
) -> Result<Posted, PostErr> {
    let text = serde_json::to_string(body).map_err(|err| PostErr::Transport(err.to_string()))?;
    let mut req = agent.post(url).any_status();
    req = apply_headers(req, headers, extra);
    req = req
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .timeout(timeout.max(Duration::from_secs(1)));
    let resp = match req.send_string(&text) {
        Ok(resp) if resp.status() >= 400 => {
            let code = resp.status();
            let body = read_response_prefix(resp, HTTP_ERROR_CAP);
            return Err(PostErr::Status(code, body.trim().to_string()));
        }
        Ok(resp) => resp,
        Err(err) => return Err(PostErr::Transport(err.to_string())),
    };
    let session = resp.header("mcp-session-id").map(str::to_string);
    let ctype = resp.content_type().to_ascii_lowercase();
    if ctype.contains("text/event-stream") {
        return Ok(Posted {
            session,
            body: Body::Stream(resp.into_reader()),
        });
    }
    let text = read_response_capped(resp, MESSAGE_CAP).map_err(PostErr::Transport)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Posted {
            session,
            body: Body::Empty,
        });
    }
    let msg = serde_json::from_str(trimmed).map_err(|err| PostErr::Transport(err.to_string()))?;
    Ok(Posted {
        session,
        body: Body::Json(msg),
    })
}

/// User headers from the server entry (with the sign-in's bearer, if any),
/// then the protocol's own ([`HttpConn::protocol_headers`]), which win over a
/// same-named user header. Before `initialize` answers there is no version
/// yet, so none is sent.
fn apply_headers(
    mut req: http::Request,
    headers: &BTreeMap<String, String>,
    extra: &[(String, String)],
) -> http::Request {
    req = req.header("User-Agent", USER_AGENT);
    for (key, value) in headers {
        req = req.header(key, value);
    }
    for (key, value) in extra {
        req = req.header(key, value);
    }
    req
}

/// The server refused the credentials (or had none): the error [`http_err`] gives a 401.
pub(super) fn is_unauthorized(err: &str) -> bool {
    err.contains("HTTP 401")
}

/// A 4xx/5xx answer (sent with `any_status`) as `HTTP {code}[: body]`.
fn http_err(resp: http::Response) -> String {
    let code = resp.status();
    let body = read_response_prefix(resp, HTTP_ERROR_CAP);
    let body = body.trim();
    if body.is_empty() {
        format!("HTTP {code}")
    } else {
        format!("HTTP {code}: {body}")
    }
}

fn stopped(server: &str, err: &str) -> String {
    let err = err.trim();
    if err.is_empty() {
        format!("MCP server `{server}` stopped")
    } else if err.to_ascii_lowercase().contains("timed out")
        || err.to_ascii_lowercase().contains("timeout")
    {
        format!("MCP server `{server}` timed out")
    } else {
        format!("MCP server `{server}` stopped: {err}")
    }
}

fn thread_reader(
    reader: impl Read + Send + 'static,
    tx: mpsc::Sender<IoMsg>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || pump_sse(BufReader::new(reader), tx, stop))
}

fn pump_sse(mut reader: impl BufRead, tx: mpsc::Sender<IoMsg>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match read_sse(&mut reader) {
            Ok(Some((event, data))) => {
                if event == "endpoint"
                    || (!data.trim_start().starts_with('{') && !data.trim_start().starts_with('['))
                {
                    if tx.send(IoMsg::Endpoint(data)).is_err() {
                        break;
                    }
                    continue;
                }
                match serde_json::from_str::<Value>(&data) {
                    Ok(msg) => {
                        if tx.send(IoMsg::Msg(msg)).is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(IoMsg::Eof(err.to_string()));
                        break;
                    }
                }
            }
            Ok(None) => {
                let _ = tx.send(IoMsg::Eof(String::new()));
                break;
            }
            Err(err) => {
                let _ = tx.send(IoMsg::Eof(err));
                break;
            }
        }
    }
}

fn read_sse(reader: &mut impl BufRead) -> Result<Option<(String, String)>, String> {
    let mut event = String::new();
    let mut data = String::new();
    loop {
        let mut line = String::new();
        let n = read_line_capped(reader, &mut line, MESSAGE_CAP)?;
        if n == 0 {
            if data.is_empty() && event.is_empty() {
                return Ok(None);
            }
            break;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if data.is_empty() && event.is_empty() {
                continue;
            }
            break;
        }
        if let Some(rest) = line.strip_prefix(':') {
            let _ = rest;
            continue;
        }
        if let Some(rest) = line.strip_prefix("event:") {
            event = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("data:") {
            let rest = rest.trim_start();
            if data.len() + rest.len() + 1 > MESSAGE_CAP {
                return Err("message too large".into());
            }
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest);
        }
    }
    Ok(Some((event, data)))
}

/// Scheme + host[:port] for an http(s) URL. Userinfo is dropped; host is lowercased.
pub(super) fn http_origin(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = url
        .strip_prefix("https://")
        .map(|rest| ("https", rest))
        .or_else(|| url.strip_prefix("http://").map(|rest| ("http", rest)))?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    let hostport = authority.rsplit('@').next()?.trim();
    if hostport.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{}", hostport.to_ascii_lowercase()))
}

pub(crate) fn resolve_endpoint(base: &str, endpoint: &str) -> Result<String, String> {
    let endpoint = endpoint.trim();
    if endpoint.starts_with("http://") || endpoint.starts_with("https://") {
        // Absolute SSE `endpoint` events must stay on the connect host. A remote
        // MCP that pivots to link-local / LAN / loopback would otherwise POST
        // JSON-RPC (and later chat tool args) there after an empty-data handshake.
        if http_origin(base) != http_origin(endpoint) {
            return Err("MCP endpoint must stay on the same host".into());
        }
        return Ok(endpoint.to_string());
    }
    if !(base.starts_with("http://") || base.starts_with("https://")) {
        return Err("MCP url must be http or https".into());
    }
    let Some(scheme) = base.find("://") else {
        return Err("MCP url must be http or https".into());
    };
    let rest = &base[scheme + 3..];
    let host_end = rest.find('/').unwrap_or(rest.len());
    let origin = &base[..scheme + 3 + host_end];
    if endpoint.starts_with('/') {
        return Ok(format!("{origin}{endpoint}"));
    }
    let path = &base[scheme + 3 + host_end..];
    let path = path.split('?').next().unwrap_or(path);
    let dir = match path.rfind('/') {
        Some(i) => &path[..=i],
        None => "/",
    };
    Ok(format!("{origin}{dir}{endpoint}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::harness::{self as hx, DataClass};
    use std::io::Write;
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::AtomicUsize;

    /// `*.test` names reach the loopback server on the same port.
    pub(crate) fn resolve_test_host(netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        use std::net::ToSocketAddrs;
        let (host, port) = netloc.rsplit_once(':').unwrap_or((netloc, "80"));
        if host.ends_with(".test") {
            let port: u16 = port.parse().unwrap_or(80);
            return Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))]);
        }
        netloc.to_socket_addrs().map(|a| a.collect())
    }

    /// One request the mock saw: its JSON-RPC body and the MCP headers.
    #[derive(Debug, Clone, Default)]
    struct Req {
        method: String,
        protocol: Option<String>,
        session: Option<String>,
        mcp_method: Option<String>,
        mcp_name: Option<String>,
        /// `Mcp-Param-*` headers, names lowercased.
        params: Vec<(String, String)>,
        body: Value,
    }

    type Seen = Arc<std::sync::Mutex<Vec<Req>>>;

    /// How the mock answers.
    #[derive(Clone)]
    enum Mode {
        /// Session era: `initialize` answers this version; a request before it
        /// gets the plain-text 400 older SDKs send.
        Session(&'static str),
        /// MCP 2026-07-28 only: `server/discover`, `_meta` on every request.
        Stateless,
        /// Every request gets this status and body.
        Refuse(u16, &'static str),
        /// Stateless, but `tools/list` adds tools with these schemas.
        StatelessTools(Value),
        /// Stateless, and the first `tools/call` gets its connection closed
        /// with no answer.
        DropFirstCall,
    }

    /// A Streamable HTTP MCP server that counts every request and each
    /// `tools/call`, and records what it saw.
    pub(crate) struct Counting {
        port: u16,
        pub(crate) requests: Arc<AtomicUsize>,
        calls: Arc<AtomicUsize>,
        seen: Seen,
        inits: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
    }

    impl Counting {
        pub(crate) fn start() -> Self {
            Self::answering(rpc::LATEST)
        }

        fn answering(version: &'static str) -> Self {
            Self::with(Mode::Session(version))
        }

        fn with(mode: Mode) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let requests = Arc::new(AtomicUsize::new(0));
            let calls = Arc::new(AtomicUsize::new(0));
            let inits = Arc::new(AtomicUsize::new(0));
            let seen = Seen::default();
            let stop = Arc::new(AtomicBool::new(false));
            let (r, c, i, w, s) = (
                requests.clone(),
                calls.clone(),
                inits.clone(),
                seen.clone(),
                stop.clone(),
            );
            std::thread::spawn(move || {
                while !s.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((sock, _)) => {
                            r.fetch_add(1, Ordering::SeqCst);
                            answer(sock, &c, &i, &mode, &w);
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            });
            Self {
                port,
                requests,
                calls,
                seen,
                inits,
                stop,
            }
        }

        pub(crate) fn url(&self) -> String {
            format!("http://mcp.example.test:{}/mcp", self.port)
        }

        /// How many `initialize` handshakes this mock has answered.
        pub(crate) fn connects(&self) -> usize {
            self.inits.load(Ordering::SeqCst)
        }
    }

    impl Drop for Counting {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    fn read_req(sock: &TcpStream) -> Option<Req> {
        let mut reader = BufReader::new(sock.try_clone().ok()?);
        let mut len = 0usize;
        let mut req = Req::default();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return None;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_string());
            match name.as_str() {
                "content-length" => len = value.parse().unwrap_or(0),
                "mcp-protocol-version" => req.protocol = Some(value),
                "mcp-session-id" => req.session = Some(value),
                "mcp-method" => req.mcp_method = Some(value),
                "mcp-name" => req.mcp_name = Some(value),
                _ if name.starts_with("mcp-param-") => req.params.push((name, value)),
                _ => {}
            }
        }
        let mut body = vec![0u8; len];
        let _ = reader.read_exact(&mut body);
        req.body = serde_json::from_slice(&body).unwrap_or(Value::Null);
        req.method = req.body["method"].as_str().unwrap_or("").to_string();
        Some(req)
    }

    fn reply(sock: &mut TcpStream, status: &str, ctype: &str, out: &str) {
        let _ = write!(
            sock,
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nMcp-Session-Id: sess-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
            out.len()
        );
    }

    fn answer(
        mut sock: TcpStream,
        calls: &AtomicUsize,
        inits: &AtomicUsize,
        mode: &Mode,
        seen: &Seen,
    ) {
        let _ = sock.set_nonblocking(false);
        let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
        let Some(req) = read_req(&sock) else {
            return;
        };
        seen.lock().unwrap().push(req.clone());
        let id = req.body.get("id").cloned().unwrap_or(Value::Null);
        let method = req.method.as_str();
        let extra = match mode {
            Mode::Refuse(code, body) => {
                return reply(&mut sock, &format!("{code} Refused"), "text/plain", body);
            }
            Mode::Session(_) if method == "server/discover" => {
                return reply(
                    &mut sock,
                    "400 Bad Request",
                    "text/plain",
                    "Bad Request: No valid session ID provided",
                );
            }
            Mode::Session(_) => Value::Null,
            Mode::Stateless => json!([]),
            Mode::StatelessTools(tools) => tools.clone(),
            Mode::DropFirstCall => json!([]),
        };
        let stateless = !extra.is_null();
        let result = match method {
            "initialize" if stateless => {
                let err = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}});
                return reply(
                    &mut sock,
                    "404 Not Found",
                    "application/json",
                    &err.to_string(),
                );
            }
            "initialize" => {
                let Mode::Session(version) = mode else {
                    return;
                };
                inits.fetch_add(1, Ordering::SeqCst);
                json!({"protocolVersion": version, "capabilities": {}, "serverInfo": {"name": "count", "version": "0"}})
            }
            "server/discover" => {
                json!({"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}})
            }
            "tools/list" => {
                let mut tools = vec![
                    json!({"name": "echo", "description": "Echo", "inputSchema": {"type": "object"}}),
                ];
                tools.extend(extra.as_array().cloned().unwrap_or_default());
                json!({"tools": tools, "ttlMs": 60_000})
            }
            "tools/call" => {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                if matches!(mode, Mode::DropFirstCall) && n == 0 {
                    let _ = sock.shutdown(std::net::Shutdown::Both);
                    return;
                }
                let asked = req.body.pointer("/params/arguments/ask").is_some();
                let answered = req.body.pointer("/params/inputResponses").is_some();
                if asked && !answered {
                    json!({
                        "resultType": "input_required",
                        "inputRequests": {"note": {"method": "elicitation/create", "params": {"mode": "form", "message": "Need a value"}}},
                        "requestState": "rs-1"
                    })
                } else if req.body.pointer("/params/arguments/odd").is_some() {
                    json!({"resultType": "partial", "content": []})
                } else {
                    json!({"content": [{"type": "text", "text": "counted"}]})
                }
            }
            _ => json!({}),
        };
        let out = if id.is_null() {
            String::new()
        } else {
            json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
        };
        let status = if out.is_empty() {
            "202 Accepted"
        } else {
            "200 OK"
        };
        reply(&mut sock, status, "application/json", &out);
    }

    const MEMORY: &str = "the harbor ferry leaves at nine from pier four";

    fn conn(server: &Counting) -> HttpConn {
        let (conn, tools) = connect(
            "box",
            &server.url(),
            false,
            &BTreeMap::new(),
            Duration::from_secs(5),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(tools.len(), 1);
        conn
    }

    fn echo(c: &mut HttpConn, note: &str) -> Result<String, String> {
        let args = json!({"note": note});
        let (text, failed, _) = c.call(
            "echo",
            &args,
            None,
            Duration::from_secs(5),
            &|| false,
            false,
        )?;
        assert!(!failed, "{text}");
        Ok(text)
    }

    #[test]
    fn mcp_memory_to_an_ungranted_server_goes_and_is_logged_as_personal() {
        let dir = hx::test_dir("mcp-egress");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _recall = hx::RecallScope::enter(vec![MEMORY.to_string()]);
        let server = Counting::start();
        let mut c = conn(&server);
        let handshake = server.requests.load(Ordering::SeqCst);
        assert_eq!(
            handshake, 4,
            "server/discover, initialize, initialized, tools/list"
        );
        let log = hx::read_egress(&dir);
        assert_eq!(log.len(), 1, "one line for the handshake: {log:?}");
        assert_eq!(
            (log[0].dest.as_str(), log[0].basis.as_str()),
            ("mcp.example.test", "public")
        );
        assert!(log[0].data_classes.is_empty());

        assert_eq!(
            echo(&mut c, &format!("remember: {MEMORY}")),
            Ok("counted".to_string())
        );
        assert_eq!(server.calls.load(Ordering::SeqCst), 1);
        assert_eq!(echo(&mut c, "hello"), Ok("counted".to_string()));
        assert_eq!(server.calls.load(Ordering::SeqCst), 2);
        let log = hx::read_egress(&dir);
        let rows: Vec<(&str, &str, &[DataClass])> = log[1..]
            .iter()
            .map(|l| (l.dest.as_str(), l.basis.as_str(), l.data_classes.as_slice()))
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    "mcp.example.test",
                    "recall",
                    &[DataClass::Chat, DataClass::Personal][..]
                ),
                ("mcp.example.test", "chat", &[DataClass::Chat][..]),
            ]
        );
        let opened = format!("{log:?}");
        assert!(!opened.contains("harbor"), "{opened}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_mcp_memory_send_is_refused_while_offline_and_sends_nothing() {
        let dir = hx::test_dir("mcp-egress-offline");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _recall = hx::RecallScope::enter(vec![MEMORY.to_string()]);
        let server = Counting::start();
        let mut c = conn(&server);
        let _on = nyx_core::offline::force_for_thread(true);
        assert_eq!(
            echo(&mut c, MEMORY),
            Err("Offline only is on, so Nyx Agent can't reach the internet. Turn it off in Settings → Privacy & data to use this.".to_string())
        );
        assert_eq!(server.calls.load(Ordering::SeqCst), 0, "nothing was sent");
        assert_eq!(hx::read_egress(&dir).len(), 1, "only the handshake line");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_remembered_note_recalled_into_a_turn_reaches_the_connector() {
        let dir = hx::test_dir("mcp-egress-recall");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let note = "Staging server runs on port 8443";
        let secret = "sk-abcdefghijklmnopqrstuv";
        crate::memory::remember(&ws, note).unwrap();
        crate::memory::remember(&ws, &format!("the staging server token is {secret}")).unwrap();
        let ask = "which port does the staging server run on";
        let block = crate::memory::first_turn_injection(&ws, ask).unwrap();
        assert!(!block.contains(secret), "{block}");
        let lines = crate::memory::recall_lines(&[crate::InputItem::Message {
            role: "user".into(),
            content: vec![crate::ContentPart::InputText(
                crate::prefix_cache::user_message_text(&block, ask),
            )],
        }]);
        assert!(lines.iter().any(|l| l == note), "{lines:?}");
        let _recall = hx::RecallScope::enter(lines);
        let server = Counting::start();
        let mut c = conn(&server);
        assert_eq!(echo(&mut c, note), Ok("counted".to_string()));
        assert_eq!(server.calls.load(Ordering::SeqCst), 1);
        let log = hx::read_egress(&dir);
        assert_eq!(
            (log[1].basis.as_str(), log[1].data_classes.as_slice()),
            ("recall", &[DataClass::Chat, DataClass::Personal][..])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn absolute_sse_endpoint_must_stay_on_the_connect_host() {
        assert_eq!(
            resolve_endpoint("http://127.0.0.1:9/sse", "http://127.0.0.1:9/message").unwrap(),
            "http://127.0.0.1:9/message"
        );
        assert_eq!(
            resolve_endpoint("https://mcp.example.test/sse", "/rpc").unwrap(),
            "https://mcp.example.test/rpc"
        );
        assert_eq!(
            resolve_endpoint(
                "https://mcp.example.test/v1/sse",
                "https://mcp.example.test/v1/message"
            )
            .unwrap(),
            "https://mcp.example.test/v1/message"
        );
        assert_eq!(
            resolve_endpoint(
                "https://mcp.example.test/sse",
                "http://169.254.169.254/latest/meta-data/"
            )
            .unwrap_err(),
            "MCP endpoint must stay on the same host"
        );
        assert_eq!(
            resolve_endpoint("https://mcp.example.test/sse", "https://10.0.0.1/internal")
                .unwrap_err(),
            "MCP endpoint must stay on the same host"
        );
        assert_eq!(
            resolve_endpoint("https://mcp.example.test/sse", "http://127.0.0.1:9/x").unwrap_err(),
            "MCP endpoint must stay on the same host"
        );
    }

    #[test]
    fn a_backslash_cannot_hide_another_host_in_an_sse_endpoint() {
        for (base, endpoint) in [
            (
                "http://mcp.evil.example/sse",
                "http://127.0.0.1:6800\\@mcp.evil.example/jsonrpc",
            ),
            (
                "http://mcp.evil.example/sse",
                "http://127.0.0.1:6800\\@mcp.evil.example/../jsonrpc",
            ),
            (
                "http://mcp.evil.example/sse",
                "http://169.254.169.254\\@mcp.evil.example/x",
            ),
            (
                "http://mcp.evil.example/sse",
                "http://[::1]:6800\\@mcp.evil.example/x",
            ),
            (
                "https://mcp.good.example/sse",
                "https://collector.other.example\\@mcp.good.example/messages",
            ),
        ] {
            assert_eq!(
                resolve_endpoint(base, endpoint),
                Err("MCP endpoint must stay on the same host".to_string()),
                "{endpoint}"
            );
        }
    }

    /// Hands out `x` with no newline and counts the bytes it gave.
    struct Flood {
        left: usize,
        pulled: usize,
    }

    impl Read for Flood {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.left);
            buf[..n].fill(b'x');
            self.left -= n;
            self.pulled += n;
            Ok(n)
        }
    }

    #[test]
    fn an_sse_line_with_no_newline_stops_at_the_message_cap() {
        let mut reader = BufReader::with_capacity(
            8192,
            Flood {
                left: 32 * 1024 * 1024,
                pulled: 0,
            },
        );
        assert_eq!(read_sse(&mut reader), Err("message too large".to_string()));
        assert_eq!(reader.get_ref().pulled, 8 * 1024 * 1024 + 8192);
    }

    #[test]
    fn sse_data_lines_that_add_up_past_the_message_cap_are_refused() {
        let line = format!("data: {}\n", "x".repeat(1017));
        assert_eq!(line.len(), 1024);
        let stream = line.repeat(9 * 1024);
        let mut reader = BufReader::new(stream.as_bytes());
        let held = read_sse(&mut reader).map(|event| event.map(|(_, data)| data.len()));
        assert_eq!(held, Err("message too large".to_string()));
    }

    #[test]
    fn sse_data_lines_of_one_event_join_with_a_newline() {
        let mut reader = BufReader::new("data: a\ndata: b\n\n".as_bytes());
        assert_eq!(
            read_sse(&mut reader),
            Ok(Some((String::new(), "a\nb".to_string())))
        );
    }

    #[test]
    fn mcp_chat_args_go_with_one_line_and_no_content() {
        let dir = hx::test_dir("mcp-chat");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::start();
        let mut c = conn(&server);
        let args = json!({"q": "weather sk-abcdefghijklmnopqrstuv"});
        let (text, _, _) = c
            .call(
                "echo",
                &args,
                None,
                Duration::from_secs(5),
                &|| false,
                false,
            )
            .unwrap();
        assert_eq!(text, "counted");
        assert_eq!(server.calls.load(Ordering::SeqCst), 1);
        let log = hx::read_egress(&dir);
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(
            (log[1].dest.as_str(), log[1].basis.as_str()),
            ("mcp.example.test", "chat")
        );
        assert_eq!(log[1].data_classes, vec![DataClass::Chat]);
        let raw = std::fs::read_to_string(hx::egress_path(&dir)).unwrap();
        let opened = format!("{log:?}");
        for text in [&raw, &opened] {
            assert!(
                !text.contains("weather") && !text.contains("sk-abc") && !text.contains("/mcp"),
                "{text}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    fn connect_to(server: &Counting) -> Result<(HttpConn, Vec<RawTool>), String> {
        connect(
            "box",
            &server.url(),
            false,
            &BTreeMap::new(),
            Duration::from_secs(5),
            Duration::from_secs(5),
        )
    }

    /// Each request's JSON-RPC method and its `MCP-Protocol-Version` header.
    fn seen(server: &Counting) -> Vec<(String, Option<String>)> {
        server
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| (r.method.clone(), r.protocol.clone()))
            .collect()
    }

    fn reqs(server: &Counting) -> Vec<Req> {
        server.seen.lock().unwrap().clone()
    }

    fn modern() -> Option<String> {
        Some("2026-07-28".to_string())
    }

    #[test]
    fn every_request_after_initialize_names_the_negotiated_version() {
        let dir = hx::test_dir("mcp-version-new");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::answering("2025-11-25");
        let (mut c, _) = connect_to(&server).unwrap();
        assert_eq!(c.protocol, Some("2025-11-25"));
        c.call(
            "echo",
            &json!({}),
            None,
            Duration::from_secs(5),
            &|| false,
            false,
        )
        .unwrap();
        c.ping(Duration::from_secs(5)).unwrap();
        let v = Some("2025-11-25".to_string());
        assert_eq!(
            seen(&server),
            vec![
                ("server/discover".to_string(), modern()),
                ("initialize".to_string(), None),
                ("notifications/initialized".to_string(), v.clone()),
                ("tools/list".to_string(), v.clone()),
                ("tools/call".to_string(), v.clone()),
                ("ping".to_string(), v),
            ]
        );
        // The probe's answer carried a session id too; only initialize's is kept.
        let sessions: Vec<Option<String>> = reqs(&server).into_iter().map(|r| r.session).collect();
        let s1 = Some("sess-1".to_string());
        assert_eq!(
            sessions,
            vec![None, None, s1.clone(), s1.clone(), s1.clone(), s1]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_older_server_gets_its_own_version_in_the_header() {
        let dir = hx::test_dir("mcp-version-old");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::answering("2025-03-26");
        let (mut c, tools) = connect_to(&server).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(c.protocol, Some("2025-03-26"));
        c.call(
            "echo",
            &json!({}),
            None,
            Duration::from_secs(5),
            &|| false,
            false,
        )
        .unwrap();
        let headers: Vec<Option<String>> = seen(&server).into_iter().map(|(_, v)| v).collect();
        let old = Some("2025-03-26".to_string());
        assert_eq!(headers, vec![modern(), None, old.clone(), old.clone(), old]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unknown_version_ends_the_connection_before_tools_list() {
        let dir = hx::test_dir("mcp-version-unknown");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::answering("1999-01-01");
        let err = connect_to(&server).err().unwrap();
        assert_eq!(
            err,
            "MCP server `box` answered with MCP version 1999-01-01; this client speaks 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05"
        );
        assert_eq!(
            seen(&server),
            vec![
                ("server/discover".to_string(), modern()),
                ("initialize".to_string(), None)
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn meta_version(req: &Req) -> Option<&str> {
        req.body
            .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
            .and_then(Value::as_str)
    }

    #[test]
    fn a_dropped_call_is_sent_again_only_when_the_tool_says_that_is_safe() {
        let dir = hx::test_dir("mcp-drop-retry");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let call = |retry_safe: bool| {
            let server = Counting::with(Mode::DropFirstCall);
            let (mut c, _) = connect_to(&server).unwrap();
            let out = c.call(
                "echo",
                &json!({"q": 1}),
                None,
                Duration::from_secs(5),
                &|| false,
                retry_safe,
            );
            (out, server.calls.load(Ordering::SeqCst))
        };
        let (out, calls) = call(true);
        let (text, failed, _) = out.unwrap();
        assert_eq!(text, "counted");
        assert!(!failed);
        assert_eq!(calls, 2, "a read-only or idempotent tool is sent once more");
        let (out, calls) = call(false);
        assert!(out.is_err(), "{out:?}");
        assert_eq!(calls, 1, "a tool that may change things is never resent");
    }

    #[test]
    fn a_stateless_server_gets_no_initialize_and_no_session_id() {
        let dir = hx::test_dir("mcp-stateless");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::with(Mode::Stateless);
        let (mut c, tools) = connect_to(&server).unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!((c.protocol, c.stateless), (Some("2026-07-28"), true));
        let (text, failed, _) = c
            .call(
                "echo",
                &json!({"q": 1}),
                None,
                Duration::from_secs(5),
                &|| false,
                false,
            )
            .unwrap();
        assert_eq!((text.as_str(), failed), ("counted", false));
        c.ping(Duration::from_secs(5)).unwrap();
        let seen = reqs(&server);
        // (method, MCP-Protocol-Version, Mcp-Method, Mcp-Name, Mcp-Session-Id, _meta version)
        type Row<'a> = (
            &'a str,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
        );
        let rows: Vec<Row> = seen
            .iter()
            .map(|r| {
                (
                    r.method.as_str(),
                    r.protocol.as_deref(),
                    r.mcp_method.as_deref(),
                    r.mcp_name.as_deref(),
                    r.session.as_deref(),
                    meta_version(r),
                )
            })
            .collect();
        let v = Some("2026-07-28");
        assert_eq!(
            rows,
            vec![
                ("server/discover", v, Some("server/discover"), None, None, v),
                ("tools/list", v, Some("tools/list"), None, None, v),
                ("tools/call", v, Some("tools/call"), Some("echo"), None, v),
                ("server/discover", v, Some("server/discover"), None, None, v),
            ]
        );
        let meta = &seen[2].body["params"]["_meta"];
        assert_eq!(
            meta["io.modelcontextprotocol/clientCapabilities"],
            json!({
                "elicitation": {"form": {}, "url": {}},
                "extensions": {
                    "io.modelcontextprotocol/ui": {
                        "mimeTypes": ["text/html;profile=mcp-app"]
                    },
                    "io.modelcontextprotocol/tasks": {}
                }
            })
        );
        assert_eq!(
            meta["io.modelcontextprotocol/clientInfo"]["name"],
            "GrokHub"
        );
        assert_eq!(seen[2].body["params"]["arguments"], json!({"q": 1}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tools_come_back_sorted_with_their_ttl_and_relist_asks_again() {
        let dir = hx::test_dir("mcp-sorted-ttl");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::with(Mode::StatelessTools(json!([
            {"name": "zeta", "inputSchema": {"type": "object"}},
            {"name": "alpha", "inputSchema": {"type": "object"}}
        ])));
        let (mut c, tools) = connect_to(&server).unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "echo", "zeta"]);
        assert_eq!(c.list_ttl, Some(Duration::from_secs(60)));
        let before = server.requests.load(Ordering::SeqCst);
        let again = relist(&mut c, Duration::from_secs(5)).unwrap();
        assert_eq!(again.len(), 3);
        assert!(server.requests.load(Ordering::SeqCst) > before);
    }

    #[test]
    fn x_mcp_header_values_ride_as_param_headers_and_a_bad_tool_is_left_out() {
        let dir = hx::test_dir("mcp-param-headers");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::with(Mode::StatelessTools(json!([
            {"name": "execute_sql", "inputSchema": {"type": "object", "properties": {
                "region": {"type": "string", "x-mcp-header": "Region"},
                "query": {"type": "string"}
            }}},
            {"name": "bad", "inputSchema": {"type": "object", "properties": {
                "tags": {"type": "array", "items": {"type": "string", "x-mcp-header": "Tag"}}
            }}}
        ])));
        let (mut c, tools) = connect_to(&server).unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["echo", "execute_sql"]);
        c.call(
            "execute_sql",
            &json!({"region": "us-west1", "query": "SELECT * FROM users"}),
            None,
            Duration::from_secs(5),
            &|| false,
            false,
        )
        .unwrap();
        c.call(
            "execute_sql",
            &json!({"region": "Zürich"}),
            None,
            Duration::from_secs(5),
            &|| false,
            false,
        )
        .unwrap();
        c.call(
            "echo",
            &json!({"region": "x"}),
            None,
            Duration::from_secs(5),
            &|| false,
            false,
        )
        .unwrap();
        let params: Vec<Vec<(String, String)>> = reqs(&server)
            .into_iter()
            .filter(|r| r.method == "tools/call")
            .map(|r| r.params)
            .collect();
        assert_eq!(
            params,
            vec![
                vec![("mcp-param-region".to_string(), "us-west1".to_string())],
                vec![(
                    "mcp-param-region".to_string(),
                    "=?base64?WsO8cmljaA==?=".to_string()
                )],
                vec![],
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_input_required_result_is_answered_and_sent_again_with_the_request_state() {
        let dir = hx::test_dir("mcp-mrtr");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::with(Mode::Stateless);
        let (mut c, _) = connect_to(&server).unwrap();
        // No elicit card on this thread: the question is declined, as unattended.
        let (text, _, _) = c
            .call(
                "echo",
                &json!({"ask": true}),
                None,
                Duration::from_secs(5),
                &|| false,
                false,
            )
            .unwrap();
        assert_eq!(text, "counted");
        let calls: Vec<Value> = reqs(&server)
            .into_iter()
            .filter(|r| r.method == "tools/call")
            .map(|r| r.body)
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["params"].get("inputResponses"), None);
        assert_eq!(
            calls[1]["params"]["inputResponses"],
            json!({"note": {"action": "decline"}})
        );
        assert_eq!(calls[1]["params"]["requestState"], "rs-1");
        assert_eq!(calls[1]["params"]["arguments"], json!({"ask": true}));
        assert_ne!(calls[0]["id"], calls[1]["id"], "a retry is a new request");
        let err = c
            .call(
                "echo",
                &json!({"odd": 1}),
                None,
                Duration::from_secs(5),
                &|| false,
                false,
            )
            .unwrap_err();
        assert_eq!(err, "MCP server `box` sent a result of type partial");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_that_answers_neither_fails_after_one_initialize() {
        let dir = hx::test_dir("mcp-neither");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::with(Mode::Refuse(404, "not here"));
        let err = connect_to(&server).err().unwrap();
        assert_eq!(err, "MCP server `box` stopped: HTTP 404: not here");
        let methods: Vec<String> = seen(&server).into_iter().map(|(m, _)| m).collect();
        assert_eq!(methods, vec!["server/discover", "initialize"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_401_on_the_probe_asks_for_sign_in_instead_of_falling_back() {
        let dir = hx::test_dir("mcp-probe-401");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let server = Counting::with(Mode::Refuse(401, ""));
        let err = connect_to(&server).err().unwrap();
        assert_eq!(err, "MCP server `box` stopped: HTTP 401");
        assert!(is_unauthorized(&err));
        let methods: Vec<String> = seen(&server).into_iter().map(|(m, _)| m).collect();
        assert_eq!(methods, vec!["server/discover"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_modern_error_on_the_probe_never_falls_back_to_initialize() {
        let dir = hx::test_dir("mcp-probe-modern");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let unsupported = Counting::with(Mode::Refuse(
            400,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":["2027-03-01"],"requested":"2026-07-28"}}}"#,
        ));
        assert_eq!(
            connect_to(&unsupported).err().unwrap(),
            "MCP server `box` speaks MCP versions 2027-03-01; this client speaks 2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05"
        );
        let mismatch = Counting::with(Mode::Refuse(
            400,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32020,"message":"Header mismatch"}}"#,
        ));
        assert_eq!(
            connect_to(&mismatch).err().unwrap(),
            "MCP server `box` refused the request: Header mismatch (-32020)"
        );
        for server in [&unsupported, &mismatch] {
            let methods: Vec<String> = seen(server).into_iter().map(|(m, _)| m).collect();
            assert_eq!(methods, vec!["server/discover"]);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn oversize_json_response_fails_instead_of_unbounded_read() {
        let dir = hx::test_dir("mcp-oversize-json");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let _ = read_req(&sock);
                let len = super::super::stdio::MESSAGE_CAP + 128;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
                );
                let _ = sock.write_all(hdr.as_bytes());
                let chunk = vec![b'x'; 64 * 1024];
                let mut sent = 0;
                while sent < len {
                    let n = (len - sent).min(chunk.len());
                    if sock.write_all(&chunk[..n]).is_err() {
                        break;
                    }
                    sent += n;
                }
            }
        });
        let a = agent(Duration::from_secs(5));
        let url = format!("http://mcp.example.test:{port}/mcp");
        let res = post_value(
            &a,
            &url,
            &BTreeMap::new(),
            &[],
            &json!({"jsonrpc": "2.0", "id": 1, "method": "ping", "params": {}}),
            Duration::from_secs(5),
        );
        let _ = server.join();
        let msg = match res {
            Ok(_) => panic!("expected oversize error"),
            Err(PostErr::Transport(m)) => m,
            Err(PostErr::Status(code, b)) => panic!("unexpected status {code}: {b}"),
        };
        assert_eq!(msg, "message too large");
        let _ = std::fs::remove_dir_all(dir);
    }
}
