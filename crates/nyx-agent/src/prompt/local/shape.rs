//! What one model's template and execution profile ask of a request: where
//! the turn context goes, how thinking is kept, which vendor prompt leads,
//! and whether its tool calls are constrained.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use nyx_core::local_facts::routing::{self, ExecutionProfile, Quirk, SystemPrompt};
use nyx_core::local_facts::ToolStanding;
use nyx_core::local_starter::estimate;
use serde_json::{json, Value};

use super::{content_text, keeps_thinking, lock, Caps, Family};

/// When a model's tool calls are asked for as constrained JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Constrain {
    #[default]
    Never,
    /// After a native call came back broken.
    OnFailure,
    Always,
}

/// How one request is shaped for its model.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shape {
    pub(crate) profile: Option<Arc<ExecutionProfile>>,
    pub(crate) constrain: Constrain,
}

impl Shape {
    /// The shape for the model `ids` name, the most exact id first.
    pub(crate) fn of(caps: &Caps, profile: Option<Arc<ExecutionProfile>>, ids: &[&str]) -> Self {
        let constrain = if caps.llama {
            let build = caps
                .build
                .or_else(crate::route::local_ladder::current_engine_build);
            constrain_for(caps, ids, build)
        } else {
            Constrain::Never
        };
        Self { profile, constrain }
    }

    fn has(&self, quirk: Quirk) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|p| p.quirks.contains(&quirk))
    }

    pub(super) fn names_results(&self) -> bool {
        self.has(Quirk::ToolResultNeedsName)
    }

    /// The template flag that keeps thinking across tool steps, and its value.
    pub(super) fn keep_flag(&self, template: &str) -> Option<(String, bool)> {
        if keeps_thinking(template) {
            return None;
        }
        let own = self
            .profile
            .as_ref()
            .and_then(|p| p.thinking.keep_thinking.as_ref())
            .map(|k| (k.kwarg.as_str(), k.value));
        own.into_iter()
            .chain([
                ("preserve_thinking", true),
                ("truncate_history_thinking", false),
                ("keep_cots", true),
            ])
            .find(|(flag, _)| !flag.is_empty() && template.contains(flag))
            .map(|(flag, value)| (flag.to_string(), value))
    }

    /// Whether the turn context joins the newest question. A message of its own
    /// breaks templates that alternate roles, and reads as a new question to
    /// those that drop the thinking before the last one.
    pub(super) fn joins_context(&self, template: &str, family: Option<Family>) -> bool {
        let has = |mark: &str| template.contains(mark);
        if family == Some(Family::Mistral)
            || has("must alternate")
            || self.has(Quirk::AlternatingRoles)
        {
            return true;
        }
        if keeps_thinking(template) || self.keep_flag(template).is_some() {
            return false;
        }
        has("last_query_index")
            || has("last_user_idx")
            || self.has(Quirk::TrailingUserIsNewQuery)
            || self.has(Quirk::OpenTurnAfterCalls)
    }

    /// The vendor's prompt that goes ahead of ours.
    pub(super) fn vendor_prompt(&self, template: &str, body: &Value) -> Option<String> {
        let appends = self
            .profile
            .as_ref()
            .is_some_and(|p| p.system_prompt == SystemPrompt::AppendToVendor);
        let thinking = body["chat_template_kwargs"]["thinking"] == true;
        if thinking && template.contains("thinking_prompt") {
            return literal(template, "thinking_prompt");
        }
        let vendor = literal(template, "default_system_message")?;
        // The reasoning prompt is what makes these models think, whatever
        // the file is called.
        (appends || vendor.contains("[THINK]")).then_some(vendor)
    }
}

/// The string a template assigns to `name`: `{% set name = '…' %}`.
fn literal(template: &str, name: &str) -> Option<String> {
    let rest = template
        .match_indices(name)
        .find_map(|(at, _)| template[at + name.len()..].trim_start().strip_prefix('='))?;
    let mut chars = rest.trim_start().chars();
    let quote = chars.next().filter(|c| matches!(c, '\'' | '"'))?;
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                other => out.push(other),
            },
            c if c == quote => return Some(out).filter(|o| !o.trim().is_empty()),
            c => out.push(c),
        }
    }
    None
}

/// Put `vendor` ahead of the system message.
pub(super) fn lead_with(messages: &mut [Value], vendor: &str) {
    if let Some(first) = messages.first_mut()
        && first["role"] == "system"
        && let Some(content) = first["content"].as_str()
        && !content.starts_with(vendor)
    {
        first["content"] = json!(if content.trim().is_empty() {
            vendor.to_string()
        } else {
            format!("{vendor}\n\n{content}")
        });
    }
}

/// Take `vendor` off the system message again.
pub(super) fn drop_lead(messages: &mut [Value], vendor: &str) {
    if let Some(first) = messages.first_mut()
        && first["role"] == "system"
        && let Some(rest) = first["content"]
            .as_str()
            .and_then(|c| c.strip_prefix(vendor))
    {
        first["content"] = json!(rest.trim_start());
    }
}

pub(super) fn thinking_prompt(template: &str) -> Option<String> {
    literal(template, "thinking_prompt")
}

/// Append `text` to the newest question, where it stays put across the tool
/// steps that follow. With no question it joins the last tool result.
pub(super) fn join_question(messages: &mut [Value], text: &str) -> bool {
    let at = messages
        .iter()
        .rposition(|m| m["role"] == "user")
        .or_else(|| {
            messages
                .len()
                .checked_sub(1)
                .filter(|&i| messages[i]["role"] == "tool")
        });
    let Some(at) = at else {
        return false;
    };
    join(&mut messages[at], text);
    true
}

