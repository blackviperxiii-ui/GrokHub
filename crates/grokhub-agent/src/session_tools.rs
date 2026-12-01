// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Todos, questions, plan mode, and the findings card.
//! `todo_write` replaces the list unless `merge` is true. Open rows survive compaction
//! because the function call is stored on the session. Plan mode stays read-only until
//! the person approves `exit_plan_mode`. An unattended run cannot wait or leave plan mode.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use grokhub_core::wire::ElicitChoice;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::gate::Gate;
use crate::mcp::{self, ElicitView};
use crate::tools::ToolOutput;
use crate::{CancelToken, LoopEvent, Usage};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

pub struct SessionCall<'a> {
    pub name: &'a str,
    pub arguments: &'a str,
    pub gate: &'a mut Gate,
    pub session: &'a str,
    pub attended: bool,
    pub cancel: &'a CancelToken,
    pub halted: &'a dyn Fn() -> bool,
    pub base_readonly: bool,
    pub plan_at_start: bool,
    pub on_event: &'a mut dyn FnMut(LoopEvent),
}

pub fn schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "name": "todo_write",
            "description": "Replace the session todo list. Set merge to true to update rows by id. Status is pending, in_progress, completed, or cancelled.",
            "parameters": {
                "type": "object",
                "properties": {
                    "merge": {"type": "boolean"},
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {"type": "string"},
                                "content": {"type": "string"},
                                "status": {"type": "string"},
                                "how": {"type": "string"},
                                "source": {"type": "string"}
                            },
                            "required": ["id"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["todos"],
                "additionalProperties": false
            }
        }),
        json!({
            "type": "function",
            "name": "ask_user_question",
            "description": "Ask the person a question and wait for the chosen option. Unattended runs return an error without waiting.",
            "parameters": {
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {"type": "string"},
                                "header": {"type": "string"},
                                "multi_select": {"type": "boolean"},
                                "options": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {"type": "string"},
                                            "description": {"type": "string"},
                                            "recommended": {"type": "boolean"}
                                        },
                                        "required": ["label"],
                                        "additionalProperties": false
                                    }
                                }
                            },
                            "required": ["question"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["questions"],
                "additionalProperties": false
            }
        }),
        json!({
            "type": "function",
            "name": "report_findings",
            "description": "At the end of a scan, diagnosis or review, post the findings card: each finding names the specific item and its root cause, with severity high, medium, low or info. Fixes are one-tap follow-ups the person can start (label up to 40 characters with no colon, goal is what the follow-up run does), e.g. \"Fix port 53 conflict\", \"Reinstall 6 packages\", \"Explain all\".",
            "parameters": {
                "type": "object",
                "properties": {
                    "findings": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "severity": {"type": "string", "enum": ["high", "medium", "low", "info"]},
                                "text": {"type": "string"}
                            },
                            "required": ["severity", "text"],
                            "additionalProperties": false
                        }
                    },
                    "fixes": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": {"type": "string"},
                                "goal": {"type": "string"}
                            },
                            "required": ["label", "goal"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["findings"],
                "additionalProperties": false
            }
        }),
        json!({
            "type": "function",
            "name": "enter_plan_mode",
            "description": "Make this session read-only so the next edits wait for an approved plan.",
            "parameters": {"type": "object", "properties": {}, "additionalProperties": false}
        }),
        json!({
            "type": "function",
            "name": "exit_plan_mode",
            "description": "Show the plan and leave plan mode only after the person approves it. Unattended runs are refused.",
            "parameters": {
                "type": "object",
                "properties": {
                    "plan": {"type": "string"}
                },
                "required": ["plan"],
                "additionalProperties": false
            }
        }),
    ]
}

pub fn try_run(call: SessionCall<'_>) -> Option<(ToolOutput, Usage)> {
    let output = match call.name {
        "todo_write" => todo_write(call.session, call.arguments, call.on_event),
        "ask_user_question" => ask(call),
        "report_findings" => report_findings(call.arguments, call.on_event),
        "enter_plan_mode" => enter_plan(call.session, call.gate),
        "exit_plan_mode" => exit_plan(call),
        _ => return None,
    };
    Some((output, Usage::default()))
}

fn plans() -> &'static Mutex<HashMap<String, bool>> {
    static MAP: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn set_plan_session(session: &str, on: bool) {
    if session.is_empty() {
        return;
    }
    let mut map = plans().lock().unwrap_or_else(|err| err.into_inner());
    if on {
        map.insert(session.to_string(), true);
    } else {
        map.remove(session);
    }
}

pub fn plan_on(session: &str) -> bool {
    plans()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(session)
        .copied()
        .unwrap_or(false)
}

fn todo_cache() -> &'static Mutex<HashMap<String, Vec<TodoItem>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Vec<TodoItem>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn todos_for(session: &str) -> Vec<TodoItem> {
    if session.is_empty() {
        return Vec::new();
    }
    let mut cache = todo_cache().lock().unwrap_or_else(|err| err.into_inner());
    if let Some(rows) = cache.get(session) {
        return rows.clone();
    }
    let loaded = load_todos(session);
    cache.insert(session.to_string(), loaded.clone());
    loaded
}

#[cfg(test)]
pub(crate) fn invalidate_todos(session: &str) {
    todo_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(session);
}

fn todos_sidecar_path(session: &str) -> Option<std::path::PathBuf> {
    let file = crate::session::session_file(session).ok()?;
    Some(file.with_extension("todos.json"))
}

fn persist_todos(session: &str, items: &[TodoItem]) {
    let Some(path) = todos_sidecar_path(session) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(items) {
        let _ = std::fs::write(path, json);
    }
}

fn read_sidecar_todos(session: &str) -> Option<Vec<TodoItem>> {
    let path = todos_sidecar_path(session)?;
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Vec<TodoItem>>(&raw).ok()
}

fn load_todos(session: &str) -> Vec<TodoItem> {
    if let Some(sidecar) = read_sidecar_todos(session) {
        return sidecar;
    }
    let Ok(info) = crate::session::load_session(session) else {
        return Vec::new();
    };
    replay_todos(&info.input())
}

fn replay_todos(items: &[crate::InputItem]) -> Vec<TodoItem> {
    let mut todos = Vec::new();
    for item in items {
        let crate::InputItem::FunctionCall {
            name, arguments, ..
        } = item
        else {
            continue;
        };
        if name != "todo_write" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(arguments) else {
            continue;
        };
        let _ = apply_todos(&mut todos, &value);
    }
    todos
}

fn todo_write(session: &str, arguments: &str, on_event: &mut dyn FnMut(LoopEvent)) -> ToolOutput {
    let value = match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.as_object().is_some() => value,
        _ => return ToolOutput::err("todo_write arguments must be a JSON object"),
    };
    let mut current = todos_for(session);
    if let Err(err) = apply_todos(&mut current, &value) {
        return ToolOutput::err(err);
    }
    todo_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(session.to_string(), current.clone());
    persist_todos(session, &current);
    crate::tasks::mark_changed(session);
    on_event(LoopEvent::Todos(current.clone()));
    ToolOutput::ok(render_todos(&current))
}

