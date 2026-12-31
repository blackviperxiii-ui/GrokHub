//! Tool calls a model wrote into its reply as text (LO-51).
//!
//! A model that can't, or didn't, call a tool sometimes writes the call as a
//! tag in its reply: `<report_findings>{…}</report_findings>`, or as Qwen3-Coder
//! XML: `<function=NAME><parameter=KEY>VALUE</parameter></function>`, with or
//! without a `<tool_call>` wrapper. That markup is never meant for the user.
//! [`ToolTagFilter`] holds it back from the text as it streams.
//! [`written_calls`] reads the finished reply, so it knows which code and
//! thinking closed, and is what decides the calls the agent can run.

use serde_json::Value;

use crate::chat_view::thinking_at;
use crate::reply_code::{after_code, apostrophe, quoted, PAIRS};

/// Longest tag name taken as a tool name.
const NAME_MAX: usize = 48;

/// One call found in the text: the tag's name and what was between the tags.
///
/// A JSON written call keeps its body. A Qwen `<function>` call stores a JSON
/// object (a parameter whose text is a JSON array or object is that value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenCall {
    pub name: String,
    pub body: String,
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Text,
    /// After `<`: maybe the start of a tool tag.
    Open,
    /// After `<function=`, reading the tool name.
    FunctionName,
    /// Inside `<function=name>…</function>`.
    Function(String),
    /// Inside `<name>…`, waiting for `</name>`.
    Inside(String),
}

/// Streaming filter: feed reply chunks, get back the text to show.
#[derive(Debug, Default)]
pub struct ToolTagFilter {
    state: State,
    held: String,
    body: String,
    calls: Vec<WrittenCall>,
    fence: bool,
    /// Backticks seen at the start of the current line; `None` once the line
    /// has other text.
    ticks: Option<u8>,
    /// The last character shown that is not a backtick.
    last: char,
    /// Backticks in a row just before this point.
    run: usize,
    /// How many backticks opened the inline code around this point, or 0. Only
    /// the same number closes it.
    code: usize,
    /// Inside matching backticks: a tag here is an example, not a call.
    quoted: bool,
}

impl ToolTagFilter {
    pub fn new() -> Self {
        Self {
            ticks: Some(0),
            ..Self::default()
        }
    }

    /// The part of `chunk` (and of what was held back before it) to show.
    pub fn feed(&mut self, chunk: &str) -> String {
        let mut out = String::new();
        for c in chunk.chars() {
            self.push(c, &mut out);
        }
        out
    }

    /// Whatever is still held back that turned out to be text.
    pub fn finish(&mut self) -> String {
        let mut out = String::new();
        match std::mem::take(&mut self.state) {
            State::Text => {}
            State::Open => out.push_str(&std::mem::take(&mut self.held)),
            State::FunctionName => {
                out.push_str("<function=");
                out.push_str(&std::mem::take(&mut self.held));
            }
            State::Function(name) => {
                let body = std::mem::take(&mut self.body);
                if let Some(json) = parameters_json(&body, false) {
                    self.calls.push(WrittenCall { name, body: json });
                } else {
                    out.push_str(&format!("<function={name}>{body}"));
                }
            }
            State::Inside(name) => {
                let body = std::mem::take(&mut self.body);
                if name == "tool_call" {
                    let inner = body_calls(&body);
                    if !inner.is_empty() {
                        self.calls.extend(inner);
                    } else if body.trim_start().starts_with(['{', '[']) {
                        self.calls.push(WrittenCall {
                            name,
                            body: body.trim().to_string(),
                        });
                    } else {
                        out.push_str(&format!("<tool_call>{body}"));
                    }
                } else if let Some(call) = plain_shell_call(&name, body.trim()) {
                    self.calls.push(call);
                } else if body.trim_start().starts_with(['{', '[']) {
                    self.calls.push(WrittenCall {
                        name,
                        body: body.trim().to_string(),
                    });
                } else {
                    out.push_str(&format!("<{name}>{body}"));
                }
            }
        }
        out
    }

    /// The calls found so far, oldest first.
    pub fn take_calls(&mut self) -> Vec<WrittenCall> {
        std::mem::take(&mut self.calls)
    }

