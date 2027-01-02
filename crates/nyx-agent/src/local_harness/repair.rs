//! Repairs a local model's tool calls on that same model, in one fixed order:
//! mend broken JSON, fit the arguments to the tool's schema, ask again with
//! the exact error, ask again under a grammar, and finish a call the output
//! limit cut off. A step spends at most [`MAX_EXTRA`] extra generations.

use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::client::{FunctionCall, TurnOutput, Usage};
use crate::lru_map::LruMap;
use crate::prompt::local::{Caps, Mode, Prepared};
use crate::route::local_calls::{self, Reader, Settled};
use crate::route::local_harmony;
use crate::tools;

/// Extra generations one step may spend on repair.
pub(crate) const MAX_EXTRA: usize = 2;
/// Characters of a failed call shown back to the model.
const SHOWN_CALL: usize = 400;
/// Characters of an error shown back to the model.
const SHOWN_ERROR: usize = 300;
/// The least room worth continuing a cut call in.
const MIN_ROOM: u64 = 256;
const MAX_DEPTH: usize = 32;
const TOO_LONG: &str =
    "the call ran past the output limit. Write it shorter, or split the work into smaller calls";

// ---- what the loop hears about a step ----

/// How the last reply of a conversation came through repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The calls were fine, or repair fixed them.
    Sound,
    /// Repair ran out of tries and handed on a call that doesn't fit.
    Failed,
}

#[derive(Default)]
struct Step {
    outcome: Option<Outcome>,
    constrain_next: bool,
}

static STEPS: Mutex<LruMap<Step>> = Mutex::new(LruMap::new(64));

fn with_step<R>(id: &str, f: impl FnOnce(&mut Step) -> R) -> Option<R> {
    if id.is_empty() {
        return None;
    }
    let mut all = STEPS.lock().unwrap_or_else(|e| e.into_inner());
    Some(f(all.get_or_insert_with(id, Step::default)))
}

fn peek(id: &str) -> Option<Outcome> {
    let mut all = STEPS.lock().unwrap_or_else(|e| e.into_inner());
    all.get(id).and_then(|s| s.outcome)
}

pub(crate) fn note(id: &str, outcome: Outcome) {
    with_step(id, |s| s.outcome = Some(outcome));
}

/// The outcome of `id`'s last reply, once. `None` when no repair ran on it.
pub(crate) fn take(id: &str) -> Option<Outcome> {
    let mut all = STEPS.lock().unwrap_or_else(|e| e.into_inner());
    all.get_mut(id).and_then(|s| s.outcome.take())
}

/// Whether `id`'s last reply came through repair.
pub(crate) fn checked(id: &str) -> bool {
    peek(id).is_some()
}

/// `id`'s next request asks for its calls under a grammar.
pub(crate) fn constrain_next(id: &str) {
    with_step(id, |s| s.constrain_next = true);
}

/// Starts a request of `id`. True when it was asked to be constrained.
pub(crate) fn begin(id: &str) -> bool {
    let mut all = STEPS.lock().unwrap_or_else(|e| e.into_inner());
    all.get_mut(id)
        .map(|s| std::mem::take(s).constrain_next)
        .unwrap_or(false)
}

// ---- 1. parse repair ----

/// The JSON value `raw` means, when it is JSON with the slips models make.
pub(crate) fn mend(raw: &str) -> Option<Value> {
    let text = unfence(raw.trim());
    let value = match serde_json::from_str::<Value>(text) {
        Ok(value) => value,
        Err(_) => {
            let start = text.find(['{', '['])?;
            // Words before the object are prose, not part of a call.
            if text[..start].trim().len() > 24 {
                return None;
            }
            let mut reader = Lenient {
                chars: text[start..].chars().collect(),
                at: 0,
            };
            let value = reader.value(0)?;
            let rest: String = reader.chars[reader.at..].iter().collect();
            if !is_noise(&rest) {
                return None;
            }
            value
        }
    };
    match value {
        // An object written into a string.
        Value::String(inner) if inner.trim_start().starts_with(['{', '[']) => mend(&inner),
        other => Some(other),
    }
}

fn unfence(text: &str) -> &str {
    let Some(inner) = text.strip_prefix("```") else {
        return text;
    };
    let inner = inner.trim_end().strip_suffix("```").unwrap_or(inner);
    inner
        .trim_start_matches(|c: char| c.is_ascii_alphabetic())
        .trim()
}

/// What may follow a whole object: stray closers, punctuation, a closing tag.
fn is_noise(rest: &str) -> bool {
    let rest = rest.trim();
    rest.chars()
        .all(|c| matches!(c, '}' | ']' | ')' | ';' | ',' | '.' | '`' | '"') || c.is_whitespace())
        || (rest.starts_with("</") && rest.ends_with('>') && !rest.contains('{'))
}

/// `raw` as the arguments of a call: one JSON object.
pub(crate) fn mend_arguments(raw: &str) -> Option<Map<String, Value>> {
    match mend(raw)? {
        Value::Object(fields) => Some(fields),
        Value::Array(mut list) if list.len() == 1 => match list.remove(0) {
            Value::Object(fields) => Some(fields),
            _ => None,
        },
        Value::Null => Some(Map::new()),
        _ => None,
    }
}

