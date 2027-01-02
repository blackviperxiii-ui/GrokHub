//! Tool gating, parallel read-only batching, execution, send-once, and
//! per-call history/grounding accounting.

use std::collections::HashSet;
use std::path::Path;

use crate::gate::{self, Decision, Gate};
use crate::harness::safety_events;
use crate::harness::{append_span, AccessMode, Span};
use crate::tools::{self, DesktopOps, ToolCtx, ToolErrorKind, ToolOutput};
use crate::{ContentPart, FunctionCall, InputItem, Usage};

use super::events::{
    emit_tool, emit_tool_with_app, stop_for_halt, stop_with_note, tool_id, usage_pending,
};
use super::job_tools::turn_tool_set;
use super::prepare::SkillTurnTracker;
use super::repeats::{
    escalate_on_stall, failed_check_ran, note_repeat, repeat_key, Repeats, REPEAT_LIMIT,
};
use super::{
    LoopEvent, LoopIn, StopReason, GREETING_NO_AUTOMATION, IMAGE_NOT_ASKED, REQUEST_DONE,
    SEARCH_EMPTY_STOP,
};

pub(super) enum BatchStepResult {
    Done {
        calls_len: usize,
        denied_in_reply: Option<String>,
        batch_schema_repair: bool,
        batch_schema_plain: bool,
        step_ran_start: usize,
    },
    Stop(StopReason),
}

fn workspace_for<'a>(input: &'a LoopIn<'_>, live: &'a Option<std::path::PathBuf>) -> &'a Path {
    live.as_deref().unwrap_or(input.workspace)
}

fn is_readonly_sibling(call: &FunctionCall) -> bool {
    if tools::batch::can_batch_call(&call.name, &call.arguments) {
        return true;
    }
    if crate::mcp::classify_call(&call.name, &call.arguments).is_some_and(|m| m.read_only) {
        return true;
    }
    if call.name == "run_terminal_command" {
        let cmd = serde_json::from_str::<serde_json::Value>(&call.arguments)
            .ok()
            .and_then(|v| tools::shell::command_with_dir(&v))
            .unwrap_or_default();
        return !cmd.trim().is_empty()
            && crate::perm::shell_is_readonly(&cmd)
            && !crate::file_checkpoint::changes_files(&cmd)
            && matches!(
                crate::harness::classify(&call.name, &call.arguments),
                crate::harness::HardHit::None
            );
    }
    false
}

