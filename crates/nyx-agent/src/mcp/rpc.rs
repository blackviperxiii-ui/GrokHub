//! JSON-RPC 2.0 messages for one MCP connection. Newline-delimited on the wire.
//!
//! Two eras: the session era opens with `initialize` ([`negotiate`]); the
//! stateless era (2026-07-28) has no handshake and every request carries its
//! version and capabilities in `_meta` ([`with_meta`]). [`pick_era`] reads the
//! server's answer to the `server/discover` probe.

use serde_json::{json, Value};

/// MCP revisions of the session era (an `initialize` handshake opens each
/// session), newest first. `initialize` asks for the first; the server's
/// answer must be one of these ([`negotiate`]).
pub(crate) const SESSION_VERSIONS: [&str; 4] =
    ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The session-era revision `initialize` asks for.
pub(crate) const LATEST: &str = SESSION_VERSIONS[0];

/// MCP revisions of the stateless era (no `initialize`; the version rides in
/// every request's `_meta`), newest first. The probe asks for the first.
pub(crate) const STATELESS_VERSIONS: [&str; 1] = ["2026-07-28"];

/// The stateless revision `server/discover` asks for.
pub(crate) const STATELESS: &str = STATELESS_VERSIONS[0];

/// Which handshake a server takes. Kept for the life of the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Era {
    /// No handshake; send this version in every request's `_meta`.
    Stateless(&'static str),
    /// Open with `initialize`, then [`negotiate`].
    Session,
}

/// The modern errors the spec reserves (-32020..=-32022). Any of them proves a
/// stateless-era server; every other error is a session-era server's.
const HEADER_MISMATCH: i64 = -32020;
const MISSING_CAPABILITY: i64 = -32021;
const UNSUPPORTED_VERSION: i64 = -32022;

/// The era from the server's reply to `server/discover` (`None`: no JSON-RPC
/// reply at all, such as a timeout or an empty or non-JSON body). A
/// `DiscoverResult` or a reserved modern error means stateless; anything
/// else means session era, never keyed to one error code (stdio and
/// Streamable HTTP "Backward Compatibility", MCP 2026-07-28).
pub(crate) fn pick_era(server: &str, reply: Option<&Value>) -> Result<Era, String> {
    let Some(reply) = reply else {
        return Ok(Era::Session);
    };
    if let Some(result) = reply.get("result") {
        return match result.get("supportedVersions").and_then(Value::as_array) {
            Some(listed) => choose(server, listed),
            None => Ok(Era::Session),
        };
    }
    let Some(err) = reply.get("error") else {
        return Ok(Era::Session);
    };
    match err.get("code").and_then(Value::as_i64) {
        Some(UNSUPPORTED_VERSION) => {
            let listed = err
                .pointer("/data/supported")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            choose(server, &listed)
        }
        Some(HEADER_MISMATCH | MISSING_CAPABILITY) => Err(format!(
            "MCP server `{server}` refused the request: {}",
            rpc_error(reply)
                .map(|e| one_line(&e, 200))
                .unwrap_or_default()
        )),
        _ => Ok(Era::Session),
    }
}

/// The newest revision this client and the server's list share, stateless first.
fn choose(server: &str, listed: &[Value]) -> Result<Era, String> {
    let listed: Vec<&str> = listed.iter().filter_map(Value::as_str).collect();
    if let Some(version) = STATELESS_VERSIONS.iter().find(|v| listed.contains(v)) {
        return Ok(Era::Stateless(version));
    }
    if SESSION_VERSIONS.iter().any(|v| listed.contains(v)) {
        return Ok(Era::Session);
    }
    let shown: Vec<String> = listed.iter().take(6).map(|v| one_line(v, 40)).collect();
    let shown = if shown.is_empty() {
        "none".to_string()
    } else {
        shown.join(", ")
    };
    Err(format!(
        "MCP server `{server}` speaks MCP versions {shown}; this client speaks {}, {}",
        STATELESS_VERSIONS.join(", "),
        SESSION_VERSIONS.join(", ")
    ))
}

/// The revision for this session, from the server's `initialize` result.
/// The server answers the version asked for or another it speaks; an answer
/// outside [`SESSION_VERSIONS`] (or none) ends the connection.
pub(crate) fn negotiate(server: &str, init: &Value) -> Result<&'static str, String> {
    let answer = init
        .get("protocolVersion")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if answer.is_empty() {
        return Err(format!(
            "MCP server `{server}` did not say which MCP version it speaks"
        ));
    }
    SESSION_VERSIONS
        .iter()
        .copied()
        .find(|known| *known == answer)
        .ok_or_else(|| {
            let shown: String = answer
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect();
            format!(
                "MCP server `{server}` answered with MCP version {shown}; this client speaks {}",
                SESSION_VERSIONS.join(", ")
            )
        })
}

pub(crate) fn request(id: u64, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
}

