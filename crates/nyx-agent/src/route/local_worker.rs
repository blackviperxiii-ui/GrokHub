//! Guardrails for the on-device small worker beside the orchestrator.
//!
//! A local worker only takes [`crate::work_order::Size::Small`] orders with at
//! most one write target (or read-only) and at most [`WORKER_MAX_ROUNDS`]
//! planned steps. Larger orders run on the loaded orchestrator. After one
//! failed acceptance check the order climbs straight to the lead; the same
//! failing tool call twice stops the worker run so the climb can take over.

use std::cell::{Cell, RefCell};

use crate::subagent_policy::Rung;
use crate::work_order::{Size, WorkOrder};

/// Planned tool rounds a local worker may take (order `steps`, or 1 when empty).
pub const WORKER_MAX_ROUNDS: usize = 8;
/// Write targets a local worker may touch (read-only orders are fine).
pub const WORKER_MAX_WRITES: usize = 1;
/// Send-backs on the worker after a failed check before climbing to the lead.
pub const RETRIES_LOCAL_WORKER: u32 = 1;

/// Why an order is too big for the local worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipWhy {
    Size,
    Writes,
    Rounds,
}

/// How many tool rounds the order plans for.
pub fn rounds_hint(order: &WorkOrder) -> usize {
    order.steps.len().max(1)
}

/// Whether the local worker may run this order.
pub fn admits(order: &WorkOrder) -> bool {
    skip_why(order).is_none()
}

/// The first reason the worker must refuse, if any.
pub fn skip_why(order: &WorkOrder) -> Option<SkipWhy> {
    if order.size != Size::Small {
        return Some(SkipWhy::Size);
    }
    if order.target.writes.len() > WORKER_MAX_WRITES {
        return Some(SkipWhy::Writes);
    }
    if rounds_hint(order) > WORKER_MAX_ROUNDS {
        return Some(SkipWhy::Rounds);
    }
    None
}

/// Local-pair ladder: after the worker, escalate to the loaded lead (skip the
/// online-only worker-high effort bump).
pub fn next_rung_local(rung: Rung) -> Option<Rung> {
    match rung {
        Rung::Worker | Rung::WorkerHigh => Some(Rung::Lead),
        Rung::Lead => None,
    }
}

/// Prefer higher quants when several worker files fit (Q8 > Q6 > Q5 > Q4).
pub fn quant_pref(file_name: &str) -> u8 {
    let upper = file_name.to_ascii_uppercase();
    if upper.contains("Q8") {
        4
    } else if upper.contains("Q6") {
        3
    } else if upper.contains("Q5") {
        2
    } else if upper.contains("Q4") {
        1
    } else {
        0
    }
}

use std::sync::atomic::{AtomicU8, Ordering};

/// Capability state recorded when applying local tool-grammar launch flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolGrammarCaps {
    /// True when `--jinja` was stripped because the engine build does not list it.
    pub jinja_stripped: bool,
    /// True when the engine advertises GBNF grammar support (`--grammar` / `--grammar-file`).
    pub accepts_gbnf: bool,
    /// True when runtime `tools::schema_check` validation must be forced.
    pub force_schema_check: bool,
}

const CAP_JINJA_STRIPPED: u8 = 1 << 0;
const CAP_ACCEPTS_GBNF: u8 = 1 << 1;
const CAP_FORCE_SCHEMA_CHECK: u8 = 1 << 2;

static TOOL_GRAMMAR_CAPS: AtomicU8 = AtomicU8::new(0);

impl ToolGrammarCaps {
    fn to_bits(self) -> u8 {
        (u8::from(self.jinja_stripped) * CAP_JINJA_STRIPPED)
            | (u8::from(self.accepts_gbnf) * CAP_ACCEPTS_GBNF)
            | (u8::from(self.force_schema_check) * CAP_FORCE_SCHEMA_CHECK)
    }