    fn push(&mut self, c: char, out: &mut String) {
        match &mut self.state {
            State::Text => {
                let fence = self.fence;
                if c != '`' {
                    self.end_run(c);
                }
                if self.quoted {
                    self.quoted = !matches!(c, '`' | '\n');
                } else {
                    // Any tag inside the open span is an example, not only one
                    // that starts right after the opening ticks.
                    self.quoted = c == '<' && !fence && self.code > 0;
                }
                if c == '<' && !fence && !self.quoted {
                    self.held.push(c);
                    self.state = State::Open;
                } else {
                    out.push(c);
                }
                self.track_fence(c);
                if self.fence != fence {
                    // The end of a code block opens no quote.
                    (self.last, self.run, self.code) = ('\0', 0, 0);
                } else if c == '`' {
                    self.run += 1;
                } else {
                    self.last = c;
                    if c == '\n' {
                        self.code = 0;
                    }
                }
            }
            State::Open => {
                self.held.push(c);
                let name = &self.held[1..self.held.len() - c.len_utf8()];
                let name_ok = |n: &str| is_written_tag_name(n);
                match c {
                    'a'..='z' | '0'..='9' | '_' | '-' if self.held.len() <= NAME_MAX + 2 => {
                        if self.held.len() == 2 && !c.is_ascii_lowercase() {
                            self.flush_held(out);
                        }
                    }
                    '=' if name == "function" => {
                        self.held.clear();
                        self.state = State::FunctionName;
                    }
                    '>' if name_ok(name) => {
                        self.state = State::Inside(name.to_string());
                        self.held.clear();
                        self.body.clear();
                    }
                    '/' if name_ok(name.trim_end()) => {}
                    ' ' if name_ok(name) => {}
                    '>' if self.held.ends_with("/>") => {
                        let name = self.held[1..self.held.len() - 2].trim().to_string();
                        if is_written_tag_name(&name) {
                            self.calls.push(WrittenCall {
                                name,
                                body: String::new(),
                            });
                            self.held.clear();
                            self.state = State::Text;
                        } else {
                            self.flush_held(out);
                        }
                    }
                    _ => {
                        self.held.pop();
                        self.flush_held(out);
                        self.push(c, out);
                    }
                }
            }
            State::FunctionName => match c {
                'a'..='z' | '0'..='9' | '_' | '-' if self.held.len() < NAME_MAX => {
                    if self.held.is_empty() && !c.is_ascii_lowercase() {
                        self.flush_function_prefix(out);
                        self.push(c, out);
                    } else {
                        self.held.push(c);
                    }
                }
                '>' if registry_name(&self.held) => {
                    let name = std::mem::take(&mut self.held);
                    self.body.clear();
                    self.state = State::Function(name);
                }
                _ => {
                    self.flush_function_prefix(out);
                    self.push(c, out);
                }
            },
            State::Function(name) => {
                self.body.push(c);
                if self.body.ends_with("</function>") {
                    let close_len = "</function>".len();
                    let inner = self.body[..self.body.len() - close_len].to_string();
                    let name = std::mem::take(name);
                    self.body.clear();
                    self.state = State::Text;
                    if let Some(json) = parameters_json(&inner, true) {
                        self.calls.push(WrittenCall { name, body: json });
                    } else if inner.trim().is_empty() {
                        self.calls.push(WrittenCall {
                            name,
                            body: "{}".into(),
                        });
                    } else {
                        out.push_str(&format!("<function={name}>{inner}</function>"));
                    }
                }
            }
            State::Inside(name) => {
                self.body.push(c);
                // Plain command text for shell tags is a written call; other
                // non-JSON bodies are prose (re-emit so Chat never sees markup
                // only for real tool tags that hold arguments).
                let trim = self.body.trim_start();
                if !trim.is_empty()
                    && !trim.starts_with(['{', '[', '<'])
                    && !accepts_plain_command_body(name)
                {
                    let name = std::mem::take(name);
                    let body = std::mem::take(&mut self.body);
                    self.state = State::Text;
                    out.push_str(&format!("<{name}>{body}"));
                    return;
                }
                let close = format!("</{name}>");
                if self.body.ends_with(&close) {
                    let body = self.body[..self.body.len() - close.len()].to_string();
                    let name = std::mem::take(name);
                    self.body.clear();
                    self.state = State::Text;
                    self.close_tag(name, body.trim(), out);
                }
            }
        }
    }

    fn close_tag(&mut self, name: String, body: &str, out: &mut String) {
        if name == "tool_call" {
            let inner = body_calls(body);
            if !inner.is_empty() {
                self.calls.extend(inner);
                return;
            }
            if !body.trim_start().starts_with(['{', '[']) && !body.trim().is_empty() {
                out.push_str(&format!("<tool_call>{body}"));
                return;
            }
        }
        if let Some(call) = plain_shell_call(&name, body) {
            self.calls.push(call);
            return;
        }
        self.calls.push(WrittenCall {
            name,
            body: body.trim().to_string(),
        });
    }

    fn flush_held(&mut self, out: &mut String) {
        out.push_str(&std::mem::take(&mut self.held));
        self.state = State::Text;
    }

    fn flush_function_prefix(&mut self, out: &mut String) {
        out.push_str("<function=");
        out.push_str(&std::mem::take(&mut self.held));
        self.state = State::Text;
    }

    /// Lets the backticks just read open or close inline code.
    fn end_run(&mut self, next: char) {
        let run = std::mem::take(&mut self.run);
        let apostrophe = run == 1 && apostrophe(Some(self.last), Some(next));
        if run == self.code {
            self.code = 0;
        } else if self.code == 0 && !apostrophe {
            self.code = run;
        }
    }

    fn track_fence(&mut self, c: char) {
        match (c, self.ticks) {
            ('\n', _) => self.ticks = Some(0),
            ('`', Some(n)) => {
                if n + 1 == 3 {
                    self.fence = !self.fence;
                    self.ticks = None;
                } else {
                    self.ticks = Some(n + 1);
                }
            }
            (' ' | '\t', Some(0)) => {}
            _ => self.ticks = None,
        }
    }
}

