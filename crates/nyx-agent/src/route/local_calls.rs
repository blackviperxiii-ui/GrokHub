//! Reads what a local model wrote into its reply as text: thinking and tool
//! calls, in the way its family writes them.
//!
//! `llama-server` parses both for the templates it knows. For the rest, and
//! when a model strays from its own format, the markup lands in the reply.
//! [`settle_turn`] moves it where it belongs. A call that can't be read is
//! never dropped: it comes back as [`Settled::Malformed`] with the reason, or,
//! next to calls that can be read, as a call that fails and says why.

use serde_json::{json, Value};

use super::local_harmony::offered_tool_names;
use crate::client::{FunctionCall, TurnOutput};
use crate::prompt::local::{CallSyntax, Family};

/// The name of a call whose own name could not be read.
const NO_NAME: &str = "unreadable_tool_call";

/// How deep a call's arguments may nest.
const MAX_DEPTH: usize = 64;

/// What looking for tool calls in a local reply came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Settled {
    /// No calls were written as text, or the turn already had its calls.
    None,
    /// This many calls were read out of the text into `turn.calls`.
    Recovered(usize),
    /// The model tried to call a tool and nothing could be run. Says why.
    Malformed(String),
}

/// One tool call read out of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Written {
    /// Blank when the text has no readable name.
    pub(super) name: String,
    /// The arguments as one JSON object, or why they aren't one.
    pub(super) arguments: Result<String, String>,
    /// The arguments as the model wrote them.
    pub(super) raw: String,
}

impl Written {
    pub(super) fn new(name: &str, raw: &str) -> Self {
        Self {
            name: name.trim().to_string(),
            arguments: json_arguments(raw),
            raw: raw.trim().to_string(),
        }
    }

    pub(super) fn broken(why: &str, raw: &str) -> Self {
        Self {
            name: String::new(),
            arguments: Err(why.to_string()),
            raw: raw.trim().to_string(),
        }
    }
}

/// A reply taken apart.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Parsed {
    pub(super) calls: Vec<Written>,
    /// The words for the person, without the markup.
    pub(super) text: String,
    pub(super) thought: String,
}

/// How to read this turn's reply.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Reader {
    /// The family, when the template or the model name showed it.
    pub(crate) family: Option<Family>,
    /// The request asked for one JSON object, so JSON that can't be read is a
    /// broken call and not an answer.
    pub(crate) json_only: bool,
}

/// Moves inline thinking into `turn.reasoning` and written tool calls into
/// `turn.calls`, and leaves only the words in `turn.text`.
pub(crate) fn settle_turn(turn: &mut TurnOutput, tools: &[Value], reader: Reader) -> Settled {
    let offered = offered_tool_names(tools);
    let parsed = parse_reply(&turn.text, reader, &offered);
    if !turn.calls.is_empty() || offered.is_empty() {
        let unnamed = turn.calls.iter().filter(|c| c.name.trim().is_empty());
        if unnamed.count() == turn.calls.len() && !turn.calls.is_empty() {
            return Settled::Malformed("the call has no tool name".into());
        }
        for call in &mut turn.calls {
            if call.name.trim().is_empty() {
                call.name = NO_NAME.into();
            }
        }
        // With no tools on offer, a reply that is only a call stays as it came.
        let only_call = !parsed.calls.is_empty()
            && parsed.text.is_empty()
            && parsed.thought.is_empty()
            && turn.calls.is_empty();
        if !only_call {
            turn.text = parsed.text;
        }
        add_thought(turn, &parsed.thought);
        return Settled::None;
    }
    let settled = take_calls(&parsed.calls, tools);
    if let Ok(Some(calls)) = settled {
        let count = calls.len();
        turn.calls = calls;
        turn.text = parsed.text;
        add_thought(turn, &parsed.thought);
        return Settled::Recovered(count);
    }
    // Some models write the call before they close their thinking.
    if parsed.text.is_empty() {
        let inside = if turn.reasoning.trim().is_empty() {
            unwrap_thinking(&turn.text)
        } else {
            &turn.reasoning
        };
        let within = parse_reply(inside, reader, &offered);
        match take_calls(&within.calls, tools) {
            Ok(Some(calls)) => {
                let count = calls.len();
                turn.calls = calls;
                turn.text = String::new();
                turn.reasoning = [within.thought, within.text]
                    .iter()
                    .filter(|part| !part.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n\n");
                return Settled::Recovered(count);
            }
            Err(why) if settled.is_ok() => return Settled::Malformed(why),
            _ => {}
        }
    }
    if let Err(why) = settled {
        return Settled::Malformed(why);
    }
    turn.text = parsed.text;
    add_thought(turn, &parsed.thought);
    Settled::None
}

fn add_thought(turn: &mut TurnOutput, thought: &str) {
    if thought.is_empty() || turn.reasoning.contains(thought) {
        return;
    }
    if !turn.reasoning.trim().is_empty() {
        turn.reasoning.push_str("\n\n");
    }
    turn.reasoning.push_str(thought);
}

/// The calls to run, `None` when there are none, or why none of them can run.
/// One that can't run beside others that can goes along as it was written, so
/// it shows as a failed step.
fn take_calls(written: &[Written], tools: &[Value]) -> Result<Option<Vec<FunctionCall>>, String> {
    let offered = offered_tool_names(tools);
    let mut calls = Vec::new();
    let mut runs = 0;
    let mut why = None;
    for call in written {
        let name = offered_name(&call.name, &offered);
        let (name, arguments) = match (name, &call.arguments) {
            (Some(name), Ok(arguments)) => {
                runs += 1;
                (name, typed_arguments(arguments, name, tools))
            }
            (name, arguments) => {
                why.get_or_insert_with(|| match (name, arguments) {
                    (Some(name), Err(e)) => format!("the arguments of {name} are {e}"),
                    (None, Err(e)) if call.name.is_empty() => e.clone(),
                    _ => format!("there is no tool named {}", call.name),
                });
                let name = name.unwrap_or(match call.name.as_str() {
                    "" => NO_NAME,
                    name => name,
                });
                (name, call.raw.clone())
            }
        };
        calls.push(FunctionCall {
            call_id: crate::client::fresh_call_id("local_call_"),
            name: name.to_string(),
            arguments,
        });
    }
    match why {
        Some(why) if runs == 0 => Err(why),
        _ => Ok((runs > 0).then_some(calls)),
    }
}

/// The offered tool a written name means. Families prefix it their own way.
fn offered_name<'a>(name: &str, offered: &[&'a str]) -> Option<&'a str> {
    let bare = ["functions.", "tools.", "recipient."]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .unwrap_or(name);
    offered
        .iter()
        .copied()
        .find(|&tool| tool == bare || tool == name)
}