/// The calls in a whole written call that couldn't be read: `(name, arguments)`.
pub(crate) fn mend_calls(raw: &str) -> Option<Vec<(String, String)>> {
    let value = mend(raw)?;
    let items = match value {
        Value::Array(list) => list,
        Value::Object(mut fields) => {
            let listed = ["calls", "tool_calls"]
                .iter()
                .find(|k| fields.get(**k).is_some_and(Value::is_array));
            match listed.and_then(|k| fields.remove(*k)) {
                Some(Value::Array(list)) => list,
                _ => vec![Value::Object(fields)],
            }
        }
        _ => return None,
    };
    let calls: Option<Vec<_>> = items.iter().map(call_in).collect();
    calls.filter(|c| !c.is_empty())
}

fn call_in(item: &Value) -> Option<(String, String)> {
    let item = match item.get("function") {
        Some(inner) if inner.is_object() => inner,
        _ => item,
    };
    let name = ["name", "tool", "tool_name", "function", "function_name"]
        .iter()
        .find_map(|k| item.get(*k).and_then(Value::as_str))
        .filter(|n| !n.trim().is_empty())?;
    let arguments = [
        "arguments",
        "parameters",
        "args",
        "params",
        "input",
        "tool_input",
    ]
    .iter()
    .find_map(|k| item.get(*k));
    let fields = match arguments {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(fields)) => fields.clone(),
        Some(Value::String(text)) if text.trim().is_empty() => Map::new(),
        Some(Value::String(text)) => mend_arguments(text)?,
        Some(_) => return None,
    };
    Some((name.trim().to_string(), Value::Object(fields).to_string()))
}

struct Lenient {
    chars: Vec<char>,
    at: usize,
}

fn closer(open: char) -> Option<char> {
    match open {
        '"' | '\'' => Some(open),
        '“' | '”' => Some('”'),
        '‘' => Some('’'),
        _ => None,
    }
}

fn bare(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '$' | '.')
}

impl Lenient {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: char) -> bool {
        self.space();
        let hit = self.peek() == Some(c);
        self.at += usize::from(hit);
        hit
    }

    fn ended(&mut self) -> bool {
        self.space();
        self.peek().is_none()
    }

    fn value(&mut self, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.space();
        match self.peek()? {
            '{' => self.object(depth),
            '[' => self.list(depth),
            c if closer(c).is_some() => self.string().map(Value::String),
            _ => self.word(),
        }
    }

    /// A closer left off at the very end is put back.
    fn closes(&mut self, close: char) -> bool {
        self.eat(close) || self.ended()
    }

    fn object(&mut self, depth: usize) -> Option<Value> {
        self.at += 1;
        let mut fields = Map::new();
        loop {
            while self.eat(',') {}
            if self.closes('}') {
                return Some(Value::Object(fields));
            }
            let key = self.key()?;
            if !(self.eat(':') || self.eat('=')) {
                return None;
            }
            let value = self.value(depth + 1)?;
            fields.insert(key, value);
            self.space();
            // A missing comma is fine when another key follows.
            match self.peek() {
                None | Some(',' | '}') => {}
                Some(c) if closer(c).is_some() || c.is_alphabetic() => {}
                _ => return None,
            }
        }
    }

    fn list(&mut self, depth: usize) -> Option<Value> {
        self.at += 1;
        let mut items = Vec::new();
        loop {
            while self.eat(',') {}
            if self.closes(']') {
                return Some(Value::Array(items));
            }
            items.push(self.value(depth + 1)?);
            self.space();
            match self.peek() {
                None | Some(',' | ']' | '{' | '[') => {}
                Some(c) if closer(c).is_some() => {}
                _ => return None,
            }
        }
    }

    fn key(&mut self) -> Option<String> {
        if self.peek().and_then(closer).is_some() {
            return self.string();
        }
        let start = self.at;
        while self.peek().is_some_and(bare) {
            self.at += 1;
        }
        (self.at > start).then(|| self.chars[start..self.at].iter().collect())
    }

    fn word(&mut self) -> Option<Value> {
        let start = self.at;
        while self.peek().is_some_and(|c| bare(c) || c == '+') {
            self.at += 1;
        }
        let word: String = self.chars[start..self.at].iter().collect();
        match word.as_str() {
            "true" | "True" | "TRUE" => Some(Value::Bool(true)),
            "false" | "False" | "FALSE" => Some(Value::Bool(false)),
            "null" | "None" | "nil" | "NULL" | "undefined" => Some(Value::Null),
            _ => {
                let number = word.strip_prefix('+').unwrap_or(&word);
                serde_json::from_str::<serde_json::Number>(number)
                    .ok()
                    .map(Value::Number)
            }
        }
    }

    /// A string left open is never closed here: half a command must not run.
    fn string(&mut self) -> Option<String> {
        let open = self.peek()?;
        let close = closer(open)?;
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.at += 1;
            if c == close || (open == '“' && c == '"') {
                return Some(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let e = self.peek()?;
            self.at += 1;
            match e {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                '"' | '\'' | '\\' | '/' => out.push(e),
                'u' => out.push(self.unicode()?),
                // A regex or a Windows path written without escaping.
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        }
    }

    fn hex(&mut self) -> Option<u32> {
        let digits: String = self.chars.get(self.at..self.at + 4)?.iter().collect();
        self.at += 4;
        u32::from_str_radix(&digits, 16).ok()
    }

    fn unicode(&mut self) -> Option<char> {
        let high = self.hex()?;
        if !(0xD800..0xDC00).contains(&high) {
            return char::from_u32(high);
        }
        if self.chars.get(self.at..self.at + 2)? != ['\\', 'u'] {
            return None;
        }
        self.at += 2;
        let low = self.hex()?;
        (0xDC00..0xE000)
            .contains(&low)
            .then(|| char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)))?
    }
}