/// Flip the status of todo row `index` for `session` and persist it.
pub fn set_todo_status(session: &str, index: usize, status: &str) -> Result<Vec<TodoItem>, String> {
    if !matches!(
        status,
        "pending" | "in_progress" | "completed" | "cancelled"
    ) {
        return Err(format!("unknown todo status `{status}`"));
    }
    if session.trim().is_empty() {
        return Err("conversation id is required".into());
    }
    let mut rows = todos_for(session);
    let Some(row) = rows.get_mut(index) else {
        return Err("that to-do item is gone".into());
    };
    if row.status != status {
        row.status = status.to_string();
        todo_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(session.to_string(), rows.clone());
        persist_todos(session, &rows);
        crate::tasks::mark_changed(session);
    }
    Ok(rows)
}

/// Mark every open (`pending` / `in_progress`) todo row for `session` as `cancelled`.
pub fn cancel_open_todos(session: &str) -> Vec<TodoItem> {
    if session.trim().is_empty() {
        return Vec::new();
    }
    let mut rows = todos_for(session);
    let mut changed = false;
    for row in &mut rows {
        if matches!(row.status.as_str(), "pending" | "in_progress") {
            row.status = "cancelled".to_string();
            changed = true;
        }
    }
    if changed {
        todo_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(session.to_string(), rows.clone());
        persist_todos(session, &rows);
        crate::tasks::mark_changed(session);
    }
    rows
}

/// Seed todo items from a matched workflow template, storing step titles and
/// recording the workflow id in `source` and `done_when` in `how`.
pub fn seed_from_workflow(template: &grokhub_core::workflow::Template) -> Vec<TodoItem> {
    template
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| TodoItem {
            id: (i + 1).to_string(),
            content: step.name.clone(),
            status: "pending".to_string(),
            how: (!step.done_when.trim().is_empty()).then(|| step.done_when.clone()),
            source: Some(template.id.clone()),
        })
        .collect()
}

/// Find a workflow template whose id or name matches `ask` (case-insensitive).
pub fn match_workflow(config_dir: &Path, ask: &str) -> Option<grokhub_core::workflow::Template> {
    let lower = ask.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let (loaded, _) = crate::workflow_store::load(config_dir);
    let templates: Vec<grokhub_core::workflow::Template> = if loaded.is_empty() {
        grokhub_core::workflow::builtins()
    } else {
        loaded.into_iter().map(|entry| entry.template).collect()
    };
    templates.into_iter().find(|t| {
        let id_low = t.id.to_ascii_lowercase();
        let name_low = t.name.to_ascii_lowercase();
        (!id_low.is_empty() && lower.contains(&id_low))
            || (!name_low.is_empty() && lower.contains(&name_low))
    })
}

/// Seed `session`'s todo list from `template` and emit a live `LoopEvent::Todos`.
pub fn seed_session_from_workflow(
    session: &str,
    template: &grokhub_core::workflow::Template,
    on_event: Option<&mut dyn FnMut(LoopEvent)>,
) -> Vec<TodoItem> {
    let items = seed_from_workflow(template);
    if !session.is_empty() {
        todo_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(session.to_string(), items.clone());
        persist_todos(session, &items);
        crate::tasks::mark_changed(session);
    }
    if let Some(cb) = on_event {
        cb(LoopEvent::Todos(items.clone()));
    }
    items
}

/// Seed todo items from a workboard card's steps, promoting the first pending step to
/// `in_progress` if no step is already marked `Doing`.
pub fn seed_from_card(card: &grokhub_core::BoardCard) -> Vec<TodoItem> {
    use grokhub_core::StepStatus;
    let mut items: Vec<TodoItem> = card
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let status = match step.status {
                StepStatus::Planned => "pending",
                StepStatus::Doing => "in_progress",
                StepStatus::Done => "completed",
                StepStatus::Skipped | StepStatus::Failed => "cancelled",
            };
            let how = if !step.done_when.trim().is_empty() {
                Some(step.done_when.trim().to_string())
            } else if !step.how.trim().is_empty() {
                Some(step.how.trim().to_string())
            } else {
                None
            };
            TodoItem {
                id: format!("card-{}", i + 1),
                content: step.text.clone(),
                status: status.to_string(),
                how,
                source: Some(format!("card:{}", card.id)),
            }
        })
        .collect();
    if !items.iter().any(|t| t.status == "in_progress") {
        if let Some(first) = items.iter_mut().find(|t| t.status == "pending") {
            first.status = "in_progress".to_string();
        }
    }
    items
}

/// Seed `session`'s todo list from `card.steps` when the session currently has no todos.
/// Existing session todos are preserved untouched.
pub fn seed_session_from_card(session: &str, card: &grokhub_core::BoardCard) -> Vec<TodoItem> {
    if session.is_empty() || card.steps.is_empty() {
        return Vec::new();
    }
    let existing = todos_for(session);
    if !existing.is_empty() {
        return existing;
    }
    let items = seed_from_card(card);
    todo_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(session.to_string(), items.clone());
    persist_todos(session, &items);
    crate::tasks::mark_changed(session);
    items
}

fn apply_todos(todos: &mut Vec<TodoItem>, value: &Value) -> Result<(), String> {
    let Some(rows) = value.get("todos").and_then(|todos| todos.as_array()) else {
        return Err("todos must be an array".into());
    };
    let merge = value
        .get("merge")
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false);
    let mut next = Vec::new();
    let mut seen = Vec::new();
    for row in rows {
        let id = row
            .get("id")
            .and_then(|id| id.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            return Err("todo id is required".into());
        }
        if seen.iter().any(|existing: &String| existing == &id) {
            return Err(format!("duplicate todo id `{id}`"));
        }
        seen.push(id.clone());
        let raw_content = row
            .get("content")
            .and_then(|content| content.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let had_content = !raw_content.is_empty();
        let content = if had_content { raw_content } else { id.clone() };
        let status = row
            .get("status")
            .and_then(|status| status.as_str())
            .unwrap_or("pending")
            .trim()
            .to_string();
        let status = if status.is_empty() {
            "pending".to_string()
        } else {
            status
        };
        if !matches!(
            status.as_str(),
            "pending" | "in_progress" | "completed" | "cancelled"
        ) {
            return Err(format!("unknown todo status `{status}`"));
        }
        let how = row
            .get("how")
            .and_then(|how| how.as_str())
            .map(str::trim)
            .filter(|how| !how.is_empty())
            .map(str::to_string);
        let source = row
            .get("source")
            .and_then(|source| source.as_str())
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .map(str::to_string);
        next.push((
            TodoItem {
                id,
                content,
                status,
                how,
                source,
            },
            had_content,
        ));
    }
    if !merge {
        todos.clear();
    }
    for (row, had_content) in next {
        if let Some(existing) = todos.iter_mut().find(|todo| todo.id == row.id) {
            if merge && !had_content {
                existing.status = row.status;
                if row.how.is_some() {
                    existing.how = row.how;
                }
                if row.source.is_some() {
                    existing.source = row.source;
                }
            } else {
                let prev_how = existing.how.clone();
                let prev_source = existing.source.clone();
                *existing = row;
                if merge {
                    if existing.how.is_none() {
                        existing.how = prev_how;
                    }
                    if existing.source.is_none() {
                        existing.source = prev_source;
                    }
                }
            }
        } else {
            todos.push(row);
        }
    }
    Ok(())
}

