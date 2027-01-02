//! Empty-reply verification, post-check, drive/close gates, and final grounding.

use std::path::Path;

use crate::{ContentPart, InputItem};

use super::events::{
    cabin_note, drop_failed_draft, drop_refused_draft, halted_everywhere, stop_for_halt,
    stop_with_note, take_steers,
};
use super::visible_stream;
use super::{LoopEvent, LoopIn, StopReason};

/// Outcome of handling a model reply that emitted no tool calls.
pub(super) enum EmptyReplyOutcome {
    /// Continue the loop with a follow-up note or steer injected into `history`.
    ContinueStep,
    /// End the turn with `(stop_reason, fire_stop_hook)`.
    Finish(StopReason, bool),
}

/// What a final reply from this step becomes when it refused the task:
/// `None` when the step ran here, the switch is off, the user's settings
/// keep the task off this computer, or the reply is no refusal. The cheap
/// checks run first; only an ambiguous reply asks the local judge.
fn soft_refusal_plan(
    input: &LoopIn<'_>,
    user_text: &str,
    last_assistant: &str,
) -> Option<crate::route::refusal_retry::Plan> {
    use crate::route::refusal_retry::{self as retry, Plan};
    // A helper or background step keeps no hold, and only a running task's
    // scope clears one.
    if crate::route::live::step_on_device()
        || !retry::enabled()
        || crate::route::live::in_helper()
        || crate::route::live::current_class()
            .trim()
            .starts_with("background:")
        || !retry::scoped(input.conversation_id)
    {
        return None;
    }
    let dir = crate::perm::app_config_dir();
    let code_local_only = crate::code_panel::call_code_local_only(input.conversation_id, "");
    let room = crate::route::live::refusal_local_room(
        &dir,
        crate::route::live::current_class(),
        input.conversation_id,
        code_local_only,
        &crate::route::user_bench::load(&dir),
    );
    let plan = retry::plan(true, room);
    if plan == Plan::AsIs {
        return None;
    }
    retry::soft_refusal(user_text, last_assistant, &retry::LocalJudge).then_some(plan)
}