/// Executes a non-empty batch of tool calls from a model reply, handling
/// schema checks, parallel read-only batching, replay cache, pre-gate
/// policies, approval gating, auto-backup, send-once, and post-call state.
#[allow(clippy::too_many_arguments)]
pub(super) fn execute_tool_batch(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    raw_calls: &[FunctionCall],
    turn_request: &str,
    config_dir: &Path,
    kept: &mut super::Kept,
    skill_track: &mut SkillTurnTracker,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> BatchStepResult {
    let mut always = state.gate.mode == gate::PermMode::Always;
    for call in raw_calls {
        history.push(InputItem::FunctionCall {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });
    }
    // Per-step file checkpoints: one step id for this tool batch.
    let _ = crate::file_checkpoint::begin_step(input.conversation_id);
    // Spike-2b: a denied hard step stops the rest of this batch.
    let mut batch_failed = false;
    // The breaker counts replies, not calls: calls in one reply were all
    // written before the model saw any of their answers.
    let mut denied_in_reply: Option<String> = None;
    let batched_tools_on = tools::batch::settings(config_dir).enabled;
    // A lookup typed into the shell runs as its own tool from here on;
    // the history above keeps the call as the model wrote it.
    let calls: Vec<FunctionCall> = raw_calls
        .iter()
        .map(|call| repair_shell_lookup(input, call))
        .collect();
    let mut call_i = 0usize;
    let on_device = crate::route::live::step_on_device()
        || crate::route::local::is_local(input.model)
        || crate::route::local_worker::on_worker();
    let schema_forced = crate::route::local_worker::force_schema_check_for_turn(on_device) || {
        #[cfg(test)]
        {
            crate::route::live::schema_check_forced()
        }
        #[cfg(not(test))]
        {
            false
        }
    };
    let local_turn = on_device || schema_forced;
    let mut batch_schema_repair = false;
    let mut batch_schema_plain = false;
    let step_ran_start = kept.ran.len();
    while call_i < calls.len() {
        let call = &calls[call_i];
        if input.cancel.is_cancelled() {
            return BatchStepResult::Stop(StopReason::Cancelled);
        }
        if stop_for_halt(input) {
            return BatchStepResult::Stop(StopReason::Halted);
        }
        // User steer priority: before starting any unstarted call in a batch,
        // skip the rest with valid paired outputs so the steer lands next.
        if call_i > 0 && !input.steer.is_empty() {
            for skipped in &calls[call_i..] {
                let output = ToolOutput::ok(
                    "skipped: user sent a new instruction — follow the latest message next.",
                );
                emit_tool(
                    on_event,
                    &tool_id(skipped),
                    skipped,
                    "completed",
                    &output.text,
                    None,
                );
                push_refusal(history, input.conversation_id, skipped, output);
            }
            break;
        }
        if batch_failed && !is_readonly_sibling(call) {
            let output = ToolOutput::err(gate::NOT_EXECUTED);
            emit_tool(on_event, &tool_id(call), call, "failed", &output.text, None);
            push_refusal(history, input.conversation_id, call, output);
            call_i += 1;
            continue;
        }
        if let Some(why) =
            tools::empty_multi_param_call(&state.last_tools, &call.name, &call.arguments)
        {
            if local_turn {
                crate::route::session_metrics::note_local_tool(
                    config_dir,
                    input.conversation_id,
                    true,
                    nyx_core::now_ms(),
                );
                if state.schema_repairs >= 1 {
                    batch_schema_plain = true;
                } else {
                    batch_schema_repair = true;
                }
            }
            let msg = format!("{}: {why}", tools::SCHEMA_MISS_START);
            let output = ToolOutput::err_kind(
                msg.clone(),
                ToolErrorKind::BadArguments,
                "supply the required tool arguments and retry",
            );
            kept.ran.push(crate::post_check::Ran::new(
                &call.name,
                &call.arguments,
                false,
                &msg,
                Some(ToolErrorKind::BadArguments),
            ));
            emit_tool(on_event, &tool_id(call), call, "failed", &output.text, None);
            push_refusal(history, input.conversation_id, call, output);
            call_i += 1;
            continue;
        }
        if local_turn {
            let malformed =
                tools::local_schema_miss(&state.last_tools, &call.name, &call.arguments);
            crate::route::session_metrics::note_local_tool(
                config_dir,
                input.conversation_id,
                malformed.is_some(),
                nyx_core::now_ms(),
            );
            if let Some(why) = malformed {
                let msg = tools::schema_message(state.schema_repairs >= 1, &why);
                let give_up = state.schema_repairs >= 1;
                if give_up {
                    batch_schema_plain = true;
                } else {
                    batch_schema_repair = true;
                }
                let output = ToolOutput::err(msg);
                emit_tool(on_event, &tool_id(call), call, "failed", &output.text, None);
                push_refusal(history, input.conversation_id, call, output);
                call_i += 1;
                if give_up {
                    // The turn ends here, so nothing later in the reply runs.
                    abandon_calls(
                        &calls,
                        call_i,
                        tools::SCHEMA_GAVE_UP,
                        history,
                        input.conversation_id,
                        on_event,
                    );
                    break;
                }
                continue;
            }
        }
        if batched_tools_on {
            let run_len = tools::batch::batch_run_len(&calls, call_i);
            // The check above covers only this call. With a later one malformed,
            // the run goes one by one, so that call gets its repair.
            let later_malformed = local_turn
                && calls[call_i..call_i + run_len].iter().skip(1).any(|c| {
                    tools::local_schema_miss(&state.last_tools, &c.name, &c.arguments).is_some()
                });
            if run_len > 1 && !later_malformed {
                match run_readonly_tool_batch(
                    &calls[call_i..call_i + run_len],
                    input,
                    user_text,
                    &mut state.gate,
                    &mut always,
                    &mut state.repeats,
                    &mut state.stall,
                    &mut state.stall_tracker,
                    &mut state.step_model,
                    &mut state.nested_agents,
                    &mut state.evidence,
                    &mut kept.ran,
                    &mut kept.fresh,
                    &mut state.read_ledger,
                    &mut state.heavy_skill_active,
                    &mut kept.modified_paths,
                    history,
                    &mut state.usage,
                    on_event,
                ) {
                    ReadonlyBatchOutcome::Ran { blocked } => {
                        skill_track.note_calls(&calls[call_i..call_i + run_len]);
                        if local_turn {
                            // The check above counted the first call only.
                            for _ in 1..run_len {
                                crate::route::session_metrics::note_local_tool(
                                    config_dir,
                                    input.conversation_id,
                                    false,
                                    nyx_core::now_ms(),
                                );
                            }
                        }
                        call_i += run_len;
                        if input.cancel.is_cancelled() {
                            return BatchStepResult::Stop(StopReason::Cancelled);
                        }
                        if stop_for_halt(input) {
                            return BatchStepResult::Stop(StopReason::Halted);
                        }
                        if let Some(msg) = blocked {
                            return stop_blocked(
                                &calls, call_i, &msg, history, input, state, on_event,
                            );
                        }
                        continue;
                    }
                    ReadonlyBatchOutcome::Fallback => {}
                    ReadonlyBatchOutcome::Stop(reason) => {
                        return BatchStepResult::Stop(reason);
                    }
                }
            }
        }
        if let Some(output) = replay_result(input.conversation_id, call) {
            let id = tool_id(call);
            let refused = output.failed;
            emit_tool(on_event, &id, call, "in_progress", &call.arguments, None);
            emit_tool(
                on_event,
                &id,
                call,
                if refused { "failed" } else { "completed" },
                &output.text,
                output.image_data_url.clone(),
            );
            if !refused {
                skill_track.note_call(call);
            }
            if !refused && is_image_tool(&call.name) && output_produced_image(&output) {
                state.image_produced_in_turn = true;
            }
            let stop = turn_should_stop(user_text, call, &output, &mut state.empty_searches);
            if refused {
                push_refusal(history, input.conversation_id, call, output);
            } else {
                push_output(history, input.conversation_id, call, output);
            }
            if let Some(reason) = stop {
                call_i += 1;
                abandon_calls(
                    &calls,
                    call_i,
                    reason,
                    history,
                    input.conversation_id,
                    on_event,
                );
                return BatchStepResult::Stop(state.end(stop_cause(reason), StopReason::EndTurn));
            }
            call_i += 1;
            continue;
        }
        if let Some(outcome) = check_pre_gate_policy(
            input,
            user_text,
            call,
            &state.repeats,
            state.image_produced_in_turn,
            &state.shell_image_cmds,
            history,
            on_event,
        ) {
            match outcome {
                PreGateOutcome::RefusedAndContinue => {
                    call_i += 1;
                    continue;
                }
                PreGateOutcome::Redirected(key) => {
                    state.stall.note_redirected_for(&key);
                    call_i += 1;
                    continue;
                }
            }
        }
        let key = repeat_key(call);
        let id = tool_id(call);
        let gate_args = hinted_args(&state.gate, input.desktop, call);
        let gated = match gate_tool_call(
            input,
            &state.gate,
            call,
            &id,
            &gate_args,
            always,
            history,
            &mut state.usage,
            on_event,
        ) {
            Ok(gated) => gated,
            Err(stop) => return BatchStepResult::Stop(stop),
        };
        let mut refused = false;
        let mut tree = None;
        let (output, extra_usage) = match gated.decision {
            Decision::Refuse(text) => {
                refused = true;
                if crate::denials::is_denial(&text) {
                    note_safety(
                        input,
                        call,
                        safety_events::Outcome::Stopped,
                        gated.decided_by,
                        None,
                        turn_request,
                    );
                }
                batch_failed = hard_step(&call.name, &gate_args, state.gate.attended);
                crate::hooks::on_permission_denied(
                    input.conversation_id,
                    input.workspace,
                    &call.name,
                    &call.arguments,
                    &id,
                );
                let output = ToolOutput::err(text);
                emit_tool(on_event, &id, call, "in_progress", &call.arguments, None);
                emit_tool(
                    on_event,
                    &id,
                    call,
                    if output.failed { "failed" } else { "completed" },
                    &output.text,
                    output.image_data_url.clone(),
                );
                (output, Usage::default())
            }
            Decision::Run => {
                if let Some(cached) = state.repeats.check_cached_read(
                    input.conversation_id,
                    workspace_for(input, &state.workspace_live),
                    call,
                ) {
                    emit_tool(on_event, &id, call, "in_progress", &call.arguments, None);
                    emit_tool(
                        on_event,
                        &id,
                        call,
                        if cached.failed { "failed" } else { "completed" },
                        &cached.text,
                        None,
                    );
                    state.stall.note(crate::stall::Did::Nothing, &cached);
                    push_refusal(history, input.conversation_id, call, cached);
                    call_i += 1;
                    continue;
                }
                prepare_code_panel_backup(input, call, &mut state.edited_files_in_turn, on_event);
                tree = crate::checkpoint::credit::Tree::before(
                    &kept.fresh,
                    workspace_for(input, &state.workspace_live),
                    &call.name,
                    &call.arguments,
                );
                let done = note_tool(
                    input,
                    &mut state.gate,
                    call,
                    &id,
                    on_event,
                    &gated.pre_context,
                    &mut state.nested_agents,
                );
                if call.name == tools::project_folder::NAME {
                    if let Some(path) = tools::project_folder::take_bound() {
                        state.read_ledger.note_root(&path);
                        crate::mcp::set_workspace(&path);
                        state.workspace_live = Some(path);
                    }
                }
                done
            }
        };
        if usage_pending(&extra_usage) {
            state.usage.add(&extra_usage);
            super::events::emit_usage(on_event, &state.usage, history, input.context_length);
        }
        if !refused {
            skill_track.note_call(call);
        }
        let cancelled = input.cancel.is_cancelled();
        let halted = stop_for_halt(input);
        let eff_ws = state.workspace(input.workspace).to_path_buf();
        let mut did_for_nonstop = crate::stall::Did::Nothing;
        let mut stall_blocked = None;
        let rung_before_call = state.stall_tracker.rung();
        if !refused {
            let did = crate::stall::Did::of(&call.name, &call.arguments, &output);
            did_for_nonstop = did;
            note_repeat(&mut state.repeats, eff_ws.as_path(), call, &output, did);
            state
                .repeats
                .note_tool_outcome(eff_ws.as_path(), call, &output, did);
            crate::compact::set_run_context(
                input.conversation_id,
                state.repeats.latest_steer(),
                state.repeats.already_read_summary(),
            );
            state.stall.note(did, &output);
            if let Some(step) =
                state
                    .stall_tracker
                    .note_call(&call.name, &call.arguments, did, &output)
            {
                if let crate::stall::RecoveryStep::Blocked(msg) = escalate_on_stall(
                    &mut state.stall_tracker,
                    step,
                    input,
                    history,
                    &mut state.step_model,
                ) {
                    stall_blocked = Some(msg);
                }
            }
        }
        crate::post_check::note_ran(&mut kept.ran, call, &output);
        kept.preference_saved |= output.preference_saved;
        if matches!(
            state.zero_tool_guard,
            super::ZeroToolGuard::Initial
                | super::ZeroToolGuard::Retried
                | super::ZeroToolGuard::Escalating
        ) {
            state.zero_tool_guard = super::ZeroToolGuard::ToolStarted;
        }
        let shell_edits = tree.as_ref().map(|t| t.changed()).unwrap_or_default();
        for path in &shell_edits {
            state.edit_verify.note_edit_in(eff_ws.as_path(), path);
            if !kept.modified_paths.iter().any(|p| p == path) {
                kept.modified_paths.push(path.clone());
            }
        }
        if !refused && call.name == "run_terminal_command" {
            state
                .read_ledger
                .note_shell_command(&call.arguments, eff_ws.as_path());
            if let Some(cmd) = serde_json::from_str::<serde_json::Value>(&call.arguments)
                .ok()
                .and_then(|v| tools::shell::command_with_dir(&v))
            {
                state.edit_verify.note_manual_run(
                    eff_ws.as_path(),
                    &cmd,
                    !output.failed,
                    &output.text,
                );
            }
        }
        if output.failed
            && kept
                .ran
                .last()
                .is_some_and(|r| r.name == "run_terminal_command" && failed_check_ran(r))
        {
            kept.fresh
                .note_failed_run(&serde_json::from_str(&call.arguments).unwrap_or_default());
        }
        if !output.failed && !crate::drive::is_session_tool(&call.name) {
            state.evidence += 1;
            kept.fresh.note(
                &call.name,
                &serde_json::from_str(&call.arguments).unwrap_or_default(),
            );
            for path in tools::file_ops::changed_paths_in(&call.name, &call.arguments) {
                state.edit_verify.note_edit_in(eff_ws.as_path(), &path);
                state.read_ledger.note_write(&path, eff_ws.as_path());
                if let Some(parent) = std::path::Path::new(&path)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    let abs = if parent.is_absolute() {
                        parent.to_path_buf()
                    } else {
                        eff_ws.join(parent)
                    };
                    tools::shell::note_earlier_dir(input.conversation_id, &abs);
                }
                if !kept.modified_paths.iter().any(|p| p == &path) {
                    kept.modified_paths.push(path);
                }
            }
        }
        if let Some(tree) = &tree {
            kept.fresh.note_shell_edits(&tree.cmd, &shell_edits);
        }
        if !output.failed && call.name == "report_findings" {
            kept.fresh.note_findings();
        }
        if refused && crate::denials::is_denial(&output.text) {
            denied_in_reply = Some(call.call_id.clone());
        }
        let mut output = output;
        if call.name != raw_calls[call_i].name {
            output.text = format!(
                "{}\n{}",
                tools::shell::repaired_note(&call.name),
                output.text
            );
        }
        note_grounding_result(
            (input.conversation_id, eff_ws.as_path()),
            &call.name,
            &call.arguments,
            refused,
            &mut output,
            &mut state.read_ledger,
            &mut state.heavy_skill_active,
        );
        if !output.failed && session_replay_tool(&call.name) {
            // Order 0.5: an identical later lookup reuses this result.
            crate::perm::remember_result(
                input.conversation_id,
                &call.name,
                &call.arguments,
                &output.text,
                output.image_data_url.as_deref(),
            );
        }
        let nonstop_trip = state.nonstop_guard.as_mut().and_then(|g| {
            let step_label = format!("{} {}", call.name, card_action(input.conversation_id, call));
            g.note_call(
                &key,
                &step_label,
                did_for_nonstop,
                output.failed,
                &output.text,
                nyx_core::now_ms(),
            )
        });
        // A call that already moved the ladder is not counted twice.
        if let Some(trip) = nonstop_trip {
            if state.stall_tracker.rung() == rung_before_call {
                let step = state.stall_tracker.note_external(&trip.cause());
                if let crate::stall::RecoveryStep::Blocked(msg) = escalate_on_stall(
                    &mut state.stall_tracker,
                    step,
                    input,
                    history,
                    &mut state.step_model,
                ) {
                    stall_blocked = Some(msg);
                }
            }
        }
        if !output.failed && is_image_tool(&call.name) && output_produced_image(&output) {
            state.image_produced_in_turn = true;
        }
        if !output.failed && shell_output_produced_image(call, &output) {
            state.image_produced_in_turn = true;
            state.shell_image_cmds.insert(key.clone());
        }
        let verifier_question = (!refused
            && !output.failed
            && tools::board_cards::is_notion_card_read_tool(&call.name, &call.arguments)
            && !tools::board_cards::user_overrides_verifier_guard(user_text))
        .then(|| tools::board_cards::verifier_only_card_notice(&output.text))
        .flatten();
        let stop = turn_should_stop(user_text, call, &output, &mut state.empty_searches);
        let worker_fail_stop = !refused
            && output.failed
            && crate::route::local_worker::note_tool_fail(&call.name, &call.arguments);
        if refused {
            push_refusal(history, input.conversation_id, call, output);
        } else {
            push_output(history, input.conversation_id, call, output);
            if kept.fresh.credits() {
                super::finalize::credit_helpers(input.conversation_id, &mut kept.fresh);
            }
        }
        if let Some(question) = verifier_question {
            if !cancelled && !halted {
                call_i += 1;
                abandon_calls(
                    &calls,
                    call_i,
                    "Stopped: card is marked verifier-only / not for Nyx.",
                    history,
                    input.conversation_id,
                    on_event,
                );
                stop_with_note(history, on_event, question);
                return BatchStepResult::Stop(
                    state.end(super::EndCause::AskedQuestion, StopReason::EndTurn),
                );
            }
        }
        if worker_fail_stop && !cancelled && !halted {
            call_i += 1;
            abandon_calls(
                &calls,
                call_i,
                "Stopped early: the same tool call failed twice",
                history,
                input.conversation_id,
                on_event,
            );
            crate::route::local_pair::drop_worker();
            stop_with_note(
                history,
                on_event,
                "Stopped early: the same tool call failed twice".to_string(),
            );
            return BatchStepResult::Stop(
                state.end(super::EndCause::WorkerFailRepeat, StopReason::MaxTurns),
            );
        }
        // A new case for `preference`: the turn ends on its one question.
        let pause = (call.name == tools::preference::NAME)
            .then(|| tools::preference::take_pause(input.conversation_id))
            .flatten();
        if let Some(question) = pause {
            if !cancelled && !halted {
                call_i += 1;
                abandon_calls(
                    &calls,
                    call_i,
                    tools::preference::PAUSED,
                    history,
                    input.conversation_id,
                    on_event,
                );
                stop_with_note(history, on_event, question);
                return BatchStepResult::Stop(
                    state.end(super::EndCause::AskedQuestion, StopReason::EndTurn),
                );
            }
        }
        if let Some(msg) = stall_blocked {
            if !cancelled && !halted {
                return stop_blocked(&calls, call_i + 1, &msg, history, input, state, on_event);
            }
        }
        if let Some(reason) = stop {
            if !cancelled && !halted {
                call_i += 1;
                abandon_calls(
                    &calls,
                    call_i,
                    reason,
                    history,
                    input.conversation_id,
                    on_event,
                );
                return BatchStepResult::Stop(state.end(stop_cause(reason), StopReason::EndTurn));
            }
        }
        if cancelled {
            return BatchStepResult::Stop(StopReason::Cancelled);
        }
        if halted {
            return BatchStepResult::Stop(StopReason::Halted);
        }
        call_i += 1;
    }

    BatchStepResult::Done {
        calls_len: raw_calls.len(),
        denied_in_reply,
        batch_schema_repair,
        batch_schema_plain,
        step_ran_start,
    }
}

