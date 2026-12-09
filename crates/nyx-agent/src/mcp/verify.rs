//! The check after the agent adds a connector: which tools it lists and one
//! read-only probe call, so the add can report what works instead of what was
//! written. The probe only ever calls a tool the server marks read-only (or
//! whose name starts with a read verb) and that needs no arguments, so it
//! sends nothing the user wrote and changes nothing on the server.

use serde_json::json;

/// How many argument-free read-only tools the probe tries before it gives up.
const PROBE_TRIES: usize = 3;
/// The tool names a report lists before it says "and N more".
const NAMES_SHOWN: usize = 5;
const ERR_SHOWN: usize = 200;

/// What the check saw on one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Verdict {
    /// Every tool the server lists, by its own name.
    pub tools: Vec<String>,
    pub probe: Probe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Probe {
    /// This read-only tool answered.
    Answered(String),
    /// No read-only tool takes zero arguments, so nothing was called.
    NothingSafeToCall,
    /// The server lists no tools.
    NoTools,
    /// Every try failed; this is the last error (redacted and shortened).
    Failed { tool: String, error: String },
}

impl Verdict {
    /// The tools as one phrase: `3 tools (get_me, list_items, search)`.
    pub(crate) fn tools_phrase(&self) -> String {
        let n = self.tools.len();
        let shown: Vec<&str> = self
            .tools
            .iter()
            .take(NAMES_SHOWN)
            .map(String::as_str)
            .collect();
        let more = n.saturating_sub(NAMES_SHOWN);
        let tail = if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        };
        format!(
            "{n} tool{} ({}{tail})",
            if n == 1 { "" } else { "s" },
            shown.join(", ")
        )
    }
}

/// List `server`'s tools and make one read-only probe call.
pub(crate) fn check(server: &str) -> Verdict {
    let infos: Vec<super::ToolInfo> = super::tool_list()
        .into_iter()
        .filter(|t| t.server == server)
        .collect();
    let tools: Vec<String> = infos.iter().map(|t| t.name.clone()).collect();
    if tools.is_empty() {
        return Verdict {
            tools,
            probe: Probe::NoTools,
        };
    }
    let readonly = super::matching_tool_names(server, true);
    let lent = super::lent_tools();
    let candidates: Vec<&str> = infos
        .iter()
        .filter(|t| readonly.contains(&t.qualified))
        .filter(|t| {
            lent.iter().any(|l| {
                l.qualified == t.qualified
                    && l.input_schema
                        .get("required")
                        .and_then(|r| r.as_array())
                        .is_none_or(|r| r.is_empty())
            })
        })
        .map(|t| t.qualified.as_str())
        .take(PROBE_TRIES)
        .collect();
    if candidates.is_empty() {
        return Verdict {
            tools,
            probe: Probe::NothingSafeToCall,
        };
    }
    let mut last = Probe::NothingSafeToCall;
    for qualified in candidates {
        let tool = infos
            .iter()
            .find(|t| t.qualified == qualified)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        match super::call_lent(qualified, &json!({})) {
            Some(out) if !out.failed => {
                return Verdict {
                    tools,
                    probe: Probe::Answered(tool),
                }
            }
            Some(out) => last = failed(tool, &out.text),
            None => last = failed(tool, "the tool is no longer listed"),
        }
    }
    Verdict { tools, probe: last }
}

fn failed(tool: String, text: &str) -> Probe {
    let clean = nyx_core::redact_secrets(text).replace(['\r', '\n'], " ");
    let error: String = clean.trim().chars().take(ERR_SHOWN).collect();
    Probe::Failed { tool, error }
}
