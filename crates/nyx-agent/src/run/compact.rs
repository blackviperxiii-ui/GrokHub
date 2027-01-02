//! Context trimming, image masking, and automatic/background compaction passes.

use std::path::Path;
use std::sync::Arc;

use crate::local_harness::window;
use crate::{InputItem, Usage};

use super::events::emit_usage;
use super::{LoopEvent, LoopIn, StopReason, TurnKept};

pub(super) enum CompactPass {
    /// `background`: the result came from a background compaction.
    /// `turn_from`: where the turn's own items start in the new history;
    /// `folded`: how many of its asks and replies the compaction folded.
    Ok {
        background: bool,
        turn_from: usize,
        folded: usize,
    },
    Cancelled,
    Failed,
}

/// Runs pre-step trimming, image masking, and either synchronous or background
/// compaction when context limits or price steps require it. In a coding
/// session, reads whose output left the history (here or in an overflow
/// compaction, whose retry comes back through here) may run again.
#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_compact_before_step(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    config_dir: &Path,
    ask_at: usize,
    modified_paths: &[String],
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<StopReason> {
    let stop = compact_before_step(
        input,
        history,
        config_dir,
        ask_at,
        modified_paths,
        state,
        on_event,
    );
    if crate::compact::is_coding_session(input.conversation_id) {
        state.repeats.drop_lost_reads(history);
    }
    stop
}

#[allow(clippy::too_many_arguments)]
fn compact_before_step(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    config_dir: &Path,
    ask_at: usize,
    modified_paths: &[String],
    state: &mut super::TurnState,
    on_event: &mut dyn FnMut(LoopEvent),
) -> Option<StopReason> {
    let sent_before = crate::compact::sent_estimate(history, state.prompt_mark);
    let mut changed = 0;
    // A chat that runs on this computer trims for the device's window, which
    // is the one that fills.
    let device = (input.depth == 0)
        .then(|| window::current(input.conversation_id, input.context_length))
        .flatten();
    let trim_window = crate::compact::trim_window(input.model, input.context_length);
    let trim_window = device.map_or(trim_window, |w| w.tokens.min(trim_window));
    // Each trim rewrites what was already sent, so the prompt cache misses
    // once. After one, the next waits until tool outputs have added a quarter
    // of the window: one long turn is trimmed again, but not on every step.
    let now = crate::compact::trigger_tokens(history, state.prompt_mark);
    let trim_armed = state
        .last_trim_tokens
        .is_none_or(|last| now >= last.saturating_add(trim_window / 4));
    let mut trimmed = false;
    if trim_armed {
        changed = crate::compact::trim_pass(
            history,
            trim_window,
            state.prompt_mark,
            config_dir,
            state.workspace(input.workspace),
            input.conversation_id,
        );
        trimmed = changed > 0;
    }
    // Old images go in the same cache break as a trim, else once per batch.
    changed += crate::compact::mask_images_pass(history, config_dir, changed > 0);
    // One long on-device turn has no older turn to compact: at the window's
    // compaction line its older tool outputs fold in place. No model call
    // and no item moves, so it is a trim, not a compaction.
    let folded = device
        .filter(|w| w.fold_due(history) && w.due(history))
        .map_or(0, |_| crate::compact::fold_turn(history, modified_paths));
    changed += folded;
    if changed > 0 {
        state.prompt_mark = crate::compact::rebase_mark(state.prompt_mark, sent_before, history);
        crate::prefix_guard::note_trim(&state.guard_key);
    }
    if trimmed {
        state.last_trim_tokens = Some(crate::compact::trigger_tokens(history, state.prompt_mark));
    }
    if folded > 0 {
        window::settled(input.conversation_id, history);
    }
    // Compact when the context fills (or before a long-context price step).
    // Re-arm after at least one new turn since the last successful compact.
    let trigger = crate::compact::trigger_tokens(history, state.prompt_mark);
    // xAI bills the whole request at about 2x from 200k prompt tokens, so a
    // Grok chat compacts before that, whatever the model's window.
    let projected = crate::compact::projected_prompt_tokens(history, state.prompt_mark);
    let on_device = (input.depth == 0)
        .then(|| window::due(input.conversation_id, input.context_length, history))
        .flatten();
    let free = FreeChain::of(input, config_dir);
    // What the background pass goes by: the paid model, or the free chain.
    let (soft_model, soft_window) = free
        .as_ref()
        .map_or((input.model, input.context_length), |f| ("", f.window));
    let trigger = match &free {
        Some(_) => FreeChain::trigger(input, history, trigger),
        None => trigger,
    };
    let over = on_device.is_some() || prompt_over_limit(input, free.as_ref(), trigger, projected);
    let rearmed = state.compacted_once.is_none() || state.turns_since_compact >= 1;
    let may_compact = over && rearmed;
    let _local = on_device.filter(|_| may_compact).map(window::OnDevice::set);
    if may_compact {
        // A background result can be older than the run's last steps: if
        // the prompt is still over the line with it in, compact once more.
        let mut passes = 0;
        while passes < 2 {
            passes += 1;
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
                    background,
                    turn_from,
                    folded,
                } => {
                    state.compacted_once = Some(TurnKept {
                        from: turn_from,
                        folded: state.compacted_once.map_or(0, |kept| kept.folded) + folded,
                    });
                    state.stall.forget_seen();
                    if !crate::compact::is_coding_session(input.conversation_id) {
                        state.repeats.mark_compacted();
                    }
                    state.turns_since_compact = 0;
                    state.prompt_mark = None;
                    // The history is rebuilt: the next trim goes by its size.
                    state.last_trim_tokens = None;
                    if on_device.is_some() {
                        window::settled(input.conversation_id, history);
                    }
                    let now = crate::compact::trigger_tokens(history, None);
                    let still = prompt_over_limit(
                        input,
                        free.as_ref(),
                        now,
                        crate::compact::projected_prompt_tokens(history, None),
                    );
                    if !(background && still) {
                        break;
                    }
                }
                CompactPass::Cancelled => {
                    return Some(StopReason::Cancelled);
                }
                CompactPass::Failed => {
                    if on_device.is_some() {
                        window::settled(input.conversation_id, history);
                    }
                    break;
                }
            }
        }
    } else if rearmed
        && free.as_ref().is_none_or(|f| f.room_for_background)
        && crate::compact::bg::soft_due(soft_model, soft_window, trigger, projected)
        && crate::compact::bg::enabled(config_dir)
        && !crate::route::local::is_local(input.model)
        && window::current(input.conversation_id, input.context_length).is_none()
    {
        // Past the soft line: start the compaction now on a worker, so the
        // hard line swaps it in instead of making the person wait. A local
        // model is left alone: a second call would slow the run on the
        // same machine.
        if let Some(client) = &input.shared_client {
            crate::compact::bg::start_unless_fresh_for_model(
                &state.guard_key,
                Some(input.model),
                history,
                || crate::compact::bg::Start {
                    key: state.guard_key.clone(),
                    client: Arc::clone(client),
                    model: input.model.to_string(),
                    effort: input.effort.map(str::to_string),
                    conversation_id: input.conversation_id.to_string(),
                    history: history.clone(),
                    modified_paths: modified_paths.to_vec(),
                    tools: state.last_tools.clone(),
                },
            );
        }
    }
    None
}