pub(crate) fn notification(method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
}

pub(crate) fn id_matches(msg: &Value, id: u64) -> bool {
    msg.get("method").is_none()
        && msg.get("id").and_then(|item| {
            item.as_u64()
                .or_else(|| item.as_i64().and_then(|n| u64::try_from(n).ok()))
        }) == Some(id)
}

pub(crate) fn rpc_error(msg: &Value) -> Option<String> {
    let err = msg.get("error")?;
    let message = err
        .get("message")
        .and_then(|item| item.as_str())
        .unwrap_or("MCP error");
    let code = err.get("code").and_then(|item| item.as_i64());
    Some(match code {
        Some(code) => format!("{message} ({code})"),
        None => message.to_string(),
    })
}

/// The result in a reply. An error reply fails this request only, so `lost`
/// stays as it was unless the reply says the connection itself is wrong.
pub(crate) fn take_result(msg: &Value, lost: &mut bool) -> Result<Value, String> {
    if let Some(err) = rpc_error(msg) {
        *lost |= needs_reconnect(msg);
        return Err(err);
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}

/// A new handshake may settle this error reply.
pub(crate) fn needs_reconnect(msg: &Value) -> bool {
    msg.pointer("/error/code").and_then(Value::as_i64) == Some(UNSUPPORTED_VERSION)
}

/// The model's text for a `tools/call` result, and whether it is a tool error
/// (`isError`). Text blocks come first; a `resource_link` becomes one line;
/// other blocks (image, audio, embedded resource) stay a `[kind]` marker.
/// `structuredContent` adds one compact JSON line unless a text block already
/// carries the same JSON (the spec's backwards-compatible copy).
pub(crate) fn tool_output(result: &Value) -> (String, bool) {
    let failed = result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut text = String::new();
    let mut texts: Vec<&str> = Vec::new();
    if let Some(items) = result.get("content").and_then(|v| v.as_array()) {
        for item in items {
            match item.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "" => {}
                "text" => {
                    if let Some(piece) = item.get("text").and_then(|v| v.as_str()) {
                        texts.push(piece);
                        push(&mut text, piece);
                    }
                }
                "resource_link" => push(&mut text, &resource_link_line(item)),
                kind => push(&mut text, &format!("[{kind}]")),
            }
        }
    }
    if let Some(structured) = result.get("structuredContent").filter(|v| !v.is_null()) {
        let copied = texts.iter().any(|piece| {
            serde_json::from_str::<Value>(piece.trim()).is_ok_and(|parsed| &parsed == structured)
        });
        if !copied {
            push(&mut text, &format!("structuredContent: {structured}"));
        }
    }
    if text.is_empty() {
        if let Some(obj) = result.as_object() {
            if obj.len() == 1 && obj.contains_key("content") {
                text = "(empty)".into();
            } else if !obj.is_empty() {
                text = result.to_string();
            }
        }
    }
    (text, failed)
}

/// The longest tool answer the model sees, in characters.
const ANSWER_CAP: usize = 40_000;

/// `text` cut to [`ANSWER_CAP`]. It runs after every check that reads the
/// whole answer, such as the attached browser's page check.
pub(crate) fn clip(mut text: String) -> String {
    if text.chars().count() > ANSWER_CAP {
        text = text.chars().take(ANSWER_CAP).collect();
        text.push_str("\n…");
    }
    text
}

fn push(text: &mut String, piece: &str) {
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(piece);
}

/// `[resource_link] Title (name) <uri> (mime): description` on one line.
fn resource_link_line(item: &Value) -> String {
    let field = |key: &str, max: usize| {
        item.get(key)
            .and_then(Value::as_str)
            .map(|v| one_line(v, max))
            .filter(|v| !v.is_empty())
    };
    let name = field("name", 200);
    let title = field("title", 200);
    let mut line = "[resource_link]".to_string();
    match (title, name) {
        (Some(title), Some(name)) if title != name => line.push_str(&format!(" {title} ({name})")),
        (Some(label), _) | (None, Some(label)) => line.push_str(&format!(" {label}")),
        (None, None) => {}
    }
    if let Some(uri) = field("uri", 2048) {
        line.push_str(&format!(" <{uri}>"));
    }
    if let Some(mime) = field("mimeType", 100) {
        line.push_str(&format!(" ({mime})"));
    }
    if let Some(description) = field("description", 500) {
        line.push_str(&format!(": {description}"));
    }
    line
}

