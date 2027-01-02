//! Local model tool requests: capability selection, family templates,
//! thinking limits, and stable prompt prefixes.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Cursor, Read};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::client::{FunctionCall, TextFormat, TurnOutput};
use crate::lru_map::LruMap;

mod family;
pub(crate) use family::{CallSyntax, Family};
mod shape;
pub(crate) use shape::{Constrain, Shape};

const CACHE_CAP: usize = 256;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn digest(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn server_key(base: &str, model: &str, token: &str) -> String {
    digest(&format!("{base}\0{model}\0{token}"))
}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Expr(String),
    For {
        var: String,
        iter: String,
        body: Vec<Node>,
    },
    If(Vec<(Option<String>, Vec<Node>)>),
}

#[derive(Debug, Clone, PartialEq)]
enum Token<'a> {
    Text(&'a str),
    Expr(&'a str),
    Stmt(&'a str),
}

fn tokenize(mut src: &str) -> Result<Vec<Token<'_>>, String> {
    let mut out = Vec::new();
    while !src.is_empty() {
        let expr = src.find("{{");
        let stmt = src.find("{%");
        let next = match (expr, stmt) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let Some(at) = next else {
            out.push(Token::Text(src));
            break;
        };
        if at > 0 {
            out.push(Token::Text(&src[..at]));
        }
        let is_expr = src[at..].starts_with("{{");
        let close = if is_expr { "}}" } else { "%}" };
        let rest = &src[at + 2..];
        let end = rest
            .find(close)
            .ok_or_else(|| "unclosed template tag".to_string())?;
        let inner = rest[..end].trim();
        out.push(if is_expr {
            Token::Expr(inner)
        } else {
            Token::Stmt(inner)
        });
        src = &rest[end + 2..];
    }
    Ok(out)
}

fn parse(tokens: &[Token<'_>], pos: &mut usize, stops: &[&str]) -> Result<Vec<Node>, String> {
    let mut out = Vec::new();
    while let Some(token) = tokens.get(*pos) {
        *pos += 1;
        match token {
            Token::Text(t) => out.push(Node::Text((*t).to_string())),
            Token::Expr(e) => out.push(Node::Expr((*e).to_string())),
            Token::Stmt(s) => {
                let word = s.split_whitespace().next().unwrap_or("");
                if stops.contains(&word) {
                    *pos -= 1;
                    return Ok(out);
                }
                if let Some(rest) = s.strip_prefix("for ") {
                    let (var, iter) = rest
                        .split_once(" in ")
                        .ok_or_else(|| format!("invalid loop: {s}"))?;
                    let body = parse(tokens, pos, &["endfor"])?;
                    if tokens.get(*pos) != Some(&Token::Stmt("endfor")) {
                        return Err("unclosed loop".into());
                    }
                    *pos += 1;
                    out.push(Node::For {
                        var: var.trim().into(),
                        iter: iter.trim().into(),
                        body,
                    });
                } else if let Some(cond) = s.strip_prefix("if ") {
                    let mut branches = Vec::new();
                    let mut current = Some(cond.trim().to_string());
                    loop {
                        let body = parse(tokens, pos, &["elif", "else", "endif"])?;
                        branches.push((current.take(), body));
                        let Some(Token::Stmt(next)) = tokens.get(*pos) else {
                            return Err("unclosed condition".into());
                        };
                        *pos += 1;
                        if *next == "endif" {
                            break;
                        } else if *next == "else" {
                            current = None;
                        } else if let Some(c) = next.strip_prefix("elif ") {
                            current = Some(c.trim().to_string());
                        } else {
                            return Err(format!("invalid condition: {next}"));
                        }
                    }
                    out.push(Node::If(branches));
                } else {
                    return Err(format!("unsupported template statement: {s}"));
                }
            }
        }
    }
    if stops.is_empty() {
        Ok(out)
    } else {
        Err("unclosed template block".into())
    }
}

type TemplateCache = LazyLock<Mutex<HashMap<&'static str, Arc<Vec<Node>>>>>;

fn compile(src: &'static str) -> Result<Arc<Vec<Node>>, String> {
    static CACHE: TemplateCache = LazyLock::new(Default::default);
    let mut cache = lock(&CACHE);
    if let Some(nodes) = cache.get(src) {
        return Ok(nodes.clone());
    }
    let tokens = tokenize(src)?;
    let nodes = Arc::new(parse(&tokens, &mut 0, &[])?);
    cache.insert(src, nodes.clone());
    Ok(nodes)
}

type Scope<'a> = Vec<(&'a str, &'a Value)>;

fn lookup<'a>(path: &str, scope: &Scope<'a>) -> Option<&'a Value> {
    let mut parts = path.trim().split('.');
    let first = parts.next()?;
    let mut value = scope.iter().rev().find(|(k, _)| *k == first)?.1;
    for part in parts {
        value = value.get(part)?;
    }
    Some(value)
}

fn literal<'a>(text: &'a str, scope: &Scope<'a>) -> Option<std::borrow::Cow<'a, Value>> {
    let text = text.trim();
    if text.starts_with('"') && text.ends_with('"') {
        serde_json::from_str(text).ok().map(std::borrow::Cow::Owned)
    } else {
        lookup(text, scope).map(std::borrow::Cow::Borrowed)
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
    }
}

fn condition(cond: &str, scope: &Scope<'_>) -> bool {
    if let Some((a, b)) = cond.split_once("==") {
        return literal(a, scope) == literal(b, scope);
    }
    if let Some((a, b)) = cond.split_once("!=") {
        return literal(a, scope) != literal(b, scope);
    }
    if let Some(rest) = cond.strip_prefix("not ") {
        return !condition(rest, scope);
    }
    truthy(lookup(cond, scope))
}