/// A registry tool name: lowercase start, then letters, digits, `_` or `-`.
fn registry_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with(['_', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// A snake_case name with an underscore, like every two-word tool name.
/// Hyphens stay, so a registry id such as `notion__notion-fetch` counts.
fn is_tool_name(name: &str) -> bool {
    registry_name(name) && name.contains('_')
}

/// Tag names that open a written call, including the one-word shell alias.
fn is_written_tag_name(name: &str) -> bool {
    is_tool_name(name) || name == "command"
}

/// Shell tags whose body may be the command text itself, not JSON.
fn accepts_plain_command_body(name: &str) -> bool {
    matches!(name, "shell_command" | "command" | "run_terminal_command")
}

/// Map a plain shell tag body to `run_terminal_command` with `{"command": …}`.
fn plain_shell_call(name: &str, body: &str) -> Option<WrittenCall> {
    if !accepts_plain_command_body(name) {
        return None;
    }
    let command = body.trim();
    if command.is_empty() || command.starts_with(['{', '[', '<']) {
        return None;
    }
    Some(WrittenCall {
        name: "run_terminal_command".into(),
        body: serde_json::json!({ "command": command }).to_string(),
    })
}

/// `<parameter=KEY>VALUE</parameter>` pairs as one JSON object.
///
/// Keys stay in the order they were written. A value that is a JSON array or
/// object is that JSON, byte for byte. Anything else is a string, including
/// newlines. A body that is one JSON object is the arguments themselves.
///
/// `closed` says the function's own end tag was read. Only then does a value
/// with no `</parameter>` end at the next one: without it, the value may have
/// been cut short.
fn parameters_json(body: &str, closed: bool) -> Option<String> {
    let whole = body.trim();
    if whole.starts_with('{') && serde_json::from_str::<Value>(whole).is_ok() {
        return Some(whole.to_string());
    }
    let mut parts = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("<parameter=") {
        let after = &rest[start + "<parameter=".len()..];
        let (key, after_key) = after.split_once('>')?;
        if key.is_empty() || key.contains(|c: char| c.is_whitespace() || c == '<') {
            return None;
        }
        let end = after_key.find("</parameter>");
        let next = after_key.find("\n<parameter=").filter(|_| closed);
        let (value, after_val) = match (end, next) {
            (Some(end), next) if next.is_none_or(|next| end < next) => {
                (&after_key[..end], &after_key[end + "</parameter>".len()..])
            }
            (_, Some(next)) => after_key.split_at(next),
            _ if closed => (after_key, ""),
            _ => return None,
        };
        let encoded = parameter_json(value)?;
        parts.push(format!("{}:{encoded}", serde_json::to_string(key).ok()?));
        rest = after_val;
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("{{{}}}", parts.join(",")))
}

fn parameter_json(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with(['[', '{']) {
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            if value.is_array() || value.is_object() {
                return Some(trimmed.to_string());
            }
        }
    }
    // The format puts one newline on each side of the value. Any other blank
    // space belongs to it, such as the indent of a line of code.
    let raw = raw.strip_prefix('\n').unwrap_or(raw);
    let raw = raw.strip_suffix('\n').unwrap_or(raw);
    serde_json::to_string(raw).ok()
}

/// The calls in a JSON `<tool_call>` body: `{"name": …, "arguments": …}`, or a
/// list of them. Hermes and Qwen3 write `arguments`, Llama writes `parameters`.
fn json_calls(body: &str) -> Vec<WrittenCall> {
    let Ok(value) = serde_json::from_str::<Value>(body.trim()) else {
        return Vec::new();
    };
    let items = match value {
        Value::Array(items) => items,
        item => vec![item],
    };
    let calls: Option<Vec<WrittenCall>> = items.iter().map(json_call).collect();
    calls.unwrap_or_default()
}

fn json_call(item: &Value) -> Option<WrittenCall> {
    let name = item.get("name")?.as_str().filter(|n| !n.is_empty())?;
    let args = item.get("arguments").or_else(|| item.get("parameters"));
    let body = match args {
        None | Some(Value::Null) => "{}".to_string(),
        // Some models put the arguments in a string of JSON.
        Some(Value::String(text)) => text.clone(),
        Some(args) => args.to_string(),
    };
    Some(WrittenCall {
        name: name.to_string(),
        body,
    })
}

/// The calls in a `<tool_call>` body: JSON, or tags of their own.
fn body_calls(mut body: &str) -> Vec<WrittenCall> {
    // A model stuck on the opener writes it many times.
    while let Some(rest) = body.trim_start().strip_prefix("<tool_call>") {
        body = rest;
    }
    let calls = json_calls(body);
    if calls.is_empty() {
        let spans = scan(body, Part::Wrapper).into_iter();
        spans.flat_map(|span| span.calls).collect()
    } else {
        calls
    }
}

/// What a model can write after its last call.
const END_MARKS: [&str; 10] = [
    "</tool_call>",
    "<|call|>",
    "<|end|>",
    "<|return|>",
    "<|eom|>",
    "<|eot|>",
    "<|eot_id|>",
    "<|im_end|>",
    "<|endoftext|>",
    "</s>",
];

/// Nothing but blank space and end marks.
fn only_end_marks(mut text: &str) -> bool {
    loop {
        text = text.trim_start();
        match END_MARKS.iter().find_map(|mark| text.strip_prefix(mark)) {
            Some(rest) => text = rest,
            None => return text.is_empty(),
        }
    }
}

/// The tag a stretch of text starts with.
struct Tag {
    len: usize,
    calls: Vec<WrittenCall>,
    /// The part of it to show.
    shown: String,
}

/// Reads the tag `text` starts with, or `None` when it is only words. A call
/// that can't be read is a tag with no calls: what it holds are its arguments
/// and never calls of their own.
fn read_tag(text: &str) -> Option<Tag> {
    let mut filter = ToolTagFilter::new();
    let mut shown = String::new();
    let mut close = None;
    let mut len = text.len();
    for (at, c) in text.char_indices() {
        filter.push(c, &mut shown);
        match &filter.state {
            State::Text => {
                len = at + c.len_utf8();
                break;
            }
            State::Function(_) if close.is_none() => close = Some("</function>".to_string()),
            State::Inside(name) if close.is_none() => close = Some(format!("</{name}>")),
            _ => {}
        }
    }
    let open = !matches!(filter.state, State::Text);
    shown.push_str(&filter.finish());
    let calls = filter.take_calls();
    let whole = close.is_some_and(|close| open || text[..len].ends_with(&close));
    (whole || !calls.is_empty()).then_some(Tag { len, calls, shown })
}

/// The start of a tag that can hold arguments.
struct OpenTag {
    open: String,
    close: String,
    /// Where its body starts.
    body: usize,
}

impl OpenTag {
    /// The tag that opens at `at`, unless only words follow it.
    fn at(text: &str, at: usize) -> Option<Self> {
        let rest = &text[at..];
        let function = rest.strip_prefix("<function=");
        let after = function.or_else(|| rest.strip_prefix('<'))?;
        // `after` can start anywhere in a long reply, so look no further than
        // a name can reach.
        let end = after.bytes().take(NAME_MAX + 1).position(|b| b == b'>')?;
        let name = &after[..end];
        let body = text.len() - after.len() + end + 1;
        if function.is_some() {
            return registry_name(name).then(|| Self {
                open: "<function=".into(),
                close: "</function>".into(),
                body,
            });
        }
        let rest = text[body..].trim_start();
        let holds = rest.starts_with(['{', '[', '<']);
        let plain_shell = accepts_plain_command_body(name) && !rest.is_empty() && !holds;
        (is_written_tag_name(name) && (holds || plain_shell)).then(|| Self {
            open: format!("<{name}>"),
            close: format!("</{name}>"),
            body,
        })
    }

    /// Where the tag ends, when it closes.
    fn end(&self, text: &str) -> Option<usize> {
        let step = text[self.body..].find(&self.close)?;
        Some(self.body + step + self.close.len())
    }

    /// `place` is in the tag's arguments. If not, the tag was only named, and
    /// the closer that seems to be its own belongs to a later call.
    fn holds(&self, text: &str, place: usize) -> bool {
        let before = &text[self.body..place];
        let count = |mark| before.matches(mark).count();
        let trim = before.trim_start();
        let in_argument = if trim.starts_with(['{', '[']) {
            in_string(before)
        } else {
            count("<parameter=") > count("</parameter>")
        };
        let started = trim.starts_with(['{', '[', '<']);
        // A plain shell command body has no JSON opener; the whole span to
        // the closer still holds the call's arguments.
        let plain_shell = !trim.is_empty()
            && !started
            && self
                .open
                .strip_prefix('<')
                .and_then(|n| n.strip_suffix('>'))
                .is_some_and(accepts_plain_command_body);
        let closes = |end| place < end && !text[place..end].contains(&self.open);
        in_argument || ((started || plain_shell) && self.end(text).is_some_and(closes))
    }
}

/// `json` stops in the middle of a string.
fn in_string(json: &str) -> bool {
    let (mut inside, mut escaped) = (false, false);
    for b in json.bytes() {
        match b {
            _ if escaped => escaped = false,
            b'\\' if inside => escaped = true,
            b'"' => inside = !inside,
            _ => {}
        }
    }
    inside
}

/// Where the call around `place` ends, for calls that start at `at` or later.
/// `at` moves along, so places must be asked in order.
fn call_around(text: &str, at: &mut usize, place: usize) -> Option<usize> {
    while *at < place {
        *at += text[*at..place].find('<')?;
        let Some(tag) = OpenTag::at(text, *at).filter(|tag| tag.body <= place) else {
            *at += 1;
            continue;
        };
        let end = tag.end(text);
        if end.is_none_or(|end| end > place) {
            if tag.holds(text, place) {
                *at = end.unwrap_or(text.len());
                return Some(*at);
            }
            *at = tag.body;
        } else if let Some(end) = end {
            *at = end;
        }
    }
    None
}

/// What a scanned text is.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// A whole reply.
    Reply,
    /// One thought, so thinking tags in it mean nothing.
    Thought,
    /// The body of a `<tool_call>`, which holds no other one.
    Wrapper,
}

