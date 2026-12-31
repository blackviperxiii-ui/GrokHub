//! Event emission, history note helpers, and halt/steer utilities for the agent loop.

use crate::{ContentPart, FunctionCall, InputItem, Usage};
use nyx_core::DISCARDED_ATTEMPT;

use super::repeats::Repeats;
use super::{LoopEvent, LoopIn};

pub(super) fn stop_with_note(
    history: &mut Vec<InputItem>,
    on_event: &mut dyn FnMut(LoopEvent),
    note: String,
) {
    on_event(LoopEvent::Text(format!("\n\n{note}")));
    history.push(InputItem::Message {
        role: "assistant".into(),
        content: vec![ContentPart::InputText(note)],
    });
}

/// Drop the text of an attempt that made no tool call, before a repair continue.
/// The host cuts the bubble back; the model sees a stub instead of the draft.
pub(super) fn drop_failed_draft(
    history: &mut [InputItem],
    on_event: &mut dyn FnMut(LoopEvent),
    attempt_text: &str,
    overlap_prior: &mut Option<String>,
) {
    if attempt_text.trim().is_empty() {
        return;
    }
    // The dropped bubble must not suppress the retry's identical stream.
    *overlap_prior = None;
    on_event(LoopEvent::DraftDropped);
    for item in history.iter_mut().rev() {
        match item {
            InputItem::Message { role, content } if role == "assistant" => {
                *content = vec![ContentPart::InputText(DISCARDED_ATTEMPT.into())];
                return;
            }
            InputItem::Message { .. } => return,
            _ => {}
        }
    }
}

/// Withdraw a refused reply before it runs again on this computer's model:
/// the host cuts the bubble back, and the model's history loses the refusal
/// entirely (its sealed reasoning too, back to `step_start`, the history's
/// length before the step), so the retry sees the same request the refusing
/// model saw.
pub(super) fn drop_refused_draft(
    history: &mut Vec<InputItem>,
    step_start: usize,
    on_event: &mut dyn FnMut(LoopEvent),
    attempt_text: &str,
    overlap_prior: &mut Option<String>,
) {
    if !attempt_text.trim().is_empty() {
        *overlap_prior = None;
        on_event(LoopEvent::DraftDropped);
    }
    history.truncate(step_start);
}

pub(super) fn emit_usage(
    on_event: &mut dyn FnMut(LoopEvent),
    usage: &Usage,
    history: &[InputItem],
    limit: u64,
) {
    on_event(LoopEvent::Meter {
        used: crate::compact::estimate_input_tokens(history),
        limit,
    });
    on_event(LoopEvent::Usage(usage.clone()));
}

/// A finished show_panel hands the chat its whole panel, before the clipped
/// row. The tool only finishes on a spec that parses, and only with generative
/// UI on, so a refused or failed call never draws one. The chat loop and the
/// desktop episode kernel both call this.
pub(crate) fn emit_panel(
    on_event: &mut dyn FnMut(LoopEvent),
    id: &str,
    call: &FunctionCall,
    status: &str,
) {
    if status != "completed" || call.name != crate::tools::SHOW_PANEL {
        return;
    }
    if let Ok(spec) = nyx_core::panel_spec::panel_spec_from_args(&call.arguments) {
        if let Ok(spec) = serde_json::to_value(spec) {
            on_event(LoopEvent::Panel {
                id: id.to_string(),
                spec,
            });
        }
    }
}

pub(crate) fn emit_tool(
    on_event: &mut dyn FnMut(LoopEvent),
    id: &str,
    call: &FunctionCall,
    status: &str,
    detail: &str,
    image: Option<String>,
) {
    emit_tool_with_app(on_event, id, call, status, detail, image, None);
}