/// Trimmed, control characters (newlines too) turned to spaces, at most `max` chars.
pub(crate) fn one_line(text: &str, max: usize) -> String {
    text.trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

/// At most this many icons per tool.
const MAX_ICONS: usize = 4;
/// Longest icon `src` kept: an https URL or a `data:image/` URI.
const MAX_ICON_SRC: usize = 64 * 1024;
/// Largest `outputSchema` kept, serialized.
const MAX_OUTPUT_SCHEMA: usize = 16 * 1024;

/// How long a `tools/list` result may be reused (`ttlMs`, MCP 2026-07-28).
/// Clamped to at least [`MIN_LIST_TTL`] so a tiny value can't turn into a
/// re-list on every step. `None` when the server gave none: keep the list.
pub(crate) fn list_ttl(result: &Value) -> Option<std::time::Duration> {
    let ms = result.get("ttlMs").and_then(Value::as_u64)?;
    Some(std::time::Duration::from_millis(ms).max(MIN_LIST_TTL))
}

/// The shortest reuse window honored for a listed `ttlMs`.
pub(crate) const MIN_LIST_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// A server's tools by name, whatever order it sent: the same catalog always
/// gives the same tool list, so the prompt cache keeps matching.
pub(crate) fn sort_tools(tools: &mut [RawTool]) {
    tools.sort_by(|a, b| a.name.cmp(&b.name));
}

pub(crate) fn parse_tools(result: &Value) -> (Vec<RawTool>, Option<String>) {
    let mut tools = Vec::new();
    if let Some(items) = result.get("tools").and_then(|v| v.as_array()) {
        for item in items {
            let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            if name.trim().is_empty() {
                continue;
            }
            let description = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let input_schema = item
                .get("inputSchema")
                .or_else(|| item.get("input_schema"))
                .cloned()
                .filter(|v| v.is_object())
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            let annotations = item.get("annotations");
            // Display name: `title`, then `annotations.title` (the spec's order).
            let title = [item.get("title"), annotations.and_then(|a| a.get("title"))]
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|t| one_line(t, 200))
                .find(|t| !t.is_empty());
            let output_schema = item
                .get("outputSchema")
                .filter(|v| v.is_object() && v.to_string().len() <= MAX_OUTPUT_SCHEMA)
                .cloned();
            tools.push(RawTool {
                name: name.to_string(),
                title,
                description,
                input_schema,
                output_schema,
                hints: parse_hints(item),
                icons: parse_icons(item.get("icons")),
                ui: super::apps::parse_ui_meta(item),
            });
        }
    }
    let cursor = result
        .get("nextCursor")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (tools, cursor)
}

fn parse_hints(item: &Value) -> ToolHints {
    let hint = |key: &str| {
        item.get("annotations")
            .and_then(|a| a.get(key))
            .and_then(Value::as_bool)
    };
    ToolHints {
        // Older servers put `readOnlyHint` on the tool itself.
        read_only: hint("readOnlyHint")
            .or_else(|| item.get("readOnlyHint").and_then(Value::as_bool)),
        destructive: hint("destructiveHint"),
        idempotent: hint("idempotentHint"),
        open_world: hint("openWorldHint"),
    }
}

/// Icons with an `https:` or `data:image/` source, at most [`MAX_ICONS`].
fn parse_icons(icons: Option<&Value>) -> Vec<ToolIcon> {
    let Some(items) = icons.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|icon| {
            let src = icon.get("src")?.as_str()?.trim();
            let lower = src.get(..11).unwrap_or(src).to_ascii_lowercase();
            let allowed = lower.starts_with("https://") || lower.starts_with("data:image/");
            if !allowed
                || src.len() > MAX_ICON_SRC
                || src.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return None;
            }
            let mime_type = icon
                .get("mimeType")
                .and_then(Value::as_str)
                .map(|m| one_line(m, 100))
                .filter(|m| !m.is_empty());
            let sizes = icon
                .get("sizes")
                .and_then(Value::as_array)
                .map(|sizes| {
                    sizes
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| one_line(s, 20))
                        .filter(|s| !s.is_empty())
                        .take(8)
                        .collect()
                })
                .unwrap_or_default();
            Some(ToolIcon {
                src: src.to_string(),
                mime_type,
                sizes,
            })
        })
        .take(MAX_ICONS)
        .collect()
}

#[derive(Debug, Clone)]
pub(crate) struct RawTool {
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub hints: ToolHints,
    pub icons: Vec<ToolIcon>,
    /// `_meta.ui` when this tool hosts an MCP App view.
    pub ui: Option<super::apps::UiMeta>,
}

/// A tool's `annotations` hints, as the server set them. `None` means the
/// server did not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolHints {
    pub read_only: Option<bool>,
    pub destructive: Option<bool>,
    pub idempotent: Option<bool>,
    pub open_world: Option<bool>,
}

impl ToolHints {
    /// The server said `destructiveHint: true`. An absent hint is not
    /// destructive here, though the spec's default is true.
    pub fn is_destructive(&self) -> bool {
        self.destructive == Some(true)
    }

    /// The server said `readOnlyHint: true`.
    pub fn says_read_only(&self) -> bool {
        self.read_only == Some(true)
    }

