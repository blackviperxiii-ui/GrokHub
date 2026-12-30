//! Repeat detection and stall/budget post-step checks for the agent loop.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::tools::{self, ToolOutput};
use crate::{FunctionCall, InputItem};

use super::events::{cabin_note, note_steer, stop_with_note, user_message};
use super::{strikes, LoopEvent, LoopIn, StopReason};

/// How many times the same call (name and arguments) may run before the next
/// one is refused. Refused calls and waits on a task still running don't
/// count. A change not made before (a write, a shell command that writes
/// files, a screen action, a helper started or merged) starts every count
/// over, so "edit, test, edit, test, edit, test" keeps going. A change made
/// before counts like any call and starts only the other calls' counts over,
/// so the same change made three times is refused on the third, and so are
/// two changes that undo each other in turn. A steer starts every count over
/// too.
pub(super) const REPEAT_LIMIT: u32 = 2;

/// How often each call ran, by [`repeat_key`], for [`REPEAT_LIMIT`].
#[derive(Debug, Default)]
pub(super) struct Repeats {
    counts: HashMap<String, u32>,
    /// The changes made so far.
    changes: HashSet<String>,
}

impl Repeats {
    pub(super) fn count(&self, key: &str) -> u32 {
        self.counts.get(key).copied().unwrap_or(0)
    }

    pub(super) fn clear(&mut self) {
        self.counts.clear();
        self.changes.clear();
    }
}

pub(super) fn repeat_key(call: &FunctionCall) -> String {
    format!("{}\n{}", call.name, call.arguments)
}

/// Count a call that ran and did `did`. A read of a task still running never
/// counts: it reads what is new, and the next one may bring the result. A
/// change not made before clears every count, so the next test run of new
/// code isn't a repeat. A change made before counts itself and clears only
/// the counts of calls that are not changes, so the same change made three
/// times is refused like any repeat. An edit refused because its file changed
/// on disk drops the counts of that file's reads: the read it asks for sees
/// new text.
pub(super) fn note_repeat(
    repeats: &mut Repeats,
    workspace: &Path,
    call: &FunctionCall,
    output: &ToolOutput,
    did: crate::stall::Did,
) {
    if call.name == crate::stall::TASK_READ
        && crate::stall::still_running(&call.arguments, &output.text)
    {
        return;
    }
    let key = repeat_key(call);
    match did {
        crate::stall::Did::Waited => return,
        crate::stall::Did::Changed => {
            let Repeats { counts, changes } = repeats;
            if changes.insert(key.clone()) {
                counts.clear();
            } else {
                counts.retain(|k, _| changes.contains(k));
            }
        }
        crate::stall::Did::Nothing | crate::stall::Did::Looked | crate::stall::Did::Worked => {}
    }
    if tools::seen::is_refusal(&output.text) {
        for raw in tools::file_ops::changed_paths_in(&call.name, &call.arguments) {
            if let Ok(file) = tools::reach(workspace, &raw) {
                repeats
                    .counts
                    .retain(|key, _| !reads_file(key, workspace, &file));
            }
        }
    }
    let seen = repeats.counts.entry(key).or_insert(0);
    *seen = seen.saturating_add(1);
}

/// Programs a shell reports it could not find or read, by their output.
const NOT_RUN_SIGNS: &[&str] = &[
    "command not found",
    "is not recognized as",
    "CommandNotFoundException",
    "ParserError",
];

/// A shell command that failed, yet ran its check to the end: one command
/// alone (another before it, such as a `cd`, may be the one that failed),
/// ended by its own exit code, and found and read by the shell (not exit 126,
/// 127 or 9009). When unsure, it did not.
pub(super) fn failed_check_ran(ran: &crate::post_check::Ran) -> bool {
    use crate::tools::ToolErrorKind;
    // Prefer the structured kind when present (same answers as the prose signs).
    if matches!(
        ran.error_kind,
        Some(ToolErrorKind::NotFound | ToolErrorKind::Denied)
    ) {
        return false;
    }
    let code = ran
        .ended()
        .strip_prefix("exit ")
        .and_then(|code| code.trim().parse::<i64>().ok());
    code.is_some_and(|code| !matches!(code, 0 | 126 | 127 | 9009))
        && !NOT_RUN_SIGNS.iter().any(|sign| ran.output.contains(sign))
        && crate::file_checkpoint::one_command(&ran.command)
}

/// Whether repeat key `key` is a `read_file` of `file`.
fn reads_file(key: &str, workspace: &Path, file: &Path) -> bool {
    let Some(arguments) = key.strip_prefix("read_file\n") else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .and_then(|args| tools::tool_path_arg("read_file", &args))
        .and_then(|raw| tools::reach(workspace, &raw).ok())
        .is_some_and(|read| read == file)
}

