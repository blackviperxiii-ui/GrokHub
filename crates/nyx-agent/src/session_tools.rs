// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Todos, questions, and the findings card.
//! `todo_write` replaces the list unless `merge` is true. Open rows survive compaction
//! because the function call is stored on the session. Multi-step work is written as
//! todo rows and worked at once; no tool makes a session read-only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use nyx_core::wire::{ElicitChoice, PlanMeta, PlanOrigin, PlanState, PlanTrigger};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ledger::State;
use crate::mcp::{self, ElicitView};
use crate::plan_run::{self, PlanRunCtx};
use crate::tools::ToolOutput;
use crate::{CancelToken, LoopEvent, Usage};

/// Sidecar schema version for multi-plan session files.
pub const PLAN_SIDECAR_VERSION: u32 = 2;
/// Keep at most this many retired/dismissed plans per session.
const RETAINED_FINISHED_PLANS: usize = 10;

pub(crate) mod code_evidence;
pub(crate) mod self_update;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The work order's goal, on a row a helper works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    /// The helper's task id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The escalation rung the helper ran on, 1 to 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rung: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<crate::ledger::Verification>,
    /// Optional completion-evidence kind (`read`, `write`, `test`, `update`, `text`, `any`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Backend-stamped proof summary when completion is validated. The model cannot set this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
}

pub struct SessionCall<'a> {
    pub name: &'a str,
    pub arguments: &'a str,
    pub session: &'a str,
    pub attended: bool,
    pub cancel: &'a CancelToken,
    pub halted: &'a dyn Fn() -> bool,
    pub on_event: &'a mut dyn FnMut(LoopEvent),
}

pub fn schemas() -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "name": "todo_write",
            "description": "Replace the session todo list (ledger); merge=true updates rows by id. New action plans start pending/in_progress. Mark a step completed only after its matching tool/work succeeded (with a short finding) and set the next in_progress. Status: pending, in_progress, waiting_user, waiting_external, completed, cancelled, failed. Never call enter_plan_mode or exit_plan_mode.",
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
                                "source": {"type": "string"},
                                "kind": {"type": "string", "enum": ["read", "write", "test", "update", "text", "any"]},
                                "findings": {"type": "array", "items": {"type": "string"}},
                                "decisions": {"type": "array", "items": {"type": "string"}}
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
    ];
    if crate::tools::registry::bound_project_chat() {
        tools[0]["parameters"]["properties"]["todos"]["items"]["properties"]["kind"] =
            code_evidence::kind_schema();
    }
    tools
}

pub fn try_run(call: SessionCall<'_>) -> Option<(ToolOutput, Usage)> {
    let output = match call.name {
        "todo_write" => todo_write(call.session, call.arguments, call.on_event),
        "ask_user_question" => ask(call),
        "report_findings" => report_findings(call.arguments, call.on_event),
        _ => return None,
    };
    Some((output, Usage::default()))
}

/// One plan record: metadata plus its rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPlan {
    pub meta: PlanMeta,
    #[serde(default)]
    pub todos: Vec<TodoItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SidecarFile {
    version: u32,
    #[serde(default)]
    plans: Vec<StoredPlan>,
}

impl Default for SidecarFile {
    fn default() -> Self {
        Self {
            version: PLAN_SIDECAR_VERSION,
            plans: Vec::new(),
        }
    }
}

fn plan_cache() -> &'static Mutex<HashMap<String, SidecarFile>> {
    static MAP: OnceLock<Mutex<HashMap<String, SidecarFile>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn session_file_locks() -> &'static Mutex<HashMap<String, Arc<Mutex<()>>>> {
    static MAP: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_session(session: &str) -> Arc<Mutex<()>> {
    let mut map = session_file_locks()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    map.entry(session.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn emit_todos(on_event: &mut dyn FnMut(LoopEvent), plan: &StoredPlan) {
    on_event(LoopEvent::Todos {
        todos: plan.todos.clone(),
        plan: plan.meta.clone(),
    });
}

/// Rows for the current run's plan (or the empty list).
pub fn todos_for(session: &str) -> Vec<TodoItem> {
    if let Some(plan) = current_plan(session) {
        return plan.todos;
    }
    if session.is_empty() {
        return Vec::new();
    }
    // After a run ends, prompt/self-update readers still need the last plan's
    // rows (including completed). Chat continues to use chat_plan_for.
    let file = load_sidecar(session);
    file.plans
        .into_iter()
        .rev()
        .find(|p| !p.todos.is_empty())
        .map(|p| p.todos)
        .unwrap_or_default()
}

/// User-origin plan Chat may show during the current view, if any.
pub fn chat_plan_for(session: &str) -> Option<StoredPlan> {
    if session.is_empty() {
        return None;
    }
    let file = load_sidecar(session);
    file.plans.into_iter().find(|p| {
        p.meta.origin == PlanOrigin::User && p.meta.state.visible_in_chat() && !p.todos.is_empty()
    })
}

/// Queue / reopen projection: never Nyx, legacy, retired, dismissed, or a
/// finished plan that only belonged to the previous view.
pub fn chat_projection(session: &str) -> Option<StoredPlan> {
    let plan = chat_plan_for(session)?;
    if plan.meta.state.hidden_on_load() {
        return None;
    }
    Some(plan)
}

pub(crate) fn current_plan(session: &str) -> Option<StoredPlan> {
    if session.is_empty() {
        return None;
    }
    let file = load_sidecar(session);
    let run_id = plan_run::current(session).map(|c| c.run_id);
    if let Some(run_id) = run_id {
        if let Some(plan) = file
            .plans
            .iter()
            .find(|p| p.meta.active_run_id == run_id || p.meta.run_id == run_id)
        {
            return Some(plan.clone());
        }
    }
    // No live run: unfinished plan for todos_for / prompt readers (any origin).
    // Chat uses chat_plan_for, which keeps only user-origin rows.
    file.plans.into_iter().find(|p| {
        matches!(p.meta.state, PlanState::Active | PlanState::Waiting) && !p.todos.is_empty()
    })
}

#[cfg(test)]
pub(crate) fn invalidate_todos(session: &str) {
    plan_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(session);
}

#[cfg(test)]
pub(crate) fn set_todos_in_cache(session: &str, rows: Vec<TodoItem>) {
    let mut file = SidecarFile::default();
    if !rows.is_empty() {
        let meta = PlanMeta::new(
            session,
            "test-run",
            PlanOrigin::User,
            Some(PlanTrigger::Composer),
        );
        file.plans.push(StoredPlan { meta, todos: rows });
    }
    plan_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(session.to_string(), file);
}

/// Remove cached todos, run evidence, and the sidecar file when a session is deleted.
pub fn forget_session(session: &str) {
    if session.is_empty() {
        return;
    }
    self_update::forget(session);
    plan_run::end_run(session);
    plan_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(session);
    run_evidence_map()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(session);
    if let Some(path) = todos_sidecar_path(session) {
        let _ = std::fs::remove_file(path);
    }
}

/// Monotonic revision number for `session`'s persisted plan snapshot.
pub fn plan_revision_for(session: &str) -> u64 {
    if session.is_empty() {
        return 0;
    }
    current_plan(session).map(|p| p.meta.revision).unwrap_or(0)
}

/// Emit `LoopEvent::Todos` for the current run's active plan if non-empty.
pub(crate) fn emit_current_todos(session: &str, on_event: &mut dyn FnMut(LoopEvent)) {
    if let Some(plan) = current_plan(session) {
        if !plan.todos.is_empty() {
            emit_todos(on_event, &plan);
        }
    }
}

fn todos_sidecar_path(session: &str) -> Option<PathBuf> {
    let file = crate::session::session_file(session).ok()?;
    Some(file.with_extension("todos.json"))
}

fn prune_finished(plans: &mut Vec<StoredPlan>) {
    let mut finished: Vec<usize> = plans
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            matches!(
                p.meta.state,
                PlanState::Retired
                    | PlanState::Dismissed
                    | PlanState::Completed
                    | PlanState::Stopped
            )
        })
        .map(|(i, _)| i)
        .collect();
    if finished.len() <= RETAINED_FINISHED_PLANS {
        return;
    }
    finished.sort_by(|&a, &b| plans[a].meta.updated_ms.cmp(&plans[b].meta.updated_ms));
    let drop_n = finished.len() - RETAINED_FINISHED_PLANS;
    let mut drop_idx: Vec<usize> = finished.into_iter().take(drop_n).collect();
    drop_idx.sort_unstable_by(|a, b| b.cmp(a));
    for i in drop_idx {
        plans.remove(i);
    }
}