/// Text formats write every scalar as text. This turns one back into the
/// number or boolean the tool's schema asks for.
fn typed_arguments(arguments: &str, name: &str, tools: &[Value]) -> String {
    let schema = tools
        .iter()
        .map(|tool| tool.get("function").unwrap_or(tool))
        .find(|tool| tool["name"] == name)
        .map(|tool| &tool["parameters"]["properties"]);
    let (Some(schema), Ok(Value::Object(mut fields))) = (schema, serde_json::from_str(arguments))
    else {
        return arguments.to_string();
    };
    let mut changed = false;
    for (key, value) in &mut fields {
        let Some(text) = value.as_str() else {
            continue;
        };
        let wants = |kind: &str| {
            let asked = &schema[key.as_str()]["type"];
            asked == kind
                || asked
                    .as_array()
                    .is_some_and(|a| a.iter().any(|t| t == kind))
        };
        if wants("string") {
            continue;
        }
        let Ok(typed) = serde_json::from_str::<Value>(text.trim()) else {
            continue;
        };
        let fits = match &typed {
            Value::Bool(_) => wants("boolean"),
            Value::Number(n) => wants("number") || (wants("integer") && !n.is_f64()),
            Value::Null => wants("null"),
            _ => false,
        };
        if fits {
            *value = typed;
            changed = true;
        }
    }
    if changed {
        Value::Object(fields).to_string()
    } else {
        arguments.to_string()
    }
}

/// Splits a whole local reply into its thinking and its words. Unlike the live
/// fold, it also reads a closer whose opener was in the prompt: templates
/// open the thinking for the model, so the reply starts inside it.
fn split_reply(text: &str) -> (String, String) {
    let mut thoughts: Vec<String> = Vec::new();
    let mut rest = text.trim().to_string();
    loop {
        let opened = match orphan_closer(&rest) {
            Some(open) => format!("{open}{rest}"),
            None => rest.clone(),
        };
        let (thought, body) = nyx_core::split_thought(&opened);
        // Each pass takes markup out, so the text shrinks until none is left.
        if thought.is_empty() && body.len() >= rest.len() {
            return (thoughts.join("\n\n"), rest);
        }
        if !thought.is_empty() {
            thoughts.push(thought);
        }
        rest = body;
    }
}

/// How thinking opens and closes in the text formats.
const PAIRS: [(&str, &str); 3] = [
    ("<think>", "</think>"),
    ("<|channel>thought", "<channel|>"),
    ("[THINK]", "[/THINK]"),
];

/// The opener a closer in `text` is missing, when there is one.
fn orphan_closer(text: &str) -> Option<&'static str> {
    PAIRS.iter().find_map(|&(open, close)| {
        // A quoted closer is the model talking about the tag.
        let at = text.find(close)?;
        let quoted = text[..at].ends_with(['`', '"', '\'']);
        let missing = text.matches(close).count() > text.matches(open).count();
        (missing && !quoted).then_some(open)
    })
}

/// A reply cut at its first call. Only the part before the call is searched
/// for thinking: a tag inside an argument belongs to the argument.
struct BeforeCall {
    thought: String,
    /// The words, then the call and all after it as the model wrote it.
    body: String,
    /// The thinking was still open where the call starts.
    open: bool,
}

/// `starts` are the places where a call may start, in order. One with the end
/// of a thinking block after it is still inside that block, so it is passed.
fn cut_at_call(text: &str, starts: &[usize]) -> Option<BeforeCall> {
    const END: char = '\0';
    let at = *starts
        .iter()
        .find(|&&at| orphan_closer(&text[at..]).is_none())?;
    let (head, call) = text.split_at(at);
    let (thought, words) = split_reply(&format!("{head}{END}"));
    Some(BeforeCall {
        open: thought.contains(END),
        thought: thought.replace(END, "").trim().to_string(),
        body: format!("{}{call}", words.replace(END, "")),
    })
}