/// Append `text` to the last message when that is a question or a tool result.
pub(super) fn join_last(messages: &mut [Value], text: &str) -> bool {
    let Some(last) = messages
        .last_mut()
        .filter(|m| m["role"] == "user" || m["role"] == "tool")
    else {
        return false;
    };
    join(last, text);
    true
}

fn join(message: &mut Value, text: &str) {
    match &mut message["content"] {
        Value::String(content) => {
            if !content.is_empty() {
                content.push_str("\n\n");
            }
            content.push_str(text);
        }
        Value::Array(parts) => parts.push(json!({"type": "text", "text": text})),
        other => *other = json!(text),
    }
}

/// Write earlier tool steps the way constrained calls are made: each step's
/// calls as one `{"calls": […]}` reply and their results as one user message,
/// since some templates drop a tool result that follows no native call.
pub(super) fn constrained_history(messages: &mut Vec<Value>) {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    let mut in_results = false;
    for mut message in messages.drain(..) {
        if message["role"] == "tool" {
            let result = format!(
                "<tool_response>\n{}\n</tool_response>",
                content_text(&message["content"])
            );
            match out.last_mut() {
                Some(last) if in_results => join(last, &result),
                _ => out.push(json!({"role": "user", "content": result})),
            }
            in_results = true;
            continue;
        }
        in_results = false;
        let calls = message
            .as_object_mut()
            .and_then(|m| m.remove("tool_calls"))
            .and_then(|calls| match calls {
                Value::Array(calls) if !calls.is_empty() => Some(calls),
                _ => None,
            });
        if let Some(calls) = calls {
            let calls: Vec<String> = calls
                .iter()
                .map(|call| {
                    let f = &call["function"];
                    let arguments = match &f["arguments"] {
                        Value::String(text) => text.as_str(),
                        other => &other.to_string(),
                    };
                    format!("{{\"name\":{},\"arguments\":{arguments}}}", f["name"])
                })
                .collect();
            join(
                &mut message,
                &format!("{{\"calls\":[{}]}}", calls.join(",")),
            );
        }
        out.push(message);
    }
    *messages = out;
}

/// Run `trim` with the results of a constrained history marked as tool
/// results, so they are shortened and dropped like any others and the
/// question before them stays.
pub(crate) fn trim_constrained(body: &mut Value, trim: impl FnOnce(&mut Value) -> bool) -> bool {
    let mark = |body: &mut Value, from: &str, to: &str| {
        for message in body["messages"].as_array_mut().into_iter().flatten() {
            if message["role"] == from
                && message["content"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("<tool_response>"))
            {
                message["role"] = json!(to);
            }
        }
    };
    mark(body, "user", "tool");
    let trimmed = trim(body);
    mark(body, "tool", "user");
    trimmed
}

/// Write `thinking` into the content, for templates that read it only there.
pub(super) fn inline_thinking(message: &mut Value, thinking: &str) {
    let words = content_text(&message["content"]);
    message["content"] = json!(format!("<think>\n{}\n</think>\n\n{words}", thinking.trim()));
}

fn constrain_for(caps: &Caps, ids: &[&str], build: Option<u32>) -> Constrain {
    let facts = routing::current();
    let listed = caps
        .model_path
        .as_deref()
        .into_iter()
        .chain(ids.iter().copied())
        .map(|id| {
            let id = id.trim();
            let id = id
                .strip_prefix(crate::route::local::LOCAL_PREFIX)
                .unwrap_or(id);
            crate::route::local_swap::catalog_for(Path::new(id)).map_or(id, |m| m.id)
        })
        // A placeholder id such as `small` says nothing about the model.
        .find(|id| {
            nyx_core::local_setup::facts(id).is_some()
                || facts
                    .model(id)
                    .is_some_and(|m| m.profile.is_some() || m.arch.is_some())
        });
    let standing = match listed {
        Some(id) => {
            let weak = facts
                .model(id)
                .and_then(|m| m.tool_reliability)
                .is_some_and(|r| r < facts.thresholds().tool_reliability);
            if weak {
                return Constrain::Always;
            }
            nyx_core::local_setup::recorded_standing(id, build)
        }
        None => {
            let read = caps
                .model_path
                .as_deref()
                .and_then(|path| file_standing(path, build));
            read.or_else(|| {
                let arch = match caps.family? {
                    Family::Qwen4 => "qwen4exp",
                    Family::Gemma4 => "gemma4",
                    _ => return None,
                };
                facts.arch(arch)?.standing("", build)
            })
        }
    };
    match standing {
        Some(ToolStanding::Held) => Constrain::Always,
        Some(ToolStanding::NotDefault) => Constrain::OnFailure,
        Some(ToolStanding::Clear) | None => Constrain::Never,
    }
}

/// The standing the architecture in a GGUF header is known for.
fn file_standing(path: &str, build: Option<u32>) -> Option<ToolStanding> {
    type Seen = HashMap<(String, Option<u32>), Option<ToolStanding>>;
    static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);
    let key = (path.to_string(), build);
    if let Some(hit) = lock(&SEEN).get(&key) {
        return *hit;
    }
    let found = estimate::read_header(Path::new(path))
        .ok()
        .and_then(|h| estimate::standing(&h, build));
    let mut seen = lock(&SEEN);
    if seen.len() >= 64 {
        seen.clear();
    }
    seen.insert(key, found);
    found
}