fn persist_sidecar(session: &str, file: &SidecarFile) -> Result<(), String> {
    let Some(path) = todos_sidecar_path(session) else {
        return Err("session path unavailable".into());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut out = file.clone();
    out.version = PLAN_SIDECAR_VERSION;
    prune_finished(&mut out.plans);
    let json = serde_json::to_vec_pretty(&out).map_err(|e| e.to_string())?;
    let lock = lock_session(session);
    let _guard = lock.lock().unwrap_or_else(|err| err.into_inner());
    crate::atomic_write::atomic_write(&path, &json).map_err(|e| e.to_string())?;
    plan_cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(session.to_string(), out);
    Ok(())
}

fn parse_sidecar_raw(raw: &str) -> Option<SidecarFile> {
    let value: Value = serde_json::from_str(raw).ok()?;
    if value.is_array() {
        let todos: Vec<TodoItem> = serde_json::from_value(value).ok()?;
        if todos.is_empty() {
            return Some(SidecarFile::default());
        }
        // Legacy array: mark as unknown origin so Chat never shows it.
        let mut meta = PlanMeta::new(
            "",
            "legacy",
            PlanOrigin::LegacyUnknown,
            Some(PlanTrigger::Migration),
        );
        meta.state = if todos.iter().all(|t| {
            matches!(
                State::parse(&t.status),
                Some(State::Completed | State::Cancelled)
            )
        }) {
            PlanState::Completed
        } else {
            PlanState::Stopped
        };
        meta.finished_ms = Some(meta.updated_ms);
        return Some(SidecarFile {
            version: PLAN_SIDECAR_VERSION,
            plans: vec![StoredPlan { meta, todos }],
        });
    }
    serde_json::from_value::<SidecarFile>(value).ok()
}

#[cfg(test)]
pub(crate) fn read_sidecar_todos(session: &str) -> Option<Vec<TodoItem>> {
    read_sidecar_file(session).map(|file| {
        file.plans
            .into_iter()
            .flat_map(|p| p.todos)
            .collect::<Vec<_>>()
    })
}

fn read_sidecar_file(session: &str) -> Option<SidecarFile> {
    let path = todos_sidecar_path(session)?;
    let raw = std::fs::read_to_string(&path).ok()?;
    // Corrupt file: hide from Chat and skip history replay by keeping a tombstone marker in cache.
    match parse_sidecar_raw(&raw) {
        Some(file) => Some(file),
        None => {
            let tomb = SidecarFile::default();
            plan_cache()
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .insert(session.to_string(), tomb.clone());
            None
        }
    }
}

fn load_sidecar(session: &str) -> SidecarFile {
    {
        let cache = plan_cache().lock().unwrap_or_else(|err| err.into_inner());
        if let Some(file) = cache.get(session) {
            return file.clone();
        }
    }
    if let Some(file) = read_sidecar_file(session) {
        let mut file = file;
        let turn_open = crate::session::load_session(session)
            .ok()
            .is_some_and(|info| crate::session::turn_is_open(&info));
        for plan in &mut file.plans {
            if plan.meta.conversation_id.is_empty() {
                plan.meta.conversation_id = session.to_string();
            }
            if turn_open
                && plan.meta.origin == PlanOrigin::LegacyUnknown
                && matches!(plan.meta.state, PlanState::Active | PlanState::Waiting)
            {
                plan.todos = reopen_unbacked_legacy_rows(&plan.todos);
            }
        }
        if self_update::saved_self_update(
            session,
            &file
                .plans
                .first()
                .map(|p| p.todos.clone())
                .unwrap_or_default(),
        ) {
            let empty = SidecarFile::default();
            let _ = persist_sidecar(session, &empty);
            return empty;
        }
        plan_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(session.to_string(), file.clone());
        return file;
    }
    // Missing sidecar: do NOT replay history into Chat for legacy plans.
    // Replay only into an in-memory LegacyUnknown record that Chat projection hides,
    // and persist a versioned file so the next load does not replay again.
    let Ok(info) = crate::session::load_session(session) else {
        let empty = SidecarFile::default();
        plan_cache()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(session.to_string(), empty.clone());
        return empty;
    };
    let rows = replay_todos(&info.input());
    let file = if rows.is_empty() || self_update::saved_self_update(session, &rows) {
        SidecarFile::default()
    } else {
        // Legacy history without a sidecar: keep rows for the agent (todos_for)
        // but never show them in Chat (LegacyUnknown). Migration retires them later.
        let finished = rows.iter().all(|t| {
            matches!(
                State::parse(&t.status),
                Some(State::Completed | State::Cancelled)
            )
        });
        let mut meta = PlanMeta::new(
            session,
            "legacy-replay",
            PlanOrigin::LegacyUnknown,
            Some(PlanTrigger::Migration),
        );
        meta.state = if finished {
            PlanState::Completed
        } else {
            PlanState::Active
        };
        if finished {
            meta.finished_ms = Some(meta.updated_ms);
        }
        SidecarFile {
            version: PLAN_SIDECAR_VERSION,
            plans: vec![StoredPlan { meta, todos: rows }],
        }
    };
    let _ = persist_sidecar(session, &file);
    file
}

fn run_ctx_for(session: &str) -> PlanRunCtx {
    plan_run::current(session).unwrap_or_default()
}

fn upsert_current_rows(
    session: &str,
    rows: &[TodoItem],
    force_new: bool,
) -> Result<StoredPlan, String> {
    if session.is_empty() {
        return Err("conversation id is required".into());
    }
    let ctx = run_ctx_for(session);
    let mut origin = ctx.origin;
    // Scheduling / chat-only turns: automatic checklists never become Chat plans.
    if ctx.no_playbook_todos {
        origin = PlanOrigin::Nyx;
    }
    let mut file = load_sidecar(session);
    let idx = if force_new {
        None
    } else if ctx.run_id.is_empty() {
        // Unbound writes (ledger attach, tests) update the open plan in place.
        file.plans
            .iter()
            .position(|p| matches!(p.meta.state, PlanState::Active | PlanState::Waiting))
    } else {
        file.plans.iter().position(|p| {
            p.meta.active_run_id == ctx.run_id
                || (p.meta.run_id == ctx.run_id
                    && matches!(p.meta.state, PlanState::Active | PlanState::Waiting))
        })
    };
    let plan = match idx {
        Some(i) => {
            let plan = &mut file.plans[i];
            // Never revive a finished plan via merge or late write.
            if matches!(
                plan.meta.state,
                PlanState::Completed
                    | PlanState::Stopped
                    | PlanState::Retired
                    | PlanState::Dismissed
            ) {
                return Ok(plan.clone());
            }
            if plan.todos == rows {
                return Ok(plan.clone());
            }
            plan.todos = rows.to_vec();
            plan.meta.bump();
            plan.meta.active_run_id = ctx.run_id.clone();
            if let Some(card) = &ctx.board_card_id {
                plan.meta.board_card_id = Some(card.clone());
            }
            plan.clone()
        }
        None => {
            if rows.is_empty() {
                // Always keep a versioned sidecar (even empty) so ignored
                // self-update writes and Mark done have a file to round-trip.
                persist_sidecar(session, &file)?;
                return Ok(StoredPlan {
                    meta: PlanMeta::new(session, &ctx.run_id, origin, ctx.trigger),
                    todos: Vec::new(),
                });
            }
            let mut meta = PlanMeta::new(session, &ctx.run_id, origin, ctx.trigger);
            if let Some(card) = &ctx.board_card_id {
                meta.board_card_id = Some(card.clone());
            }
            let plan = StoredPlan {
                meta,
                todos: rows.to_vec(),
            };
            file.plans.push(plan.clone());
            plan
        }
    };
    persist_sidecar(session, &file)?;
    crate::tasks::mark_changed(session);
    Ok(plan)
}

/// For a legacy saved plan whose run is still active or resumable, reopen any
/// `completed` action row that carries no `evidence`, no `findings`, and no
/// helper `verification`. Leave genuinely finished historical plans alone.
fn reopen_unbacked_legacy_rows(rows: &[TodoItem]) -> Vec<TodoItem> {
    let mut out = rows.to_vec();
    let has_active = out.iter().any(|r| r.status == "in_progress");
    let mut promoted = false;
    for row in &mut out {
        if row.status != "completed" {
            continue;
        }
        let backed = row.evidence.is_some()
            || !row.findings.is_empty()
            || row.verification.is_some()
            || infer_required_kind(row) == EvidenceKind::TextOnly;
        if !backed {
            row.status = if !has_active && !promoted {
                promoted = true;
                "in_progress".to_string()
            } else {
                "pending".to_string()
            };
        }
    }
    out
}

fn replay_todos(items: &[crate::InputItem]) -> Vec<TodoItem> {
    let mut todos = Vec::new();
    let mut evidence = RunEvidence::default();
    let mut pending_calls: HashMap<String, (String, String)> = HashMap::new();
    for item in items {
        match item {
            crate::InputItem::FunctionCall {
                call_id,
                name,
                arguments,
            } => {
                if name == "todo_write" {
                    let Ok(value) = serde_json::from_str::<Value>(arguments) else {
                        continue;
                    };
                    let _ = apply_todos_validated(&mut todos, &value, &mut evidence, false);
                } else if !is_session_tool(name) {
                    pending_calls.insert(call_id.clone(), (name.clone(), arguments.clone()));
                }
            }
            crate::InputItem::FunctionCallOutput { call_id, output } => {
                if let Some((name, arguments)) = pending_calls.remove(call_id) {
                    let failed = is_replayed_failure(output);
                    let step_id = todos
                        .iter()
                        .find(|r| r.status == "in_progress")
                        .or_else(|| todos.iter().find(|r| r.status == "pending"))
                        .map(|r| r.id.clone());
                    evidence.record(&name, &arguments, step_id, !failed, output);
                }
            }
            _ => {}
        }
    }
    todos
}

fn is_replayed_failure(output: &str) -> bool {
    let trimmed = output.trim_start();
    trimmed.starts_with("not run:")
        || trimmed.starts_with("skipped:")
        || trimmed.starts_with("[not_found]")
        || trimmed.starts_with("[denied]")
        || trimmed.starts_with("[bad_arguments]")
        || trimmed.starts_with("[stale_or_conflict]")
        || trimmed.starts_with("[timeout]")
        || trimmed.starts_with("[transient]")
        || trimmed.starts_with("[missing_credential]")
        || trimmed.starts_with("[other]")
        || trimmed.starts_with("exit ") && !trimmed.starts_with("exit 0\n") && trimmed != "exit 0"
}

fn todo_write(session: &str, arguments: &str, on_event: &mut dyn FnMut(LoopEvent)) -> ToolOutput {
    let value = match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.as_object().is_some() => value,
        _ => return ToolOutput::err("todo_write arguments must be a JSON object"),
    };
    let mut current = todos_for(session);
    if self_update::active(session) {
        if let Err(err) = apply_todos(&mut current.clone(), &value) {
            return ToolOutput::err(err);
        }
        // Preserve the existing plan so a restart does not replay this ignored write.
        let _ = upsert_current_rows(session, &current, false);
        return ToolOutput::ok(self_update::IGNORED_WRITE);
    }
    let rejected = {
        let mut map = run_evidence_map()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let ev = map.entry(session.to_string()).or_default();
        ev.project = code_evidence::scoped(session);
        match apply_todos_validated(&mut current, &value, ev, false) {
            Ok(rejected) => rejected,
            Err(err) => return ToolOutput::err(err),
        }
    };
    match store_todos(session, &current) {
        Ok(plan) => {
            emit_todos(on_event, &plan);
            let mut text = render_todos(&current);
            if !rejected.is_empty() {
                let notes: Vec<String> = rejected
                    .into_iter()
                    .map(|r| format!("Step {} ({}) is still open: {}.", r.id, r.content, r.reason))
                    .collect();
                text.push_str("\n\n");
                text.push_str(&notes.join("\n"));
            }
            ToolOutput::ok(text)
        }
        Err(err) => ToolOutput::err(err),
    }
}

fn store_todos(session: &str, rows: &[TodoItem]) -> Result<StoredPlan, String> {
    upsert_current_rows(session, rows, false)
}

/// Persist Mark done for an exact plan id. Idempotent; unknown ids are a no-op.
pub fn mark_plan_done(session: &str, plan_id: &str) -> Result<PlanMeta, String> {
    if session.trim().is_empty() {
        return Err("conversation id is required".into());
    }
    if plan_id.trim().is_empty() {
        return Err("plan id is required".into());
    }
    let mut file = load_sidecar(session);
    let Some(plan) = file.plans.iter_mut().find(|p| p.meta.plan_id == plan_id) else {
        // Unknown / old plan: leave the current plan alone.
        return Ok(PlanMeta::new(
            session,
            "none",
            PlanOrigin::LegacyUnknown,
            Some(PlanTrigger::Migration),
        ));
    };
    if plan.meta.state != PlanState::Dismissed {
        plan.meta.state = PlanState::Dismissed;
        plan.meta.finished_ms = Some(nyx_core::now_ms());
        plan.meta.bump();
    }
    let meta = plan.meta.clone();
    persist_sidecar(session, &file)?;
    crate::tasks::mark_changed(session);
    Ok(meta)
}

/// Retire Chat-visible finished plans so a later load does not restore them.
pub fn retire_finished_for_chat(session: &str) -> Result<(), String> {
    if session.is_empty() {
        return Ok(());
    }
    let mut file = load_sidecar(session);
    let mut changed = false;
    for plan in &mut file.plans {
        if plan.meta.origin != PlanOrigin::User {
            continue;
        }
        if matches!(plan.meta.state, PlanState::Completed | PlanState::Stopped) {
            plan.meta.state = PlanState::Retired;
            plan.meta.bump();
            changed = true;
        }
    }
    if changed {
        persist_sidecar(session, &file)?;
    }
    Ok(())
}

/// Finalize the current run's plan for a stop reason. Returns the transition
/// event payload when the plan state changed.
pub fn finalize_plan_for_stop(session: &str, stop: &str) -> Option<StoredPlan> {
    if session.is_empty() {
        return None;
    }
    let mut file = load_sidecar(session);
    let run_id = plan_run::current(session)?.run_id;
    let idx = file
        .plans
        .iter()
        .position(|p| p.meta.active_run_id == run_id || p.meta.run_id == run_id)?;
    let plan = &mut file.plans[idx];
    if matches!(
        plan.meta.state,
        PlanState::Completed | PlanState::Stopped | PlanState::Retired | PlanState::Dismissed
    ) {
        return None;
    }
    let all_closed = !plan.todos.is_empty()
        && plan.todos.iter().all(|t| {
            matches!(
                State::parse(&t.status),
                Some(State::Completed | State::Cancelled)
            )
        });
    let waiting = plan.todos.iter().any(|t| {
        matches!(
            State::parse(&t.status),
            Some(State::WaitingUser | State::WaitingExternal)
        )
    });
    let next = if all_closed {
        PlanState::Completed
    } else if waiting || stop == "waiting" || stop == "waiting_user" || stop == "waiting_external" {
        PlanState::Waiting
    } else if matches!(
        stop,
        "halted" | "cancelled" | "error" | "failed" | "interrupted" | "busy"
    ) || !all_closed
    {
        PlanState::Stopped
    } else {
        PlanState::Completed
    };
    if plan.meta.state == next {
        return None;
    }
    plan.meta.state = next;
    if matches!(next, PlanState::Completed | PlanState::Stopped) {
        plan.meta.finished_ms = Some(nyx_core::now_ms());
    }
    plan.meta.bump();
    let out = plan.clone();
    let _ = persist_sidecar(session, &file);
    crate::tasks::mark_changed(session);
    Some(out)
}

fn plan_has_open_rows(plan: &StoredPlan) -> bool {
    plan.todos.iter().any(|t| {
        !matches!(
            State::parse(&t.status),
            Some(State::Completed | State::Cancelled)
        )
    })
}

/// Attach a continuation run to an unfinished user plan, or retire an
/// unrelated previous user plan from Chat.
pub fn prepare_user_turn(session: &str, continuation: bool) -> Result<(), String> {
    if session.is_empty() {
        return Ok(());
    }
    let ctx = run_ctx_for(session);
    if ctx.origin != PlanOrigin::User {
        // Nyx runs never adopt or retire the user's plan.
        return Ok(());
    }
    let mut file = load_sidecar(session);
    let mut changed = false;
    for plan in &mut file.plans {
        if plan.meta.origin != PlanOrigin::User {
            continue;
        }
        match plan.meta.state {
            PlanState::Active | PlanState::Waiting if continuation => {
                plan.meta.active_run_id = ctx.run_id.clone();
                plan.meta.bump();
                changed = true;
            }
            // A normal stop left open rows as Stopped; "continue" reattaches
            // that unfinished plan instead of retiring it.
            PlanState::Stopped if continuation && plan_has_open_rows(plan) => {
                plan.meta.state = PlanState::Active;
                plan.meta.active_run_id = ctx.run_id.clone();
                plan.meta.finished_ms = None;
                plan.meta.bump();
                changed = true;
            }
            PlanState::Active | PlanState::Waiting if !continuation => {
                plan.meta.state = PlanState::Retired;
                plan.meta.finished_ms = Some(nyx_core::now_ms());
                plan.meta.bump();
                changed = true;
            }
            PlanState::Completed | PlanState::Stopped => {
                // Finished plans (including Stopped on a non-continue turn)
                // leave Chat; never revive Completed.
                plan.meta.state = PlanState::Retired;
                plan.meta.bump();
                changed = true;
            }
            _ => {}
        }
    }
    if changed {
        persist_sidecar(session, &file)?;
    }
    Ok(())
}

const STEP_FINDING_CAP: usize = 12;
const STEP_FINDING_CHARS: usize = 160;

fn is_session_tool(name: &str) -> bool {
    matches!(name, "todo_write" | "ask_user_question" | "report_findings")
}

/// Action kind recorded for run evidence and required to complete a plan step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EvidenceKind {
    ReadSearch,
    CreateWrite,
    TestBuild,
    ConnectorUpdate,
    UserConfirmation,
    TextOnly,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EvidenceRecord {
    seq: u64,
    step_id: Option<String>,
    tool: String,
    target: String,
    kind: EvidenceKind,
    ok: bool,
    meaningful: bool,
    consumed_by: Option<String>,
}

#[derive(Debug, Default)]
struct RunEvidence {
    next_seq: u64,
    latest_write_seq: u64,
    records: Vec<EvidenceRecord>,
    /// A project chat's rules apply ([`code_evidence`]).
    project: bool,
    batch: code_evidence::Batch,
}

impl RunEvidence {
    fn reset(&mut self) {
        self.next_seq = 0;
        self.latest_write_seq = 0;
        self.records.clear();
    }

    fn record(
        &mut self,
        tool: &str,
        arguments: &str,
        step_id: Option<String>,
        ok: bool,
        output: &str,
    ) {
        let kind = classify_tool_evidence(tool, arguments);
        let meaningful = if kind == EvidenceKind::ReadSearch {
            read_result_is_meaningful(output)
        } else {
            true
        };
        self.next_seq = self.next_seq.saturating_add(1);
        let seq = self.next_seq;
        if ok && kind == EvidenceKind::CreateWrite {
            self.latest_write_seq = seq;
        }
        let target = extract_target(tool, arguments);
        self.records.push(EvidenceRecord {
            seq,
            step_id,
            tool: tool.to_string(),
            target,
            kind,
            ok,
            meaningful,
            consumed_by: None,
        });
    }

    fn record_user_confirmation(&mut self, step_id: &str) {
        self.next_seq = self.next_seq.saturating_add(1);
        self.records.push(EvidenceRecord {
            seq: self.next_seq,
            step_id: Some(step_id.to_string()),
            tool: "user".into(),
            target: step_id.to_string(),
            kind: EvidenceKind::UserConfirmation,
            ok: true,
            meaningful: true,
            consumed_by: Some(step_id.to_string()),
        });
    }

