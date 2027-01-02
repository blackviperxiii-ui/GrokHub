//! Two strikes on the device: a model on this computer that fails the same
//! way twice in a row hands the rest of the turn to a frontier model. A bad
//! call counts only once repairing it on that model has failed.

use std::sync::OnceLock;

use regex::Regex;

use super::events::cabin_note;
use super::repeats::failed_check_ran;
use super::{LoopIn, TurnState};
use crate::edit_verify::is_verify_command;
use crate::local_harness::repair;
use crate::post_check::{is_test_command, Ran};
use crate::tools::{self, ToolErrorKind};
use crate::InputItem;

const LIMIT: u8 = 2;
/// Characters of one error the handoff keeps.
const ERROR_CAP: usize = 600;

pub(super) const CALLS: &str = "tool calls that don't fit their tool, twice in a row";
pub(super) const EDITS: &str = "edits that didn't apply, twice in a row";
const CHECKS: &str = "the same check failing with the same errors, twice in a row";

/// Failures in a row, by kind. A reply counts once for each kind.
#[derive(Debug, Default)]
pub(super) struct Strikes {
    calls: u8,
    edits: u8,
    /// The errors of the last reply's failed checks, and how many replies in a
    /// row came back with them.
    check: Option<(Vec<String>, u8)>,
    errors: Vec<String>,
    /// This turn already left this computer.
    spent: bool,
    /// This turn already left the free cloud models.
    left_free: bool,
    /// Local models already tried during this turn so escalation steps forward.
    tried_local: Vec<String>,
    /// Edit format of the most recent failed edit call.
    last_edit_format: Option<crate::local_harness::edit_format::EditFormat>,
    /// Compact error text of the most recent failed edit call.
    last_edit_failure: Option<String>,
    /// One-time offline re-plan note already emitted for this turn.
    replan_sent: bool,
    /// The next bad call goes back to the model before any strike counts.
    spare_next: bool,
    /// A bad call was spared and none has worked since.
    spared: bool,
    /// This turn's promises already got a constrained retry on the device.
    constrained_retry: bool,
}

impl Strikes {
    pub(super) fn reset(&mut self) {
        let tried_local = std::mem::take(&mut self.tried_local);
        *self = Self {
            spent: self.spent,
            left_free: self.left_free,
            tried_local,
            replan_sent: self.replan_sent,
            ..Self::default()
        };
    }

    /// Counts one reply's calls. `ran` pairs each with what it returned, and
    /// `finished` holds the commands that ended in it.
    /// Returns what struck out, once something did.
    pub(super) fn note_reply(
        &mut self,
        ran: &[(&Ran, &str)],
        finished: &[Ran],
        schema_miss: Option<&str>,
        denied: bool,
    ) -> Option<&'static str> {
        let bad_call = ran.iter().find(|(r, _)| bad_arguments(r));
        let edited = ran
            .iter()
            .any(|(r, _)| r.ok && tools::file_ops::is_file_change(&r.name));
        // An edit the user or a guard refused was never applied, so it didn't miss.
        let missed_edit = ran.iter().find(|(r, _)| !denied && edit_missed(r));

        let spare = std::mem::take(&mut self.spare_next);
        if let Some(error) = schema_miss.or(bad_call.map(|(_, output)| *output)) {
            if spare && !self.spared {
                self.spared = true;
            } else {
                self.calls += 1;
                self.keep(error);
            }
        } else if ran.iter().any(|(r, _)| r.ok) {
            self.calls = 0;
            self.spared = false;
        }
        if let Some((_, output)) = missed_edit {
            self.note_edit_miss(output);
        } else if edited {
            self.edits = 0;
        }
        self.note_checks(finished);
        self.struck()
    }

    fn struck(&self) -> Option<&'static str> {
        if self.calls >= LIMIT {
            Some(CALLS)
        } else if self.edits >= LIMIT {
            Some(EDITS)
        } else if self.check.as_ref().is_some_and(|(_, n)| *n >= LIMIT) {
            Some(CHECKS)
        } else {
            None
        }
    }

    /// Takes in how repair went for the reply about to be counted. A call that
    /// passed repair and then failed in its tool gets one re-ask first.
    /// Returns true when that re-ask is still open.
    pub(super) fn after_repair(&mut self, outcome: Option<repair::Outcome>) -> bool {
        self.spare_next = outcome == Some(repair::Outcome::Sound) && !self.spared;
        self.spare_next
    }

    /// True once per turn, for the constrained retry after a second promise.
    pub(super) fn take_constrained_retry(&mut self) -> bool {
        !std::mem::replace(&mut self.constrained_retry, true)
    }

    /// The model was moved to another edit format, which is its repair: the
    /// misses in the old format no longer count.
    pub(super) fn format_switched(&mut self, struck: Option<&'static str>) -> Option<&'static str> {
        self.edits = 0;
        if struck == Some(EDITS) {
            return self.struck();
        }
        struck
    }

    /// Counts an edit that didn't apply. True when it is the second in a row.
    pub(super) fn note_edit_miss(&mut self, error: &str) -> bool {
        self.edits += 1;
        self.keep(error);
        self.edits >= LIMIT
    }

    fn note_checks(&mut self, finished: &[Ran]) {
        let mut passed = false;
        let mut errors = Vec::new();
        for r in finished
            .iter()
            .filter(|r| is_verify_command(&r.command) || is_test_command(&r.command))
        {
            if r.ok {
                passed = true;
            } else if failed_check_ran(r) {
                errors.push(error_lines(&r.output));
                self.keep(&r.output);
            }
        }
        if !errors.is_empty() {
            let seen = match self.check.take() {
                Some((last, n)) if errors.iter().any(|e| last.contains(e)) => n + 1,
                _ => 1,
            };
            self.check = Some((errors, seen));
        } else if passed {
            self.check = None;
        }
    }

    fn keep(&mut self, error: &str) {
        let error = clip(error);
        if !self.errors.contains(&error) {
            self.errors.push(error);
        }
        if self.errors.len() > usize::from(LIMIT) {
            self.errors.remove(0);
        }
    }
}