/// Evaluates an empty-calls assistant reply through credit, written-call,
/// edit lint/test verification, unread-data, post-check, helper gap, drive,
/// missed-MCP/handback/announced, close-check, stop-hook, and grounding gates.
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_empty_reply(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    last_assistant: &mut String,
    kept: &mut super::Kept,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> EmptyReplyOutcome {
    state.completion_failed = false;
    // The conversation core reads the reply the person sees; the next
    // turn's note names any slip. No model call, no edit.
    if input.depth == 0 {
        crate::voice_session::note_reply(
            input.conversation_id,
            last_assistant,
            crate::post_check::came_up_empty(last_assistant, &kept.ran),
        );
    }
    if super::events::take_steers(input, history, &mut state.repeats) {
        crate::session_tools::emit_current_todos(input.conversation_id, on_event);
        return EmptyReplyOutcome::ContinueStep;
    }

    // The last turn came up empty: "glad it helped" takes thanks for
    // a result nobody found, so the reply goes again, once.
    if !state.credit_noted
        && state.after_empty
        && nyx_core::conversation::takes_credit(last_assistant)
    {
        state.credit_noted = true;
        drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
        history.push(cabin_note(nyx_core::conversation::CREDIT_NOTE));
        return EmptyReplyOutcome::ContinueStep;
    }
    if !state.written_handled {
        state.written_handled = true;
        if let Some(note) = handle_written_calls(last_assistant, &mut kept.fresh, &mut *on_event) {
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(&note));
            return EmptyReplyOutcome::ContinueStep;
        }
    }

    if let Some(outcome) = super::zero_tool_guard::handle(
        input,
        history,
        user_text,
        last_assistant,
        kept,
        state,
        on_event,
    ) {
        if state.zero_tool_guard == super::ZeroToolGuard::ReportedBlocked {
            state.completion_failed = true;
        }
        return outcome;
    }

    if input.depth == 0
        && !state.gate.readonly_session
        && !crate::code_guard::is_chat_only(input.conversation_id)
    {
        let workspace_buf = state.workspace(input.workspace).to_path_buf();
        let untested = state.edit_verify.untested();
        state
            .edit_verify
            .await_pending(workspace_buf.as_path(), input.tasks.as_deref(), &|| {
                input.cancel.is_cancelled() || stop_for_halt(input)
            });
        state
            .edit_verify
            .apply_manual_checks(workspace_buf.as_path(), &kept.modified_paths);
        if untested {
            credit_auto_check(input.conversation_id, state, &mut kept.fresh);
        }
    }

    if input.depth == 0
        && !state.gate.readonly_session
        && !crate::code_guard::is_chat_only(input.conversation_id)
        && state.edit_verify.needs_verify()
    {
        let untested = state.edit_verify.untested();
        match run_edit_verification(
            input,
            history,
            last_assistant,
            &kept.modified_paths,
            &mut kept.ran,
            state,
            on_event,
        ) {
            VerifyStep::Proceed if untested => {
                credit_auto_check(input.conversation_id, state, &mut kept.fresh);
            }
            VerifyStep::Proceed => {}
            VerifyStep::ContinueStep => return EmptyReplyOutcome::ContinueStep,
            VerifyStep::Stop(reason) => return EmptyReplyOutcome::Finish(reason, true),
        }
    }

    if input.depth == 0
        && !state.gate.readonly_session
        && !crate::code_guard::is_chat_only(input.conversation_id)
        && state.edit_verify.exhausted()
    {
        let (command, output, attempts) = match state.edit_verify.last_outcome() {
            Some(crate::edit_verify::VerifyOutcome::Exhausted {
                command,
                output,
                attempts,
            }) => (command.clone(), output.clone(), *attempts),
            _ => (
                "verification".to_string(),
                String::new(),
                state.edit_verify.attempts(),
            ),
        };
        let mut banner = crate::edit_verify::exhausted_banner(&command, attempts);
        if let Some(lint) = state.edit_verify.lint_banner() {
            banner = format!("{banner}\n\n{lint}");
        }
        prepend_banner(
            history,
            on_event,
            last_assistant,
            banner,
            &mut state.overlap_prior,
        );
        on_event(LoopEvent::Findings(
            crate::edit_verify::exhausted_findings_card(
                &command,
                &output,
                attempts,
                state.edit_verify.ledger().artifacts(),
            ),
        ));
        return EmptyReplyOutcome::Finish(
            StopReason::VerificationExhausted { command, attempts },
            state.stop_hook_active,
        );
    }

    // A steer sent while the lint and tests ran goes to the next
    // model call, before the end checks below read a reply it may
    // change.
    if take_steers(input, history, &mut state.repeats) {
        crate::session_tools::emit_current_todos(input.conversation_id, on_event);
        return EmptyReplyOutcome::ContinueStep;
    }
    // An online model refused the task in words: the same request runs
    // again on this computer's model, once, and the task stays there. A
    // capability refusal while a tool existed gets its own send-back to the
    // same model below instead. Cancelling the Brief's done items as a poor
    // fit for the ask is no refusal, nor is saying so once the run was sent
    // back over them.
    let rubric_doubt = match state.drive.as_mut() {
        Some(drive) => {
            let todos = crate::session_tools::todos_for(input.conversation_id);
            drive.note_cancelled(state.brief.as_ref(), &todos, last_assistant);
            drive.dropped().any() || drive.rubric_pressed()
        }
        None => false,
    };
    if input.depth == 0
        && !rubric_doubt
        && !state.refusal_retried
        && !(!state.capability_refus_noted
            && crate::post_check::capability_refusal_finding(
                last_assistant,
                &offered_tool_names(&state.last_tools),
                &crate::tools::registry::deferred_index(),
            )
            .is_some())
    {
        match soft_refusal_plan(input, user_text, last_assistant) {
            Some(crate::route::refusal_retry::Plan::RetryLocal) => {
                state.refusal_retried = true;
                crate::route::refusal_retry::hold(input.conversation_id);
                drop_refused_draft(
                    history,
                    state.step_start,
                    on_event,
                    last_assistant,
                    &mut state.overlap_prior,
                );
                return EmptyReplyOutcome::ContinueStep;
            }
            Some(crate::route::refusal_retry::Plan::NoLocal) => {
                state.refusal_retried = true;
                crate::route::refusal_retry::note_refused_without_local(input.conversation_id);
            }
            _ => {}
        }
    }
    // A card, issue or file the reply says it saw is one a tool read
    // this turn. The first miss sends the reply back; a repeat keeps
    // the reply and ends it with a line saying nothing was read.
    let mut unread_line = false;
    if input.depth == 0 {
        if let Some(finding) = crate::post_check::unread_data(last_assistant, &kept.ran)
            .into_iter()
            .next()
        {
            if state.unread_noted {
                unread_line = true;
            } else {
                state.unread_noted = true;
                crate::route::ladder::note_low_check();
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(&finding.detail));
                return EmptyReplyOutcome::ContinueStep;
            }
        }
    }
    // A Code reply's file or line citation the run can't back (no such
    // file, a line past its end, a file never read) goes back once, naming
    // it. A repeat keeps the reply; the grounding check below flags it.
    if input.depth == 0
        && !state.citation_noted
        && !crate::code_guard::is_chat_only(input.conversation_id)
    {
        let workspace_buf = state.workspace(input.workspace).to_path_buf();
        if let Some(note) = citation_note(
            last_assistant,
            workspace_buf.as_path(),
            &state.read_ledger,
            &kept.modified_paths,
        ) {
            state.citation_noted = true;
            crate::route::ladder::note_low_check();
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(&note));
            return EmptyReplyOutcome::ContinueStep;
        }
    }
    // Same once-then-keep shape as unread: a capability refusal ("I can't",
    // "I don't have access", "not available in") while a tool or route
    // existed is dropped and sent back once with the tool index. Hard-limit
    // refusals (money, send, credentials, hard floor, attended-only repair)
    // are left alone.
    if input.depth == 0 && !state.capability_refus_noted && !rubric_doubt {
        let offered = offered_tool_names(&state.last_tools);
        let index = crate::tools::registry::deferred_index();
        if let Some(finding) =
            crate::post_check::capability_refusal_finding(last_assistant, &offered, &index)
        {
            state.capability_refus_noted = true;
            crate::route::ladder::note_low_check();
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(&finding.detail));
            return EmptyReplyOutcome::ContinueStep;
        }
    }
    // Item 24: the reply's totals, test counts, claimed commits,
    // pushes and edits, and what it says the checks found meet
    // this run's results. Again after more calls ran, so a reply
    // after a checkpoint's extra check is read too.
    let mark = (kept.ran.len(), kept.ran.last().cloned());
    if state.post_notes < crate::post_check::NOTES_PER_RUN
        && state.post_mark.as_ref() != Some(&mark)
    {
        state.post_mark = Some(mark);
        let mut findings = crate::post_check::check(last_assistant, &kept.ran);
        // A turn that asked about the online models carried the
        // router's live check; any other word on them needs one.
        findings.extend(crate::post_check::connections(
            last_assistant,
            &kept.ran,
            crate::route::check::connection_question(user_text),
        ));
        // LO-51: links in a chat reply are pages this run opened.
        if input.depth == 0 {
            findings.extend(crate::post_check::sources(
                last_assistant,
                &kept.ran,
                &state.cited,
                user_text,
            ));
        }
        if let Some(note) = crate::post_check::note(&findings) {
            state.post_notes += 1;
            crate::route::ladder::note_low_check();
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(&note));
            return EmptyReplyOutcome::ContinueStep;
        }
    }
    // A helper hands back no checklist, so an unchecked change
    // gets the check note here, once per change, before its
    // result goes back. The check and the reply after it need two
    // steps; with fewer left, its result names the change as
    // unchecked instead.
    let steps_left = input.max_turns == 0 || state.turns + 1 < input.max_turns;
    let new_to_note = kept
        .fresh
        .unchecked()
        .iter()
        .any(|(what, _)| !kept.noted.contains(what));
    if kept.fresh.credits() {
        credit_helpers(input.conversation_id, &mut kept.fresh);
    }
    if input.depth > 0
        && steps_left
        && new_to_note
        && !crate::checkpoint::credit::acceptance_follows(input.conversation_id)
    {
        kept.noted
            .extend(kept.fresh.unchecked().iter().map(|(what, _)| what.clone()));
        let gaps = crate::checkpoint::Gaps {
            unchecked: kept.fresh.unchecked().to_vec(),
            ..Default::default()
        };
        crate::route::ladder::note_low_check();
        drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
        history.push(cabin_note(&gaps.note()));
        return EmptyReplyOutcome::ContinueStep;
    }
    let mut drive_blocked = false;
    if let Some(drive) = state.drive.as_mut() {
        let self_update =
            crate::session_tools::self_update::active(input.conversation_id) && input.depth == 0;
        let no_playbook_todos = crate::plan_run::no_playbook_todos(input.conversation_id);
        // A plan kept from an earlier task does not drive a self-update.
        let todos = if self_update || no_playbook_todos {
            Vec::new()
        } else {
            crate::session_tools::todos_for(input.conversation_id)
        };
        let mut gaps =
            crate::checkpoint::Gaps::of(state.brief.as_ref(), &todos, state.evidence, &kept.fresh);
        if self_update || no_playbook_todos {
            gaps.uncovered.clear();
        }
        drive.settle(&mut gaps);
        let dropped = drive.dropped().all;
        match drive.check_with(&todos, state.evidence, &gaps) {
            crate::drive::Verdict::Push(note) => {
                // A push that only lists open todos is the checklist, not a
                // failed check; one that names no new unchecked change
                // repeats a check that already climbed.
                let unchecked: Vec<String> = gaps
                    .unchecked
                    .iter()
                    .map(|(what, _)| what.clone())
                    .collect();
                if unchecked
                    .iter()
                    .any(|what| !state.pushed_unchecked.contains(what))
                {
                    crate::route::ladder::note_low_check();
                }
                state.pushed_unchecked = unchecked;
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(&note));
                return EmptyReplyOutcome::ContinueStep;
            }
            crate::drive::Verdict::Blocked(text) => {
                drive_blocked = true;
                // A false "The task is done!" / "No further action is needed"
                // draft must not sit above the honest "Not done:" stop note —
                // even when tools already ran (unbacked_done alone skips those).
                if crate::drive::claims_completion(last_assistant) {
                    drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                    on_event(LoopEvent::Text(text.clone()));
                    history.push(InputItem::Message {
                        role: "assistant".into(),
                        content: vec![ContentPart::InputText(text.clone())],
                    });
                    *last_assistant = text;
                } else {
                    // Keep useful partial findings; append the blocked note cleanly.
                    on_event(LoopEvent::Text(format!("\n\n{text}")));
                    history.push(InputItem::Message {
                        role: "assistant".into(),
                        content: vec![ContentPart::InputText(text)],
                    });
                }
                // Brain 5: a repair or research run still ends with its findings card.
                if let Some(card) = gaps
                    .findings
                    .then(|| crate::checkpoint::fallback_findings(&todos, &gaps))
                    .flatten()
                {
                    on_event(LoopEvent::Findings(card.to_body()));
                }
            }
            crate::drive::Verdict::End => {
                let change = state.brief.as_ref().is_some_and(|b| {
                    matches!(
                        b.intent,
                        crate::brain::Intent::Task | crate::brain::Intent::Repair
                    )
                });
                if let Some(text) = (change && !dropped)
                    .then(|| crate::drive::unbacked_done(last_assistant, state.evidence))
                    .flatten()
                {
                    // The first time, the model is told (as the app's
                    // note) and gets one more step, unless a call was
                    // refused or failed: it knows nothing ran.
                    if !state.unbacked_noted && kept.ran.iter().all(|r| r.ok) {
                        state.unbacked_noted = true;
                        crate::route::ladder::note_low_check();
                        drop_failed_draft(
                            history,
                            on_event,
                            last_assistant,
                            &mut state.overlap_prior,
                        );
                        history.push(cabin_note(crate::drive::UNBACKED_DONE_NOTE));
                        return EmptyReplyOutcome::ContinueStep;
                    }
                    // Again: the app's check, shown as status. It doesn't
                    // speak in the model's voice or join its words.
                    on_event(LoopEvent::Thought(text.into()));
                }
            }
        }
    }
    if input.depth == 0 && !drive_blocked {
        if let Some(ref server) = state.missed_mcp_server {
            if !state.mcp_miss_noted && crate::drive::asks_for_manual_mcp_action(last_assistant) {
                state.mcp_miss_noted = true;
                crate::route::ladder::note_low_check();
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(&format!(
                    "A connected server's tools weren't found. Call connection_reload for {server}, then tool_search again. Don't ask the user to restart, reconnect or paste."
                )));
                return EmptyReplyOutcome::ContinueStep;
            }
        }
        if state.last_step_failed
            && !state.handback_noted
            && crate::drive::is_handback_question(last_assistant)
        {
            state.handback_noted = true;
            crate::route::ladder::note_low_check();
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(crate::drive::HANDBACK_NOTE));
            return EmptyReplyOutcome::ContinueStep;
        }
        if !super::zero_tool_guard::skips_announced(state) {
            if let Some(verb) = crate::drive::announced_not_done(last_assistant, false) {
                if !state.announced_noted {
                    state.announced_noted = true;
                    crate::route::ladder::note_low_check();
                    drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                    history.push(cabin_note(&format!(
                        "You said you'd {verb} but called no tool. Call it now, or say plainly why you can't."
                    )));
                    return EmptyReplyOutcome::ContinueStep;
                }
                // The line would fire again. One repair first, while the
                // goal is unfinished, then the existing status line.
                if !state.announced_repair && announced_goal_unfinished(input.conversation_id, true)
                {
                    state.announced_repair = true;
                    crate::route::ladder::note_low_check();
                    drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                    if crate::route::live::step_on_device()
                        || crate::route::local::is_local(input.model)
                    {
                        state.require_tool_next = true;
                    }
                    history.push(cabin_note(crate::drive::ANNOUNCED_REPAIR_NOTE));
                    return EmptyReplyOutcome::ContinueStep;
                }
                on_event(LoopEvent::Thought(
                    crate::drive::UNBACKED_ANNOUNCED_LINE.into(),
                ));
            }
        }
    }
    let mut honesty_replaced = false;
    let can_retry = input.max_turns == 0 || state.turns < input.max_turns;
    if input.depth == 0 && !drive_blocked {
        let all_failed = crate::post_check::all_executed_tools_failed(&kept.ran);
        let local_turn = on_local(input)
            || state.step_on_device
            || state
                .step_model
                .as_deref()
                .is_some_and(crate::route::local::is_local);
        let (visible_reply, _) = nyx_core::split_chip_trailer(last_assistant);
        // (c) Paraphrase / context-echo guard
        let is_paraphrase = {
            let ctx_blocks = turn_context_blocks(input.system, history, state.ask_at);
            nyx_core::is_prompt_paraphrase(&visible_reply, user_text, &ctx_blocks)
        };
        if is_paraphrase {
            if !state.paraphrase_retried && can_retry {
                state.paraphrase_retried = true;
                if all_failed {
                    state.all_failed_retried = true;
                }
                crate::route::ladder::note_low_check();
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                let note = if all_failed {
                    PARAPHRASE_ALL_FAILED_RETRY_NOTE
                } else {
                    PARAPHRASE_RETRY_NOTE
                };
                history.push(cabin_note(note));
                return EmptyReplyOutcome::ContinueStep;
            }
            let replacement = if all_failed {
                crate::post_check::all_failed_plain_reply(user_text, &kept.ran)
            } else {
                paraphrase_fallback_reply(user_text)
            };
            replace_reply(
                history,
                on_event,
                last_assistant,
                &mut state.overlap_prior,
                replacement,
            );
            honesty_replaced = true;
        }

        // (b) All-tools-failed guard
        if !honesty_replaced
            && local_turn
            && !state.heavy_skill_active
            && all_failed
            && !crate::post_check::reply_admits_tool_failure(&visible_reply)
        {
            if !state.all_failed_retried && can_retry {
                state.all_failed_retried = true;
                crate::route::ladder::note_low_check();
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(ALL_FAILED_RETRY_NOTE));
                return EmptyReplyOutcome::ContinueStep;
            }
            let replacement = crate::post_check::all_failed_plain_reply(user_text, &kept.ran);
            replace_reply(
                history,
                on_event,
                last_assistant,
                &mut state.overlap_prior,
                replacement,
            );
            honesty_replaced = true;
        }

        // (d) Unbacked memory-claim guard
        if !honesty_replaced {
            if let Some(finding) =
                crate::post_check::memory_claim(&visible_reply, &kept.ran, kept.preference_saved)
            {
                if !state.memory_claim_retried && can_retry {
                    state.memory_claim_retried = true;
                    crate::route::ladder::note_low_check();
                    drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                    history.push(cabin_note(&finding.detail));
                    return EmptyReplyOutcome::ContinueStep;
                }
                let stripped = crate::post_check::strip_memory_claim_sentences(&visible_reply);
                let replacement = if !stripped.trim().is_empty() {
                    stripped
                } else if all_failed {
                    honesty_replaced = true;
                    crate::post_check::all_failed_plain_reply(user_text, &kept.ran)
                } else {
                    "Nothing was saved to memory this turn.".to_string()
                };
                replace_reply(
                    history,
                    on_event,
                    last_assistant,
                    &mut state.overlap_prior,
                    replacement,
                );
            }
        }
    }
    if honesty_replaced {
        // Skip close_check / judge when we already replaced the reply with an honest fallback.
    } else if state.close_continued {
        if !state.close_surfaced && crate::close_check::lists_still_open(input.conversation_id) {
            if let Some(body) = crate::close_check::steps_card(&state.close_steps) {
                on_event(LoopEvent::Findings(body));
            }
        }
        state.close_surfaced = true;
    } else {
        // The check borrows usage. finish needs that borrow ended.
        let close = {
            let mut close_in = crate::close_check::CloseIn {
                depth: input.depth,
                blocked: drive_blocked,
                conversation_id: input.conversation_id,
                model: input.model,
                client: input.client,
                cancel: input.cancel,
                drive: state.drive.as_ref(),
                last_assistant,
                ran: &kept.ran,
                written: &kept.modified_paths,
                usage: &mut state.usage,
            };
            crate::close_check::before_end(&mut close_in)
        };
        match close {
            crate::close_check::CloseGate::Cancelled => {
                return EmptyReplyOutcome::Finish(StopReason::Cancelled, true);
            }
            crate::close_check::CloseGate::Continue { note, steps } => {
                state.close_continued = true;
                state.close_steps = steps;
                crate::route::ladder::note_low_check();
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(&note));
                return EmptyReplyOutcome::ContinueStep;
            }
            crate::close_check::CloseGate::Proceed(notice) => {
                if let Some(body) = notice {
                    on_event(LoopEvent::Findings(body));
                }
            }
        }
    }
    if !state.stop_hook_active {
        let workspace_buf = state.workspace(input.workspace).to_path_buf();
        if let Some(reason) = crate::hooks::on_stop(
            input.conversation_id,
            workspace_buf.as_path(),
            "Stop",
            false,
        ) {
            state.stop_hook_active = true;
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(&format!("Stop hook blocked the turn: {reason}")));
            return EmptyReplyOutcome::ContinueStep;
        }
    }
    // A steer sent during the end checks (the close check's model
    // call, the Stop hook) also goes on: once the turn ends, a
    // queued steer is handed back unsent.
    if take_steers(input, history, &mut state.repeats) {
        crate::session_tools::emit_current_todos(input.conversation_id, on_event);
        return EmptyReplyOutcome::ContinueStep;
    }
    // Last of the checks that can send the run back, so it grades the
    // answer that would go out.
    if !state.judge_done && !honesty_replaced {
        if let Some(outcome) = run_judge(
            input,
            history,
            last_assistant,
            kept,
            state,
            drive_blocked,
            on_event,
        ) {
            return outcome;
        }
    }
    // The reply may state only results whose row is verified: every ordered
    // helper's row that is not goes on top of it.
    let mut final_reply = last_assistant.to_string();
    // The judge may already have put an unmet-criteria banner on the reply.
    if let Some(InputItem::Message { role, content }) = history.last()
        && role == "assistant"
        && !last_assistant.trim().is_empty()
    {
        let text: String = content
            .iter()
            .filter_map(|part| match part {
                ContentPart::InputText(t) => Some(t.as_str()),
                ContentPart::InputImage(_) => None,
            })
            .collect();
        if text != *last_assistant && text.ends_with(&format!("\n\n{}", last_assistant.trim())) {
            final_reply = text;
        }
    }
    let unverified: Vec<String> = crate::order_check::take_unverified(input.conversation_id)
        .into_iter()
        .filter(|line| !last_assistant.contains(line.as_str()))
        .collect();
    if !unverified.is_empty() {
        let banner = unverified.join("\n");
        prepend_banner(
            history,
            on_event,
            last_assistant,
            banner.clone(),
            &mut state.overlap_prior,
        );
        if !last_assistant.trim_start().starts_with(&banner) {
            let trimmed = last_assistant.trim();
            final_reply = if trimmed.is_empty() {
                banner
            } else {
                format!("{banner}\n\n{trimmed}")
            };
        }
    }
    if unread_line {
        stop_with_note(
            history,
            on_event,
            crate::post_check::NOTHING_READ_LINE.into(),
        );
        final_reply = format!(
            "{}\n\n{}",
            final_reply.trim_end(),
            crate::post_check::NOTHING_READ_LINE
        );
    }
    if !crate::code_guard::is_chat_only(input.conversation_id) {
        let mut capture = |event: LoopEvent| {
            if let LoopEvent::Unverified {
                replaced_text: Some(ref replacement),
                ..
            } = event
            {
                final_reply = replacement.clone();
            }
            on_event(event);
        };
        let workspace_buf = state.workspace(input.workspace).to_path_buf();
        finalize_grounding(
            last_assistant,
            workspace_buf.as_path(),
            state.heavy_skill_active,
            &state.read_ledger,
            history,
            &mut capture,
        );
    }
    if input.depth == 0
        && !state.gate.readonly_session
        && !crate::code_guard::is_chat_only(input.conversation_id)
    {
        // Include a Chat Test that finished while the closing checks ran.
        let workspace_buf = state.workspace(input.workspace).to_path_buf();
        state
            .edit_verify
            .apply_manual_checks(workspace_buf.as_path(), &kept.modified_paths);
        let mut banners = Vec::new();
        let is_code = |p: &String| crate::edit_verify::is_code_path(p);
        let paths = if kept.modified_paths.iter().any(is_code) {
            &kept.modified_paths[..]
        } else {
            state.edit_verify.edited_paths()
        };
        if state.edit_verify.untested()
            && paths.iter().any(is_code)
            && crate::edit_verify::detect_command(workspace_buf.as_path(), paths).is_none()
        {
            banners.push(crate::edit_verify::no_detector_banner(paths));
        }
        banners.extend(state.edit_verify.lint_banner());
        if !banners.is_empty() {
            prepend_banner(
                history,
                on_event,
                &final_reply,
                banners.join("\n\n"),
                &mut state.overlap_prior,
            );
        }
    }
    visible_stream::polish_final_assistant(
        input.conversation_id,
        state.turns,
        &state.last_tools,
        nyx_core::user_requested_writing(user_text),
        kept.fresh.posted_findings(),
        &mut state.visible_reply_recovery,
        &mut final_reply,
        history,
        on_event,
    );
    if input.depth == 0 && !drive_blocked && !final_reply.trim().is_empty() {
        crate::session_tools::complete_final_text_step(
            input.conversation_id,
            &final_reply,
            on_event,
        );
    }
    if input.depth == 0 {
        crate::voice_session::note_reply(
            input.conversation_id,
            &final_reply,
            crate::post_check::came_up_empty(&final_reply, &kept.ran),
        );
    }
    if drive_blocked || unread_line || honesty_replaced {
        state.completion_failed = true;
    }
    EmptyReplyOutcome::Finish(StopReason::EndTurn, state.stop_hook_active)
}