fn execute<'a>(nodes: &'a [Node], scope: &mut Scope<'a>, out: &mut String) -> Result<(), String> {
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Expr(e) => {
                let mut parts = e.split('|');
                let path = parts.next().unwrap_or("").trim();
                let value =
                    lookup(path, scope).ok_or_else(|| format!("template value missing: {path}"))?;
                let mut text = match value {
                    Value::String(s) => s.clone(),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                for filter in parts {
                    match filter.trim() {
                        "trim" => text = text.trim().to_string(),
                        "tojson" => text = value.to_string(),
                        "xml" => text = family::xml_attribute(&text),
                        "gemma" => text = family::gemma_arguments(value),
                        "atem" => text = family::atem_parameters(value),
                        "params" => text = family::xml_parameters(value),
                        other => return Err(format!("unsupported template filter: {other}")),
                    }
                }
                out.push_str(&text);
            }
            Node::For { var, iter, body } => {
                let items = lookup(iter, scope)
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("template list missing: {iter}"))?;
                for item in items {
                    scope.push((var.as_str(), item));
                    let result = execute(body, scope, out);
                    scope.pop();
                    result?;
                }
            }
            Node::If(branches) => {
                for (cond, body) in branches {
                    if cond.as_deref().is_none_or(|c| condition(c, scope)) {
                        execute(body, scope, out)?;
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn template_message(message: &Value) -> Result<Value, String> {
    let role = message["role"]
        .as_str()
        .ok_or_else(|| "message has no role".to_string())?;
    if !matches!(role, "system" | "user" | "assistant" | "tool") {
        return Err(format!("unsupported message role: {role}"));
    }
    let mut calls = Vec::new();
    for call in message["tool_calls"].as_array().into_iter().flatten() {
        let f = call.get("function").unwrap_or(call);
        let name = f["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| "tool call has no name".to_string())?;
        let arguments = match &f["arguments"] {
            Value::String(s) if s.trim().is_empty() => json!({}),
            Value::String(s) => serde_json::from_str::<Value>(s)
                .unwrap_or_else(|_| json!({"unparsed_arguments": s})),
            Value::Null => json!({}),
            other => other.clone(),
        };
        calls.push(json!({"name": name, "arguments": arguments}));
    }
    Ok(json!({
        "role": role,
        "name": message["name"].as_str().unwrap_or("tool"),
        "content": content_text(&message["content"]),
        "thinking": message["reasoning_content"].as_str().unwrap_or(""),
        "calls": calls,
    }))
}

type SegmentCache = LruMap<Arc<String>>;

static SEGMENTS: LazyLock<Mutex<SegmentCache>> =
    LazyLock::new(|| Mutex::new(LruMap::new(CACHE_CAP)));

fn segment_key(family: Family, message: &Value) -> String {
    format!("{family:?}:{}", digest(&message.to_string()))
}

fn render_segment(family: Family, message: &Value) -> Result<Arc<String>, String> {
    let key = segment_key(family, message);
    if let Some(hit) = lock(&SEGMENTS).get(&key) {
        return Ok(hit.clone());
    }
    let normalized = template_message(message)?;
    let nodes = compile(family.template())?;
    let mut out = String::new();
    execute(&nodes, &mut vec![("message", &normalized)], &mut out)?;
    let content = normalized["content"].as_str().unwrap_or("");
    if !content.is_empty() && !out.contains(content) {
        return Err("rendered prompt omitted message content".into());
    }
    for call in normalized["calls"].as_array().into_iter().flatten() {
        let name = call["name"].as_str().unwrap_or("");
        if !out.contains(name) {
            return Err("rendered prompt omitted a tool call".into());
        }
    }
    let out = Arc::new(out);
    lock(&SEGMENTS).insert(&key, out.clone());
    Ok(out)
}

fn render_family(family: Family, messages: &[Value]) -> Result<String, String> {
    if messages.is_empty() {
        return Err("no messages to render".into());
    }
    let mut out = String::new();
    let mut previous_user = false;
    // Which tool each call id asked for: a result names only the id.
    let mut asked: HashMap<&str, &str> = HashMap::new();
    // Gemma 4 reads the results inside the turn that made the calls.
    let mut open_turn = false;
    for message in messages {
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (call["id"].as_str(), call["function"]["name"].as_str())
            {
                asked.insert(id, name);
            }
        }
        let role = message["role"].as_str().unwrap_or("");
        let name = message["tool_call_id"]
            .as_str()
            .and_then(|id| asked.get(id));
        let named = match name {
            Some(name) if role == "tool" && message.get("name").is_none() => {
                let mut named = message.clone();
                named["name"] = json!(name);
                std::borrow::Cow::Owned(named)
            }
            _ => std::borrow::Cow::Borrowed(message),
        };
        let segment = render_segment(family, &named)?;
        if family == Family::Gemma4 {
            let calls = message["tool_calls"]
                .as_array()
                .is_some_and(|c| !c.is_empty());
            match role {
                "tool" => out.push_str(&segment),
                "assistant" if open_turn => out.push_str(
                    segment
                        .strip_prefix(family.generation())
                        .unwrap_or(&segment),
                ),
                _ => {
                    if open_turn {
                        out.push_str("<turn|>\n");
                    }
                    out.push_str(&segment);
                }
            }
            open_turn = calls || (open_turn && role == "tool");
            continue;
        }
        let user = matches!(role, "system" | "user" | "tool");
        if family == Family::Gemma && previous_user && user {
            let boundary = "<end_of_turn>\n";
            if out.ends_with(boundary) {
                out.truncate(out.len() - boundary.len());
                out.push_str("\n\n");
                out.push_str(
                    segment
                        .strip_prefix("<start_of_turn>user\n")
                        .unwrap_or(&segment),
                );
            } else {
                out.push_str(&segment);
            }
        } else {
            out.push_str(&segment);
        }
        previous_user = user;
    }
    if !open_turn {
        out.push_str(family.generation());
    }
    Ok(out)
}

/// Render and validate a family prompt, falling back to ChatML.
pub(crate) fn render(family: Family, messages: &[Value]) -> Result<(Family, String), String> {
    match render_family(family, messages) {
        Ok(text) => Ok((family, text)),
        Err(first) if family != Family::Qwen => render_family(Family::Qwen, messages)
            .map(|text| (Family::Qwen, text))
            .map_err(|second| format!("{first}; fallback: {second}")),
        Err(e) => Err(e),
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Caps {
    pub(crate) llama: bool,
    pub(crate) native_tools: Option<bool>,
    pub(crate) tool_calls: Option<bool>,
    pub(crate) system_role: Option<bool>,
    pub(crate) template: Option<String>,
    pub(crate) family: Option<Family>,
    pub(crate) reasoning_levels: Vec<String>,
    pub(crate) thinking_switch: Option<&'static str>,
    /// The per-slot context window.
    pub(crate) n_ctx: Option<u64>,
    /// The model file the server loaded.
    pub(crate) model_path: Option<String>,
    /// The llama.cpp build the server runs.
    pub(crate) build: Option<u32>,
}

impl Caps {
    pub(crate) fn from_props(v: &Value, model: &str) -> Self {
        let caps = &v["chat_template_caps"];
        let template = v
            .get("chat_template")
            .and_then(Value::as_str)
            .map(str::to_string);
        let llama = caps.is_object() || template.is_some();
        let t = template.as_deref().unwrap_or("");
        let thinking = crate::route::local_effort::parse_thinking(&v.to_string());
        Self {
            llama,
            native_tools: caps["supports_tools"].as_bool(),
            tool_calls: caps["supports_tool_calls"].as_bool(),
            system_role: caps["supports_system_role"].as_bool(),
            family: Family::known(t, model),
            template,
            reasoning_levels: thinking.levels,
            thinking_switch: thinking.switch,
            n_ctx: v
                .pointer("/default_generation_settings/n_ctx")
                .or_else(|| v.get("n_ctx"))
                .and_then(Value::as_u64)
                .filter(|&n| n >= 256),
            model_path: v
                .get("model_path")
                .and_then(Value::as_str)
                .filter(|p| !p.trim().is_empty())
                .map(str::to_string),
            build: v
                .get("build_info")
                .and_then(Value::as_str)
                .and_then(|b| b.split('-').next())
                .and_then(nyx_core::runtime_download::engine_build),
        }
    }
}

static CAPS: LazyLock<Mutex<HashMap<String, (Instant, Caps)>>> = LazyLock::new(Default::default);

pub(crate) fn cached_caps(key: &str) -> Option<Caps> {
    lock(&CAPS)
        .get(key)
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(60))
        .map(|(_, c)| c.clone())
}

pub(crate) fn remember_props(key: &str, props: Option<&Value>, model: &str) -> Caps {
    let caps = props
        .map(|p| Caps::from_props(p, model))
        .unwrap_or_default();
    let mut cache = lock(&CAPS);
    if cache.len() >= 64 && !cache.contains_key(key) {
        cache.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
        if cache.len() >= 64 {
            cache.clear();
        }
    }
    cache.insert(key.to_string(), (Instant::now(), caps.clone()));
    caps
}

/// `/props` read when the sidecar starts, before the runtime's model is known.
static STARTUP: LazyLock<Mutex<LruMap<Value>>> = LazyLock::new(|| Mutex::new(LruMap::new(16)));

pub(crate) fn remember_startup(base: &str, token: &str, props: Value) {
    lock(&STARTUP).insert(&server_key(base, "", token), props);
}

pub(crate) fn startup_caps(base: &str, token: &str, model: &str) -> Option<Caps> {
    lock(&STARTUP)
        .get(&server_key(base, "", token))
        .map(|props| Caps::from_props(props, model))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Native,
    FallbackTools,
    /// Native calls are unreliable here, so calls come as a JSON list.
    Constrained,
}

#[derive(Debug, Clone)]
pub(crate) struct Prepared {
    pub(crate) mode: Mode,
    pub(crate) require_tool: bool,
    pub(crate) tools: Vec<Value>,
    pub(crate) family: Family,
    /// The family this model showed it is, which says how it writes calls.
    pub(crate) known: Option<Family>,
    pub(crate) raw: bool,
    pub(crate) thinking_limit: usize,
    /// The family's values for the retry without thinking.
    pub(crate) retry_sampling: Option<nyx_core::local_facts::routing::Sampling>,
    pub(crate) code: bool,
    pub(crate) server: String,
    pub(crate) conversation: String,
    pub(crate) moved_context: bool,
    /// The turn context joined to the last message.
    pub(crate) joined_context: Option<String>,
    /// The turn context stays beside the last message, and so do later notes.
    pub(crate) joins: bool,
    pub(crate) constrain: Constrain,
    pub(crate) saved: SavedResults,
    pub(crate) original: Vec<Value>,
}

#[derive(Debug)]
struct CompiledTools {
    tools: Vec<Value>,
    optional: Value,
    required: Value,
    listed: Value,
    listed_required: Value,
}

static TOOL_CACHE: LazyLock<Mutex<LruMap<Arc<CompiledTools>>>> =
    LazyLock::new(|| Mutex::new(LruMap::new(32)));

fn response_schema(name: &str, schema: Value) -> Value {
    json!({
        "type": "json_schema",
        "json_schema": {"name": name, "strict": true, "schema": schema}
    })
}

fn compiled_tools(tools: &[Value]) -> Arc<CompiledTools> {
    let key = digest(&Value::Array(tools.to_vec()).to_string());
    let mut cache = lock(&TOOL_CACHE);
    if let Some(hit) = cache.get(&key) {
        return hit.clone();
    }
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    let mut branches = Vec::new();
    for tool in tools {
        let f = tool.get("function").unwrap_or(tool);
        let Some(name) = f["name"].as_str() else {
            normalized.push(tool.clone());
            continue;
        };
        if !seen.insert(name.to_string()) {
            continue;
        }
        let parameters = f
            .get("parameters")
            .map(crate::local_harness::grammar::sanitize_arguments)
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        let mut clean = tool.clone();
        let target = if clean.get("function").is_some() {
            &mut clean["function"]
        } else {
            &mut clean
        };
        if target.get("parameters").is_some() {
            target["parameters"] = parameters.clone();
        }
        normalized.push(clean);
        branches.push(json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "enum": [name]},
                "arguments": parameters
            },
            "required": ["name", "arguments"],
            "additionalProperties": false
        }));
    }
    let required = response_schema("tool_call", json!({"anyOf": branches.clone()}));
    let calls = |required| {
        response_schema(
            "tool_calls",
            crate::local_harness::grammar::calls_schema(&branches, required),
        )
    };
    let (listed, listed_required) = (calls(false), calls(true));
    branches.push(json!({
        "type": "object",
        "properties": {"reply": {"type": "string"}},
        "required": ["reply"],
        "additionalProperties": false
    }));
    let compiled = Arc::new(CompiledTools {
        tools: normalized,
        optional: response_schema("tool_or_reply", json!({"anyOf": branches})),
        required,
        listed,
        listed_required,
    });
    cache.insert(&key, compiled.clone());
    compiled
}