/// Stall step 4 really switches route (Order 0.1292): a stronger model takes
/// the rest of the turn, or the ladder goes straight to step 5 when none exists.
pub(super) fn escalate_on_stall(
    tracker: &mut crate::stall::StallTracker,
    step: crate::stall::RecoveryStep,
    input: &LoopIn<'_>,
    step_model: &mut Option<String>,
) -> crate::stall::RecoveryStep {
    if !matches!(step, crate::stall::RecoveryStep::EscalateOnline(_)) {
        return step;
    }
    let current = step_model.as_deref().unwrap_or(input.model).to_string();
    match crate::route::escalate::stronger_route(input.conversation_id, &current) {
        Some(model) => {
            if input.depth == 0 {
                crate::route::escalate::hold(input.conversation_id, &model);
            }
            let step = tracker.escalated_to(&model);
            *step_model = Some(model);
            step
        }
        None => tracker.no_stronger_route(&current),
    }
}

/// True-match configured MCP server name if any `tool_search` / `search_tool`
/// call in `batch` missed on a query naming that server.
pub(super) fn missed_mcp_in_batch(batch: &[crate::post_check::Ran]) -> Option<String> {
    let servers = crate::mcp::connected_service_names();
    if servers.is_empty() {
        return None;
    }
    batch.iter().rev().find_map(|r| {
        let is_search = r.name == crate::tools::registry::TOOL_SEARCH || r.name == "search_tool";
        let missed = r.output.contains("No deferred tools matched")
            || r.output.contains("No matching MCP tools");
        if !(is_search && missed) {
            return None;
        }
        let query = serde_json::from_str::<serde_json::Value>(&r.args)
            .ok()
            .and_then(|v| v.get("query").and_then(|q| q.as_str()).map(str::to_string))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if query.is_empty() {
            return None;
        }
        servers.iter().find_map(|srv| {
            let low = srv.to_ascii_lowercase();
            (query.contains(&low) || low.contains(&query)).then(|| srv.clone())
        })
    })
}

/// Append a note to the result already pushed for `call_id`.
fn add_to_output(history: &mut [InputItem], call_id: &str, note: &str) {
    if let Some(InputItem::FunctionCallOutput { output, .. }) = history.iter_mut().rev().find(
        |item| matches!(item, InputItem::FunctionCallOutput { call_id: id, .. } if id == call_id),
    ) {
        output.push('\n');
        output.push_str(note);
    }
}