/// The line a run shows when its done list went out unchecked.
pub(super) const JUDGE_SKIPPED_LINE: &str =
    "The independent check of the done list could not run, so this answer went out unchecked.";

/// Grades a run that wrote no code and drove no desktop against its done
/// list ([`crate::judge`]). `None` lets the turn go on to end; unmet criteria
/// send the run back until the rounds run out, then head the reply.
#[allow(clippy::too_many_arguments)]
fn run_judge(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    last_assistant: &str,
    kept: &super::Kept,
    state: &mut super::TurnState,
    blocked: bool,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<EmptyReplyOutcome> {
    let mut criteria = crate::judge::criteria(state.brief.as_ref());
    if let Some(drive) = state.drive.as_ref() {
        criteria.retain(|item| !drive.dropped().covers(item));
    }
    if blocked
        || criteria.is_empty()
        || crate::code_guard::is_chat_only(input.conversation_id)
        || !crate::judge::applies(&kept.ran, &kept.modified_paths)
    {
        state.judge_done = true;
        return None;
    }
    let used = crate::skills::used_skills_in_history(history);
    let workspace_buf = state.workspace(input.workspace).to_path_buf();
    let how = crate::skills::how_to_check(workspace_buf.as_path(), &used);
    let verdict = crate::judge::grade(&mut crate::judge::JudgeIn {
        criteria: &criteria,
        model: input.model,
        client: input.client,
        cancel: input.cancel,
        conversation_id: input.conversation_id,
        last_assistant,
        ran: &kept.ran,
        written: &kept.modified_paths,
        usage: &mut state.usage,
        how_to_check: how.as_deref(),
    });
    state.judge_rounds += 1;
    match verdict {
        crate::judge::Verdict::Satisfied => {
            state.judge_done = true;
            None
        }
        crate::judge::Verdict::Cancelled => {
            Some(EmptyReplyOutcome::Finish(StopReason::Cancelled, true))
        }
        crate::judge::Verdict::Failed(why) => {
            state.judge_done = true;
            eprintln!("grokhub judge: {why}; the turn ends unchecked");
            on_event(LoopEvent::Thought(JUDGE_SKIPPED_LINE.into()));
            None
        }
        crate::judge::Verdict::Unmet(unmet)
            if state.judge_rounds >= crate::judge::max_rounds(&crate::perm::config_dir()) =>
        {
            state.judge_done = true;
            state.completion_failed = true;
            let banner = crate::judge::unmet_banner(&unmet, state.judge_rounds);
            prepend_banner(
                history,
                on_event,
                last_assistant,
                banner,
                &mut state.overlap_prior,
            );
            None
        }
        crate::judge::Verdict::Unmet(unmet) => {
            if let Some(drive) = state.drive.as_mut() {
                drive.remind(&crate::session_tools::todos_for(input.conversation_id));
            }
            crate::route::ladder::note_low_check();
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(&crate::judge::send_back_note(&unmet)));
            Some(EmptyReplyOutcome::ContinueStep)
        }
    }
}