/// Markup in a whole reply that calls tools.
struct CallSpan {
    at: usize,
    end: usize,
    calls: Vec<WrittenCall>,
    /// Text in the span that is not part of a call.
    shown: String,
}

/// The calls `text` makes, in one pass from left to right. A call is read to
/// its own end, so nothing in its arguments counts as code or thinking. Calls
/// shown as code, and calls the model only thought about, are left out.
fn scan(text: &str, part: Part) -> Vec<CallSpan> {
    let mut found: Vec<CallSpan> = Vec::new();
    let mut at = 0;
    let mut thought = false;
    // Where the reply's own words start.
    let mut words = 0;
    let labeled = text.trim_start().strip_prefix("THINKING:");
    if let Some(rest) = labeled.filter(|_| part == Part::Reply) {
        let from = text.len() - rest.len();
        let mut seen = from;
        let mut blanks = rest.match_indices("\n\n").map(|(blank, _)| from + blank);
        let Some(blank) = blanks.find(|&blank| call_around(text, &mut seen, blank).is_none())
        else {
            return last_calls(text, from);
        };
        (at, words) = (blank, blank);
    }
    while let Some(step) = text[at..].find(['<', '[', '`', '~']) {
        at += step;
        let rest = &text[at..];
        if rest.starts_with(['`', '~']) {
            at = after_code(text, at);
            continue;
        }
        let spoke = !text[words..at].trim().is_empty();
        let mut seen = at + 1;
        let opened = (part == Part::Reply)
            .then(|| thinking_at(text, at, spoke, |to| call_around(text, &mut seen, to)));
        if let Some((from, end)) = opened.flatten() {
            thought = true;
            let Some(end) = end else {
                found.extend(last_calls(text, from));
                return found;
            };
            (at, words) = (end, end);
            continue;
        }
        let closer = PAIRS.iter().find(|(_, close)| rest.starts_with(close));
        if let Some((_, close)) = closer {
            // Some templates open the thinking in the prompt, so all of the
            // reply up to its closer is thinking.
            if part == Part::Reply && !thought && !quoted(text, at, close) {
                found.clear();
                thought = true;
                words = at + close.len();
            }
            at += close.len();
            continue;
        }
        let skip = !rest.starts_with('<')
            || (part == Part::Wrapper && rest.starts_with("<tool_call>"))
            || named_in_thinking(text, at);
        let Some(tag) = (!skip).then(|| read_tag(rest)).flatten() else {
            at += 1;
            continue;
        };
        let end = at + tag.len;
        if !tag.calls.is_empty() {
            let Tag { calls, shown, .. } = tag;
            found.push(CallSpan {
                at,
                end,
                calls,
                shown,
            });
        }
        at = end;
    }
    found
}

/// The tag at `at` was only named: the thinking around it closes before the
/// tag's arguments start.
fn named_in_thinking(text: &str, at: usize) -> bool {
    let Some(tag) = OpenTag::at(text, at) else {
        return false;
    };
    let end = tag.end(text).unwrap_or(text.len());
    let inside = &text[tag.body..end];
    let closers = PAIRS.iter().filter_map(|(_, close)| inside.find(close));
    let first = closers.min().map(|step| tag.body + step);
    first.is_some_and(|place| !tag.holds(text, place))
}

/// The calls that end thinking which never closed: the model went on to act.
fn last_calls(text: &str, from: usize) -> Vec<CallSpan> {
    let mut spans = scan(&text[from..], Part::Thought);
    let mut end = text.len();
    let mut first = spans.len();
    for (n, span) in spans.iter_mut().enumerate().rev() {
        span.at += from;
        span.end += from;
        if first == n + 1 && only_end_marks(&text[span.end..end]) {
            (first, end) = (n, span.at);
        }
    }
    spans.split_off(first)
}

/// The tool calls a whole reply makes in its text, oldest first. JSON that no
/// tag marks as a call is the answer.
pub fn written_calls(text: &str) -> Vec<WrittenCall> {
    let spans = scan(text, Part::Reply).into_iter();
    spans.flat_map(|span| span.calls).collect()
}