    fn from_bits(bits: u8) -> Self {
        Self {
            jinja_stripped: (bits & CAP_JINJA_STRIPPED) != 0,
            accepts_gbnf: (bits & CAP_ACCEPTS_GBNF) != 0,
            force_schema_check: (bits & CAP_FORCE_SCHEMA_CHECK) != 0,
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_CAPS_OVERRIDE: std::cell::Cell<Option<ToolGrammarCaps>> =
        const { std::cell::Cell::new(None) };
}

/// Read the active local engine tool-grammar capability flags.
pub fn tool_grammar_caps() -> ToolGrammarCaps {
    #[cfg(test)]
    if let Some(caps) = TEST_CAPS_OVERRIDE.with(std::cell::Cell::get) {
        return caps;
    }
    ToolGrammarCaps::from_bits(TOOL_GRAMMAR_CAPS.load(Ordering::Acquire))
}

/// Update the active local engine tool-grammar capability flags.
pub fn set_tool_grammar_caps(caps: ToolGrammarCaps) {
    #[cfg(test)]
    if TEST_CAPS_OVERRIDE.with(|c| {
        if c.get().is_some() {
            c.set(Some(caps));
            true
        } else {
            false
        }
    }) {
        return;
    }
    TOOL_GRAMMAR_CAPS.store(caps.to_bits(), Ordering::Release);
}

/// True when `--jinja` was stripped from the local engine launch arguments.
pub fn jinja_stripped() -> bool {
    tool_grammar_caps().jinja_stripped
}

/// True when the local engine accepts GBNF grammars (`--grammar` or `--grammar-file`).
pub fn accepts_gbnf() -> bool {
    tool_grammar_caps().accepts_gbnf
}

/// True when runtime `schema_check` must be forced on local turns (for example because `--jinja` was stripped).
pub fn force_schema_check() -> bool {
    tool_grammar_caps().force_schema_check
}

/// True when runtime `schema_check` is forced for this turn. Scoped strictly to
/// on-device turns so a stripped `--jinja` flag never leaks into cloud turns.
pub fn force_schema_check_for_turn(on_device: bool) -> bool {
    on_device && force_schema_check()
}

/// RAII guard pinning [`tool_grammar_caps`] on the current test thread until drop.
#[cfg(test)]
pub(crate) struct ToolGrammarCapsGuard(Option<ToolGrammarCaps>);

#[cfg(test)]
impl ToolGrammarCapsGuard {
    pub(crate) fn set(caps: ToolGrammarCaps) -> Self {
        Self(TEST_CAPS_OVERRIDE.with(|c| c.replace(Some(caps))))
    }
}

#[cfg(test)]
impl Drop for ToolGrammarCapsGuard {
    fn drop(&mut self) {
        TEST_CAPS_OVERRIDE.with(|c| c.set(self.0));
    }
}

/// Minimal llama.cpp GBNF grammar constraining replies to either a JSON tool call
/// (`{"name": "...", "arguments": {...}}`) or a plain reply (`{"reply": "..."}`).
pub const MINIMAL_TOOL_CALL_GBNF: &str = concat!(
    "root ::= tool-call | reply-obj\n",
    "tool-call ::= \"{\" ws \"\\\"name\\\"\" ws \":\" ws tool-name ws \",\" ws \"\\\"arguments\\\"\" ws \":\" ws object ws \"}\" ws\n",
    "reply-obj ::= \"{\" ws \"\\\"reply\\\"\" ws \":\" ws string ws \"}\" ws\n",
    "tool-name ::= string\n",
    "value ::= object | array | string | number | (\"true\" | \"false\" | \"null\") ws\n",
    "object ::= \"{\" ws ( string ws \":\" ws value (\",\" ws string ws \":\" ws value)* )? \"}\" ws\n",
    "array ::= \"[\" ws ( value (\",\" ws value)* )? \"]\" ws\n",
    "string ::= \"\\\"\" ( [^\"\\\\\\x7F\\x00-\\x1F] | \"\\\\\" ([\"\\\\/bfnrt] | \"u\" [0-9a-fA-F]{4}) )* \"\\\"\" ws\n",
    "number ::= (\"-\"? ([0-9] | [1-9] [0-9]*)) (\".\" [0-9]+)? ([eE] [-+]? [0-9]+)? ws\n",
    "ws ::= [ \\t\\n\\r]*\n",
);

fn gbnf_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 6);
    out.push('"');
    out.push_str("\\\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\\\\\""),
            '\\' => out.push_str("\\\\\\\\"),
            '\n' => out.push_str("\\\\n"),
            '\r' => out.push_str("\\\\r"),
            '\t' => out.push_str("\\\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push_str("\\\"");
    out.push('"');
    out
}