fn structured(format: TextFormat) -> Option<Value> {
    static CACHE: LazyLock<Mutex<LruMap<Value>>> = LazyLock::new(|| Mutex::new(LruMap::new(32)));
    let key = format!("{}\0{}", format.name, format.schema);
    let mut cache = lock(&CACHE);
    if let Some(v) = cache.get(&key) {
        return Some(v.clone());
    }
    let schema: Value = serde_json::from_str(format.schema).ok()?;
    let value = response_schema(
        format.name,
        crate::local_harness::grammar::sanitize(&schema),
    );
    cache.insert(&key, value.clone());
    Some(value)
}

pub(crate) fn thinking_limit(effort: Option<&str>) -> usize {
    match effort.map(str::trim) {
        Some("none") => 64,
        Some("minimal") => 128,
        Some("low") => 512,
        Some("medium") => 1024,
        Some("high") => 2048,
        Some("xhigh" | "max") => 4096,
        _ => 2048,
    }
}

/// How far thinking may run before the reply is cut and asked again. The
/// engine ends thinking at `budget`; the slack lets it do so first.
pub(crate) fn thinking_guard_limit(budget: u64, engine_enforces: bool) -> usize {
    let slack = if engine_enforces { budget / 4 } else { 0 };
    (budget + slack) as usize
}