/// `text` without the tool calls it makes.
pub fn strip_tool_tags(text: &str) -> String {
    let mut out = String::new();
    let mut from = 0;
    for span in scan(text, Part::Reply) {
        out.push_str(&text[from..span.at]);
        out.push_str(&span.shown);
        from = span.end;
    }
    out.push_str(&text[from..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAK: &str = "Here's what I found.\n\n<report_findings>\n{\"title\":\"Aqir tokens\",\"items\":[]}\n</report_findings>";
    const QWEN: &str = "<function=notion_query><parameter=query>open cards</parameter></function>";
    const QWEN_WRAPPED: &str = "<tool_call><function=notion_query><parameter=query>open cards</parameter></function></tool_call>";
    const QWEN_MULTI: &str = "<function=notion_query><parameter=query>open\ncards</parameter><parameter=filter>Ready</parameter></function>";

    fn one(text: &str) -> WrittenCall {
        let calls = written_calls(text);
        assert_eq!(calls.len(), 1, "{text} -> {calls:?}");
        calls.into_iter().next().unwrap()
    }

    #[test]
    fn a_written_tool_call_leaves_the_text_and_is_kept() {
        assert_eq!(strip_tool_tags(LEAK).trim(), "Here's what I found.");
        let calls = written_calls(LEAK);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "report_findings");
        assert!(calls[0].body.starts_with("{\"title\""));
    }

    #[test]
    fn a_reply_that_starts_with_a_bracket_still_shows_its_call() {
        let call = one("[Checking]\n<read_file>{\"path\":\"a.rs\"}</read_file>");
        assert_eq!(call.name, "read_file");
        assert_eq!(call.body, "{\"path\":\"a.rs\"}");
    }

    #[test]
    fn a_json_answer_is_not_a_call() {
        assert_eq!(written_calls("[{\"name\":\"Alice\"}]"), []);
        assert_eq!(
            written_calls("{\"name\":\"read_file\",\"arguments\":{}}"),
            []
        );
    }

    #[test]
    fn streamed_in_pieces_it_is_held_back_the_same() {
        let mut f = ToolTagFilter::new();
        let mut shown = String::new();
        for piece in LEAK.as_bytes().chunks(3) {
            shown.push_str(&f.feed(std::str::from_utf8(piece).unwrap()));
        }
        shown.push_str(&f.finish());
        assert_eq!(shown.trim(), "Here's what I found.");
        assert_eq!(f.take_calls().len(), 1);
    }

    #[test]
    fn prose_html_and_code_pass_through() {
        for text in [
            "a < b and c > d",
            "use <b>bold</b> here",
            "<html> is a tag",
            "x<y_",
            "```\n<report_findings>{}</report_findings>\n```",
            "Press <Enter> to go",
            "It writes `<read_file>{}</read_file>` to read.",
            "It writes `<tool_call><function=read_file></function></tool_call>`.",
        ] {
            assert_eq!(strip_tool_tags(text), text, "{text}");
        }
    }

    #[test]
    fn self_closing_and_unclosed_calls_are_dropped_too() {
        assert_eq!(strip_tool_tags("ok <load_tool_schema/> done"), "ok  done");
        assert_eq!(strip_tool_tags("ok <report_findings>{\"items\":["), "ok ");
        assert_eq!(
            strip_tool_tags("see <some_name>notes here"),
            "see <some_name>notes here"
        );
        for text in ["cp file <dest_dir>", "run `cp <src_dir> <dest_dir>` now"] {
            assert_eq!(strip_tool_tags(text), text, "{text}");
        }
        let mut f = ToolTagFilter::new();
        assert_eq!(f.feed("cp <dest_dir> now"), "cp <dest_dir> now");
    }

    #[test]
    fn a_call_right_after_inline_code_is_a_call() {
        for text in [
            "I will inspect `a.rs`<load_tool_schema/>",
            "The user`s file `a.rs`<load_tool_schema/>",
            "`a`\n`b`<load_tool_schema/>",
        ] {
            assert_eq!(one(text).name, "load_tool_schema");
        }
        for example in [
            "`a.rs` or `<load_tool_schema/>`",
            "``<load_tool_schema/>``",
            "`a` or ``<load_tool_schema/>``",
            "`see <load_tool_schema/>`",
            "``see <load_tool_schema/>``",
            "Type ```<load_tool_schema/>``` here",
            "``a`<load_tool_schema/>``",
        ] {
            assert_eq!(written_calls(example), [], "{example}");
        }
        assert_eq!(one("``a`b``<load_tool_schema/>").name, "load_tool_schema");
    }

    const CALL: &str = "<load_tool_schema/>";

    #[test]
    fn a_call_in_the_thinking_is_not_made() {
        for text in [
            format!("<think>I could {CALL} but no.</think>Done."),
            format!("<think>I could {CALL} but no.</think>"),
            format!("<thought>Maybe {CALL}</thought>Done."),
            format!("[THINK]Maybe {CALL}[/THINK]Done."),
            format!("<|channel>thought\nMaybe {CALL}<channel|>Done."),
            format!("<|channel|>analysis<|message|>Maybe {CALL}<|end|>Done."),
            format!("to=self<|message|>Maybe {CALL}<|eom|>Done."),
            format!("<think>a <think>b</think> {CALL}</think>Done."),
            format!("<think>It ends with `</think>`. {CALL}</think>Done."),
            // The prompt opened the thinking.
            format!("Maybe {CALL}\n</think>\nDone."),
            format!("<think>I could {CALL} but I should ask"),
            format!("THINKING:\nMaybe {CALL}\n\nDone."),
        ] {
            assert_eq!(written_calls(&text), [], "{text}");
            assert_eq!(strip_tool_tags(&text), text);
        }
    }

    #[test]
    fn a_call_next_to_thinking_is_made() {
        for text in [
            format!("<think>Not <read_file/>.</think>{CALL}"),
            format!("Not <read_file/>.</think>{CALL}"),
            // A block the thinking left open ends with it.
            format!("Draft:\n```xml\n<read_file/>\n</think>\n{CALL}"),
            format!("Draft:\n```xml\n<read_file/>\n</think>\n{CALL}\n```sh\nls\n```"),
            format!("<think>Not <read_file/>. I will act.\n{CALL}\n"),
            format!("{CALL}\n<think>Done?</think>"),
            format!("<think>a</think>{CALL}</think>"),
            format!("THINKING:\nNot <read_file/>.\n\n{CALL}"),
            format!("THINKING:\nplan\n{CALL}"),
            format!("<think>Now act.\n{CALL}<|im_end|>"),
            format!("<think>Now act.\n{CALL}\n</tool_call>"),
            format!("<|channel|>analysis<|message|>Act. {CALL}<|call|>"),
        ] {
            assert_eq!(one(&text).name, "load_tool_schema", "{text}");
        }
    }

    #[test]
    fn arguments_keep_thinking_tags_and_code() {
        let body = r#"{"text":"<think>a</think> `b ```\n~~~ [THINK]"}"#;
        let text = format!("Writing `it`.\n<write_file>{body}</write_file>\n{CALL}");
        let calls = written_calls(&text);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].body, body);
        assert_eq!(calls[1].name, "load_tool_schema");
    }

    #[test]
    fn a_thinking_closer_in_the_arguments_closes_nothing() {
        let body = format!(r#"{{"content":"a </think> {CALL} b"}}"#);
        let write = format!("<write_file>{body}</write_file>");
        for text in [
            format!("<think>Now write it.\n{write}"),
            format!("<think>Plan the <think> parser.</think>\n{write}"),
            format!("I'll update the <think> parser.\n{write}"),
        ] {
            let call = one(&text);
            assert_eq!((call.name.as_str(), &call.body), ("write_file", &body));
        }
        let text =
            "THINKING:\nplan\n<function=write_file><parameter=text>a\n\nb</parameter></function>";
        assert_eq!(one(text).body, r#"{"text":"a\n\nb"}"#);
        let content = format!("<parameter=x>1</parameter> </think> <tool_call> {CALL}");
        let text = format!(
            r#"<tool_call>{{"name":"write_file","arguments":{{"content":"{content}"}}}}</tool_call>"#
        );
        let call = one(&text);
        assert_eq!(call.body, format!(r#"{{"content":"{content}"}}"#));
        // The same when the call can't be read, or never closes.
        for write in [
            format!("<write_file>{{\"content\":\"l1\n\nl2 </think> {CALL} b\"}}</write_file>"),
            format!("<write_file>\n<path>a</path><content></think> {CALL}</content></write_file>"),
            format!("<function=write_file>{{\"content\":\"l1\nl2 </think> {CALL}\"}}</function>"),
            format!("<write_file>{{\"content\":\"l1 </think> {CALL} b"),
            format!("<function=write_file><parameter=text>l1 </think> {CALL} b"),
            "<tool_call>\n<function=write_file>\n<parameter=text>\n<parameter=x>\n1\n</parameter>\n</think>\n<tool_call>\n<function=run_command>{}</function>\n</tool_call>\n</parameter>\n</function>\n</tool_call>".to_string(),
        ] {
            for before in [
                "<think>Write.\n",
                "I'll fix the <think> parser.\n",
                "<think>The <think> tag.</think>\n",
                "THINKING:\nplan\n",
                "",
            ] {
                let calls = written_calls(&format!("{before}{write}"));
                let names: Vec<_> = calls.iter().map(|call| call.name.as_str()).collect();
                assert!(
                    names.is_empty() || names == ["write_file"],
                    "{before}{write} -> {names:?}"
                );
            }
        }
        // A broken call can't hide where the thinking ends.
        let text = format!("<think>Not <read_file>{{\"path\": </think>{CALL}");
        assert_eq!(one(&text).name, "load_tool_schema");
    }

    #[test]
    fn a_tag_named_in_the_thinking_takes_no_later_arguments() {
        let read = "<function=read_file>\n<parameter=path>\na\n</parameter>\n</function>";
        let json =
            "<tool_call>\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}\n</tool_call>";
        for text in [
            format!("<think>I'll use <function=read_file>.</think>\n{read}\nReading."),
            format!("<think>Should I use <function=delete_file> or read?</think>\n{read}"),
            format!("Should I use <function=delete_file> or read?</think>\n{read}"),
            format!("<think>I'll emit <tool_call>\n</think>\n{json}\nReading."),
            format!("<think>First {json}</think>{json}"),
            format!("<think>I emit <tool_call>\n</think>\n{read}\n</tool_call>\nReading."),
        ] {
            let call = one(&text);
            assert_eq!(
                (call.name.as_str(), call.body.as_str()),
                ("read_file", "{\"path\":\"a\"}"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_call_in_the_arguments_of_a_broken_call_is_not_made() {
        for text in [
            format!("<function=write_file>{{\"content\": \"bad\n {CALL}\"}}</function>"),
            format!("<tool_call><function=write_file>{{\"content\": \"bad\n {CALL}\"}}</function></tool_call>"),
            format!("<function=write_file>\n<parameter=content>\nExample:\n{CALL}\nmore"),
            format!("<write_file>\n<path>a</path><content>{CALL}</content>"),
        ] {
            assert_eq!(written_calls(&text), [], "{text}");
        }
    }

    #[test]
    fn a_call_in_any_code_is_an_example() {
        for text in [
            format!("~~~\n{CALL}\n~~~"),
            format!("````md\n```xml\n{CALL}\n```\n{CALL}\n````"),
            format!("```xml\n</think>\n{CALL}\n```"),
            format!("~~~\n</think>\n{CALL}\n~~~"),
            format!("Models write `</think> {CALL}` here."),
            format!("<think>a</think>```xml\n</think>\n{CALL}\n```"),
            format!("```markdown\n```Python\n{CALL}\n```\n```"),
            format!("```markdown\n```python main.py\n{CALL}\n```\n```"),
            format!("1. ```xml\n   {CALL}\n   ```"),
            format!("> ```\n> {CALL}\n> ```"),
            format!("<tool_example>\n```xml\n{CALL}\n```\n</tool_example>"),
            format!("<tool_example>`{CALL}`"),
            format!("\u{4f7f}\u{7528}`{CALL}`\u{6765}"),
            format!("the tag`{CALL}`"),
            format!("`Use {CALL}`"),
            format!("`` ` {CALL} ``"),
            format!("``{CALL} or ` and <read_file/>``"),
            format!("`\n{CALL}\n`"),
            "`<tool_call>\n<function=read_file><parameter=path>a</parameter></function>\n</tool_call>`".into(),
        ] {
            assert_eq!(written_calls(&text), [], "{text}");
            assert_eq!(strip_tool_tags(&text), text);
        }
    }

    #[test]
    fn marks_that_open_no_code_hide_no_call() {
        for text in [
            format!("Quote ``name'' in `a.rs`{CALL}"),
            format!("``{CALL}"),
            format!("A stray ` here.\n{CALL}\nThen `b`."),
            format!("````md\nx\n````{CALL}"),
            format!("<tool_example>\n```xml\n<read_file/>\n```\n</tool_example>\n{CALL}"),
            format!("```\nfoo\n```Now I'll read it.\n{CALL}"),
            format!("```sh\nls\n``` Done\n{CALL}"),
            format!("```sh\nls\n```Next:\n{CALL}"),
            format!("~~~~~~~~\n{CALL}"),
            format!("L`\u{e9}t\u{e9} {CALL} et l`\u{e9}t\u{e9}"),
            format!("The \"<think>\" tag marks it.\n{CALL}\nReading now."),
        ] {
            assert_eq!(one(&text).name, "load_tool_schema", "{text}");
        }
    }

    #[test]
    fn a_reply_full_of_open_tags_is_read_quickly() {
        let start = std::time::Instant::now();
        for tag in [
            "<some_tag>",
            "<tool_call>\n",
            "<function=grep>",
            "<think>",
            "<think>a",
            "<think><some_tag>",
            "<think>a<some_tag></think>",
            "<some_tag></think>",
            "<tool_call>\n<think>\n",
            "<tool_call><b>",
            "```\n",
            "` ",
        ] {
            written_calls(&tag.repeat(1_000));
        }
        for (open, close) in [
            ("<tool_call>", "</tool_call>"),
            ("<some_tag>", "</some_tag>"),
        ] {
            let nested = open.repeat(1_000) + &close.repeat(1_000);
            written_calls(&nested);
            written_calls(&format!("<think>{nested}</think>"));
        }
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }

    #[test]
    fn a_call_inside_matching_backticks_does_not_run_when_streamed() {
        fn streamed(text: &str, n: usize) -> Vec<WrittenCall> {
            let mut filter = ToolTagFilter::new();
            for piece in text.as_bytes().chunks(n) {
                filter.feed(std::str::from_utf8(piece).unwrap());
            }
            filter.finish();
            filter.take_calls()
        }
        for example in [
            "`<load_tool_schema/>`",
            "``<load_tool_schema/>``",
            "see ``<load_tool_schema/>`` now",
            "`see <load_tool_schema/>`",
            "``see <load_tool_schema/>``",
            "Type ```<load_tool_schema/>``` here",
            "``a`<load_tool_schema/>``",
        ] {
            assert_eq!(written_calls(example), [], "{example}");
            for n in [1, 2, 3] {
                assert_eq!(streamed(example, n), [], "{example} chunks of {n}");
            }
        }
        for call in [
            "<load_tool_schema/>",
            "`a.rs`<load_tool_schema/>",
            "``a`b``<load_tool_schema/>",
        ] {
            assert_eq!(one(call).name, "load_tool_schema", "{call}");
            for n in [1, 2, 3] {
                let got = streamed(call, n);
                assert_eq!(got.len(), 1, "{call} chunks of {n}: {got:?}");
                assert_eq!(got[0].name, "load_tool_schema");
            }
        }
    }

    #[test]
    fn qwen_function_xml_is_a_notion_query_call() {
        let call = one(QWEN);
        assert_eq!(call.name, "notion_query");
        assert_eq!(call.body, "{\"query\":\"open cards\"}");
    }

    #[test]
    fn qwen_function_xml_inside_tool_call_is_the_same_call() {
        let call = one(QWEN_WRAPPED);
        assert_eq!(call.name, "notion_query");
        assert_eq!(call.body, "{\"query\":\"open cards\"}");
    }

    #[test]
    fn qwen_function_xml_keeps_a_newline_and_a_second_parameter() {
        let call = one(QWEN_MULTI);
        assert_eq!(call.name, "notion_query");
        assert_eq!(
            call.body,
            "{\"query\":\"open\\ncards\",\"filter\":\"Ready\"}"
        );
        let value: Value = serde_json::from_str(&call.body).unwrap();
        assert_eq!(value["query"], "open\ncards");
        assert_eq!(value["filter"], "Ready");
    }

    #[test]
    fn json_written_calls_still_parse() {
        let read = one("<read_file>{\"target_file\":\"probe.txt\"}</read_file>");
        assert_eq!(read.name, "read_file");
        assert_eq!(read.body, "{\"target_file\":\"probe.txt\"}");
    }

    #[test]
    fn a_json_tool_call_is_the_named_call() {
        for (text, name, body) in [
            (
                "<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.rs\"}}\n</tool_call>",
                "read_file",
                "{\"path\":\"a.rs\"}",
            ),
            (
                "<tool_call>{\"name\":\"grep\",\"parameters\":{\"q\":\"x\"}}</tool_call>",
                "grep",
                "{\"q\":\"x\"}",
            ),
            (
                "<tool_call>{\"name\":\"grep\",\"arguments\":\"{\\\"q\\\":1}\"}</tool_call>",
                "grep",
                "{\"q\":1}",
            ),
            ("<tool_call>{\"name\":\"status\"}</tool_call>", "status", "{}"),
        ] {
            let call = one(text);
            assert_eq!((call.name.as_str(), call.body.as_str()), (name, body));
            assert_eq!(strip_tool_tags(text), "");
        }
        let two = written_calls(
            "<tool_call>[{\"name\":\"a\",\"arguments\":{}},{\"name\":\"b\",\"arguments\":{}}]</tool_call>",
        );
        assert_eq!([two[0].name.as_str(), two[1].name.as_str()], ["a", "b"]);
        // Broken JSON stays a call nobody can run, so it is reported.
        assert_eq!(
            one("<tool_call>{\"name\": \"grep\", </tool_call>").name,
            "tool_call"
        );
    }

    #[test]
    fn qwen_function_values_survive_as_written() {
        let call = one("<function=grep>{\"q\":\"x\"}</function>");
        assert_eq!(call.body, "{\"q\":\"x\"}");
        let call = one(
            "<function=edit_file>\n<parameter=oldText>\n    let a = 1;\n</parameter>\n</function>",
        );
        assert_eq!(call.body, "{\"oldText\":\"    let a = 1;\"}");
        // A missing `</parameter>` ends at the next parameter.
        let call = one(
            "<function=grep>\n<parameter=q>\nfoo\n<parameter=path>\nsrc\n</parameter>\n</function>",
        );
        assert_eq!(call.body, "{\"q\":\"foo\",\"path\":\"src\"}");
        // The reply stopped inside a value, so there is no whole call to run.
        let cut = "<function=write_file>\n<parameter=text>\nhalf a fi";
        assert_eq!(written_calls(cut), Vec::new());
    }

    #[test]
    fn qwen_markup_is_not_shown() {
        for raw in [QWEN, QWEN_WRAPPED] {
            let shown = strip_tool_tags(raw);
            assert!(!shown.contains("<function="), "{shown}");
            assert!(!shown.contains("<parameter="), "{shown}");
            assert!(!shown.contains("<tool_call>"), "{shown}");
            assert!(!shown.contains("</function>"), "{shown}");
            let prefixed = format!("I'll look that up.\n{raw}");
            let shown = strip_tool_tags(&prefixed);
            assert!(!shown.contains("<function="), "{shown}");
            assert!(!shown.contains("<parameter="), "{shown}");
            assert!(!shown.contains("<tool_call>"), "{shown}");
            assert!(!shown.contains("</function>"), "{shown}");
            assert_eq!(shown.trim(), "I'll look that up.");
        }
    }

    #[test]
    fn two_qwen_calls_stay_in_order() {
        let text = "I'll look that up.\n<function=notion_query><parameter=query>open cards</parameter></function>\n<function=read_file><parameter=target_file>probe.txt</parameter></function>";
        let calls = written_calls(text);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "notion_query");
        assert_eq!(calls[0].body, "{\"query\":\"open cards\"}");
        assert_eq!(calls[1].name, "read_file");
        assert_eq!(calls[1].body, "{\"target_file\":\"probe.txt\"}");
        assert_eq!(strip_tool_tags(text).trim(), "I'll look that up.");
    }

    #[test]
    fn todo_write_json_and_qwen_parameter_array() {
        let json = "<todo_write>{\"todos\":[{\"id\":\"1\",\"content\":\"fetch the card\",\"status\":\"in_progress\"}]}</todo_write>";
        let call = one(json);
        assert_eq!(call.name, "todo_write");
        assert_eq!(
            call.body,
            "{\"todos\":[{\"id\":\"1\",\"content\":\"fetch the card\",\"status\":\"in_progress\"}]}"
        );
        let xml = "<function=todo_write><parameter=todos>[{\"id\":\"1\",\"content\":\"fetch the card\",\"status\":\"in_progress\"}]</parameter></function>";
        let call = one(xml);
        assert_eq!(call.name, "todo_write");
        assert_eq!(
            call.body,
            "{\"todos\":[{\"id\":\"1\",\"content\":\"fetch the card\",\"status\":\"in_progress\"}]}"
        );
    }

    #[test]
    fn registry_names_parse_from_function_tags_including_hyphens() {
        for name in [
            "read_file",
            "grep",
            "run_terminal_command",
            "todo_write",
            "notion__notion-fetch",
            "definitely_not_a_tool",
        ] {
            let text = format!("<function={name}><parameter=path>x</parameter></function>");
            let call = one(&text);
            assert_eq!(call.name, name);
            assert_eq!(call.body, "{\"path\":\"x\"}");
            assert_eq!(strip_tool_tags(&text), "");
        }
    }

    /// The exact leaked reply shape from the local coding-gate audit: a small
    /// local model wrote `<shell_command>…</shell_command>` as chat text.
    const LEAKED_SHELL: &str = r#"<shell_command>cd "$env:USERPROFILE\Desktop\ts-harness"; node --experimental-strip-types --test src/harness.test.ts ; tsc --noEmit</shell_command>"#;

    #[test]
    fn a_plain_shell_command_tag_is_a_written_run_terminal_call() {
        let call = one(LEAKED_SHELL);
        assert_eq!(call.name, "run_terminal_command");
        let args: Value = serde_json::from_str(&call.body).expect("json args");
        assert_eq!(
            args["command"].as_str(),
            Some(
                r#"cd "$env:USERPROFILE\Desktop\ts-harness"; node --experimental-strip-types --test src/harness.test.ts ; tsc --noEmit"#
            )
        );
        assert_eq!(strip_tool_tags(LEAKED_SHELL), "");
        assert!(
            !strip_tool_tags(&format!("Done.\n{LEAKED_SHELL}")).contains("<shell_command>"),
            "markup must not leak to Chat"
        );
        for (tag, cmd) in [
            ("command", "npm --version"),
            ("run_terminal_command", "cargo test -p nyx-core"),
            ("shell_command", "Get-ChildItem"),
        ] {
            let text = format!("<{tag}>{cmd}</{tag}>");
            let call = one(&text);
            assert_eq!(call.name, "run_terminal_command", "{text}");
            let args: Value = serde_json::from_str(&call.body).unwrap();
            assert_eq!(args["command"].as_str(), Some(cmd), "{text}");
            assert_eq!(strip_tool_tags(&text), "");
        }
        // Code fences and inline code stay examples, never calls.
        let fenced = format!("```\n{LEAKED_SHELL}\n```");
        assert_eq!(written_calls(&fenced), []);
        assert_eq!(strip_tool_tags(&fenced), fenced);
        let inline = "Type `<shell_command>ls</shell_command>` to run.";
        assert_eq!(written_calls(inline), []);
        assert_eq!(strip_tool_tags(inline), inline);
    }

    #[test]
    fn streamed_plain_shell_command_is_held_back_the_same() {
        let mut f = ToolTagFilter::new();
        let mut shown = String::new();
        for piece in LEAKED_SHELL.as_bytes().chunks(7) {
            shown.push_str(&f.feed(std::str::from_utf8(piece).unwrap()));
        }
        shown.push_str(&f.finish());
        assert_eq!(shown, "");
        let calls = f.take_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "run_terminal_command");
    }
}