fn bad_arguments(r: &Ran) -> bool {
    if r.error_kind != Some(ToolErrorKind::BadArguments) {
        return false;
    }
    let empty_args = r.args.trim().is_empty() || r.args.trim() == "{}";
    !tools::file_ops::is_file_change(&r.name) || empty_args
}

/// The re-ask for a call its tool refused over its arguments.
pub(super) fn reask_note(ran: &[(&Ran, &str)]) -> Option<String> {
    let (r, output) = ran.iter().find(|(r, _)| bad_arguments(r))?;
    Some(format!(
        "Your {} call was refused: {}. Fix exactly that and call it again.",
        r.name,
        clip(output).trim_end_matches('.')
    ))
}

fn edit_missed(r: &Ran) -> bool {
    !r.ok
        && tools::file_ops::is_file_change(&r.name)
        && !matches!(
            r.error_kind,
            Some(
                ToolErrorKind::Denied
                    | ToolErrorKind::Timeout
                    | ToolErrorKind::Transient
                    | ToolErrorKind::MissingCredential
            )
        )
}

/// The lines of a check's output that name its errors, without what changes
/// from run to run: positions, durations, thread ids and addresses.
fn error_lines(output: &str) -> String {
    static VOLATILE: OnceLock<Regex> = OnceLock::new();
    let volatile = VOLATILE.get_or_init(|| {
        Regex::new(
            r":\d+(:\d+)?|\(\d+(,\d+)?\)|0x[0-9a-fA-F]+|\b\d+(\.\d+)?\s?(ms|s|secs?|seconds)\b",
        )
        .expect("a fixed pattern")
    });
    let plain = |line: &str| volatile.replace_all(line.trim(), "#").into_owned();
    let named: Vec<String> = output
        .lines()
        .filter(|line| {
            let line = line.to_ascii_lowercase();
            ["error", "fail", "panic", "warning", "expected"]
                .iter()
                .any(|word| line.contains(word))
        })
        .map(plain)
        .collect();
    if named.is_empty() {
        output.lines().map(plain).collect::<Vec<_>>().join("\n")
    } else {
        named.join("\n")
    }
}

/// The end of a long error, where compilers and test runners put the point.
fn clip(text: &str) -> String {
    let text = text.trim();
    let skip = text.chars().count().saturating_sub(ERROR_CAP);
    if skip == 0 {
        return text.to_string();
    }
    format!("…{}", text.chars().skip(skip).collect::<String>())
}