fn add_system(messages: &mut Vec<Value>, text: &str) {
    if let Some(first) = messages.first_mut()
        && first["role"] == "system"
        && let Some(content) = first["content"].as_str()
    {
        first["content"] = json!(if content.is_empty() {
            text.to_string()
        } else {
            format!("{content}\n\n{text}")
        });
        return;
    }
    messages.insert(0, json!({"role": "system", "content": text}));
}

/// Remove repeated paragraphs from per-turn context without changing code blocks.
pub(crate) fn compact_context(text: &str, stable: &str) -> String {
    let mut seen: HashSet<String> = stable
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let mut out: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut fenced = false;
    let flush = |current: &mut Vec<&str>, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        if current.is_empty() {
            return;
        }
        let block = current.join("\n");
        current.clear();
        let block = block.trim_end_matches(['\r', '\n']).to_string();
        let key = block.trim().to_string();
        if key.is_empty() {
            return;
        }
        if seen.insert(key.clone()) {
            out.push(block);
        } else if let Some(index) = out.iter().position(|p| p.trim() == key) {
            // Keep the later copy so a closing instruction remains last.
            out.remove(index);
            out.push(block);
        } else {
            // The stable prefix already contains this paragraph. Preserve the
            // closing safety instruction, which must follow volatile notes.
            if key == nyx_core::talk::VOLATILE_SAFETY_CLOSER.trim() {
                out.push(block);
            }
        }
    };
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        if line.trim().is_empty() && !fenced {
            flush(&mut current, &mut out, &mut seen);
        } else {
            current.push(line);
        }
    }
    flush(&mut current, &mut out, &mut seen);
    out.join("\n\n")
}

/// Keep the system prefix stable by taking generated per-turn context out of
/// it, to go after the latest message, including the latest tool result.
fn take_dynamic_context(messages: &mut [Value]) -> Option<String> {
    let first = messages.first()?;
    if first["role"] != "system" || messages.len() < 2 {
        return None;
    }
    let system = first["content"].as_str()?;
    let (prefix, tail) = crate::local_harness::prefix::parts(system)?;
    let compacted = compact_context(&tail, &prefix);
    messages[0]["content"] = json!(prefix);
    (!compacted.is_empty()).then(|| format!("<turn-context>\n{compacted}\n</turn-context>"))
}

/// Add a note for the model after the last message.
fn add_note(messages: &mut Vec<Value>, note: &str, joins: bool) {
    if joins && shape::join_last(messages, note) {
        return;
    }
    match messages.last_mut() {
        Some(last) if last["role"] == "user" && last["content"].is_string() => {
            let old = last["content"].as_str().unwrap_or("");
            last["content"] = json!(format!("{old}\n\n{note}"));
        }
        _ => messages.push(json!({"role": "user", "content": note})),
    }
}

fn can_constrain(tools: &[Value]) -> bool {
    !crate::route::local_harmony::offered_tool_names(tools).is_empty()
}

/// Ask for this request's tool calls as one constrained JSON object.
fn constrain_calls(body: &mut Value, tools: &[Value], required: bool, system_role: bool) {
    let compiled = compiled_tools(tools);
    let instruction = format!(
        "Available tools:\n{}\nTo call tools, reply with a JSON object {{\"calls\": [{{\"name\": tool name, \"arguments\": {{...}}}}]}}. Put one call in the list unless the request needs several at once.{}",
        Value::Array(compiled.tools.clone()),
        if required {
            ""
        } else {
            " To answer without a tool, reply with {\"reply\": your answer}."
        }
    );
    if let Some(o) = body.as_object_mut() {
        o.remove("tools");
        o.remove("tool_choice");
        o.remove("parallel_tool_calls");
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        add_instruction(messages, &instruction, system_role);
    }
    body["response_format"] = if required {
        compiled.listed_required.clone()
    } else {
        compiled.listed.clone()
    };
}

fn add_instruction(messages: &mut Vec<Value>, instruction: &str, system_role: bool) {
    if system_role {
        add_system(messages, instruction);
        return;
    }
    match messages.first_mut() {
        Some(m) if m["role"] == "user" && m["content"].is_string() => {
            let old = m["content"].as_str().unwrap_or("");
            m["content"] = json!(format!("{instruction}\n\n{old}"));
        }
        _ => messages.insert(0, json!({"role": "user", "content": instruction})),
    }
}