/// Post-batch accounting: denial breaker, checkpoint reminder, stall/budget/todo
/// checks, progress thoughts, and mid-turn steers.
#[allow(clippy::too_many_arguments)]
pub(super) fn after_tool_batch(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    calls_len: usize,
    denied_in_reply: Option<String>,
    batch_schema_repair: bool,
    batch_schema_plain: bool,
    step_ran_start: usize,
    kept: &super::Kept,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<StopReason> {
    let step_ran = &kept.ran[step_ran_start.min(kept.ran.len())..];
    state.last_step_failed = step_ran.iter().any(|r| !r.ok);
    state.missed_mcp_server = missed_mcp_in_batch(step_ran);
    let struck = if strikes::counts(state) {
        let replies: Vec<(&crate::post_check::Ran, &str)> = step_ran
            .iter()
            .map(|r| (r, strikes::output_of(history, r)))
            .collect();
        let finished = crate::post_check::finished_commands(&kept.ran, step_ran_start);
        let schema_miss = if batch_schema_repair || batch_schema_plain {
            Some(strikes::last_schema_miss(history))
        } else if state.step_on_free {
            strikes::misfit(&replies, &state.last_tools)
        } else {
            None
        };
        state
            .strikes
            .note_reply(&replies, &finished, schema_miss, denied_in_reply.is_some())
            // A second miss that ends the turn is reason enough to hand it on.
            .or(batch_schema_plain.then_some(strikes::CALLS))
    } else {
        None
    };
    if batch_schema_repair {
        state.schema_repairs = state.schema_repairs.saturating_add(1);
    }
    let handed_off = struck
        .is_some_and(|why| strikes::hand_off(input, history, &kept.modified_paths, why, state));
    if batch_schema_plain && !handed_off {
        return Some(state.end(super::EndCause::SchemaGaveUp, StopReason::EndTurn));
    }
    if let Some(trip) = state.breaker.record(denied_in_reply.is_some()) {
        if let Some(id) = &denied_in_reply {
            add_to_output(history, id, crate::denials::DONT_WORK_AROUND);
        }
        stop_with_note(
            history,
            on_event,
            crate::denials::stop_note(trip == crate::denials::Trip::InARow),
        );
        return Some(state.end(super::EndCause::DenialBreaker, StopReason::EndTurn));
    }
    if state.drive.is_some()
        && state.evidence >= state.checkpoint_at + crate::checkpoint::CHECKPOINT_EVERY
    {
        // A checkpoint between phases: name the Brief's done items still uncovered, once per change.
        state.checkpoint_at = state.evidence;
        let due = if input.depth == 0
            && (crate::session_tools::self_update::active(input.conversation_id)
                || crate::plan_run::no_playbook_todos(input.conversation_id))
        {
            Vec::new()
        } else {
            let todos = crate::session_tools::todos_for(input.conversation_id);
            let mut gaps = crate::checkpoint::Gaps {
                uncovered: crate::checkpoint::uncovered(
                    state.brief.as_ref(),
                    &todos,
                    state.evidence,
                ),
                ..Default::default()
            };
            if let Some(drive) = state.drive.as_mut() {
                drive.note_cancelled(state.brief.as_ref(), &todos, "");
                drive.settle(&mut gaps);
                if !gaps.uncovered.is_empty() && gaps.uncovered != state.checkpoint_due {
                    drive.remind(&todos);
                }
            }
            gaps.uncovered
        };
        if !due.is_empty() && due != state.checkpoint_due {
            let gaps = crate::checkpoint::Gaps {
                uncovered: due.clone(),
                ..Default::default()
            };
            history.push(cabin_note(&format!("Checkpoint: {}", gaps.note())));
        }
        state.checkpoint_due = due;
    }
    let mut step_redirected = false;
    if let Some(note) = state.stall_tracker.take_pending_hint() {
        history.push(cabin_note(&note));
        step_redirected = true;
    }
    let calls_ran = u32::try_from(calls_len).unwrap_or(u32::MAX);
    if let Some(note) = state.turn_budget.after_steps(calls_ran) {
        if !step_redirected {
            history.push(cabin_note(&note));
            step_redirected = true;
        }
    }
    let todos_snapshot = crate::session_tools::todos_for(input.conversation_id);
    let open_todos = todos_snapshot
        .iter()
        .filter(|t| matches!(t.status.as_str(), "pending" | "in_progress"))
        .count();
    let completed_todos = todos_snapshot
        .iter()
        .filter(|t| t.status == "completed")
        .count();
    if let Some(recovery) = state
        .stall_tracker
        .note_round_todos(open_todos, completed_todos)
    {
        match escalate_on_stall(
            &mut state.stall_tracker,
            recovery,
            input,
            &mut state.step_model,
        ) {
            crate::stall::RecoveryStep::Blocked(_msg) => {
                stop_with_note(history, on_event, nyx_core::FRIENDLY_BLOCKED.to_string());
                return Some(state.end(super::EndCause::StallBlocked, StopReason::MaxTurns));
            }
            step => {
                if !step_redirected {
                    history.push(cabin_note(step.message()));
                    step_redirected = true;
                }
            }
        }
    }
    match state.stall.after_step(calls_len) {
        crate::stall::Verdict::Go => {}
        crate::stall::Verdict::Redirect(note) => {
            if !step_redirected {
                history.push(cabin_note(note));
            }
        }
        crate::stall::Verdict::Stop => {
            stop_with_note(history, on_event, crate::stall::STOP_NOTE.into());
            return Some(state.end(super::EndCause::Stalled, StopReason::MaxTurns));
        }
    }
    if let Some(note) = state.progress.as_mut().and_then(|p| {
        p.check(
            &crate::session_tools::todos_for(input.conversation_id),
            state.evidence,
        )
    }) {
        // A status line from the app, not the model's words: it shows as a
        // thought, stays out of the saved reply and never goes back to the
        // model.
        on_event(LoopEvent::Thought(note.into()));
    }
    for note in input.steer.drain() {
        note_steer(input, &note);
        state.repeats.clear();
        state.stall_tracker.reset();
        state.strikes.reset();
        history.push(user_message(&note, None));
    }
    None
}

#[cfg(test)]
mod failed_check_ran_tests {
    use super::failed_check_ran;
    use crate::post_check::Ran;
    use crate::tools::ToolErrorKind;

    fn shell(command: &str, output: &str, kind: Option<ToolErrorKind>) -> Ran {
        Ran::new(
            "run_terminal_command",
            &serde_json::json!({ "command": command }).to_string(),
            false,
            output,
            kind,
        )
    }

    #[test]
    fn prose_and_kind_agree_on_command_not_found() {
        let prose = shell(
            "ruff check .",
            "exit 127\nbash: ruff: command not found",
            None,
        );
        let typed = shell(
            "ruff check .",
            "[not_found] Install the command or fix its path.\nexit 127\nbash: ruff: command not found",
            Some(ToolErrorKind::NotFound),
        );
        assert!(!failed_check_ran(&prose));
        assert!(!failed_check_ran(&typed));
        assert_eq!(failed_check_ran(&prose), failed_check_ran(&typed));
    }

    #[test]
    fn prose_and_kind_agree_on_a_real_check_failure() {
        let prose = shell(
            "cargo test -p app",
            "exit 101\ntest result: FAILED. 1 failed",
            None,
        );
        let typed = shell(
            "cargo test -p app",
            "exit 101\ntest result: FAILED. 1 failed",
            Some(ToolErrorKind::Other),
        );
        assert!(failed_check_ran(&prose));
        assert!(failed_check_ran(&typed));
        assert_eq!(failed_check_ran(&prose), failed_check_ran(&typed));
    }

    #[test]
    fn denied_kind_means_the_check_did_not_run() {
        let ran = shell(
            "./blocked",
            "[denied] Make the file executable or choose another command.\nexit 126\nPermission denied",
            Some(ToolErrorKind::Denied),
        );
        assert!(!failed_check_ran(&ran));
    }
}
