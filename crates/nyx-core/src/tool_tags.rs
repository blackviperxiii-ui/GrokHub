//! Tool calls a model wrote into its reply as text (LO-51).
//!
//! A model that can't, or didn't, call a tool sometimes writes the call as a
//! tag in its reply: `<report_findings>{…}</report_findings>`, or as Qwen3-Coder
//! XML: `<function=NAME><parameter=KEY>VALUE</parameter></function>`, with or
//! without a `<tool_call>` wrapper. That markup is never meant for the user.
//! [`ToolTagFilter`] holds it back from the visible text, streaming or whole,
//! and keeps the calls so the agent can run every name this turn offered.

use serde_json::Value;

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
                    self.end_run();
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
                let name_ok = |n: &str| is_tool_name(n);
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
                        if is_tool_name(&name) {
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
                if self
                    .body
                    .trim_start()
                    .starts_with(|c: char| !matches!(c, '{' | '[' | '<'))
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
    fn end_run(&mut self) {
        let run = std::mem::take(&mut self.run);
        if run == self.code {
            self.code = 0;
        } else if self.code == 0 && (run > 1 || !self.last.is_alphanumeric()) {
            // One backtick after a letter is an apostrophe.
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
fn body_calls(body: &str) -> Vec<WrittenCall> {
    let calls = json_calls(body);
    if calls.is_empty() {
        written_calls(body)
    } else {
        calls
    }
}

/// The tool calls written into `text`, oldest first. JSON that no tag marks as
/// a call is the answer.
pub fn written_calls(text: &str) -> Vec<WrittenCall> {
    if !text.contains('<') {
        return Vec::new();
    }
    let mut filter = ToolTagFilter::new();
    filter.feed(text);
    filter.finish();
    filter.take_calls()
}

/// `text` without the tool calls written into it.
pub fn strip_tool_tags(text: &str) -> String {
    if !text.contains('<') {
        return text.to_string();
    }
    let mut filter = ToolTagFilter::new();
    let mut out = filter.feed(text);
    out.push_str(&filter.finish());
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
}