fn call_starts(text: &str, syntaxes: &[CallSyntax], offered: &[&str]) -> Vec<usize> {
    let mut marks: Vec<String> = Vec::new();
    for syntax in syntaxes {
        match syntax {
            CallSyntax::Harmony | CallSyntax::Muse => {}
            CallSyntax::Gemma => {
                marks.extend(GEMMA_MARKS.iter().map(|(open, _)| open.to_string()));
            }
            CallSyntax::Mistral => marks.push(MISTRAL_MARK.into()),
            CallSyntax::Tags => {
                marks.extend(["<tool_call>".into(), "<function=".into()]);
                marks.extend(offered.iter().map(|name| format!("<{name}>")));
            }
            CallSyntax::Json => marks.push("<|python_tag|>".into()),
        }
    }
    let mut starts: Vec<usize> = marks
        .iter()
        .flat_map(|mark| text.match_indices(mark.as_str()).map(|(at, _)| at))
        .chain(json_starts(text))
        .filter(|&at| !in_code(text, at))
        .collect();
    starts.sort_unstable();
    starts
}

/// Where a JSON call, or the JSON reply a fallback request asks for, may start.
fn json_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.match_indices('{').map(|(at, _)| at).filter(|at| {
        let inner = text[at + 1..].trim_start();
        inner.starts_with("\"name\"") || inner.starts_with("\"reply\"")
    })
}

/// [`split_reply`] for a reply that is one JSON object after the thinking.
pub(crate) fn split_json_reply(text: &str) -> (String, String) {
    let starts: Vec<usize> = json_starts(text).collect();
    match cut_at_call(text, &starts) {
        Some(cut) => (cut.thought, cut.body),
        None => split_reply(text),
    }
}

/// `text` without the opener and closer around it, for a reply that is all
/// thinking.
fn unwrap_thinking(text: &str) -> &str {
    let mut text = text.trim();
    for (open, close) in PAIRS {
        text = text.strip_prefix(open).unwrap_or(text);
        text = text.strip_suffix(close).unwrap_or(text);
    }
    text.trim()
}

fn parse_reply(text: &str, reader: Reader, offered: &[&str]) -> Parsed {
    let syntaxes = Family::call_syntaxes(reader.family);
    // These two frame the whole reply, thinking and words included.
    for syntax in syntaxes {
        let framed = match syntax {
            CallSyntax::Harmony => super::local_harmony::parse_harmony(text),
            CallSyntax::Muse => parse_muse(text),
            _ => None,
        };
        if let Some(parsed) = framed {
            return parsed;
        }
    }
    if let Some(cut) = cut_at_call(text, &call_starts(text, syntaxes, offered)) {
        let mut found = parse_body(&cut.body, syntaxes, reader, offered);
        if !found.calls.is_empty() {
            found.thought = cut.thought;
            if cut.open {
                let more = std::mem::take(&mut found.text);
                push_line(&mut found.thought, &more);
            }
            return found;
        }
    }
    let (thought, body) = split_reply(text);
    Parsed {
        thought,
        ..parse_body(&body, syntaxes, reader, offered)
    }
}

/// The calls and words of a reply whose thinking is already out.
fn parse_body(body: &str, syntaxes: &[CallSyntax], reader: Reader, offered: &[&str]) -> Parsed {
    let mut found = Parsed::default();
    for syntax in syntaxes {
        found = match syntax {
            CallSyntax::Harmony | CallSyntax::Muse => continue,
            CallSyntax::Gemma => parse_gemma(body),
            CallSyntax::Mistral => parse_mistral(body),
            CallSyntax::Tags => parse_tags(body, offered),
            CallSyntax::Json => parse_json(body, reader.json_only, offered),
        };
        if !found.calls.is_empty() {
            break;
        }
    }
    if found.calls.is_empty() && reader.json_only {
        found = parse_json(body, true, offered);
    }
    if found.calls.is_empty() {
        found.text = body.to_string();
    }
    found.text = found.text.trim().to_string();
    found
}

/// The first JSON value in `text`, and where it ends.
fn leading_json(text: &str) -> Option<(Value, usize)> {
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    let value = values.next()?.ok()?;
    Some((value, values.byte_offset()))
}

/// `raw` as one JSON object: the arguments of a call. Text after the object is
/// noise a model adds.
pub(super) fn json_arguments(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok("{}".into());
    }
    let start = raw.find(['{', '"']).unwrap_or(0);
    let mut values = serde_json::Deserializer::from_str(&raw[start..]).into_iter::<Value>();
    match values.next() {
        Some(Ok(Value::Object(fields))) => Ok(Value::Object(fields).to_string()),
        // Some models put the object in a string of JSON.
        Some(Ok(Value::String(inner))) if inner.trim_start().starts_with('{') => {
            json_arguments(&inner)
        }
        Some(Ok(_)) => Err("not a JSON object".into()),
        Some(Err(e)) => Err(format!("not valid JSON ({e})")),
        None => Err("not valid JSON".into()),
    }
}

/// `{"name": …, "arguments": …}`, as Hermes, Qwen3, Llama and Mistral write it.
fn json_call(item: &Value) -> Option<Written> {
    let name = item["name"].as_str().filter(|name| !name.is_empty())?;
    let arguments = item.get("arguments").or_else(|| item.get("parameters"));
    let raw = match arguments {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(arguments) => arguments.to_string(),
    };
    Some(Written::new(name, &raw))
}

