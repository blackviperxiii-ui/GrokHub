//! The tools a request to OpenRouter's free models carries: those of the
//! chat's mode, plus a group the ask or an attached file calls for. The rest
//! wait behind `tool_search` and `load_tool_schema`, so a mode never loses the
//! way to a tool. Descriptions are cut to a sentence.
//!
//! Nothing here allows or refuses a tool: the gate still does, by name.

use serde_json::Value;

use super::registry::{self, LOAD_TOOL_SCHEMA, TOOL_SEARCH};

/// What a chat is for, as far as its tools go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Chat, Hangout and voice.
    Chat,
    /// A chat on a project, or a coding step.
    Coding,
    /// Print Lab's own chat.
    PrintLab,
}

const DISCOVERY: &[&str] = &[TOOL_SEARCH, LOAD_TOOL_SCHEMA];
const FILES: &[&str] = super::set::CHAT_FILE_TOOLS;
const SHELL: &[&str] = super::set::PC_TOOLS;

impl Mode {
    pub(crate) fn of(session: &str, class: &str) -> Self {
        if crate::print_lab_chat::is_print_lab(session) {
            Self::PrintLab
        } else if crate::code_guard::is_set(session)
            || crate::code_guard::is_project_chat(session)
            || is_coding(class)
        {
            Self::Coding
        } else {
            Self::Chat
        }
    }

    /// The groups of tools the mode always has.
    fn groups(self) -> &'static [&'static [&'static str]] {
        const CODE: &[&str] = &["todo_write", "skill", "web_search"];
        match self {
            Self::Chat => &[DISCOVERY, &["web_search", "recall_memory"]],
            Self::Coding => &[DISCOVERY, FILES, SHELL, super::set::PROJECT_NAV_TOOLS, CODE],
            // Its printing tools are pinned to the chat ([`registry::pinned_tools`]).
            Self::PrintLab => &[DISCOVERY, &["read_file", "list_dir", "web_search"]],
        }
    }
}

/// Whether steps of `class` write code, so they get longer answers.
pub(crate) fn is_coding(class: &str) -> bool {
    class.starts_with("code:") || class == "debug"
}

/// A group a chat of another mode gets when the ask has one of the words.
/// The words name the thing itself: one that also fits plain talk ("write",
/// "run", "change") is not enough to send a whole group.
const ON_ASK: &[(&[&str], &[&str])] = &[
    (
        &[
            "file",
            "folder",
            "directory",
            "document",
            "readme",
            "### file:",
            ".md",
            ".txt",
            ".json",
            ".csv",
            ".pdf",
            ".log",
            ".rs",
            ".py",
            ".js",
            ".ts",
            ".toml",
            ".yaml",
            "c:\\",
            "~/",
            "code",
            "script",
        ],
        FILES,
    ),
    (
        &[
            "install",
            "uninstall",
            "terminal",
            "command",
            "shell",
            "powershell",
            "git",
            "disk space",
            "process",
            "my computer",
            "my pc",
            "my mac",
            "my laptop",
        ],
        SHELL,
    ),
    (
        &[
            "http://", "https://", "www.", "website", "web page", "webpage",
        ],
        &["web_fetch"],
    ),
    (
        &["screen", "screenshot", "window", "click", "desktop"],
        &[
            "look_at_screen",
            "screenshot",
            "screen_controls",
            "click",
            "set_control_text",
            "move",
            "drag",
            "scroll",
            "type",
            "key",
        ],
    ),
    (
        &["remember", "forget", "memory", "memories", "about me"],
        &["recall_memory", "remember", "forget", "know_me_tags"],
    ),
    (
        &["remind", "reminder", "follow up", "follow-up"],
        &["follow_up"],
    ),
    (
        &[
            "automation",
            "routine",
            "schedule",
            "every day",
            "every morning",
            "every week",
        ],
        &[
            "automation_list",
            "automation_create",
            "scheduler_list",
            "scheduler_create",
            "scheduler_delete",
            "run_routine",
            "save_routine",
        ],
    ),
    (
        &["connector", "connection", "mcp", "integration"],
        &[
            "connection_list",
            "connection_find",
            "connection_reload",
            "connection_add",
        ],
    ),
    (&["skill"], &["skill", "skill_list"]),
    (
        &["subagent", "in parallel", "delegate"],
        &[
            "spawn_subagent",
            "get_command_or_subagent_output",
            "agent_message",
        ],
    ),
    (&["pulse", "digest"], &["pulse_read"]),
    (&["my board", "backlog", "ticket"], &["board_cards"]),
    (
        &["broken", "crash", "diagnose", "slow"],
        &["diagnose", "run_terminal_command"],
    ),
    (
        &[
            "3d print", "3d model", "printer", "stl", "3mf", "gcode", "g-code", "filament",
            "slicer",
        ],
        &[
            "print3d_printers",
            "print3d_status",
            "print3d_inspect",
            "print3d_profiles",
            "print3d_slice",
            "print_lab_models",
        ],
    ),
    (
        &["blender"],
        &[
            "blender_inspect_scene",
            "blender_run_script",
            "blender_render_preview",
        ],
    ),
];

fn name(t: &Value) -> &str {
    t["name"]
        .as_str()
        .or_else(|| t["function"]["name"].as_str())
        .unwrap_or("")
}

/// Whether `ask` (in lower case) has `word`, as a word of its own when it is
/// one.
fn has_word(ask: &str, word: &str) -> bool {
    if !word.chars().all(|c| c.is_alphanumeric() || c == ' ') {
        return ask.contains(word);
    }
    ask.match_indices(word).any(|(at, _)| {
        let before = ask[..at].chars().next_back();
        let rest = &ask[at + word.len()..];
        let rest = rest.strip_prefix('s').unwrap_or(rest);
        !before.is_some_and(char::is_alphanumeric)
            && !rest.chars().next().is_some_and(char::is_alphanumeric)
    })
}

