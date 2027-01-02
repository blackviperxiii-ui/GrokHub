//! Finalize guard for action asks that end with zero tools and a promise.

use crate::{ContentPart, InputItem};

use super::events::{cabin_note, drop_failed_draft};
use super::finalize::EmptyReplyOutcome;
use super::{LoopEvent, LoopIn, StopReason, TurnState, ZeroToolGuard};
use super::Kept;

/// The note before the constrained retry on the same local model.
pub(super) const CONSTRAINED_NOTE: &str = "That was a second promise and still no tool ran. Answer with the one tool call that starts this task. Only if no tool can help, say exactly what is missing.";

/// Whether the legacy announced-not-done path should stay off this reply.
pub(super) fn skips_announced(state: &TurnState) -> bool {
    state.zero_tool_action
        && !matches!(
            state.zero_tool_guard,
            ZeroToolGuard::ToolStarted | ZeroToolGuard::Clarified | ZeroToolGuard::ReportedBlocked,
        )
}

fn blocked_user_message() -> String {
    if nyx_core::offline::enabled() {
        return "I haven't started. The device is offline, so I couldn't run the tools this needs."
            .to_string();
    }
    let notion = crate::mcp::connected_service_names()
        .iter()
        .any(|s| s.eq_ignore_ascii_case("notion"));
    if !notion {
        return "I haven't started. Notion isn't connected, so I couldn't read the card.".to_string();
    }
    "I haven't started. I still couldn't run a tool for this — say what's missing or connect what the task needs.".to_string()
}

fn bad_zero_tool_reply(last_assistant: &str) -> bool {
    // Done-claims stay on finalize's unbacked_done path (UNBACKED_DONE_NOTE)
    // so one reply never consumes both retries. Promises use this guard.
    crate::route::action_intent::is_zero_tool_promise(last_assistant)
        && !crate::route::action_intent::is_valid_zero_tool_ending(last_assistant)
}

pub(super) fn handle(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    last_assistant: &str,
    kept: &Kept,
    state: &mut TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<EmptyReplyOutcome> {
    if input.depth != 0
        || !state.zero_tool_action
        || state.gate.readonly_session
        || input.cancel.is_cancelled()
    {
        return None;
    }
    if !kept.ran.is_empty() {
        if !matches!(state.zero_tool_guard, ZeroToolGuard::ToolStarted) {
            state.zero_tool_guard = ZeroToolGuard::ToolStarted;
        }
        return None;
    }
    if crate::route::action_intent::is_valid_zero_tool_ending(last_assistant) {
        state.zero_tool_guard = ZeroToolGuard::Clarified;
        return None;
    }
    if !bad_zero_tool_reply(last_assistant) {
        return None;
    }

    match state.zero_tool_guard {
        ZeroToolGuard::Clarified | ZeroToolGuard::ReportedBlocked | ZeroToolGuard::ToolStarted => {
            return None;
        }
        ZeroToolGuard::Initial => {
            state.zero_tool_guard = ZeroToolGuard::Retried;
            crate::route::ladder::note_low_check();
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(
                crate::route::action_intent::ZERO_TOOL_ACTION_NOTE,
            ));
            state.tools_forced = true;
            return Some(EmptyReplyOutcome::ContinueStep);
        }
        ZeroToolGuard::Retried
            if state.step_on_device
                && crate::local_harness::repair::checked(input.conversation_id)
                && state.strikes.take_constrained_retry() =>
        {
            // The same model once more, held to a grammar of its tools.
            crate::local_harness::repair::constrain_next(input.conversation_id);
            drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
            history.push(cabin_note(CONSTRAINED_NOTE));
            state.tools_forced = true;
            return Some(EmptyReplyOutcome::ContinueStep);
        }
        ZeroToolGuard::Retried => {
            state.zero_tool_guard = ZeroToolGuard::Escalating;
            let current = state
                .step_model
                .as_deref()
                .unwrap_or(input.model)
                .to_string();
            let priors = crate::route::action_intent::prior_user_texts(history, state.ask_at);
            let prior_refs = crate::route::action_intent::prior_refs(&priors);
            if let Some(model) = crate::route::action_escalate::pick_next(
                input.conversation_id,
                &current,
                &state.tried_escalate_models,
                user_text,
                &prior_refs,
            ) {
                state.tried_escalate_models.push(model.clone());
                crate::route::escalate::hold(input.conversation_id, &model);
                state.step_model = Some(model);
                crate::route::ladder::note_low_check();
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(
                crate::route::action_intent::ZERO_TOOL_ACTION_NOTE,
            ));
                state.tools_forced = true;
                return Some(EmptyReplyOutcome::ContinueStep);
            }
            // fall through to blocked
            state.zero_tool_guard = ZeroToolGuard::ReportedBlocked;
        }
        ZeroToolGuard::Escalating => {
            let current = state
                .step_model
                .as_deref()
                .unwrap_or(input.model)
                .to_string();
            let priors = crate::route::action_intent::prior_user_texts(history, state.ask_at);
            let prior_refs = crate::route::action_intent::prior_refs(&priors);
            if let Some(model) = crate::route::action_escalate::pick_next(
                input.conversation_id,
                &current,
                &state.tried_escalate_models,
                user_text,
                &prior_refs,
            ) {
                state.tried_escalate_models.push(model.clone());
                crate::route::escalate::hold(input.conversation_id, &model);
                state.step_model = Some(model);
                drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
                history.push(cabin_note(
                crate::route::action_intent::ZERO_TOOL_ACTION_NOTE,
            ));
                state.tools_forced = true;
                return Some(EmptyReplyOutcome::ContinueStep);
            }
            state.zero_tool_guard = ZeroToolGuard::ReportedBlocked;
        }
    }

    if state.zero_tool_guard == ZeroToolGuard::ReportedBlocked {
        let text = blocked_user_message();
        drop_failed_draft(history, on_event, last_assistant, &mut state.overlap_prior);
        on_event(LoopEvent::Text(format!("\n\n{text}")));
        history.push(InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(text)],
        });
        return Some(EmptyReplyOutcome::Finish(StopReason::EndTurn, false));
    }
    None
}

pub(super) fn seed_action_turn(
    state: &mut TurnState,
    user_text: &str,
    history: &[InputItem],
) {
    if state.zero_tool_action {
        return;
    }
    state.zero_tool_action = crate::route::action_intent::action_for_turn(user_text, history, state.ask_at).is_some();
}