pub(crate) fn report_findings(arguments: &str, on_event: &mut dyn FnMut(LoopEvent)) -> ToolOutput {
    let card = serde_json::from_str::<Value>(arguments)
        .map_err(|_| "report_findings arguments must be a JSON object".to_string())
        .and_then(|value| grokhub_core::findings::Findings::from_json_dropping(&value));
    match card {
        Ok((card, dropped)) => {
            on_event(LoopEvent::Findings(card.to_body()));
            let mut out = format!(
                "Findings card posted: {} findings, {} one-tap fixes. It shows after your reply.",
                card.items.len(),
                card.fixes.len()
            );
            if !dropped.is_empty() {
                out.push_str(&format!(
                    " Left out {} that change nothing or that no follow-up run can carry out. Don't post the card again.",
                    dropped
                        .iter()
                        .map(|l| format!("\"{l}\""))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            ToolOutput::ok(out)
        }
        Err(err) => ToolOutput::err(err),
    }
}

fn render_todos(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "todos: (empty)".into();
    }
    let mut lines = Vec::new();
    for todo in todos {
        match &todo.how {
            Some(how) => lines.push(format!(
                "[{}] {}: {} — {}",
                todo.status, todo.id, todo.content, how
            )),
            None => lines.push(format!("[{}] {}: {}", todo.status, todo.id, todo.content)),
        }
    }
    lines.join("\n")
}

fn ask(call: SessionCall<'_>) -> ToolOutput {
    if !call.attended {
        return ToolOutput::err(
            "ask_user_question was not asked: unattended runs cannot wait for a person",
        );
    }
    let value = match serde_json::from_str::<Value>(call.arguments) {
        Ok(value) if value.as_object().is_some() => value,
        _ => return ToolOutput::err("ask_user_question arguments must be a JSON object"),
    };
    let message = match question_message(&value) {
        Ok(message) => message,
        Err(err) => return ToolOutput::err(err),
    };
    let options = question_choices(&value);
    let id = next_id("ask");
    let view = ElicitView {
        id: id.clone(),
        server_name: "Question".into(),
        message,
        mode: "form".into(),
        url: String::new(),
        elicitation_id: id.clone(),
        field_name: Some("answer".into()),
        field_title: "Your answer".into(),
        secret: false,
        options,
    };
    (call.on_event)(LoopEvent::Elicit(view));
    match mcp::wait_elicit(call.session, &id, call.cancel, call.halted) {
        mcp::ElicitAnswer::Accept(content) => {
            let answer = content
                .get("answer")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if answer.is_empty() {
                ToolOutput::err("ask_user_question needs an answer")
            } else {
                ToolOutput::ok(format!("answer: {answer}"))
            }
        }
        mcp::ElicitAnswer::Decline => ToolOutput::err("User declined the question"),
        mcp::ElicitAnswer::Cancel => ToolOutput::err("User cancelled the question"),
    }
}

/// Tappable answers for a card that asks one single-choice question.
/// The recommended option comes first; only the first one marked counts.
fn question_choices(value: &Value) -> Vec<ElicitChoice> {
    let rows = match value.get("questions").and_then(|item| item.as_array()) {
        Some(rows) if rows.len() == 1 => rows,
        _ => return Vec::new(),
    };
    let row = &rows[0];
    if row.get("multi_select").and_then(|item| item.as_bool()) == Some(true) {
        return Vec::new();
    }
    let mut picked = false;
    let mut choices: Vec<ElicitChoice> = row
        .get("options")
        .and_then(|item| item.as_array())
        .into_iter()
        .flatten()
        .filter_map(|option| {
            let text = |key: &str| {
                option
                    .get(key)
                    .and_then(|item| item.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let label = text("label");
            if label.is_empty() {
                return None;
            }
            let marked = option.get("recommended").and_then(|item| item.as_bool()) == Some(true);
            let recommended = marked && !picked;
            picked |= recommended;
            Some(ElicitChoice {
                label,
                description: text("description"),
                recommended,
            })
        })
        .collect();
    choices.sort_by_key(|choice| !choice.recommended);
    choices
}

fn question_message(value: &Value) -> Result<String, String> {
    let Some(rows) = value.get("questions").and_then(|item| item.as_array()) else {
        return Err("questions are required".into());
    };
    if rows.is_empty() {
        return Err("questions are required".into());
    }
    let mut blocks = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let question = row
            .get("question")
            .and_then(|item| item.as_str())
            .unwrap_or("")
            .trim();
        if question.is_empty() {
            return Err("question is required".into());
        }
        let header = row
            .get("header")
            .and_then(|item| item.as_str())
            .unwrap_or("")
            .trim();
        let mut block = if header.is_empty() {
            format!("{}. {question}", index + 1)
        } else {
            format!("{}. {header}: {question}", index + 1)
        };
        if let Some(options) = row.get("options").and_then(|item| item.as_array()) {
            for option in options {
                let label = option
                    .get("label")
                    .and_then(|item| item.as_str())
                    .unwrap_or("")
                    .trim();
                if label.is_empty() {
                    continue;
                }
                let description = option
                    .get("description")
                    .and_then(|item| item.as_str())
                    .unwrap_or("")
                    .trim();
                let recommended = option
                    .get("recommended")
                    .and_then(|item| item.as_bool())
                    .unwrap_or(false);
                let label = if recommended {
                    format!("{label} (Recommended)")
                } else {
                    label.to_string()
                };
                if description.is_empty() {
                    block.push_str(&format!("\n- {label}"));
                } else {
                    block.push_str(&format!("\n- {label}: {description}"));
                }
            }
        }
        blocks.push(block);
    }
    blocks.push("Reply with the option label.".into());
    Ok(blocks.join("\n\n"))
}

fn enter_plan(session: &str, gate: &mut Gate) -> ToolOutput {
    set_plan_session(session, true);
    gate.readonly_session = true;
    ToolOutput::ok("Entered plan mode. The session is read-only until the plan is approved.")
}

fn exit_plan(call: SessionCall<'_>) -> ToolOutput {
    if !plan_on(call.session) {
        return ToolOutput::err("not in plan mode");
    }
    if !call.attended {
        return ToolOutput::err(
            "exit_plan_mode was refused: unattended runs cannot leave plan mode",
        );
    }
    let value = match serde_json::from_str::<Value>(call.arguments) {
        Ok(value) if value.as_object().is_some() => value,
        _ => return ToolOutput::err("exit_plan_mode arguments must be a JSON object"),
    };
    let plan = value
        .get("plan")
        .and_then(|item| item.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let shown = if plan.is_empty() {
        "(empty plan)".to_string()
    } else {
        plan.clone()
    };
    (call.on_event)(LoopEvent::Plan(shown.clone()));
    let id = next_id("plan");
    let view = ElicitView {
        id: id.clone(),
        server_name: "Plan".into(),
        message: shown.clone(),
        mode: "form".into(),
        url: String::new(),
        elicitation_id: id.clone(),
        field_name: None,
        field_title: String::new(),
        secret: false,
        options: Vec::new(),
    };
    (call.on_event)(LoopEvent::Elicit(view));
    match mcp::wait_elicit(call.session, &id, call.cancel, call.halted) {
        mcp::ElicitAnswer::Accept(content) => {
            // A typed or chip reply rides along. Anything that is not a go
            // ("tell me more", "change step 2") keeps plan mode on and goes
            // back to the agent in this same turn.
            let reply = content
                .get("reply")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !reply.is_empty() && !crate::route::intent::approves_plan(&reply) {
                return ToolOutput::err(format!(
                    "The user has not approved the plan yet. They replied: {reply}\n\
                     Answer them or revise the plan, then call exit_plan_mode again."
                ));
            }
            set_plan_session(call.session, false);
            if call.plan_at_start || !call.base_readonly {
                call.gate.readonly_session = false;
            } else {
                call.gate.readonly_session = call.base_readonly;
            }
            let added = if reply.is_empty() || reply == grokhub_core::reply_chips::PLAN_GO_TEXT {
                ""
            } else {
                reply.as_str()
            };
            let approved = if added.is_empty() {
                "Plan approved. Plan mode is off.".to_string()
            } else {
                format!("Plan approved. Plan mode is off. The user added: {added}")
            };
            if !crate::lead::lead_on(call.session) {
                return ToolOutput::ok(approved);
            }
            // A lead's approval: the turn now works, from the text the person
            // approved, which they may have edited on the card.
            crate::lead::plan_approved(call.session);
            let work = crate::lead::LEAD_WORK;
            let edited = content
                .get("plan")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            // Kept for the review, before the result that starts the work.
            if edited.is_empty() || edited == shown {
                crate::review::save_plan(call.session, &shown, added);
                return ToolOutput::ok(format!("{approved}\n\n{work}"));
            }
            crate::review::save_plan(call.session, &edited, added);
            (call.on_event)(LoopEvent::Plan(edited.clone()));
            ToolOutput::ok(format!(
                "{approved} The user edited the plan. Follow this text, not your \
                 draft:\n{edited}\n\n{work}"
            ))
        }
        mcp::ElicitAnswer::Decline => ToolOutput::err("User declined the plan"),
        mcp::ElicitAnswer::Cancel => ToolOutput::err("User cancelled the plan"),
    }
}

fn next_id(prefix: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{ClosedPermits, Gate, PermMode, PermitWait};
    use crate::run::{HaltCheck, LoopIn, SteerQueue};
    use crate::tools::READ_ONLY_PHASE;
    use crate::{ClientError, FunctionCall, InputItem, ModelClient, ResponsesRequest, TurnOutput};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::sync::Arc;

    struct Never;

    impl HaltCheck for Never {
        fn halted(&self) -> bool {
            false
        }
    }

    struct Script {
        turns: Mutex<Vec<TurnOutput>>,
    }

    impl ModelClient for Script {
        fn stream(
            &self,
            _req: &ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut turns = self.turns.lock().unwrap_or_else(|err| err.into_inner());
            if turns.is_empty() {
                return Ok(TurnOutput {
                    text: "done".into(),
                    reasoning: String::new(),
                    calls: Vec::new(),
                    usage: Usage::default(),
                    ..Default::default()
                });
            }
            Ok(turns.remove(0))
        }
    }

    fn unique() -> u64 {
        static N: AtomicU64 = AtomicU64::new(1);
        N.fetch_add(1, AtomicOrdering::Relaxed)
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gh-sess-{tag}-{}-{}", std::process::id(), unique()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sid(tag: &str) -> String {
        format!("sess{tag}{}{}", std::process::id(), unique())
    }

    fn call(id: &str, name: &str, args: &str) -> TurnOutput {
        TurnOutput {
            text: String::new(),
            reasoning: String::new(),
            calls: vec![FunctionCall {
                call_id: id.into(),
                name: name.into(),
                arguments: args.into(),
            }],
            usage: Usage::default(),
            ..Default::default()
        }
    }

    fn chat(readonly: bool, attended: bool) -> Gate {
        Gate {
            mode: PermMode::Always,
            readonly_session: readonly,
            attended,
            desktop: false,
        }
    }

    fn run(
        dir: &Path,
        session: &str,
        gate: Gate,
        turns: Vec<TurnOutput>,
        on_event: &mut dyn FnMut(LoopEvent),
    ) -> (crate::run::LoopOut, Vec<InputItem>) {
        let client = Arc::new(Script {
            turns: Mutex::new(turns),
        });
        let permits: Arc<dyn PermitWait + Send + Sync> = Arc::new(ClosedPermits);
        let shared_permits = Arc::clone(&permits);
        let halt = Never;
        let steer = SteerQueue::new();
        let cancel = CancelToken::new();
        let input = LoopIn {
            client: client.as_ref(),
            workspace: dir,
            model: "grok-4.7",
            effort: None,
            system: "",
            conversation_id: session,
            max_turns: 8,
            usage_base: Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &halt,
            gate,
            desktop: None,
            permits: permits.as_ref(),
            perms: None,
            context_length: 0,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: Some(Arc::clone(&client) as Arc<dyn ModelClient + Send + Sync>),
            shared_permits: Some(shared_permits),
            shared_desktop: None,
        };
        let mut history = Vec::new();
        let out = crate::run_loop(&input, &mut history, "go", None, on_event);
        (out, history)
    }

    fn outputs(items: &[InputItem]) -> String {
        items
            .iter()
            .filter_map(|item| match item {
                InputItem::FunctionCallOutput { output, .. } => Some(output.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn answer(
        tx: &std::sync::mpsc::Sender<crate::mcp::ElicitNote>,
        action: &str,
        content: Option<Value>,
    ) -> impl FnMut(LoopEvent) + use<> {
        let tx = tx.clone();
        let action = action.to_string();
        move |ev: LoopEvent| {
            if let LoopEvent::Elicit(view) = ev {
                let _ = tx.send(crate::mcp::ElicitNote {
                    id: view.id,
                    action: action.clone(),
                    content: content.clone(),
                });
            }
        }
    }

    #[test]
    fn todo_write_marks_the_session() {
        let cfg = scratch("todomarkcfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let _watch = crate::tasks::WatchScope::set(true);
        let out = todo_write(
            "w2",
            r#"{"todos":[{"id":"1","content":"a","status":"pending"}]}"#,
            &mut |_| {},
        );
        assert!(!out.failed, "{}", out.text);
        assert_eq!(crate::tasks::drain_task_changes(), vec!["w2".to_string()]);
        assert_eq!(crate::tasks::drain_task_changes(), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn todo_write_marks_nothing_with_the_watch_off() {
        let cfg = scratch("todoquietcfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let _watch = crate::tasks::WatchScope::set(false);
        let out = todo_write(
            "w3",
            r#"{"todos":[{"id":"1","content":"a","status":"pending"}]}"#,
            &mut |_| {},
        );
        assert!(!out.failed, "{}", out.text);
        assert_eq!(crate::tasks::drain_task_changes(), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn todo_write_persists_and_compaction_keeps_open_todos() {
        let dir = scratch("todo");
        let cfg = scratch("todocfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("todo");
        let first = json!({
            "merge": false,
            "todos": [
                {"id": "a", "content": "open", "status": "pending"},
                {"id": "b", "content": "work", "status": "in_progress"},
                {"id": "c", "content": "done", "status": "completed"}
            ]
        })
        .to_string();
        let second = json!({
            "merge": true,
            "todos": [{"id": "b", "status": "completed"}]
        })
        .to_string();
        let (out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "todo_write", &first),
                call("2", "todo_write", &second),
            ],
            &mut |_| {},
        );
        assert_eq!(out.stop, crate::run::StopReason::EndTurn);
        let rows = todos_for(&session);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].status, "pending");
        assert_eq!(rows[1].id, "b");
        assert_eq!(
            rows[1].content, "work",
            "merge without content keeps the text"
        );
        assert_eq!(rows[1].status, "completed");
        crate::session::record_turn(
            &session,
            &dir.display().to_string(),
            "grok-4.7",
            &history,
            &out.usage,
            "API credits",
            "todos",
        )
        .expect("record");
        invalidate_todos(&session);
        let loaded = todos_for(&session);
        assert_eq!(loaded, rows);
        let open = crate::compact::open_todos(&history);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, "a");
        assert_eq!(open[0].status, "pending");
        let compacted = crate::compact::build_compacted_history(&history, "summary", &[]);
        let blob = compacted
            .iter()
            .map(crate::compact::message_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(blob.contains("[pending] a: open"), "{blob}");
        assert!(blob.contains("summary"), "{blob}");
        assert!(!blob.contains("[completed] c:"), "{blob}");
        let mut gate = chat(false, true);
        let cancel = CancelToken::new();
        let dup = try_run(SessionCall {
            name: "todo_write",
            arguments: r#"{"todos":[{"id":"a","content":"x","status":"pending"},{"id":"a","content":"y","status":"pending"}]}"#,
            gate: &mut gate,
            session: &session,
            attended: true,
            cancel: &cancel,
            halted: &|| false,
            base_readonly: false,
            plan_at_start: false,
            on_event: &mut |_| {},
        })
        .expect("todo tool");
        assert!(dup.0.failed, "{}", dup.0.text);
        assert!(dup.0.text.contains("duplicate"));
        assert_eq!(todos_for(&session), loaded);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_question_marks_the_recommended_option() {
        let value = json!({"questions":[{"question":"Which fix?","options":[
            {"label":"Pin the crate","description":"smallest change","recommended":true},
            {"label":"Upgrade everything"}
        ]}]});
        assert_eq!(
            question_message(&value).expect("message"),
            "1. Which fix?\n- Pin the crate (Recommended): smallest change\n- Upgrade everything\n\nReply with the option label."
        );
        assert_eq!(
            question_choices(&value),
            vec![
                ElicitChoice {
                    label: "Pin the crate".into(),
                    description: "smallest change".into(),
                    recommended: true,
                },
                ElicitChoice {
                    label: "Upgrade everything".into(),
                    description: String::new(),
                    recommended: false,
                },
            ]
        );
        let two =
            json!({"questions":[{"question":"A?","options":[{"label":"x"}]},{"question":"B?"}]});
        assert_eq!(
            question_choices(&two),
            Vec::new(),
            "several questions are typed"
        );
        let many =
            json!({"questions":[{"question":"A?","multi_select":true,"options":[{"label":"x"}]}]});
        assert_eq!(question_choices(&many), Vec::new(), "multi-select is typed");
        let schema = schemas()
            .into_iter()
            .find(|tool| tool["name"] == "ask_user_question")
            .expect("ask tool");
        assert_eq!(
            schema["parameters"]["properties"]["questions"]["items"]["properties"]["options"]
                ["items"]["properties"]["recommended"],
            json!({"type": "boolean"})
        );
    }

    #[test]
    fn ask_user_question_waits_when_attended_and_errors_when_unattended() {
        let session = sid("ask");
        let mut gate = chat(true, false);
        let cancel = CancelToken::new();
        let mut events = Vec::new();
        let questions = r#"{"questions":[{"question":"Ship it?","header":"Ship","options":[{"label":"Yes","description":"do it"},{"label":"No","description":"stop"}]}]}"#;
        let denied = try_run(SessionCall {
            name: "ask_user_question",
            arguments: questions,
            gate: &mut gate,
            session: &session,
            attended: false,
            cancel: &cancel,
            halted: &|| false,
            base_readonly: true,
            plan_at_start: false,
            on_event: &mut |ev| events.push(ev),
        })
        .expect("ask");
        assert!(denied.0.failed);
        assert!(
            denied.0.text.contains("unattended runs cannot wait"),
            "{}",
            denied.0.text
        );
        assert!(events.is_empty(), "unattended ask must not show a card");

        let dir = scratch("ask");
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&session, inbox);
        let mut seen = Vec::new();
        let (out, history) = run(
            &dir,
            &session,
            chat(true, true),
            vec![call("1", "ask_user_question", questions)],
            &mut answer(&tx, "accept", Some(json!({"answer": "Yes"}))),
        );
        assert_eq!(out.stop, crate::run::StopReason::EndTurn);
        let text = outputs(&history);
        assert!(text.contains("answer: Yes"), "{text}");
        let declined = sid("askno");
        let (tx_no, inbox_no) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&declined, inbox_no);
        let (_out, history) = run(
            &dir,
            &declined,
            chat(true, true),
            vec![call("1", "ask_user_question", questions)],
            &mut |ev| {
                if let LoopEvent::Elicit(view) = &ev {
                    seen.push(view.message.clone());
                }
                answer(&tx_no, "decline", None)(ev);
            },
        );
        assert!(
            seen.iter().any(|message| message.contains("Yes: do it")),
            "{seen:?}"
        );
        assert!(
            outputs(&history).contains("User declined"),
            "{}",
            outputs(&history)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plan_reply_that_is_not_a_go_keeps_planning_in_the_same_turn() {
        let dir = scratch("planreply");
        let session = sid("planreply");
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&session, inbox);
        let (_out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "exit_plan_mode", r#"{"plan":"1. a\n2. b"}"#),
                call("3", "write", r#"{"path":"early.txt","content":"no"}"#),
            ],
            &mut answer(
                &tx,
                "accept",
                Some(serde_json::json!({"reply": "Tell me more about step 2"})),
            ),
        );
        let text = outputs(&history);
        assert!(
            text.contains("They replied: Tell me more about step 2"),
            "{text}"
        );
        assert!(text.contains("call exit_plan_mode again"), "{text}");
        assert!(!dir.join("early.txt").exists());
        assert!(plan_on(&session));

        let go = sid("planreplygo");
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&go, inbox);
        let (_out, history) = run(
            &dir,
            &go,
            chat(false, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "exit_plan_mode", r#"{"plan":"1. a\n2. b"}"#),
            ],
            &mut answer(
                &tx,
                "accept",
                Some(serde_json::json!({"reply": "Go ahead, but skip step 2"})),
            ),
        );
        let text = outputs(&history);
        assert!(
            text.contains(
                "Plan approved. Plan mode is off. The user added: Go ahead, but skip step 2"
            ),
            "{text}"
        );
        assert!(!plan_on(&go));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_mode_is_read_only_until_the_user_approves() {
        let dir = scratch("plan");
        let session = sid("plan");
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&session, inbox);
        let (_out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "write", r#"{"path":"note.txt","content":"too-soon"}"#),
                call("3", "exit_plan_mode", r#"{"plan":"ship it"}"#),
                call("4", "write", r#"{"path":"note.txt","content":"approved"}"#),
            ],
            &mut answer(&tx, "accept", None),
        );
        let text = outputs(&history);
        assert!(text.contains(READ_ONLY_PHASE), "{text}");
        assert!(text.contains("Plan approved"), "{text}");
        assert_eq!(
            std::fs::read_to_string(dir.join("note.txt")).unwrap(),
            "approved"
        );
        assert!(!plan_on(&session));

        let declined = sid("plandecl");
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&declined, inbox);
        let (_out, history) = run(
            &dir,
            &declined,
            chat(false, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "exit_plan_mode", r#"{"plan":"wait"}"#),
                call("3", "write", r#"{"path":"nope.txt","content":"no"}"#),
            ],
            &mut answer(&tx, "decline", None),
        );
        let text = outputs(&history);
        assert!(text.contains("User declined the plan"), "{text}");
        assert!(text.contains(READ_ONLY_PHASE), "{text}");
        assert!(!dir.join("nope.txt").exists());
        assert!(plan_on(&declined));

        let away = sid("planaway");
        set_plan_session(&away, true);
        let mut gate = chat(true, false);
        let cancel = CancelToken::new();
        let refused = try_run(SessionCall {
            name: "exit_plan_mode",
            arguments: r#"{"plan":"no"}"#,
            gate: &mut gate,
            session: &away,
            attended: false,
            cancel: &cancel,
            halted: &|| false,
            base_readonly: true,
            plan_at_start: true,
            on_event: &mut |_| {},
        })
        .expect("exit");
        assert!(
            refused
                .0
                .text
                .contains("unattended runs cannot leave plan mode"),
            "{}",
            refused.0.text
        );
        assert!(plan_on(&away));
        assert!(gate.readonly_session);

        let not_plan = sid("notplan");
        let mut gate = chat(true, true);
        let missing = try_run(SessionCall {
            name: "exit_plan_mode",
            arguments: r#"{"plan":"no"}"#,
            gate: &mut gate,
            session: &not_plan,
            attended: true,
            cancel: &cancel,
            halted: &|| false,
            base_readonly: true,
            plan_at_start: false,
            on_event: &mut |_| {},
        })
        .expect("exit");
        assert!(
            missing.0.text.contains("not in plan mode"),
            "{}",
            missing.0.text
        );

        let ask_mode = sid("askmode");
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(&ask_mode, inbox);
        let (_out, history) = run(
            &dir,
            &ask_mode,
            chat(true, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "exit_plan_mode", r#"{"plan":"still ask"}"#),
                call("3", "write", r#"{"path":"ask.txt","content":"no"}"#),
            ],
            &mut answer(&tx, "accept", None),
        );
        let text = outputs(&history);
        assert!(text.contains("Plan approved"), "{text}");
        assert!(text.contains(READ_ONLY_PHASE), "{text}");
        assert!(!dir.join("ask.txt").exists());
        assert!(!plan_on(&ask_mode));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One turn in plan mode in `dir` that shows `draft`; the card is
    /// answered with `action` and `content`. Gives the tool outputs and the
    /// plan texts shown.
    fn plan_turn_in(
        dir: &Path,
        session: &str,
        lead: bool,
        draft: &str,
        action: &str,
        content: Option<Value>,
    ) -> (String, Vec<String>) {
        use crate::lead::{set_lead_session, LeadPhase};
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit(session, inbox);
        set_plan_session(session, true);
        set_lead_session(session, lead.then_some(LeadPhase::Plan));
        let mut reply = answer(&tx, action, content);
        let mut plans = Vec::new();
        let (_out, history) = run(
            dir,
            session,
            chat(false, true),
            vec![call(
                "1",
                "exit_plan_mode",
                &json!({ "plan": draft }).to_string(),
            )],
            &mut |ev: LoopEvent| {
                if let LoopEvent::Plan(text) = &ev {
                    plans.push(text.clone());
                }
                reply(ev);
            },
        );
        (outputs(&history), plans)
    }

    /// One lead turn in plan mode that shows "1. Draft"; the card is answered
    /// with `content`. Gives the tool outputs and the plan texts shown.
    fn lead_plan_turn(tag: &str, lead: bool, content: Value) -> (String, Vec<String>, String) {
        let dir = scratch(tag);
        let _config = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let session = sid(tag);
        let (text, plans) = plan_turn_in(&dir, &session, lead, "1. Draft", "accept", Some(content));
        let _ = std::fs::remove_dir_all(&dir);
        (text, plans, session)
    }

    #[test]
    fn an_approved_lead_plan_is_kept_for_the_review_and_a_declined_draft_never_is() {
        let dir = scratch("leadkeep");
        let _config = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let session = sid("leadkeep");
        let turn = |draft: &str, action: &str, content: Option<Value>| {
            plan_turn_in(&dir, &session, true, draft, action, content).0
        };
        // A draft that is sent back or declined is not the approved plan.
        turn(
            "1. Draft",
            "accept",
            Some(json!({"reply": "make it smaller"})),
        );
        assert_eq!(crate::review::plan_of(&session), None);
        turn("1. Draft", "decline", None);
        assert_eq!(crate::review::plan_of(&session), None);
        // Approved as shown.
        let text = turn("1. Draft", "accept", Some(json!({"plan": "1. Draft"})));
        assert!(text.contains("The plan is approved."), "{text}");
        assert_eq!(
            crate::review::plan_of(&session).as_deref(),
            Some("1. Draft")
        );
        // Approved as the person edited it, with the words they added. The
        // plan approved before stays: its work is in the same change.
        turn(
            "2. Second",
            "accept",
            Some(json!({"plan": "2. Edited", "reply": "Go ahead, but skip step 2"})),
        );
        let both = "1. Draft\n\nApproved after that; where the two differ, this one counts:\n\
                    2. Edited\n\nThe person added when approving: Go ahead, but skip step 2";
        assert_eq!(crate::review::plan_of(&session).as_deref(), Some(both));
        // A later draft that is declined leaves the approved text.
        let text = turn("3. Third", "decline", None);
        assert!(text.contains("User declined the plan"), "{text}");
        assert_eq!(crate::review::plan_of(&session).as_deref(), Some(both));
        // A chat with no lead keeps no plan.
        let plain = sid("leadkeepoff");
        plan_turn_in(
            &dir,
            &plain,
            false,
            "1. Draft",
            "accept",
            Some(json!({"plan": "1. Edited"})),
        );
        assert_eq!(crate::review::plan_of(&plain), None);
        set_plan_session(&session, false);
        crate::lead::set_lead_session(&session, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_lead_follows_the_plan_as_the_person_edited_it() {
        let (text, plans, session) = lead_plan_turn("leadedit", true, json!({"plan": "1. Edited"}));
        assert!(
            text.contains(
                "Plan approved. Plan mode is off. The user edited the plan. Follow this text, \
                 not your draft:\n1. Edited\n\nThe plan is approved. Follow the approved text."
            ),
            "{text}"
        );
        assert!(text.contains("merge true"), "{text}");
        assert_eq!(plans, vec!["1. Draft".to_string(), "1. Edited".to_string()]);
        assert!(!plan_on(&session));
        // The engine moved the turn on: the next note no longer says to plan.
        let note = crate::lead::turn_note(&session).expect("still a lead");
        assert!(
            note.ends_with(
                "call enter_plan_mode and plan it first. After merged work changes, start a \
                 helper with type review. Never commit, push or open a pull request."
            ),
            "{note}"
        );
        assert!(!note.contains("Plan first."), "{note}");
        crate::lead::set_lead_session(&session, None);
    }

    #[test]
    fn an_unedited_lead_plan_approves_with_the_next_steps() {
        let (text, plans, session) = lead_plan_turn("leadsame", true, json!({"plan": "1. Draft"}));
        assert!(
            text.contains(
                "Plan approved. Plan mode is off.\n\nThe plan is approved. Follow the approved \
                 text.\n1. Call todo_write"
            ),
            "{text}"
        );
        assert!(!text.contains("The user edited the plan"), "{text}");
        assert_eq!(plans, vec!["1. Draft".to_string()]);
        assert!(!plan_on(&session));
        crate::lead::set_lead_session(&session, None);
    }

    #[test]
    fn a_lead_plan_sent_back_keeps_the_turn_planning() {
        let (text, plans, session) = lead_plan_turn(
            "leadback",
            true,
            json!({"reply": "Change the plan: make step 2 smaller"}),
        );
        assert!(
            text.contains("They replied: Change the plan: make step 2 smaller"),
            "{text}"
        );
        assert!(!text.contains("The plan is approved."), "{text}");
        assert_eq!(plans, vec!["1. Draft".to_string()]);
        assert!(plan_on(&session));
        let note = crate::lead::turn_note(&session).expect("still a lead");
        assert!(note.contains("Plan first."), "{note}");
        set_plan_session(&session, false);
        crate::lead::set_lead_session(&session, None);
    }

    #[test]
    fn an_edited_plan_is_ignored_outside_a_lead_session() {
        let (text, plans, session) = lead_plan_turn("leadoff", false, json!({"plan": "1. Edited"}));
        assert_eq!(text, "Plan approved. Plan mode is off.");
        assert_eq!(plans, vec!["1. Draft".to_string()]);
        assert!(!plan_on(&session));
        assert!(!crate::lead::lead_on(&session));
    }

    /// Runs one plain text turn and gives everything the model was sent.
    fn plain_turn(tag: &str, phase: Option<crate::lead::LeadPhase>) -> String {
        let dir = scratch(tag);
        let session = sid(tag);
        set_plan_session(&session, phase == Some(crate::lead::LeadPhase::Plan));
        crate::lead::set_lead_session(&session, phase);
        let (_out, history) = run(&dir, &session, chat(false, true), Vec::new(), &mut |_| {});
        set_plan_session(&session, false);
        crate::lead::set_lead_session(&session, None);
        let _ = std::fs::remove_dir_all(&dir);
        history
            .iter()
            .map(crate::compact::message_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_lead_turn_carries_its_note_and_other_turns_do_not() {
        use crate::lead::LeadPhase;
        let plan = plain_turn("leadnoteplan", Some(LeadPhase::Plan));
        assert!(
            plan.contains("You are the lead for this session."),
            "{plan}"
        );
        assert!(plan.contains("Plan first."), "{plan}");
        assert!(!plan.contains("Keep working from the task list"), "{plan}");

        let work = plain_turn("leadnotework", Some(LeadPhase::Work));
        assert!(
            work.contains("You are the lead for this session."),
            "{work}"
        );
        assert!(
            work.contains(
                "Keep working from the task list and hand open tasks to helpers as before."
            ),
            "{work}"
        );
        assert!(!work.contains("The plan is approved"), "{work}");
        assert!(!work.contains("Plan first."), "{work}");

        let off = plain_turn("leadnoteoff", None);
        assert!(!off.contains("You are the lead"), "{off}");
        assert!(!off.contains("Keep working from the task list"), "{off}");
    }

    #[test]
    fn a_findings_card_with_a_made_up_fix_posts_once_without_it() {
        let mut cards = Vec::new();
        let out = report_findings(
            r#"{"findings":[{"severity":"medium","text":"Pulse can't read the Steam library yet"}],
                "fixes":[{"label":"Reference Memory in pulse logic","goal":"Reference memory in pulse logic"},
                         {"label":"Explain all","goal":"Explain each finding in plain words."}]}"#,
            &mut |ev| cards.push(ev),
        );
        assert!(!out.failed);
        assert_eq!(
            out.text,
            "Findings card posted: 1 findings, 1 one-tap fixes. It shows after your reply. \
             Left out \"Reference Memory in pulse logic\" that change nothing or that no follow-up run can carry out. Don't post the card again."
        );
        assert_eq!(
            cards,
            [LoopEvent::Findings(
                "Findings from this run\n\n- Medium: Pulse can't read the Steam library yet\n\n\
                 One-tap fixes\n\n- Explain all: Explain each finding in plain words."
                    .into()
            )]
        );
    }

    #[test]
    fn slice1_scripted_3_step_run_writes_how_and_emits_live_todo_events() {
        let dir = scratch("s1-3step");
        let cfg = scratch("s1-3step-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let sample = dir.join("notes.txt");
        std::fs::write(&sample, "port = 8080\n").unwrap();
        let session = sid("s1-3step");
        let init = json!({
            "merge": false,
            "todos": [
                {"id": "1", "content": "Inspect notes", "status": "in_progress", "how": "read notes.txt"},
                {"id": "2", "content": "Patch handler", "status": "pending", "how": "edit src/lib.rs"},
                {"id": "3", "content": "Run unit tests", "status": "pending", "how": "cargo test --lib"}
            ]
        })
        .to_string();
        let step1_done = json!({"merge": true, "todos": [{"id": "1", "status": "completed"}, {"id": "2", "status": "in_progress"}]}).to_string();
        let step2_done = json!({"merge": true, "todos": [{"id": "2", "status": "completed"}, {"id": "3", "status": "in_progress"}]}).to_string();
        let step3_done =
            json!({"merge": true, "todos": [{"id": "3", "status": "completed"}]}).to_string();
        let read_args = json!({"path": sample.to_string_lossy()}).to_string();
        let write_args =
            json!({"path": dir.join("out.txt").to_string_lossy(), "content": "ok"}).to_string();
        let edit_args =
            json!({"path": sample.to_string_lossy(), "old": "8080", "new": "9090"}).to_string();

        let pair =
            |id_a: &str, name_a: &str, args_a: &str, id_b: &str, name_b: &str, args_b: &str| {
                TurnOutput {
                    text: String::new(),
                    reasoning: String::new(),
                    calls: vec![
                        FunctionCall {
                            call_id: id_a.into(),
                            name: name_a.into(),
                            arguments: args_a.into(),
                        },
                        FunctionCall {
                            call_id: id_b.into(),
                            name: name_b.into(),
                            arguments: args_b.into(),
                        },
                    ],
                    usage: Usage::default(),
                    ..Default::default()
                }
            };

        let mut snapshots = Vec::new();
        let (out, _) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                pair("1", "todo_write", &init, "2", "read", &read_args),
                pair("3", "todo_write", &step1_done, "4", "write", &write_args),
                pair("5", "todo_write", &step2_done, "6", "edit", &edit_args),
                call("7", "todo_write", &step3_done),
            ],
            &mut |ev| {
                if let LoopEvent::Todos(items) = ev {
                    snapshots.push(items);
                }
            },
        );
        assert_eq!(out.stop, crate::run::StopReason::EndTurn);
        assert_eq!(
            snapshots.len(),
            4,
            "expected one live LoopEvent::Todos per todo_write"
        );
        assert_eq!(snapshots[0][0].how.as_deref(), Some("read notes.txt"));
        assert_eq!(snapshots[0][0].status, "in_progress");
        assert_eq!(snapshots[1][0].status, "completed");
        assert_eq!(snapshots[1][1].status, "in_progress");
        assert_eq!(snapshots[2][1].status, "completed");
        assert_eq!(snapshots[2][2].status, "in_progress");

        let final_rows = todos_for(&session);
        assert_eq!(final_rows.len(), 3);
        assert!(
            final_rows.iter().all(|r| r.status == "completed"),
            "{final_rows:?}"
        );
        assert_eq!(final_rows[0].how.as_deref(), Some("read notes.txt"));
        assert_eq!(final_rows[1].how.as_deref(), Some("edit src/lib.rs"));
        assert_eq!(final_rows[2].how.as_deref(), Some("cargo test --lib"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn slice1_single_step_ask_writes_no_todos() {
        let dir = scratch("s1-1step");
        let cfg = scratch("s1-1step-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("s1-1step");
        let mut todo_events = 0usize;
        let (out, _) = run(&dir, &session, chat(false, true), vec![], &mut |ev| {
            if matches!(ev, LoopEvent::Todos(_)) {
                todo_events += 1;
            }
        });
        assert_eq!(out.stop, crate::run::StopReason::EndTurn);
        assert_eq!(todo_events, 0);
        assert!(todos_for(&session).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn slice1_old_history_without_how_replays_to_same_rows() {
        let cfg = scratch("s1-replay-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let history = vec![
            crate::InputItem::FunctionCall {
                call_id: "fc1".into(),
                name: "todo_write".into(),
                arguments: r#"{"todos":[{"id":"1","content":"Read log","status":"completed"},{"id":"2","content":"Restart service","status":"pending"}]}"#.into(),
            },
            crate::InputItem::FunctionCall {
                call_id: "fc2".into(),
                name: "todo_write".into(),
                arguments: r#"{"merge":true,"todos":[{"id":"2","status":"in_progress"}]}"#.into(),
            },
        ];
        let replayed = replay_todos(&history);
        assert_eq!(
            replayed,
            vec![
                TodoItem {
                    id: "1".into(),
                    content: "Read log".into(),
                    status: "completed".into(),
                    how: None,
                    source: None,
                },
                TodoItem {
                    id: "2".into(),
                    content: "Restart service".into(),
                    status: "in_progress".into(),
                    how: None,
                    source: None,
                },
            ]
        );
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn slice1_workflow_seeded_rows_equal_matched_workflow_step_titles() {
        let cfg = scratch("s1-wf-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let template =
            match_workflow(&cfg, "run the pc-driver-update workflow").expect("matched workflow");
        let expected_titles: Vec<String> = template.steps.iter().map(|s| s.name.clone()).collect();
        assert!(!expected_titles.is_empty());
        let mut emitted = Vec::new();
        let seeded = seed_session_from_workflow(
            "s1-wf-session",
            &template,
            Some(&mut |ev| {
                if let LoopEvent::Todos(items) = ev {
                    emitted = items;
                }
            }),
        );
        let actual_titles: Vec<String> = seeded.iter().map(|t| t.content.clone()).collect();
        assert_eq!(actual_titles, expected_titles);
        assert!(seeded
            .iter()
            .all(|t| t.source.as_deref() == Some(template.id.as_str())));
        assert_eq!(emitted, seeded);
        assert_eq!(todos_for("s1-wf-session"), seeded);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn seed_session_from_card_populates_todos_with_one_in_progress_and_preserves_existing() {
        let cfg = scratch("s2-card-seed-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let mut card = grokhub_core::BoardCard::new("Card Title", "", "");
        card.id = "card-seed-1".into();
        let mut s1 = grokhub_core::WorkStep::new("Step A", grokhub_core::StepStatus::Planned);
        s1.done_when = "Check A passes".into();
        let s2 = grokhub_core::WorkStep::new("Step B", grokhub_core::StepStatus::Planned);
        card.steps = vec![s1, s2];

        let session = "s2-card-seed-session";
        let seeded = seed_session_from_card(session, &card);
        assert_eq!(seeded.len(), 2);
        assert_eq!(seeded[0].content, "Step A");
        assert_eq!(seeded[0].status, "in_progress");
        assert_eq!(seeded[0].how.as_deref(), Some("Check A passes"));
        assert_eq!(seeded[0].source.as_deref(), Some("card:card-seed-1"));
        assert_eq!(seeded[1].status, "pending");
        assert_eq!(todos_for(session), seeded);

        // Calling again never clobbers existing session todos.
        let mut other = grokhub_core::BoardCard::new("Other", "", "");
        other.id = "card-other".into();
        other.steps = vec![grokhub_core::WorkStep::new(
            "Different step",
            grokhub_core::StepStatus::Planned,
        )];
        let preserved = seed_session_from_card(session, &other);
        assert_eq!(preserved, seeded);
        let _ = std::fs::remove_dir_all(&cfg);
    }
}