// ---- 2. schema coercion ----

/// Names models give the same argument.
const ALIASES: &[&[&str]] = &[
    &[
        "path",
        "file_path",
        "filepath",
        "target_file",
        "file",
        "filename",
        "file_name",
        "absolute_path",
        "target",
        "dir",
        "directory",
        "dir_path",
        "directory_path",
        "folder",
        "folder_path",
        "target_directory",
    ],
    &[
        "content",
        "contents",
        "file_content",
        "file_contents",
        "file_text",
        "text",
        "body",
        "data",
    ],
    &["command", "cmd", "command_line", "shell_command", "script"],
    &["old_string", "old_str", "old_text", "old", "search", "find"],
    &[
        "new_string",
        "new_str",
        "new_text",
        "new",
        "replace",
        "replacement",
    ],
    &[
        "pattern",
        "regex",
        "query",
        "q",
        "search",
        "search_query",
        "search_term",
        "glob_pattern",
    ],
    &[
        "limit",
        "max_lines",
        "num_lines",
        "line_count",
        "max_results",
    ],
    &["offset", "start_line", "line_offset"],
    &[
        "working_directory",
        "cwd",
        "workdir",
        "work_dir",
        "working_dir",
    ],
    &["is_background", "background", "run_in_background"],
    &["-i", "ignore_case", "case_insensitive"],
    &["-A", "after_context", "context_after"],
    &["-B", "before_context", "context_before"],
    &["glob", "include", "file_pattern"],
    &["url", "uri", "link", "href"],
    &["patch", "diff", "patch_text"],
];

/// Names models give the same tool.
const TOOL_ALIASES: &[&[&str]] = &[
    &["read_file", "read", "cat", "view_file", "open_file"],
    &["write", "write_file", "create_file", "write_to_file"],
    &[
        "search_replace",
        "edit_file",
        "edit",
        "str_replace",
        "replace_in_file",
        "str_replace_editor",
    ],
    &[
        "run_terminal_command",
        "run_command",
        "execute_command",
        "run_shell_command",
        "shell",
        "bash",
        "terminal",
        "exec",
    ],
    &["list_dir", "list_directory", "list_files", "ls"],
    &["grep", "grep_search", "search_files", "ripgrep"],
    &["glob", "glob_search", "find_files"],
];

fn spelled(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The one name in `known` that `given` plainly means.
fn meant<'a>(given: &str, known: &[&'a str], groups: &[&[&str]]) -> Option<&'a str> {
    let only = |hits: Vec<&'a str>| (hits.len() == 1).then(|| hits[0]);
    let plain = spelled(given);
    // One letter is too little to go on: `-A` and `a` are different things.
    if plain.chars().count() < 2 {
        return None;
    }
    let same: Vec<&str> = known
        .iter()
        .copied()
        .filter(|k| spelled(k) == plain)
        .collect();
    if !same.is_empty() {
        return only(same);
    }
    let mut hits: Vec<&str> = groups
        .iter()
        .filter(|g| g.iter().any(|n| spelled(n) == plain))
        .flat_map(|g| known.iter().copied().filter(|k| g.contains(k)))
        .collect();
    hits.sort_unstable();
    hits.dedup();
    only(hits)
}

/// The offered tool a misspelled or foreign tool name means.
pub(crate) fn mend_name<'a>(name: &str, offered: &[&'a str]) -> Option<&'a str> {
    let name = name.trim();
    let name = ["functions.", "tools.", "functions:", "default_api:"]
        .iter()
        .find_map(|p| name.strip_prefix(p))
        .unwrap_or(name);
    offered
        .iter()
        .copied()
        .find(|o| *o == name)
        .or_else(|| meant(name, offered, TOOL_ALIASES))
}

fn function(tool: &Value) -> &Value {
    tool.get("function").unwrap_or(tool)
}

fn schema_of<'a>(tools: &'a [Value], name: &str) -> Option<&'a Value> {
    tools
        .iter()
        .map(function)
        .find(|t| t["name"] == name)
        .map(|t| &t["parameters"])
}