/// Qwen, Hermes and Nemotron. Markup that names no tool (`<some_tag>{…}`) is
/// left in the text, where the run loop has its own note about it.
fn parse_tags(text: &str, offered: &[&str]) -> Parsed {
    let mut filter = nyx_core::tool_tags::ToolTagFilter::new();
    let mut shown = filter.feed(text);
    shown.push_str(&filter.finish());
    let explicit = |name: &str| {
        offered.contains(&name)
            || text.contains(&format!("<function={name}>"))
            || text.contains("<tool_call>")
    };
    let mut calls: Vec<Written> = filter
        .take_calls()
        .into_iter()
        .filter(|call| explicit(&call.name))
        .map(|call| match call.name.as_str() {
            "tool_call" => Written::broken(&unreadable_tag(&call.body), &call.body),
            name => Written::new(name, &call.body),
        })
        .collect();
    // What the filter could not read stays in the text it returns.
    if let Some(at) = open_call(&shown) {
        calls.push(Written::broken(
            "the <tool_call> block is cut off or its parameters are not closed",
            &shown[at..],
        ));
        shown.truncate(at);
    }
    Parsed {
        calls,
        text: shown,
        ..Parsed::default()
    }
}

fn unreadable_tag(body: &str) -> String {
    match json_arguments(body) {
        Err(why) => format!("the <tool_call> block is {why}"),
        Ok(_) => "the <tool_call> block has no tool name".into(),
    }
}

/// Where a line starts with a call tag, outside a code block.
fn open_call(text: &str) -> Option<usize> {
    let mut at = 0;
    let mut fenced = false;
    for line in text.split_inclusive('\n') {
        let words = line.trim_start();
        if words.starts_with("```") {
            fenced = !fenced;
        } else if !fenced && (words.starts_with("<tool_call>") || words.starts_with("<function=")) {
            return Some(at + line.len() - words.len());
        }
        at += line.len();
    }
    None
}

/// Llama 3, and any request that asked for one JSON object. JSON that nothing
/// marks as a call is one only when it names an offered tool: it can be the
/// answer too.
fn parse_json(text: &str, only: bool, offered: &[&str]) -> Parsed {
    let mut rest = text.trim();
    let tagged = rest.strip_prefix("<|python_tag|>");
    rest = tagged.unwrap_or(rest).trim();
    for end in ["<|eom_id|>", "<|eot_id|>"] {
        rest = rest.strip_suffix(end).unwrap_or(rest).trim();
    }
    let whole = rest;
    let marked = tagged.is_some()
        || (only
            && whole
                .strip_prefix('{')
                .is_some_and(|w| w.trim_start().starts_with("\"name\"")));
    let mut calls = Vec::new();
    while !rest.is_empty() {
        let read = leading_json(rest).and_then(|(item, end)| Some((json_call(&item)?, end)));
        let Some((call, end)) = read else {
            calls.clear();
            if marked {
                calls.push(Written::broken(
                    &match json_arguments(whole) {
                        Err(why) => format!("the call is {why}"),
                        Ok(_) => "the call has no tool name".into(),
                    },
                    whole,
                ));
            }
            break;
        };
        calls.push(call);
        rest = rest[end..].trim_start_matches([';', ' ', '\n', '\r', '\t']);
    }
    if !marked
        && calls
            .iter()
            .any(|c| offered_name(&c.name, offered).is_none())
    {
        calls.clear();
    }
    Parsed {
        calls,
        ..Parsed::default()
    }
}

/// Where `mark` first stands outside code. In a code block or between
/// backticks it is an example, and showing one must never run a tool.
pub(super) fn find_mark(text: &str, mark: &str) -> Option<usize> {
    text.match_indices(mark)
        .map(|(at, _)| at)
        .find(|&at| !in_code(text, at))
}

fn in_code(text: &str, at: usize) -> bool {
    let (before, after) = text.split_at(at);
    let (above, line) = before.rsplit_once('\n').unwrap_or(("", before));
    let fences = above
        .lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count();
    let closed = after.lines().next().unwrap_or("").contains('`');
    fences % 2 == 1 || (line.matches('`').count() % 2 == 1 && closed)
}

const MISTRAL_MARK: &str = "[TOOL_CALLS]";

fn parse_mistral(text: &str) -> Parsed {
    let Some(at) = find_mark(text, MISTRAL_MARK) else {
        return Parsed::default();
    };
    let mut out = Parsed {
        text: text[..at].to_string(),
        ..Parsed::default()
    };
    for part in text[at..].split(MISTRAL_MARK).skip(1) {
        let part = part.trim().trim_end_matches("</s>").trim();
        if part.starts_with('[') {
            match leading_json(part) {
                Some((Value::Array(items), _)) => {
                    out.calls.extend(items.iter().map(|item| {
                        json_call(item).unwrap_or_else(|| {
                            Written::broken("the call has no tool name", &item.to_string())
                        })
                    }));
                }
                _ => out.calls.push(Written::broken(
                    "the [TOOL_CALLS] list is not valid JSON",
                    part,
                )),
            }
            continue;
        }
        let args = part.find("[ARGS]");
        let end = args.or_else(|| part.find('{')).unwrap_or(part.len());
        let name = part[..end].split("[CALL_ID]").next().unwrap_or("").trim();
        let raw = part[end..].trim_start_matches("[ARGS]");
        out.calls.push(if name.is_empty() {
            Written::broken("the [TOOL_CALLS] call has no tool name", part)
        } else if raw.trim().is_empty() && args.is_some() {
            Written {
                arguments: Err("missing".into()),
                ..Written::new(name, "")
            }
        } else {
            Written::new(name, raw)
        });
    }
    out
}