    /// The tool only reads, so it runs in every phase. The server's
    /// `readOnlyHint` decides, never over `destructiveHint: true`. A server
    /// that sent no `readOnlyHint` leaves it to the tool's own name: a read
    /// verb first, after the server's own prefix. Anything else is a write.
    pub fn reads_only(&self, server: &str, raw: &str) -> bool {
        if self.is_destructive() {
            return false;
        }
        self.read_only.unwrap_or_else(|| read_verb(server, raw))
    }
}

const READ_VERBS: [&str; 10] = [
    "search", "fetch", "get", "list", "read", "query", "find", "describe", "view", "retrieve",
];

/// `notion-get-enabled-skills` on server `notion` and `get_me` start with a
/// read verb; `notion-update-page` and `delete_file` do not.
fn read_verb(server: &str, raw: &str) -> bool {
    let name = raw.to_ascii_lowercase();
    let mut words = name.split(['-', '_']);
    let first = words.next().unwrap_or_default();
    let verb = if first == server.to_ascii_lowercase() {
        words.next().unwrap_or_default()
    } else {
        first
    };
    READ_VERBS.contains(&verb)
}

/// A tool icon from `tools/list`: `src` is an `https:` URL or a `data:image/` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolIcon {
    pub src: String,
    pub mime_type: Option<String>,
    pub sizes: Vec<String>,
}

fn client_capabilities() -> Value {
    json!({
        "elicitation": { "form": {}, "url": {} },
        "extensions": {
            (super::apps::EXTENSION): super::apps::client_capability()
        }
    })
}

/// Session-era `initialize` keeps [`client_capabilities`]. Stateless
/// 2026-07-28 and later also declare the tasks extension.
fn capabilities_for(version: &str) -> Value {
    let mut caps = client_capabilities();
    if STATELESS_VERSIONS.contains(&version) {
        if let Some(ext) = caps.get_mut("extensions").and_then(Value::as_object_mut) {
            ext.insert(super::tasks::EXTENSION.into(), json!({}));
        }
    }
    caps
}

fn client_info() -> Value {
    json!({ "name": "GrokHub", "version": env!("CARGO_PKG_VERSION") })
}

pub(crate) fn initialize_params() -> Value {
    json!({
        "protocolVersion": LATEST,
        "capabilities": client_capabilities(),
        "clientInfo": client_info()
    })
}

/// The `_meta` field that carries an idempotency key on `tools/call`.
pub(crate) const IDEMPOTENCY_META: &str = "idempotency-key";

/// `params` with `key` in its `_meta`, so a server (or a proxy in front of
/// it) that honors idempotency keys runs a resent call once. `None` leaves
/// `params` as it is.
pub(crate) fn with_key(params: Value, key: Option<&str>) -> Value {
    with_meta_field(params, IDEMPOTENCY_META, key)
}