impl Prepared {
    fn constrains_retry(&self) -> bool {
        self.constrain == Constrain::OnFailure
            && self.mode == Mode::Native
            && !self.raw
            && can_constrain(&self.tools)
    }

    /// Why a native call of a model known to drop arguments can't be trusted.
    pub(crate) fn dropped_argument(&self, turn: &TurnOutput) -> Option<String> {
        if !self.constrains_retry() || turn.truncated {
            return None;
        }
        turn.calls.iter().find_map(|call| {
            let tool = self
                .tools
                .iter()
                .map(|t| t.get("function").unwrap_or(t))
                .find(|t| t["name"] == call.name.as_str())?;
            let missing = crate::local_harness::grammar::missing_argument(
                &tool["parameters"],
                &call.arguments,
            )?;
            Some(format!("{} is missing its {missing} argument", call.name))
        })
    }

    /// Fit the retry after a broken call to this model. `sent` is the body
    /// that failed and `retry` the one about to go.
    pub(crate) fn fit_retry(&mut self, sent: &Value, retry: &mut Value, caps: &Caps) {
        let count = |b: &Value| b["messages"].as_array().map_or(0, Vec::len);
        if self.joins
            && count(retry) == count(sent) + 1
            && let Some(messages) = retry.get_mut("messages").and_then(Value::as_array_mut)
            && let Some(note) = messages.pop()
        {
            add_note(messages, note["content"].as_str().unwrap_or(""), true);
        }
        if self.constrains_retry() {
            constrain_calls(
                retry,
                &self.tools,
                self.require_tool,
                caps.system_role != Some(false),
            );
            self.mode = Mode::Constrained;
        }
    }

    /// Run `change` on `body` with the joined turn context set aside.
    pub(crate) fn without_context<T>(
        &self,
        body: &mut Value,
        change: impl FnOnce(&mut Value) -> T,
    ) -> T {
        let taken = self.joined_context.as_deref().filter(|text| {
            body.get_mut("messages")
                .and_then(Value::as_array_mut)
                .is_some_and(|m| shape::split_last(m, text))
        });
        let out = change(body);
        if let Some(text) = taken
            && let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut)
        {
            add_note(messages, text, true);
        }
        out
    }
}

/// Convert tool history into ordinary messages for templates that omit tool roles.
fn flatten_tool_history(messages: &mut [Value]) {
    for message in messages {
        if message["role"] == "tool" {
            let content = content_text(&message["content"]);
            let name = message["name"].as_str().unwrap_or("tool").to_string();
            *message = json!({
                "role": "user",
                "content": format!("<tool_response name=\"{name}\">\n{content}\n</tool_response>")
            });
        } else if message["role"] == "assistant" && message.get("tool_calls").is_some() {
            let mut content = content_text(&message["content"]);
            for call in message["tool_calls"].as_array().into_iter().flatten() {
                let f = &call["function"];
                if !content.is_empty() {
                    content.push('\n');
                }
                content.push_str(&format!(
                    "<tool_call>{}</tool_call>",
                    json!({"name": f["name"], "arguments": f["arguments"]})
                ));
            }
            if let Some(o) = message.as_object_mut() {
                o.remove("tool_calls");
            }
            message["content"] = json!(content);
        }
    }
}

fn normalize_messages(messages: &mut Vec<Value>, caps: &Caps, named: bool) {
    let mut names: HashMap<String, String> = HashMap::new();
    for (i, message) in messages.iter_mut().enumerate() {
        for call in message
            .get_mut("tool_calls")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let (Some(id), Some(name)) = (
                call["id"].as_str(),
                call.pointer("/function/name").and_then(Value::as_str),
            ) {
                names.insert(id.to_string(), name.to_string());
            }
            if let Some(args) = call.pointer_mut("/function/arguments") {
                let invalid = match args {
                    Value::String(s) => {
                        !serde_json::from_str::<Value>(s).is_ok_and(|v| v.is_object())
                    }
                    Value::Object(_) => false,
                    _ => true,
                };
                if invalid && args.is_string() {
                    let original = args.as_str().unwrap_or("").to_string();
                    *args = json!(if original.trim().is_empty() {
                        "{}".to_string()
                    } else {
                        json!({"unparsed_arguments": original}).to_string()
                    });
                }
            }
        }
        if message["role"] == "tool"
            && (named || caps.tool_calls == Some(false))
            && message.get("name").is_none()
            && let Some(name) = message["tool_call_id"]
                .as_str()
                .and_then(|id| names.get(id))
        {
            message["name"] = json!(name);
        }
        if i > 0 && message["role"] == "system" {
            // Several templates accept a system message only at the beginning.
            message["role"] = json!("user");
        }
    }
    if caps.system_role == Some(false) && messages.first().is_some_and(|m| m["role"] == "system") {
        let system = messages.remove(0);
        let text = content_text(&system["content"]);
        match messages.first_mut() {
            Some(first) if first["role"] == "user" && first["content"].is_string() => {
                let user = first["content"].as_str().unwrap_or("");
                first["content"] = json!(format!("{text}\n\n{user}"));
            }
            _ => messages.insert(0, json!({"role": "user", "content": text})),
        }
    }
}

/// Whether the template writes earlier thinking back into the prompt unasked.
fn keeps_thinking(template: &str) -> bool {
    [
        "preserve_thinking | default(true)",
        "preserve_thinking is undefined",
    ]
    .iter()
    .any(|mark| template.contains(mark))
}