fn kinds(schema: &Value) -> Vec<&str> {
    match &schema["type"] {
        Value::String(one) => vec![one.as_str()],
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn is_kind(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn whole(n: f64) -> Option<Value> {
    (n.is_finite() && n.fract() == 0.0 && n.abs() < 9e15).then(|| json!(n as i64))
}

/// `value` as the kind `kind` asks for, when it plainly is one.
fn as_kind(kind: &str, value: &Value) -> Option<Value> {
    let text = value.as_str().map(str::trim);
    match kind {
        "integer" => match value {
            Value::Number(n) => whole(n.as_f64()?),
            _ => {
                let t = text?;
                t.parse::<i64>()
                    .map(Value::from)
                    .ok()
                    .or_else(|| whole(t.parse::<f64>().ok()?))
            }
        },
        "number" => match serde_json::from_str::<Value>(text?) {
            Ok(n @ Value::Number(_)) => Some(n),
            _ => None,
        },
        "boolean" => match (value, text.map(str::to_ascii_lowercase).as_deref()) {
            (_, Some("true" | "yes" | "1")) => Some(Value::Bool(true)),
            (_, Some("false" | "no" | "0")) => Some(Value::Bool(false)),
            (Value::Number(n), _) if n.as_i64() == Some(1) => Some(Value::Bool(true)),
            (Value::Number(n), _) if n.as_i64() == Some(0) => Some(Value::Bool(false)),
            _ => None,
        },
        "string" => match value {
            Value::Number(_) | Value::Bool(_) => Some(Value::String(value.to_string())),
            _ => None,
        },
        "array" => match text {
            Some(t) if t.starts_with('[') => mend(t).filter(Value::is_array),
            _ => None,
        },
        "object" => match text {
            Some(t) if t.starts_with('{') => mend(t).filter(Value::is_object),
            _ => None,
        },
        _ => None,
    }
}

fn coerce(schema: &Value, value: &mut Value, depth: usize) {
    if depth > MAX_DEPTH || !schema.is_object() {
        return;
    }
    let kinds = kinds(schema);
    if !kinds.is_empty() && !kinds.iter().any(|k| is_kind(k, value)) {
        let fitted = kinds.iter().find_map(|k| as_kind(k, value)).or_else(|| {
            // One item where a list of them goes.
            let items = &schema["items"];
            let item_kinds = self::kinds(items);
            (kinds.contains(&"array")
                && !value.is_null()
                && item_kinds.iter().any(|k| is_kind(k, value)))
            .then(|| json!([value.clone()]))
        });
        if let Some(fitted) = fitted {
            *value = fitted;
        }
    }
    if let (Some(allowed), Some(given)) = (schema["enum"].as_array(), value.as_str())
        && !allowed.contains(value)
    {
        let plain = spelled(given);
        let mut hits = allowed
            .iter()
            .filter(|a| a.as_str().is_some_and(|a| spelled(a) == plain));
        if let (Some(hit), None) = (hits.next(), hits.next())
            && !plain.is_empty()
        {
            *value = hit.clone();
        }
    }
    match value {
        Value::Object(fields) => coerce_fields(schema, fields, depth + 1),
        Value::Array(items) => {
            for item in items {
                coerce(&schema["items"], item, depth + 1);
            }
        }
        _ => {}
    }
}

fn coerce_fields(schema: &Value, fields: &mut Map<String, Value>, depth: usize) {
    let Some(props) = schema["properties"].as_object().filter(|p| !p.is_empty()) else {
        return;
    };
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let unknown: Vec<String> = fields
        .keys()
        .filter(|k| !props.contains_key(*k))
        .cloned()
        .collect();
    for key in unknown {
        let known: Vec<&str> = props.keys().map(String::as_str).collect();
        let Some(target) = meant(&key, &known, ALIASES) else {
            continue;
        };
        if fields.get(target).is_some_and(|v| !v.is_null()) {
            continue;
        }
        let spec = &props[target];
        let mut value = fields[&key].clone();
        coerce(spec, &mut value, depth);
        let wanted = kinds(spec);
        if wanted.is_empty() || wanted.iter().any(|k| is_kind(k, &value)) {
            fields.remove(&key);
            fields.insert(target.to_string(), value);
        }
    }
    for (key, spec) in props {
        let Some(value) = fields.get_mut(key) else {
            continue;
        };
        let wanted = kinds(spec);
        if value.is_null()
            && !required.contains(&key.as_str())
            && !wanted.is_empty()
            && !wanted.contains(&"null")
        {
            fields.remove(key);
            continue;
        }
        coerce(spec, value, depth);
    }
}

/// Fits `fields` to the argument schema `schema`.
fn fit(schema: &Value, fields: &mut Map<String, Value>) {
    let schema = super::grammar::sanitize_arguments(schema);
    // The arguments wrapped once more.
    if fields.len() == 1
        && let Some((key, inner)) = fields.iter().next()
        && matches!(
            key.as_str(),
            "arguments" | "parameters" | "args" | "params" | "input"
        )
        && schema["properties"].get(key).is_none()
        && schema["properties"]
            .as_object()
            .is_some_and(|p| !p.is_empty())
    {
        let inner = match inner {
            Value::Object(inner) => Some(inner.clone()),
            Value::String(text) => mend_arguments(text),
            _ => None,
        };
        if let Some(inner) = inner {
            *fields = inner;
        }
    }
    coerce_fields(&schema, fields, 0);
}

// ---- judging a reply ----

/// The tools one step's calls are judged against.
pub(crate) struct Judge<'a> {
    tools: &'a [Value],
    conversation: &'a str,
}

/// What is wrong with a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Fault {
    /// Nothing in it can run.
    Unreadable(String),
    /// A call that can be read but doesn't fit its tool.
    Misfit { why: String, call: String },
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    format!("{}…", text.chars().take(max).collect::<String>())
}

impl Judge<'_> {
    /// Mends and fits every call in place. The first fault left over.
    fn check(&self, turn: &mut TurnOutput) -> Option<Fault> {
        let offered = local_harmony::offered_tool_names(self.tools);
        let mut fault = None;
        for call in &mut turn.calls {
            if !offered.contains(&call.name.as_str()) {
                match meant(&call.name, &offered, &[]) {
                    Some(name) => call.name = name.to_string(),
                    // The loop knows tools this request left out.
                    None => continue,
                }
            }
            let Some(schema) = schema_of(self.tools, &call.name) else {
                continue;
            };
            let parsed = if call.arguments.trim().is_empty() {
                Ok(Map::new())
            } else {
                match serde_json::from_str::<Value>(&call.arguments) {
                    Ok(Value::Object(fields)) => Ok(fields),
                    Ok(_) => Err("the arguments are not a JSON object".to_string()),
                    Err(e) => Err(format!("the arguments are not valid JSON ({e})")),
                }
            };
            let (mut fields, mended) = match parsed {
                Ok(fields) => (fields, false),
                Err(why) => match mend_arguments(&call.arguments) {
                    Some(fields) => (fields, true),
                    None => {
                        fault.get_or_insert_with(|| Fault::Misfit {
                            why: format!("{}: {why}", call.name),
                            call: shown(call),
                        });
                        continue;
                    }
                },
            };
            let before = fields.clone();
            fit(schema, &mut fields);
            if mended || fields != before {
                call.arguments = Value::Object(fields).to_string();
            }
            if fault.is_none()
                && let Some(why) = self.miss(call)
            {
                fault = Some(Fault::Misfit {
                    why: format!("{}: {why}", call.name),
                    call: shown(call),
                });
            }
        }
        fault
    }

    fn miss(&self, call: &FunctionCall) -> Option<String> {
        let legacy = (call.name == "todo_write")
            .then(|| {
                crate::session_tools::code_evidence::legacy_kind(self.conversation, &call.arguments)
            })
            .flatten();
        let arguments = legacy.as_deref().unwrap_or(&call.arguments);
        // A request fitted to a small window leaves optional arguments out of
        // the schema, so an unknown one is the loop's to judge.
        tools::local_schema_miss(self.tools, &call.name, arguments)
            .filter(|why| !why.starts_with("unknown field "))
    }
}