/// Puts `banner` at the head of the run's last reply, once.
fn prepend_banner(
    history: &mut Vec<InputItem>,
    on_event: &mut dyn FnMut(LoopEvent),
    last_assistant: &str,
    banner: String,
    overlap_prior: &mut Option<String>,
) {
    if last_assistant.trim_start().starts_with(&banner) {
        return;
    }
    let trimmed = last_assistant.trim();
    let replacement = if trimmed.is_empty() {
        banner
    } else {
        format!("{banner}\n\n{trimmed}")
    };
    let updated_existing = if trimmed.is_empty() {
        false
    } else {
        drop_failed_draft(history, on_event, last_assistant, overlap_prior);
        match history.last_mut() {
            Some(InputItem::Message { role, content }) if role == "assistant" => {
                *content = vec![ContentPart::InputText(replacement.clone())];
                true
            }
            _ => false,
        }
    };
    on_event(LoopEvent::Text(replacement.clone()));
    if !updated_existing {
        history.push(InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(replacement)],
        });
    }
}

/// Names on the tool list this turn actually sent.
fn offered_tool_names(tools: &[serde_json::Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function").unwrap_or(tool);
            function
                .get("name")
                .and_then(|name| name.as_str())
                .map(str::to_string)
        })
        .collect()
}

/// A check that passed outside the model's own commands covers its changes.
fn credit_auto_check(
    session: &str,
    state: &super::TurnState,
    fresh: &mut crate::checkpoint::Fresh,
) {
    if !fresh.credits() || state.edit_verify.untested() {
        return;
    }
    if let Some(crate::edit_verify::VerifyOutcome::Passed { command }) =
        state.edit_verify.last_outcome()
    {
        fresh.credit_check();
        crate::session_tools::record_check(session, "edit_verify", command);
    }
}