/// The free models a chat runs on while only they may answer.
struct FreeChain {
    /// The smallest window among them: any may get the next step.
    window: u64,
    /// The day's free requests aren't down to what is kept for the person.
    room_for_background: bool,
}

impl FreeChain {
    fn of(input: &LoopIn<'_>, config_dir: &Path) -> Option<Self> {
        use crate::route::cost_aware::{Quota, QuotaBand};
        if crate::route::local::is_local(input.model) || !crate::route::free_roster::on(config_dir)
        {
            return None;
        }
        let window = crate::route::free_roster::window(config_dir)?;
        let band = Quota::load(config_dir, nyx_core::now_ms()).band;
        Some(Self {
            window: window.min(input.context_length),
            room_for_background: !matches!(band, QuotaBand::Reserve | QuotaBand::Spent),
        })
    }

    /// What the next request would hold once it is shortened on this computer
    /// (`free_fit`), which costs nothing. A summary costs a free request, so
    /// only what that leaves counts.
    fn trigger(input: &LoopIn<'_>, history: &[InputItem], trigger: u64) -> u64 {
        let whole = crate::compact::estimate_input_tokens(history);
        let left = crate::route::free_fit::tokens_after_trim(history, input.conversation_id);
        trigger.saturating_sub(whole.saturating_sub(left))
    }
}

// Use the same trigger before compaction and after adopting a background
// result. A provider's model-specific threshold may be lower than the
// context window or the fixed xAI price step. A free model has no price step.
fn prompt_over_limit(
    input: &LoopIn<'_>,
    free: Option<&FreeChain>,
    trigger: u64,
    projected: u64,
) -> bool {
    if let Some(free) = free {
        return crate::compact::needs_auto_compact_at(trigger, free.window);
    }
    crate::compact::needs_auto_compact_at(trigger, input.context_length)
        || crate::route::live::crosses_long_context(
            &crate::perm::app_config_dir(),
            input.model,
            trigger,
        )
        || crate::compact::crosses_price_step(input.model, input.context_length, projected)
}