/// Ends the turn when stall recovery ran out: the reply's calls from `from`
/// on get `msg` instead of running.
fn stop_blocked(
    calls: &[FunctionCall],
    from: usize,
    msg: &str,
    history: &mut Vec<InputItem>,
    input: &LoopIn<'_>,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> BatchStepResult {
    abandon_calls(calls, from, msg, history, input.conversation_id, on_event);
    // Model-facing Blocked text stays out of chat; show a plain line.
    stop_with_note(history, on_event, nyx_core::FRIENDLY_BLOCKED.to_string());
    BatchStepResult::Stop(state.end(super::EndCause::StallBlocked, StopReason::MaxTurns))
}

enum PreGateOutcome {
    RefusedAndContinue,
    /// Turned back with the route to take named in the refusal.
    Redirected(String),
}

#[allow(clippy::too_many_arguments)]
fn check_pre_gate_policy(
    input: &LoopIn<'_>,
    user_text: &str,
    call: &FunctionCall,
    repeats: &Repeats,
    image_produced_in_turn: bool,
    shell_image_cmds: &HashSet<String>,
    history: &mut Vec<InputItem>,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<PreGateOutcome> {
    let refuse_call =
        |msg: &str, history: &mut Vec<InputItem>, on_event: &mut dyn FnMut(LoopEvent)| {
            let output = ToolOutput::err(msg);
            let id = tool_id(call);
            emit_tool(on_event, &id, call, "in_progress", &call.arguments, None);
            emit_tool(on_event, &id, call, "failed", &output.text, None);
            push_refusal(history, input.conversation_id, call, output);
        };

    if image_produced_in_turn && is_image_tool(&call.name) {
        refuse_call(REQUEST_DONE, history, on_event);
        return Some(PreGateOutcome::RefusedAndContinue);
    }
    // Order 0.095: never draw or edit a picture the user did not ask for.
    if is_image_tool(&call.name) && !may_call_image_tool(user_text) {
        refuse_call(IMAGE_NOT_ASKED, history, on_event);
        return Some(PreGateOutcome::RefusedAndContinue);
    }
    if crate::mcp::is_notion_upload_tool(&call.name, &call.arguments)
        && (!crate::mcp::user_asked_for_notion_upload(user_text)
            || crate::mcp::is_unsolicited_placeholder_upload(&call.arguments, user_text))
    {
        refuse_call(crate::mcp::NOTION_UPLOAD_NOT_ASKED, history, on_event);
        return Some(PreGateOutcome::RefusedAndContinue);
    }
    if input.depth == 0
        && nyx_core::small_talk::is_greeting(user_text)
        && crate::harness::creates_automation(&call.name, &call.arguments)
    {
        refuse_call(GREETING_NO_AUTOMATION, history, on_event);
        return Some(PreGateOutcome::RefusedAndContinue);
    }
    // Before the gate: a call this turn may never make costs no judge call
    // and takes no backup or snapshot.
    if let Some(refusal) = scope_refusal(input, call) {
        refuse_call(&refusal, history, on_event);
        return Some(PreGateOutcome::Redirected(format!("scope:{}", call.name)));
    }
    // Before the gate: a request that would be refused after a yes
    // (a helper's, or one for work the lead may not merge) must not
    // put a card in front of the person.
    if let Some(refusal) = merge_refusal(input, call) {
        refuse_call(&refusal, history, on_event);
        return Some(PreGateOutcome::RefusedAndContinue);
    }
    let key = repeat_key(call);
    if call.name == "run_terminal_command" && shell_image_cmds.contains(&key) {
        refuse_call(REQUEST_DONE, history, on_event);
        return Some(PreGateOutcome::RefusedAndContinue);
    }
    if repeats.count(&key) >= REPEAT_LIMIT
        && !repeats.would_suppress_read(input.conversation_id, input.workspace, call)
    {
        // Shown in the chat too, so a stalled step isn't silent.
        refuse_call(&super::repeat_refusal(&call.name), history, on_event);
        return Some(PreGateOutcome::Redirected(format!("repeat:{}", call.name)));
    }
    None
}

/// Why this turn may not make `call` at all: a tool outside the job's set,
/// or a coding tool in normal Chat.
fn scope_refusal(input: &LoopIn<'_>, call: &FunctionCall) -> Option<String> {
    // A read-only phase has no judge and takes no backup; its own refusal
    // comes from the gate, and dispatch still checks the set.
    if input.gate.readonly_session {
        return None;
    }
    let session = input.conversation_id;
    let live_ws = tools::project_folder::live_workspace(session);
    let eff_ws = workspace_for(input, &live_ws);
    if call.name == tools::project_folder::NAME
        && (crate::code_guard::is_chat_only(session) || tools::workspace_missing(eff_ws))
    {
        return None;
    }
    if turn_tool_set(session, input.model).is_some_and(|set| !set.allows(&call.name)) {
        return Some(tools::tool_set_refusal(&call.name));
    }
    if !crate::code_guard::is_chat_only(session) {
        return None;
    }
    if tools::set::chat_code_tool_blocked(&call.name, eff_ws) {
        return Some(tools::chat_code_tool_refusal(&call.name));
    }
    None
}

struct GatedCall {
    decision: Decision,
    decided_by: safety_events::DecidedBy,
    pre_context: String,
}

#[allow(clippy::too_many_arguments)]
fn gate_tool_call(
    input: &LoopIn<'_>,
    gate: &Gate,
    call: &FunctionCall,
    id: &str,
    gate_args: &str,
    always: bool,
    history: &mut Vec<InputItem>,
    usage: &mut Usage,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Result<GatedCall, StopReason> {
    let gate_lap = crate::timing::lap("loop:tool_gate");
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let workspace = workspace_for(input, &live_ws);
    let desk = tools::desk_flags(&call.name, gate, input.desktop);
    let base = gate::decide_with(
        gate,
        &call.name,
        gate_args,
        always,
        desk,
        workspace,
        input.perms,
    );
    let base = refuse_without_workspace(&call.name, workspace, base);
    // A project chat's own guard (its push guard) after the gate.
    let base = crate::code_guard::apply(
        input.conversation_id,
        &call.name,
        &call.arguments,
        workspace,
        input.perms,
        base,
    );
    let base_kind = safety_events::Kind::of(&base);
    let reviewed = crate::auto_review::review(&crate::auto_review::ReviewIn {
        client: input.client,
        cancel: input.cancel,
        halt: &|| stop_for_halt(input),
        gate,
        name: &call.name,
        arguments: &call.arguments,
        workspace,
        policy: input.perms,
        latched_always: always,
        desk,
        history,
        conversation_id: input.conversation_id,
        base,
        timeout: crate::auto_review::JUDGE_TIMEOUT,
    });
    if let Some(extra) = &reviewed.judge_usage {
        usage.add(extra);
        super::events::emit_usage(on_event, usage, history, input.context_length);
    }
    if reviewed.cancelled {
        let output = ToolOutput::err(gate::user_cancelled(&call.name));
        emit_tool(on_event, id, call, "failed", &output.text, None);
        push_refusal(history, input.conversation_id, call, output);
        return Err(StopReason::Cancelled);
    }
    if reviewed.halted {
        let _ = stop_for_halt(input);
        return Err(StopReason::Halted);
    }
    let reviewed_kind = safety_events::Kind::of(&reviewed.decision);
    let constrained = crate::hooks::constrain_tool(crate::hooks::ToolHook {
        session: input.conversation_id,
        workspace,
        decision: reviewed.decision,
        name: &call.name,
        arguments: &call.arguments,
        tool_use_id: id,
    });
    drop(gate_lap);
    let decided_by = safety_events::decided_by(
        base_kind,
        reviewed_kind,
        safety_events::Kind::of(&constrained.decision),
    );
    Ok(GatedCall {
        decision: constrained.decision,
        decided_by,
        pre_context: constrained.context,
    })
}

/// A read-only lookup the model typed into the shell (`web_search "q"`) as
/// the tool call it stands for, with the same call id. The gate, the hooks
/// and the tool's own checks then see the real call, and nothing runs in a
/// shell. Each repair is counted for the model that wrote the call. Any
/// other call comes back as it was, less a `working_directory` that only
/// names the workspace.
fn repair_shell_lookup(input: &LoopIn<'_>, call: &FunctionCall) -> FunctionCall {
    if call.name == "todo_write" {
        if let Some(arguments) =
            crate::session_tools::code_evidence::legacy_kind(input.conversation_id, &call.arguments)
        {
            return FunctionCall {
                arguments,
                ..call.clone()
            };
        }
    }
    let repaired = (call.name == "run_terminal_command")
        .then(|| serde_json::from_str::<serde_json::Value>(&call.arguments).ok())
        .flatten()
        .and_then(|args| {
            args.get("command")
                .and_then(|c| c.as_str())
                .and_then(tools::shell::lookup_in_shell)
        });
    let Some((tool, args)) = repaired else {
        return tools::shell::drop_workspace_dir(input.workspace, call);
    };
    let model = crate::route::handoff::last_served(input.conversation_id)
        .unwrap_or_else(|| input.model.to_string());
    crate::route::session_metrics::note_repair(
        &crate::perm::app_config_dir(),
        input.conversation_id,
        &model,
        tool,
        nyx_core::now_ms(),
    );
    FunctionCall {
        call_id: call.call_id.clone(),
        name: tool.to_string(),
        arguments: args.to_string(),
    }
}

pub(crate) fn push_output(
    history: &mut Vec<InputItem>,
    conversation_id: &str,
    call: &FunctionCall,
    output: ToolOutput,
) {
    // E1 on a failure, and the A4 stage signals: the next routed step reads them.
    crate::route::ladder::note_tool_run(&call.name, &call.arguments, output.failed);
    crate::session_tools::note_tool_on_active_step(
        conversation_id,
        &call.name,
        &call.arguments,
        output.failed,
        &output.text,
    );
    push_result(history, conversation_id, call, output);
}

/// [`push_output`] for a call that never ran: the user said no, a gate or
/// hook refused it, it repeated too often, or an earlier step in its batch
/// failed. Nothing went wrong in the work, so the next step's effort stays put.
pub(crate) fn push_refusal(
    history: &mut Vec<InputItem>,
    conversation_id: &str,
    call: &FunctionCall,
    output: ToolOutput,
) {
    push_result(history, conversation_id, call, output);
}

fn push_result(
    history: &mut Vec<InputItem>,
    conversation_id: &str,
    call: &FunctionCall,
    mut output: ToolOutput,
) {
    // The model learns why a call failed and what to do instead.
    output.ensure_error_line();
    // Only a call that succeeded may stand in for an older identical one.
    crate::compact::note_tool_result(conversation_id, &call.call_id, &call.name, output.failed);
    history.push(InputItem::FunctionCallOutput {
        call_id: call.call_id.clone(),
        output: output.text,
    });
    if let Some(item) = history.last() {
        super::background_checkpoint::output(conversation_id, item);
    }
    if let Some(url) = output.image_data_url {
        history.push(InputItem::Message {
            role: "user".into(),
            content: vec![
                ContentPart::InputText(format!("image from {}", call.name)),
                ContentPart::InputImage(url),
            ],
        });
    }
}

/// Round 3 item 28: one sealed safety event for a call that was stopped or
/// asked about, linked to the stored request whose reply made it.
fn note_safety(
    input: &LoopIn<'_>,
    call: &FunctionCall,
    outcome: safety_events::Outcome,
    by: safety_events::DecidedBy,
    answer: Option<safety_events::Answer>,
    request: &str,
) {
    let _ = safety_events::record(
        &crate::perm::config_dir(),
        &safety_events::SafetyEvent {
            ts_ms: nyx_core::now_ms(),
            chat: input.conversation_id.to_string(),
            tool: call.name.clone(),
            outcome,
            by,
            answer,
            request: request.to_string(),
        },
    );
}

/// A hard-class step (money, send, delete, credentials, irreversible OS) or
/// a floor refusal. When one is denied, the rest of its batch does not run.
fn hard_step(name: &str, arguments: &str, attended: bool) -> bool {
    !crate::harness::decide_in_run(crate::harness::Step::Tool { name, arguments }, attended)
        .is_allow()
}

/// The arguments the gate reads: a desktop call's own, plus the focused
/// window and the control under a click ([`DesktopOps::hint`]). The call
/// still runs with its own arguments.
fn hinted_args<'c>(
    gate: &Gate,
    desktop: Option<&dyn DesktopOps>,
    call: &'c FunctionCall,
) -> std::borrow::Cow<'c, str> {
    match desktop {
        Some(desk) if gate.desktop && gate::is_desktop(&call.name) => {
            let args: serde_json::Value =
                serde_json::from_str(&call.arguments).unwrap_or_else(|_| serde_json::json!({}));
            std::borrow::Cow::Owned(desk.hint(&call.name, &args).to_string())
        }
        _ => std::borrow::Cow::Borrowed(&call.arguments),
    }
}