/// Gives the model back its own thinking, which the chat only shows folded.
/// The server's prompt cache holds that text, so a tool step that repeats it
/// carries on from the cache, and the model keeps its working. Thinking from
/// before the last question goes, as the templates drop it too.
fn echo_thinking(body: &mut Value, caps: &Caps, family: Option<Family>) {
    let template = caps.template.as_deref().unwrap_or("");
    // A Mistral template without a thinking block refuses thinking.
    let reads = caps.llama
        && (family != Some(Family::Mistral) || template.contains("[THINK]"))
        && ["reasoning", "thinking"]
            .iter()
            .any(|w| template.contains(w));
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let from = if keeps_thinking(template) {
        0
    } else {
        messages
            .iter()
            .rposition(|m| m["role"] == "user")
            .map_or(0, |last| last + 1)
    };
    for (i, message) in messages.iter_mut().enumerate() {
        let details = message
            .as_object_mut()
            .and_then(|m| m.remove("reasoning_details"));
        let mut thinking: String = details
            .iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect();
        if !reads || i < from || thinking.trim().is_empty() {
            continue;
        }
        // The Harmony template takes a call with thinking or with words, and
        // refuses one with both.
        if family == Some(Family::Harmony) && message.get("tool_calls").is_some() {
            let words = content_text(&message["content"]);
            if !words.trim().is_empty() {
                thinking = format!("{thinking}\n\n{words}");
                message["content"] = json!("");
            }
        }
        if family.is_some_and(Family::inline_thinking) {
            shape::inline_thinking(message, &thinking);
            continue;
        }
        message["reasoning_content"] = json!(thinking);
    }
}

pub(crate) struct RequestInfo<'a> {
    pub(crate) server: String,
    pub(crate) conversation: &'a str,
    pub(crate) model: &'a str,
    pub(crate) effort: Option<&'a str>,
    pub(crate) format: Option<TextFormat>,
}

#[cfg(test)]
pub(crate) fn prepare(
    body: &mut Value,
    caps: &Caps,
    info: RequestInfo<'_>,
) -> Result<Prepared, String> {
    prepare_shaped(body, caps, info, &Shape::default())
}

/// Fit `body` to the model, with what its profile and standing ask.
pub(crate) fn prepare_shaped(
    body: &mut Value,
    caps: &Caps,
    info: RequestInfo<'_>,
    shape: &Shape,
) -> Result<Prepared, String> {
    let known = caps.family.or_else(|| Family::known("", info.model));
    echo_thinking(body, caps, known);
    let tools = body["tools"].as_array().cloned().unwrap_or_default();
    let require_tool = body["tool_choice"] == "required";
    let mut mode = Mode::Native;
    let mut moved_context = false;
    let mut joined_context = None;
    let template = caps.template.as_deref().unwrap_or("");
    let joins = caps.llama && shape.joins_context(template, known);
    let thinking_limit = thinking_limit(info.effort);

    if caps.llama {
        body["cache_prompt"] = json!(true);
        if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
            if let Some(context) = take_dynamic_context(messages) {
                if joins && shape::join_last(messages, &context) {
                    joined_context = Some(context);
                } else {
                    // A separate final message leaves every earlier message
                    // unchanged when the next tool result is appended.
                    messages.push(json!({"role": "user", "content": context}));
                    moved_context = true;
                }
            }
            normalize_messages(messages, caps, shape.names_results());
            if caps.tool_calls == Some(false) || caps.native_tools == Some(false) {
                flatten_tool_history(messages);
            }
        }
        let sent = crate::route::local_effort::Thinking {
            levels: caps.reasoning_levels.clone(),
            switch: caps.thinking_switch,
        }
        .plan(info.effort);
        if body.get("reasoning_effort").is_none() && body.get("chat_template_kwargs").is_none() {
            sent.apply(body);
        }
        body["reasoning_budget_tokens"] = json!(thinking_limit);
        // The turn context goes in as a last user message, and without this
        // the template takes it for a new question and drops the thinking.
        if let Some((flag, value)) = shape.keep_flag(template) {
            if !body["chat_template_kwargs"].is_object() {
                body["chat_template_kwargs"] = json!({});
            }
            body["chat_template_kwargs"][flag] = json!(value);
        }
        if let Some(vendor) = shape.vendor_prompt(template, body)
            && let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut)
        {
            shape::lead_with(messages, &vendor);
        }

        if !tools.is_empty() && body["tool_choice"] != "none" {
            let compiled = compiled_tools(&tools);
            let jinja_stripped = crate::route::local_worker::jinja_stripped();
            if caps.native_tools == Some(false) || jinja_stripped {
                mode = Mode::FallbackTools;
                let required = require_tool;
                let instruction = format!(
                    "Available tools:\n{}\nTo call a tool, reply with a JSON object {{\"name\": tool name, \"arguments\": {{...}}}}.{}",
                    Value::Array(compiled.tools.clone()),
                    if required {
                        ""
                    } else {
                        " To answer without a tool, reply with {\"reply\": your answer}."
                    }
                );
                if let Some(o) = body.as_object_mut() {
                    o.remove("tools");
                    o.remove("tool_choice");
                }
                if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
                    add_instruction(messages, &instruction, caps.system_role != Some(false));
                }
                let tool_names: Vec<&str> = compiled
                    .tools
                    .iter()
                    .filter_map(|t| t.get("function").unwrap_or(t)["name"].as_str())
                    .collect();
                if jinja_stripped && crate::route::local_worker::accepts_gbnf() {
                    crate::route::local_worker::apply_tool_call_gbnf(
                        body,
                        &tool_names,
                        required,
                        true,
                    );
                } else {
                    body["response_format"] = if required {
                        compiled.required.clone()
                    } else {
                        compiled.optional.clone()
                    };
                }
            } else if shape.constrain == Constrain::Always && can_constrain(&tools) {
                mode = Mode::Constrained;
                constrain_calls(body, &tools, require_tool, caps.system_role != Some(false));
            } else {
                body["tools"] = Value::Array(compiled.tools.clone());
            }
        } else if tools.is_empty()
            && let Some(format) = info.format
            && let Some(schema) = structured(format)
        {
            body["response_format"] = schema;
        }
    }

    let has_images = body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|m| m["content"].is_array());
    let raw = caps.llama
        && caps
            .template
            .as_deref()
            .is_some_and(|t| t.trim().is_empty())
        && !has_images;

    let mut prepared = Prepared {
        mode,
        require_tool,
        tools,
        family: known.unwrap_or(Family::Qwen),
        known,
        raw,
        thinking_limit,
        retry_sampling: None,
        code: false,
        server: info.server,
        conversation: info.conversation.to_string(),
        moved_context,
        joined_context,
        joins,
        constrain: shape.constrain,
        saved: SavedResults::default(),
        original: Vec::new(),
    };
    if caps.llama {
        let messages = body["messages"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !messages.is_empty() {
            let (used, _) = render(prepared.family, messages)?;
            prepared.family = used;
        }
    }
    Ok(prepared)
}