fn shown(call: &FunctionCall) -> String {
    format!("{} {}", call.name, clip(&call.arguments, SHOWN_CALL))
}

// ---- 3 and 4. asking again ----

fn reask_body(body: &Value, fault: &Fault) -> Value {
    let why = match fault {
        Fault::Unreadable(why) => clip(why, SHOWN_ERROR),
        Fault::Misfit { why, call } => format!(
            "{}. The call was: {call}. Fix exactly that and send the call again",
            clip(why, SHOWN_ERROR)
        ),
    };
    local_harmony::retry_body_for_parse_failure(body, Some(why.trim_end_matches('.')))
}

// ---- 5. continuing a cut call ----

/// The server one step talks to.
pub(crate) trait Engine {
    /// One more generation, as the server wrote it.
    fn generate(&mut self, body: &mut Value) -> Result<TurnOutput, String>;
    fn prepared(&self) -> Prepared;
    fn set_prepared(&mut self, prepared: Prepared);
    fn stopped(&self) -> bool;
}

/// Where a JSON prefix stops.
#[derive(Debug, Default, PartialEq, Eq)]
struct Open {
    stack: Vec<char>,
    in_string: bool,
}

fn scan(prefix: &str) -> Open {
    let mut open = Open::default();
    let mut escaped = false;
    for c in prefix.chars() {
        if open.in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => open.in_string = false,
                _ => {}
            }
        } else {
            match c {
                '"' => open.in_string = true,
                '{' => open.stack.push('}'),
                '[' => open.stack.push(']'),
                '}' | ']' => {
                    open.stack.pop();
                }
                _ => {}
            }
        }
    }
    open
}

/// `prefix` without an escape the cut split in two.
fn whole_prefix(prefix: &str) -> &str {
    let mut prefix = prefix.trim_end();
    if !scan(prefix).in_string {
        return prefix;
    }
    let bytes = prefix.as_bytes();
    let slashes_before = |end: usize| {
        bytes[..end]
            .iter()
            .rev()
            .take_while(|b| **b == b'\\')
            .count()
    };
    if let Some(at) = prefix.rfind("\\u")
        && prefix.len() - at < 6
        && slashes_before(at) % 2 == 0
    {
        prefix = &prefix[..at];
    }
    if slashes_before(prefix.len()) % 2 == 1 {
        prefix = &prefix[..prefix.len() - 1];
    }
    prefix
}