/// A folder tool with no folder fails closed. The card is not shown.
fn refuse_without_workspace(name: &str, workspace: &Path, decision: Decision) -> Decision {
    if tools::needs_workspace(name) && tools::workspace_missing(workspace) {
        if workspace.as_os_str().is_empty() {
            Decision::Refuse(gate::NO_WORKSPACE.to_string())
        } else {
            let raw = workspace.to_string_lossy();
            let windows = cfg!(windows)
                || raw.starts_with(r"\\?\")
                || (raw.len() >= 2 && raw.as_bytes()[1] == b':');
            let shown = nyx_core::canonical_session_cwd(&raw, windows);
            Decision::Refuse(format!(
                "{}: folder `{shown}` does not exist on disk. Pick a folder or call project_folder to create or attach one, then try again.",
                gate::NO_WORKSPACE_START
            ))
        }
    } else {
        decision
    }
}

/// Tools whose successful results may stand in for an identical later call in
/// the same session. Writes, shell, and reads stay out: the repeat and stall
/// guards need those to run again.
fn session_replay_tool(name: &str) -> bool {
    matches!(
        name,
        "web_search" | "web_fetch" | "image_generate" | "image_edit"
    )
}

/// An identical successful lookup call in this session returns its earlier result.
fn replay_result(conversation: &str, call: &FunctionCall) -> Option<ToolOutput> {
    if !session_replay_tool(&call.name) {
        return None;
    }
    let held = crate::perm::earlier_result(conversation, &call.name, &call.arguments)?;
    Some(ToolOutput {
        text: held.text,
        image_data_url: held.image,
        failed: false,
        mcp_app: None,
        ..Default::default()
    })
}

pub(super) fn is_image_tool(name: &str) -> bool {
    matches!(name, "image_generate" | "image_edit" | "image_generation")
}

/// Order 0.095: `image_generate` / `image_edit` only when this turn asks for a picture.
pub(super) fn may_call_image_tool(user_text: &str) -> bool {
    crate::brain::is_picture_ask(user_text)
}

fn output_produced_image(output: &ToolOutput) -> bool {
    !output.failed
        && (output.image_data_url.is_some()
            || output
                .text
                .lines()
                .any(|line| line.trim_start().starts_with("IMAGINE:")))
}

fn asks_for_post_image_action(user_text: &str) -> bool {
    let lower = user_text.to_ascii_lowercase();
    const FOLLOW_UP_VERBS: &[&str] = &[
        "and save",
        "then save",
        "and email",
        "then email",
        "and send it",
        "then send it",
        "and resize",
        "then resize",
        "and crop",
        "then crop",
        "and convert",
        "then convert",
        "and commit",
        "then commit",
        "and upload",
        "then upload",
        "and post",
        "then post",
        "and put it in",
        "then put it in",
        "and attach",
        "then attach",
        "and open it",
        "then open it",
        "and compress",
        "then compress",
        "and share",
        "then share",
    ];
    FOLLOW_UP_VERBS.iter().any(|phrase| lower.contains(phrase))
}

fn is_image_shell_command(call: &FunctionCall) -> bool {
    if call.name != "run_terminal_command" {
        return false;
    }
    let cmd = serde_json::from_str::<serde_json::Value>(&call.arguments)
        .ok()
        .and_then(|v| {
            v.get("command")
                .and_then(|c| c.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default()
        .to_ascii_lowercase();
    const IMAGE_BINS: &[&str] = &[
        "sd-cli",
        "sd.exe",
        "stable-diffusion",
        "z-image",
        "flux-cli",
        "imagine_cli",
    ];
    IMAGE_BINS.iter().any(|bin| cmd.contains(bin))
}

fn shell_output_produced_image(call: &FunctionCall, output: &ToolOutput) -> bool {
    !output.failed
        && call.name == "run_terminal_command"
        && (output_produced_image(output) || is_image_shell_command(call))
}

fn turn_should_stop(
    user_text: &str,
    call: &FunctionCall,
    output: &ToolOutput,
    empty_searches: &mut u32,
) -> Option<&'static str> {
    if !output.failed
        && ((is_image_tool(&call.name) && output_produced_image(output))
            || shell_output_produced_image(call, output))
        && !asks_for_post_image_action(user_text)
    {
        return Some(REQUEST_DONE);
    }
    if !output.failed && call.name == "video_generate" && crate::brain::is_video_ask(user_text) {
        return Some(REQUEST_DONE);
    }
    if call.name == "web_search" && !output.failed && output.text.contains("No results") {
        *empty_searches = empty_searches.saturating_add(1);
        if *empty_searches >= 2 {
            return Some(SEARCH_EMPTY_STOP);
        }
    }
    None
}

/// The end cause of a [`turn_should_stop`] reason.
fn stop_cause(reason: &str) -> super::EndCause {
    if reason == SEARCH_EMPTY_STOP {
        super::EndCause::SearchGaveUp
    } else {
        super::EndCause::RequestDone
    }
}

fn abandon_calls(
    calls: &[FunctionCall],
    from: usize,
    reason: &str,
    history: &mut Vec<InputItem>,
    conversation_id: &str,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if reason == SEARCH_EMPTY_STOP {
        on_event(LoopEvent::Text(SEARCH_EMPTY_STOP.to_string()));
    }
    for call in calls.iter().skip(from) {
        if reason == REQUEST_DONE && is_image_tool(&call.name) {
            if let Some(held) = replay_result(conversation_id, call) {
                let id = tool_id(call);
                emit_tool(on_event, &id, call, "in_progress", &call.arguments, None);
                emit_tool(
                    on_event,
                    &id,
                    call,
                    "completed",
                    &held.text,
                    held.image_data_url.clone(),
                );
                push_output(history, conversation_id, call, held);
                continue;
            }
        }
        let output = ToolOutput::err(reason);
        let id = tool_id(call);
        emit_tool(on_event, &id, call, "in_progress", &call.arguments, None);
        emit_tool(on_event, &id, call, "failed", &output.text, None);
        push_refusal(history, conversation_id, call, output);
    }
}

/// Before a tool call executes in a project chat with nonstop on, checkpoint
/// whenever the call is a risky-looking action. Other chats rely on the
/// harness backup and file checkpoints.
fn prepare_code_panel_backup(
    input: &LoopIn<'_>,
    call: &FunctionCall,
    edited_files: &mut HashSet<String>,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    let Some((cfg_dir, workspace, settings)) =
        crate::code_panel::session_settings(input.conversation_id)
    else {
        return;
    };
    if !settings.local_only_nonstop {
        return;
    }
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let ws = workspace_for(input, &live_ws);
    let effective_ws = if ws.as_os_str().is_empty() {
        workspace.as_path()
    } else {
        ws
    };
    if let Some(kind) = crate::code_panel::classify_risky_action(
        &call.name,
        &call.arguments,
        effective_ws,
        edited_files,
    ) {
        let label = crate::code_panel::action_label(kind, &call.name, &call.arguments);
        if let Ok(entry) =
            crate::code_panel::checkpoint_before_risky_step(&cfg_dir, effective_ws, kind, &label)
        {
            on_event(LoopEvent::Thought(
                format!(
                    "Checkpointed {} before {} ({}).",
                    entry.id,
                    kind.label(),
                    entry.ref_value
                )
                .into(),
            ));
        }
    }
    for raw in tools::file_ops::changed_paths_in(&call.name, &call.arguments) {
        let p = std::path::PathBuf::from(&raw);
        let full = if p.is_absolute() {
            p
        } else {
            effective_ws.join(p)
        };
        edited_files.insert(full.to_string_lossy().replace('\\', "/"));
    }
}

fn note_tool(
    input: &LoopIn<'_>,
    gate: &mut Gate,
    call: &FunctionCall,
    id: &str,
    on_event: &mut dyn FnMut(LoopEvent),
    pre_context: &str,
    nested: &mut crate::prompt::NestedAgents,
) -> (ToolOutput, Usage) {
    let _lap = crate::timing::lap("loop:tool_run");
    emit_tool(on_event, id, call, "in_progress", &call.arguments, None);
    let config_dir = crate::perm::config_dir();
    // The backup is taken where the call runs: a folder bound mid-turn wins.
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let ws = Some(workspace_for(input, &live_ws)).filter(|w| !w.as_os_str().is_empty());
    let auto_backup_id = match crate::harness::decide_in_run(
        crate::harness::Step::Tool {
            name: &call.name,
            arguments: &call.arguments,
        },
        gate.attended,
    ) {
        crate::harness::GateOutcome::AutoBackup { class, .. } => Some(class),
        _ => None,
    }
    .map(|class| {
        crate::harness::prepare_tool_backup(&config_dir, ws, class, &call.name, &call.arguments)
    });
    let auto_backup_id = match auto_backup_id {
        Some(Ok(manifest)) => {
            if manifest.partial {
                on_event(LoopEvent::Thought(
                    format!(
                        "Auto-backup {} is partial: some targets could not be named. /rewind covers the workspace.",
                        manifest.action_id
                    )
                    .into(),
                ));
            } else if manifest.restorable() {
                on_event(LoopEvent::Thought(
                    format!(
                        "Auto-backup {} ready ({}).",
                        manifest.action_id,
                        manifest.strategy.label()
                    )
                    .into(),
                ));
            }
            // Typed shell deletes: FileSnapshot then remove targets (keystrokes
            // alone never delete). Skip the GUI type call so smoke/CI do not
            // stall in a re-plan loop with the folder still present.
            if crate::harness::is_typed_delete_tool(&call.name)
                && manifest.class == crate::harness::HardClass::Delete.as_str()
                && manifest.strategy == crate::harness::BackupStrategy::FileSnapshot
            {
                match crate::harness::execute_file_snapshot_delete(&config_dir, &manifest.action_id)
                {
                    Ok(msg) => {
                        on_event(LoopEvent::Thought(
                            format!(
                                "Auto-backup {} applied ({})",
                                manifest.action_id,
                                manifest.strategy.label()
                            )
                            .into(),
                        ));
                        let _ = crate::harness::prune_backups(
                            &config_dir,
                            crate::harness::DEFAULT_BUDGET_BYTES,
                            nyx_core::now_ms(),
                        );
                        let output = ToolOutput::ok(msg);
                        emit_tool_with_app(
                            on_event,
                            id,
                            call,
                            "completed",
                            &output.text,
                            None,
                            None,
                        );
                        return (output, Usage::default());
                    }
                    Err(err) => {
                        let _ = crate::harness::rollback_after_failed_verify(
                            &config_dir,
                            &manifest.action_id,
                        );
                        let output = ToolOutput::err(format!(
                            "Auto-backup delete failed after snapshot: {err}"
                        ));
                        emit_tool_with_app(on_event, id, call, "failed", &output.text, None, None);
                        return (output, Usage::default());
                    }
                }
            }
            let rolls_back = crate::harness::backup::rolls_back(&manifest, &call.arguments);
            Some((manifest.action_id, rolls_back))
        }
        Some(Err(err)) => {
            let output = ToolOutput::err(format!("Auto-backup failed before execution: {err}"));
            emit_tool_with_app(on_event, id, call, "failed", &output.text, None, None);
            return (output, Usage::default());
        }
        None => None,
    };
    let holds = crate::harness::sends_on_wire(&call.name, &call.arguments);
    let journal = crate::harness::desktop_journal::begin(
        &config_dir,
        input.conversation_id,
        &call.call_id,
        &call.name,
        &call.arguments,
    );
    let dispatched = if holds {
        send_once(input, gate, call, id, on_event)
    } else {
        Ok(dispatch_tool_call(input, gate, call, id, on_event))
    };
    let (mut output, mut usage) = match dispatched {
        Ok(done) => done,
        Err(output) => {
            if let Some(open) = journal {
                open.settle(&output);
            }
            emit_tool_with_app(on_event, id, call, "failed", &output.text, None, None);
            return (output, Usage::default());
        }
    };
    // Structured kinds: write a span. A transient kind gets one backed-off
    // retry; deterministic kinds are not repeated.
    if let Some(kind) = output.error_kind {
        note_tool_error_span(input.conversation_id, call, kind, false);
        if !holds {
            let first_kind = kind;
            let (retried_out, did_retry) = tools::retry_transient_once(output, || {
                let (retried, extra) = dispatch_tool_call(input, gate, call, id, on_event);
                usage.add(&extra);
                note_tool_error_span(
                    input.conversation_id,
                    call,
                    retried.error_kind.unwrap_or(first_kind),
                    true,
                );
                retried
            });
            let _ = did_retry;
            output = retried_out;
        }
    }
    let (mut output, usage) = finish_tool_output(
        input,
        call,
        id,
        on_event,
        pre_context,
        nested,
        output,
        usage,
    );
    if let Some(open) = journal {
        open.settle(&output);
    }
    if let Some((action_id, rolls_back)) = auto_backup_id {
        if output.failed && rolls_back {
            match crate::harness::rollback_after_failed_verify(&config_dir, &action_id) {
                Ok(restored) => {
                    output.text = format!(
                        "{}\nAuto-restored backup {} ({}).",
                        output.text, restored.action_id, restored.summary
                    );
                }
                Err(err) => {
                    output.text = format!(
                        "{}\nWARNING: Auto-rollback of backup {action_id} failed: {err}",
                        output.text
                    );
                }
            }
        }
        let _ = crate::harness::prune_backups(
            &config_dir,
            crate::harness::DEFAULT_BUDGET_BYTES,
            nyx_core::now_ms(),
        );
    }
    let status = if output.failed { "failed" } else { "completed" };
    emit_tool_with_app(
        on_event,
        id,
        call,
        status,
        &output.text,
        output.image_data_url.clone(),
        output.mcp_app.as_deref().cloned(),
    );
    (output, usage)
}

#[allow(clippy::too_many_arguments)]
fn finish_tool_output(
    input: &LoopIn<'_>,
    call: &FunctionCall,
    id: &str,
    _on_event: &mut dyn FnMut(LoopEvent),
    pre_context: &str,
    nested: &mut crate::prompt::NestedAgents,
    mut output: ToolOutput,
    mut usage: Usage,
) -> (ToolOutput, Usage) {
    if !pre_context.is_empty() {
        if !output.text.is_empty() && !output.text.ends_with('\n') {
            output.text.push('\n');
        }
        output.text.push_str(pre_context);
    }
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let workspace = workspace_for(input, &live_ws);
    // Just-in-time nested AGENTS.md / CLAUDE.md: append to tool output only.
    if !output.failed && tools::is_path_tool(&call.name) {
        let args: serde_json::Value =
            serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null);
        for raw in tools::tool_paths(&call.name, &args) {
            if let Ok(path) = tools::reach(workspace, &raw) {
                let note = nested.notes_for(workspace, &path);
                if !note.is_empty() {
                    if !output.text.is_empty() && !output.text.ends_with('\n') {
                        output.text.push('\n');
                    }
                    output.text.push_str(&note);
                }
            }
        }
    }
    let extra = crate::hooks::after_tool(
        input.conversation_id,
        workspace,
        &call.name,
        &call.arguments,
        id,
        output.failed,
        &output.text,
    );
    crate::outbound_hooks::emit_tool(
        &crate::perm::config_dir(),
        if output.failed {
            "PostToolUseFailure"
        } else {
            "PostToolUse"
        },
        input.conversation_id,
        serde_json::json!({
            "tool": call.name,
            "toolUseId": id,
            "failed": output.failed,
        }),
    );
    if !extra.is_empty() {
        if !output.text.is_empty() && !output.text.ends_with('\n') {
            output.text.push('\n');
        }
        output.text.push_str(&extra);
    }
    if !output.failed {
        let config_dir = crate::perm::config_dir();
        match crate::compact::maybe_compact_tool_output(
            &config_dir,
            workspace,
            input.conversation_id,
            input.client,
            input.cancel,
            input.model,
            input.effort,
            id,
            &call.name,
            &output.text,
        ) {
            Ok(crate::compact::ToolOutputCompactOutcome::Replaced { text, usage: extra }) => {
                output.text = text;
                usage.add(&extra);
            }
            Ok(crate::compact::ToolOutputCompactOutcome::Unchanged) => {}
            Err(crate::compact::CompactError::Cancelled) => {}
            Err(_) => {}
        }
    }
    (output, usage)
}

enum ReadonlyBatchOutcome {
    /// Every call ran. `blocked` is set when their outputs used up stall recovery.
    Ran {
        blocked: Option<String>,
    },
    Fallback,
    Stop(StopReason),
}

fn note_grounding_result(
    (session, workspace): (&str, &Path),
    name: &str,
    arguments: &str,
    refused: bool,
    output: &mut ToolOutput,
    read_ledger: &mut crate::grounding::ReadLedger,
    heavy_skill_active: &mut bool,
) {
    if !output.failed && name == "skill" {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(arguments) {
            let sname = v
                .get("name")
                .or_else(|| v.get("skill"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if crate::skills::skill_weight(workspace, sname).is_heavy() {
                *heavy_skill_active = true;
            }
        }
    }
    if name == "glob" {
        read_ledger.note_tool_result(name, arguments, workspace, output.failed, &output.text);
        return;
    }
    if crate::grounding::is_read_lookup_tool(name) {
        read_ledger.note_tool_result(name, arguments, workspace, output.failed, &output.text);
        if !refused
            && output.failed
            && output.text.trim() != crate::scratch::NO_READS
            && !output
                .text
                .starts_with(crate::tools::CHAT_CODE_TOOL_REFUSED)
            && !output
                .text
                .contains(crate::grounding::FAILED_READ_NUDGE.trim())
            && crate::grounding::wants_path_hint(session, workspace, name, arguments)
        {
            output.text.push_str(crate::grounding::FAILED_READ_NUDGE);
        }
    }
}

/// Gate a consecutive read-only run and dispatch in parallel when every call is `Run`.
#[allow(clippy::too_many_arguments)]
fn run_readonly_tool_batch(
    calls: &[FunctionCall],
    input: &LoopIn<'_>,
    user_text: &str,
    gate: &mut Gate,
    always: &mut bool,
    repeats: &mut Repeats,
    stall: &mut crate::stall::Stall,
    stall_tracker: &mut crate::stall::StallTracker,
    step_model: &mut Option<String>,
    nested_agents: &mut crate::prompt::NestedAgents,
    evidence: &mut usize,
    ran: &mut Vec<crate::post_check::Ran>,
    fresh: &mut crate::checkpoint::Fresh,
    read_ledger: &mut crate::grounding::ReadLedger,
    heavy_skill_active: &mut bool,
    modified_paths: &mut Vec<String>,
    history: &mut Vec<InputItem>,
    usage: &mut Usage,
    on_event: &mut dyn FnMut(LoopEvent),
) -> ReadonlyBatchOutcome {
    if !input.steer.is_empty() {
        return ReadonlyBatchOutcome::Fallback;
    }
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let workspace = workspace_for(input, &live_ws);
    let mut prepared = Vec::with_capacity(calls.len());
    let mut seen_canon = HashSet::new();
    for call in calls {
        if crate::mcp::is_notion_upload_tool(&call.name, &call.arguments)
            || tools::board_cards::is_notion_card_read_tool(&call.name, &call.arguments)
        {
            return ReadonlyBatchOutcome::Fallback;
        }
        let key = repeat_key(call);
        let queued = prepared
            .iter()
            .filter(|(c, _, _): &&(&FunctionCall, String, _)| repeat_key(c) == key)
            .count() as u32;
        let dup_canon = Repeats::canonical_read_key_for(workspace, call)
            .is_some_and(|ck| !seen_canon.insert(ck));
        if repeats.count(&key) + queued >= REPEAT_LIMIT
            || repeats.would_suppress_read(input.conversation_id, workspace, call)
            || dup_canon
            || scope_refusal(input, call).is_some()
        {
            // One at a time, so the cached hint or refusal shows uniformly.
            return ReadonlyBatchOutcome::Fallback;
        }
        let id = tool_id(call);
        let gate_lap = crate::timing::lap("loop:tool_gate");
        let desk = tools::desk_flags(&call.name, gate, input.desktop);
        let gate_args = hinted_args(gate, input.desktop, call);
        let base = gate::decide_with(
            gate,
            &call.name,
            &gate_args,
            *always,
            desk,
            workspace,
            input.perms,
        );
        let base = refuse_without_workspace(&call.name, workspace, base);
        let base = crate::code_guard::apply(
            input.conversation_id,
            &call.name,
            &call.arguments,
            workspace,
            input.perms,
            base,
        );
        let reviewed = crate::auto_review::review(&crate::auto_review::ReviewIn {
            client: input.client,
            cancel: input.cancel,
            halt: &|| stop_for_halt(input),
            gate,
            name: &call.name,
            arguments: &call.arguments,
            workspace,
            policy: input.perms,
            latched_always: *always,
            desk,
            history,
            conversation_id: input.conversation_id,
            base,
            timeout: crate::auto_review::JUDGE_TIMEOUT,
        });
        if let Some(extra) = &reviewed.judge_usage {
            usage.add(extra);
            super::events::emit_usage(on_event, usage, history, input.context_length);
        }
        if reviewed.cancelled {
            return ReadonlyBatchOutcome::Stop(StopReason::Cancelled);
        }
        if reviewed.halted {
            let _ = stop_for_halt(input);
            return ReadonlyBatchOutcome::Stop(StopReason::Halted);
        }
        let constrained = crate::hooks::constrain_tool(crate::hooks::ToolHook {
            session: input.conversation_id,
            workspace,
            decision: reviewed.decision,
            name: &call.name,
            arguments: &call.arguments,
            tool_use_id: &id,
        });
        drop(gate_lap);
        match constrained.decision {
            Decision::Run => {
                prepared.push((call, id, constrained.context));
            }
            Decision::Refuse(_) => return ReadonlyBatchOutcome::Fallback,
        }
    }

    for (call, id, _) in &prepared {
        emit_tool(on_event, id, call, "in_progress", &call.arguments, None);
    }

    if stop_for_halt(input) {
        let _ = stop_for_halt(input);
        return ReadonlyBatchOutcome::Stop(StopReason::Halted);
    }
    let session = input.conversation_id;
    let tasks = input.tasks.clone();
    let owner = input.agent_id;
    let cancel = input.cancel.clone();
    let context_length = input.context_length;
    let should_stop = || cancel.is_cancelled() || tasks.as_ref().is_some_and(|hub| hub.is_halted());
    let indices: Vec<usize> = (0..calls.len()).collect();
    let raw_outputs = tools::batch::run_parallel(&indices, Some(session), &should_stop, |slot| {
        let call = &calls[slot];
        if should_stop() {
            return ToolOutput::err(gate::user_cancelled(&call.name));
        }
        let _budget = tools::output_budget::bind(context_length);
        let ctx = ToolCtx {
            workspace,
            desktop: None,
            stop: &should_stop,
            tasks: tasks.clone(),
            owner,
            session: Some(session),
            live: None,
        };
        let set = turn_tool_set(session, input.model);
        tools::registry::note_tool_used(session, &call.name);
        tools::dispatch_for_job(&ctx, &call.name, &call.arguments, set.as_ref())
    });

    let mut recovery = None;
    for (slot, (call, id, pre_context)) in prepared.into_iter().enumerate() {
        let output = raw_outputs[slot].clone();
        let (mut output, extra_usage) = finish_tool_output(
            input,
            call,
            &id,
            on_event,
            &pre_context,
            nested_agents,
            output,
            Usage::default(),
        );
        let status = if output.failed { "failed" } else { "completed" };
        emit_tool(
            on_event,
            &id,
            call,
            status,
            &output.text,
            output.image_data_url.clone(),
        );
        note_grounding_result(
            (input.conversation_id, workspace),
            &call.name,
            &call.arguments,
            false,
            &mut output,
            read_ledger,
            heavy_skill_active,
        );
        if usage_pending(&extra_usage) {
            usage.add(&extra_usage);
            super::events::emit_usage(on_event, usage, history, input.context_length);
        }
        crate::post_check::note_ran(ran, call, &output);
        if !output.failed && !crate::drive::is_session_tool(&call.name) {
            *evidence += 1;
            fresh.note(
                &call.name,
                &serde_json::from_str(&call.arguments).unwrap_or_default(),
            );
            for path in tools::file_ops::changed_paths_in(&call.name, &call.arguments) {
                read_ledger.note_write(&path, workspace);
                if let Some(parent) = std::path::Path::new(&path)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    let abs = if parent.is_absolute() {
                        parent.to_path_buf()
                    } else {
                        workspace.join(parent)
                    };
                    tools::shell::note_earlier_dir(input.conversation_id, &abs);
                }
                if !modified_paths.iter().any(|p| p == &path) {
                    modified_paths.push(path);
                }
            }
        }
        if !output.failed && call.name == "report_findings" {
            fresh.note_findings();
        }
        let verifier_question = (!output.failed
            && tools::board_cards::is_notion_card_read_tool(&call.name, &call.arguments)
            && !tools::board_cards::user_overrides_verifier_guard(user_text))
        .then(|| tools::board_cards::verifier_only_card_notice(&output.text))
        .flatten();
        let did = crate::stall::Did::of(&call.name, &call.arguments, &output);
        note_repeat(repeats, workspace, call, &output, did);
        repeats.note_tool_outcome(workspace, call, &output, did);
        crate::compact::set_run_context(
            input.conversation_id,
            repeats.latest_steer(),
            repeats.already_read_summary(),
        );
        stall.note(did, &output);
        stall_tracker.note_batched_call(&call.name, &call.arguments, did, &output, &mut recovery);
        push_output(history, input.conversation_id, call, output);
        if let Some(question) = verifier_question {
            abandon_calls(
                calls,
                slot + 1,
                "Stopped: card is marked verifier-only / not for Nyx.",
                history,
                input.conversation_id,
                on_event,
            );
            stop_with_note(history, on_event, question);
            return ReadonlyBatchOutcome::Stop(StopReason::EndTurn);
        }
    }

    let blocked = match recovery
        .map(|step| escalate_on_stall(stall_tracker, step, input, history, step_model))
    {
        Some(crate::stall::RecoveryStep::Blocked(msg)) => Some(msg),
        _ => None,
    };
    ReadonlyBatchOutcome::Ran { blocked }
}

/// Trail span for a structured tool failure. `retried` marks the second attempt
/// after a transient backoff.
fn note_tool_error_span(session_id: &str, call: &FunctionCall, kind: ToolErrorKind, retried: bool) {
    let result = if retried {
        format!("failed:{}:retried", kind.as_str())
    } else {
        format!("failed:{}", kind.as_str())
    };
    let span = Span::soft_allow(
        session_id,
        &call.name,
        &call.arguments,
        &result,
        kind.as_str(),
        AccessMode::Supervised,
        "native",
    )
    .on_path("E");
    let _ = append_span(&crate::perm::config_dir(), &span);
}

fn dispatch_tool_call(
    input: &LoopIn<'_>,
    gate: &mut Gate,
    call: &FunctionCall,
    id: &str,
    on_event: &mut dyn FnMut(LoopEvent),
) -> (ToolOutput, Usage) {
    let attended = gate.attended;
    let session = input.conversation_id.to_string();
    tools::registry::note_tool_used(&session, &call.name);
    let cancel = input.cancel.clone();
    let tasks = input.tasks.clone();
    let halt = input.halt;
    let _budget = tools::output_budget::bind(input.context_length);
    let halted = || halt.halted() || tasks.as_ref().is_some_and(|hub| hub.is_halted());
    // A job's tool set (or the lean coding set on a local coding turn) holds
    // for the tools the loop runs itself too: a helper, a message to an
    // agent, plan mode and the todo list.
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let eff_ws = workspace_for(input, &live_ws);
    let allow_pf = call.name == tools::project_folder::NAME
        && (crate::code_guard::is_chat_only(input.conversation_id)
            || tools::workspace_missing(eff_ws));
    let job_set = turn_tool_set(input.conversation_id, input.model);
    if !allow_pf && job_set.as_ref().is_some_and(|set| !set.allows(&call.name)) {
        return (
            ToolOutput::err(tools::tool_set_refusal(&call.name)),
            Usage::default(),
        );
    }
    if call.name == tools::preference::NAME {
        let here = tools::preference::Here {
            session: input.conversation_id,
            can_ask: attended && input.depth == 0,
            scratch: crate::scratch::is_scratch(input.conversation_id),
            now_ms: nyx_core::now_ms(),
        };
        return (
            tools::preference::run(&here, eff_ws, &call.arguments),
            Usage::default(),
        );
    }
    if call.name == tools::project_folder::NAME {
        let args: serde_json::Value =
            serde_json::from_str(&call.arguments).unwrap_or(serde_json::Value::Null);
        let (output, _) =
            tools::project_folder::run(input.conversation_id, &args, gate.readonly_session);
        return (output, Usage::default());
    }
    if let Some(done) = crate::session_tools::try_run(crate::session_tools::SessionCall {
        name: &call.name,
        arguments: &call.arguments,
        session: &session,
        attended,
        cancel: &cancel,
        halted: &halted,
        on_event,
    }) {
        return done;
    }
    if let Some(done) = crate::subagent::try_run(crate::subagent::SpawnCall {
        name: &call.name,
        arguments: &call.arguments,
        gate,
        session: &session,
        workspace: eff_ws,
        cancel: &cancel,
        halt,
        tasks: input.tasks.clone(),
        depth: input.depth,
        agent_id: input.agent_id,
        client: input.shared_client.clone(),
        permits: input.shared_permits.clone(),
        desktop: input.shared_desktop.clone(),
        model: input.model,
        effort: input.effort,
        system: input.system,
        max_turns: input.max_turns,
        context_length: input.context_length,
        policy: input.perms,
        on_event,
    }) {
        return done;
    }
    // A question card and a command's live output both go out while the tool
    // runs, from this thread.
    let on_event = std::cell::RefCell::new(on_event);
    let live = |chunk: tools::term_text::LiveChunk| {
        (*on_event.borrow_mut())(LoopEvent::ToolOutput {
            id: id.to_string(),
            chunk,
        });
    };
    let live_ws = tools::project_folder::live_workspace(input.conversation_id);
    let workspace = live_ws.as_deref().unwrap_or(input.workspace);
    let ctx = ToolCtx {
        workspace,
        desktop: input.desktop,
        stop: &|| stop_for_halt(input) || input.cancel.is_cancelled(),
        tasks: input.tasks.clone(),
        owner: input.agent_id,
        session: Some(input.conversation_id),
        live: Some(&live),
    };
    let mut emit_card = |view: crate::mcp::ElicitView| {
        (*on_event.borrow_mut())(LoopEvent::Elicit(view));
    };
    let mut wait_card = |eid: &str| crate::mcp::wait_elicit(&session, eid, &cancel, &halted);
    let output =
        crate::mcp::with_elicit(attended, &session, &mut emit_card, &mut wait_card, || {
            tools::dispatch_for_job(&ctx, &call.name, &call.arguments, job_set.as_ref())
        });
    (output, Usage::default())
}

/// A send Nyx Agent puts on the wire itself goes out once: a repeat of the
/// same call in this chat gets the earlier outcome. `Err` is the result
/// when an earlier attempt is still in flight.
fn send_once(
    input: &LoopIn<'_>,
    gate: &mut Gate,
    call: &FunctionCall,
    id: &str,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Result<(ToolOutput, Usage), ToolOutput> {
    use crate::harness::side_effects::{self, Start};
    let config_dir = crate::perm::config_dir();
    let scope = side_effects::scope_of(&config_dir, input.conversation_id);
    let key = side_effects::action_key(&scope, &call.name, &call.arguments);
    let claim = match side_effects::start(&config_dir, &key, &call.name, gate.attended) {
        Start::Go(claim) => claim,
        Start::Done(text) => return Ok((ToolOutput::ok(text), Usage::default())),
        Start::Blocked(text) => return Err(ToolOutput::err(text)),
    };
    claim.dispatched();
    let wire = side_effects::wire_key(claim.key());
    let (out, usage) = crate::mcp::idem::pinned(&wire, || {
        dispatch_tool_call(input, gate, call, id, on_event)
    });
    claim.ended(side_effects::ended_from(
        out.failed,
        out.error_kind == Some(ToolErrorKind::Timeout),
        &out.text,
    ));
    Ok((out, usage))
}

/// What a permission card says the call does. A merge request names the
/// helper's work, its size and the folder it goes into, read from the
/// record: the key alone tells the person nothing. Every other call, and a
/// merge request for work this chat does not have, shows [`action_line`].
fn card_action(session: &str, call: &FunctionCall) -> String {
    if call.name == tools::control::MERGE_WORK {
        if let Ok(line) = tools::control::merge_card(session, &call.arguments) {
            return line;
        }
    }
    action_line(&call.name, &call.arguments)
}

/// Why a merge request gets no card: a helper asked, or the lead may not
/// merge this work as it stands. `None` for a request the person is asked
/// about, and for every other call.
fn merge_refusal(input: &LoopIn<'_>, call: &FunctionCall) -> Option<String> {
    if call.name != tools::control::MERGE_WORK {
        return None;
    }
    if input.agent_id.is_some() {
        return Some(tools::control::ONLY_LEAD.into());
    }
    tools::control::merge_card(input.conversation_id, &call.arguments).err()
}

/// The line a permission card shows: the one argument the named tool acts
/// on ([`card_fields`]), never some other key the model added. A connection
/// shows its program and every argument. A tool that acts on none of those
/// arguments shows all of its arguments. So does another server's tool,
/// unless it was sent only one thing it could act on ([`lone_field`]).
pub(super) fn action_line(name: &str, arguments: &str) -> String {
    let value: serde_json::Value =
        serde_json::from_str(arguments).unwrap_or(serde_json::Value::Null);
    let field = |key: &str| {
        value
            .get(key)
            .and_then(|item| item.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let tool = crate::self_manage::self_tool(name).unwrap_or(name);
    let line = match tool {
        "connection_add" | "connection_modify" => field("command")
            .map(|command| {
                let args = value.get("args").and_then(|list| list.as_array());
                let args = args.into_iter().flatten().filter_map(|arg| arg.as_str());
                args.fold(command, |mut line, arg| {
                    line.push(' ');
                    if arg.is_empty() || arg.contains(|c: char| c.is_whitespace() || c == '"') {
                        line.push_str(&format!("{arg:?}"));
                    } else {
                        line.push_str(arg);
                    }
                    line
                })
            })
            .or_else(|| field("url")),
        "run_terminal_command" => tools::shell::command_with_dir(&value)
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty()),
        // `message` is what gets sent when both are set.
        "send_subagent_message" if field("message").is_some() => None,
        // Who gets the work, then the work.
        "message_agent" => field("agent")
            .zip(field("message"))
            .map(|(agent, message)| format!("{agent}: {message}")),
        // Every file it touches, not the start of a long patch.
        "apply_patch" | "rename_path" => {
            let paths = tools::file_ops::changed_paths(tool, &value);
            (!paths.is_empty()).then(|| paths.join(", "))
        }
        _ if name.contains("__") && crate::self_manage::self_tool(name).is_none() => {
            lone_field(&value)
        }
        _ => card_fields(tool).iter().find_map(|key| field(key)),
    };
    super::events::clip(line.as_deref().unwrap_or(arguments), 180)
}

/// For another server's tool, whose arguments nothing here can read for
/// meaning: the one path, command, text, keys, address or prompt it was sent,
/// when every other argument is a number, a yes/no or empty. A second text,
/// a list or a nested object could hold what really runs, so then `None`.
fn lone_field(value: &serde_json::Value) -> Option<String> {
    const SHOWN: [&str; 8] = [
        "path",
        "file_path",
        "target_file",
        "command",
        "text",
        "keys",
        "url",
        "prompt",
    ];
    let mut found = None;
    for (key, item) in value.as_object()? {
        match item {
            serde_json::Value::String(text) if SHOWN.contains(&key.as_str()) => {
                if found.is_some() || text.trim().is_empty() {
                    return None;
                }
                found = Some(text.trim().to_string());
            }
            serde_json::Value::String(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_) => return None,
            _ => {}
        }
    }
    found
}

/// The arguments one of the app's own tools acts on, of those a card line
/// shows as plain text (a path, a command, typed text, keys, an address, a
/// prompt), in the order the tool itself reads them: the first one set is
/// the one it uses. A tool not listed acts on none of them.
fn card_fields(tool: &str) -> &'static [&'static str] {
    match tool {
        "read_file" => &["target_file"],
        "list_dir" | "grep" | "glob" | "repo_map" | "lsp" | "skill" => &["path"],
        "code_explore" => &["query", "path"],
        "write" | "search_replace" | "multi_edit" | "delete_file" => {
            tools::file_ops::path_keys(tool)
        }
        "run_terminal_command" | "monitor" => &["command"],
        "web_fetch" => &["url"],
        "type" | "send_subagent_message" => &["text"],
        "key" => &["keys"],
        "scheduler_create" | "spawn_subagent" | "image_generate" | "image_edit"
        | "video_generate" | "video_edit" | "video_extend" => &["prompt"],
        _ => &[],
    }
}

#[cfg(test)]
mod scope_tests {
    use std::sync::Mutex;

    use super::*;
    use crate::gate::{ClosedPermits, PermMode};
    use crate::{CancelToken, ClientError, ModelClient, ResponsesRequest, SteerQueue, TurnOutput};

    struct Never;

    impl super::super::HaltCheck for Never {
        fn halted(&self) -> bool {
            false
        }
    }

    /// Asks for `call` once, then answers; counts every request it gets.
    struct OneCall {
        call: FunctionCall,
        requests: Mutex<usize>,
    }

    impl ModelClient for OneCall {
        fn stream(
            &self,
            _req: &ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            let mut requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
            *requests += 1;
            Ok(if *requests == 1 {
                TurnOutput {
                    calls: vec![self.call.clone()],
                    ..Default::default()
                }
            } else {
                TurnOutput {
                    text: "done".into(),
                    ..Default::default()
                }
            })
        }
    }

    fn run_chat_call(tag: &str, name: &str, arguments: &str) -> (Vec<InputItem>, usize) {
        let dir = std::env::temp_dir().join(format!("tool-exec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let session = format!("chat-pregate-{tag}-{}", std::process::id());
        crate::code_guard::set_chat_only(&session, true);
        let client = OneCall {
            call: FunctionCall {
                call_id: "c1".into(),
                name: name.into(),
                arguments: arguments.into(),
            },
            requests: Mutex::new(0),
        };
        let (cancel, steer, permits) = (CancelToken::new(), SteerQueue::new(), ClosedPermits);
        let input = LoopIn {
            client: &client,
            workspace: &dir,
            model: "grok-4.7",
            effort: None,
            system: "",
            conversation_id: &session,
            max_turns: 4,
            usage_base: Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &Never,
            gate: Gate {
                // Unattended Auto: the judge reviews each soft step.
                mode: PermMode::Auto,
                readonly_session: false,
                attended: false,
                desktop: false,
            },
            desktop: None,
            permits: &permits,
            perms: None,
            context_length: 0,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: Default::default(),
        };
        let mut history = Vec::new();
        crate::run_loop(
            &input,
            &mut history,
            "look at my project",
            None,
            &mut |_| {},
        );
        crate::code_guard::set_chat_only(&session, false);
        let requests = *client.requests.lock().unwrap_or_else(|e| e.into_inner());
        let _ = std::fs::remove_dir_all(&dir);
        (history, requests)
    }

    fn output_of(history: &[InputItem]) -> String {
        history
            .iter()
            .find_map(|item| match item {
                InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_chat_git_command_is_not_a_scope_refusal() {
        let args = r#"{"command":"git status"}"#;
        let (history, _) = run_chat_call("shell", "run_terminal_command", args);
        let out = output_of(&history);
        assert!(!out.contains(tools::CHAT_CODE_TOOL_REFUSED), "{out}");
        assert!(!out.contains("would change a git repository"), "{out}");
        assert!(!out.contains("Code session"), "{out}");
        assert!(
            out.contains("not a git repository") || out.contains("On branch"),
            "{out}"
        );
    }

    #[test]
    fn a_chat_repo_tool_is_refused_before_the_judge_sees_it() {
        let (history, requests) = run_chat_call("map", "repo_map", "{}");
        assert!(
            output_of(&history).contains(&tools::chat_code_tool_refusal("repo_map")),
            "{history:?}"
        );
        assert_eq!(requests, 2, "the step and the reply, with no judge call");
    }
}

#[cfg(test)]
mod push_result_tests {
    use super::*;

    fn call() -> FunctionCall {
        FunctionCall {
            call_id: "c1".into(),
            name: "run_terminal_command".into(),
            arguments: r#"{"command":"ruff check"}"#.into(),
        }
    }

    fn pushed(output: ToolOutput) -> String {
        let mut history = Vec::new();
        push_result(&mut history, "push-result-test", &call(), output);
        match history.pop() {
            Some(InputItem::FunctionCallOutput { output, .. }) => output,
            other => panic!("no tool output in history: {other:?}"),
        }
    }

    #[test]
    fn a_failed_result_with_a_kind_reaches_history_with_its_hint_line() {
        let mut out = ToolOutput::err_kind(
            "exit 127\nbash: ruff: command not found",
            ToolErrorKind::NotFound,
            "Install the command or fix its path.",
        );
        // A later step replaced the text (as path guidance does).
        out.text = "exit 127\nbash: ruff: command not found".into();
        assert_eq!(
            pushed(out),
            "[not_found] Install the command or fix its path.\nexit 127\nbash: ruff: command not found"
        );
    }

    #[test]
    fn a_success_reaches_history_unchanged() {
        assert_eq!(pushed(ToolOutput::ok("3 files")), "3 files");
    }
}

#[cfg(test)]
mod batch_denial_keeps_readonly_siblings_tests {
    use super::*;
    use crate::gate::ClosedPermits;

    fn call(id: &str, name: &str, args: serde_json::Value) -> FunctionCall {
        FunctionCall {
            call_id: id.into(),
            name: name.into(),
            arguments: args.to_string(),
        }
    }

    #[test]
    fn is_readonly_sibling_accepts_safe_reads_and_rejects_mutating_or_ship_calls() {
        assert!(is_readonly_sibling(&call(
            "1",
            "read_file",
            serde_json::json!({ "target_file": "a.txt" })
        )));
        assert!(is_readonly_sibling(&call(
            "2",
            "list_dir",
            serde_json::json!({ "path": "." })
        )));
        assert!(is_readonly_sibling(&call(
            "3",
            "grep",
            serde_json::json!({ "pattern": "hi" })
        )));
        assert!(is_readonly_sibling(&call(
            "4",
            "run_terminal_command",
            serde_json::json!({ "command": "git --version" })
        )));
        assert!(is_readonly_sibling(&call(
            "5",
            "run_terminal_command",
            serde_json::json!({ "command": "git status" })
        )));
        assert!(!is_readonly_sibling(&call(
            "6",
            "write_file",
            serde_json::json!({ "target_file": "a.txt", "content": "x" })
        )));
        assert!(!is_readonly_sibling(&call(
            "7",
            "run_terminal_command",
            serde_json::json!({ "command": "git push origin main" })
        )));
    }

    struct BatchCalls {
        calls: Vec<FunctionCall>,
        requests: std::sync::Mutex<usize>,
    }

    impl crate::ModelClient for BatchCalls {
        fn stream(
            &self,
            _req: &crate::ResponsesRequest,
            _cancel: &crate::CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            let mut n = self.requests.lock().unwrap_or_else(|e| e.into_inner());
            *n += 1;
            Ok(if *n == 1 {
                crate::TurnOutput {
                    calls: self.calls.clone(),
                    ..Default::default()
                }
            } else {
                crate::TurnOutput {
                    text: "done".into(),
                    ..Default::default()
                }
            })
        }
    }

    struct Never;
    impl super::super::HaltCheck for Never {
        fn halted(&self) -> bool {
            false
        }
    }

    #[test]
    fn denied_hard_step_runs_readonly_sibling_and_skips_mutating_sibling() {
        let root = crate::harness::test_dir("batch-sibling");
        let cfg = root.join("cfg");
        let ws = root.join("ws");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("note.txt"), "sibling-content").unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let session = format!("batch-sibling-test-{}", std::process::id());
        let client = BatchCalls {
            calls: vec![
                call(
                    "ship",
                    "run_terminal_command",
                    serde_json::json!({ "command": "git push origin main" }),
                ),
                call(
                    "read",
                    "read_file",
                    serde_json::json!({ "target_file": "note.txt" }),
                ),
                call(
                    "write",
                    "write_file",
                    serde_json::json!({ "target_file": "after.txt", "content": "nope" }),
                ),
            ],
            requests: std::sync::Mutex::new(0),
        };
        let (cancel, steer, permits) = (
            crate::CancelToken::new(),
            crate::SteerQueue::new(),
            ClosedPermits,
        );
        let input = LoopIn {
            client: &client,
            workspace: &ws,
            model: "grok-4.7",
            effort: None,
            system: "",
            conversation_id: &session,
            max_turns: 4,
            usage_base: Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &Never,
            gate: gate::Gate {
                mode: gate::PermMode::Always,
                readonly_session: false,
                attended: false,
                desktop: false,
            },
            desktop: None,
            permits: &permits,
            perms: None,
            context_length: 0,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: Default::default(),
        };
        let mut history = Vec::new();
        crate::run_loop(&input, &mut history, "run checks", None, &mut |_| {});
        let out_for = |id: &str| {
            history.iter().find_map(|item| match item {
                InputItem::FunctionCallOutput { call_id, output } if call_id == id => {
                    Some(output.as_str())
                }
                _ => None,
            })
        };
        let ship_out = out_for("ship").expect("ship output");
        assert!(ship_out.contains("hard-class ship"), "{ship_out}");
        let read_out = out_for("read").expect("read output");
        assert!(read_out.contains("sibling-content"), "{read_out}");
        let write_out = out_for("write").expect("write output");
        assert!(write_out.contains(gate::NOT_EXECUTED), "{write_out}");
        assert!(!ws.join("after.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_multi_param_tool_call_executes_nothing_and_records_bad_arguments() {
        let root = crate::harness::test_dir("empty-multi-param");
        let cfg = root.join("cfg");
        let ws = root.join("ws");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let session = format!("empty-multi-param-{}", std::process::id());
        let client = BatchCalls {
            calls: vec![call("empty_write", "write", serde_json::json!({}))],
            requests: std::sync::Mutex::new(0),
        };
        let cancel = crate::CancelToken::new();
        let steer = crate::SteerQueue::new();
        let permits = crate::gate::ClosedPermits;
        let input = crate::run::LoopIn {
            client: &client,
            workspace: &ws,
            model: "grok-4.3",
            effort: None,
            system: "",
            conversation_id: &session,
            max_turns: 4,
            usage_base: crate::Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &Never,
            gate: crate::gate::Gate {
                mode: crate::gate::PermMode::Always,
                readonly_session: false,
                attended: false,
                desktop: false,
            },
            desktop: None,
            permits: &permits,
            perms: None,
            context_length: 32_000,
            tasks: None,
            depth: 0,
            agent_id: None,
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: Default::default(),
        };
        let mut history = Vec::new();
        let out = crate::run_loop(&input, &mut history, "write a file", None, &mut |_| {});
        let call_out = history
            .iter()
            .find_map(|item| match item {
                InputItem::FunctionCallOutput { call_id, output } if call_id == "empty_write" => {
                    Some(output.as_str())
                }
                _ => None,
            })
            .expect("empty_write output");
        assert!(call_out.contains("empty arguments"), "{call_out}");
        assert!(
            out.kept.ran.iter().any(|r| r.name == "write"
                && !r.ok
                && r.error_kind == Some(ToolErrorKind::BadArguments)),
            "{:?}",
            out.kept.ran
        );
        assert_eq!(std::fs::read_dir(&ws).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