pub(crate) fn is_template_error(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    if e.contains("exceeds the available context size") || e.contains("exceed_context_size") {
        return false;
    }
    (e.contains("template") || e.contains("jinja"))
        && (e.contains("error")
            || e.contains("failed")
            || e.contains("exception")
            || e.contains("unsupported"))
        || e.contains("system message must be at the beginning")
        || e.contains("conversation roles must alternate")
        || e.contains("unexpected message role")
}

/// Build a raw completion from the validated family rendering.
pub(crate) fn raw_completion(body: &Value, prepared: &mut Prepared) -> Result<Value, String> {
    let mut messages = body["messages"].as_array().cloned().unwrap_or_default();
    if messages.iter().any(|m| m["content"].is_array()) {
        return Err("fallback text template cannot render image input".into());
    }
    if let Some(tools) = body["tools"].as_array().filter(|t| !t.is_empty()) {
        let compiled = compiled_tools(tools);
        let required = prepared.require_tool || body["tool_choice"] == "required";
        prepared.require_tool = required;
        let instruction = format!(
            "Available tools:\n{}\nTo call a tool, reply with a JSON object {{\"name\": tool name, \"arguments\": {{...}}}}.{}",
            Value::Array(compiled.tools.clone()),
            if required {
                ""
            } else {
                " To answer without a tool, reply with {\"reply\": your answer}."
            }
        );
        add_system(&mut messages, &instruction);
        prepared.mode = Mode::FallbackTools;
    }
    let (family, prompt) = render(prepared.family, &messages)?;
    prepared.family = family;
    prepared.raw = true;
    let mut out = json!({
        "model": body["model"],
        "prompt": prompt,
        "stream": body["stream"],
        "cache_prompt": true,
        "stop": [family.stop()],
    });
    for key in crate::route::local_repeat::SAMPLING_KEYS
        .into_iter()
        .chain([
            "max_tokens",
            "id_slot",
            "stream_options",
            "timings_per_token",
            "return_progress",
        ])
    {
        if let Some(v) = body.get(key) {
            out[key] = v.clone();
        }
    }
    if prepared.mode == Mode::FallbackTools {
        let compiled = compiled_tools(&prepared.tools);
        let required = prepared.require_tool
            || body["tool_choice"] == "required"
            || body
                .pointer("/response_format/json_schema/name")
                .and_then(Value::as_str)
                == Some("tool_call");
        if crate::route::local_worker::jinja_stripped()
            && crate::route::local_worker::accepts_gbnf()
        {
            let tool_names: Vec<&str> = compiled
                .tools
                .iter()
                .filter_map(|t| t.get("function").unwrap_or(t)["name"].as_str())
                .collect();
            crate::route::local_worker::apply_tool_call_gbnf(&mut out, &tool_names, required, true);
        } else {
            let schema = if required {
                &compiled.required
            } else {
                &compiled.optional
            };
            out["json_schema"] = schema["json_schema"]["schema"].clone();
        }
    } else if let Some(schema) = body.pointer("/response_format/json_schema/schema") {
        out["json_schema"] = schema.clone();
    }
    Ok(out)
}

pub(crate) fn decode_fallback(turn: &mut TurnOutput, prepared: &Prepared) {
    if prepared.mode == Mode::Native || !turn.calls.is_empty() || turn.truncated {
        return;
    }
    let (thinking, answer) = crate::route::local_calls::split_json_reply(&turn.text);
    let Ok(value) = serde_json::from_str::<Value>(answer.trim()) else {
        return;
    };
    if turn.reasoning.is_empty() {
        turn.reasoning = thinking;
    }
    if let Some(reply) = value.get("reply").and_then(Value::as_str) {
        turn.text = reply.to_string();
        return;
    }
    let listed = match value.get("calls").and_then(Value::as_array) {
        Some(calls) if prepared.mode == Mode::Constrained => calls.as_slice(),
        _ => std::slice::from_ref(&value),
    };
    let offered = |value: &Value| {
        value
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| {
                value["arguments"].is_object()
                    && prepared.tools.iter().any(|t| {
                        t.get("function")
                            .unwrap_or(t)
                            .get("name")
                            .and_then(Value::as_str)
                            == Some(name)
                    })
            })
    };
    if !listed.iter().all(offered) {
        return;
    }
    for value in listed {
        let name = value["name"].as_str().unwrap_or("");
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let id = digest(&format!(
            "{}\0{}\0{}\0{}\0{}",
            prepared.server, prepared.conversation, value, now, next
        ));
        turn.calls.push(FunctionCall {
            call_id: format!("local_{id}"),
            name: name.to_string(),
            arguments: value["arguments"].to_string(),
        });
        turn.text.clear();
    }
}

/// Remember further shortening after the server reports a context overflow.
pub(crate) fn update_tool_results(body: &Value, prepared: &Prepared) {
    if body["messages"].as_array().map(Vec::len) == Some(prepared.original.len()) {
        if prepared.joined_context.is_some() {
            prepared.without_context(&mut body.clone(), |body| {
                save_tool_results(body, &prepared.original, &prepared.saved)
            });
        } else {
            save_tool_results(body, &prepared.original, &prepared.saved);
        }
    }
}

/// Previously shortened tool results, reused so later turns keep the same prefix.
static TOOL_RESULTS: LazyLock<Mutex<LruMap<String>>> =
    LazyLock::new(|| Mutex::new(LruMap::new(CACHE_CAP)));

#[derive(Debug, Clone, Default)]
pub(crate) struct SavedResults {
    entries: Vec<(usize, String)>,
}

pub(crate) fn restore_tool_results(
    body: &mut Value,
    server: &str,
    conversation: &str,
) -> SavedResults {
    let mut entries = Vec::new();
    let mut cache = lock(&TOOL_RESULTS);
    for (i, message) in body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .enumerate()
    {
        if message["role"] != "tool" {
            continue;
        }
        let Some(content) = message["content"].as_str() else {
            continue;
        };
        let id = message["tool_call_id"].as_str().unwrap_or("");
        let key = digest(&format!("{server}\0{conversation}\0{i}\0{id}\0{content}"));
        if let Some(saved) = cache.get(&key) {
            message["content"] = json!(saved);
        }
        entries.push((i, key));
    }
    SavedResults { entries }
}

