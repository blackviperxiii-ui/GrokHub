//! Model streaming, tag folding, retry/failover handling, and text-call promotion.

use crate::tools;
use crate::{
    CancelToken, ClientError, ContentPart, FunctionCall, InputItem, StreamEvent, TurnOutput,
};

use nyx_core::StepMeta;

use super::compact::{run_compact_pass, CompactPass};
use super::events::{
    cabin_note, drop_failed_draft, emit_tool, emit_usage, stop_with_note, tool_id,
};
use super::overlap::OverlapSuppressor;
use super::prepare::PreparedRequest;
use super::visible_stream::{self, VisibleStep};
use super::{
    strikes, LoopEvent, LoopIn, RetryPhase, StopReason, TurnKept, BAD_ARGS_RETRIES, BAD_ARGS_STOP,
    BAD_ARGS_TOOL, BUSY_GAVE_UP, INTERRUPTED, TRUNCATED_STOP, TRUNCATED_STREAK_LIMIT,
    TRUNCATED_TOOL,
};

/// Times one turn picks itself back up after a busy or dropped model.
pub(super) const MAX_RESUMES: u32 = 2;
/// Times a local call watchdog trip retries locally on the same model.
const MAX_LOCAL_WATCHDOG_RETRIES: u32 = 1;
/// Shown when a local call trips the no-progress watchdog again after retrying.
pub(super) const LOCAL_NO_PROGRESS_STOP: &str =
    "The local model stopped making progress, even after one retry.";
const WATCHDOG_RETRY_CAP: usize = 128;

#[derive(Clone)]
struct WatchdogRetryState {
    count: u32,
    local_model: Option<String>,
}

fn watchdog_retries() -> std::sync::MutexGuard<'static, crate::lru_map::LruMap<WatchdogRetryState>>
{
    static RETRIES: std::sync::Mutex<crate::lru_map::LruMap<WatchdogRetryState>> =
        std::sync::Mutex::new(crate::lru_map::LruMap::new(WATCHDOG_RETRY_CAP));
    RETRIES.lock().unwrap_or_else(|e| e.into_inner())
}

fn watchdog_retry_key(input: &LoopIn<'_>, state: &super::TurnState) -> String {
    format!(
        "{}:{}:{}",
        input.conversation_id,
        input.agent_id.unwrap_or(""),
        state.router_turn_id.unwrap_or(0),
    )
}

/// HTTP 400 or 422: the provider refused what was sent, which a bad tool
/// schema can cause.
fn refused_over_a_schema(err: &ClientError) -> bool {
    matches!(err, ClientError::Protocol(m) if m.starts_with("HTTP 400") || m.starts_with("HTTP 422"))
}

/// The model couldn't answer for a reason that clears: busy, rate limited,
/// stalled, dropped or cut off. A refused key, a bad request, a cancel or a
/// prompt too long never resumes.
fn resumable(err: &ClientError) -> bool {
    !err.is_context_length()
        && (err.is_retryable()
            || matches!(err, ClientError::IdleTimeout | ClientError::CutOff(_))
            || crate::route::local_http::is_local_no_progress(err))
}

/// The error the chat shows once the turn has stopped. A model still busy
/// after its resumes reads as a plain sentence, not the provider's raw body,
/// and never as a retry still under way (the chat would wait on it forever).
fn final_error(err: &ClientError) -> String {
    if crate::route::local_http::is_local_no_progress(err) {
        return LOCAL_NO_PROGRESS_STOP.into();
    }
    match err {
        ClientError::RateLimited { .. } | ClientError::Server { .. } if resumable(err) => {
            BUSY_GAVE_UP.into()
        }
        _ => err.to_string(),
    }
}

fn resume_thought(attempt: u32) -> String {
    if attempt <= 1 {
        "The model was busy, so I'm picking this back up where it stopped.".into()
    } else {
        "Still busy, so I'm trying another route.".into()
    }
}

/// Upper bound on a resumable step's pause, matching [`crate::retry::MAX_RETRY_BACKOFF`].
pub(super) const MAX_RESUME_WAIT: std::time::Duration = crate::retry::MAX_RETRY_BACKOFF;

/// How long a resumable step pauses before retrying.
///
/// For [`ClientError::RateLimited`] with a positive `retry_after_secs`, honors
/// the server's hint up to [`MAX_RESUME_WAIT`]. Otherwise pauses 2 s on attempt
/// 1, then 5 s.
pub(super) fn resume_wait_duration(attempt: u32, err: &ClientError) -> std::time::Duration {
    if let ClientError::RateLimited {
        retry_after_secs: Some(secs),
        ..
    } = err
        && *secs > 0
    {
        return std::time::Duration::from_secs(*secs).min(MAX_RESUME_WAIT);
    }
    let secs = if attempt <= 1 { 2 } else { 5 };
    std::time::Duration::from_secs(secs)
}

/// A short, cancellable pause before the step goes again.
fn resume_wait(attempt: u32, err: &ClientError, cancel: &CancelToken) -> bool {
    let real_wait = resume_wait_duration(attempt, err);
    let wait = if cfg!(test) {
        std::time::Duration::from_millis(5).min(real_wait)
    } else {
        real_wait
    };
    let slice = std::time::Duration::from_millis(50);
    let start = std::time::Instant::now();
    while start.elapsed() < wait {
        if cancel.is_cancelled() {
            return false;
        }
        std::thread::sleep(slice.min(wait));
    }
    !cancel.is_cancelled()
}

fn rate_wait_note(wait: std::time::Duration) -> String {
    let secs = wait.as_secs_f64().ceil().max(1.0) as u64;
    format!("\n\nThe model is busy right now, trying again in {secs} s.\n\n")
}

/// Note one rate-limit wait. The thought keeps the wait in seconds; the
/// retry event is the line the chat shows on this turn or helper.
fn note_rate_retry(
    input: &LoopIn<'_>,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    state.retry_attempt = state.retry_attempt.saturating_add(1);
    state.retry_open = true;
    on_event(LoopEvent::Retry {
        helper: input.agent_id.map(str::to_string),
        attempt: state.retry_attempt,
        state: RetryPhase::Retrying,
        wait_ms: None,
    });
}

/// The call answered after a rate-limit wait.
fn note_rate_recovered(
    input: &LoopIn<'_>,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if !state.retry_open {
        return;
    }
    state.retry_open = false;
    on_event(LoopEvent::Retry {
        helper: input.agent_id.map(str::to_string),
        attempt: state.retry_attempt,
        state: RetryPhase::Recovered,
        wait_ms: None,
    });
}