/// `params` with one string under `_meta`; unchanged when there is none.
pub(crate) fn with_meta_field(params: Value, field: &str, value: Option<&str>) -> Value {
    let Some(value) = value else {
        return params;
    };
    let mut params = match params {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let meta = params.entry("_meta").or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    if let Some(meta) = meta.as_object_mut() {
        meta.insert(field.into(), json!(value));
    }
    Value::Object(params)
}

/// `params` with the stateless era's per-request `_meta`: the version, the
/// client's capabilities (required) and its name (recommended). Keys the
/// caller already put in `_meta` stay.
pub(crate) fn with_meta(params: Value, version: &str) -> Value {
    let mut params = match params {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let meta = params.entry("_meta").or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    if let Some(meta) = meta.as_object_mut() {
        meta.insert(
            "io.modelcontextprotocol/protocolVersion".into(),
            json!(version),
        );
        meta.insert(
            "io.modelcontextprotocol/clientCapabilities".into(),
            capabilities_for(version),
        );
        meta.insert("io.modelcontextprotocol/clientInfo".into(), client_info());
    }
    Value::Object(params)
}

/// A stateless-era result that must be final: `resultType` absent (older
/// servers) or `"complete"`.
pub(crate) fn complete(server: &str, result: Value) -> Result<Value, String> {
    match result.get("resultType").and_then(Value::as_str) {
        None | Some("complete") => Ok(result),
        Some(other) => Err(format!(
            "MCP server `{server}` sent a result of type {}",
            one_line(other, 40)
        )),
    }
}

/// How long a `tasks/cancel` sent on a stop waits for the server's answer.
const CANCEL_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

fn never() -> bool {
    false
}

/// The wait and stop one request of a tool call's exchange gets. A stop
/// sends `tasks/cancel` for every open task ([`super::tasks`]), so that
/// request must reach the server: the stop does not cut it off (on stdio it
/// would kill the server first), and a short wait bounds it instead.
pub(crate) fn wait_of<'a>(
    method: &str,
    timeout: std::time::Duration,
    stop: &'a dyn Fn() -> bool,
) -> (std::time::Duration, &'a dyn Fn() -> bool) {
    if method == "tasks/cancel" {
        (timeout.min(CANCEL_WAIT), &never)
    } else {
        (timeout, stop)
    }
}

/// Rounds of server questions (`input_required`) one `tools/call` may take.
pub(crate) const MAX_INPUT_ROUNDS: usize = 4;

/// One stateless-era `tools/call`. `send` posts the params (the transport adds
/// `_meta`) and gives back the result. An `input_required` result is answered
/// on the elicit card and the call is sent again with `inputResponses` and the
/// server's `requestState` (Multi Round-Trip Requests), at most
/// [`MAX_INPUT_ROUNDS`] times. Transports that also need the raw result use
/// [`call_tool_raw`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn call_tool(
    server: &str,
    name: &str,
    args: &Value,
    stop: &dyn Fn() -> bool,
    send: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<(String, bool), String> {
    let (text, failed, _) = call_tool_raw(server, "", name, args, stop, send)?;
    Ok((text, failed))
}

/// Like [`call_tool`], and also the raw `CallToolResult` (for MCP Apps hosts).
/// `session` is the chat the task id is bound to. A `resultType` of `"task"`
/// is polled to the final tool result.
pub(crate) fn call_tool_raw(
    server: &str,
    session: &str,
    name: &str,
    args: &Value,
    stop: &dyn Fn() -> bool,
    send: &mut dyn FnMut(&str, Value) -> Result<Value, String>,
) -> Result<(String, bool, Value), String> {
    let base = json!({"name": name, "arguments": args});
    let mut params = base.clone();
    for _ in 0..=MAX_INPUT_ROUNDS {
        let result = send("tools/call", params)?;
        match result.get("resultType").and_then(Value::as_str) {
            Some("input_required") => {
                params = base.clone();
                let (responses, state) = input_round(server, &result)?;
                if let Some(responses) = responses {
                    params["inputResponses"] = responses;
                }
                if let Some(state) = state {
                    params["requestState"] = json!(state);
                }
            }
            Some("task") => {
                let raw = super::tasks::await_task(session, server, &result, stop, send)?;
                let (text, failed) = tool_output(&raw);
                return Ok((text, failed, raw));
            }
            _ => {
                let raw = complete(server, result)?;
                let (text, failed) = tool_output(&raw);
                return Ok((text, failed, raw));
            }
        }
    }
    Err(format!(
        "MCP server `{server}` kept asking for more input; stopped after {MAX_INPUT_ROUNDS} answers"
    ))
}

/// Answers for one `InputRequiredResult`: each `elicitation/create` goes to the
/// elicit card; the client offers no sampling or roots, so asking for them is
/// an error. `requestState` comes back exactly as sent.
fn input_round(server: &str, result: &Value) -> Result<(Option<Value>, Option<String>), String> {
    let state = result
        .get("requestState")
        .and_then(Value::as_str)
        .map(str::to_string);
    let asks = result.get("inputRequests").and_then(Value::as_object);
    if asks.is_none() && state.is_none() {
        return Err(format!(
            "MCP server `{server}` asked for more input without saying what"
        ));
    }
    let Some(asks) = asks else {
        return Ok((None, state));
    };
    let mut responses = serde_json::Map::new();
    for (key, ask) in asks {
        let method = ask.get("method").and_then(Value::as_str).unwrap_or("");
        if method != "elicitation/create" {
            return Err(format!(
                "MCP server `{server}` asked for {}, which this client does not offer",
                one_line(method, 60)
            ));
        }
        let params = ask.get("params").cloned().unwrap_or_else(|| json!({}));
        responses.insert(
            key.clone(),
            super::elicit::answer_input(server, key, &params),
        );
    }
    Ok((Some(Value::Object(responses)), state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listed_ttl_is_read_and_never_shorter_than_the_floor() {
        assert_eq!(list_ttl(&json!({"tools": []})), None);
        assert_eq!(
            list_ttl(&json!({"ttlMs": 120_000})),
            Some(std::time::Duration::from_secs(120))
        );
        assert_eq!(list_ttl(&json!({"ttlMs": 5})), Some(MIN_LIST_TTL));
        assert_eq!(list_ttl(&json!({"ttlMs": "soon"})), None);
    }

    fn answer(version: &str) -> Value {
        json!({"protocolVersion": version, "capabilities": {}, "serverInfo": {"name": "s", "version": "0"}})
    }

    #[test]
    fn initialize_asks_for_the_newest_and_accepts_every_session_version() {
        assert_eq!(initialize_params()["protocolVersion"], "2025-11-25");
        assert!(initialize_params()["capabilities"]["extensions"]
            .get("io.modelcontextprotocol/tasks")
            .is_none());
        assert_eq!(negotiate("box", &answer("2025-11-25")), Ok("2025-11-25"));
        assert_eq!(negotiate("box", &answer("2025-06-18")), Ok("2025-06-18"));
        assert_eq!(negotiate("box", &answer("2025-03-26")), Ok("2025-03-26"));
        assert_eq!(negotiate("box", &answer("2024-11-05")), Ok("2024-11-05"));
    }

    #[test]
    fn an_unknown_or_missing_version_is_a_clear_error() {
        assert_eq!(
            negotiate("box", &answer("2026-07-28")),
            Err("MCP server `box` answered with MCP version 2026-07-28; this client speaks 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05".to_string())
        );
        assert_eq!(
            negotiate("box", &answer("1.0\n\u{1b}[31m")),
            Err("MCP server `box` answered with MCP version 1.0[31m; this client speaks 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05".to_string())
        );
        assert_eq!(
            negotiate("box", &json!({"capabilities": {}})),
            Err("MCP server `box` did not say which MCP version it speaks".to_string())
        );
        assert_eq!(
            negotiate("box", &json!({"protocolVersion": 20251125})),
            Err("MCP server `box` did not say which MCP version it speaks".to_string())
        );
    }

    fn err(code: i64, data: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": 1, "error": {"code": code, "message": "nope", "data": data}})
    }

    #[test]
    fn pick_era_reads_the_discover_probe_like_the_spec_says() {
        let discover = |versions: Value| json!({"jsonrpc": "2.0", "id": 1, "result": {"resultType": "complete", "supportedVersions": versions, "capabilities": {}}});
        let era = |reply: Option<Value>| pick_era("box", reply.as_ref());
        // A DiscoverResult: stateless when it lists 2026-07-28.
        assert_eq!(
            era(Some(discover(json!(["2026-07-28"])))),
            Ok(Era::Stateless("2026-07-28"))
        );
        assert_eq!(
            era(Some(discover(json!(["2025-11-25", "2026-07-28"])))),
            Ok(Era::Stateless("2026-07-28"))
        );
        // Lists only session versions: initialize.
        assert_eq!(era(Some(discover(json!(["2025-11-25"])))), Ok(Era::Session));
        // UnsupportedProtocolVersion is modern: use its list, never blind fallback.
        assert_eq!(
            era(Some(err(
                -32022,
                json!({"supported": ["2026-07-28"], "requested": "x"})
            ))),
            Ok(Era::Stateless("2026-07-28"))
        );
        assert_eq!(
            era(Some(err(
                -32022,
                json!({"supported": ["2027-01-01", "2025-06-18"]})
            ))),
            Ok(Era::Session)
        );
        assert_eq!(
            era(Some(err(-32022, json!({"supported": ["2027-01-01"]})))),
            Err("MCP server `box` speaks MCP versions 2027-01-01; this client speaks 2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05".to_string())
        );
        assert_eq!(
            era(Some(err(-32022, json!(null)))),
            Err("MCP server `box` speaks MCP versions none; this client speaks 2026-07-28, 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05".to_string())
        );
        assert_eq!(
            era(Some(err(
                -32021,
                json!({"requiredCapabilities": {"sampling": {}}})
            ))),
            Err("MCP server `box` refused the request: nope (-32021)".to_string())
        );
        assert_eq!(
            era(Some(err(-32020, json!(null)))),
            Err("MCP server `box` refused the request: nope (-32020)".to_string())
        );
        // Anything else is a session-era server, whatever the code.
        for code in [-32601, -32602, -32600, -32000, -32002, 1] {
            assert_eq!(
                era(Some(err(code, json!(null)))),
                Ok(Era::Session),
                "{code}"
            );
        }
        assert_eq!(
            era(Some(json!({"jsonrpc": "2.0", "id": 1, "result": {}}))),
            Ok(Era::Session)
        );
        assert_eq!(
            era(Some(json!({"jsonrpc": "2.0", "id": 1}))),
            Ok(Era::Session)
        );
        assert_eq!(era(None), Ok(Era::Session));
    }

    #[test]
    fn a_key_rides_in_meta_and_survives_the_per_request_fields() {
        let keyed = with_key(json!({"name": "send", "arguments": {}}), Some("k1"));
        assert_eq!(keyed["_meta"][IDEMPOTENCY_META], "k1");
        let both = with_meta(keyed, "2026-07-28");
        assert_eq!(both["_meta"][IDEMPOTENCY_META], "k1");
        assert_eq!(
            both["_meta"]["io.modelcontextprotocol/protocolVersion"],
            "2026-07-28"
        );
        let plain = json!({"name": "read", "arguments": {}});
        assert_eq!(with_key(plain.clone(), None), plain);
    }

    #[test]
    fn with_meta_adds_the_per_request_fields_and_keeps_the_rest() {
        let params = with_meta(
            json!({"name": "echo", "_meta": {"progressToken": 7, "io.modelcontextprotocol/protocolVersion": "old"}}),
            "2026-07-28",
        );
        assert_eq!(
            params,
            json!({
                "name": "echo",
                "_meta": {
                    "progressToken": 7,
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientCapabilities": {
                        "elicitation": {"form": {}, "url": {}},
                        "extensions": {
                            "io.modelcontextprotocol/ui": {
                                "mimeTypes": ["text/html;profile=mcp-app"]
                            },
                            "io.modelcontextprotocol/tasks": {}
                        }
                    },
                    "io.modelcontextprotocol/clientInfo": {"name": "GrokHub", "version": env!("CARGO_PKG_VERSION")}
                }
            })
        );
        assert_eq!(
            with_meta(Value::Null, "2026-07-28")["_meta"]
                ["io.modelcontextprotocol/protocolVersion"],
            "2026-07-28"
        );
    }

    #[test]
    fn call_tool_answers_input_required_and_stops_a_server_that_keeps_asking() {
        let ask = json!({
            "resultType": "input_required",
            "inputRequests": {"note": {"method": "elicitation/create", "params": {"message": "Need a value"}}},
            "requestState": "rs-1"
        });
        let mut sent = Vec::new();
        let done = call_tool(
            "box",
            "echo",
            &json!({"a": 1}),
            &|| false,
            &mut |_method, params| {
                sent.push(params);
                Ok(if sent.len() == 1 {
                    ask.clone()
                } else {
                    json!({"resultType": "complete", "content": [{"type": "text", "text": "ok"}]})
                })
            },
        );
        assert_eq!(done, Ok(("ok".to_string(), false)));
        assert_eq!(
            sent,
            vec![
                json!({"name": "echo", "arguments": {"a": 1}}),
                json!({"name": "echo", "arguments": {"a": 1}, "inputResponses": {"note": {"action": "decline"}}, "requestState": "rs-1"}),
            ]
        );

        let mut rounds = 0;
        let looped = call_tool("box", "echo", &json!({}), &|| false, &mut |_method, _| {
            rounds += 1;
            Ok(json!({"resultType": "input_required", "requestState": "again"}))
        });
        assert_eq!(
            looped,
            Err("MCP server `box` kept asking for more input; stopped after 4 answers".to_string())
        );
        assert_eq!(rounds, MAX_INPUT_ROUNDS + 1);

        let sampling = call_tool("box", "echo", &json!({}), &|| false, &mut |_method, _| {
            Ok(
                json!({"resultType": "input_required", "inputRequests": {"q": {"method": "sampling/createMessage"}}}),
            )
        });
        assert_eq!(
            sampling,
            Err("MCP server `box` asked for sampling/createMessage, which this client does not offer".to_string())
        );
        let empty = call_tool("box", "echo", &json!({}), &|| false, &mut |_method, _| {
            Ok(json!({"resultType": "input_required"}))
        });
        assert_eq!(
            empty,
            Err("MCP server `box` asked for more input without saying what".to_string())
        );
        // Older servers leave resultType out: complete.
        let old = call_tool("box", "echo", &json!({}), &|| false, &mut |_method, _| {
            Ok(json!({"content": [{"type": "text", "text": "old"}], "isError": true}))
        });
        assert_eq!(old, Ok(("old".to_string(), true)));
    }

    #[test]
    fn tools_list_keeps_title_output_schema_annotations_and_safe_icons() {
        let big = format!("data:image/png;base64,{}", "A".repeat(MAX_ICON_SRC));
        let (tools, cursor) = parse_tools(&json!({
            "tools": [
                {
                    "name": "get_weather",
                    "title": "Weather Information Provider",
                    "description": "Get current weather",
                    "inputSchema": {"type": "object", "properties": {"location": {"type": "string"}}},
                    "outputSchema": {"type": "object", "properties": {"temperature": {"type": "number"}}},
                    "annotations": {
                        "title": "Ignored when title is set",
                        "readOnlyHint": false,
                        "destructiveHint": true,
                        "idempotentHint": true,
                        "openWorldHint": false
                    },
                    "icons": [
                        {"src": "https://example.com/weather.png", "mimeType": "image/png", "sizes": ["48x48", "96x96"]},
                        {"src": "http://example.com/plain.png"},
                        {"src": "javascript:alert(1)"},
                        {"src": "data:text/html;base64,PGI+"},
                        {"src": "file:///etc/passwd"},
                        {"src": "https://example.com/has space.png"},
                        {"src": big},
                        {"src": "DATA:image/svg+xml;base64,PHN2Zy8+", "sizes": ["any"]},
                        {"mimeType": "image/png"}
                    ]
                },
                {
                    "name": "old_tool",
                    "description": "Older shape",
                    "readOnlyHint": true,
                    "annotations": {"title": "Old Tool"},
                    "outputSchema": "not an object",
                    "icons": "nope"
                },
                {
                    "name": "many_icons",
                    "inputSchema": {"type": "object"},
                    "icons": [
                        {"src": "https://a.example/1.png"},
                        {"src": "https://a.example/2.png"},
                        {"src": "https://a.example/3.png"},
                        {"src": "https://a.example/4.png"},
                        {"src": "https://a.example/5.png"}
                    ]
                }
            ],
            "nextCursor": " next "
        }));
        assert_eq!(cursor.as_deref(), Some("next"));
        assert_eq!(tools.len(), 3);

        let weather = &tools[0];
        assert_eq!(weather.name, "get_weather");
        assert_eq!(
            weather.title.as_deref(),
            Some("Weather Information Provider")
        );
        assert_eq!(
            weather.output_schema,
            Some(json!({"type": "object", "properties": {"temperature": {"type": "number"}}}))
        );
        assert_eq!(
            weather.hints,
            ToolHints {
                read_only: Some(false),
                destructive: Some(true),
                idempotent: Some(true),
                open_world: Some(false),
            }
        );
        assert!(weather.hints.is_destructive());
        assert_eq!(
            weather.icons,
            vec![
                ToolIcon {
                    src: "https://example.com/weather.png".into(),
                    mime_type: Some("image/png".into()),
                    sizes: vec!["48x48".into(), "96x96".into()],
                },
                ToolIcon {
                    src: "DATA:image/svg+xml;base64,PHN2Zy8+".into(),
                    mime_type: None,
                    sizes: vec!["any".into()],
                },
            ]
        );

        let old = &tools[1];
        assert_eq!(old.title.as_deref(), Some("Old Tool"));
        assert_eq!(old.output_schema, None);
        assert_eq!(
            old.hints,
            ToolHints {
                read_only: Some(true),
                ..ToolHints::default()
            }
        );
        assert!(!old.hints.is_destructive());
        assert!(old.icons.is_empty());
        assert_eq!(
            old.input_schema,
            json!({"type": "object", "properties": {}})
        );

        let srcs: Vec<&str> = tools[2].icons.iter().map(|i| i.src.as_str()).collect();
        assert_eq!(
            srcs,
            vec![
                "https://a.example/1.png",
                "https://a.example/2.png",
                "https://a.example/3.png",
                "https://a.example/4.png"
            ]
        );
        assert_eq!(tools[2].title, None);
    }

    #[test]
    fn structured_content_adds_one_compact_line_unless_a_text_block_copies_it() {
        let copied = json!({
            "content": [{"type": "text", "text": "{\"temperature\": 22.5, \"conditions\": \"Partly cloudy\"}"}],
            "structuredContent": {"temperature": 22.5, "conditions": "Partly cloudy"}
        });
        assert_eq!(
            tool_output(&copied),
            (
                "{\"temperature\": 22.5, \"conditions\": \"Partly cloudy\"}".to_string(),
                false
            )
        );
        let summary = json!({
            "content": [{"type": "text", "text": "Sunny, 22.5°C"}],
            "structuredContent": {"temperature": 22.5, "conditions": "Sunny"}
        });
        assert_eq!(
            tool_output(&summary).0,
            "Sunny, 22.5°C\nstructuredContent: {\"conditions\":\"Sunny\",\"temperature\":22.5}"
        );
        let bare = json!({"content": [], "structuredContent": {"ok": true}});
        assert_eq!(tool_output(&bare).0, "structuredContent: {\"ok\":true}");
        let failed = json!({
            "content": [{"type": "text", "text": "Invalid date"}],
            "structuredContent": {"field": "date"},
            "isError": true
        });
        assert_eq!(
            tool_output(&failed),
            (
                "Invalid date\nstructuredContent: {\"field\":\"date\"}".to_string(),
                true
            )
        );
    }

    #[test]
    fn resource_links_read_as_one_line_and_other_blocks_stay_markers() {
        let result = json!({
            "content": [
                {"type": "text", "text": "Found it"},
                {
                    "type": "resource_link",
                    "uri": "file:///project/src/main.rs",
                    "name": "main.rs",
                    "description": "Primary application entry point",
                    "mimeType": "text/x-rust"
                },
                {
                    "type": "resource_link",
                    "uri": "https://example.com/r/1",
                    "name": "r1",
                    "title": "Report\nOne"
                },
                {"type": "resource_link", "name": "no-uri"},
                {"type": "image", "data": "/w==", "mimeType": "image/png"},
                {"type": "audio", "data": "AA==", "mimeType": "audio/wav"},
                {"type": "resource", "resource": {"uri": "file:///a", "text": "x"}}
            ]
        });
        assert_eq!(
            tool_output(&result),
            (
                "Found it\n\
                 [resource_link] main.rs <file:///project/src/main.rs> (text/x-rust): Primary application entry point\n\
                 [resource_link] Report One (r1) <https://example.com/r/1>\n\
                 [resource_link] no-uri\n\
                 [image]\n[audio]\n[resource]"
                    .to_string(),
                false
            )
        );
        assert_eq!(
            tool_output(&json!({"content": []})),
            ("(empty)".to_string(), false)
        );
    }
}