/// Whether the end of `text` is one short piece over and over: a model stuck
/// in a loop won't finish if it is given more room.
fn loops(text: &str) -> bool {
    let bytes = text.as_bytes();
    let tail = &bytes[bytes.len().saturating_sub(600)..];
    if tail.len() < 400 {
        return false;
    }
    (1..=100).any(|n| tail[n..].iter().zip(tail).all(|(a, b)| a == b))
}

const MARKS: &[&str] = &[
    "<tool_call>",
    "<|tool_call>",
    "<function=",
    "[TOOL_CALLS]",
    "<|python_tag|>",
    "<atem:function_calls>",
];

/// How a cut reply is carried on.
struct Cut {
    body: Value,
    prefix: String,
    mode: Mode,
    /// The tools the cut calls named, which the finished ones must keep.
    names: Vec<String>,
    /// Words before the first call.
    lead: String,
}

fn holds_call(turn: &TurnOutput, mode: Mode) -> bool {
    if !turn.calls.is_empty() {
        return true;
    }
    let text = turn.text.trim_start();
    if mode != Mode::Native {
        let (_, answer) = local_calls::split_json_reply(text);
        let answer = answer.trim_start();
        return answer.starts_with('{') && !answer[1..].trim_start().starts_with("\"reply\"");
    }
    MARKS.iter().any(|m| local_calls::marks(text, m))
}

/// Room for one more generation after `turn`, when the window has any. Asked
/// again, a call gets up to twice the room, or the same room when the window
/// is full.
fn room(body: &Value, caps: &Caps, turn: &TurnOutput, carry: bool) -> Option<u64> {
    let limit = body["max_tokens"].as_u64()?;
    let window = caps.n_ctx?;
    let prompt = match turn.usage.input_tokens {
        0 => (body["messages"].to_string().len() + body["tools"].to_string().len()) as u64 / 3,
        n => n,
    };
    let used = match turn.usage.output_tokens {
        0 => limit,
        n => n,
    };
    let free = window.saturating_sub(prompt + window / 16);
    if carry {
        let left = free.saturating_sub(used).min(limit.max(1_024));
        (left >= MIN_ROOM).then_some(left)
    } else {
        let more = free.min(limit.saturating_mul(2)).max(limit);
        (more >= MIN_ROOM).then_some(more)
    }
}

fn unconstrain(body: &mut Value) {
    if let Some(o) = body.as_object_mut() {
        for key in [
            "tools",
            "tool_choice",
            "parallel_tool_calls",
            "response_format",
            "grammar",
        ] {
            o.remove(key);
        }
    }
}

fn prefill(body: &mut Value, prefix: &str, tokens: u64) -> Option<()> {
    unconstrain(body);
    body["max_tokens"] = json!(tokens);
    body["messages"]
        .as_array_mut()?
        .push(json!({"role": "assistant", "content": prefix}));
    Some(())
}

fn carry_on(body: &Value, prepared: &Prepared, caps: &Caps, turn: &TurnOutput) -> Option<Cut> {
    if prepared.raw {
        return None;
    }
    let tokens = room(body, caps, turn, true)?;
    let mut next = body.clone();
    if let Some((last, done)) = turn.calls.split_last() {
        let partial = whole_prefix(last.arguments.trim_start());
        let open = scan(partial);
        // Too little written to be worth keeping.
        if !partial.starts_with('{') || partial.len() < 16 || loops(partial) {
            return None;
        }
        if open.stack.is_empty() && serde_json::from_str::<Value>(partial).is_err() {
            return None;
        }
        let mut prefix = String::from("{\"calls\":[");
        for call in done {
            serde_json::from_str::<Value>(&call.arguments).ok()?;
            prefix.push_str(&format!(
                "{{\"name\":{},\"arguments\":{}}},",
                json!(call.name),
                call.arguments.trim()
            ));
        }
        prefix.push_str(&format!(
            "{{\"name\":{},\"arguments\":{partial}",
            json!(last.name)
        ));
        let mut shaped = prepared.clone();
        if !shaped.constrain_now(&mut next, caps) {
            return None;
        }
        prefill(&mut next, &prefix, tokens)?;
        return Some(Cut {
            body: next,
            prefix,
            mode: Mode::Constrained,
            names: turn.calls.iter().map(|c| c.name.clone()).collect(),
            lead: turn.text.trim().to_string(),
        });
    }
    let prefix = if prepared.mode == Mode::Native {
        turn.text.trim()
    } else {
        whole_prefix(turn.text.trim_start())
    };
    if loops(prefix) {
        return None;
    }
    prefill(&mut next, prefix, tokens)?;
    Some(Cut {
        body: next,
        prefix: prefix.to_string(),
        mode: prepared.mode,
        names: Vec::new(),
        lead: String::new(),
    })
}