/// Drop a retry line that will not recover: give-up or stop.
fn clear_rate_retry(
    input: &LoopIn<'_>,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if !state.retry_open {
        return;
    }
    state.retry_open = false;
    on_event(LoopEvent::Retry {
        helper: input.agent_id.map(str::to_string),
        attempt: state.retry_attempt,
        state: RetryPhase::Cleared,
        wait_ms: None,
    });
}

/// Trail span: a Grok request was billed past xAI's long-context price step.
fn record_price_step(conversation_id: &str, model: &str, input_tokens: u64) {
    let args = serde_json::json!({"model": model, "input_tokens": input_tokens}).to_string();
    let reason = "prompt at or over the 200k long-context price step";
    let span = crate::harness::Span::deny(conversation_id, "price_step", &args, reason, "soft")
        .in_turn(conversation_id, 0);
    let _ = crate::harness::append_span(&crate::perm::config_dir(), &span);
}

/// Trail span for a length-truncated model reply (`turn_truncated`).
fn record_turn_truncated(conversation_id: &str, reason: Option<&str>, streak: u32) {
    let reason = reason.unwrap_or("max_output_tokens");
    let args = serde_json::json!({
        "reason": reason,
        "streak": streak,
    })
    .to_string();
    let span = crate::harness::Span::deny(conversation_id, "turn_truncated", &args, reason, "soft")
        .in_turn(conversation_id, 0);
    let _ = crate::harness::append_span(&crate::perm::config_dir(), &span);
}

/// Fold inline thought tags out of a content delta into Thought vs Text.
#[allow(clippy::too_many_arguments)]
fn emit_content_delta(
    text: &str,
    think_tags: &mut nyx_core::ThinkTagFold,
    tool_tags: &mut nyx_core::tool_tags::ToolTagFilter,
    shown: &mut String,
    held_text: &mut String,
    hold_stream: bool,
    suppressor: &mut Option<OverlapSuppressor>,
    visible: &mut VisibleStep,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    emit_think_tag_out(
        think_tags.push(text),
        tool_tags,
        shown,
        held_text,
        hold_stream,
        suppressor,
        visible,
        on_event,
    );
}

#[allow(clippy::too_many_arguments)]
fn emit_think_tag_out(
    out: nyx_core::ThinkTagOut,
    tool_tags: &mut nyx_core::tool_tags::ToolTagFilter,
    shown: &mut String,
    held_text: &mut String,
    hold_stream: bool,
    suppressor: &mut Option<OverlapSuppressor>,
    visible: &mut VisibleStep,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if !out.thought.is_empty() {
        on_event(LoopEvent::Thought(out.thought.into()));
    }
    if out.body.is_empty() {
        return;
    }
    let body = tool_tags.feed(&out.body);
    if body.is_empty() {
        return;
    }
    reconcile_visible(
        &body,
        shown,
        held_text,
        hold_stream,
        suppressor,
        visible,
        on_event,
    );
}

/// Overlap-suppress first (dedupe / resume continuation), then visible-reply
/// filter (thought leak scrub) before Text events.
#[allow(clippy::too_many_arguments)]
fn reconcile_visible(
    chunk: &str,
    shown: &mut String,
    held_text: &mut String,
    hold_stream: bool,
    suppressor: &mut Option<OverlapSuppressor>,
    visible: &mut VisibleStep,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    let (drop_draft, emit) = if let Some(guard) = suppressor.as_mut() {
        let out = guard.feed(chunk);
        *shown = guard.shown();
        (out.drop_draft, out.emit)
    } else {
        shown.push_str(chunk);
        (false, chunk.to_string())
    };
    if drop_draft {
        held_text.clear();
        visible.clear_streamed();
        on_event(LoopEvent::DraftDropped);
    }
    if emit.is_empty() {
        return;
    }
    if hold_stream {
        held_text.push_str(&emit);
    } else {
        visible.push_body(&emit, on_event);
    }
}

/// When leak scrub / pipeline strips a trailing space the resume handoff still
/// needs, put that whitespace back so a word continuation stays a continuation.
fn restore_trailing_ws(raw: &str, scrubbed: &str) -> String {
    if raw.ends_with(|c: char| c.is_whitespace())
        && !scrubbed.ends_with(|c: char| c.is_whitespace())
    {
        format!("{scrubbed}{}", &raw[raw.trim_end().len()..])
    } else {
        scrubbed.to_string()
    }
}

fn flush_held_through_visible(
    held_text: &mut String,
    visible: &mut VisibleStep,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    let body = std::mem::take(held_text);
    if body.is_empty() {
        return;
    }
    visible.push_body(&body, on_event);
}

fn emit_piped_tail(
    tail: &str,
    shown: &mut String,
    held_text: &mut String,
    hold_stream: bool,
    suppressor: &mut Option<OverlapSuppressor>,
    visible: &mut VisibleStep,
    on_event: &mut dyn FnMut(LoopEvent),
) {
    if tail.is_empty() {
        return;
    }
    reconcile_visible(
        tail,
        shown,
        held_text,
        hold_stream,
        suppressor,
        visible,
        on_event,
    );
}

fn assistant_message(text: String) -> InputItem {
    InputItem::Message {
        role: "assistant".into(),
        content: vec![ContentPart::InputText(text)],
    }
}

fn item_text(item: &InputItem) -> String {
    crate::compact::message_text(item)
}

/// Last non-discarded assistant text of this user turn.
fn last_assistant_this_turn(history: &[InputItem], ask_at: usize) -> Option<(usize, String)> {
    for (i, item) in history.iter().enumerate().rev() {
        if i < ask_at {
            break;
        }
        match item {
            InputItem::Message { role, .. } if role == "assistant" => {
                let text = item_text(item);
                if nyx_core::is_discarded_attempt_text(&text) || text.trim().is_empty() {
                    continue;
                }
                return Some((i, text));
            }
            InputItem::Message { role, .. }
                if role == "user" && !crate::compact::is_app_note(item) =>
            {
                break;
            }
            _ => {}
        }
    }
    None
}

fn overlapping_resume(prev: &str, shown: &str) -> bool {
    let prev = prev.trim();
    let shown = shown.trim();
    !prev.is_empty()
        && !shown.is_empty()
        && (prev == shown || prev.starts_with(shown) || shown.starts_with(prev))
}