    fn record_helper_completion(&mut self, step_id: &str, worker: &str) {
        self.next_seq = self.next_seq.saturating_add(1);
        self.records.push(EvidenceRecord {
            seq: self.next_seq,
            step_id: Some(step_id.to_string()),
            tool: format!("helper:{worker}"),
            target: step_id.to_string(),
            kind: EvidenceKind::Other,
            ok: true,
            meaningful: true,
            consumed_by: Some(step_id.to_string()),
        });
    }
}

fn run_evidence_map() -> &'static Mutex<HashMap<String, RunEvidence>> {
    static MAP: OnceLock<Mutex<HashMap<String, RunEvidence>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Start a fresh run evidence buffer for `session` at the start of a new turn.
/// Previously validated completed steps in the saved plan remain completed on
/// continue-runs until explicitly reopened or modified.
pub(crate) fn begin_run_evidence(session: &str) {
    if session.is_empty() {
        return;
    }
    let mut map = run_evidence_map()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    map.entry(session.to_string()).or_default().reset();
}

/// Record explicit user confirmation evidence for a manual checkbox toggle.
fn record_user_confirmation(session: &str, step_id: &str) {
    if session.is_empty() {
        return;
    }
    let mut map = run_evidence_map()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    map.entry(session.to_string())
        .or_default()
        .record_user_confirmation(step_id);
}

/// Record a passing check the app ran, or a helper's acceptance command,
/// as the same evidence a test command of the model's own leaves.
pub(crate) fn record_check(session: &str, tool: &str, command: &str) {
    if session.is_empty() || self_update::active(session) {
        return;
    }
    let mut map = run_evidence_map()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let ev = map.entry(session.to_string()).or_default();
    ev.next_seq = ev.next_seq.saturating_add(1);
    ev.records.push(EvidenceRecord {
        seq: ev.next_seq,
        step_id: None,
        tool: tool.to_string(),
        target: command.trim().to_string(),
        kind: EvidenceKind::TestBuild,
        ok: true,
        meaningful: true,
        consumed_by: None,
    });
}

/// Record helper completion evidence for a verified work-order row.
pub(crate) fn record_helper_completion(session: &str, step_id: &str, worker: &str) {
    if session.is_empty() {
        return;
    }
    let mut map = run_evidence_map()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    map.entry(session.to_string())
        .or_default()
        .record_helper_completion(step_id, worker);
}

/// Current open step `(id, content)`: the active `in_progress` row, or the
/// first `pending` row when none is active.
pub(crate) fn current_open_step(session: &str) -> Option<(String, String)> {
    if session.is_empty() {
        return None;
    }
    let rows = todos_for(session);
    rows.iter()
        .find(|r| r.status == "in_progress")
        .or_else(|| rows.iter().find(|r| r.status == "pending"))
        .map(|r| (r.id.clone(), r.content.clone()))
}

fn read_result_is_meaningful(output: &str) -> bool {
    let trimmed = output.trim();
    if trimmed.is_empty() || trimmed == "[]" || trimmed == "{}" {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    !(low == "no results"
        || low == "no results found"
        || low == "0 results"
        || low == "no matching mcp tools"
        || low.starts_with("no matching ")
        || low.starts_with("no deferred tools matched")
        || low.starts_with("no files found")
        || low.starts_with("no matches"))
}

fn extract_target(tool: &str, arguments: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(arguments) else {
        return String::new();
    };
    if tool == "use_tool" {
        if let Some(name) = v.get("name").and_then(Value::as_str) {
            return name.trim().to_string();
        }
    }
    for key in [
        "file_path",
        "target_file",
        "path",
        "id",
        "page_id",
        "url",
        "query",
        "command",
        "pattern",
    ] {
        if let Some(val) = v.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(80).collect();
            }
        }
    }
    String::new()
}

fn is_shell_test_or_build(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    let patterns = [
        "cargo test",
        "cargo check",
        "cargo build",
        "cargo clippy",
        "cargo nextest",
        "npm test",
        "npm run test",
        "npm run build",
        "npm run lint",
        "pnpm test",
        "pnpm build",
        "yarn test",
        "vitest",
        "jest",
        "pytest",
        "go test",
        "go build",
        "tsc ",
        "eslint",
        "ruff",
        "make test",
        "make build",
    ];
    patterns.iter().any(|p| low.contains(p))
}

fn is_shell_create_or_write(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    crate::file_checkpoint::changes_files(cmd)
        || low.contains("mkdir ")
        || low.contains("touch ")
        || low.contains("git init")
        || low.contains("cargo new")
        || low.contains("cargo init")
        || low.contains("npm init")
        || low.contains("cp ")
        || low.contains("mv ")
}

fn classify_tool_evidence(tool: &str, arguments: &str) -> EvidenceKind {
    if is_session_tool(tool) {
        return EvidenceKind::Other;
    }
    if crate::tools::file_ops::is_file_change(tool) {
        return EvidenceKind::CreateWrite;
    }
    if let Some(mcp) = crate::mcp::classify_call(tool, arguments) {
        return if mcp.read_only {
            EvidenceKind::ReadSearch
        } else {
            EvidenceKind::ConnectorUpdate
        };
    }
    let lower_tool = tool.to_ascii_lowercase();
    if tool == "use_tool" {
        if let Ok(v) = serde_json::from_str::<Value>(arguments) {
            if let Some(target) = v.get("name").and_then(Value::as_str) {
                let lt = target.to_ascii_lowercase();
                if lt.contains("update")
                    || lt.contains("create")
                    || lt.contains("edit")
                    || lt.contains("write")
                    || lt.contains("delete")
                    || lt.contains("comment")
                    || lt.contains("post")
                    || lt.contains("patch")
                {
                    return EvidenceKind::ConnectorUpdate;
                }
                if lt.contains("fetch")
                    || lt.contains("get")
                    || lt.contains("search")
                    || lt.contains("query")
                    || lt.contains("list")
                    || lt.contains("read")
                {
                    return EvidenceKind::ReadSearch;
                }
            }
        }
    }
    if lower_tool.contains("notion")
        && (lower_tool.contains("update")
            || lower_tool.contains("create")
            || lower_tool.contains("comment")
            || lower_tool.contains("move")
            || lower_tool.contains("delete"))
    {
        return EvidenceKind::ConnectorUpdate;
    }
    if lower_tool.contains("notion")
        || matches!(
            tool,
            "read_file"
                | "list_dir"
                | "grep"
                | "glob"
                | "lsp"
                | "repo_map"
                | "code_explore"
                | "board_cards"
                | "web_search"
                | "web_fetch"
                | "recall_memory"
                | "session_search"
                | "pulse_read"
                | "scheduler_list"
                | "tool_search"
                | "search_tool"
                | "local_ai_status"
                | "models_check"
                | "mods_search"
                | "mods_detail"
                | "mods_installed"
        )
    {
        return EvidenceKind::ReadSearch;
    }
    if tool == "run_terminal_command" {
        let cmd = serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|v| v.get("command").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        if is_shell_test_or_build(&cmd) {
            return EvidenceKind::TestBuild;
        }
        if is_shell_create_or_write(&cmd) {
            return EvidenceKind::CreateWrite;
        }
        if crate::perm::shell_is_readonly(&cmd) {
            return EvidenceKind::ReadSearch;
        }
        return EvidenceKind::Other;
    }
    if tool == "spawn_subagent" || tool == "merge_work" {
        return EvidenceKind::CreateWrite;
    }
    EvidenceKind::Other
}

fn has_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w == needle)
}

fn infer_required_kind(item: &TodoItem) -> EvidenceKind {
    if let Some(kind) = item.kind.as_deref() {
        match kind.trim().to_ascii_lowercase().as_str() {
            "read" | "search" => return EvidenceKind::ReadSearch,
            "write" | "create" | "implement" => return EvidenceKind::CreateWrite,
            "test" | "build" | "verify" => return EvidenceKind::TestBuild,
            "update" | "connector" => return EvidenceKind::ConnectorUpdate,
            "text" | "reasoning" | "summary" => return EvidenceKind::TextOnly,
            "any" | "other" => return EvidenceKind::Other,
            _ => {}
        }
    }
    let text =
        format!("{} {}", item.content, item.how.as_deref().unwrap_or("")).to_ascii_lowercase();
    let has_any = |words: &[&str]| words.iter().any(|w| has_word(&text, w));
    let is_external_target = has_any(&[
        "notion", "card", "issue", "pr", "board", "ticket", "comment", "slack", "email", "github",
        "jira", "linear",
    ]);
    let is_update_verb = has_any(&[
        "update", "post", "comment", "close", "sync", "notify", "send", "reply", "mark", "submit",
        "results",
    ]);
    if is_external_target
        && is_update_verb
        && !has_any(&["read", "fetch", "find", "search", "query", "get", "inspect"])
    {
        return EvidenceKind::ConnectorUpdate;
    }
    if has_any(&[
        "test",
        "tests",
        "build",
        "lint",
        "clippy",
        "compile",
        "typecheck",
        "pytest",
        "vitest",
        "verify",
    ]) {
        return EvidenceKind::TestBuild;
    }
    if has_any(&[
        "create",
        "implement",
        "write",
        "edit",
        "patch",
        "fix",
        "add",
        "refactor",
        "scaffold",
        "generate",
        "complete",
        "wire",
        "setup",
        "init",
        "repo",
        "repository",
        "folder",
        "directory",
        "file",
        "files",
        "code",
        "coding",
        "component",
        "endpoint",
        "handler",
        "feature",
    ]) && !(has_any(&[
        "read", "fetch", "find", "search", "query", "locate", "inspect", "list", "open",
    ]) && !has_any(&[
        "create",
        "implement",
        "write",
        "edit",
        "patch",
        "fix",
        "add",
        "refactor",
        "scaffold",
        "complete",
        "wire",
    ])) {
        return EvidenceKind::CreateWrite;
    }
    if has_any(&[
        "read", "fetch", "find", "search", "query", "locate", "inspect", "list", "open", "lookup",
        "check", "review",
    ]) {
        return EvidenceKind::ReadSearch;
    }
    if has_any(&[
        "plan",
        "summarize",
        "summary",
        "explain",
        "answer",
        "outline",
        "draft",
        "decide",
        "reason",
        "compare",
        "respond",
        "final",
    ]) {
        return EvidenceKind::TextOnly;
    }
    EvidenceKind::Other
}

fn missing_work_reason(kind: EvidenceKind) -> &'static str {
    match kind {
        EvidenceKind::ReadSearch => "no matching read or search result was recorded",
        EvidenceKind::CreateWrite => "no project files have been created or written",
        EvidenceKind::TestBuild => "no successful test or build run passed after the latest change",
        EvidenceKind::ConnectorUpdate => "no successful external update call was recorded",
        EvidenceKind::TextOnly => "no output or finding exists for this step yet",
        EvidenceKind::UserConfirmation => "waiting for user confirmation",
        EvidenceKind::Other => "no successful matching tool evidence was recorded",
    }
}

struct RejectedStep {
    id: String,
    content: String,
    reason: String,
}

fn evidence_matches_step(rec: &EvidenceRecord, candidate: &TodoItem) -> bool {
    let step_text = format!(
        "{} {}",
        candidate.content,
        candidate.how.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    let target = rec.target.trim().to_ascii_lowercase();
    if !target.is_empty() {
        let base = std::path::Path::new(&target)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(target.as_str());
        return (base.len() >= 3 && step_text.contains(base))
            || (target.len() >= 3 && step_text.contains(&target));
    }
    let tool = rec.tool.trim().to_ascii_lowercase();
    let spaced = tool.replace(['_', '-'], " ");
    (tool.len() >= 4 && step_text.contains(&tool))
        || (spaced.len() >= 4 && step_text.contains(&spaced))
}

/// Single backend completion check used by `todo_write`, replay, helper
/// completion, and finalization.
fn validate_completion(
    prior: Option<&TodoItem>,
    candidate: &TodoItem,
    is_new_plan: bool,
    evidence: &mut RunEvidence,
    allow_text_delivery: bool,
) -> Result<String, String> {
    if prior.is_some_and(|p| p.status == "completed") {
        return Ok(prior
            .and_then(|p| p.evidence.clone())
            .unwrap_or_else(|| "preserved".into()));
    }
    if candidate
        .verification
        .as_ref()
        .is_some_and(|v| v.verdict == "pass")
    {
        return Ok("helper:pass".into());
    }
    let required = code_evidence::required(candidate, evidence.project);
    if required == EvidenceKind::TextOnly {
        let has_output = allow_text_delivery
            || !candidate.findings.is_empty()
            || !candidate.decisions.is_empty();
        if has_output
            && !(is_new_plan && candidate.findings.is_empty() && candidate.decisions.is_empty())
        {
            return Ok("text".into());
        }
        return Err(missing_work_reason(required).into());
    }
    let step_id = candidate.id.as_str();
    let single_use = required != EvidenceKind::Other;
    let lock_read = !(is_new_plan && required == EvidenceKind::Other);
    let matches_kind = |rec: &EvidenceRecord| -> bool {
        if !rec.ok
            || ((single_use
                || rec.step_id.is_some()
                || (lock_read && rec.kind == EvidenceKind::ReadSearch))
                && rec.consumed_by.is_some())
        {
            return false;
        }
        match required {
            EvidenceKind::ReadSearch => rec.kind == EvidenceKind::ReadSearch && rec.meaningful,
            EvidenceKind::CreateWrite => rec.kind == EvidenceKind::CreateWrite,
            EvidenceKind::TestBuild => {
                rec.kind == EvidenceKind::TestBuild && rec.seq >= evidence.latest_write_seq
            }
            EvidenceKind::ConnectorUpdate => rec.kind == EvidenceKind::ConnectorUpdate,
            EvidenceKind::UserConfirmation => rec.kind == EvidenceKind::UserConfirmation,
            EvidenceKind::TextOnly => false,
            EvidenceKind::Other => true,
        }
    };
    let ordered = evidence.project;
    let pick = if ordered {
        let pick = code_evidence::pick(evidence, required, matches_kind);
        let seq = pick.map(|i| evidence.records[i].seq);
        evidence.batch.closed(required, seq);
        pick
    } else {
        None
    };
    let pick = if ordered {
        pick
    } else {
        evidence
            .records
            .iter()
            .position(|r| {
                r.step_id.as_deref() == Some(step_id)
                    && matches_kind(r)
                    && evidence_matches_step(r, candidate)
            })
            .or_else(|| {
                evidence
                    .records
                    .iter()
                    .position(|r| r.step_id.as_deref() == Some(step_id) && matches_kind(r))
            })
            .or_else(|| {
                evidence.records.iter().position(|r| {
                    if r.step_id.is_some() || !matches_kind(r) {
                        return false;
                    }
                    if r.kind == EvidenceKind::ReadSearch || required == EvidenceKind::ReadSearch {
                        if r.seq < evidence.latest_write_seq {
                            return false;
                        }
                        if is_new_plan {
                            return required != EvidenceKind::ReadSearch
                                || evidence_matches_step(r, candidate);
                        }
                        return prior.is_some_and(|p| p.status == "in_progress")
                            && evidence_matches_step(r, candidate);
                    }
                    true
                })
            })
            .or_else(|| {
                evidence.records.iter().position(|r| {
                    r.step_id.is_some()
                        && r.consumed_by.is_none()
                        && matches_kind(r)
                        && evidence_matches_step(r, candidate)
                })
            })
    };
    if let Some(idx) = pick {
        let rec = &mut evidence.records[idx];
        if single_use
            || rec.step_id.is_some()
            || (lock_read && rec.kind == EvidenceKind::ReadSearch)
        {
            rec.consumed_by = Some(candidate.id.clone());
        }
        let proof = if rec.target.is_empty() {
            rec.tool.clone()
        } else {
            format!("{}: {}", rec.tool, rec.target)
        };
        return Ok(proof);
    }
    Err(missing_work_reason(required).into())
}

/// Complete a final-answer text-only step when a genuine `EndTurn` reply is
/// delivered. Never completes action steps (read/write/test/update).
pub(crate) fn complete_final_text_step(
    session: &str,
    final_reply: &str,
    on_event: &mut dyn FnMut(LoopEvent),
) -> bool {
    if session.is_empty() || final_reply.trim().is_empty() || self_update::active(session) {
        return false;
    }
    let mut rows = todos_for(session);
    let open_indices: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r.status.as_str(), "pending" | "in_progress"))
        .map(|(i, _)| i)
        .collect();
    if open_indices.len() != 1 {
        return false;
    }
    let idx = open_indices[0];
    if infer_required_kind(&rows[idx]) != EvidenceKind::TextOnly {
        return false;
    }
    let mut map = run_evidence_map()
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    let ev = map.entry(session.to_string()).or_default();
    let candidate = rows[idx].clone();
    match validate_completion(Some(&candidate), &candidate, false, ev, true) {
        Ok(proof) => {
            rows[idx].status = "completed".into();
            rows[idx].evidence = Some(proof);
            drop(map);
            if let Ok(plan) = store_todos(session, &rows) {
                emit_todos(on_event, &plan);
            }
            true
        }
        Err(_) => false,
    }
}