/// Whether the ask itself calls for `tool`.
fn asked_for(tool: &str, ask: &str) -> bool {
    (tool.contains('_') && ask.contains(tool))
        || ON_ASK
            .iter()
            .any(|(words, tools)| tools.contains(&tool) && words.iter().any(|w| has_word(ask, w)))
        || (matches!(registry::toolset_for(tool), Some("image")) && {
            crate::brain::is_picture_ask(ask) || crate::brain::is_video_ask(ask)
        })
}

/// The step the tools are for.
pub(crate) struct Step<'a> {
    pub session: &'a str,
    pub class: &'a str,
    /// What the person asked, attached files included.
    pub ask: &'a str,
    /// Tools the turn already called.
    pub used: &'a [&'a str],
}

/// Cut `tools` to what `step` needs, in the order they came. A list without
/// the discovery tools, a job's own or a helper's fixed one stays whole: what
/// it left out could not be found again.
pub(crate) fn slim(tools: &mut Vec<Value>, step: &Step<'_>) {
    let has = |n: &str| tools.iter().any(|t| name(t) == n);
    let narrow = !step.session.is_empty()
        && has(TOOL_SEARCH)
        && has(LOAD_TOOL_SCHEMA)
        && !crate::run::has_job_tool_set(step.session)
        && crate::subagent::fork_tools(step.session).is_none();
    let mut held = Vec::new();
    if narrow {
        let ask = step.ask.to_lowercase();
        let mode = Mode::of(step.session, step.class);
        let pinned = registry::pinned_tools(step.session);
        let recent = registry::recent_tools(step.session);
        let needed = |t: &Value| {
            let n = name(t);
            mode.groups().iter().any(|g| g.contains(&n))
                || pinned.contains(&n)
                || step.used.contains(&n)
                // Loaded by name, or offered for this very ask.
                || recent.iter().any(|r| r == n)
                || registry::has_loaded_tool(step.session, n)
                || asked_for(n, &ask)
        };
        let (kept, rest): (Vec<Value>, Vec<Value>) =
            std::mem::take(tools).into_iter().partition(needed);
        *tools = kept;
        held = rest;
    }
    let names: Vec<&str> = held.iter().map(name).collect();
    for t in tools.iter_mut() {
        if name(t) == TOOL_SEARCH {
            crate::route::local_fit::names_only_index(t, &names);
        }
        shorten(t);
    }
    if narrow {
        registry::hold_back(step.session, held.into_iter().map(hold).collect());
    }
}

/// A tool a step goes without, as `tool_search` lists it and as it loads.
fn hold(schema: Value) -> registry::Held {
    let desc = function(&schema)["description"].as_str().unwrap_or("");
    let blurb: String = first_sentence(desc).chars().take(100).collect();
    let name = name(&schema).to_string();
    registry::Held {
        line: format!("{name} — {blurb} [parked]"),
        name,
        schema,
    }
}

/// The part of a tool that holds its name, description and parameters.
fn function(t: &Value) -> &Value {
    if t["function"].is_object() {
        &t["function"]
    } else {
        t
    }
}

/// One sentence for the tool and one for each parameter, and those that state
/// a limit. Names, types, enums and what is required stay.
fn shorten(t: &mut Value) {
    let index = name(t) == TOOL_SEARCH;
    let f = if t["function"].is_object() {
        &mut t["function"]
    } else {
        t
    };
    if !index && let Some(d) = f["description"].as_str() {
        f["description"] = short(d, &["must", "never", "only"]).into();
    }
    if let Some(p) = f.get_mut("parameters") {
        shorten_schema(p);
    }
}

fn shorten_schema(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            for (key, v) in fields.iter_mut() {
                match v {
                    Value::String(d) if key == "description" => *d = short(d, LIMITS),
                    // A parameter may itself be called `description`.
                    Value::Object(_) | Value::Array(_) => shorten_schema(v),
                    _ => {}
                }
            }
        }
        Value::Array(all) => all.iter_mut().for_each(shorten_schema),
        _ => {}
    }
}

/// Words of a sentence that limits what a parameter may be.
const LIMITS: &[&str] = &[
    "must", "never", "only", "at most", "at least", "max", "min", "required", "default", "exactly",
    "one of",
];

/// The first sentence of `desc`, and any later one with one of `keep`.
fn short(desc: &str, keep: &[&str]) -> String {
    let mut kept = Vec::new();
    for (i, s) in sentences(desc).enumerate() {
        let low = s.to_lowercase();
        if i == 0 || keep.iter().any(|w| has_word(&low, w)) {
            kept.push(s);
        }
    }
    kept.join(" ")
}

fn first_sentence(text: &str) -> &str {
    sentences(text).next().unwrap_or("")
}

/// The sentences of `text`: a stop, then a space and a capital. That leaves
/// `e.g. cron`, `main.rs` and `1.5` whole.
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text.trim();
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .char_indices()
            .find(|&(i, c)| {
                let after = &rest[i + c.len_utf8()..];
                c == '\n'
                    || (matches!(c, '.' | '!' | '?')
                        && after.strip_prefix([' ', '\n']).is_some_and(|a| {
                            a.trim_start().chars().next().is_none_or(char::is_uppercase)
                        }))
            })
            .map_or(rest.len(), |(i, c)| i + c.len_utf8());
        let (first, after) = rest.split_at(end);
        rest = after.trim_start();
        Some(first.trim_end())
    })
    .filter(|s| !s.is_empty())
}

#[cfg(test)]
#[path = "free_modes_tests.rs"]
mod tests;