/// Build a minimal tool-call GBNF grammar for engines that accept `grammar`.
///
/// When `tool_names` is non-empty, `tool-name` is restricted to those exact tool
/// names; when `required` is true, only tool calls are permitted (no `reply` branch).
pub fn tool_call_gbnf(tool_names: &[&str], required: bool) -> String {
    let root = if required {
        "root ::= tool-call\n"
    } else {
        "root ::= tool-call | reply-obj\n"
    };
    let tool_name_rule = if tool_names.is_empty() {
        "tool-name ::= string\n".to_string()
    } else {
        let mut alts = Vec::with_capacity(tool_names.len());
        for name in tool_names {
            if !name.is_empty() {
                alts.push(gbnf_string_literal(name));
            }
        }
        if alts.is_empty() {
            "tool-name ::= string\n".to_string()
        } else {
            format!("tool-name ::= ({}) ws\n", alts.join(" | "))
        }
    };
    format!(
        "{root}\
tool-call ::= \"{{\" ws \"\\\"name\\\"\" ws \":\" ws tool-name ws \",\" ws \"\\\"arguments\\\"\" ws \":\" ws object ws \"}}\" ws\n\
reply-obj ::= \"{{\" ws \"\\\"reply\\\"\" ws \":\" ws string ws \"}}\" ws\n\
{tool_name_rule}\
value ::= object | array | string | number | (\"true\" | \"false\" | \"null\") ws\n\
object ::= \"{{\" ws ( string ws \":\" ws value (\",\" ws string ws \":\" ws value)* )? \"}}\" ws\n\
array ::= \"[\" ws ( value (\",\" ws value)* )? \"]\" ws\n\
string ::= \"\\\"\" ( [^\"\\\\\\x7F\\x00-\\x1F] | \"\\\\\" ([\"\\\\/bfnrt] | \"u\" [0-9a-fA-F]{{4}}) )* \"\\\"\" ws\n\
number ::= (\"-\"? ([0-9] | [1-9] [0-9]*)) (\".\" [0-9]+)? ([eE] [-+]? [0-9]+)? ws\n\
ws ::= [ \\t\\n\\r]*\n"
    )
}

/// Attach a minimal tool-call GBNF `grammar` to `body` when the engine accepts it,
/// removing mutually exclusive `response_format` / `json_schema` fields.
pub fn apply_tool_call_gbnf(
    body: &mut serde_json::Value,
    tool_names: &[&str],
    required: bool,
    engine_accepts_gbnf: bool,
) -> bool {
    if !engine_accepts_gbnf {
        return false;
    }
    if let Some(obj) = body.as_object_mut() {
        obj.remove("response_format");
        obj.remove("json_schema");
    }
    body["grammar"] = serde_json::json!(tool_call_gbnf(tool_names, required));
    true
}

/// Drop `--jinja` from launch args when the engine's help is known and does
/// not list it. Never silently drops tool grammar: sets the capability flag,
/// forces runtime `schema_check`, and records whether the engine accepts GBNF.
/// An empty option set (probe failed) keeps `--jinja`.
pub fn apply_tool_grammar(
    args: &mut Vec<String>,
    options: &std::collections::BTreeSet<String>,
) -> ToolGrammarCaps {
    let accepts_gbnf = options.contains("--grammar") || options.contains("--grammar-file");
    let had_jinja = args.iter().any(|a| a == "--jinja");
    let caps = if !options.is_empty() && !options.contains("--jinja") {
        args.retain(|a| a != "--jinja");
        if had_jinja {
            eprintln!(
                "nyx-agent: local engine --help omits --jinja; stripping --jinja, forcing schema_check{}",
                if accepts_gbnf {
                    " and enabling minimal tool-call GBNF fallback"
                } else {
                    ""
                }
            );
        }
        ToolGrammarCaps {
            jinja_stripped: true,
            accepts_gbnf,
            force_schema_check: true,
        }
    } else {
        ToolGrammarCaps {
            jinja_stripped: false,
            accepts_gbnf,
            force_schema_check: false,
        }
    };
    set_tool_grammar_caps(caps);
    caps
}

thread_local! {
    /// Counts the same failing tool call (name + args) on a worker run.
    static FAIL: RefCell<Option<(String, u32)>> = const { RefCell::new(None) };
    /// This helper thread is running on the local worker role.
    static ON_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Mark whether this helper thread is answering on the local worker.
pub fn set_on_worker(on: bool) {
    ON_WORKER.with(|c| c.set(on));
    if !on {
        clear_fails();
    }
}

/// This helper is on the local worker (for repeat-after-error).
pub fn on_worker() -> bool {
    ON_WORKER.with(Cell::get)
}

/// Forget the worker's failing-call streak (new run or leave worker).
pub fn clear_fails() {
    FAIL.with(|f| *f.borrow_mut() = None);
}

/// Note a failed tool call. Returns true when the same call has failed twice
/// and the worker must stop.
pub fn note_tool_fail(name: &str, arguments: &str) -> bool {
    if !on_worker() {
        return false;
    }
    let key = format!("{name}\n{arguments}");
    FAIL.with(|f| {
        let mut slot = f.borrow_mut();
        match slot.as_mut() {
            Some((prev, n)) if *prev == key => {
                *n = n.saturating_add(1);
                *n >= 2
            }
            _ => {
                *slot = Some((key, 1));
                false
            }
        }
    })
}

#[cfg(test)]
#[path = "local_worker_tests.rs"]
mod tests;