/// When a user steer redirects work (for example creating something that was
/// missing or redoing a step), reopen only the affected completed step(s)
/// without disturbing unrelated completed reads.
pub(crate) fn reopen_steps_for_steer(session: &str, steer_text: &str) -> bool {
    if session.is_empty() || self_update::active(session) {
        return false;
    }
    let low = steer_text.to_ascii_lowercase();
    let redirects = [
        "create ",
        "make ",
        "build ",
        "redo",
        "retry",
        "re-do",
        "instead",
        "actually",
        "fix ",
        "update ",
        "write ",
        "no test repo",
        "missing",
        "wrong",
        "start over",
    ]
    .iter()
    .any(|kw| low.contains(kw));
    if !redirects {
        return false;
    }
    let steer_words: Vec<&str> = low
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| {
            w.len() >= 4
                && !matches!(
                    *w,
                    "just"
                        | "that"
                        | "this"
                        | "with"
                        | "from"
                        | "have"
                        | "theres"
                        | "there"
                        | "into"
                        | "make"
                )
        })
        .collect();
    if steer_words.is_empty() {
        return false;
    }
    let mut rows = todos_for(session);
    let mut changed = false;
    let mut any_active = rows.iter().any(|r| r.status == "in_progress");
    for row in &mut rows {
        if row.status != "completed" {
            continue;
        }
        let kind = code_evidence::required(row, code_evidence::scoped(session));
        if kind == EvidenceKind::ReadSearch {
            continue;
        }
        let row_low =
            format!("{} {}", row.content, row.how.as_deref().unwrap_or("")).to_ascii_lowercase();
        let hits = steer_words.iter().any(|w| row_low.contains(*w))
            || (low.contains("create") && kind == EvidenceKind::CreateWrite)
            || (low.contains("test") && kind == EvidenceKind::TestBuild);
        if hits {
            row.status = if !any_active {
                any_active = true;
                "in_progress".to_string()
            } else {
                "pending".to_string()
            };
            row.evidence = None;
            changed = true;
        }
    }
    if changed {
        let _ = store_todos(session, &rows);
    }
    changed
}

fn finding_line(name: &str, failed: bool, output: &str) -> String {
    let mark = if failed { "failed" } else { "ok" };
    let head = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let clipped: String = head.chars().take(STEP_FINDING_CHARS).collect();
    if clipped.is_empty() {
        format!("{name} ({mark})")
    } else {
        format!("{name} ({mark}): {clipped}")
    }
}

/// Record one finished tool on the row that is `in_progress` right now (as a
/// finding note) and into the run's structured evidence ledger. Does NOT
/// automatically complete the step.
pub(crate) fn note_tool_on_active_step(
    session: &str,
    name: &str,
    arguments: &str,
    failed: bool,
    output: &str,
) {
    if session.is_empty()
        || is_session_tool(name)
        || self_update::active(session)
        || crate::checkpoint::topic_switch(session)
    {
        return;
    }
    let mut rows = todos_for(session);
    let step_id = rows
        .iter()
        .find(|row| row.status == "in_progress")
        .or_else(|| rows.iter().find(|row| row.status == "pending"))
        .map(|row| row.id.clone());
    {
        let mut map = run_evidence_map()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        map.entry(session.to_string()).or_default().record(
            name,
            arguments,
            step_id.clone(),
            !failed,
            output,
        );
    }
    let Some(row) = rows.iter_mut().find(|row| row.status == "in_progress") else {
        return;
    };
    let line = finding_line(name, failed, output);
    if !row.findings.iter().any(|found| found == &line) {
        if row.findings.len() >= STEP_FINDING_CAP {
            row.findings.remove(0);
        }
        row.findings.push(line);
        let _ = store_todos(session, &rows);
    }
}

/// Change `session`'s rows in place; `edit` returns whether it changed any.
/// Stores and persists only a change.
pub(crate) fn update_todos(session: &str, edit: impl FnOnce(&mut Vec<TodoItem>) -> bool) {
    let mut rows = todos_for(session);
    if edit(&mut rows) {
        let _ = store_todos(session, &rows);
    }
}

/// Flip the status of todo row `index` for `session` and persist it.
/// Explicit user checkbox toggles record `UserConfirmation` evidence.
pub fn set_todo_status(session: &str, index: usize, status: &str) -> Result<Vec<TodoItem>, String> {
    let Some(state) = State::parse(status) else {
        return Err(format!("unknown todo status `{status}`"));
    };
    let status = state.as_str();
    if session.trim().is_empty() {
        return Err("conversation id is required".into());
    }
    let mut rows = todos_for(session);
    let Some(row) = rows.get_mut(index) else {
        return Err("that to-do item is gone".into());
    };
    if row.status != status {
        row.status = status.to_string();
        if status == "completed" {
            let id = row.id.clone();
            row.evidence = Some("user".into());
            record_user_confirmation(session, &id);
        } else {
            row.evidence = None;
        }
        store_todos(session, &rows)?;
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
        if crate::ledger::state_of(row).is_some_and(State::is_open) {
            row.status = State::Cancelled.as_str().to_string();
            changed = true;
        }
    }
    if changed {
        let _ = store_todos(session, &rows);
    }
    rows
}

/// Seed todo items from a matched workflow template, storing step titles and
/// recording the workflow id in `source` and `done_when` in `how`.
pub fn seed_from_workflow(template: &nyx_core::workflow::Template) -> Vec<TodoItem> {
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
            ..TodoItem::default()
        })
        .collect()
}