/// The whole text of a carried-on reply. A stream holds only the new part and
/// a single response holds both.
fn joined(prefix: &str, more: &str) -> String {
    if more.starts_with(prefix) {
        more.to_string()
    } else {
        format!("{prefix}{more}")
    }
}

/// The first JSON value of `text`, with the closers at its end put right.
fn closed_json(text: &str) -> Option<String> {
    let text = unfence(text.trim());
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    if let Some(Ok(_)) = values.next() {
        return Some(text[..values.byte_offset()].to_string());
    }
    let open = scan(text);
    if open.in_string {
        return None;
    }
    // Models miscount the closers at the end, so those are counted again.
    let body = text.trim_end_matches(|c: char| matches!(c, '}' | ']' | ',') || c.is_whitespace());
    let open = scan(body);
    let closed: String = body
        .chars()
        .chain(open.stack.iter().rev().copied())
        .collect();
    mend(&closed).map(|v| v.to_string())
}

// ---- the sequence ----

fn settle(mut turn: TurnOutput, prepared: &Prepared, tools: &[Value]) -> (TurnOutput, Settled) {
    crate::prompt::local::decode_fallback(&mut turn, prepared);
    let reader = Reader {
        family: prepared.known,
        json_only: prepared.mode != Mode::Native,
    };
    let settled = local_calls::settle_mending(&mut turn, tools, reader);
    (turn, settled)
}

enum Read {
    Sound(TurnOutput),
    Faulty(TurnOutput, Fault),
    /// The server couldn't parse what the model wrote.
    Refused(String),
    Cut(TurnOutput),
}

fn read(turn: TurnOutput, prepared: &Prepared, judge: &Judge<'_>) -> Read {
    if turn.truncated {
        if holds_call(&turn, prepared.mode) {
            return Read::Cut(turn);
        }
        return match settle_cut(turn, prepared, judge.tools) {
            (turn, Settled::Malformed(why)) => Read::Faulty(turn, Fault::Unreadable(why)),
            (turn, _) => Read::Sound(turn),
        };
    }
    match settle(turn, prepared, judge.tools) {
        (turn, Settled::Malformed(why)) => Read::Faulty(turn, Fault::Unreadable(why)),
        (mut turn, _) => match judge.check(&mut turn) {
            Some(fault) => Read::Faulty(turn, fault),
            None => Read::Sound(turn),
        },
    }
}

fn unreadable(why: &str) -> String {
    format!("{}: {why}", local_harmony::UNREADABLE_TOOL_CALL)
}