pub(crate) fn save_tool_results(body: &Value, original: &[Value], saved: &SavedResults) {
    let mut cache = lock(&TOOL_RESULTS);
    let Some(messages) = body["messages"].as_array() else {
        return;
    };
    for (i, key) in &saved.entries {
        let (Some(before), Some(after)) = (original.get(*i), messages.get(*i)) else {
            continue;
        };
        // Context trimming can remove earlier messages and shift indices.
        if before["role"] != after["role"] || before["tool_call_id"] != after["tool_call_id"] {
            continue;
        }
        if before["content"] != after["content"]
            && let Some(content) = after["content"].as_str()
        {
            cache.insert(key, content.to_string());
        }
    }
}

#[derive(Debug)]
pub(crate) struct ThinkGuard {
    limit: usize,
    words: usize,
    bytes: usize,
    in_word: bool,
    inline: nyx_core::ThinkTagFold,
    pub(crate) exceeded: bool,
}

impl ThinkGuard {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            words: 0,
            bytes: 0,
            in_word: false,
            inline: nyx_core::ThinkTagFold::new(),
            exceeded: false,
        }
    }

    fn count(&mut self, text: &str) {
        self.bytes += text.len();
        for c in text.chars() {
            if c.is_alphanumeric() || c == '_' {
                if !self.in_word {
                    self.words += 1;
                }
                self.in_word = true;
            } else {
                self.in_word = false;
            }
        }
        if self.words.max(self.bytes / 4) > self.limit {
            self.exceeded = true;
        }
    }

    fn delta(&mut self, delta: &Value) {
        for key in ["reasoning_content", "reasoning"] {
            if let Some(t) = delta[key].as_str() {
                self.count(t);
                break;
            }
        }
        if let Some(t) = delta["content"].as_str() {
            let thought = self.inline.push(t).thought;
            self.count(&thought);
        }
    }

    pub(crate) fn check_reply(&mut self, reply: &Value) -> bool {
        self.delta(&reply["choices"][0]["message"]);
        self.exceeded
    }
}

/// Translate raw completions and stop reading as soon as thinking exceeds its limit.
pub(crate) struct GuardedStream<R> {
    inner: BufReader<R>,
    pending: Cursor<Vec<u8>>,
    guard: ThinkGuard,
    exceeded: Arc<std::sync::atomic::AtomicBool>,
    raw: bool,
}

impl<R: Read> GuardedStream<R> {
    pub(crate) fn new(
        inner: R,
        limit: usize,
        exceeded: Arc<std::sync::atomic::AtomicBool>,
        raw: bool,
    ) -> Self {
        Self {
            inner: BufReader::new(inner),
            pending: Cursor::new(Vec::new()),
            guard: ThinkGuard::new(limit),
            exceeded,
            raw,
        }
    }
}

fn translate_completion(mut v: Value) -> Value {
    if let Some(choice) = v.pointer_mut("/choices/0") {
        if let Some(text) = choice.get("text").cloned() {
            choice["delta"] = json!({"content": text});
        }
    }
    v
}

pub(crate) fn translate_full_completion(mut v: Value) -> Value {
    if let Some(choice) = v.pointer_mut("/choices/0") {
        if let Some(text) = choice.get("text").cloned() {
            choice["message"] = json!({"role": "assistant", "content": text});
        }
    }
    v
}

impl<R: Read> Read for GuardedStream<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(buf.len());
        buf[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read> BufRead for GuardedStream<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pending.position() as usize >= self.pending.get_ref().len() {
            if self.guard.exceeded {
                return Err(io::Error::other(THINKING_EXCEEDED));
            }
            let mut line = String::new();
            let n = self.inner.read_line(&mut line)?;
            if n == 0 {
                self.pending = Cursor::new(Vec::new());
                return Ok(&[]);
            }
            if let Some(data) = line.strip_prefix("data:").map(str::trim)
                && let Ok(v) = serde_json::from_str::<Value>(data)
            {
                let v = if self.raw { translate_completion(v) } else { v };
                self.guard.delta(&v["choices"][0]["delta"]);
                if self.guard.exceeded {
                    self.exceeded
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    return Err(io::Error::other(THINKING_EXCEEDED));
                }
                if self.raw {
                    line = format!("data: {v}\n");
                }
            }
            self.pending = Cursor::new(line.into_bytes());
        }
        let start = self.pending.position() as usize;
        Ok(&self.pending.get_ref()[start..])
    }

    fn consume(&mut self, amt: usize) {
        let pos = self.pending.position();
        self.pending.set_position(pos + amt as u64);
    }
}

pub(crate) const THINKING_EXCEEDED: &str = "local model exceeded its thinking budget";

pub(crate) fn disable_thinking(body: &mut Value, caps: &Caps) {
    if let Some(o) = body.as_object_mut() {
        o.remove("reasoning_effort");
    }
    if caps.llama {
        body["reasoning_budget_tokens"] = json!(0);
        // A model that can't stop thinking falls back to its default level,
        // which may be its highest.
        if caps.thinking_switch.is_none()
            && let Some(low) = crate::route::local_effort::nearest("none", &caps.reasoning_levels)
        {
            body["reasoning_effort"] = json!(low);
        }
        if let Some(switch) = caps.thinking_switch {
            if !body["chat_template_kwargs"].is_object() {
                body["chat_template_kwargs"] = json!({});
            }
            body["chat_template_kwargs"][switch] = json!(false);
        }
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        let note = "Stop deliberating and give the answer or call the needed tool now.";
        let template = caps.template.as_deref().unwrap_or("");
        if caps.thinking_switch == Some("thinking")
            && let Some(vendor) = shape::thinking_prompt(template)
        {
            shape::drop_lead(messages, &vendor);
        }
        let joins = caps.llama && Shape::default().joins_context(template, caps.family);
        add_note(messages, note, joins);
    }
}

#[cfg(test)]
mod tests;