/// Acceptance commands that passed for this chat's helpers.
pub(super) fn credit_helpers(session: &str, fresh: &mut crate::checkpoint::Fresh) {
    for (command, writes) in crate::order_check::take_credits(session) {
        fresh.credit_writes(&writes);
        crate::session_tools::record_check(session, "acceptance", &command);
    }
}

enum VerifyStep {
    Proceed,
    ContinueStep,
    Stop(StopReason),
}

/// Runs lint and build/test verification after edits, escalating to
/// a frontier model once when a local run exhausts its verification budget.
#[allow(clippy::too_many_arguments)]
fn run_edit_verification(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    last_assistant: &str,
    modified_paths: &[String],
    ran: &mut Vec<crate::post_check::Ran>,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> VerifyStep {
    // Order 0.13: auto-lint before the test/check step.
    // Owned copy so edit_verify can mutably borrow `state` while checks run.
    let workspace_buf = state.workspace(input.workspace).to_path_buf();
    let workspace = workspace_buf.as_path();
    if let Some(lint) = crate::edit_verify::detect_lint(workspace, modified_paths) {
        let out = match run_check(input, state, "edit_lint", &lint, on_event) {
            Ok(out) => out,
            Err(stop) => return VerifyStep::Stop(stop),
        };
        note_check(ran, &lint, &out);
        let outcome = state
            .edit_verify
            .record_lint(&lint.command, !out.failed, &out.text);
        if out.failed {
            if send_back(
                input,
                history,
                last_assistant,
                &lint,
                &outcome,
                state,
                on_event,
            ) {
                return VerifyStep::ContinueStep;
            }
            on_event(LoopEvent::Thought(
                format!(
                    "Lint (`{}`) is still failing, so the tests run without it.",
                    lint.label
                )
                .into(),
            ));
        }
    } else {
        state.edit_verify.clear_lint();
        if modified_paths
            .iter()
            .any(|p| crate::edit_verify::is_code_path(p))
        {
            on_event(LoopEvent::Thought(
                crate::edit_verify::LINT_SKIP_NOTE.into(),
            ));
        }
    }
    if !state.edit_verify.untested() {
        return VerifyStep::Proceed;
    }

    let mut passed: Option<String> = None;
    for check in crate::edit_verify::plan_edit_checks(workspace, modified_paths) {
        let mut cmd = check.command;
        let mut out = match run_check(input, state, "edit_verify", &cmd, on_event) {
            Ok(out) => out,
            Err(stop) => return VerifyStep::Stop(stop),
        };
        if let Some(full) = check.full
            && crate::edit_verify::scope::chose_nothing(&cmd, &out.text)
        {
            on_event(LoopEvent::Thought(
                format!(
                    "`{}` found no test for these edits, so the full suite runs.",
                    cmd.label
                )
                .into(),
            ));
            cmd = full;
            out = match run_check(input, state, "edit_verify", &cmd, on_event) {
                Ok(out) => out,
                Err(stop) => return VerifyStep::Stop(stop),
            };
        }
        if out.failed
            && cmd.kind == "e2e"
            && let Some(why) = crate::edit_verify::e2e::could_not_start(&out.text)
        {
            on_event(LoopEvent::Thought(
                format!("The browser check could not run: {why}.").into(),
            ));
            continue;
        }
        note_check(ran, &cmd, &out);
        if !out.failed {
            passed.get_or_insert(cmd.command);
            continue;
        }
        let outcome = state
            .edit_verify
            .record_result(&cmd.command, false, &out.text);
        if send_back(
            input,
            history,
            last_assistant,
            &cmd,
            &outcome,
            state,
            on_event,
        ) {
            return VerifyStep::ContinueStep;
        }
        if let crate::edit_verify::VerifyOutcome::Exhausted {
            command,
            output,
            attempts,
        } = outcome
        {
            on_event(LoopEvent::Thought(
                format!(
                    "Verification (`{}`) still failing after {attempts} attempts.",
                    cmd.label
                )
                .into(),
            ));
            if !state.verify_exhausted_noted {
                state.verify_exhausted_noted = true;
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(&crate::edit_verify::exhausted_note(
                    &command, &output, attempts,
                )));
                return VerifyStep::ContinueStep;
            }
        }
        return VerifyStep::Proceed;
    }
    if let Some(command) = passed {
        let outcome = state.edit_verify.record_result(&command, true, "");
        crate::edit_verify::sync_local_verify_flag(&outcome, on_local(input));
    }
    VerifyStep::Proceed
}

