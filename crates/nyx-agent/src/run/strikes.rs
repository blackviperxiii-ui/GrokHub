//! Two strikes on the device: a model on this computer that fails the same
//! way twice in a row hands the rest of the turn to a frontier model.

use std::sync::OnceLock;

use regex::Regex;

use super::events::cabin_note;
use super::repeats::failed_check_ran;
use super::{LoopIn, TurnState};
use crate::edit_verify::is_verify_command;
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
}

impl Strikes {
    pub(super) fn reset(&mut self) {
        *self = Self {
            spent: self.spent,
            left_free: self.left_free,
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

        if let Some(error) = schema_miss.or(bad_call.map(|(_, output)| *output)) {
            self.calls += 1;
            self.keep(error);
        } else if ran.iter().any(|(r, _)| r.ok) {
            self.calls = 0;
        }
        if let Some((_, output)) = missed_edit {
            self.note_edit_miss(output);
        } else if edited {
            self.edits = 0;
        }
        self.note_checks(finished);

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
    r.error_kind == Some(ToolErrorKind::BadArguments) && !tools::file_ops::is_file_change(&r.name)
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

/// Moves the rest of the turn to a stronger model and tells it where the
/// device or free model got stuck. False when nothing can take over (no model signed
/// in or reachable, or the turn has to stay here): the turn then goes on
/// locally as before.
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
    if !counts(state) || spent || input.depth > 0 || input.conversation_id.is_empty() {
        return false;
    }
    let dir = crate::perm::app_config_dir();
    let ready = if free {
        crate::route::live::paid_ready(&dir, input.conversation_id, history)
    } else {
        crate::route::live::frontier_ready(&dir, input.conversation_id, history)
    };
    if !ready {
        return false;
    }
    if free {
        crate::route::cost_aware::leave_free(
            input.conversation_id,
            crate::route::cost_aware::Reason::EscalateFreeWeak,
        );
    } else {
        crate::route::escalate::strike_out(input.conversation_id);
    }
    let who = if free { "free cloud" } else { "on-device" };
    let already_read = state.repeats.already_read_summary();
    let note = escalation_context(
        history,
        changed,
        who,
        why,
        &state.strikes.errors,
        state.repeats.latest_steer(),
        &already_read,
    );
    history.push(cabin_note(&note));
    state.strikes = Strikes {
        spent: true,
        left_free: free,
        ..Strikes::default()
    };
    state.repeats.clear_write_counts_for_handoff();
    state.stall = crate::stall::Stall::default();
    state.stall_tracker.reset();
    state.schema_repairs = 0;
    state.bad_args_streak = 0;
    state.text_edit_retries = 0;
    true
}

fn escalation_context(
    history: &[InputItem],
    changed: &[String],
    who: &str,
    why: &str,
    errors: &[String],
    latest_steer: Option<&str>,
    already_read: &[String],
) -> String {
    let (ask, tried) = crate::route::handoff::goal_facts(history);
    let mut note = format!(
        "[Escalation Context] The {who} model got stuck on {why}. You finish this turn: \
         start from the work below, and don't repeat what failed.\nThe ask: {ask}"
    );
    if let Some(steer) = latest_steer.filter(|s| !s.trim().is_empty()) {
        note.push_str(&format!("\nLatest user instruction: {}", steer.trim()));
    }
    for (title, lines) in [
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
}