/// Like [`emit_tool`], and emits an MCP App host card when `app` is set.
pub(crate) fn emit_tool_with_app(
    on_event: &mut dyn FnMut(LoopEvent),
    id: &str,
    call: &FunctionCall,
    status: &str,
    detail: &str,
    image: Option<String>,
    app: Option<crate::mcp::McpAppView>,
) {
    emit_panel(on_event, id, call, status);
    if status == "completed" {
        if let Some(app) = app {
            on_event(LoopEvent::McpApp {
                id: id.to_string(),
                app,
            });
        }
    }
    // The row shows what the tool said, not the untrusted fence around it.
    let detail = crate::tools::fence::display_text(detail);
    on_event(LoopEvent::Tool {
        id: id.to_string(),
        name: call.name.clone(),
        status: status.into(),
        detail: clip(&detail, detail_limit(&detail)),
        image,
    });
}

pub(super) fn stop_for_halt(input: &LoopIn<'_>) -> bool {
    let stop = input.halt.halted() || input.tasks.as_ref().is_some_and(|hub| hub.is_halted());
    if stop {
        if let Some(tasks) = &input.tasks {
            if input.halt.everywhere() {
                tasks.mark_halted_everywhere();
            }
            tasks.halt_all();
        }
    }
    stop
}

/// Whether everything was halted, which gives a command no time to end.
pub(super) fn halted_everywhere(input: &LoopIn<'_>) -> bool {
    input.halt.everywhere()
        || input
            .tasks
            .as_ref()
            .is_some_and(|hub| hub.is_halted_everywhere())
}

pub(super) fn inject_notices(input: &LoopIn<'_>, history: &mut Vec<InputItem>) {
    let Some(tasks) = &input.tasks else {
        return;
    };
    // Everything that finished since the last step goes in as one message,
    // so helpers that end together cost one turn item, not one each.
    let notes: Vec<String> = tasks
        .drain_notices()
        .iter()
        .map(|note| note.render())
        .collect();
    if notes.is_empty() {
        return;
    }
    let text = format!(
        "<background-notice>\n{}\n</background-notice>",
        notes.join("\n\n")
    );
    history.push(user_message(&text, None));
}

pub(super) fn usage_pending(usage: &Usage) -> bool {
    usage.input_tokens != 0
        || usage.output_tokens != 0
        || usage.reasoning_tokens != 0
        || usage.cost_in_usd_ticks != 0
}

/// Moves the queued steers into the history as the person's messages. True
/// when there was one, so the loop goes on to a model call.
pub(super) fn take_steers(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    repeats: &mut Repeats,
) -> bool {
    let notes = input.steer.drain();
    for note in &notes {
        note_steer(input, note);
        repeats.on_steer(note);
        crate::session_tools::reopen_steps_for_steer(input.conversation_id, note);
        crate::compact::set_run_context(
            input.conversation_id,
            repeats.latest_steer(),
            repeats.already_read_summary(),
        );
        history.push(user_message(note, None));
        if let Some(summary) = repeats.steer_context_note(input.conversation_id) {
            history.push(cabin_note(&summary));
        }
    }
    !notes.is_empty()
}

/// A steer is the person's own words mid-run, so the Auto judge keeps it as an ask.
pub(super) fn note_steer(input: &LoopIn<'_>, note: &str) {
    crate::temporal_memory::note_steer(input.conversation_id, note);
    if input.depth == 0 {
        crate::auto_review::note_ask(input.conversation_id, note);
    }
}

/// A note the app adds to the chat for the model (a nudge to keep going, a
/// checkpoint, a stop hook), tagged so it never reads as the person's words:
/// not to the model, not to the summary, and not to the rules compaction pins.
pub(super) fn cabin_note(text: &str) -> InputItem {
    user_message(&crate::compact::cabin_note_text(text), None)
}

pub(super) fn user_message(text: &str, image: Option<&str>) -> InputItem {
    let mut content = vec![ContentPart::InputText(text.to_string())];
    if let Some(url) = image.map(str::trim).filter(|s| !s.is_empty()) {
        content.push(ContentPart::InputImage(url.to_string()));
    }
    InputItem::Message {
        role: "user".into(),
        content,
    }
}

pub(super) fn tool_id(call: &FunctionCall) -> String {
    if call.call_id.is_empty() {
        format!("tool-{}", call.name)
    } else {
        call.call_id.clone()
    }
}

fn detail_limit(detail: &str) -> usize {
    if detail.contains("IMAGINE:") {
        4000
    } else {
        180
    }
}

pub(super) fn clip(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}