/// What the call `r` records returned, read from the turn's history.
pub(super) fn output_of<'h>(history: &'h [InputItem], r: &Ran) -> &'h str {
    let id = history.iter().rev().find_map(|item| match item {
        InputItem::FunctionCall {
            call_id,
            name,
            arguments,
        } if *name == r.name && arguments.starts_with(&r.args) => Some(call_id),
        _ => None,
    });
    history
        .iter()
        .rev()
        .find_map(|item| match item {
            InputItem::FunctionCallOutput { call_id, output } if Some(call_id) == id => {
                Some(output.as_str())
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// What the first failed call whose arguments don't fit its tool returned. A
/// device call is checked before it runs, a free cloud model's only here.
pub(super) fn misfit<'h>(
    replies: &[(&Ran, &'h str)],
    offered: &[serde_json::Value],
) -> Option<&'h str> {
    replies
        .iter()
        .find(|(r, _)| {
            !r.ok
                && !tools::file_ops::is_file_change(&r.name)
                && tools::local_schema_miss(offered, &r.name, &r.args).is_some()
        })
        .map(|(_, output)| *output)
}

/// The newest schema miss that says what was wrong with the call.
pub(super) fn last_schema_miss(history: &[InputItem]) -> &str {
    history
        .iter()
        .rev()
        .find_map(|item| match item {
            InputItem::FunctionCallOutput { output, .. }
                if output.starts_with(tools::SCHEMA_MISS_START) =>
            {
                Some(output.as_str())
            }
            _ => None,
        })
        .unwrap_or(tools::PLAIN_SCHEMA_ERROR)
}

/// Whether the step ran on a model whose failures are counted: this
/// computer's own, or a free one the router picked to save money.
pub(super) fn counts(state: &TurnState) -> bool {
    state.step_on_device || state.step_on_free
}

fn trigger_for(why: &str) -> crate::route::escalate::StrikeTrigger {
    use crate::route::escalate::StrikeTrigger;
    if why == EDITS {
        StrikeTrigger::EditMisses
    } else if why == CHECKS {
        StrikeTrigger::CheckFailures
    } else {
        let low = why.to_ascii_lowercase();
        if low.contains("repeat") || low.contains("loop") {
            StrikeTrigger::RepeatLoop
        } else {
            StrikeTrigger::ToolErrors
        }
    }
}

fn local_model_display(conversation_id: &str, model_id: &str) -> String {
    let bare = model_id
        .strip_prefix(crate::route::local::LOCAL_PREFIX)
        .unwrap_or(model_id);
    if !crate::route::local::is_local(model_id) {
        if let Some(m) = nyx_core::local_setup::model_by_id(bare) {
            return m.name.to_string();
        }
        if !model_id.trim().is_empty() {
            return model_id.to_string();
        }
    }
    crate::route::local_live::current_local_display_name(conversation_id)
        .unwrap_or_else(|| model_id.to_string())
}

fn current_local_model_id(input: &LoopIn<'_>, state: &TurnState) -> String {
    if let Some(step) = state.step_model.as_deref() {
        return step.to_string();
    }
    if let Some(loaded) = crate::route::local_sidecar::loaded() {
        if let Some(m) = crate::route::local_swap::catalog_for(&loaded.model) {
            return m.id.to_string();
        }
        if let Some(stem) = loaded.model.file_stem() {
            let s = stem.to_string_lossy().into_owned();
            if !s.is_empty() {
                return s;
            }
        }
    }
    input.model.to_string()
}

fn record_tried_local(tried: &mut Vec<String>, model: &str) {
    if !model.is_empty() && !tried.iter().any(|t| t == model) {
        tried.push(model.to_string());
    }
}

/// Record every non-denied file-change call in `ran` against the local
/// per-model, per-edit-format table. Returns a brief cabin note when a model
/// repeatedly fails hashline edits so the harness switches it to search/replace.
pub(super) fn note_edit_outcomes(
    input: &LoopIn<'_>,
    state: &mut TurnState,
    ran: &[(&Ran, &str)],
    denied: bool,
) -> Option<String> {
    if denied {
        return None;
    }
    let app_dir = crate::perm::app_config_dir();
    let model_id = current_local_model_id(input, state);
    let mut switched = false;
    for (r, output) in ran {
        if !tools::file_ops::is_file_change(&r.name) {
            continue;
        }
        let fmt = crate::local_harness::edit_format::detect_format(&r.name, &r.args);
        let decision = crate::local_harness::edit_format::record(
            &app_dir,
            &model_id,
            fmt,
            r.ok,
            (!r.ok).then_some(*output),
        );
        if !r.ok {
            state.strikes.last_edit_format = Some(fmt);
            state.strikes.last_edit_failure = Some(clip(output));
            if decision.switched_to_search_replace {
                switched = true;
            }
        }
    }
    switched.then(|| {
        "Edit anchor retries missed repeatedly for this model; switching to exact search_replace text. Re-read the target lines and retry with plain search_replace.".to_string()
    })
}

fn format_todo_lines(conversation_id: &str) -> Vec<String> {
    if conversation_id.is_empty() {
        return Vec::new();
    }
    crate::session_tools::todos_for(conversation_id)
        .into_iter()
        .map(|t| format!("[{}] {}", t.status, t.content))
        .collect()
}

fn emit_offline_replan(history: &mut Vec<InputItem>, why: &str, state: &mut TurnState) {
    if state.strikes.replan_sent {
        return;
    }
    state.strikes.replan_sent = true;
    let last_err = state
        .strikes
        .errors
        .last()
        .map(|e| format!(" Last error: {e}"))
        .unwrap_or_default();
    let note = format!(
        "No stronger local or online model is available right now after {why}.{last_err} \
         Re-read the failing file, shrink the next step to one small verifiable change, \
         and try a different approach."
    );
    history.push(cabin_note(&note));
    state.strikes.calls = 0;
    state.strikes.edits = 0;
    state.strikes.check = None;
    state.repeats.clear_write_counts_for_handoff();
}

/// Moves the rest of the turn to a stronger model and tells it where the
/// device or free model got stuck. False when nothing can take over (no model signed
/// in or reachable, or the turn has to stay here): the turn then goes on
/// locally as before (with one re-plan note when offline/at the largest local model).
pub(super) fn hand_off(
    input: &LoopIn<'_>,
    history: &mut Vec<InputItem>,
    changed: &[String],
    why: &str,
    state: &mut TurnState,
) -> bool {
    let free = state.step_on_free;
    let spent = if free {
        state.strikes.left_free
    } else {
        state.strikes.spent
    };
    if !counts(state) || spent || input.conversation_id.is_empty() {
        return false;
    }
    let app_dir = crate::perm::app_config_dir();
    let cfg_dir = crate::perm::config_dir();
    let todos = format_todo_lines(input.conversation_id);
    let last_verify_error = state.edit_verify.last_failure_summary();
    let last_edit = state
        .strikes
        .last_edit_format
        .map(|f| (f.as_str(), state.strikes.last_edit_failure.as_deref()));

    if free {
        if crate::route::action_escalate::stay_local_from_history(history) {
            return false;
        }
        if !crate::route::live::paid_ready(&app_dir, input.conversation_id, history) {
            return false;
        }
        crate::route::cost_aware::leave_free(
            input.conversation_id,
            crate::route::cost_aware::Reason::EscalateFreeWeak,
        );
        let already_read = state.repeats.already_read_summary();
        let note = escalation_context(
            history,
            changed,
            "free cloud",
            why,
            &state.strikes.errors,
            state.repeats.latest_steer(),
            &already_read,
            &todos,
            last_verify_error.as_deref(),
            last_edit,
        );
        history.push(cabin_note(&note));
        let tried_local = std::mem::take(&mut state.strikes.tried_local);
        let replan_sent = state.strikes.replan_sent;
        state.strikes = Strikes {
            spent: true,
            left_free: true,
            tried_local,
            replan_sent,
            ..Strikes::default()
        };
        state.coding_tokens.tracker.note_escalation();
        state.repeats.clear_write_counts_for_handoff();
        state.stall = crate::stall::Stall::default();
        state.stall_tracker.reset();
        state.schema_repairs = 0;
        state.bad_args_streak = 0;
        state.text_edit_retries = 0;
        return true;
    }

    let stay_local = crate::route::escalate::local_only(&cfg_dir, input.conversation_id)
        || crate::route::action_escalate::stay_local_from_history(history);
    let current_local = current_local_model_id(input, state);
    record_tried_local(&mut state.strikes.tried_local, &current_local);

    let situational = if stay_local {
        None
    } else {
        crate::route::action_escalate::situational_cloud_required()
    };

    if situational.is_none() {
        if let Some(next_local) = crate::route::action_escalate::pick_stronger_local(
            &current_local,
            &state.strikes.tried_local,
            true,
        ) {
            crate::route::escalate::hold(input.conversation_id, &next_local);
            state.step_model = Some(next_local.clone());
            record_tried_local(&mut state.strikes.tried_local, &next_local);
            let already_read = state.repeats.already_read_summary();
            let note = escalation_context(
                history,
                changed,
                "smaller on-device",
                why,
                &state.strikes.errors,
                state.repeats.latest_steer(),
                &already_read,
                &todos,
                last_verify_error.as_deref(),
                last_edit,
            );
            history.push(cabin_note(&note));
            let tried_local = std::mem::take(&mut state.strikes.tried_local);
            let replan_sent = state.strikes.replan_sent;
            state.strikes = Strikes {
                spent: false,
                left_free: false,
                tried_local,
                replan_sent,
                ..Strikes::default()
            };
            state.coding_tokens.tracker.note_escalation();
            state.repeats.clear_write_counts_for_handoff();
            state.stall = crate::stall::Stall::default();
            state.stall_tracker.reset();
            state.schema_repairs = 0;
            state.bad_args_streak = 0;
            state.text_edit_retries = 0;
            return true;
        }
    }

    if stay_local || !crate::route::live::frontier_ready(&app_dir, input.conversation_id, history) {
        let offline = nyx_core::offline::enabled()
            || matches!(
                crate::route::connectivity::state(),
                crate::route::connectivity::NetState::Offline
            );
        if offline {
            emit_offline_replan(history, why, state);
        }
        return false;
    }
    let trigger = match situational {
        Some(crate::route::action_escalate::SituationalCloud::Gaming) => {
            crate::route::escalate::StrikeTrigger::Gaming
        }
        Some(crate::route::action_escalate::SituationalCloud::Contended) => {
            crate::route::escalate::StrikeTrigger::Contended
        }
        None => trigger_for(why),
    };
    let local_name = local_model_display(input.conversation_id, &current_local);
    crate::route::escalate::strike_out_with(input.conversation_id, trigger, Some(local_name));
    let already_read = state.repeats.already_read_summary();
    let note = escalation_context(
        history,
        changed,
        "on-device",
        why,
        &state.strikes.errors,
        state.repeats.latest_steer(),
        &already_read,
        &todos,
        last_verify_error.as_deref(),
        last_edit,
    );
    history.push(cabin_note(&note));
    let tried_local = std::mem::take(&mut state.strikes.tried_local);
    let replan_sent = state.strikes.replan_sent;
    state.strikes = Strikes {
        spent: true,
        left_free: false,
        tried_local,
        replan_sent,
        ..Strikes::default()
    };
    state.coding_tokens.tracker.note_escalation();
    state.repeats.clear_write_counts_for_handoff();
    state.stall = crate::stall::Stall::default();
    state.stall_tracker.reset();
    state.schema_repairs = 0;
    state.bad_args_streak = 0;
    state.text_edit_retries = 0;
    true
}

#[allow(clippy::too_many_arguments)]
fn escalation_context(
    history: &[InputItem],
    changed: &[String],
    who: &str,
    why: &str,
    errors: &[String],
    latest_steer: Option<&str>,
    already_read: &[String],
    todos: &[String],
    last_verify_error: Option<&str>,
    last_edit: Option<(&str, Option<&str>)>,
) -> String {
    let (ask, tried) = crate::route::handoff::goal_facts(history);
    let mut note = format!(
        "[Escalation Context] The {who} model got stuck on {why}. You finish this turn: \
         start from the work below, and don't repeat what failed.\nThe ask: {ask}"
    );
    if let Some(steer) = latest_steer.filter(|s| !s.trim().is_empty()) {
        note.push_str(&format!("\nLatest user instruction: {}", steer.trim()));
    }
    if let Some((fmt, err)) = last_edit {
        match err.filter(|e| !e.trim().is_empty()) {
            Some(e) => note.push_str(&format!("\nLast edit format: {fmt} ({e})")),
            None => note.push_str(&format!("\nLast edit format: {fmt}")),
        }
    }
    if let Some(verify_err) = last_verify_error.filter(|s| !s.trim().is_empty()) {
        note.push_str(&format!("\nLast edit_verify failure: {verify_err}"));
    }
    for (title, lines) in [
        ("Active todos", todos),
        ("Already fetched this turn", already_read),
        ("Tried", tried.as_slice()),
        ("Files changed so far", changed),
        ("Last errors", errors),
    ] {
        if !lines.is_empty() {
            note.push_str(&format!("\n{title}:\n- {}", lines.join("\n- ")));
        }
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(name: &str, args: serde_json::Value, ok: bool, kind: Option<ToolErrorKind>) -> Ran {
        Ran::new(name, &args.to_string(), ok, "", kind)
    }

    fn edit(ok: bool) -> Ran {
        ran(
            "search_replace",
            serde_json::json!({"file_path": "src/a.rs"}),
            ok,
            (!ok).then_some(ToolErrorKind::StaleOrConflict),
        )
    }

    fn read(ok: bool) -> Ran {
        ran(
            "read_file",
            serde_json::json!({"target_file": "src/a.rs"}),
            ok,
            (!ok).then_some(ToolErrorKind::BadArguments),
        )
    }

    fn check(ok: bool, output: &str) -> Ran {
        Ran::new(
            "run_terminal_command",
            r#"{"command":"cargo test -p app"}"#,
            ok,
            output,
            None,
        )
    }

    fn note(strikes: &mut Strikes, r: &Ran) -> Option<&'static str> {
        strikes.note_reply(&[(r, "boom")], std::slice::from_ref(r), None, false)
    }

    const CALLS: Option<&str> = Some(super::CALLS);
    const EDITS: Option<&str> = Some(super::EDITS);
    const CHECKS: Option<&str> = Some(super::CHECKS);

    #[test]
    fn two_bad_calls_in_a_row_strike_out_and_a_good_one_between_clears_them() {
        let mut s = Strikes::default();
        assert_eq!(
            s.note_reply(&[], &[], Some("missing target_file"), false),
            None
        );
        assert_eq!(note(&mut s, &read(true)), None);
        assert_eq!(note(&mut s, &read(false)), None);
        assert_eq!(
            s.note_reply(&[], &[], Some("missing target_file"), false),
            CALLS
        );
    }

    #[test]
    fn a_bad_call_counts_only_after_its_repair_failed() {
        use repair::Outcome::{Failed, Sound};
        let mut s = Strikes::default();
        let bad = read(false);
        assert_eq!(
            reask_note(&[(&bad, "limit must be positive.")]).as_deref(),
            Some("Your read_file call was refused: limit must be positive. Fix exactly that and call it again.")
        );
        assert!(s.after_repair(Some(Sound)));
        assert_eq!(note(&mut s, &bad), None);
        assert!(!s.after_repair(Some(Sound)));
        assert_eq!(note(&mut s, &bad), None);
        assert!(!s.after_repair(Some(Sound)));
        assert_eq!(note(&mut s, &bad), CALLS);

        let mut s = Strikes::default();
        assert!(!s.after_repair(Some(Failed)));
        assert_eq!(note(&mut s, &bad), None);
        s.after_repair(Some(Failed));
        assert_eq!(note(&mut s, &bad), CALLS);

        let mut s = Strikes::default();
        note(&mut s, &edit(false));
        let struck = note(&mut s, &edit(false));
        assert_eq!(struck, EDITS);
        assert_eq!(s.format_switched(struck), None);
        assert_eq!(note(&mut s, &edit(false)), None);
    }

    #[test]
    fn several_bad_calls_in_one_reply_are_one_strike() {
        let mut s = Strikes::default();
        let bad = read(false);
        assert_eq!(
            s.note_reply(&[(&bad, "a"), (&bad, "b")], &[], None, false),
            None
        );
        assert_eq!(note(&mut s, &bad), CALLS);
    }

    #[test]
    fn a_read_between_two_missed_edits_does_not_clear_them_but_an_edit_does() {
        let mut s = Strikes::default();
        assert_eq!(note(&mut s, &edit(false)), None);
        assert_eq!(note(&mut s, &edit(true)), None);
        assert_eq!(note(&mut s, &edit(false)), None);
        assert_eq!(note(&mut s, &read(true)), None);
        assert_eq!(note(&mut s, &edit(false)), EDITS);
    }

    #[test]
    fn a_refused_edit_and_a_flaky_tool_are_not_strikes() {
        let mut s = Strikes::default();
        let missed = edit(false);
        let slow = ran(
            "write",
            serde_json::json!({"file_path": "a"}),
            false,
            Some(ToolErrorKind::Timeout),
        );
        for _ in 0..3 {
            assert_eq!(s.note_reply(&[(&missed, "no")], &[], None, true), None);
            assert_eq!(note(&mut s, &slow), None);
        }
    }

    #[test]
    fn the_same_errors_twice_strike_out_whatever_line_and_time_they_come_with() {
        let mut s = Strikes::default();
        let first = "exit 101\nerror[E0308]: mismatched types\n --> src/a.rs:10:5\ntest result: FAILED. 3 passed; 1 failed; finished in 0.53s";
        let again = "exit 101\n   Compiling app v0.1.0\nerror[E0308]: mismatched types\n --> src/a.rs:14:5\ntest result: FAILED. 3 passed; 1 failed; finished in 1.20s";
        assert_eq!(note(&mut s, &check(false, first)), None);
        assert_eq!(note(&mut s, &edit(true)), None);
        assert_eq!(note(&mut s, &check(false, again)), CHECKS);
    }

    #[test]
    fn two_checks_failing_alike_in_one_reply_are_one_strike() {
        let mut s = Strikes::default();
        let failed = check(false, "exit 101\nerror[E0308]: mismatched types");
        assert_eq!(
            s.note_reply(&[], &[failed.clone(), failed.clone()], None, false),
            None
        );
        assert_eq!(note(&mut s, &failed), CHECKS);
    }

    #[test]
    fn a_check_in_the_background_counts_once_when_it_ends_not_when_it_starts() {
        let mut ran = Vec::new();
        let mut s = Strikes::default();
        let mut step = |r: Ran| {
            ran.push(r);
            let finished = crate::post_check::finished_commands(&ran, ran.len() - 1);
            s.note_reply(&[], &finished, None, false)
        };
        let start = |id: &str| {
            Ran::new(
                "run_terminal_command",
                r#"{"command":"cargo test -p app","is_background":true}"#,
                true,
                &format!("task id: {id}"),
                None,
            )
        };
        let read = |id: &str| {
            Ran::new(
                "get_command_or_subagent_output",
                &serde_json::json!({ "task_id": id }).to_string(),
                true,
                "status: exited\nexit_code: 101\nerror[E0308]: mismatched types",
                None,
            )
        };
        assert_eq!(step(start("t1")), None);
        assert_eq!(step(read("t1")), None);
        assert_eq!(step(read("t1")), None);
        assert_eq!(step(start("t2")), None);
        assert_eq!(step(read("t2")), CHECKS);
    }

    /// The strike after two background runs of one check, each given as what
    /// every look at it printed.
    fn after_two_runs(first: &[&str], second: &[&str]) -> Option<&'static str> {
        let mut ran = Vec::new();
        for (id, looks) in [("t1", first), ("t2", second)] {
            ran.push(Ran::new(
                "run_terminal_command",
                r#"{"command":"cargo test -p app","is_background":true}"#,
                true,
                &format!("task id: {id}"),
                None,
            ));
            for (i, printed) in looks.iter().enumerate() {
                let head = if i + 1 == looks.len() {
                    "status: exited\nexit_code: 101"
                } else {
                    "status: running"
                };
                ran.push(Ran::new(
                    "get_command_or_subagent_output",
                    &serde_json::json!({ "task_id": id }).to_string(),
                    true,
                    &format!(
                        "{head}\noutput:\n{}",
                        crate::tools::fence::fence("background-task", printed)
                    ),
                    None,
                ));
            }
        }
        let mut s = Strikes::default();
        let mut last = None;
        for at in 0..ran.len() {
            let finished = crate::post_check::finished_commands(&ran[..=at], at);
            last = s.note_reply(&[], &finished, None, false);
        }
        last
    }

    #[test]
    fn a_background_checks_errors_are_read_from_every_look_at_it() {
        let end = "error: test failed";
        assert_eq!(
            after_two_runs(&["error: a.rs broke", end], &["error: b.rs broke", end]),
            None
        );
        assert_eq!(
            after_two_runs(&["error: a.rs broke", end], &["error: a.rs broke", end]),
            CHECKS
        );
    }

    #[test]
    fn task_ids_and_the_number_of_looks_do_not_hide_a_repeat() {
        // No line here has a word that names an error, so all of it is compared.
        assert_eq!(
            after_two_runs(
                &["# app", "./main.go:3:6: undefined: missing"],
                &["# app\n./main.go:3:6: undefined: missing"],
            ),
            CHECKS
        );
    }

    #[test]
    fn an_error_between_long_looks_is_not_cut_away() {
        let progress = "Compiling app\n".repeat(1_000);
        let run = |error: &str| format!("{error}\n{progress}error: test failed");
        let (a, b) = (run("error: a.rs broke"), run("error: b.rs broke"));
        assert_eq!(after_two_runs(&[&progress, &a], &[&progress, &b]), None);
        assert_eq!(after_two_runs(&[&progress, &a], &[&progress, &a]), CHECKS);
    }

    #[test]
    fn fewer_failures_or_a_pass_is_progress() {
        let mut s = Strikes::default();
        let failed = |n| format!("exit 101\ntest result: FAILED. {n} failed");
        assert_eq!(note(&mut s, &check(false, &failed(3))), None);
        assert_eq!(note(&mut s, &check(false, &failed(2))), None);
        assert_eq!(note(&mut s, &check(true, "exit 0\nok")), None);
        assert_eq!(note(&mut s, &check(false, &failed(2))), None);
        assert_eq!(note(&mut s, &check(false, &failed(2))), CHECKS);
    }

    #[test]
    fn a_search_that_finds_nothing_is_not_a_failed_check() {
        let mut s = Strikes::default();
        let grep = Ran::new(
            "run_terminal_command",
            r#"{"command":"grep -r needle src"}"#,
            false,
            "exit 1",
            None,
        );
        for _ in 0..3 {
            assert_eq!(note(&mut s, &grep), None);
        }
    }

    #[test]
    fn a_long_error_keeps_its_end() {
        let clipped = clip(&format!("{}the point", "x".repeat(2_000)));
        assert_eq!(clipped.chars().count(), 601);
        assert!(clipped.starts_with('…') && clipped.ends_with("the point"));
    }

    struct NoCalls;
    impl crate::ModelClient for NoCalls {
        fn stream(
            &self,
            _req: &crate::ResponsesRequest,
            _cancel: &crate::CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            Ok(crate::TurnOutput::default())
        }
    }

    struct NeverHalt;
    impl crate::run::HaltCheck for NeverHalt {
        fn halted(&self) -> bool {
            false
        }
    }

    fn test_hand_off(
        conv: &str,
        model: &str,
        history: &mut Vec<InputItem>,
        why: &str,
        reg: nyx_core::model_registry::Registry,
    ) -> (bool, Option<String>, bool, Option<String>) {
        let _reg_action = crate::route::action_escalate::RegistryForTests::set(reg);
        let root = crate::harness::test_dir(conv);
        let cfg = root.join("cfg");
        let ws = root.join("ws");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let _scope = crate::route::escalate::TurnScope::begin(conv);
        let (cancel, steer, permits) = (
            crate::CancelToken::new(),
            crate::SteerQueue::new(),
            crate::gate::ClosedPermits,
        );
        let input = LoopIn {
            client: &NoCalls,
            workspace: &ws,
            model,
            effort: None,
            system: "",
            conversation_id: conv,
            max_turns: 4,
            usage_base: crate::Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &NeverHalt,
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
        let mut state = TurnState::new(&input, "fix bug", false, None, false, 0);
        state.step_on_device = true;
        state.step_on_free = false;
        let moved = hand_off(&input, history, &[], why, &mut state);
        let held = crate::route::escalate::held(conv);
        let struck_out = crate::route::escalate::frontier_turn(conv)
            == Some(crate::route::escalate::Frontier::StruckOut);
        let step_model = state.step_model.clone();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(held, step_model);
        (
            moved,
            step_model,
            struck_out,
            state.strikes.spent.then(|| "spent".into()),
        )
    }

    #[test]
    fn explicit_stay_local_never_escalates_to_cloud_even_when_stuck() {
        use nyx_core::model_registry::SourceKind;
        let reg = crate::route::escalate::tests::reg(&[
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4.6", SourceKind::XaiApi),
        ]);
        let mut history = vec![
            crate::run::events::user_message("run this local coding task offline", None),
            crate::run::events::user_message("keep going", None),
        ];
        let conv = format!("strikes-stay-local-{}", std::process::id());
        let (moved, step_model, struck_out, spent) = test_hand_off(
            &conv,
            "qwen3-coder-30b-a3b",
            &mut history,
            "a repeated blocked tool loop",
            reg,
        );
        assert!(!moved, "must not escalate to cloud when staying local");
        assert_eq!(step_model, None);
        assert!(!struck_out);
        assert_eq!(spent, None);
    }

    #[test]
    fn auto_mode_steps_up_to_stronger_local_coding_model_before_cloud() {
        use nyx_core::model_registry::SourceKind;
        let reg = crate::route::escalate::tests::reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4.6", SourceKind::XaiApi),
        ]);
        let mut history = vec![crate::run::events::user_message("fix the unit test", None)];
        let conv = format!("strikes-local-first-{}", std::process::id());
        let (moved, step_model, struck_out, spent) = test_hand_off(
            &conv,
            "qwen2.5-coder-7b",
            &mut history,
            "a repeated blocked tool loop",
            reg,
        );
        assert!(moved, "should step up to stronger local model");
        assert_eq!(step_model.as_deref(), Some("qwen3-coder-30b-a3b"));
        assert!(
            !struck_out,
            "must not jump to cloud when stronger local exists"
        );
        assert_eq!(
            spent, None,
            "must keep strike budget open after local step-up"
        );
    }

    #[test]
    fn trigger_mapping_and_strike_detail_describe_real_cause() {
        use crate::route::escalate::{StrikeDetail, StrikeTrigger};
        assert_eq!(
            trigger_for("a repeated blocked tool loop"),
            StrikeTrigger::RepeatLoop
        );
        assert_eq!(trigger_for(super::EDITS), StrikeTrigger::EditMisses);
        assert_eq!(trigger_for(super::CHECKS), StrikeTrigger::CheckFailures);
        assert_eq!(trigger_for(super::CALLS), StrikeTrigger::ToolErrors);
        let detail = StrikeDetail {
            trigger: StrikeTrigger::RepeatLoop,
            local_model: Some("Qwen3 Coder 30B".into()),
        };
        let why = detail.plain_why();
        assert!(why.contains("Qwen3 Coder 30B"), "{why}");
        assert!(why.contains("repeated blocked tool loop"), "{why}");
        assert!(!why.contains("missed twice in a row"), "{why}");
    }

    #[test]
    fn subagent_depth_one_escalates_without_clobbering_parent_pins() {
        use nyx_core::model_registry::SourceKind;
        let reg = crate::route::escalate::tests::reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4.6", SourceKind::XaiApi),
        ]);
        let _reg_action = crate::route::action_escalate::RegistryForTests::set(reg);
        let root = crate::harness::test_dir("strikes-subagent");
        let cfg = root.join("cfg");
        let ws = root.join("ws");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let parent = format!("strikes-parent-{}", std::process::id());
        let child = format!("strikes-child-{}", std::process::id());
        let _parent_scope = crate::route::escalate::TurnScope::begin(&parent);
        let _child_scope = crate::route::escalate::TurnScope::begin(&child);
        crate::route::escalate::hold(&parent, "qwen2.5-coder-7b");

        let (cancel, steer, permits) = (
            crate::CancelToken::new(),
            crate::SteerQueue::new(),
            crate::gate::ClosedPermits,
        );
        let input = LoopIn {
            client: &NoCalls,
            workspace: &ws,
            model: "qwen2.5-coder-7b",
            effort: None,
            system: "",
            conversation_id: &child,
            max_turns: 4,
            usage_base: crate::Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &NeverHalt,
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
            depth: 1,
            agent_id: Some("worker-1"),
            shared_client: None,
            shared_permits: None,
            shared_desktop: None,
            plan: Default::default(),
        };
        let mut history = vec![crate::run::events::user_message("fix helper", None)];
        let mut state = TurnState::new(&input, "fix helper", false, None, false, 0);
        state.step_on_device = true;
        let moved = hand_off(
            &input,
            &mut history,
            &["src/lib.rs".into()],
            super::EDITS,
            &mut state,
        );
        assert!(moved, "subagent (depth == 1) must escalate on 2 strikes");
        assert_eq!(
            crate::route::escalate::held(&child).as_deref(),
            Some("qwen3-coder-30b-a3b")
        );
        assert_eq!(
            crate::route::escalate::held(&parent).as_deref(),
            Some("qwen2.5-coder-7b"),
            "parent pin must remain untouched"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn escalation_context_includes_todos_changed_files_verify_error_and_edit_format() {
        let history = vec![crate::run::events::user_message("fix parser bug", None)];
        let changed = vec!["src/parser.rs".to_string()];
        let todos = vec![
            "[completed] Read parser.rs".to_string(),
            "[in_progress] Fix lifetime mismatch".to_string(),
        ];
        let errors = vec!["stale anchor".to_string()];
        let note = escalation_context(
            &history,
            &changed,
            "smaller on-device",
            super::EDITS,
            &errors,
            None,
            &[],
            &todos,
            Some("cargo test -p parser: error[E0502]"),
            Some(("hashline", Some("stale tag 2:ab"))),
        );
        for expected in [
            "Files changed so far:\n- src/parser.rs",
            "Active todos:\n- [completed] Read parser.rs\n- [in_progress] Fix lifetime mismatch",
            "Last edit_verify failure: cargo test -p parser: error[E0502]",
            "Last edit format: hashline (stale tag 2:ab)",
            "Last errors:\n- stale anchor",
        ] {
            assert!(note.contains(expected), "missing {expected:?} in:\n{note}");
        }
    }

    #[test]
    fn offline_mode_steps_up_local_then_emits_one_time_replan_note() {
        use nyx_core::model_registry::SourceKind;
        let _offline = crate::route::connectivity::ForceOffline::on();
        let reg = crate::route::escalate::tests::reg(&[
            ("qwen2.5-coder-7b", SourceKind::Local),
            ("qwen3-coder-30b-a3b", SourceKind::Local),
            ("grok-4.6", SourceKind::XaiApi),
        ]);
        let _reg_action = crate::route::action_escalate::RegistryForTests::set(reg);
        let root = crate::harness::test_dir("strikes-offline-replan");
        let cfg = root.join("cfg");
        let ws = root.join("ws");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let conv = format!("strikes-offline-{}", std::process::id());
        let _scope = crate::route::escalate::TurnScope::begin(&conv);

        let (cancel, steer, permits) = (
            crate::CancelToken::new(),
            crate::SteerQueue::new(),
            crate::gate::ClosedPermits,
        );
        let input = LoopIn {
            client: &NoCalls,
            workspace: &ws,
            model: "qwen2.5-coder-7b",
            effort: None,
            system: "",
            conversation_id: &conv,
            max_turns: 4,
            usage_base: crate::Usage::default(),
            cancel: &cancel,
            steer: &steer,
            halt: &NeverHalt,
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
        let mut history = vec![crate::run::events::user_message("refactor parser", None)];
        let mut state = TurnState::new(&input, "refactor parser", false, None, false, 0);
        state.step_on_device = true;

        // First 2-strike offline steps up to the larger local model, never cloud.
        assert!(hand_off(
            &input,
            &mut history,
            &[],
            super::EDITS,
            &mut state
        ));
        assert_eq!(state.step_model.as_deref(), Some("qwen3-coder-30b-a3b"));
        assert_ne!(
            crate::route::escalate::frontier_turn(&conv),
            Some(crate::route::escalate::Frontier::StruckOut)
        );

        // Second 2-strike on the largest local model emits ONE re-plan cabin note and resets counters.
        state.strikes.edits = 2;
        state.strikes.keep("could not match anchor");
        assert!(!hand_off(
            &input,
            &mut history,
            &[],
            super::EDITS,
            &mut state
        ));
        assert_eq!(state.strikes.edits, 0);
        let replans = history
            .iter()
            .filter(|item| match item {
                InputItem::Message { content, .. } => content.iter().any(|p| match p {
                    crate::ContentPart::InputText(t) => t.contains("Re-read the failing file"),
                    _ => false,
                }),
                _ => false,
            })
            .count();
        assert_eq!(replans, 1);

        // Repeating again must NOT emit a second re-plan note.
        assert!(!hand_off(
            &input,
            &mut history,
            &[],
            super::EDITS,
            &mut state
        ));
        let replans_after = history
            .iter()
            .filter(|item| match item {
                InputItem::Message { content, .. } => content.iter().any(|p| match p {
                    crate::ContentPart::InputText(t) => t.contains("Re-read the failing file"),
                    _ => false,
                }),
                _ => false,
            })
            .count();
        assert_eq!(replans_after, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_args_bad_arguments_on_file_change_counts_as_tool_call_failure() {
        let mut s = Strikes::default();
        let empty_sr = Ran::new(
            "search_replace",
            "{}",
            false,
            "empty arguments",
            Some(ToolErrorKind::BadArguments),
        );
        assert!(bad_arguments(&empty_sr));
        assert_eq!(note(&mut s, &empty_sr), None);
        assert_eq!(note(&mut s, &empty_sr), CALLS);
    }
}
