//! Finds the tool calls and JSON objects in a local reply, in one pass from
//! left to right.
//!
//! A call is read to its own end before anything else looks at the text, so
//! markup inside its arguments is never taken for markup of the reply. Code
//! blocks and words between backticks are passed over: a call there is an
//! example, and showing one must never run a tool.

use serde_json::{json, Value};

use nyx_core::reply_code::{after_code, starts_line, PAIRS};

use super::local_calls::{json_arguments, json_call, offered_name, Written};
use crate::prompt::local::CallSyntax;

/// How deep a call's arguments may nest.
const MAX_DEPTH: usize = 64;

const MISTRAL_MARK: &str = "[TOOL_CALLS]";

const GEMMA_MARKS: [(&str, &str); 2] = [
    ("<|tool_call>", "<tool_call|>"),
    ("<start_function_call>", "<end_function_call>"),
];

/// A stretch of the reply that belongs together.
pub(super) struct Span {
    pub(super) at: usize,
    pub(super) end: usize,
    pub(super) kind: Kind,
}

pub(super) enum Kind {
    /// Markup that calls tools.
    Calls(Vec<Written>),
    /// A JSON object nothing marks as a call. It can be the answer.
    Json(Value),
}

/// What a reader took: the calls, and how many bytes they cover.
type Read = Option<(Vec<Written>, usize)>;