fn on_local(input: &LoopIn<'_>) -> bool {
    crate::route::live::step_on_device() || crate::route::local::is_local(input.model)
}

/// Runs one check with its tool card. `Err` is a cancel or halt during it.
fn run_check(
    input: &LoopIn<'_>,
    state: &mut super::TurnState,
    name: &str,
    cmd: &crate::edit_verify::VerifyCommand,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Result<crate::tools::ToolOutput, StopReason> {
    let id = format!(
        "{}-{}",
        name.replace('_', "-"),
        state.edit_verify.next_run()
    );
    let mut card = |status: &str, detail: &str| {
        on_event(LoopEvent::Tool {
            id: id.clone(),
            name: name.into(),
            status: status.into(),
            detail: detail.into(),
            image: None,
        });
    };
    card("in_progress", &cmd.command);
    let stop = || input.cancel.is_cancelled() || stop_for_halt(input);
    let workspace_buf = state.workspace(input.workspace).to_path_buf();
    let out = crate::edit_verify::run_verify(
        workspace_buf.as_path(),
        Some(input.conversation_id),
        cmd,
        (&stop, &|| halted_everywhere(input)),
    );
    card(if out.failed { "failed" } else { "completed" }, &out.text);
    if input.cancel.is_cancelled() {
        return Err(StopReason::Cancelled);
    }
    if stop_for_halt(input) {
        return Err(StopReason::Halted);
    }
    Ok(out)
}

fn note_check(
    ran: &mut Vec<crate::post_check::Ran>,
    cmd: &crate::edit_verify::VerifyCommand,
    out: &crate::tools::ToolOutput,
) {
    crate::route::telemetry::note_check(!out.failed);
    ran.push(crate::post_check::Ran::new(
        "run_terminal_command",
        &serde_json::json!({ "command": cmd.command }).to_string(),
        !out.failed,
        &out.text,
        out.error_kind,
    ));
}

/// Returns a failed check to the model: to the same one while it has attempts
/// left, then once from this computer's model to an online one. `false` when
/// neither is left.
fn send_back(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    last_assistant: &str,
    cmd: &crate::edit_verify::VerifyCommand,
    outcome: &crate::edit_verify::VerifyOutcome,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> bool {
    let local = on_local(input);
    crate::edit_verify::sync_local_verify_flag(outcome, local);
    let note = match outcome {
        crate::edit_verify::VerifyOutcome::Passed { .. } => return false,
        crate::edit_verify::VerifyOutcome::Failed { .. } => {
            let Some(note) = state.edit_verify.failure_note_with_delta(outcome) else {
                return false;
            };
            crate::route::ladder::note_low_check();
            note
        }
        crate::edit_verify::VerifyOutcome::Exhausted {
            command,
            output,
            attempts,
        } => {
            if !local
                || state.verify_escalated
                || crate::code_panel::session_local_only(input.conversation_id)
                || nyx_core::offline::enabled()
            {
                return false;
            }
            let note = crate::edit_verify::escalation_note_with_delta(
                command,
                output,
                *attempts,
                state.edit_verify.defect_delta(),
            );
            state.verify_escalated = true;
            state.edit_verify.reset_attempts_for_escalation();
            on_event(LoopEvent::Thought(
                format!(
                    "Local verification (`{}`) failed after {attempts} \
                     attempts — escalating to frontier model.",
                    cmd.label
                )
                .into(),
            ));
            note
        }
    };
    drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
    history.push(cabin_note(&note));
    true
}

/// The announce verb is still unbacked, or the session todo list has open rows.
fn announced_goal_unfinished(conversation_id: &str, verb_unbacked: bool) -> bool {
    verb_unbacked
        || (!crate::session_tools::self_update::active(conversation_id)
            && crate::session_tools::todos_for(conversation_id)
                .iter()
                .any(|t| matches!(t.status.as_str(), "pending" | "in_progress")))
}

/// LO-51: tool calls the model wrote into its reply as text. A findings card
/// written that way is posted as the real card (it only shows a card). Offered
/// tools (including a plain `<shell_command>` recovered as
/// `run_terminal_command`) are promoted and run on the normal tool path in
/// [`super::stream::promote_written_calls`] before this runs. Anything still
/// left here was not offered or the session is read-only / Ask: strip it and
/// nudge once. A reply that is only a written call is never accepted as the
/// final answer.
fn handle_written_calls(
    reply: &str,
    fresh: &mut crate::checkpoint::Fresh,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<String> {
    let calls = nyx_core::tool_tags::written_calls(reply);
    if calls.is_empty() {
        return None;
    }
    let mut others: Vec<String> = Vec::new();
    for call in calls {
        if call.name == "report_findings" {
            if !crate::session_tools::report_findings(&call.body, on_event).failed {
                fresh.note_findings();
            }
        } else if !others.contains(&call.name) {
            others.push(call.name);
        }
    }
    (!others.is_empty()).then(|| {
        format!(
            "Your reply wrote {} as text. The person never sees that. Call tools as tool calls, or answer without them, in plain words.",
            others
                .iter()
                .map(|n| format!("<{n}>"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// Cited paths a note names before it says how many more there are.
const CITATIONS_NAMED: usize = 5;

/// The note that sends a reply back over `path:line` citations it can't
/// back, or `None` when every one checks out. A file this run wrote counts as
/// known even if no tool read it.
pub(crate) fn citation_note(
    reply: &str,
    workspace: &Path,
    read_ledger: &crate::grounding::ReadLedger,
    modified: &[String],
) -> Option<String> {
    let report = crate::grounding::verify_citations(reply, workspace, Some(read_ledger));
    let wrote = |label: &str| {
        let path = label.rsplit_once(':').map_or(label, |(p, _)| p);
        modified
            .iter()
            .any(|m| m.trim_start_matches("./").replace('\\', "/") == path)
    };
    // Only a `path:line` citation claims the run looked at that line; a
    // bare file name may be a question, a plan or a file still to make.
    let at_line = |label: &str| {
        label
            .rsplit_once(':')
            .is_some_and(|(_, line)| !line.is_empty() && line.bytes().all(|b| b.is_ascii_digit()))
    };
    let bad: Vec<&String> = report
        .unverified
        .iter()
        .filter(|label| at_line(label) && !(report.unread.contains(*label) && wrote(label)))
        .collect();
    if bad.is_empty() {
        return None;
    }
    let mut named = bad
        .iter()
        .take(CITATIONS_NAMED)
        .map(|c| format!("`{c}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let more = bad.len().saturating_sub(CITATIONS_NAMED);
    if more > 0 {
        named.push_str(&format!(" and {more} more"));
    }
    Some(format!(
        "Your reply cites {named}, which this run can't back: the file is missing, the line is \
         past its end, or no tool read it this run. Read the file and cite what is there, or \
         leave the citation out. Do not guess a path or a line."
    ))
}

fn finalize_grounding(
    last_assistant: &str,
    workspace: &Path,
    heavy_skill_active: bool,
    read_ledger: &crate::grounding::ReadLedger,
    history: &mut [InputItem],
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if last_assistant.trim().is_empty() && !(heavy_skill_active && read_ledger.any_failed()) {
        return;
    }
    let report = crate::grounding::verify_citations(last_assistant, workspace, Some(read_ledger));
    if heavy_skill_active && crate::grounding::should_replace_heavy_reply(&report, read_ledger) {
        let msg = crate::grounding::ungrounded_failure_message(&report, read_ledger);
        if let Some(InputItem::Message { content, .. }) = history
            .iter_mut()
            .rev()
            .find(|item| matches!(item, InputItem::Message { role, .. } if role == "assistant"))
        {
            *content = vec![ContentPart::InputText(msg.clone())];
        }
        on_event(LoopEvent::Unverified {
            paths: report.unverified,
            replaced_text: Some(msg),
        });
    } else if !report.unverified.is_empty() {
        on_event(LoopEvent::Unverified {
            paths: report.unverified,
            replaced_text: None,
        });
    }
}

/// Attaches a capped cabin note with newly introduced LSP diagnostics (<= 3 s)
/// for files successfully written in the tool batch that just ran. Skips when
/// the turn is read-only, chat-only, cancelled, halted, wrote no files, or no
/// language server is available.
pub(super) fn attach_post_edit_lsp_diagnostics(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    step_ran: &[crate::post_check::Ran],
    state: &mut super::TurnState,
) {
    if state.gate.readonly_session
        || crate::code_guard::is_chat_only(input.conversation_id)
        || input.cancel.is_cancelled()
        || stop_for_halt(input)
    {
        return;
    }
    let mut edited: Vec<String> = Vec::new();
    for ran in step_ran {
        if !ran.ok {
            continue;
        }
        let args = serde_json::from_str(&ran.args).unwrap_or_default();
        for (path, leaves) in crate::tools::file_ops::changes(&ran.name, &args) {
            // A deleted or moved file has nothing left to check there.
            if leaves == crate::tools::file_ops::Leaves::File && !edited.contains(&path) {
                edited.push(path);
            }
        }
    }
    if edited.is_empty() {
        return;
    }
    let session = (!input.conversation_id.is_empty()).then_some(input.conversation_id);
    let workspace_buf = state.workspace(input.workspace).to_path_buf();
    if let Some(note) = crate::tools::lsp::post_edit_diagnostics(
        workspace_buf.as_path(),
        session,
        &edited,
        crate::tools::lsp::POST_EDIT_DIAGNOSTICS_BUDGET,
        &mut state.lsp_diagnostics_seen,
    ) {
        history.push(cabin_note(&note));
    }
}

const PARAPHRASE_RETRY_NOTE: &str = "Your reply repeated or paraphrased background system or environment notes instead of answering the user's latest message. Answer the user's latest request directly in plain words.";
const PARAPHRASE_ALL_FAILED_RETRY_NOTE: &str = "Your reply repeated or paraphrased background system or environment notes instead of answering the user's latest message, and every tool call this turn failed. Say plainly that the steps failed and what you were trying to do.";
const ALL_FAILED_RETRY_NOTE: &str = "Every tool call you ran this turn failed. Do not give an unrelated answer or pretend it worked. Say plainly that the steps failed and what you were trying to do.";

fn turn_context_blocks<'a>(
    system: &'a str,
    history: &'a [InputItem],
    ask_at: usize,
) -> Vec<&'a str> {
    let mut blocks = Vec::new();
    if !system.trim().is_empty() {
        blocks.push(system);
    }
    const INTERNAL_TAGS: &[&str] = &[
        "<cabin-note>",
        "<standing_rules>",
        "<memory-context>",
        "<learned-context>",
        "<background-notice>",
    ];
    for (idx, item) in history.iter().enumerate() {
        let InputItem::Message { role, content } = item else {
            continue;
        };
        if role != "user" {
            continue;
        }
        for part in content {
            let ContentPart::InputText(text) = part else {
                continue;
            };
            if idx >= ask_at {
                if let Some((volatile, _)) = crate::prefix_cache::split_user_turn(text) {
                    if !volatile.trim().is_empty() {
                        blocks.push(volatile);
                    }
                }
            }
            let trimmed = text.trim_start();
            if INTERNAL_TAGS.iter().any(|tag| trimmed.starts_with(tag)) {
                blocks.push(text.as_str());
            }
        }
    }
    blocks
}

fn paraphrase_fallback_reply(user_text: &str) -> String {
    let ask: String = user_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    if ask.is_empty() {
        "I couldn't put together a direct answer yet. Tell me if you'd like me to try again or take a different approach.".to_string()
    } else {
        format!(
            "I couldn't put together a direct answer for \"{ask}\" yet. Tell me if you'd like me to try again or take a different approach."
        )
    }
}

fn replace_reply(
    history: &mut Vec<InputItem>,
    on_event: &mut dyn FnMut(LoopEvent),
    last_assistant: &mut String,
    overlap_prior: &mut Option<String>,
    replacement: String,
) {
    drop_failed_draft(history, on_event, last_assistant, overlap_prior);
    on_event(LoopEvent::Text(replacement.clone()));
    history.push(InputItem::Message {
        role: "assistant".into(),
        content: vec![ContentPart::InputText(replacement.clone())],
    });
    *last_assistant = replacement;
}

#[cfg(test)]
#[path = "finalize_honesty_tests.rs"]
mod finalize_honesty_tests;