/// Find a workflow template whose id or name matches `ask` (case-insensitive).
pub fn match_workflow(config_dir: &Path, ask: &str) -> Option<nyx_core::workflow::Template> {
    let lower = ask.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let (loaded, _) = crate::workflow_store::load(config_dir);
    let templates: Vec<nyx_core::workflow::Template> = if loaded.is_empty() {
        nyx_core::workflow::builtins()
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
    template: &nyx_core::workflow::Template,
    on_event: Option<&mut dyn FnMut(LoopEvent)>,
) -> Vec<TodoItem> {
    if plan_run::no_playbook_todos(session) {
        return Vec::new();
    }
    let items = seed_from_workflow(template);
    if !session.is_empty() && !items.is_empty() {
        if let Ok(plan) = store_todos(session, &items) {
            if let Some(cb) = on_event {
                emit_todos(cb, &plan);
            }
            return items;
        }
    }
    if let Some(cb) = on_event {
        if let Ok(plan) = store_todos(session, &items) {
            emit_todos(cb, &plan);
        }
    }
    items
}

/// Seed todo items from a workboard card's steps, promoting the first pending step to
/// `in_progress` if no step is already marked `Doing`.
pub fn seed_from_card(card: &nyx_core::BoardCard) -> Vec<TodoItem> {
    use nyx_core::StepStatus;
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
                ..TodoItem::default()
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
pub fn seed_session_from_card(session: &str, card: &nyx_core::BoardCard) -> Vec<TodoItem> {
    if session.is_empty() || card.steps.is_empty() {
        return Vec::new();
    }
    let existing = todos_for(session);
    if !existing.is_empty() {
        return existing;
    }
    let items = seed_from_card(card);
    let _ = store_todos(session, &items);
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
            .map(str::trim)
            .filter(|status| !status.is_empty())
            .unwrap_or("pending");
        let Some(state) = State::parse(status) else {
            return Err(format!("unknown todo status `{status}`"));
        };
        let text = |key: &str| {
            row.get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let list = |key: &str| {
            row.get(key).and_then(|v| v.as_array()).map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str())
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
        };
        let findings = list("findings");
        let decisions = list("decisions");
        next.push((
            TodoItem {
                id,
                content,
                status: state.as_str().to_string(),
                how: text("how"),
                source: text("source"),
                kind: text("kind"),
                findings: findings.clone().unwrap_or_default(),
                decisions: decisions.clone().unwrap_or_default(),
                ..TodoItem::default()
            },
            had_content,
            findings.is_some(),
            decisions.is_some(),
        ));
    }
    let before = std::mem::take(todos);
    if merge {
        *todos = before.clone();
    }
    for (mut row, had_content, set_findings, set_decisions) in next {
        let prior = before.iter().find(|todo| todo.id == row.id);
        if let Some(prior) = prior {
            row.order = prior.order.clone();
            row.worker = prior.worker.clone();
            row.model = prior.model.clone();
            row.rung = prior.rung;
            row.verification = prior.verification.clone();
            if row.kind.is_none() {
                row.kind = prior.kind.clone();
            }
            if prior.status == "completed" && row.status == "completed" {
                row.evidence = prior.evidence.clone();
            }
            if !set_findings {
                row.findings = prior.findings.clone();
            }
            if !set_decisions {
                row.decisions = prior.decisions.clone();
            }
            if merge {
                if !had_content {
                    row.content = prior.content.clone();
                }
                if row.how.is_none() {
                    row.how = prior.how.clone();
                }
                if row.source.is_none() {
                    row.source = prior.source.clone();
                }
            }
        }
        match todos.iter_mut().find(|todo| todo.id == row.id) {
            Some(existing) => *existing = row,
            None => todos.push(row),
        }
    }
    if !merge {
        for kept in before.into_iter().filter(|r| r.worker.is_some()) {
            if !todos.iter().any(|todo| todo.id == kept.id) {
                todos.push(kept);
            }
        }
    }
    Ok(())
}

fn apply_todos_validated(
    todos: &mut Vec<TodoItem>,
    value: &Value,
    evidence: &mut RunEvidence,
    allow_text_delivery: bool,
) -> Result<Vec<RejectedStep>, String> {
    let before = todos.clone();
    let merge = value
        .get("merge")
        .and_then(|flag| flag.as_bool())
        .unwrap_or(false);
    let is_new_plan = !merge && before.is_empty();
    apply_todos(todos, value)?;
    let mut rejected = Vec::new();
    if evidence.project {
        evidence.batch = code_evidence::Batch::of(todos, &before);
    }
    for at in code_evidence::order(todos, evidence.project) {
        let row = &mut todos[at];
        if row.status != "completed" {
            if row.status != "in_progress" {
                row.evidence = None;
            }
            continue;
        }
        let prior = before.iter().find(|p| p.id == row.id);
        match validate_completion(prior, row, is_new_plan, evidence, allow_text_delivery) {
            Ok(proof) => {
                row.evidence = Some(proof);
            }
            Err(reason) => {
                row.status = if prior.is_some_and(|p| p.status == "in_progress") {
                    "in_progress".to_string()
                } else {
                    "pending".to_string()
                };
                row.evidence = None;
                rejected.push(RejectedStep {
                    id: row.id.clone(),
                    content: row.content.clone(),
                    reason,
                });
            }
        }
    }
    evidence.batch = code_evidence::Batch::default();
    if !rejected.is_empty() && !todos.iter().any(|r| r.status == "in_progress") {
        if let Some(row) = todos.iter_mut().find(|r| r.status == "pending") {
            row.status = "in_progress".to_string();
        }
    }
    Ok(rejected)
}

pub(crate) fn report_findings(arguments: &str, on_event: &mut dyn FnMut(LoopEvent)) -> ToolOutput {
    let card = serde_json::from_str::<Value>(arguments)
        .map_err(|_| "report_findings arguments must be a JSON object".to_string())
        .and_then(|value| nyx_core::findings::Findings::from_json_dropping(&value));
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

    /// What the loop gives back for the plan tools, which no longer exist.
    const UNKNOWN_ENTER: &str = "unknown tool `enter_plan_mode`";
    const UNKNOWN_EXIT: &str = "unknown tool `exit_plan_mode`";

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
            plan: crate::plan_run::PlanRunCtx::user(PlanTrigger::Composer),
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
        let note = dir.join("note.txt");
        std::fs::write(&note, "hello\n").unwrap();
        let first = json!({
            "merge": false,
            "todos": [
                {"id": "a", "content": "open", "status": "pending"},
                {"id": "b", "content": "read note", "status": "in_progress"},
                {"id": "c", "content": "done", "status": "completed", "kind": "text", "findings": ["noted"]}
            ]
        })
        .to_string();
        let read_args = json!({"target_file": note.to_string_lossy()}).to_string();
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
                call("1b", "read_file", &read_args),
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
            rows[1].content, "read note",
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
        let cancel = CancelToken::new();
        let dup = try_run(SessionCall {
            name: "todo_write",
            arguments: r#"{"todos":[{"id":"a","content":"x","status":"pending"},{"id":"a","content":"y","status":"pending"}]}"#,
            session: &session,
            attended: true,
            cancel: &cancel,
            halted: &|| false,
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
        let cancel = CancelToken::new();
        let mut events = Vec::new();
        let questions = r#"{"questions":[{"question":"Ship it?","header":"Ship","options":[{"label":"Yes","description":"do it"},{"label":"No","description":"stop"}]}]}"#;
        let denied = try_run(SessionCall {
            name: "ask_user_question",
            arguments: questions,
            session: &session,
            attended: false,
            cancel: &cancel,
            halted: &|| false,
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

    /// Counts the cards a turn shows.
    fn elicits(seen: &mut usize) -> impl FnMut(LoopEvent) + '_ {
        move |ev| {
            if matches!(ev, LoopEvent::Elicit(_)) {
                *seen += 1;
            }
        }
    }

    /// The plan tools are gone: a call to either is an unknown tool, and the
    /// turn goes on writing with no card.
    #[test]
    fn a_plan_goes_on_in_the_same_turn_with_no_card() {
        let dir = scratch("planreply");
        let session = sid("planreply");
        let mut cards = 0;
        let (_out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "exit_plan_mode", r#"{"plan":"1. a\n2. b"}"#),
                call("3", "write", r#"{"path":"early.txt","content":"yes"}"#),
            ],
            &mut elicits(&mut cards),
        );
        let text = outputs(&history);
        assert!(text.contains(UNKNOWN_ENTER), "{text}");
        assert!(text.contains(UNKNOWN_EXIT), "{text}");
        assert!(!text.contains("Plan recorded"), "{text}");
        assert!(!text.contains(READ_ONLY_PHASE), "{text}");
        assert_eq!(cards, 0);
        assert_eq!(
            std::fs::read_to_string(dir.join("early.txt")).unwrap(),
            "yes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Multi-step work with a connector card: todo rows, a read of the card,
    /// then the build, all in one turn with no card.
    #[test]
    fn a_plan_reads_a_connector_card_then_builds_with_no_card() {
        let _tools = crate::mcp::install_test_listing(
            "notion",
            &json!({"tools": [
                {"name": "notion-search", "inputSchema": {"type": "object"},
                 "annotations": {"readOnlyHint": true}},
                {"name": "notion-create-pages", "inputSchema": {"type": "object"},
                 "annotations": {"readOnlyHint": false}}
            ]}),
        );
        let dir = scratch("plancard");
        let session = sid("plancard");
        let mut cards = 0;
        let rows = r#"{"todos":[{"id":"task-1","content":"Read card 0.001","status":"in_progress"},{"id":"task-2","content":"Build it","status":"pending"}]}"#;
        let (_out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "todo_write", rows),
                call("2", "notion__notion-search", r#"{"query":"0.001"}"#),
                call("3", "write", r#"{"path":"built.txt","content":"yes"}"#),
            ],
            &mut elicits(&mut cards),
        );
        let text = outputs(&history);
        assert!(
            text.contains("[in_progress] task-1: Read card 0.001\n[pending] task-2: Build it"),
            "{text}"
        );
        assert!(text.contains("test-call notion__notion-search"), "{text}");
        assert!(!text.contains(READ_ONLY_PHASE), "{text}");
        assert_eq!(cards, 0);
        assert_eq!(
            std::fs::read_to_string(dir.join("built.txt")).unwrap(),
            "yes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No tool turns a session read-only, and only the gate's own read-only
    /// session (an Ask session or a side-ask) refuses a write.
    #[test]
    fn plan_mode_is_read_only_until_the_plan_is_recorded() {
        let dir = scratch("plan");
        let session = sid("plan");
        let mut cards = 0;
        let (_out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "enter_plan_mode", "{}"),
                call("2", "write", r#"{"path":"note.txt","content":"at-once"}"#),
                call("3", "exit_plan_mode", r#"{"plan":"ship it"}"#),
            ],
            &mut elicits(&mut cards),
        );
        let text = outputs(&history);
        assert!(!text.contains(READ_ONLY_PHASE), "{text}");
        assert!(text.contains(UNKNOWN_ENTER), "{text}");
        assert!(text.contains(UNKNOWN_EXIT), "{text}");
        assert_eq!(cards, 0);
        assert_eq!(
            std::fs::read_to_string(dir.join("note.txt")).unwrap(),
            "at-once"
        );

        // The session tools no longer serve either name, attended or not.
        let cancel = CancelToken::new();
        for (name, attended) in [
            ("exit_plan_mode", false),
            ("exit_plan_mode", true),
            ("enter_plan_mode", true),
        ] {
            let served = try_run(SessionCall {
                name,
                arguments: r#"{"plan":"no"}"#,
                session: &session,
                attended,
                cancel: &cancel,
                halted: &|| false,
                on_event: &mut |_| {},
            });
            assert!(served.is_none(), "{name} attended={attended}");
        }
        let names: Vec<String> = schemas()
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(
            names,
            ["todo_write", "ask_user_question", "report_findings"]
        );

        // A session that is read-only on its own stays read-only.
        let ask_mode = sid("askmode");
        let (_out, history) = run(
            &dir,
            &ask_mode,
            chat(true, true),
            vec![call("1", "write", r#"{"path":"ask.txt","content":"no"}"#)],
            &mut |_| {},
        );
        let text = outputs(&history);
        assert!(text.contains(READ_ONLY_PHASE), "{text}");
        assert!(!dir.join("ask.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One turn in `dir` whose model calls `name` with `args`, in a lead
    /// session or not. Gives the tool outputs, the plan texts
    /// shown and the number of cards shown.
    fn plan_turn_in(
        dir: &Path,
        session: &str,
        lead: bool,
        name: &str,
        args: &str,
    ) -> (String, Vec<String>, usize) {
        crate::lead::set_lead_session(session, lead);
        let (mut plans, mut cards) = (Vec::new(), 0);
        let (_out, history) = run(
            dir,
            session,
            chat(false, true),
            vec![call("1", name, args)],
            &mut |ev: LoopEvent| match ev {
                LoopEvent::Plan(text) => plans.push(text),
                LoopEvent::Elicit(_) => cards += 1,
                _ => {}
            },
        );
        (outputs(&history), plans, cards)
    }

    /// The rows a lead turn writes.
    const LEAD_ROWS: &str =
        r#"{"todos":[{"id":"task-1","content":"Write the note","status":"pending"}]}"#;

    /// One lead turn that calls `name` with `args`. Gives the
    /// tool outputs, the plan texts shown, the cards shown and the session.
    fn lead_plan_turn(
        tag: &str,
        lead: bool,
        name: &str,
        args: &str,
    ) -> (String, Vec<String>, usize, String) {
        let dir = scratch(tag);
        let _config = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let session = sid(tag);
        let (text, plans, cards) = plan_turn_in(&dir, &session, lead, name, args);
        let _ = std::fs::remove_dir_all(&dir);
        (text, plans, cards, session)
    }

    /// No tool records a plan for the review now: a lead's todo rows and a
    /// stray exit_plan_mode call both leave the review with no plan.
    #[test]
    fn a_recorded_lead_plan_is_kept_for_the_review() {
        let dir = scratch("leadkeep");
        let _config = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let session = sid("leadkeep");
        let text = plan_turn_in(&dir, &session, true, "todo_write", LEAD_ROWS).0;
        assert!(text.contains("[pending] task-1: Write the note"), "{text}");
        assert_eq!(crate::review::plan_of(&session), None);
        let text = plan_turn_in(
            &dir,
            &session,
            true,
            "exit_plan_mode",
            r#"{"plan":"1. Draft"}"#,
        )
        .0;
        assert!(text.contains(UNKNOWN_EXIT), "{text}");
        assert_eq!(crate::review::plan_of(&session), None);
        crate::lead::set_lead_session(&session, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A lead turn reads and works its rows in the same turn: an
    /// exit_plan_mode call moves nothing, and the note already holds the steps.
    #[test]
    fn a_lead_plan_moves_the_turn_to_work() {
        let (text, plans, cards, session) =
            lead_plan_turn("leadedit", true, "exit_plan_mode", r#"{"plan":"1. Draft"}"#);
        assert!(text.contains(UNKNOWN_EXIT), "{text}");
        assert!(!text.contains("The plan is recorded"), "{text}");
        assert_eq!(plans, Vec::<String>::new());
        assert_eq!(cards, 0);
        let note = crate::lead::turn_note(&session).expect("still a lead");
        assert!(
            note.contains(
                "Write the work as todo_write rows, then work them now. Keep a list you \
                 already have and work its open rows. Read what you need in this same turn"
            ),
            "{note}"
        );
        assert!(note.contains("\n1. Call todo_write"), "{note}");
        assert!(!note.contains("exit_plan_mode"), "{note}");
        crate::lead::set_lead_session(&session, false);
    }

    /// A lead turn writes its rows with todo_write, and the tool
    /// gives the rows back.
    #[test]
    fn a_lead_plan_records_with_the_next_steps() {
        let (text, plans, cards, session) =
            lead_plan_turn("leadsame", true, "todo_write", LEAD_ROWS);
        assert_eq!(
            text.lines().next(),
            Some("[pending] task-1: Write the note"),
            "{text}"
        );
        assert_eq!(plans, Vec::<String>::new());
        assert_eq!(cards, 0);
        assert_eq!(
            todos_for(&session),
            vec![TodoItem {
                id: "task-1".into(),
                content: "Write the note".into(),
                status: "pending".into(),
                how: None,
                source: None,
                ..TodoItem::default()
            }]
        );
        crate::lead::set_lead_session(&session, false);
    }

    #[test]
    fn a_lead_plan_shows_no_card_and_waits_for_no_one() {
        let (text, plans, cards, session) =
            lead_plan_turn("leadback", true, "todo_write", LEAD_ROWS);
        assert!(!text.contains("They replied"), "{text}");
        assert!(!text.contains("User declined"), "{text}");
        assert_eq!(plans, Vec::<String>::new());
        assert_eq!(cards, 0);
        crate::lead::set_lead_session(&session, false);
    }

    /// AC-2: a lead turn that works writes its rows and runs with no plan
    /// card and no read-only phase.
    #[test]
    fn a_lead_work_turn_shows_no_plan_card() {
        let dir = scratch("leadwork");
        let _config = crate::perm::ConfigGuard::set(dir.join("cfg"));
        let session = sid("leadwork");
        crate::lead::set_lead_session(&session, true);
        let (mut plans, mut cards) = (0, 0);
        let rows = r#"{"todos":[{"id":"task-1","content":"Run the tests","status":"pending"}]}"#;
        let (_out, history) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "todo_write", rows),
                call("2", "write", r#"{"path":"work.txt","content":"yes"}"#),
            ],
            &mut |ev: LoopEvent| match ev {
                LoopEvent::Plan(_) => plans += 1,
                LoopEvent::Elicit(_) => cards += 1,
                _ => {}
            },
        );
        assert_eq!((plans, cards), (0, 0));
        assert_eq!(
            std::fs::read_to_string(dir.join("work.txt")).unwrap(),
            "yes"
        );
        let sent = history
            .iter()
            .map(crate::compact::message_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            sent.contains("Write the work as todo_write rows, then work them now."),
            "{sent}"
        );
        crate::lead::set_lead_session(&session, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Outside a lead session an exit_plan_mode call is an unknown tool too,
    /// shows no plan and makes no lead.
    #[test]
    fn a_plan_outside_a_lead_session_is_recorded_only() {
        let (text, plans, cards, session) =
            lead_plan_turn("leadoff", false, "exit_plan_mode", r#"{"plan":"1. Draft"}"#);
        assert!(text.starts_with(UNKNOWN_EXIT), "{text}");
        assert_eq!(plans, Vec::<String>::new());
        assert_eq!(cards, 0);
        assert!(!crate::lead::lead_on(&session));
    }

    /// Runs one plain text turn and gives everything the model was sent.
    fn plain_turn(tag: &str, lead: bool) -> String {
        let dir = scratch(tag);
        let session = sid(tag);
        crate::lead::set_lead_session(&session, lead);
        let (_out, history) = run(&dir, &session, chat(false, true), Vec::new(), &mut |_| {});
        crate::lead::set_lead_session(&session, false);
        let _ = std::fs::remove_dir_all(&dir);
        history
            .iter()
            .map(crate::compact::message_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_lead_turn_carries_its_note_and_other_turns_do_not() {
        let read = plain_turn("leadnoteplan", true);
        assert!(
            read.contains("You are the lead for this session."),
            "{read}"
        );
        assert!(
            read.contains("Read what you need in this same turn"),
            "{read}"
        );
        assert!(read.contains("\n1. Call todo_write"), "{read}");
        assert!(!read.contains("exit_plan_mode"), "{read}");
        assert!(!read.contains("This turn reads first"), "{read}");

        let work = plain_turn("leadnotework", true);
        assert!(
            work.contains("You are the lead for this session."),
            "{work}"
        );
        assert!(
            work.contains("Write the work as todo_write rows, then work them now."),
            "{work}"
        );
        assert!(!work.contains("approved"), "{work}");
        assert!(!work.contains("This turn reads first"), "{work}");

        let off = plain_turn("leadnoteoff", false);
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
        let read_args = json!({"target_file": sample.to_string_lossy()}).to_string();
        let write_args =
            json!({"path": dir.join("out.txt").to_string_lossy(), "content": "ok"}).to_string();
        let edit_args = json!({
            "path": sample.to_string_lossy(),
            "old_string": "8080",
            "new_string": "9090"
        })
        .to_string();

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
                pair("1", "todo_write", &init, "2", "read_file", &read_args),
                pair("3", "todo_write", &step1_done, "4", "write", &write_args),
                pair(
                    "5",
                    "todo_write",
                    &step2_done,
                    "6",
                    "search_replace",
                    &edit_args,
                ),
                call("7", "todo_write", &step3_done),
            ],
            &mut |ev| {
                if let LoopEvent::Todos { todos: items, .. } = ev {
                    snapshots.push(items);
                }
            },
        );
        assert_eq!(out.stop, crate::run::StopReason::EndTurn);
        assert!(
            snapshots.len() >= 4,
            "expected a live LoopEvent::Todos for each todo_write, got {}",
            snapshots.len()
        );
        assert_eq!(snapshots[0][0].how.as_deref(), Some("read notes.txt"));
        assert_eq!(snapshots[0][0].status, "in_progress");
        let after_first = snapshots
            .iter()
            .find(|rows| rows[0].status == "completed" && rows[1].status == "in_progress")
            .expect("step 1 completed and step 2 in progress");
        assert_eq!(after_first[0].status, "completed");
        let after_second = snapshots
            .iter()
            .find(|rows| rows[1].status == "completed" && rows[2].status == "in_progress")
            .expect("step 2 completed and step 3 in progress");
        assert_eq!(after_second[1].status, "completed");

        let final_rows = todos_for(&session);
        assert_eq!(final_rows.len(), 3);
        assert_eq!(final_rows[0].status, "completed", "{final_rows:?}");
        assert_eq!(final_rows[1].status, "completed", "{final_rows:?}");
        assert_eq!(
            final_rows[2].status, "in_progress",
            "Run unit tests must not complete from search_replace alone: {final_rows:?}"
        );
        assert_eq!(final_rows[0].how.as_deref(), Some("read notes.txt"));
        assert_eq!(final_rows[1].how.as_deref(), Some("edit src/lib.rs"));
        assert_eq!(final_rows[2].how.as_deref(), Some("cargo test --lib"));
        assert!(
            final_rows[0]
                .findings
                .iter()
                .any(|line| line.contains("read_file") && line.contains("port")),
            "step 1 should keep the read result: {:?}",
            final_rows[0].findings
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    /// The model writes the plan once and runs each step's tool. Findings are
    /// recorded on the active step without blindly auto-checking it off; only
    /// `todo_write` with matching run evidence completes each step.
    #[test]
    fn a_scripted_run_records_findings_without_blind_auto_checkoff_and_validates_todo_write() {
        let dir = scratch("step-checkoff");
        let cfg = scratch("step-checkoff-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let sample = dir.join("notes.txt");
        std::fs::write(&sample, "port = 8080\n").unwrap();
        let session = sid("step-checkoff");
        let init = json!({
            "merge": false,
            "todos": [
                {"id": "1", "content": "Inspect notes", "status": "in_progress", "how": "read notes.txt"},
                {"id": "2", "content": "Write the result", "status": "pending", "how": "write out.txt"},
                {"id": "3", "content": "Patch the port", "status": "pending", "how": "edit notes.txt"}
            ]
        })
        .to_string();
        let read_args = json!({"target_file": sample.to_string_lossy()}).to_string();
        let write_args =
            json!({"path": dir.join("out.txt").to_string_lossy(), "content": "ok"}).to_string();
        let close_one = json!({
            "merge": true,
            "todos": [
                {"id": "1", "status": "completed"},
                {"id": "2", "status": "in_progress"}
            ]
        })
        .to_string();

        let (out, _) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "todo_write", &init),
                call("2", "read_file", &read_args),
                // Trying to complete step 2 (write) after only reading step 1 must fail.
                call(
                    "3",
                    "todo_write",
                    &json!({"merge": true, "todos": [{"id": "2", "status": "completed"}]})
                        .to_string(),
                ),
                call("4", "todo_write", &close_one),
                call("5", "write", &write_args),
                TurnOutput {
                    text: "Step 1 is done; step 2 wrote out.txt and awaits explicit completion."
                        .into(),
                    ..Default::default()
                },
                TurnOutput {
                    text: "Step 1 is done; step 2 wrote out.txt and awaits explicit completion."
                        .into(),
                    ..Default::default()
                },
            ],
            &mut |_| {},
        );
        assert!(
            matches!(
                out.stop,
                crate::run::StopReason::EndTurn | crate::run::StopReason::MaxTurns
            ),
            "unexpected stop: {:?}",
            out.stop
        );
        let final_rows = todos_for(&session);
        assert_eq!(final_rows[0].status, "completed");
        assert!(final_rows[0].evidence.is_some());
        assert!(
            final_rows[0]
                .findings
                .iter()
                .any(|line| line.contains("read_file") && line.contains("port")),
            "{:?}",
            final_rows[0].findings
        );
        // Step 2 stays in_progress because write recorded findings without auto-checkoff.
        assert_eq!(final_rows[1].status, "in_progress", "{final_rows:?}");
        assert!(
            final_rows[1]
                .findings
                .iter()
                .any(|line| line.contains("write")),
            "{:?}",
            final_rows[1].findings
        );
        assert_eq!(final_rows[2].status, "pending", "{final_rows:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn a_failed_step_tool_leaves_that_step_in_progress() {
        let dir = scratch("step-fail");
        let cfg = scratch("step-fail-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("step-fail");
        let init = json!({
            "todos": [
                {"id": "1", "content": "Inspect notes", "status": "in_progress"},
                {"id": "2", "content": "Patch handler", "status": "pending"}
            ]
        })
        .to_string();
        let missing = json!({"target_file": dir.join("missing.txt").to_string_lossy()}).to_string();
        let (out, _) = run(
            &dir,
            &session,
            chat(false, true),
            vec![
                call("1", "todo_write", &init),
                call("2", "read_file", &missing),
                TurnOutput {
                    text: "The file is missing.".into(),
                    reasoning: String::new(),
                    calls: Vec::new(),
                    usage: Usage::default(),
                    ..Default::default()
                },
            ],
            &mut |_| {},
        );
        assert_eq!(out.stop, crate::run::StopReason::EndTurn);
        let rows = todos_for(&session);
        assert_eq!(rows[0].status, "in_progress", "{rows:?}");
        assert_eq!(rows[1].status, "pending", "{rows:?}");
        assert!(
            rows[0]
                .findings
                .iter()
                .any(|line| line.contains("read_file") && line.contains("failed")),
            "{:?}",
            rows[0].findings
        );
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
            if matches!(ev, LoopEvent::Todos { .. }) {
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
    fn slice1_old_history_without_how_replays_without_resurrecting_unbacked_completions() {
        let cfg = scratch("s1-replay-cfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let history = vec![
            crate::InputItem::FunctionCall {
                call_id: "fc-read".into(),
                name: "read_file".into(),
                arguments: r#"{"target_file":"app.log"}"#.into(),
            },
            crate::InputItem::FunctionCallOutput {
                call_id: "fc-read".into(),
                output: "started ok".into(),
            },
            crate::InputItem::FunctionCall {
                call_id: "fc1".into(),
                name: "todo_write".into(),
                arguments: r#"{"todos":[{"id":"1","content":"Read app.log","status":"completed"},{"id":"2","content":"Restart service","status":"pending"},{"id":"3","content":"Create repo files","status":"completed"}]}"#.into(),
            },
            crate::InputItem::FunctionCall {
                call_id: "fc2".into(),
                name: "todo_write".into(),
                arguments: r#"{"merge":true,"todos":[{"id":"2","status":"in_progress"}]}"#.into(),
            },
        ];
        let replayed = replay_todos(&history);
        assert_eq!(replayed[0].id, "1");
        assert_eq!(replayed[0].content, "Read app.log");
        assert_eq!(replayed[0].status, "completed");
        assert!(replayed[0].evidence.is_some());
        assert_eq!(replayed[1].status, "in_progress");
        // Unbacked completion in raw todo_write must never resurrect on replay.
        assert_eq!(replayed[2].id, "3");
        assert_eq!(replayed[2].status, "pending");
        assert!(replayed[2].evidence.is_none());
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
                if let LoopEvent::Todos { todos: items, .. } = ev {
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
        let mut card = nyx_core::BoardCard::new("Card Title", "", "");
        card.id = "card-seed-1".into();
        let mut s1 = nyx_core::WorkStep::new("Step A", nyx_core::StepStatus::Planned);
        s1.done_when = "Check A passes".into();
        let s2 = nyx_core::WorkStep::new("Step B", nyx_core::StepStatus::Planned);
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
        let mut other = nyx_core::BoardCard::new("Other", "", "");
        other.id = "card-other".into();
        other.steps = vec![nyx_core::WorkStep::new(
            "Different step",
            nyx_core::StepStatus::Planned,
        )];
        let preserved = seed_session_from_card(session, &other);
        assert_eq!(preserved, seeded);
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn todo_write_takes_waiting_and_failed_states_and_reads_aliases() {
        let mut rows = Vec::new();
        apply_todos(
            &mut rows,
            &json!({"todos": [
                {"id": "a", "content": "Pick a color", "status": "waiting_user"},
                {"id": "b", "content": "Wait on CI", "status": "waiting_external"},
                {"id": "c", "content": "Build", "status": "failed"},
                {"id": "d", "content": "Docs", "status": "done"},
                {"id": "e", "content": "Old", "status": "canceled"}
            ]}),
        )
        .unwrap();
        let states: Vec<&str> = rows.iter().map(|r| r.status.as_str()).collect();
        assert_eq!(
            states,
            vec![
                "waiting_user",
                "waiting_external",
                "failed",
                "completed",
                "cancelled"
            ]
        );
        assert_eq!(render_todos(&rows[..1]), "[waiting_user] a: Pick a color");
        let err = apply_todos(
            &mut rows,
            &json!({"todos": [{"id": "a", "status": "blocked"}]}),
        )
        .unwrap_err();
        assert_eq!(err, "unknown todo status `blocked`");
    }

    #[test]
    fn an_old_todo_list_loads_and_saves_unchanged() {
        let old = r#"[{"id":"a","content":"x","status":"pending"},{"id":"b","content":"y","status":"completed","how":"cargo test"}]"#;
        let rows: Vec<TodoItem> = serde_json::from_str(old).unwrap();
        assert_eq!(rows[0], {
            TodoItem {
                id: "a".into(),
                content: "x".into(),
                status: "pending".into(),
                ..TodoItem::default()
            }
        });
        assert_eq!(rows[1].how.as_deref(), Some("cargo test"));
        assert_eq!(serde_json::to_string(&rows).unwrap(), old);
    }

    #[test]
    fn a_replaced_list_keeps_helper_rows_and_their_ledger() {
        let mut rows = vec![
            TodoItem {
                id: "order-t1".into(),
                content: "Fix the parser".into(),
                status: "completed".into(),
                worker: Some("t1".into()),
                findings: vec!["Fixed parse.".into()],
                ..TodoItem::default()
            },
            TodoItem {
                id: "a".into(),
                content: "Read".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        apply_todos(
            &mut rows,
            &json!({"todos": [{"id": "b", "content": "Ship", "status": "pending", "decisions": ["Use the old API"]}]}),
        )
        .unwrap();
        let ids: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["b", "order-t1"]);
        assert_eq!(rows[0].decisions, vec!["Use the old API"]);
        apply_todos(
            &mut rows,
            &json!({"merge": true, "todos": [{"id": "order-t1", "status": "waiting_user", "findings": ["Needs a key"]}]}),
        )
        .unwrap();
        assert_eq!(rows[1].content, "Fix the parser");
        assert_eq!(rows[1].status, "waiting_user");
        assert_eq!(rows[1].worker.as_deref(), Some("t1"));
        assert_eq!(rows[1].findings, vec!["Needs a key"]);
        assert_eq!(rows[0].decisions, vec!["Use the old API"]);
    }

    #[test]
    fn note_tool_on_active_step_records_work_on_the_in_progress_row() {
        let cfg = scratch("stepworkcfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("stepwork");
        set_todos_in_cache(
            &session,
            vec![
                TodoItem {
                    id: "1".into(),
                    content: "Inspect notes".into(),
                    status: "in_progress".into(),
                    ..TodoItem::default()
                },
                TodoItem {
                    id: "2".into(),
                    content: "Patch handler".into(),
                    status: "pending".into(),
                    ..TodoItem::default()
                },
            ],
        );
        note_tool_on_active_step(&session, "todo_write", "{}", false, "ignored");
        note_tool_on_active_step(
            &session,
            "read_file",
            r#"{"target_file":"app.toml"}"#,
            false,
            "port = 8080\nmore",
        );
        let rows = todos_for(&session);
        assert_eq!(rows[0].findings, vec!["read_file (ok): port = 8080"]);
        assert!(rows[1].findings.is_empty());
        let mut merged = todos_for(&session);
        apply_todos(
            &mut merged,
            &json!({"merge": true, "todos": [{"id": "1", "status": "completed"}, {"id": "2", "status": "in_progress"}]}),
        )
        .unwrap();
        assert_eq!(merged[0].status, "completed");
        assert_eq!(merged[0].findings, vec!["read_file (ok): port = 8080"]);
        assert_eq!(merged[1].status, "in_progress");
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn new_action_plan_rejects_all_completed_without_evidence() {
        let mut todos = Vec::new();
        let mut ev = RunEvidence::default();
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "todos": [
                    {"id": "1", "content": "Read card details", "status": "completed"},
                    {"id": "2", "content": "Create helper repo", "status": "completed"},
                    {"id": "3", "content": "Run unit tests", "status": "completed"},
                    {"id": "4", "content": "Update Notion card", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(rejected.len(), 4);
        assert!(todos.iter().all(|t| t.status != "completed"));
        assert!(todos.iter().any(|t| t.status == "in_progress"));
    }

    #[test]
    fn unrelated_read_does_not_complete_write_test_or_update_steps() {
        let mut todos = vec![
            TodoItem {
                id: "1".into(),
                content: "Create helper repo".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Run cargo test".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "3".into(),
                content: "Update Notion card results".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"README.md"}"#,
            Some("1".into()),
            true,
            "readme contents",
        );
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "merge": true,
                "todos": [
                    {"id": "1", "status": "completed"},
                    {"id": "2", "status": "completed"},
                    {"id": "3", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(rejected.len(), 3);
        assert_eq!(todos[0].status, "in_progress");
        assert_eq!(todos[1].status, "pending");
        assert_eq!(todos[2].status, "pending");
    }

    #[test]
    fn failed_call_does_not_satisfy_completion_but_successful_retry_does() {
        let mut todos = vec![TodoItem {
            id: "1".into(),
            content: "Run unit tests".into(),
            status: "in_progress".into(),
            ..TodoItem::default()
        }];
        let mut ev = RunEvidence::default();
        ev.record(
            "run_terminal_command",
            r#"{"command":"cargo test"}"#,
            Some("1".into()),
            false,
            "exit 101\ntest failed",
        );
        let rej1 = apply_todos_validated(
            &mut todos,
            &json!({"merge": true, "todos": [{"id": "1", "status": "completed"}]}),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(rej1.len(), 1);
        assert_eq!(todos[0].status, "in_progress");

        ev.record(
            "run_terminal_command",
            r#"{"command":"cargo test"}"#,
            Some("1".into()),
            true,
            "test result: ok. 4 passed",
        );
        let rej2 = apply_todos_validated(
            &mut todos,
            &json!({"merge": true, "todos": [{"id": "1", "status": "completed"}]}),
            &mut ev,
            false,
        )
        .unwrap();
        assert!(rej2.is_empty());
        assert_eq!(todos[0].status, "completed");
        assert!(todos[0].evidence.is_some());
    }

    #[test]
    fn partial_multi_step_completion_keeps_valid_edits_and_rejects_unbacked_steps() {
        let mut todos = vec![
            TodoItem {
                id: "1".into(),
                content: "Read config file".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Write parser fix".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "3".into(),
                content: "Run tests".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"app.toml"}"#,
            Some("1".into()),
            true,
            "port = 8080",
        );
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "merge": true,
                "todos": [
                    {"id": "1", "status": "completed"},
                    {"id": "2", "status": "completed", "how": "Patch parse_config"},
                    {"id": "3", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(todos[0].status, "completed");
        assert_eq!(todos[1].status, "in_progress");
        assert_eq!(todos[1].how.as_deref(), Some("Patch parse_config"));
        assert_eq!(todos[2].status, "pending");
        assert_eq!(rejected.len(), 2);
        assert!(rejected.iter().any(|r| r.id == "2"));
        assert!(rejected.iter().any(|r| r.id == "3"));
    }

    #[test]
    fn read_before_plan_creation_satisfies_read_step() {
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"notes.md"}"#,
            None,
            true,
            "important task notes",
        );
        let mut todos = Vec::new();
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "todos": [
                    {"id": "1", "content": "Read notes.md", "status": "completed"},
                    {"id": "2", "content": "Implement requested change", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(todos[0].status, "completed");
        assert_eq!(todos[1].status, "in_progress");
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].id, "2");
    }

    #[test]
    fn text_only_final_step_completes_on_real_end_turn_reply() {
        let cfg = scratch("textonlycfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("textonly");
        begin_run_evidence(&session);
        set_todos_in_cache(
            &session,
            vec![
                TodoItem {
                    id: "1".into(),
                    content: "Read notes".into(),
                    status: "completed".into(),
                    evidence: Some("read_file: notes.md".into()),
                    ..TodoItem::default()
                },
                TodoItem {
                    id: "2".into(),
                    content: "Summarize findings for the user".into(),
                    status: "in_progress".into(),
                    kind: Some("text".into()),
                    ..TodoItem::default()
                },
            ],
        );
        let mut events = Vec::new();
        let completed = complete_final_text_step(
            &session,
            "Here is the concise summary of the notes.",
            &mut |ev| events.push(ev),
        );
        assert!(completed);
        let rows = todos_for(&session);
        assert_eq!(rows[1].status, "completed");
        assert_eq!(rows[1].evidence.as_deref(), Some("text"));
        assert!(!events.is_empty());
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn manual_checkbox_toggle_records_user_confirmation_and_persists() {
        let cfg = scratch("manualcfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("manual");
        begin_run_evidence(&session);
        set_todos_in_cache(
            &session,
            vec![TodoItem {
                id: "1".into(),
                content: "Create helper repo".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            }],
        );
        let updated = set_todo_status(&session, 0, "completed").unwrap();
        assert_eq!(updated[0].status, "completed");
        assert_eq!(updated[0].evidence.as_deref(), Some("user"));
        let reloaded = read_sidecar_todos(&session).expect("persisted sidecar");
        assert_eq!(reloaded[0].status, "completed");
        assert_eq!(reloaded[0].evidence.as_deref(), Some("user"));
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn replay_never_resurrects_rejected_unbacked_completions() {
        let items = vec![
            crate::InputItem::FunctionCall {
                call_id: "c1".into(),
                name: "todo_write".into(),
                arguments: json!({
                    "todos": [
                        {"id": "1", "content": "Read card", "status": "completed"},
                        {"id": "2", "content": "Create helper repo", "status": "completed"}
                    ]
                })
                .to_string(),
            },
            crate::InputItem::FunctionCallOutput {
                call_id: "c1".into(),
                output: "updated".into(),
            },
        ];
        let replayed = replay_todos(&items);
        assert_eq!(replayed.len(), 2);
        assert!(replayed.iter().all(|r| r.status != "completed"));
    }

    #[test]
    fn steer_reopens_affected_action_step_without_reopening_completed_read() {
        let cfg = scratch("steercfg");
        let _guard = crate::perm::ConfigGuard::set(&cfg);
        let session = sid("steerreopen");
        begin_run_evidence(&session);
        set_todos_in_cache(
            &session,
            vec![
                TodoItem {
                    id: "1".into(),
                    content: "Read project notes".into(),
                    status: "completed".into(),
                    evidence: Some("read_file: notes.md".into()),
                    ..TodoItem::default()
                },
                TodoItem {
                    id: "2".into(),
                    content: "Create helper repository".into(),
                    status: "completed".into(),
                    evidence: Some("write_file: init".into()),
                    ..TodoItem::default()
                },
            ],
        );
        let changed =
            reopen_steps_for_steer(&session, "Actually create the helper repository first");
        assert!(changed);
        let rows = todos_for(&session);
        assert_eq!(rows[0].status, "completed");
        assert_eq!(rows[1].status, "in_progress");
        assert!(rows[1].evidence.is_none());
        let _ = std::fs::remove_dir_all(&cfg);
    }

    #[test]
    fn single_read_on_step_one_cannot_complete_step_two() {
        let mut todos = vec![
            TodoItem {
                id: "1".into(),
                content: "Read card.md".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Read other.md".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            Some("1".into()),
            true,
            "card contents",
        );
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "merge": true,
                "todos": [
                    {"id": "1", "status": "completed"},
                    {"id": "2", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(todos[0].status, "completed");
        assert_eq!(todos[0].evidence.as_deref(), Some("read_file: card.md"));
        assert_eq!(todos[1].status, "in_progress");
        assert!(todos[1].evidence.is_none());
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].id, "2");
    }

    #[test]
    fn read_evidence_from_step_one_does_not_complete_unrelated_step_two_alone() {
        let mut todos = vec![
            TodoItem {
                id: "1".into(),
                content: "Read card.md".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Use read_file to inspect app.toml".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            Some("1".into()),
            true,
            "card contents",
        );
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "merge": true,
                "todos": [
                    {"id": "2", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(todos[0].status, "in_progress");
        assert_eq!(todos[1].status, "pending");
        assert!(todos[1].evidence.is_none());
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].id, "2");
    }

    #[test]
    fn pre_plan_single_read_cannot_complete_two_read_steps() {
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            None,
            true,
            "card contents",
        );
        let mut todos = Vec::new();
        let rejected = apply_todos_validated(
            &mut todos,
            &json!({
                "todos": [
                    {"id": "1", "content": "Read card.md", "status": "completed"},
                    {"id": "2", "content": "Read notes.md", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(todos[0].status, "completed");
        assert_eq!(todos[0].evidence.as_deref(), Some("read_file: card.md"));
        assert_eq!(todos[1].status, "in_progress");
        assert!(todos[1].evidence.is_none());
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].id, "2");
    }

    #[test]
    fn pre_plan_read_cannot_complete_unrelated_later_read_step() {
        let mut ev = RunEvidence::default();
        ev.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            None,
            true,
            "card contents",
        );

        // Case 1: initial plan tries to complete unrelated read step.
        let mut initial = Vec::new();
        let rejected_init = apply_todos_validated(
            &mut initial,
            &json!({
                "todos": [
                    {"id": "1", "content": "Read other.md", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(initial[0].status, "in_progress");
        assert!(initial[0].evidence.is_none());
        assert_eq!(rejected_init.len(), 1);
        assert_eq!(rejected_init[0].id, "1");

        // Case 2: later merge tries to complete unrelated read step.
        let mut plan = vec![
            TodoItem {
                id: "1".into(),
                content: "Create helper repo".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Read other.md".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let rejected_merge = apply_todos_validated(
            &mut plan,
            &json!({
                "merge": true,
                "todos": [
                    {"id": "2", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(plan[1].status, "pending");
        assert!(plan[1].evidence.is_none());
        assert_eq!(rejected_merge.len(), 1);
        assert_eq!(rejected_merge[0].id, "2");

        // Case 3: matching read step can still consume the pre-plan read once.
        let mut matched = vec![
            TodoItem {
                id: "1".into(),
                content: "Read card.md".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Read card.md again".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let rejected_match = apply_todos_validated(
            &mut matched,
            &json!({
                "merge": true,
                "todos": [
                    {"id": "1", "status": "completed"},
                    {"id": "2", "status": "completed"}
                ]
            }),
            &mut ev,
            false,
        )
        .unwrap();
        assert_eq!(matched[0].status, "completed");
        assert_eq!(matched[0].evidence.as_deref(), Some("read_file: card.md"));
        assert_eq!(matched[1].status, "in_progress");
        assert!(matched[1].evidence.is_none());
        assert_eq!(rejected_match.len(), 1);
        assert_eq!(rejected_match[0].id, "2");
    }

    #[test]
    fn pre_plan_read_cannot_complete_unrelated_other_pending_or_post_write_step() {
        // Case 1: pre-plan read cannot satisfy an unrelated in_progress Other step on merge.
        let mut ev_other = RunEvidence::default();
        ev_other.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            None,
            true,
            "card contents",
        );
        let mut other_plan = vec![TodoItem {
            id: "1".into(),
            content: "Investigate app.toml".into(),
            status: "in_progress".into(),
            kind: Some("other".into()),
            ..TodoItem::default()
        }];
        let rej_other = apply_todos_validated(
            &mut other_plan,
            &json!({"merge": true, "todos": [{"id": "1", "status": "completed"}]}),
            &mut ev_other,
            false,
        )
        .unwrap();
        assert_eq!(other_plan[0].status, "in_progress");
        assert!(other_plan[0].evidence.is_none());
        assert_eq!(rej_other.len(), 1);
        assert_eq!(rej_other[0].id, "1");

        // Case 2: pre-plan read cannot satisfy a later pending read step even if it mentions the file.
        let mut ev_pending = RunEvidence::default();
        ev_pending.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            None,
            true,
            "card contents",
        );
        let mut pending_plan = vec![
            TodoItem {
                id: "1".into(),
                content: "Create helper".into(),
                status: "in_progress".into(),
                ..TodoItem::default()
            },
            TodoItem {
                id: "2".into(),
                content: "Re-read card.md".into(),
                status: "pending".into(),
                ..TodoItem::default()
            },
        ];
        let rej_pending = apply_todos_validated(
            &mut pending_plan,
            &json!({"merge": true, "todos": [{"id": "2", "status": "completed"}]}),
            &mut ev_pending,
            false,
        )
        .unwrap();
        assert_eq!(pending_plan[1].status, "pending");
        assert!(pending_plan[1].evidence.is_none());
        assert_eq!(rej_pending.len(), 1);
        assert_eq!(rej_pending[0].id, "2");

        // Case 3: pre-plan read cannot satisfy an in_progress read step after a write occurred.
        let mut ev_write = RunEvidence::default();
        ev_write.record(
            "read_file",
            r#"{"target_file":"card.md"}"#,
            None,
            true,
            "old card contents",
        );
        ev_write.record(
            "write",
            r#"{"path":"card.md","content":"updated"}"#,
            Some("w".into()),
            true,
            "wrote card.md",
        );
        let mut post_write_plan = vec![TodoItem {
            id: "1".into(),
            content: "Read card.md".into(),
            status: "in_progress".into(),
            ..TodoItem::default()
        }];
        let rej_write = apply_todos_validated(
            &mut post_write_plan,
            &json!({"merge": true, "todos": [{"id": "1", "status": "completed"}]}),
            &mut ev_write,
            false,
        )
        .unwrap();
        assert_eq!(post_write_plan[0].status, "in_progress");
        assert!(post_write_plan[0].evidence.is_none());
        assert_eq!(rej_write.len(), 1);
        assert_eq!(rej_write[0].id, "1");
    }

    fn plan_cfg(label: &str) -> (std::path::PathBuf, crate::perm::ConfigGuard) {
        let dir = crate::harness::test_dir(label);
        let guard = crate::perm::ConfigGuard::set(&dir);
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        (dir, guard)
    }

    fn plan_session(label: &str) -> String {
        format!("plan-{label}-{}", unique())
    }

    fn todo_json(id: &str, content: &str, status: &str) -> String {
        json!({"todos": [{"id": id, "content": content, "status": status}]}).to_string()
    }

    fn user_run(session: &str) -> plan_run::PlanRunCtx {
        let ctx = plan_run::PlanRunCtx::user(PlanTrigger::Composer);
        plan_run::begin_run(session, ctx.clone());
        ctx
    }

    #[test]
    fn plan_scope_user_origin_surfaces_in_chat_nyx_does_not() {
        let (dir, _guard) = plan_cfg("user-nyx-chat");
        let session = plan_session("user-nyx");
        let user = user_run(&session);
        let out = todo_write(
            &session,
            &todo_json("1", "Ship the fix", "in_progress"),
            &mut |_| {},
        );
        assert!(!out.failed, "{}", out.text);
        let stored = chat_plan_for(&session).expect("user plan in chat");
        assert_eq!(stored.meta.origin, PlanOrigin::User);
        assert_eq!(stored.meta.run_id, user.run_id);
        plan_run::end_run(&session);

        let nyx = plan_run::PlanRunCtx::nyx(PlanTrigger::Background);
        plan_run::begin_run(&session, nyx);
        let nyx_out = todo_write(
            &session,
            &todo_json("n", "Background sweep", "pending"),
            &mut |_| {},
        );
        assert!(!nyx_out.failed);
        let chat = chat_plan_for(&session).expect("user plan stays in Chat");
        assert_eq!(chat.meta.origin, PlanOrigin::User);
        assert_eq!(chat.todos[0].id, "1");
        assert_eq!(current_plan(&session).unwrap().meta.origin, PlanOrigin::Nyx);
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_subagent_inherits_parent_run_id() {
        let session = plan_session("inherit");
        let (dir, _guard) = plan_cfg("inherit");
        let parent = user_run(&session);
        let child = format!("{session}-child");
        plan_run::inherit_for_child(&session, &child);
        assert_eq!(plan_run::current(&child).unwrap().run_id, parent.run_id);
        assert_eq!(plan_run::current(&child).unwrap().origin, PlanOrigin::User);
        plan_run::end_run(&session);
        plan_run::end_run(&child);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_separate_plans_per_run_in_one_conversation() {
        let (dir, _guard) = plan_cfg("two-plans");
        let session = plan_session("two");
        let _first = user_run(&session);
        let first_out = todo_write(
            &session,
            &todo_json("a", "First plan", "pending"),
            &mut |_| {},
        );
        assert!(!first_out.failed, "{}", first_out.text);
        let plan_a = current_plan(&session).unwrap();
        plan_run::end_run(&session);

        let second = plan_run::PlanRunCtx::user(PlanTrigger::Composer);
        let second_id = second.run_id.clone();
        plan_run::begin_run(&session, second);
        let _ = prepare_user_turn(&session, false);
        let second_out = todo_write(
            &session,
            &todo_json("b", "Second plan", "in_progress"),
            &mut |_| {},
        );
        assert!(!second_out.failed, "{}", second_out.text);
        let plan_b = current_plan(&session).unwrap();
        assert_ne!(plan_a.meta.plan_id, plan_b.meta.plan_id);
        assert_eq!(plan_b.meta.run_id, second_id);
        assert_eq!(chat_plan_for(&session).unwrap().todos[0].id, "b");
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_completion_retirement_and_chat_projection() {
        let (dir, _guard) = plan_cfg("retire");
        let session = plan_session("retire");
        let _ctx = user_run(&session);
        todo_write(
            &session,
            &todo_json("1", "Done step", "pending"),
            &mut |_| {},
        );
        set_todo_status(&session, 0, "completed").unwrap();
        let finished = finalize_plan_for_stop(&session, "end_turn").expect("completed transition");
        assert_eq!(finished.meta.state, PlanState::Completed);
        // Live Chat may still show the done line; queue/load projection hides it.
        assert!(chat_plan_for(&session).is_some());
        assert!(chat_projection(&session).is_none());
        retire_finished_for_chat(&session).unwrap();
        assert!(chat_plan_for(&session).is_none());
        assert!(chat_projection(&session).is_none());
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_mark_plan_done_survives_invalidate_reload() {
        let (dir, _guard) = plan_cfg("mark-done");
        let session = plan_session("mark");
        let _ctx = user_run(&session);
        todo_write(&session, &todo_json("1", "Row", "pending"), &mut |_| {});
        let plan_id = chat_plan_for(&session).unwrap().meta.plan_id.clone();
        invalidate_todos(&session);
        let meta = mark_plan_done(&session, &plan_id).unwrap();
        assert_eq!(meta.state, PlanState::Dismissed);
        invalidate_todos(&session);
        assert!(chat_plan_for(&session).is_none());
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_finalize_does_not_re_emit_finished_plan() {
        let (dir, _guard) = plan_cfg("no-reemit");
        let session = plan_session("reemit");
        let _ctx = user_run(&session);
        todo_write(
            &session,
            &todo_json("1", "Only step", "pending"),
            &mut |_| {},
        );
        set_todo_status(&session, 0, "completed").unwrap();
        assert_eq!(
            finalize_plan_for_stop(&session, "end_turn")
                .expect("completed transition")
                .meta
                .state,
            PlanState::Completed
        );
        assert!(
            finalize_plan_for_stop(&session, "end_turn").is_none(),
            "finished plan must not transition again"
        );
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_continue_reattaches_stopped_unfinished_plan() {
        let (dir, _guard) = plan_cfg("continue-reattach");
        let session = plan_session("cont");
        let first = user_run(&session);
        todo_write(
            &session,
            &todo_json("1", "Still open", "in_progress"),
            &mut |_| {},
        );
        let plan_id = current_plan(&session).unwrap().meta.plan_id.clone();
        let stopped = finalize_plan_for_stop(&session, "end_turn").expect("unfinished → stopped");
        assert_eq!(stopped.meta.state, PlanState::Stopped);
        assert_eq!(stopped.meta.plan_id, plan_id);
        plan_run::end_run(&session);

        let next = plan_run::PlanRunCtx::user(PlanTrigger::Composer);
        let next_id = next.run_id.clone();
        plan_run::begin_run(&session, next);
        prepare_user_turn(&session, true).unwrap();
        let live = current_plan(&session).expect("reattached plan");
        assert_eq!(live.meta.plan_id, plan_id);
        assert_eq!(live.meta.state, PlanState::Active);
        assert_eq!(live.meta.active_run_id, next_id);
        assert_ne!(live.meta.active_run_id, first.run_id);
        assert_eq!(chat_plan_for(&session).unwrap().meta.plan_id, plan_id);

        set_todo_status(&session, 0, "completed").unwrap();
        assert_eq!(current_plan(&session).unwrap().meta.plan_id, plan_id);
        assert_eq!(todos_for(&session)[0].status, "completed");
        plan_run::end_run(&session);

        // A different conversation never sees this plan.
        let other = plan_session("other-chat");
        let _ = user_run(&other);
        assert!(chat_plan_for(&other).is_none());
        plan_run::end_run(&other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_unrelated_turn_retires_stopped_plan() {
        let (dir, _guard) = plan_cfg("unrelated-retire");
        let session = plan_session("retire-stop");
        let _first = user_run(&session);
        todo_write(
            &session,
            &todo_json("1", "Left open", "pending"),
            &mut |_| {},
        );
        let plan_id = current_plan(&session).unwrap().meta.plan_id.clone();
        assert_eq!(
            finalize_plan_for_stop(&session, "end_turn")
                .unwrap()
                .meta
                .state,
            PlanState::Stopped
        );
        plan_run::end_run(&session);

        let next = plan_run::PlanRunCtx::user(PlanTrigger::Composer);
        plan_run::begin_run(&session, next);
        prepare_user_turn(&session, false).unwrap();
        assert!(
            chat_plan_for(&session).is_none(),
            "unrelated turn must retire the stopped plan from Chat"
        );
        let file = load_sidecar(&session);
        let retired = file
            .plans
            .iter()
            .find(|p| p.meta.plan_id == plan_id)
            .expect("plan kept on disk");
        assert_eq!(retired.meta.state, PlanState::Retired);
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_v2_empty_sidecar_blocks_legacy_replay() {
        let (dir, _guard) = plan_cfg("legacy-block");
        let session = plan_session("legacy");
        let history = vec![crate::InputItem::FunctionCall {
            call_id: "c1".into(),
            name: "todo_write".into(),
            arguments: todo_json("1", "Replay me", "pending"),
        }];
        crate::session::record_turn(
            &session,
            "/work",
            "grok-4.7",
            &history,
            &Usage::default(),
            "pool",
            "ask",
        )
        .unwrap();
        let path = crate::session::session_file(&session)
            .unwrap()
            .with_extension("todos.json");
        std::fs::write(
            &path,
            json!({"version": PLAN_SIDECAR_VERSION, "plans": []}).to_string(),
        )
        .unwrap();
        invalidate_todos(&session);
        assert!(todos_for(&session).is_empty());
        assert!(chat_plan_for(&session).is_none());
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("legacy-replay"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_scope_no_playbook_todos_store_as_nyx_origin() {
        let (dir, _guard) = plan_cfg("no-pb");
        let session = plan_session("nopb");
        let mut ctx = plan_run::PlanRunCtx::user(PlanTrigger::Composer);
        ctx.no_playbook_todos = true;
        plan_run::begin_run(&session, ctx);
        todo_write(
            &session,
            &todo_json("1", "Should not show", "pending"),
            &mut |_| {},
        );
        assert!(chat_plan_for(&session).is_none());
        assert_eq!(current_plan(&session).unwrap().meta.origin, PlanOrigin::Nyx);
        plan_run::end_run(&session);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod project_navigation_tests {
    use super::*;
    use crate::gate::{ClosedPermits, Gate, PermMode};
    use crate::run::{HaltCheck, LoopIn, SteerQueue};
    use crate::{ClientError, FunctionCall, InputItem, ModelClient, ResponsesRequest, TurnOutput};
    use std::sync::Arc;

    struct Never;
    impl HaltCheck for Never {
        fn halted(&self) -> bool {
            false
        }
    }

    struct Recorder {
        requests: Mutex<Vec<Vec<Value>>>,
        call: Option<&'static str>,
    }

    impl ModelClient for Recorder {
        fn stream(
            &self,
            req: &ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut requests = self.requests.lock().unwrap();
            requests.push(req.tools.clone());
            if requests.len() == 1 {
                if let Some(name) = self.call {
                    return Ok(TurnOutput {
                        calls: vec![FunctionCall {
                            call_id: "nav-1".into(),
                            name: name.into(),
                            arguments: "{}".into(),
                        }],
                        ..Default::default()
                    });
                }
            }
            Ok(TurnOutput {
                text: "The project has a library and a main file.".into(),
                ..Default::default()
            })
        }
    }

    fn turn(
        tag: &str,
        model: &str,
        project: bool,
        call: Option<&'static str>,
    ) -> (Vec<Vec<Value>>, Vec<InputItem>) {
        let dir = crate::harness::test_dir(tag);
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        std::fs::write(dir.join("lib.rs"), "pub fn alpha() -> i32 { 7 }\n").unwrap();
        crate::tools::registry::set_enabled_for_tests(Some(true));
        let session = format!("{tag}-{}", std::process::id());
        if project {
            crate::code_guard::set(&session, Some(Arc::new(|_, _, _| None)));
            crate::code_guard::set_project_chat(&session, true);
        } else {
            crate::code_guard::set_chat_only(&session, true);
        }
        let local = model.starts_with("local:");
        let _device = crate::route::live::StepOnDeviceForTests::set(local);
        let client = Recorder {
            requests: Mutex::new(Vec::new()),
            call,
        };
        let cancel = CancelToken::new();
        let steer = SteerQueue::new();
        let input = LoopIn {
            client: &client,
            workspace: &dir,
            model: if local { "gpt-oss:20b" } else { model },
            effort: None,
            system: "",
            conversation_id: &session,
            max_turns: 3,
            usage_base: Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &Never,
            gate: Gate {
                mode: PermMode::Always,
                readonly_session: false,
                attended: true,
                desktop: false,
            },
            desktop: None,
            permits: &ClosedPermits,
            perms: None,
            context_length: 0,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: crate::plan_run::PlanRunCtx::user(PlanTrigger::Composer),
        };
        let mut history = Vec::new();
        crate::run_loop(
            &input,
            &mut history,
            "Inspect the source files in this project and explain the alpha function",
            None,
            &mut |_| {},
        );
        crate::code_guard::set(&session, None);
        crate::code_guard::set_project_chat(&session, false);
        crate::code_guard::set_chat_only(&session, false);
        crate::tools::registry::set_enabled_for_tests(None);
        let _ = std::fs::remove_dir_all(&dir);
        (client.requests.into_inner().unwrap(), history)
    }

    fn names(tools: &[Value]) -> Vec<&str> {
        tools.iter().filter_map(|t| t["name"].as_str()).collect()
    }

    #[test]
    fn local_and_frontier_project_chats_offer_navigation_tools() {
        let _lsp = crate::tools::lsp::TestResolverGuard::set(|_| {
            Some((std::path::PathBuf::from("rust-analyzer"), Vec::new()))
        });
        for (tag, model) in [
            ("nav-local-project", "local:qwen"),
            ("nav-frontier-project", "grok-4.7"),
        ] {
            let (requests, _) = turn(tag, model, true, None);
            assert!(!requests.is_empty(), "{model}: no request");
            let offered = names(&requests[0]);
            for tool in ["repo_map", "code_explore", "lsp"] {
                assert_eq!(
                    offered.iter().filter(|n| **n == tool).count(),
                    1,
                    "{model}: expected {tool} once in {offered:?}"
                );
            }
            let todo = requests[0]
                .iter()
                .find(|t| t["name"] == "todo_write")
                .expect("todo_write");
            let description = todo["description"].as_str().unwrap();
            assert!(
                description.contains("Never call enter_plan_mode or exit_plan_mode"),
                "{model}: {description}"
            );
        }
    }

    #[test]
    fn plain_local_and_frontier_chats_refuse_navigation_tools() {
        for (tag, model) in [
            ("nav-local-plain", "local:qwen"),
            ("nav-frontier-plain", "grok-4.7"),
        ] {
            for (i, tool) in ["repo_map", "code_explore", "lsp"].into_iter().enumerate() {
                let (requests, history) = turn(&format!("{tag}-{i}"), model, false, Some(tool));
                assert!(!requests.is_empty(), "{model}: no request");
                for request in &requests {
                    let offered = names(request);
                    for hidden in ["repo_map", "code_explore", "lsp"] {
                        assert!(!offered.contains(&hidden), "{model}: {offered:?}");
                    }
                }
                let out = tests_output(&history);
                assert!(
                    out.contains(&format!("chat_code_tool_refused: `{tool}`")),
                    "{model} {tool}: {out}"
                );
            }
        }
    }
    fn tests_output(items: &[crate::InputItem]) -> String {
        items
            .iter()
            .filter_map(|item| match item {
                crate::InputItem::FunctionCallOutput { output, .. } => Some(output.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod code_evidence_tests;