/// `last_tools` is the tool list of the chat's last request, so a summary
/// compaction sends the same prefix and reuses its cache.
pub(super) fn run_compact_pass(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    turn_from: usize,
    modified_paths: &[String],
    last_tools: &[serde_json::Value],
    usage: &mut Usage,
    on_event: &mut dyn FnMut(LoopEvent),
) -> CompactPass {
    on_event(LoopEvent::Compact {
        started: true,
        usage: usage.clone(),
        error: None,
        server: None,
    });
    crate::hooks::on_compact(input.conversation_id, input.workspace, true);
    let _urgent = crate::route::free_gate::UrgentSummary::enter();
    let key = crate::prefix_guard::run_key(input.conversation_id, input.depth, input.agent_id);
    // A compaction already made in the background is used first, waiting for
    // it if it is still running; it falls through when it failed or no
    // longer fits the history or active model.
    let background = if window::compacting().is_none() && crate::compact::bg::has(&key) {
        if input.depth == 0 && !crate::scratch::is_scratch(input.conversation_id) {
            let _ = crate::memory::flush_pending(input.workspace, history);
        }
        crate::compact::bg::take_for_model(&key, Some(input.model), history)
    } else {
        None
    };
    let from_background = background.is_some();
    let turn = history.get(turn_from..).unwrap_or(&[]).to_vec();
    // Only the chat writes its session log to memory: a subagent's history
    // is one task, and a fork's starts with the chat's own.
    let compact_result = if let Some((rebuilt, done)) = background {
        *history = rebuilt;
        Ok(done)
    } else if input.depth == 0 {
        crate::compact::compact_after_flush(
            input.workspace,
            input.client,
            input.cancel,
            input.model,
            input.effort,
            input.conversation_id,
            history,
            modified_paths,
            last_tools,
        )
    } else {
        crate::compact::compact_transcript(
            input.client,
            input.cancel,
            input.model,
            input.effort,
            input.conversation_id,
            history,
            modified_paths,
            last_tools,
        )
    };
    match compact_result {
        Ok(done) => {
            crate::hooks::on_compact(input.conversation_id, input.workspace, false);
            crate::outbound_hooks::emit_turn(
                &crate::perm::config_dir(),
                "PostCompact",
                input.conversation_id,
                serde_json::json!({}),
            );
            crate::prefix_guard::note_compaction(&crate::prefix_guard::run_key(
                input.conversation_id,
                input.depth,
                input.agent_id,
            ));
            // The next call re-sends a rebuilt prefix: a model switch then
            // costs no cache.
            crate::route::switch_cost::note_compacted(input.conversation_id);
            // Item 34: a compaction is a boundary where the route may move.
            crate::route::boundary::note_compaction(input.conversation_id);
            usage.add(&done.usage);
            on_event(LoopEvent::Compact {
                started: false,
                usage: usage.clone(),
                error: None,
                server: done.server,
            });
            emit_usage(on_event, usage, history, input.context_length);
            let (turn_from, folded) = settle(&turn, history);
            CompactPass::Ok {
                background: from_background,
                turn_from,
                folded,
            }
        }
        Err(crate::compact::CompactError::Cancelled) => {
            on_event(LoopEvent::Compact {
                started: false,
                usage: usage.clone(),
                error: Some("cancelled".into()),
                server: None,
            });
            CompactPass::Cancelled
        }
        Err(crate::compact::CompactError::Failed(message)) => {
            on_event(LoopEvent::Compact {
                started: false,
                usage: usage.clone(),
                error: Some(message),
                server: None,
            });
            CompactPass::Failed
        }
    }
}

/// Pairs the calls a compaction kept without their outputs, then finds
/// where the turn's own items start ([`own_start`]). Pairing first keeps that
/// index right to the end of the turn: no output is added before it later.
pub(super) fn settle(turn: &[InputItem], history: &mut Vec<InputItem>) -> (usize, usize) {
    crate::client::pair_orphan_calls(history);
    own_start(turn, history)
}

/// Where a turn's own items (`turn`, as they were before a compaction) start
/// in the history the compaction left, and how many of its asks and replies
/// it folded. Each kept item is matched, newest first and in order, to a turn
/// item that shows the same; the first match starts them. With none kept,
/// what the turn adds next starts them.
pub(super) fn own_start(turn: &[InputItem], history: &[InputItem]) -> (usize, usize) {
    let mut left = turn.len();
    let mut start = history.len();
    let mut kept = vec![false; turn.len()];
    for (at, item) in history.iter().enumerate().rev() {
        if left == 0 {
            break;
        }
        if let Some(found) = turn[..left]
            .iter()
            .rposition(|t| crate::session::shows_same(t, item))
        {
            kept[found] = true;
            left = found;
            start = at;
        }
    }
    let folded = turn
        .iter()
        .zip(&kept)
        .filter(|(item, kept)| !**kept && crate::session::is_counted(item))
        .count();
    (start, folded)
}