const GEMMA_MARKS: [(&str, &str); 2] = [
    ("<|tool_call>", "<tool_call|>"),
    ("<start_function_call>", "<end_function_call>"),
];

fn parse_gemma(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut rest = text;
    loop {
        let next = GEMMA_MARKS
            .iter()
            .filter_map(|&(open, close)| Some((find_mark(rest, open)?, open, close)))
            .min_by_key(|(at, _, _)| *at);
        let Some((at, open, close)) = next else {
            break;
        };
        out.text.push_str(&rest[..at]);
        let inner = &rest[at + open.len()..];
        let mut reader = GemmaArgs { text: inner, at: 0 };
        let call = reader.call();
        // A readable call says where it ends. Otherwise the closer does.
        let end = match &call {
            Ok(_) => reader.at,
            Err(_) => inner.find(close).unwrap_or(inner.len()),
        };
        out.calls.push(match call {
            Ok((name, arguments)) => Written {
                name,
                arguments: Ok(arguments.to_string()),
                raw: inner[..end].trim().to_string(),
            },
            Err(why) => Written {
                name: gemma_name(inner).unwrap_or_default().to_string(),
                arguments: Err(why),
                raw: inner[..end].trim().to_string(),
            },
        });
        rest = inner[end..].trim_start();
        rest = rest.strip_prefix(close).unwrap_or(rest);
    }
    out.text.push_str(rest);
    out
}