pub(super) fn spans(text: &str, syntaxes: &[CallSyntax], offered: &[&str]) -> Vec<Span> {
    let mut found = Vec::new();
    let mut at = 0;
    // JSON that runs off the end does so from every `{` inside it too.
    let mut json_cut = false;
    let mixed = syntaxes.contains(&CallSyntax::Mixed);
    let starts: &[char] = if mixed {
        &['<', '[', '{', '`', '~', 'c']
    } else {
        &['<', '[', '{', '`', '~']
    };
    while let Some(step) = text[at..].find(starts) {
        at += step;
        let rest = &text[at..];
        if rest.starts_with('c') {
            match bare_gemma(text, at, offered) {
                Some((calls, len)) => {
                    let end = at + len;
                    found.push(Span {
                        at,
                        end,
                        kind: Kind::Calls(calls),
                    });
                    at = end;
                }
                None => at += 1,
            }
            continue;
        }
        if rest.starts_with(['`', '~']) {
            at = after_code(text, at);
            continue;
        }
        let read = if let Some(fields) = rest.strip_prefix('{') {
            let object = fields.trim_start().starts_with('"') && !json_cut;
            match object.then(|| first_json(rest)).flatten() {
                Some(Ok((value, len))) => Some((Kind::Json(value), len)),
                Some(Err(e)) => {
                    json_cut = e.is_eof();
                    None
                }
                None => None,
            }
        } else {
            syntaxes
                .iter()
                .find_map(|syntax| match syntax {
                    CallSyntax::Harmony | CallSyntax::Muse => None,
                    CallSyntax::Gemma => gemma(rest, offered),
                    CallSyntax::Mistral => mistral(rest, offered),
                    CallSyntax::Tags => tags(text, at, offered),
                    CallSyntax::Json => python_tag(text, at),
                    CallSyntax::Mixed => mixed_call(rest, offered),
                })
                // With no tools on offer, markup that can't be read is words.
                .filter(|(calls, _)| {
                    !offered.is_empty() || calls.iter().all(|call| call.arguments.is_ok())
                })
                .map(|(calls, len)| (Kind::Calls(calls), len))
        };
        match read {
            Some((kind, len)) => {
                let end = at + len;
                found.push(Span { at, end, kind });
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

fn thinking_end(text: &str) -> Option<usize> {
    PAIRS.iter().filter_map(|(_, close)| text.find(close)).min()
}

/// Where a call that can't be read ends: at its closer, or where the thinking
/// around it does.
fn broken_end(text: &str, close: &str) -> usize {
    let ends = [text.find(close), thinking_end(text)];
    ends.into_iter().flatten().min().unwrap_or(text.len())
}

/// `end`, moved past `close` when that comes next. Models can write a bracket
/// too many before it.
fn past(text: &str, end: usize, close: &str) -> usize {
    let after = &text[end..];
    let extra = |c: char| c.is_whitespace() || matches!(c, '}' | ']');
    match after.trim_start_matches(extra).strip_prefix(close) {
        Some(rest) => text.len() - rest.len(),
        None => end,
    }
}

/// A word that can name a tool, prefix included.
fn tool_word(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
}

/// `text` starts with the name of a tool on offer and something like its
/// arguments.
fn starts_with_tool(text: &str, offered: &[&str]) -> bool {
    let text = text.trim_start();
    let end = text.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')));
    let (name, after) = text.split_at(end.unwrap_or(text.len()));
    after.trim_start().starts_with(['(', '{', '[', '`']) && offered_name(name, offered).is_some()
}

/// The JSON value `text` starts with, and its length.
fn first_json(text: &str) -> Option<Result<(Value, usize), serde_json::Error>> {
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let value = values.next()?;
    Some(value.map(|value| (value, values.byte_offset())))
}

fn leading_json(text: &str) -> Option<(Value, usize)> {
    first_json(text)?.ok()
}

/// The calls in one JSON value: an object, or a list of them.
fn listed(value: &Value, unnamed: &str) -> Vec<Written> {
    let items = value.as_array().map_or(std::slice::from_ref(value), |v| v);
    items
        .iter()
        .map(|item| json_call(item).unwrap_or_else(|| Written::broken(unnamed, &item.to_string())))
        .collect()
}

/// Qwen, Hermes and Nemotron. Markup that names no tool (`<some_tag>{…}`) is
/// left in the text, where the run loop has its own note about it.
fn tags(text: &str, at: usize, offered: &[&str]) -> Read {
    const CLOSE: &str = "</tool_call>";
    const CUT: &str = "the <tool_call> block is cut off or its parameters are not closed";
    let rest = &text[at..];
    let Some(inner) = rest.strip_prefix("<tool_call>") else {
        if !rest.starts_with("<function=") {
            return named_tag(rest, offered);
        }
        return function(rest, false).or_else(|| {
            let end = broken_end(rest, "</function>");
            starts_line(text, at).then(|| {
                (
                    vec![Written::broken(CUT, &rest[..end])],
                    past(rest, end, "</function>"),
                )
            })
        });
    };
    let open = rest.len() - inner.len();
    let broken = |why: &str| {
        let end = broken_end(inner, CLOSE);
        let call = Written::broken(why, &inner[..end]);
        (vec![call], open + past(inner, end, CLOSE))
    };
    let mut calls = Vec::new();
    let mut end = 0;
    loop {
        let next = inner[end..].trim_start();
        let read = if next.starts_with(['{', '[']) {
            let Some((value, len)) = leading_json(next) else {
                let body = inner[..broken_end(inner, CLOSE)].trim();
                let why = json_arguments(body).err();
                let why = why.unwrap_or_else(|| "not valid JSON".into());
                return Some(broken(&format!("the <tool_call> block is {why}")));
            };
            Some((
                listed(&value, "the <tool_call> block has no tool name"),
                len,
            ))
        } else if next.starts_with("<function=") {
            function(next, true)
        } else {
            named_tag(next, offered)
        };
        let Some((more, len)) = read else {
            break;
        };
        calls.extend(more);
        end = inner.len() - next.len() + len;
    }
    if !calls.is_empty() {
        return Some((calls, open + past(inner, end, CLOSE)));
    }
    (inner.trim().is_empty() || starts_line(text, at) || starts_with_tool(inner, offered))
        .then(|| broken(CUT))
}

/// `<function=NAME><parameter=KEY>VALUE</parameter></function>`
fn function(rest: &str, wrapped: bool) -> Read {
    const CLOSE: &str = "</function>";
    let (name, body) = rest.strip_prefix("<function=")?.split_once('>')?;
    if !tool_word(name) {
        return None;
    }
    let close = body.find(CLOSE);
    let wrapper = body.find("</tool_call>").filter(|_| wrapped);
    let len = match (close, wrapper) {
        (Some(close), wrapper) if wrapper.is_none_or(|end| close < end) => close + CLOSE.len(),
        (_, Some(end)) => end,
        // Never closed: the call is what its parameters are.
        _ => body.rfind("</parameter>")? + "</parameter>".len(),
    };
    // Named in the thinking, it is not the start of the call that follows.
    let inside = &body[..len];
    if let Some(end) = thinking_end(inside) {
        let first = inside.find("<parameter=").unwrap_or(len);
        if end < first
            || ["<function=", "<tool_call>"]
                .iter()
                .any(|open| inside[end..].contains(open))
        {
            return None;
        }
    }
    let len = rest.len() - body.len() + len;
    let inside = inside.strip_suffix(CLOSE).unwrap_or(inside);
    if wrapped && inside.trim().is_empty() {
        // A tool without parameters.
        return Some((vec![Written::new(name, "")], len));
    }
    let calls: Vec<Written> = nyx_core::tool_tags::written_calls(&rest[..len])
        .iter()
        .map(|call| Written {
            raw: inside.trim().to_string(),
            ..Written::new(&call.name, &call.body)
        })
        .collect();
    (!calls.is_empty()).then_some((calls, len))
}

/// The text of parameter `key` in the body of a `<function=…>` call.
pub(super) fn xml_value<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    if !body.starts_with("<parameter=") {
        return None;
    }
    let (_, after) = body.split_once(&format!("<parameter={key}>"))?;
    let value = after.split_once("</parameter>").map_or(after, |(v, _)| v);
    let value = value.strip_prefix('\n').unwrap_or(value);
    Some(value.strip_suffix('\n').unwrap_or(value))
}

/// A call of any family that `text` starts with, when every call in it can
/// run.
fn any_call(text: &str, offered: &[&str]) -> Read {
    let read = if text.starts_with("<atem:") {
        let close = if text.starts_with("<atem:function_calls>") {
            "</atem:function_calls>"
        } else {
            "</atem:invoke>"
        };
        let end = text.find(close)? + close.len();
        Some((super::local_calls::atem_calls(&text[..end]), end))
    } else if text.starts_with("call:") {
        let mut reader = GemmaArgs { text, at: 0 };
        let (name, arguments) = reader.call().ok()?;
        let end = GEMMA_MARKS
            .iter()
            .map(|(_, close)| past(text, reader.at, close))
            .max()
            .unwrap_or(reader.at);
        Some((vec![Written::new(&name, &arguments.to_string())], end))
    } else {
        gemma(text, offered)
            .or_else(|| mistral(text, offered))
            .or_else(|| tags(text, 0, offered))
            .or_else(|| python_tag(text, 0))
    };
    read.filter(|(calls, _)| {
        !calls.is_empty()
            && calls
                .iter()
                .all(|call| call.arguments.is_ok() && offered_name(&call.name, offered).is_some())
    })
}

/// The markers a call of another family can stand in.
const WRAPPERS: [(&str, &str); 5] = [
    ("<tool_call>", "</tool_call>"),
    ("<|tool_call>", "<tool_call|>"),
    ("<start_function_call>", "<end_function_call>"),
    ("<|python_tag|>", "<|eom_id|>"),
    (MISTRAL_MARK, "</s>"),
];

/// Whether `words`, left after the calls were taken out, hold such a marker.
pub(super) fn left_wrapper(words: &str) -> bool {
    WRAPPERS.iter().any(|(open, _)| words.contains(open))
}

/// One family's marker around another family's call.
fn mixed_call(rest: &str, offered: &[&str]) -> Read {
    let (open, close) = WRAPPERS.iter().find(|(open, _)| rest.starts_with(open))?;
    let inner = &rest[open.len()..];
    let part = inner.trim_start();
    let lead = rest.len() - part.len();
    let (calls, end) = any_call(part, offered)?;
    Some((calls, lead + past(part, end, close)))
}

/// A Gemma call that lost its opener: `call:NAME{key:<|"|>value<|"|>}`.
fn bare_gemma(text: &str, at: usize, offered: &[&str]) -> Read {
    let rest = &text[at..];
    if !rest.starts_with("call:") || text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    offered_name(gemma_name(rest)?, offered)?;
    let (calls, end) = any_call(rest, offered)?;
    let written = &rest[..end];
    let marked = ["<|\"|>", "<escape>", "<tool_call|>", "<end_function_call>"]
        .iter()
        .any(|mark| written.contains(mark));
    marked.then_some((calls, end))
}

/// `<NAME>{…}</NAME>` or `<NAME/>`, for a tool on offer. A one-word name is
/// left alone: it can be HTML.
fn named_tag(rest: &str, offered: &[&str]) -> Read {
    let (name, tail) = offered
        .iter()
        .filter(|name| name.contains('_'))
        .find_map(|name| {
            let tail = rest.strip_prefix('<')?.strip_prefix(name)?;
            tail.trim_start()
                .starts_with(['>', '/'])
                .then_some((*name, tail))
        })?;
    if let Some(after) = tail.trim_start().strip_prefix("/>") {
        return Some((vec![Written::new(name, "")], rest.len() - after.len()));
    }
    let body = tail.strip_prefix('>')?;
    let open = rest.len() - body.len();
    let close = format!("</{name}>");
    let words = body.trim_start();
    let end = match words.chars().next() {
        Some('{' | '[') => match leading_json(words) {
            Some((_, len)) => body.len() - words.len() + len,
            None => broken_end(body, &close),
        },
        Some('<') => body.find(&close)?,
        _ => return None,
    };
    let call = Written::new(name, &body[..end]);
    Some((vec![call], open + past(body, end, &close)))
}

/// Llama 3 marks a call it means to run with `<|python_tag|>`.
fn python_tag(text: &str, at: usize) -> Read {
    let rest = &text[at..];
    let inner = rest.strip_prefix("<|python_tag|>")?;
    let open = rest.len() - inner.len();
    let mut calls = Vec::new();
    let mut end = 0;
    loop {
        let next = inner[end..].trim_start_matches(|c: char| c == ';' || c.is_whitespace());
        let read = leading_json(next).and_then(|(item, len)| Some((json_call(&item)?, len)));
        let Some((call, len)) = read else {
            break;
        };
        calls.push(call);
        end = inner.len() - next.len() + len;
    }
    if calls.is_empty() {
        let object = inner.trim_start().starts_with('{');
        if !(object || inner.trim().is_empty() || starts_line(text, at)) {
            return None;
        }
        end = broken_end(inner, "<|eom_id|>").min(broken_end(inner, "<|eot_id|>"));
        let why = match json_arguments(&inner[..end]) {
            Err(why) => format!("the call is {why}"),
            Ok(_) => "the call has no tool name".into(),
        };
        calls.push(Written::broken(&why, &inner[..end]));
    }
    for close in ["<|eom_id|>", "<|eot_id|>"] {
        end = past(inner, end, close);
    }
    Some((calls, open + end))
}

/// `[TOOL_CALLS]NAME[ARGS]{…}`, or a list of JSON calls after the marker.
fn mistral(rest: &str, offered: &[&str]) -> Read {
    const ARGS: &str = "[ARGS]";
    let inner = rest.strip_prefix(MISTRAL_MARK)?;
    let open = rest.len() - inner.len();
    let part = inner.trim_start();
    let lead = open + inner.len() - part.len();
    if part.is_empty() {
        let call = Written::broken("the [TOOL_CALLS] call is cut off", "");
        return Some((vec![call], rest.len()));
    }
    if let Some(list) = part.strip_prefix('[') {
        let list = list.trim_start();
        if !(list.is_empty() || list.starts_with('{')) {
            return None;
        }
        let (calls, end) = match leading_json(part) {
            Some((value, len)) => (listed(&value, "the call has no tool name"), len),
            None => {
                let end = broken_end(part, MISTRAL_MARK);
                let why = "the [TOOL_CALLS] list is not valid JSON";
                (vec![Written::broken(why, &part[..end])], end)
            }
        };
        return Some((calls, lead + past(part, end, "</s>")));
    }
    if part.starts_with('{') {
        return Some(object(part, MISTRAL_MARK, "</s>", lead));
    }
    let args = part.find(ARGS);
    let stops = [
        args,
        part.find('{'),
        part.find(MISTRAL_MARK),
        part.find("</s>"),
    ];
    let stop = stops.into_iter().flatten().min().unwrap_or(part.len());
    let name = part[..stop].split("[CALL_ID]").next().unwrap_or("").trim();
    let marked = args == Some(stop);
    if !tool_word(name) && !(marked && name.is_empty()) {
        return starts_with_tool(part, offered).then(|| {
            let end = broken_end(part, MISTRAL_MARK);
            let why = "the [TOOL_CALLS] call has no JSON arguments";
            (vec![Written::broken(why, &part[..end])], lead + end)
        });
    }
    let raw = part[stop..].strip_prefix(ARGS).unwrap_or(&part[stop..]);
    let raw_at = part.len() - raw.len();
    let (raw, end) = if !marked && !raw.starts_with('{') {
        ("", stop)
    } else {
        let value = raw.trim_start();
        let len = match leading_json(value) {
            Some((_, len)) => raw.len() - value.len() + len,
            None => broken_end(raw, MISTRAL_MARK),
        };
        (&raw[..len], raw_at + len)
    };
    let call = if name.is_empty() {
        Written::broken("the [TOOL_CALLS] call has no tool name", &part[..end])
    } else if raw.trim().is_empty() && marked {
        Written {
            arguments: Err("missing".into()),
            ..Written::new(name, "")
        }
    } else {
        Written::new(name, raw)
    };
    Some((vec![call], lead + past(part, end, "</s>")))
}

/// `{"name": …}`, once or more, after a marker that has a format of its own.
fn object(part: &str, stop: &str, close: &str, lead: usize) -> (Vec<Written>, usize) {
    let (calls, end) = match leading_json(part) {
        Some((value, len)) => {
            let mut calls = listed(&value, "the call has no tool name");
            let mut end = len;
            loop {
                let next = part[end..]
                    .trim_start_matches(|c: char| matches!(c, ',' | ';') || c.is_whitespace());
                let read =
                    leading_json(next).and_then(|(item, len)| Some((json_call(&item)?, len)));
                let Some((call, len)) = read else {
                    break;
                };
                calls.push(call);
                end = part.len() - next.len() + len;
            }
            (calls, end)
        }
        None => {
            let end = broken_end(part, stop);
            let why = json_arguments(&part[..end]).err();
            let why = why.unwrap_or_else(|| "not valid JSON".into());
            let call = Written::broken(&format!("the call is {why}"), &part[..end]);
            (vec![call], end)
        }
    };
    (calls, lead + past(part, end, close))
}

fn gemma(rest: &str, offered: &[&str]) -> Read {
    let (open, close) = GEMMA_MARKS
        .iter()
        .find(|(open, _)| rest.starts_with(open))?;
    let inner = &rest[open.len()..];
    let words = inner.trim_start();
    if words.starts_with('{') {
        let lead = rest.len() - words.len();
        return Some(object(words, close, close, lead));
    }
    let mut reader = GemmaArgs { text: inner, at: 0 };
    let (name, arguments, end) = match reader.call() {
        // A readable call says where it ends. Otherwise the closer does.
        Ok((name, arguments)) => (name, Ok(arguments.to_string()), reader.at),
        Err(why) => {
            let name = gemma_name(inner);
            let marked =
                words.is_empty() || words.starts_with("call:") || starts_with_tool(words, offered);
            if name.is_none() && !marked {
                return None;
            }
            let name = name.unwrap_or_default().to_string();
            (name, Err(why), broken_end(inner, close))
        }
    };
    let call = Written {
        name,
        arguments,
        raw: inner[..end].trim().to_string(),
    };
    Some((vec![call], open.len() + past(inner, end, close)))
}

fn gemma_name(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let text = text.strip_prefix("call:").unwrap_or(text);
    let name = text[..text.find('{')?].trim();
    tool_word(name).then_some(name)
}

/// Reads `call:NAME{key:value,…}`. Text sits between `<|"|>` (Gemma 4),
/// `<escape>` (FunctionGemma) or plain quotes.
struct GemmaArgs<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> GemmaArgs<'a> {
    fn call(&mut self) -> Result<(String, Value), String> {
        let name = gemma_name(self.text).ok_or("the call has no tool name or arguments")?;
        self.at = self.text.find('{').unwrap_or(0);
        Ok((name.to_string(), self.value(0)?))
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn skip_space(&mut self) {
        self.at = self.text.len() - self.rest().trim_start().len();
    }

    /// Steps over `token` when it comes next.
    fn eat(&mut self, token: &str) -> bool {
        self.skip_space();
        let found = self.rest().starts_with(token);
        if found {
            self.at += token.len();
        }
        found
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err("nested too deep".into());
        }
        if self.eat("{") {
            let mut fields = serde_json::Map::new();
            while !self.eat("}") {
                let key = self.key()?;
                fields.insert(key, self.value(depth + 1)?);
                if !self.eat(",") && !self.rest().starts_with('}') {
                    return Err(self.stuck("a comma or }"));
                }
            }
            return Ok(Value::Object(fields));
        }
        if self.eat("[") {
            let mut items = Vec::new();
            while !self.eat("]") {
                items.push(self.value(depth + 1)?);
                if !self.eat(",") && !self.rest().starts_with(']') {
                    return Err(self.stuck("a comma or ]"));
                }
            }
            return Ok(Value::Array(items));
        }
        if let Some(text) = self.quoted()? {
            return Ok(Value::String(text));
        }
        let end = self.rest().find([',', '}', ']']);
        let end = end.ok_or_else(|| self.stuck("the end of a value"))?;
        let bare = self.rest()[..end].trim();
        self.at += end;
        Ok(serde_json::from_str(bare).unwrap_or_else(|_| json!(bare)))
    }

    fn key(&mut self) -> Result<String, String> {
        let key = match self.quoted()? {
            Some(key) => key,
            None => {
                let end = self.rest().find([':', ',', '{', '}']);
                let end = end.unwrap_or(self.rest().len());
                let key = self.rest()[..end].trim().to_string();
                self.at += end;
                key
            }
        };
        if key.is_empty() || !self.eat(":") {
            return Err(self.stuck("a key and a colon"));
        }
        Ok(key)
    }

    fn quoted(&mut self) -> Result<Option<String>, String> {
        for mark in ["<|\"|>", "<escape>"] {
            if self.eat(mark) {
                let end = self.rest().find(mark);
                let end = end.ok_or_else(|| self.stuck("the end of a text value"))?;
                let text = self.rest()[..end].to_string();
                self.at += end + mark.len();
                return Ok(Some(text));
            }
        }
        if !self.rest().starts_with('"') {
            return Ok(None);
        }
        match leading_json(self.rest()) {
            Some((Value::String(text), end)) => {
                self.at += end;
                Ok(Some(text))
            }
            _ => Err(self.stuck("the end of a text value")),
        }
    }

    fn stuck(&self, wanted: &str) -> String {
        format!(
            "cut off or misplaced: {wanted} was expected at character {}",
            self.at
        )
    }
}