/// Runs one step's reply through repair. `first` is what the server answered
/// `body` with, unsettled.
pub(crate) fn recover(
    engine: &mut dyn Engine,
    body: &Value,
    caps: &Caps,
    tools: &[Value],
    conversation: &str,
    first: Result<TurnOutput, String>,
) -> Result<TurnOutput, String> {
    let judge = Judge {
        tools,
        conversation,
    };
    let start = engine.prepared();
    let mut spent = Usage::default();
    let mut now = match first {
        Ok(turn) => {
            spent.add(&turn.usage);
            read(turn, &start, &judge)
        }
        Err(err) if local_harmony::is_tool_parse_error(&err) && !engine.stopped() => {
            Read::Refused(err)
        }
        Err(err) => return Err(err),
    };
    let finish = |mut turn: TurnOutput, spent: &Usage, outcome: Outcome| {
        turn.usage = spent.clone();
        note(conversation, outcome);
        Ok(turn)
    };

    // The body and shape the current reply came from.
    let mut sent = (body.clone(), start.clone());
    let mut kept: Option<TurnOutput> = None;
    let mut asked = 0;
    let mut carried = false;
    let mut quiet = false;

    let mut extra = 0;
    while extra < MAX_EXTRA && !engine.stopped() {
        extra += 1;
        let fault = match &now {
            Read::Sound(_) => break,
            Read::Cut(turn) => {
                let (from, shape) = (&sent.0, &sent.1);
                let cut = (!carried)
                    .then(|| carry_on(from, shape, caps, turn))
                    .flatten();
                carried = true;
                if let Some(mut cut) = cut {
                    let mut free = shape.clone();
                    free.mode = cut.mode;
                    engine.set_prepared(free.clone());
                    let more = engine.generate(&mut cut.body);
                    engine.set_prepared(shape.clone());
                    if engine.stopped() {
                        return Err(more.err().unwrap_or_else(|| "cancelled".into()));
                    }
                    if let Ok(more) = more {
                        spent.add(&more.usage);
                        if let Some(done) = finished(&cut, turn, more, &free, &judge) {
                            return finish(done, &spent, Outcome::Sound);
                        }
                    }
                    continue;
                }
                let Some(tokens) = room(body, caps, turn, false) else {
                    match settle_cut(turn.clone(), shape, tools) {
                        (turn, Settled::Malformed(why)) => {
                            now = Read::Faulty(turn, Fault::Unreadable(why));
                            extra -= 1;
                        }
                        _ => break,
                    }
                    continue;
                };
                let mut next = if body["max_tokens"].as_u64() == Some(tokens) {
                    reask_body(body, &Fault::Unreadable(TOO_LONG.into()))
                } else {
                    body.clone()
                };
                next["max_tokens"] = json!(tokens);
                crate::prompt::local::disable_thinking(&mut next, caps);
                if let Some(sampling) = &start.retry_sampling {
                    crate::route::local_repeat::apply_family_sampling(&mut next, sampling);
                }
                engine.set_prepared(start.clone());
                let again = engine.generate(&mut next);
                if engine.stopped() {
                    return Err(again.err().unwrap_or_else(|| "cancelled".into()));
                }
                let Ok(again) = again else { break };
                spent.add(&again.usage);
                match read(again, &engine.prepared(), &judge) {
                    Read::Sound(done) if !done.truncated => {
                        return finish(done, &spent, Outcome::Sound);
                    }
                    _ => break,
                }
            }
            Read::Faulty(turn, fault) => {
                if matches!(fault, Fault::Misfit { .. }) {
                    kept = Some(turn.clone());
                }
                fault.clone()
            }
            Read::Refused(err) => Fault::Unreadable(err.clone()),
        };
        let mut next = reask_body(body, &fault);
        let mut shape = start.clone();
        shape.fit_retry(body, &mut next, caps);
        if asked > 0 {
            shape.constrain_now(&mut next, caps);
        }
        if quiet {
            crate::prompt::local::disable_thinking(&mut next, caps);
        }
        asked += 1;
        engine.set_prepared(shape.clone());
        let again = engine.generate(&mut next);
        shape = engine.prepared();
        if engine.stopped() {
            return Err(again.err().unwrap_or_else(|| "cancelled".into()));
        }
        now = match again {
            Ok(turn) => {
                spent.add(&turn.usage);
                match read(turn, &shape, &judge) {
                    // An empty answer to the second ask says nothing new.
                    Read::Sound(t)
                        if kept.is_some() && t.calls.is_empty() && t.text.trim().is_empty() =>
                    {
                        now
                    }
                    // A cut retry doesn't replace a call that can be read.
                    Read::Cut(_) if kept.is_some() => now,
                    other => {
                        sent = (next, shape);
                        other
                    }
                }
            }
            Err(err) if local_harmony::is_tool_parse_error(&err) => Read::Refused(err),
            Err(err) if err == crate::prompt::local::THINKING_EXCEEDED && asked == 1 => {
                // The next ask goes without thinking.
                quiet = true;
                now
            }
            Err(err) => {
                if kept.is_some() || asked > 1 {
                    break;
                }
                return Err(err);
            }
        };
    }

    match now {
        Read::Sound(turn) => finish(turn, &spent, Outcome::Sound),
        Read::Faulty(turn, Fault::Misfit { .. }) => finish(turn, &spent, Outcome::Failed),
        Read::Cut(turn) => match settle_cut(turn, &sent.1, tools) {
            // The loop holds a cut call and asks for the step again.
            (_, Settled::Malformed(why)) => Err(unreadable(&why)),
            (turn, _) => finish(turn, &spent, Outcome::Failed),
        },
        Read::Faulty(_, Fault::Unreadable(why)) => match kept {
            Some(turn) => finish(turn, &spent, Outcome::Failed),
            None => Err(unreadable(&why)),
        },
        Read::Refused(err) => match kept {
            Some(turn) => finish(turn, &spent, Outcome::Failed),
            None => Err(err),
        },
    }
}

fn settle_cut(mut turn: TurnOutput, prepared: &Prepared, tools: &[Value]) -> (TurnOutput, Settled) {
    let reader = Reader {
        family: prepared.known,
        json_only: prepared.mode != Mode::Native,
    };
    let settled = local_calls::settle_turn(&mut turn, tools, reader);
    (turn, settled)
}

/// The cut reply `turn` completed by `more`, when that gives calls that fit.
fn finished(
    cut: &Cut,
    turn: &TurnOutput,
    more: TurnOutput,
    shape: &Prepared,
    judge: &Judge<'_>,
) -> Option<TurnOutput> {
    if more.truncated || (more.text.trim().is_empty() && more.calls.is_empty()) {
        return None;
    }
    let mut whole = turn.clone();
    whole.truncated = false;
    whole.truncate_reason = None;
    whole.calls = more.calls;
    let text = joined(&cut.prefix, &more.text);
    whole.text = if cut.mode == Mode::Native {
        text
    } else {
        let (thought, answer) = local_calls::split_json_reply(&text);
        if whole.reasoning.is_empty() {
            whole.reasoning = thought;
        }
        closed_json(&answer)?
    };
    match read(whole, shape, judge) {
        Read::Sound(mut done) if !done.calls.is_empty() => {
            let same = cut
                .names
                .iter()
                .zip(&done.calls)
                .all(|(name, call)| *name == call.name);
            if !same || done.calls.len() < cut.names.len() {
                return None;
            }
            if !cut.names.is_empty() {
                done.text = cut.lead.clone();
                // Only the calls that were begun: a free continuation may ramble on.
                done.calls.truncate(cut.names.len());
            }
            Some(done)
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests;