fn gemma_name(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let text = text.strip_prefix("call:").unwrap_or(text);
    let name = text[..text.find('{')?].trim();
    (!name.is_empty()).then_some(name)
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

/// Muse Glimmer: `<|start|>assistant to=WHO<|message|>…<|eom|>`. `self` is
/// thinking, `user` and `commentary` are words, and any other name is a tool.
fn parse_muse(text: &str) -> Option<Parsed> {
    const MESSAGE: &str = "<|message|>";
    let has = |mark| find_mark(text, mark).is_some();
    if has("<|channel|>") || !(has("<atem:") || (has("to=") && has(MESSAGE))) {
        return None;
    }
    let mut out = Parsed::default();
    let mut rest = text;
    if !text.contains(MESSAGE) {
        let at = find_mark(text, "<atem:")?;
        out.calls = atem_calls(&text[at..]);
        out.text = text[..at].trim().to_string();
        return (!out.calls.is_empty()).then_some(out);
    }
    while let Some(at) = rest.find(MESSAGE) {
        let to = super::local_harmony::recipient(&rest[..at]).unwrap_or("user");
        let after = &rest[at + MESSAGE.len()..];
        let end = ["<|eom|>", "<|eot|>", "<|start|>"]
            .iter()
            .filter_map(|stop| after.find(stop))
            .min()
            .unwrap_or(after.len());
        let body = after[..end].trim();
        match to {
            "self" => push_line(&mut out.thought, body),
            "user" | "commentary" => push_line(&mut out.text, body),
            name => {
                let calls = atem_calls(body);
                if calls.is_empty() {
                    out.calls.push(Written::new(name, body));
                }
                out.calls.extend(calls);
            }
        }
        rest = &after[end..];
    }
    if let Some(name) = super::local_harmony::recipient(rest) {
        out.calls.push(Written {
            arguments: Err("missing: the call is cut off".into()),
            ..Written::new(name, "")
        });
    }
    Some(out)
}

pub(super) fn push_line(to: &mut String, line: &str) {
    if !to.is_empty() && !line.is_empty() {
        to.push('\n');
    }
    to.push_str(line);
}

fn atem_calls(text: &str) -> Vec<Written> {
    let mut calls = Vec::new();
    for part in text.split("<atem:invoke name=\"").skip(1) {
        let (name, body) = part.split_once("\">").unwrap_or(("", part));
        let name = xml_text(name);
        let Some((body, _)) = body.split_once("</atem:invoke>") else {
            calls.push(Written {
                arguments: Err("cut off: </atem:invoke> is missing".into()),
                ..Written::new(&name, body)
            });
            continue;
        };
        let mut fields = serde_json::Map::new();
        let mut open = false;
        for field in body.split("<atem:parameter name=\"").skip(1) {
            let field = field
                .split_once("\">")
                .and_then(|(key, rest)| Some((key, rest.rsplit_once("</atem:parameter>")?.0)));
            let Some((key, value)) = field else {
                open = true;
                break;
            };
            // Lists and objects are JSON. Everything else is the text itself.
            let nested = value.trim_start().starts_with(['{', '[']);
            let value = nested
                .then(|| serde_json::from_str(value).ok())
                .flatten()
                .unwrap_or_else(|| json!(value));
            fields.insert(xml_text(key), value);
        }
        calls.push(Written {
            arguments: if open {
                Err("cut off: </atem:parameter> is missing".into())
            } else {
                Ok(Value::Object(fields).to_string())
            },
            ..Written::new(&name, body)
        });
    }
    calls
}

fn xml_text(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<Value> {
        vec![
            json!({"type": "function", "name": "read_file", "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "limit": {"type": "integer"},
                    "raw": {"type": "boolean"}
                }
            }}),
            json!({"type": "function", "function": {"name": "todo_write", "parameters": {
                "type": "object",
                "properties": {"items": {"type": "array"}}
            }}}),
        ]
    }

    fn settle(family: Family, text: &str) -> (Settled, TurnOutput) {
        let mut turn = TurnOutput {
            text: text.into(),
            ..TurnOutput::default()
        };
        let reader = Reader {
            family: Some(family),
            json_only: false,
        };
        let settled = settle_turn(&mut turn, &tools(), reader);
        (settled, turn)
    }

    /// One whole reply per family, as its own chat template lays it out:
    /// thinking, words, then a call.
    const REPLIES: [(Family, &str); 8] = [
        (
            Family::Harmony,
            "<|channel|>analysis<|message|>Look first.<|end|><|start|>assistant<|channel|>commentary<|message|>Reading it.<|end|><|start|>assistant to=functions.read_file<|channel|>commentary json<|message|>{\"path\":\"a.rs\",\"limit\":5}<|call|>",
        ),
        (
            Family::Muse,
            " to=self<|message|>Look first.<|eom|><|start|>assistant to=commentary<|message|>Reading it.<|eom|><|start|>assistant to=read_file<|message|><atem:function_calls>\n<atem:invoke name=\"read_file\">\n<atem:parameter name=\"path\">a.rs</atem:parameter>\n<atem:parameter name=\"limit\">5</atem:parameter>\n</atem:invoke>\n</atem:function_calls><|eom|>",
        ),
        (
            Family::Gemma4,
            "<|channel>thought\nLook first.\n<channel|>Reading it.<|tool_call>call:read_file{limit:5,path:<|\"|>a.rs<|\"|>}<tool_call|>",
        ),
        (
            Family::Gemma,
            "<think>Look first.</think>Reading it.<start_function_call>call:read_file{limit:5,path:<escape>a.rs<escape>}<end_function_call>",
        ),
        (
            Family::Qwen,
            "<think>\nLook first.\n</think>\n\nReading it.\n\n<tool_call>\n<function=read_file>\n<parameter=path>\na.rs\n</parameter>\n<parameter=limit>\n5\n</parameter>\n</function>\n</tool_call>",
        ),
        // Hermes and Qwen3 write JSON in the same tag.
        (
            Family::Qwen,
            "<think>\nLook first.\n</think>\nReading it.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\", \"limit\": 5}}\n</tool_call>",
        ),
        (
            Family::Mistral,
            "[THINK]Look first.[/THINK]Reading it.[TOOL_CALLS]read_file[ARGS]{\"path\": \"a.rs\", \"limit\": 5}</s>",
        ),
        (
            Family::Mistral,
            "[THINK]Look first.[/THINK]Reading it.[TOOL_CALLS][{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\", \"limit\": 5}, \"id\": \"abc\"}]",
        ),
    ];

    #[test]
    fn every_family_reply_splits_into_thinking_words_and_a_call() {
        for (family, text) in REPLIES {
            let known = Some(family);
            // The same reply reads the same when nothing says whose it is.
            for reader in [known, None] {
                let mut turn = TurnOutput {
                    text: text.into(),
                    ..TurnOutput::default()
                };
                let reader = Reader {
                    family: reader,
                    json_only: false,
                };
                let settled = settle_turn(&mut turn, &tools(), reader);
                assert_eq!(settled, Settled::Recovered(1), "{text}");
                assert_eq!(turn.reasoning, "Look first.", "{text}");
                assert_eq!(turn.text, "Reading it.", "{text}");
                assert_eq!(turn.calls[0].name, "read_file");
                assert_eq!(
                    turn.calls[0].arguments, r#"{"limit":5,"path":"a.rs"}"#,
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn llama_writes_its_call_as_the_whole_reply() {
        let call = r#"{"name": "read_file", "parameters": {"path": "a.rs"}}"#;
        for text in [call.to_string(), format!("<|python_tag|>{call}<|eom_id|>")] {
            let (settled, turn) = settle(Family::Llama, &text);
            assert_eq!(settled, Settled::Recovered(1), "{text}");
            assert_eq!(turn.calls[0].arguments, r#"{"path":"a.rs"}"#);
            assert_eq!(turn.text, "");
        }
        // JSON the person asked for is the answer.
        let answer = r#"{"name": "Ada", "parameters": {}}"#;
        let (settled, turn) = settle(Family::Llama, answer);
        assert_eq!((settled, turn.text.as_str()), (Settled::None, answer));
    }

    #[test]
    fn a_call_cut_short_says_why_in_every_family() {
        for (family, text, why) in [
            (
                Family::Harmony,
                "<|channel|>commentary to=functions.read_file<|message|>{\"path\":",
                "the arguments of read_file are not valid JSON (EOF while parsing a value at line 1 column 8)",
            ),
            (
                Family::Muse,
                " to=read_file<|message|><atem:function_calls>\n<atem:invoke name=\"read_file\">\n<atem:parameter name=\"path\">a.",
                "the arguments of read_file are cut off: </atem:invoke> is missing",
            ),
            (
                Family::Gemma4,
                "<|tool_call>call:read_file{path:<|\"|>a.",
                "the arguments of read_file are cut off or misplaced: the end of a text value was expected at character 25",
            ),
            (
                Family::Qwen,
                "<tool_call>\n<function=read_file>\n<parameter=path>\na.",
                "the <tool_call> block is cut off or its parameters are not closed",
            ),
            (
                Family::Qwen,
                "<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \n</tool_call>",
                "the <tool_call> block is not valid JSON (EOF while parsing a value at line 1 column 43)",
            ),
            (
                Family::Mistral,
                "[TOOL_CALLS]read_file[ARGS]{\"path\": \"a.",
                "the arguments of read_file are not valid JSON (EOF while parsing a string at line 1 column 12)",
            ),
            (
                Family::Llama,
                "<|python_tag|>{\"name\": \"read_file\", \"parameters\": {",
                "the call is not valid JSON (EOF while parsing an object at line 1 column 37)",
            ),
            (
                Family::Gemma4,
                "<|tool_call>call:open_door{}<tool_call|>",
                "there is no tool named open_door",
            ),
        ] {
            let (settled, turn) = settle(family, text);
            assert_eq!(settled, Settled::Malformed(why.into()), "{text}");
            assert_eq!(turn.calls, []);
        }
    }

    #[test]
    fn a_broken_call_beside_a_good_one_stays_as_a_failing_call() {
        let (settled, turn) = settle(
            Family::Gemma4,
            "<|tool_call>call:read_file{path:<|\"|>a.rs<|\"|>}<tool_call|><|tool_call>call:read_file{path}<tool_call|>",
        );
        assert_eq!(settled, Settled::Recovered(2));
        assert_eq!(turn.calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(turn.calls[1].name, "read_file");
        assert_eq!(turn.calls[1].arguments, "call:read_file{path}");
    }

    #[test]
    fn gemma_arguments_keep_lists_objects_and_punctuation() {
        let (settled, turn) = settle(
            Family::Gemma4,
            "<|tool_call>call:todo_write{items:[{done:true,note:<|\"|>a, b: {c}\n\"d\"<|\"|>,rank:-1.5},{done:false,note:null}]}<tool_call|>",
        );
        assert_eq!(settled, Settled::Recovered(1));
        let arguments: Value = serde_json::from_str(&turn.calls[0].arguments).unwrap();
        assert_eq!(
            arguments,
            json!({"items": [
                {"done": true, "note": "a, b: {c}\n\"d\"", "rank": -1.5},
                {"done": false, "note": null}
            ]})
        );
    }

    #[test]
    fn deep_gemma_nesting_is_an_error_and_not_a_crash() {
        let text = format!("<|tool_call>call:read_file{{path:{}", "[".repeat(100_000));
        assert_eq!(
            settle(Family::Gemma4, &text).0,
            Settled::Malformed("the arguments of read_file are nested too deep".into())
        );
    }

    #[test]
    fn text_values_take_the_type_the_schema_asks_for() {
        let (_, turn) = settle(
            Family::Qwen,
            "<function=read_file><parameter=path>42</parameter><parameter=limit>7</parameter><parameter=raw>true</parameter></function>",
        );
        assert_eq!(
            turn.calls[0].arguments,
            r#"{"limit":7,"path":"42","raw":true}"#
        );
    }

    #[test]
    fn a_call_written_inside_the_thinking_still_runs() {
        let mut turn = TurnOutput {
            reasoning: "I should read it.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\"}}\n</tool_call>".into(),
            ..TurnOutput::default()
        };
        let settled = settle_turn(&mut turn, &tools(), Reader::default());
        assert_eq!(settled, Settled::Recovered(1));
        assert_eq!(turn.calls[0].name, "read_file");
        assert_eq!(turn.reasoning, "I should read it.");
        assert_eq!(turn.text, "");
    }

    #[test]
    fn calls_shown_in_a_code_block_are_not_run() {
        let text = "Write it like this:\n```\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {}}\n</tool_call>\n```";
        let (settled, turn) = settle(Family::Qwen, text);
        assert_eq!((settled, turn.text.as_str()), (Settled::None, text));
    }

    #[test]
    fn a_native_call_with_no_name_is_reported() {
        let call = |name: &str| FunctionCall {
            call_id: "c".into(),
            name: name.into(),
            arguments: "{\"path\":\"a.rs\"}".into(),
        };
        let mut lone = TurnOutput {
            calls: vec![call("")],
            ..TurnOutput::default()
        };
        assert_eq!(
            settle_turn(&mut lone, &tools(), Reader::default()),
            Settled::Malformed("the call has no tool name".into())
        );
        let mut beside = TurnOutput {
            calls: vec![call("read_file"), call("")],
            ..TurnOutput::default()
        };
        assert_eq!(
            settle_turn(&mut beside, &tools(), Reader::default()),
            Settled::None
        );
        assert_eq!(beside.calls[1].name, "unreadable_tool_call");
    }

    #[test]
    fn a_reply_that_starts_inside_its_thinking_is_split() {
        for (text, thought, body) in [
            ("plan it\n</think>\n\nDone.", "plan it", "Done."),
            ("plan it</think>Done.", "plan it", "Done."),
            ("plan it<channel|>Done.", "plan it", "Done."),
            ("plan it[/THINK]Done.", "plan it", "Done."),
            (
                "one <think>two</think> three</think>Done.",
                "one two three",
                "Done.",
            ),
            ("<think>one</think>two</think>Done.", "one\n\ntwo", "Done."),
            ("</think>Done.", "", "Done."),
            ("<think>never closed", "never closed", ""),
            ("Close it with `</think>`.", "", "Close it with `</think>`."),
        ] {
            assert_eq!(
                split_reply(text),
                (thought.to_string(), body.to_string()),
                "{text}"
            );
        }
    }

    #[test]
    fn a_reply_about_the_markup_is_shown_and_runs_nothing() {
        let gemma = r#"call:read_file{path:<|"|>a.rs<|"|>}<tool_call|>"#;
        for (family, text) in [
            (
                Family::Gemma4,
                format!("It writes:\n```\n<|tool_call>{gemma}\n```\nThat reads a file."),
            ),
            (
                Family::Gemma4,
                format!("It writes `<|tool_call>{gemma}` to read a file."),
            ),
            (
                Family::Mistral,
                "It writes:\n```\n[TOOL_CALLS]read_file[ARGS]{\"path\":\"a.rs\"}\n```".into(),
            ),
            (
                Family::Harmony,
                "Use `<|channel|>` to select a channel.".into(),
            ),
            (
                Family::Harmony,
                "Use <|channel|> to select a channel.".into(),
            ),
            (
                Family::Harmony,
                "It writes `<|channel|>commentary to=functions.read_file<|message|>{}<|call|>` to read a file.".into(),
            ),
            (
                Family::Muse,
                "Calls start with `<atem:invoke name=\"read_file\">` and end later.".into(),
            ),
            (Family::Muse, "The <atem: prefix marks a call.".into()),
        ] {
            let (settled, turn) = settle(family, &text);
            assert_eq!(settled, Settled::None, "{text}");
            assert_eq!(turn.text, text);
            assert_eq!(turn.calls, []);
        }
    }

    /// Editing a prompt template puts thinking tags in the file's own text.
    #[test]
    fn thinking_tags_inside_an_argument_reach_the_tool() {
        let kept = r#"{"path":"<think>keep me</think>"}"#;
        for (family, call) in [
            (
                Family::Gemma4,
                r#"<|tool_call>call:read_file{path:<|"|><think>keep me</think><|"|>}<tool_call|>"#,
            ),
            (
                Family::Qwen,
                "<tool_call>\n<function=read_file>\n<parameter=path>\n<think>keep me</think>\n</parameter>\n</function>\n</tool_call>",
            ),
            (
                Family::Qwen,
                r#"<tool_call>{"name":"read_file","arguments":{"path":"<think>keep me</think>"}}</tool_call>"#,
            ),
            (
                Family::Mistral,
                r#"[TOOL_CALLS]read_file[ARGS]{"path":"<think>keep me</think>"}"#,
            ),
            (
                Family::Llama,
                r#"{"name":"read_file","parameters":{"path":"<think>keep me</think>"}}"#,
            ),
        ] {
            for (before, after, thought) in [
                ("", "", ""),
                ("<think>Look first.</think>", "", "Look first."),
                ("Look first.</think>", "", "Look first."),
                ("<think>Look first.", "", "Look first."),
                ("<think>Look first.", "</think>", "Look first."),
            ] {
                let text = format!("{before}{call}{after}");
                let (settled, turn) = settle(family, &text);
                if family == Family::Llama && !after.is_empty() {
                    // Nothing marks this JSON as a call, and it stands among
                    // the words of a thought, so it is only thought about.
                    assert_eq!(settled, Settled::None, "{text}");
                    assert_eq!(turn.calls, [], "{text}");
                    continue;
                }
                assert_eq!(settled, Settled::Recovered(1), "{text}");
                assert_eq!(turn.calls[0].arguments, kept, "{text}");
                assert_eq!(turn.reasoning, thought, "{text}");
                assert_eq!(turn.text, "", "{text}");
            }
        }
    }

    #[test]
    fn a_json_reply_keeps_the_tags_in_its_values() {
        let json = r#"{"name":"read_file","arguments":{"path":"<think>keep me</think>"}}"#;
        assert_eq!(
            split_json_reply(&format!("<think>Maybe {{\"name\":1}}?</think>{json}")),
            ("Maybe {\"name\":1}?".into(), json.into())
        );
        assert_eq!(split_json_reply(json), (String::new(), json.into()));
    }

    #[test]
    fn a_call_after_an_example_still_runs() {
        let call = |path: &str| {
            format!(r#"<|tool_call>call:read_file{{path:<|"|>{path}<|"|>}}<tool_call|>"#)
        };
        let text = format!(
            "Like this:\n```\n{}\n```\n{}",
            call("example.rs"),
            call("a.rs")
        );
        let (settled, turn) = settle(Family::Gemma4, &text);
        assert_eq!(settled, Settled::Recovered(1));
        assert_eq!(turn.calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(
            turn.text,
            format!("Like this:\n```\n{}\n```", call("example.rs"))
        );
    }

    #[test]
    fn a_json_only_reply_that_is_cut_off_is_a_broken_call() {
        let reader = Reader {
            family: Some(Family::Gemma),
            json_only: true,
        };
        let mut turn = TurnOutput {
            text: "{ \"name\": \"read_file\", \"arguments\": {\"path\"".into(),
            ..TurnOutput::default()
        };
        assert_eq!(
            settle_turn(&mut turn, &tools(), reader),
            Settled::Malformed(
                "the call is not valid JSON (EOF while parsing an object at line 1 column 43)"
                    .into()
            )
        );
    }
}
