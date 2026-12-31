//! Stream-time [`nyx_core::VisibleReplyFilter`] for the agent loop.

use nyx_core::{
    classify_visible_reply, StepMeta, StepRole, VisibleParts, VisibleReplyFilter,
};

use super::LoopEvent;

pub(crate) fn step_id(conversation_id: &str, turn_no: u32) -> String {
    format!("{conversation_id}-{turn_no}")
}

pub(crate) fn offered_tool_names(tools: &[serde_json::Value]) -> Vec<String> {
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

/// Tag-stripped assistant text before visible_reply classification.
pub(crate) fn pipeline_assistant(raw: &str) -> String {
    nyx_core::collapse_exact_repeat(&nyx_core::strip_known_prompt_echo(
        &nyx_core::strip_thinking(&nyx_core::tool_tags::strip_tool_tags(
            &nyx_core::strip_turn_labels(raw),
        )),
    ))
}

pub(crate) fn classify_piped(raw: &str, meta: &StepMeta) -> VisibleParts {
    classify_visible_reply(&pipeline_assistant(raw), meta)
}

pub(crate) struct VisibleStep {
    step_id: String,
    filter: VisibleReplyFilter,
    /// Answer text already sent as [`LoopEvent::Text`] this step.
    streamed_answer: String,
}

impl VisibleStep {
    pub(crate) fn new(
        conversation_id: &str,
        turn_no: u32,
        tools: &[serde_json::Value],
        requested_writing: bool,
    ) -> Self {
        // Start as Final so a no-tool reply with tools still offered can stream
        // and save. [`Self::finish`] switches to PreTool only when the model
        // actually emitted tool calls.
        let step_id = step_id(conversation_id, turn_no);
        let meta = StepMeta {
            turn_id: conversation_id.to_string(),
            step_id: step_id.clone(),
            role: StepRole::Final,
            offered_tools: offered_tool_names(tools),
            requested_writing,
            ..StepMeta::default()
        };
        Self {
            step_id,
            filter: VisibleReplyFilter::new(meta),
            streamed_answer: String::new(),
        }
    }

    pub(crate) fn reset(
        &mut self,
        conversation_id: &str,
        turn_no: u32,
        tools: &[serde_json::Value],
        requested_writing: bool,
    ) {
        *self = Self::new(conversation_id, turn_no, tools, requested_writing);
    }

    /// Overlap rewrite dropped the draft already shown: clear streamed
    /// answer state so the next body is not reconciled against it.
    pub(crate) fn clear_streamed(&mut self) {
        let meta = self.filter.meta().clone();
        self.filter = VisibleReplyFilter::new(meta);
        self.streamed_answer.clear();
    }

    pub(crate) fn push_body(
        &mut self,
        body: &str,
        on_event: &mut dyn FnMut(LoopEvent),
    ) -> VisibleParts {
        let parts = self.filter.push(body);
        self.emit_delta(&parts, on_event);
        parts
    }

    fn emit_delta(&mut self, parts: &VisibleParts, on_event: &mut dyn FnMut(LoopEvent)) {
        if !parts.thought.is_empty() {
            on_event(LoopEvent::Thought(parts.thought.clone().into()));
        }
        if !parts.commentary.is_empty() {
            on_event(LoopEvent::Thought(parts.commentary.clone().into()));
        }
        if !parts.answer.is_empty() {
            on_event(LoopEvent::Text(parts.answer.clone()));
            self.streamed_answer.push_str(&parts.answer);
        }
    }

    /// End of step: set role from tool calls, reconcile streamed text, return parts.
    pub(crate) fn finish(
        &mut self,
        has_tool_calls: bool,
        interrupted: bool,
        on_event: &mut dyn FnMut(LoopEvent),
    ) -> VisibleParts {
        let role = if interrupted {
            StepRole::Interrupted
        } else if has_tool_calls {
            StepRole::PreTool
        } else {
            StepRole::Final
        };
        self.filter.set_role(role);
        let parts = self.filter.finish();

        if role == StepRole::PreTool && parts.leaked && !parts.thought.is_empty() {
            on_event(LoopEvent::Thought(parts.thought.clone().into()));
        }

        let target = parts.answer.clone();
        if role == StepRole::PreTool && target.is_empty() && !self.streamed_answer.is_empty() {
            // Keep clean narration already shown before the tool call; do not
            // wipe it with an empty TextReplace. History scrub still omits it.
            return parts;
        }
        if self.streamed_answer.is_empty() {
            // Short replies held during push still need a normal Text event.
            if !target.is_empty() {
                on_event(LoopEvent::Text(target.clone()));
                self.streamed_answer = target;
            }
        } else if self.streamed_answer != target {
            on_event(LoopEvent::TextReplace {
                step_id: self.step_id.clone(),
                text: target.clone(),
            });
            self.streamed_answer = target;
        }
        parts
    }
}

/// History row for an assistant message when classification leaves no clean answer.
pub(crate) fn assistant_history_text(raw: &str, meta: &StepMeta) -> Option<String> {
    let answer = classify_piped(raw, meta).answer;
    (!answer.trim().is_empty()).then_some(answer)
}

fn assistant_message_text(item: &crate::InputItem) -> Option<&str> {
    match item {
        crate::InputItem::Message { role, content } if role == "assistant" => {
            content.iter().find_map(|part| match part {
                crate::ContentPart::InputText(text) => Some(text.as_str()),
                _ => None,
            })
        }
        _ => None,
    }
}

pub(crate) fn scrub_pretool_assistant(
    conversation_id: &str,
    turn_no: u32,
    offered_tools: &[serde_json::Value],
    requested_writing: bool,
    last_assistant: &mut String,
    history: &mut Vec<crate::InputItem>,
) {
    use crate::ContentPart;

    let meta = StepMeta {
        turn_id: conversation_id.to_string(),
        step_id: step_id(conversation_id, turn_no),
        role: StepRole::PreTool,
        offered_tools: offered_tool_names(offered_tools),
        requested_writing,
        ..StepMeta::default()
    };
    let raw = last_assistant.clone();
    let parts = classify_piped(last_assistant, &meta);
    *last_assistant = parts.answer.clone();
    // Only remove/replace an assistant row this step actually created.
    // A tool-only step that never saved prose must not delete a prior turn.
    if raw.trim().is_empty() {
        return;
    }
    let Some(idx) = history
        .iter()
        .rposition(|item| assistant_message_text(item) == Some(raw.as_str()))
    else {
        return;
    };
    if parts.answer.trim().is_empty() {
        history.remove(idx);
    } else if let crate::InputItem::Message { content, .. } = &mut history[idx] {
        *content = vec![ContentPart::InputText(parts.answer.clone())];
    }
}

pub(crate) fn polish_final_assistant(
    conversation_id: &str,
    turn_no: u32,
    offered_tools: &[serde_json::Value],
    requested_writing: bool,
    posted_findings: bool,
    already_recovered: &mut bool,
    last_assistant: &mut String,
    history: &mut Vec<crate::InputItem>,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    let meta = StepMeta {
        turn_id: conversation_id.to_string(),
        step_id: step_id(conversation_id, turn_no),
        role: StepRole::Final,
        offered_tools: offered_tool_names(offered_tools),
        requested_writing,
        ..StepMeta::default()
    };
    if last_assistant.trim() == nyx_core::REPLY_RECOVERY_STATUS
        || last_assistant.trim() == nyx_core::FINDINGS_POINT_STATUS
    {
        *already_recovered = true;
        return;
    }
    let raw = last_assistant.clone();
    let parts = classify_piped(last_assistant, &meta);
    if parts.leaked && parts.answer.trim().is_empty() && !*already_recovered {
        *already_recovered = true;
        let status = if posted_findings {
            nyx_core::FINDINGS_POINT_STATUS
        } else {
            nyx_core::REPLY_RECOVERY_STATUS
        };
        on_event(LoopEvent::Text(status.to_string()));
        *last_assistant = status.to_string();
        replace_or_push_this_step_assistant(history, &raw, last_assistant);
        return;
    }
    if parts.answer != raw {
        on_event(LoopEvent::TextReplace {
            step_id: meta.step_id.clone(),
            text: parts.answer.clone(),
        });
        *last_assistant = parts.answer.clone();
        replace_or_push_this_step_assistant(history, &raw, last_assistant);
    }
}

/// Update the history row created from `raw`, or push when this step had none.
/// Never mutates a prior turn's assistant message.
pub(crate) fn replace_or_push_this_step_assistant(
    history: &mut Vec<crate::InputItem>,
    raw: &str,
    text: &str,
) {
    use crate::ContentPart;

    if !raw.trim().is_empty() {
        if let Some(idx) = history
            .iter()
            .rposition(|item| assistant_message_text(item) == Some(raw))
        {
            if text.trim().is_empty() {
                history.remove(idx);
            } else if let crate::InputItem::Message { content, .. } = &mut history[idx] {
                *content = vec![ContentPart::InputText(text.to_string())];
            }
            return;
        }
    }
    if !text.trim().is_empty() {
        history.push(crate::InputItem::Message {
            role: "assistant".into(),
            content: vec![ContentPart::InputText(text.to_string())],
        });
    }
}
