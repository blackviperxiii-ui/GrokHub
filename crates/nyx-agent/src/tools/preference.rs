//! `preference`: how the user wants a kind of task handled. The agent calls
//! it when it isn't sure how, or whether, to do something. A stored answer or
//! a kind it has a skill for runs at once; a new case ends the turn with one
//! plain question, and the user's reply is saved for next time. It never
//! touches the gate: risky steps still ask on their own.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use nyx_core::amr::{
    decide_task, save_task_pref, task_entries, task_question, AmrError, AmrStore, TaskAnswer,
    TaskKind, TaskNext, TaskSaveError, TaskUnsure,
};
use serde_json::{json, Value};

use super::ToolOutput;

pub const NAME: &str = "preference";

/// What the loop gives up when it ends the turn on a question.
pub const PAUSED: &str = "not run: the turn ended on a question to the user";

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Check how the user wants a kind of task handled, before you guess. op unsure: you don't know how they want it done (unsure: how) or whether they want it at all (unsure: whether). A known answer comes back at once; a new case ends your turn with one plain question to them, so do the rest of the work first. op answer: they just answered one of those questions; save it (answer: how with their words in how, or yes, or no) and carry on. Never use it for safety or permission: risky steps still ask on their own.",
        "parameters": {
            "type": "object",
            "properties": {
                "op": {"type": "string", "enum": ["unsure", "answer"]},
                "kind": {"type": "string", "description": "A short slug for the kind of task, like tidy-downloads. Use the same slug each time."},
                "doing": {"type": "string", "description": "What you were going to do, in a few words, like: tidy your Downloads folder"},
                "unsure": {"type": "string", "enum": ["how", "whether"]},
                "answer": {"type": "string", "enum": ["how", "yes", "no"]},
                "how": {"type": "string", "description": "Their words, for answer: how."}
            },
            "required": ["op", "kind", "doing"],
            "additionalProperties": false
        }
    })
}

/// Where the call runs.
pub struct Here<'a> {
    pub session: &'a str,
    /// Someone is in the chat to answer: an attended top-level turn.
    pub can_ask: bool,
    pub scratch: bool,
    pub now_ms: u64,
}

pub fn run(here: &Here<'_>, workspace: &std::path::Path, arguments: &str) -> ToolOutput {
    let home = crate::skills::discovery_home();
    let skills = crate::skills::discover(
        workspace,
        home.as_deref(),
        &crate::plugins::skill_dirs(workspace),
    );
    let known = |kind: &TaskKind| {
        skills
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(kind.as_str()))
    };
    run_with(here, &crate::memory::amr_store(), &known, arguments)
}

pub fn run_with(
    here: &Here<'_>,
    store: &AmrStore,
    done_before: &dyn Fn(&TaskKind) -> bool,
    arguments: &str,
) -> ToolOutput {
    let args: Value = serde_json::from_str(arguments).unwrap_or(Value::Null);
    let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("").trim();
    let Some(kind) = TaskKind::parse(text("kind")) else {
        return ToolOutput::err(
            "kind must be a short slug of letters, digits and dashes, like tidy-downloads.",
        );
    };
    let doing = text("doing");
    if doing.is_empty() {
        return ToolOutput::err("Say in doing what you were going to do.");
    }
    match text("op") {
        "unsure" => {
            let unsure = match text("unsure") {
                "how" => TaskUnsure::How,
                "whether" => TaskUnsure::Whether,
                _ => return ToolOutput::err("unsure must be how or whether."),
            };
            let entries = task_entries(store, &kind);
            match decide_task(unsure, entries.first(), done_before(&kind)) {
                TaskNext::Run { how: None } => ToolOutput::ok(format!("Known: go ahead and {doing}.")),
                TaskNext::Run { how: Some(how) } => {
                    ToolOutput::ok(format!("Known: they want it done this way: {how}"))
                }
                TaskNext::Skip => ToolOutput::ok(
                    "Known: they don't want this. Skip it and don't ask about it.",
                ),
                TaskNext::Ask(u) if here.can_ask && !here.session.is_empty() => {
                    pending()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(here.session.to_string(), task_question(u, doing));
                    ToolOutput::ok("Asked them. Stop here and wait for their answer.")
                }
                TaskNext::Ask(_) => ToolOutput::err(format!(
                    "Not asked: nobody can answer right now. Leave {doing} undone and name it in one line of your report."
                )),
            }
        }
        "answer" => {
            let answer = match text("answer") {
                "yes" => TaskAnswer::Yes,
                "no" => TaskAnswer::No,
                "how" if !text("how").is_empty() => TaskAnswer::How(text("how").to_string()),
                "how" => return ToolOutput::err("Put their words in how."),
                _ => return ToolOutput::err("answer must be how, yes or no."),
            };
            let off = format!(
                "Not saved: learning from chats is off here. Carry on with {doing} this once."
            );
            if here.scratch {
                return ToolOutput::ok(off);
            }
            if store.memory_writes() {
                let _ = store.init();
            }
            let source = format!("chat:{}", here.session);
            match save_task_pref(store, &kind, doing, answer, &source, here.now_ms) {
                Ok(_) => ToolOutput {
                    preference_saved: true,
                    ..ToolOutput::ok(format!("Saved. Carry on with {doing}."))
                },
                Err(TaskSaveError::Store(AmrError::WritesOff | AmrError::Scratch)) => {
                    ToolOutput::ok(off)
                }
                Err(TaskSaveError::Unsafe(_)) => ToolOutput::ok(format!(
                    "Not saved: that answer holds something never kept, like a password. Carry on with {doing} this once."
                )),
                Err(TaskSaveError::Store(e)) => ToolOutput::err(format!("Couldn't save it: {e}")),
            }
        }
        _ => ToolOutput::err("op must be unsure or answer."),
    }
}

fn pending() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The question this chat's turn should end on, once.
pub fn take_pause(session: &str) -> Option<String> {
    pending()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(session)
}

#[cfg(test)]
#[path = "preference_tests.rs"]
mod tests;