/// Keep one resume partial in history: replace a matching or discarded stub.
fn upsert_resume_partial(history: &mut Vec<InputItem>, shown: &str) {
    let text = nyx_core::strip_turn_labels(shown);
    if text.trim().is_empty() {
        return;
    }
    for item in history.iter_mut().rev() {
        match item {
            InputItem::Message { role, content } if role == "assistant" => {
                let prev = content
                    .iter()
                    .filter_map(|part| match part {
                        ContentPart::InputText(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                if nyx_core::is_discarded_attempt_text(&prev) || overlapping_resume(&prev, &text) {
                    *content = vec![ContentPart::InputText(text)];
                    return;
                }
                break;
            }
            InputItem::Message { role, content } if role == "user" => {
                let note = content
                    .iter()
                    .filter_map(|part| match part {
                        ContentPart::InputText(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                if crate::compact::cabin_note_body(&note).is_some()
                    || note.trim_start().starts_with("<background-notice>")
                {
                    continue;
                }
                break;
            }
            _ => {}
        }
    }
    history.push(assistant_message(text));
}

fn store_assistant_text(
    history: &mut Vec<InputItem>,
    ask_at: usize,
    text: &str,
    resume_prefix: Option<&str>,
) {
    if text.is_empty() {
        return;
    }
    if let Some((i, prev)) = last_assistant_this_turn(history, ask_at) {
        if prev.trim() == text.trim() {
            return;
        }
        let resume_overlap = resume_prefix.is_some_and(|prefix| {
            overlapping_resume(&prev, prefix) || overlapping_resume(&prev, text)
        });
        // A resumed attempt replaces the partial (overlap or genuine
        // continuation that absorbed the prefix into `text`).
        if resume_overlap || resume_prefix.is_some_and(|prefix| text.starts_with(prefix)) {
            history[i] = assistant_message(text.to_string());
            return;
        }
        if resume_prefix.is_some() {
            // True rewrite: mark the superseded partial discarded.
            history[i] = assistant_message(nyx_core::DISCARDED_ATTEMPT.into());
        }
    }
    history.push(assistant_message(text.to_string()));
}

fn make_suppressor(
    history: &[InputItem],
    ask_at: usize,
    resume_prefix: Option<&str>,
    overlap_prior: Option<&str>,
) -> Option<OverlapSuppressor> {
    if let Some(prefix) = resume_prefix.filter(|p| !p.is_empty()) {
        return Some(OverlapSuppressor::resume(prefix.to_string()));
    }
    if let Some((_, text)) = last_assistant_this_turn(history, ask_at) {
        return Some(OverlapSuppressor::repeat_prior(text));
    }
    // Pre-tool narration may have been scrubbed from history while still
    // visible in the chat — suppress a later identical final against it.
    overlap_prior
        .filter(|text| !text.trim().is_empty())
        .map(|text| OverlapSuppressor::repeat_prior(text.to_string()))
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

/// Written tags whose names this turn offered, in order, as real calls.
pub(super) fn promote_written_calls(text: &str, offered: &[String]) -> Vec<FunctionCall> {
    nyx_core::tool_tags::written_calls(text)
        .into_iter()
        .filter(|call| offered.iter().any(|name| name == &call.name))
        .map(|call| FunctionCall {
            call_id: crate::client::fresh_call_id("written-"),
            name: call.name,
            arguments: if call.body.trim().is_empty() {
                "{}".to_string()
            } else {
                call.body
            },
        })
        .collect()
}

/// The model that answered this step routes with `tool_adapter = "text"`, so
/// an edit block in its reply is an edit. A native-tool model edits through
/// calls, and the same block in its reply is only shown, never written.
fn takes_text_edits(input: &LoopIn<'_>) -> bool {
    let model = crate::route::handoff::last_served(input.conversation_id)
        .unwrap_or_else(|| input.model.to_string());
    let (reg, profiles) = crate::route::live::snapshot(&crate::perm::app_config_dir());
    crate::route::policy::effective_tool_adapter(&model, reg.get(&model), profiles.get(&model))
        == "text"
}

pub(super) enum StepOutcome {
    Ready {
        turn: Box<TurnOutput>,
        last_assistant: String,
        turn_request: String,
    },
    RetryStep,
    Stop(StopReason),
}

/// Streams one model step, applies tag/stream filtering, handles recoverable
/// errors (context overflow, bare MCP schema, busy failover), and normalizes
/// truncation, bad JSON args, written calls, and text-edit blocks.
#[allow(clippy::too_many_arguments)]
pub(super) fn stream_and_decode_step(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    user_text: &str,
    ask_at: usize,
    modified_paths: &[String],
    mut prepared: PreparedRequest,
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> StepOutcome {
    // What the chat showed of this reply, kept if the reply fails partway.
    let wd_key = watchdog_retry_key(input, state);
    if let Some(saved) = watchdog_retries().get(&wd_key).cloned()
        && saved.count > 0
        && !crate::route::local::is_local(&prepared.req.model)
        && crate::route::local::available()
    {
        prepared.req.model = saved
            .local_model
            .unwrap_or_else(|| crate::route::local::live_tier().to_string());
    }
    let mut shown = String::new();
    let mut held_text = String::new();
    let requested_writing = nyx_core::user_requested_writing(user_text);
    let mut visible = VisibleStep::new(
        input.conversation_id,
        state.turns,
        &prepared.req.tools,
        requested_writing,
    );
    let resume_prefix = state.resume_prefix.clone();
    let mut suppressor = make_suppressor(
        history,
        ask_at,
        resume_prefix.as_deref(),
        state.overlap_prior.as_deref(),
    );
    if let Some(prefix) = resume_prefix.as_ref().filter(|p| !p.is_empty()) {
        shown = prefix.clone();
    }
    let mut tool_tags = nyx_core::tool_tags::ToolTagFilter::new();
    // Local and compatible models put their thinking in content; fold it into the
    // Thought panel even when the tags split across chunks or never close.
    let mut think_tags = nyx_core::ThinkTagFold::new();
    // The stream sink cannot borrow `state`: the call also reads
    // `state.router_turn_id`. Retry counts move back onto `state` after.
    let mut retry_attempt = state.retry_attempt;
    let mut retry_open = state.retry_open;
    let _ = crate::route::free_gate::take_cut();
    let streamed = crate::route::live::stream_routed_for_turn(
        input.client,
        &prepared.req,
        input.cancel,
        &mut |ev| match ev {
            StreamEvent::TextDelta(text) => {
                emit_content_delta(
                    &text,
                    &mut think_tags,
                    &mut tool_tags,
                    &mut shown,
                    &mut held_text,
                    prepared.hold_stream,
                    &mut suppressor,
                    &mut visible,
                    &mut *on_event,
                );
            }
            StreamEvent::ReasoningDelta(text) => on_event(LoopEvent::Thought(text)),
            StreamEvent::RateWait(wait) => {
                retry_attempt = retry_attempt.saturating_add(1);
                retry_open = true;
                on_event(LoopEvent::Retry {
                    helper: input.agent_id.map(str::to_string),
                    attempt: retry_attempt,
                    state: RetryPhase::Retrying,
                    wait_ms: Some(wait.as_millis() as u64),
                });
                on_event(LoopEvent::Thought(rate_wait_note(wait).into()));
            }
            // An online refusal is answered again on this computer's model:
            // what it streamed leaves the chat, and the step keeps only the
            // new answer.
            StreamEvent::DraftDropped => {
                let showed = !prepared.hold_stream && !shown.is_empty();
                shown.clear();
                held_text.clear();
                suppressor = None;
                // Free-lane rewrite: prior on-screen text is gone.
                state.overlap_prior = None;
                tool_tags = nyx_core::tool_tags::ToolTagFilter::new();
                think_tags = nyx_core::ThinkTagFold::new();
                visible.reset(
                    input.conversation_id,
                    state.turns,
                    &prepared.req.tools,
                    requested_writing,
                );
                if showed {
                    on_event(LoopEvent::DraftDropped);
                }
            }
        },
        prepared.class,
        state.router_turn_id,
        prepared.hybrid_text.then_some(user_text),
    );
    state.retry_attempt = retry_attempt;
    state.retry_open = retry_open;
    emit_think_tag_out(
        think_tags.finish(),
        &mut tool_tags,
        &mut shown,
        &mut held_text,
        prepared.hold_stream,
        &mut suppressor,
        &mut visible,
        &mut *on_event,
    );
    let tag_tail = tool_tags.finish();
    emit_piped_tail(
        &tag_tail,
        &mut shown,
        &mut held_text,
        prepared.hold_stream,
        &mut suppressor,
        &mut visible,
        &mut *on_event,
    );
    if prepared.hold_stream {
        flush_held_through_visible(&mut held_text, &mut visible, &mut *on_event);
    }
    // The stored request this reply came from, for its calls' safety events.
    let turn_request = crate::harness::replay::last_request();
    // A fork of this chat starts from exactly what went out. The request
    // is done with, so its input and tools move there instead of a copy.
    if prepared.remember {
        crate::subagent::remember_request(
            input.conversation_id,
            input.model,
            std::mem::take(&mut prepared.req.input),
            std::mem::take(&mut prepared.req.tools),
        );
    }
    let mut turn = match streamed {
        Ok(turn) => {
            watchdog_retries().remove(&wd_key);
            note_rate_recovered(input, state, &mut *on_event);
            if prepared.req.hosted_search
                && !state.native_search_failed
                && shown.trim().is_empty()
                && turn.native_search_error().is_some()
                && turn.text.trim().is_empty()
                && turn.calls.is_empty()
            {
                state.native_search_failed = true;
                state.turns = state.turns.saturating_sub(1);
                return StepOutcome::RetryStep;
            }
            // Failover PR 7: the step landed; its failures stop
            // shadowing the next step's hand-off packet.
            crate::route::handoff::clear_chain(input.conversation_id);
            state.overflow_compacted = false;
            if turn.usage.input_tokens > 0 {
                // A request that still went over (one huge message, a failed
                // compact) is logged so the cost isn't a surprise.
                if crate::compact::price_step_model(input.model)
                    && turn.usage.input_tokens >= crate::compact::XAI_PRICE_STEP_TOKENS
                {
                    record_price_step(input.conversation_id, input.model, turn.usage.input_tokens);
                }
                if let Some(sent) = history.get(..prepared.sent_len) {
                    crate::compact::log_blob_sizes_once(sent, turn.usage.input_tokens);
                }
                state.prompt_mark = Some((turn.usage.input_tokens, prepared.sent_len));
            }
            turn
        }
        Err(ClientError::Cancelled) => {
            watchdog_retries().remove(&wd_key);
            clear_rate_retry(input, state, &mut *on_event);
            return StepOutcome::Stop(StopReason::Cancelled);
        }
        Err(err) if err.is_context_length() => {
            if state.overflow_compacted {
                watchdog_retries().remove(&wd_key);
                return StepOutcome::Stop(StopReason::Error(
                    crate::compact::CONTEXT_STILL_TOO_LARGE.into(),
                ));
            }
            match run_compact_pass(
                input,
                history,
                state.compacted_once.map_or(ask_at, |kept| kept.from),
                modified_paths,
                &state.last_tools,
                &mut state.usage,
                on_event,
            ) {
                CompactPass::Ok {
                    turn_from, folded, ..
                } => {
                    state.compacted_once = Some(TurnKept {
                        from: turn_from,
                        folded: state.compacted_once.map_or(0, |kept| kept.folded) + folded,
                    });
                    state.stall.forget_seen();
                    state.turns_since_compact = 0;
                    state.prompt_mark = None;
                    state.overflow_compacted = true;
                    // Same scrub as CutOff (#3621): never persist raw thought
                    // monologue into history / resume_prefix on overflow retry.
                    if !shown.trim().is_empty() {
                        let kept = nyx_core::collapse_exact_repeat_with(&shown, state.keep_repeat);
                        let meta = StepMeta {
                            turn_id: input.conversation_id.to_string(),
                            step_id: visible_stream::step_id(input.conversation_id, state.turns),
                            role: nyx_core::StepRole::Interrupted,
                            offered_tools: visible_stream::offered_tool_names(&state.last_tools),
                            requested_writing,
                            ..StepMeta::default()
                        };
                        if let Some(text) = visible_stream::assistant_history_text(&kept, &meta) {
                            let text = restore_trailing_ws(&kept, &text);
                            upsert_resume_partial(history, &text);
                            state.resume_prefix = Some(text);
                        }
                    }
                    return StepOutcome::RetryStep;
                }
                CompactPass::Cancelled => {
                    watchdog_retries().remove(&wd_key);
                    return StepOutcome::Stop(StopReason::Cancelled);
                }
                CompactPass::Failed => {
                    watchdog_retries().remove(&wd_key);
                    return StepOutcome::Stop(StopReason::Error(err.to_string()));
                }
            }
        }
        Err(err) => {
            if prepared.req.hosted_search
                && !state.native_search_failed
                && shown.trim().is_empty()
                && crate::tools::search_route::is_native_search_error(&err)
            {
                state.native_search_failed = true;
                state.turns = state.turns.saturating_sub(1);
                return StepOutcome::RetryStep;
            }
            // A provider that refuses one MCP tool's schema would fail
            // every turn: offer that tool bare and send the step again.
            if shown.is_empty()
                && refused_over_a_schema(&err)
                && crate::mcp::bare_schema_named_in(input.conversation_id, &err.to_string())
            {
                state.turns = state.turns.saturating_sub(1);
                return StepOutcome::RetryStep;
            }
            // A reply cut off partway stays as the chat showed it, so the
            // next turn knows what was already said. Keep trailing whitespace
            // on the resume prefix: a handoff that continues with the next
            // word (no leading space) depends on that word-break.
            let _ = visible.finish(false, true, &mut *on_event);
            let kept = if shown.trim().is_empty() {
                String::new()
            } else {
                nyx_core::collapse_exact_repeat_with(&shown, state.keep_repeat)
            };
            // History and resume only keep a clean interrupted answer — never
            // the raw thought monologue (#3621). Trailing whitespace from
            // `kept` is restored so a word continuation still matches (#3611).
            let for_resume = if !kept.trim().is_empty() {
                let meta = StepMeta {
                    turn_id: input.conversation_id.to_string(),
                    step_id: visible_stream::step_id(input.conversation_id, state.turns),
                    role: nyx_core::StepRole::Interrupted,
                    offered_tools: visible_stream::offered_tool_names(&state.last_tools),
                    requested_writing,
                    ..StepMeta::default()
                };
                visible_stream::assistant_history_text(&kept, &meta).map(|text| {
                    let text = restore_trailing_ws(&kept, &text);
                    upsert_resume_partial(history, &text);
                    text
                })
            } else {
                None
            };
            // A free model that stopped partway: the next free one goes on
            // from the words already shown, once a turn.
            let cut = crate::route::free_gate::take_cut();
            let partial = for_resume
                .as_ref()
                .is_some_and(|text| !text.trim().is_empty());
            let local_watchdog = crate::route::local_http::is_local_no_progress(&err);
            let prior_wd = if local_watchdog {
                watchdog_retries().get(&wd_key).map_or(0, |s| s.count)
            } else {
                0
            };
            let resume = if local_watchdog {
                prior_wd < MAX_LOCAL_WATCHDOG_RETRIES
            } else {
                state.resumes < MAX_RESUMES
                    && resumable(&err)
                    && !(cut && std::mem::replace(&mut state.free_cut, true))
            };
            if partial && (cut || matches!(err, ClientError::FreePool(_))) {
                on_event(LoopEvent::Interrupted { resuming: resume });
            }
            // A busy, stalled or dropped model doesn't end the turn: the
            // same step goes again on the next route (the failed model
            // cools down), with every tool result so far, and no "continue"
            // from them.
            if resume && local_watchdog {
                let local_model = if crate::route::local::is_local(&prepared.req.model) {
                    Some(prepared.req.model.clone())
                } else {
                    crate::route::handoff::last_served(input.conversation_id)
                        .filter(|m| crate::route::local::is_local(m))
                        .or_else(|| {
                            crate::route::local::available()
                                .then(|| crate::route::local::live_tier().to_string())
                        })
                };
                watchdog_retries().insert(
                    &wd_key,
                    WatchdogRetryState {
                        count: prior_wd + 1,
                        local_model,
                    },
                );
                state.resume_prefix = for_resume.filter(|t| !t.trim().is_empty());
                on_event(LoopEvent::Thought(
                    "The local model stopped making progress, so I'm retrying once locally.".into(),
                ));
                if !resume_wait(1, &err, input.cancel) {
                    watchdog_retries().remove(&wd_key);
                    clear_rate_retry(input, state, &mut *on_event);
                    return StepOutcome::Stop(StopReason::Cancelled);
                }
                state.turns = state.turns.saturating_sub(1);
                return StepOutcome::RetryStep;
            }
            if resume {
                state.resume_prefix = for_resume.filter(|t| !t.trim().is_empty());
                state.resumes += 1;
                // Failover PR 7: the hand-off packet goes in as one
                // cabin note — who stopped and why, who already failed
                // this step, who wrote what is above. Only when the
                // step did some work: a step that produced nothing is
                // resent exactly as it was, no note added.
                let tool_results = history
                    .iter()
                    .filter(|i| matches!(i, InputItem::FunctionCallOutput { .. }))
                    .count();
                let open_items = crate::session_tools::todos_for(input.conversation_id)
                    .iter()
                    .filter(|t| matches!(t.status.as_str(), "pending" | "in_progress"))
                    .count();
                // The goal rides along, so the next model never asks
                // what it was doing.
                let (last_ask, attempts) = crate::route::handoff::goal_facts(history);
                if let Some(packet) = crate::route::handoff::packet(
                    input.conversation_id,
                    &err,
                    crate::route::handoff::PacketFacts {
                        partial_kept: state.resume_prefix.is_some(),
                        tool_results,
                        compacted: state.compacted_once.is_some(),
                        open_items,
                        last_ask,
                        attempts,
                    },
                ) {
                    history.push(cabin_note(&packet));
                }
                if matches!(err, ClientError::RateLimited { .. }) {
                    note_rate_retry(input, state, &mut *on_event);
                }
                on_event(LoopEvent::Thought(resume_thought(state.resumes).into()));
                if !resume_wait(state.resumes, &err, input.cancel) {
                    watchdog_retries().remove(&wd_key);
                    clear_rate_retry(input, state, &mut *on_event);
                    return StepOutcome::Stop(StopReason::Cancelled);
                }
                state.turns = state.turns.saturating_sub(1);
                return StepOutcome::RetryStep;
            }
            watchdog_retries().remove(&wd_key);
            clear_rate_retry(input, state, &mut *on_event);
            let why = if cut && partial {
                INTERRUPTED.into()
            } else {
                final_error(&err)
            };
            return StepOutcome::Stop(StopReason::Error(why));
        }
    };

    state.step_ended = Some(std::time::Instant::now());
    state.turns_since_compact = state.turns_since_compact.saturating_add(1);
    state.usage.add(&turn.usage);
    {
        let ask_kind =
            crate::route::ask::read(user_text, &crate::route::ask::AskContext::default()).kind;
        let is_coding_step = crate::route::hybrid::active_step_for_session(input.conversation_id)
            .is_some()
            || matches!(
                ask_kind,
                crate::route::ask::AskKind::CodeSmall
                    | crate::route::ask::AskKind::CodeMulti
                    | crate::route::ask::AskKind::Debug
                    | crate::route::ask::AskKind::Plan
                    | crate::route::ask::AskKind::Design
            );
        if is_coding_step {
            let role = if input.gate.readonly_session
                || matches!(
                    ask_kind,
                    crate::route::ask::AskKind::Plan | crate::route::ask::AskKind::Design
                ) {
                crate::route::coding_tokens::CodingRole::Planner
            } else {
                crate::route::coding_tokens::CodingRole::Executor
            };
            let active_model = state.step_model.as_deref().unwrap_or(input.model);
            let lane = crate::route::coding_tokens::lane_of(
                active_model,
                state.step_on_device,
                state.step_on_free,
            );
            state
                .coding_tokens
                .tracker
                .record_call(role, active_model, lane, &turn.usage);
        }
    }
    emit_usage(on_event, &state.usage, history, input.context_length);
    // Close-check reads this after the reply is stored on the history.
    let mut last_assistant = turn.text.clone();
    for url in &turn.sources {
        if !state.cited.contains(url) {
            state.cited.push(url.clone());
        }
    }
    let search_sources = turn.search_sources();
    if !search_sources.is_empty() {
        let tool_name = if search_sources
            .iter()
            .any(|s| s == crate::tools::search_route::xai_source_label(true))
        {
            "x_search"
        } else {
            "web_search"
        };
        let detail = if turn.sources.is_empty() {
            format!("Results from {}.", search_sources.join(", "))
        } else {
            let preview: Vec<&str> = turn.sources.iter().take(5).map(String::as_str).collect();
            format!(
                "Results from {} ({} sources): {}",
                search_sources.join(", "),
                turn.sources.len(),
                preview.join(", ")
            )
        };
        on_event(LoopEvent::Tool {
            id: format!("native-search-{}", state.turns),
            name: tool_name.to_string(),
            status: "completed".to_string(),
            detail,
            image: None,
        });
    }
    // xAI's sealed reasoning goes first, as it came: the next request sends it
    // back so the model keeps its working and the prompt cache keeps matching.
    state.step_start = history.len();
    state.step_on_device =
        crate::route::live::step_on_device() && !crate::route::local_worker::on_worker();
    state.step_on_free = !state.step_on_device
        && input.depth == 0
        && crate::route::cost_aware::on_free_lane(input.conversation_id);
    history.extend(turn.reasoning_items.iter().cloned());
    // Reconciled + scrubbed text for history and truncated resume_prefix.
    // Truncated retries must keep the full overlap-reconciled reply — not
    // only this attempt's turn.text — or a later continuation drops earlier
    // legitimate text from history.
    let mut resume_from_step: Option<String> = None;
    if !turn.text.is_empty() || !shown.trim().is_empty() {
        // Prefer what the chat actually showed after overlap reconciliation
        // (covers genuine continuations that omit the earlier prefix).
        let raw = if suppressor
            .as_ref()
            .is_some_and(|guard| !guard.shown().trim().is_empty())
        {
            suppressor
                .as_ref()
                .map(|guard| guard.shown())
                .unwrap_or_default()
        } else if !shown.trim().is_empty() {
            shown.clone()
        } else {
            turn.text.clone()
        };
        let collapsed = nyx_core::collapse_exact_repeat_with(
            &visible_stream::pipeline_assistant(&raw),
            state.keep_repeat,
        );
        // PreTool only when this step actually emitted tool calls — tools
        // merely offered must not empty a normal final reply from history.
        let save_meta = StepMeta {
            turn_id: input.conversation_id.to_string(),
            step_id: visible_stream::step_id(input.conversation_id, state.turns),
            role: if turn.calls.is_empty() {
                nyx_core::StepRole::Final
            } else {
                nyx_core::StepRole::PreTool
            },
            offered_tools: visible_stream::offered_tool_names(&prepared.req.tools),
            requested_writing,
            ..StepMeta::default()
        };
        if let Some(text) = visible_stream::assistant_history_text(&collapsed, &save_meta) {
            store_assistant_text(history, ask_at, &text, resume_prefix.as_deref());
            resume_from_step = Some(restore_trailing_ws(&collapsed, &text));
        } else if !collapsed.trim().is_empty() && turn.calls.is_empty() {
            // No visible answer after leak scrub — still record for resume
            // bookkeeping only when classification left nothing.
        }
    }
    if !turn.truncated {
        state.resume_prefix = None;
    }
    if let Some(reason) = state.nonstop_guard.as_ref().and_then(|g| {
        g.check_repetition_cut(&turn.text, &current_nonstop_where(input.conversation_id))
    }) {
        on_event(LoopEvent::Findings(reason.status_card_body()));
        stop_with_note(history, on_event, reason.summary_line());
        return StepOutcome::Stop(state.end(super::EndCause::RepeatCut, StopReason::MaxTurns));
    }
    if turn.truncated {
        if turn.out_of_budget() {
            // E14: the reasoning spent the budget and left no answer.
            crate::route::ladder::note_out_of_budget();
        }
        state.truncated_streak = state.truncated_streak.saturating_add(1);
        record_turn_truncated(
            input.conversation_id,
            turn.truncate_reason.as_deref(),
            state.truncated_streak,
        );
        for call in &turn.calls {
            history.push(InputItem::FunctionCall {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            });
            emit_tool(
                on_event,
                &tool_id(call),
                call,
                "failed",
                TRUNCATED_TOOL,
                None,
            );
            // Do not note a tool error: truncation is not a failed tool run.
            history.push(InputItem::FunctionCallOutput {
                call_id: call.call_id.clone(),
                output: TRUNCATED_TOOL.into(),
            });
        }
        if state.truncated_streak >= TRUNCATED_STREAK_LIMIT {
            stop_with_note(history, on_event, TRUNCATED_STOP.to_string());
            return StepOutcome::Stop(
                state.end(super::EndCause::CutOffStreak, StopReason::MaxTurns),
            );
        }
        if let Some(text) = resume_from_step.filter(|t| !t.trim().is_empty()) {
            state.resume_prefix = Some(text);
        }
        return StepOutcome::RetryStep;
    }
    state.truncated_streak = 0;
    if turn
        .calls
        .iter()
        .any(|call| !tools::args_parse(&call.arguments))
    {
        state.bad_args_streak = state.bad_args_streak.saturating_add(1);
    } else {
        state.bad_args_streak = 0;
    }
    if state.bad_args_streak > BAD_ARGS_RETRIES {
        for call in &turn.calls {
            history.push(InputItem::FunctionCall {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            });
            emit_tool(
                on_event,
                &tool_id(call),
                call,
                "failed",
                BAD_ARGS_TOOL,
                None,
            );
            history.push(InputItem::FunctionCallOutput {
                call_id: call.call_id.clone(),
                output: BAD_ARGS_TOOL.into(),
            });
        }
        stop_with_note(history, on_event, BAD_ARGS_STOP.to_string());
        return StepOutcome::Stop(state.end(super::EndCause::BadArguments, StopReason::MaxTurns));
    }
    if turn.calls.is_empty() && !turn.text.is_empty() {
        let offered = offered_tool_names(&state.last_tools);
        let promoted = promote_written_calls(&turn.text, &offered);
        if !promoted.is_empty() {
            turn.calls = promoted;
        }
    }
    if turn.calls.is_empty() && !turn.text.is_empty() && takes_text_edits(input) {
        let parsed_edits = crate::text_edit::parse_text_edits(&turn.text);
        if !parsed_edits.is_empty() {
            match crate::text_edit::validate_exact_searches(input.workspace, &parsed_edits) {
                Ok(()) => {
                    turn.calls = crate::text_edit::to_function_calls_in(
                        Some(input.workspace),
                        &parsed_edits,
                    );
                    state.text_edit_retries = 0;
                }
                Err(why) => {
                    state.text_edit_retries = state.text_edit_retries.saturating_add(1);
                    if state.text_edit_retries <= BAD_ARGS_RETRIES {
                        state.coding_tokens.tracker.note_retry();
                        drop_failed_draft(
                            history,
                            on_event,
                            &last_assistant,
                            &mut state.overlap_prior,
                        );
                        if strikes::counts(state) && state.strikes.note_edit_miss(&why) {
                            let stuck = strikes::EDITS;
                            strikes::hand_off(input, history, modified_paths, stuck, state);
                        }
                        history.push(cabin_note(&why));
                        return StepOutcome::RetryStep;
                    }
                    stop_with_note(history, on_event, why);
                    return StepOutcome::Stop(
                        state.end(super::EndCause::EditMissed, StopReason::MaxTurns),
                    );
                }
            }
        }
    }

    let mut visible_parts = visible.finish(!turn.calls.is_empty(), false, &mut *on_event);
    // Prefer overlap-reconciled text (prefix + continuation) over only what
    // streamed after the suppressor, so last_assistant matches history.
    let reconciled = suppressor
        .as_ref()
        .map(|guard| guard.shown())
        .filter(|text| !text.trim().is_empty())
        .or_else(|| (!shown.trim().is_empty()).then(|| shown.clone()));
    // Terminal leak with no clean answer: one quiet recovery now, before
    // finalize gates can drop or retry the raw monologue.
    if visible_parts.leaked && visible_parts.answer.trim().is_empty() && turn.calls.is_empty() {
        let status = nyx_core::REPLY_RECOVERY_STATUS;
        on_event(LoopEvent::Text(status.to_string()));
        visible_parts.answer = status.to_string();
        // Only replace an assistant row this step actually created. A fully
        // leaked reply is often never saved, so a blind rposition would
        // overwrite the previous turn.
        let raw = last_assistant.clone();
        last_assistant = status.to_string();
        visible_stream::replace_or_push_this_step_assistant(history, &raw, &last_assistant);
    } else if let Some(raw) = reconciled {
        let save_meta = StepMeta {
            turn_id: input.conversation_id.to_string(),
            step_id: visible_stream::step_id(input.conversation_id, state.turns),
            role: if turn.calls.is_empty() {
                nyx_core::StepRole::Final
            } else {
                nyx_core::StepRole::PreTool
            },
            offered_tools: visible_stream::offered_tool_names(&prepared.req.tools),
            requested_writing,
            ..StepMeta::default()
        };
        if let Some(text) = visible_stream::assistant_history_text(&raw, &save_meta) {
            last_assistant = restore_trailing_ws(&raw, &text);
        } else if visible_parts.leaked || !visible_parts.answer.is_empty() {
            last_assistant = visible_parts.answer;
        } else {
            last_assistant = nyx_core::collapse_exact_repeat_with(&raw, state.keep_repeat);
        }
    } else if visible_parts.leaked || !visible_parts.answer.is_empty() {
        last_assistant = visible_parts.answer;
    }

    // Remember clean on-screen text for the next step's RepeatPrior even when
    // PreTool scrub later omits it from history.
    if !last_assistant.trim().is_empty() {
        state.overlap_prior = Some(last_assistant.clone());
    }

    StepOutcome::Ready {
        turn: Box::new(turn),
        last_assistant,
        turn_request,
    }
}

/// Human-readable location for nonstop stop status cards (AC-4).
fn current_nonstop_where(conversation_id: &str) -> String {
    let todos = crate::session_tools::todos_for(conversation_id);
    if let Some(active) = todos
        .iter()
        .find(|t| t.status == "in_progress")
        .or_else(|| todos.iter().find(|t| t.status == "pending"))
    {
        return format!("task `{}` ({})", active.id, active.content);
    }
    "active coding step".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rate_limited_resume_wait_honors_retry_after_secs_capped() {
        let short = ClientError::RateLimited {
            retry_after_secs: Some(9),
            message: "slow down".into(),
        };
        assert_eq!(resume_wait_duration(1, &short), Duration::from_secs(9));
        assert_eq!(resume_wait_duration(2, &short), Duration::from_secs(9));

        let huge = ClientError::RateLimited {
            retry_after_secs: Some(600),
            message: "slow down".into(),
        };
        assert_eq!(resume_wait_duration(1, &huge), MAX_RESUME_WAIT);

        let zero = ClientError::RateLimited {
            retry_after_secs: Some(0),
            message: "slow down".into(),
        };
        assert_eq!(resume_wait_duration(1, &zero), Duration::from_secs(2));
        assert_eq!(resume_wait_duration(2, &zero), Duration::from_secs(5));

        let none = ClientError::RateLimited {
            retry_after_secs: None,
            message: "slow down".into(),
        };
        assert_eq!(resume_wait_duration(1, &none), Duration::from_secs(2));
        assert_eq!(resume_wait_duration(2, &none), Duration::from_secs(5));

        let server = ClientError::Server {
            status: 503,
            message: "busy".into(),
            retry_after_secs: Some(12),
        };
        assert_eq!(resume_wait_duration(1, &server), Duration::from_secs(2));
        assert_eq!(resume_wait_duration(2, &server), Duration::from_secs(5));

        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(!resume_wait(1, &short, &cancel));
    }

    struct CountingCloudClient(std::sync::atomic::AtomicUsize);

    impl crate::ModelClient for CountingCloudClient {
        fn stream(
            &self,
            _req: &crate::ResponsesRequest,
            _cancel: &CancelToken,
            _sink: &mut dyn FnMut(StreamEvent),
        ) -> Result<TurnOutput, ClientError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(ClientError::Protocol("cloud must not be called".into()))
        }
    }

    fn spawn_watchdog_sse_server(
        hang_count: usize,
    ) -> (
        String,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        use std::time::Instant;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let first_disconnected = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let reqs_c = Arc::clone(&requests);
        let disc_c = Arc::clone(&first_disconnected);
        let stop_c = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(_) => break,
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let req = crate::route::local_sidecar::fake_server::read_http_request(&mut stream)
                    .unwrap_or_default();
                if !req.contains("chat/completions") {
                    let body = r#"{"default_generation_settings":{"n_ctx":8192}}"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.flush();
                    continue;
                }
                let n = reqs_c.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                );
                if n < hang_count {
                    let _ = stream.write_all(
                        b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\n",
                    );
                    let _ = stream.flush();
                    let start = Instant::now();
                    let mut i = 0usize;
                    while start.elapsed() < Duration::from_secs(3) && !stop_c.load(Ordering::SeqCst)
                    {
                        std::thread::sleep(Duration::from_millis(40));
                        let frame = if i.is_multiple_of(2) {
                            ": keep-alive\n\n"
                        } else {
                            "data: {\"choices\":[{\"delta\":{}}]}\n\n"
                        };
                        i += 1;
                        if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                            if n == 0 {
                                disc_c.store(true, Ordering::SeqCst);
                            }
                            break;
                        }
                    }
                } else {
                    let _ = stream.write_all(
                        b"data: {\"choices\":[{\"delta\":{\"content\":\"Fixed after retry.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    );
                    let _ = stream.flush();
                }
            }
        });
        (base, requests, first_disconnected, stop, handle)
    }

    struct NeverHalt;
    impl crate::HaltCheck for NeverHalt {
        fn halted(&self) -> bool {
            false
        }
    }

    fn run_local_turn_with_server(
        name: &str,
        base: &str,
    ) -> (super::super::LoopOut, Vec<LoopEvent>, usize) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let dir =
            std::env::temp_dir().join(format!("nyx-wd-stream-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _config = crate::perm::ConfigGuard::set(&dir);
        let rt = crate::route::local_http::HttpLocalRuntime::new(base, "t");
        let _on = crate::route::local::ForceOn::with(Some(Arc::new(rt)));
        let cloud = CountingCloudClient(AtomicUsize::new(0));
        let (cancel, steer) = (CancelToken::new(), crate::SteerQueue::new());
        let input = LoopIn {
            client: &cloud,
            workspace: &dir,
            model: "local:qwen3-coder-30b-a3b",
            effort: Some("low"),
            system: "sys",
            conversation_id: name,
            max_turns: 4,
            usage_base: crate::Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &NeverHalt,
            gate: crate::gate::Gate::phase_readonly(),
            desktop: None,
            permits: &crate::gate::ClosedPermits,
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
        let mut events = Vec::new();
        let out = super::super::run_loop(&input, &mut history, "say hi", None, &mut |ev| {
            events.push(ev);
        });
        let cloud_calls = cloud.0.load(Ordering::SeqCst);
        let _ = std::fs::remove_dir_all(&dir);
        (out, events, cloud_calls)
    }

    #[test]
    fn watchdog_resumable_and_plain_error_leave_other_errors_unchanged() {
        let wd_err = ClientError::Protocol(crate::route::local_http::LOCAL_NO_PROGRESS_ERR.into());
        assert!(resumable(&wd_err));
        assert_eq!(final_error(&wd_err), LOCAL_NO_PROGRESS_STOP);

        let idle = ClientError::IdleTimeout;
        assert!(resumable(&idle));
        assert_eq!(final_error(&idle), idle.to_string());
        assert_eq!(MAX_RESUMES, 2);
    }

    /// AC-1 + AC-6: after one hung local call trips the watchdog, the loop
    /// retries once locally on the same model and finishes normally with zero
    /// cloud calls.
    #[test]
    fn local_watchdog_retries_once_locally_and_succeeds_without_cloud() {
        use std::sync::atomic::Ordering;

        let _wd = crate::route::local_http::WatchdogTestGuard::fixed(
            Duration::from_millis(200),
            Duration::from_millis(220),
        );
        let (base, requests, first_disconnected, stop, server) = spawn_watchdog_sse_server(1);
        let (out, events, cloud_calls) = run_local_turn_with_server("wd-retry-ok", &base);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();

        assert_eq!(out.stop, StopReason::EndTurn);
        assert_eq!(cloud_calls, 0);
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert!(
            first_disconnected.load(Ordering::SeqCst),
            "first hung request should be cancelled/disconnected"
        );
        let shown: String = events
            .iter()
            .filter_map(|e| match e {
                LoopEvent::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            shown.contains("Fixed after retry."),
            "unexpected reply: {shown:?}"
        );
    }

    /// AC-7: when the local retry also trips the watchdog, stop immediately
    /// with the plain report and make no third request and no cloud call.
    #[test]
    fn local_watchdog_stops_with_plain_report_after_second_trip() {
        use std::sync::atomic::Ordering;

        let _wd = crate::route::local_http::WatchdogTestGuard::fixed(
            Duration::from_millis(200),
            Duration::from_millis(220),
        );
        let (base, requests, first_disconnected, stop, server) = spawn_watchdog_sse_server(5);
        let (out, _events, cloud_calls) = run_local_turn_with_server("wd-retry-fail", &base);
        stop.store(true, Ordering::SeqCst);
        server.join().unwrap();

        assert_eq!(out.stop, StopReason::Error(LOCAL_NO_PROGRESS_STOP.into()));
        assert_eq!(cloud_calls, 0);
        assert_eq!(
            requests.load(Ordering::SeqCst),
            2,
            "must make exactly 1 initial call + 1 local retry"
        );
        assert!(first_disconnected.load(Ordering::SeqCst));
    }
}
