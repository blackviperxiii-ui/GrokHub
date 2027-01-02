//! The run's runaway guard, in place of a token cap.
//!
//! A run goes on until the task is done, however many tokens that takes. What
//! stops a loop that gets nowhere is this: model steps in a row where no tool
//! call did new work. [`Did::of`] names what each call that ran did. A change,
//! a check or other work always counts. A read or search counts only when it
//! brings back output the run has not seen, so different searches that keep
//! finding nothing are no work after the first. A wait on a task still running
//! neither counts nor breaks the count, when the step did nothing else and the
//! wait waited [`WAIT_FLOOR_MS`] or more or brought back new output; a quicker
//! read that found nothing new is a look. After [`QUIET_WAITS`] such steps in
//! a row with nothing new, they count like any idle step. A call that failed,
//! was refused, or only touched the checklist is no work. After [`REDIRECT_AFTER`] such steps
//! the model gets one note to change approach; after [`STOP_AFTER`] the run
//! stops and says why. The repeat guard in `run.rs` reads the same [`Did`].

use crate::tools::ToolOutput;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

/// Steps in a row with no new work before the model is told to change approach.
pub const REDIRECT_AFTER: u32 = 6;
/// Steps in a row with no new work before the run stops.
pub const STOP_AFTER: u32 = 12;

/// The note the model gets at [`REDIRECT_AFTER`].
pub const REDIRECT_NOTE: &str = "Redirect: the last several steps did no new work (every call \
failed, was refused, repeated one already made or found nothing new). Stop trying variations of \
the same thing. Say in one line what is blocking you, then take a different route: the app's own \
updater or installer, a built-in tool instead of the shell, or a smaller step. Keep going: only a \
step that needs the user's approval for money, sending, deleting or credentials ends with saying \
exactly what you need and stopping.";

/// [`REDIRECT_NOTE`] in a project chat.
pub const CODE_REDIRECT_NOTE: &str = "Redirect: the last several steps did no new work (every \
call failed, was refused, repeated one already made or found nothing new). Stop trying \
variations of the same call. Step back and read the error and the code around it, check the \
paths and names you are using against the repository, and test one smaller hypothesis. Then \
take a different route through the code. Keep going: only a step that needs the user's \
approval for money, sending, deleting or credentials ends with saying exactly what you need \
and stopping.";

/// The redirect `note` as `conversation_id`'s chat gets it.
pub(crate) fn redirect_for(conversation_id: &str, note: &'static str) -> &'static str {
    if note == REDIRECT_NOTE && crate::compact::is_coding_session(conversation_id) {
        CODE_REDIRECT_NOTE
    } else {
        note
    }
}

/// Steps in a row of only redirected refusals (a call turned back with a known
/// alternative) before they count as idle like any other step. They never count
/// toward [`STOP_AFTER`] below this bound; it only ends a loop that never
/// takes the route the refusal named.
pub const REDIRECT_REFUSALS: u32 = 48;

/// Consecutive steps hitting the exact same redirect alternative before the
/// model gets [`REDIRECT_NOTE`] early. The run still goes on: only
/// [`REDIRECT_REFUSALS`] makes such steps count toward the stop.
pub const SAME_REDIRECT_ESCALATE: u32 = 3;

/// What the chat shows when the run stops at [`STOP_AFTER`].
pub const STOP_NOTE: &str = "I stopped here: my last steps kept failing, repeating or finding \
nothing new. Say continue with a hint (or what changed) and I'll try a different way.";

/// Wait-only steps in a row that brought nothing new before each counts as
/// idle: with two-minute waits, an hour of a task saying nothing.
pub const QUIET_WAITS: u32 = 30;
/// The shortest wait that counts as one; a quicker read is a snapshot.
pub const WAIT_FLOOR_MS: u64 = 1000;
/// The tool that reads background tasks and helpers.
pub const TASK_READ: &str = "get_command_or_subagent_output";

/// A task's status line while it is still running.
const RUNNING: &str = "status: running";

/// What one call that ran did, for the repeat and stall guards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Did {
    /// It failed, or it only touched the checklist or the session.
    Nothing,
    /// It waited on a background command or helper that is still running,
    /// or brought back new output from one.
    Waited,
    /// It read: a file, a search, a page, the screen, a task that ended.
    Looked,
    /// It ran something that is neither a read nor a change: a test or build
    /// run, any other tool.
    Worked,
    /// It changed the project or the screen, or started or merged a helper.
    Changed,
}

impl Did {
    /// What call `name` with `arguments` did, given its `output`.
    pub fn of(name: &str, arguments: &str, output: &ToolOutput) -> Self {
        if output.failed || crate::drive::is_session_tool(name) {
            return Self::Nothing;
        }
        match name {
            n if crate::tools::file_ops::is_file_change(n) => Self::Changed,
            crate::tools::control::MERGE_WORK | "spawn_subagent" | "send_subagent_message" => {
                Self::Changed
            }
            TASK_READ if waited(arguments, &output.text) => Self::Waited,
            "run_terminal_command" => shell(arguments),
            "screenshot" => Self::Looked,
            n if crate::gate::is_desktop(n) => Self::Changed,
            n if crate::gate::is_readonly(n)
                || crate::gate::is_web_lookup(n)
                || crate::gate::is_look(n) =>
            {
                Self::Looked
            }
            _ => Self::Worked,
        }
    }
}

/// A read of tasks, with `arguments` and output `text`, that found one still
/// running. A joined read heads each task's part with its id.
pub(crate) fn still_running(arguments: &str, text: &str) -> bool {
    let args: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    match crate::tools::control::task_ids(&args).as_slice() {
        [_] => text.starts_with(RUNNING),
        ids => ids.iter().any(|id| {
            let head = format!("{id}:\n{RUNNING}");
            text.starts_with(&head) || text.contains(&format!("\n\n{head}"))
        }),
    }
}

/// A read of tasks in which one is still running, and that waited
/// [`WAIT_FLOOR_MS`] or more or brought back new output.
fn waited(arguments: &str, text: &str) -> bool {
    let timeout_ms = serde_json::from_str::<serde_json::Value>(arguments)
        .unwrap_or_default()
        .get("timeout_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    still_running(arguments, text) && (timeout_ms >= WAIT_FLOOR_MS || text.contains("\noutput:\n"))
}

/// A shell command that clearly changes files is a change, a read-only one a
/// look, and any other (a test or build run, an interpreter) work.
fn shell(arguments: &str) -> Did {
    let args: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
    let command = args
        .get("command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if crate::file_checkpoint::changes_files(command) {
        Did::Changed
    } else if crate::perm::shell_is_readonly(command) {
        Did::Looked
    } else {
        Did::Worked
    }
}

/// What the run loop does after a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Go,
    Redirect(&'static str),
    Stop,
}

/// Steps since the run last did new work.
#[derive(Debug, Default)]
pub struct Stall {
    idle: u32,
    redirected: bool,
    /// Every look's output so far, hashed.
    seen: HashSet<u64>,
    /// This step did new work.
    worked: bool,
    /// This step's calls that waited on a task still running.
    waits: usize,
    /// One of them brought back something not seen before.
    news: bool,
    /// Wait-only steps in a row that brought nothing new.
    quiet: u32,
    /// This step's calls that were turned back with a known alternative.
    redirected_calls: usize,
    /// Steps in a row of nothing but such refusals.
    redirected_steps: u32,
    /// Alternative keys seen on this step's redirected refusals.
    step_redirect_keys: Vec<String>,
    /// Last step's redirect alternative key and how many consecutive steps
    /// repeated that exact same alternative.
    last_redirect_key: Option<String>,
    same_redirect_streak: u32,
    compactions: u32,
}

impl Stall {
    /// One call of the step ran and did `did`, with `output`.
    pub fn note(&mut self, did: Did, output: &ToolOutput) {
        match did {
            Did::Nothing => {}
            Did::Waited => {
                self.waits += 1;
                self.news |= self.seen.insert(hash(output));
            }
            Did::Looked => self.worked |= self.seen.insert(hash(output)),
            Did::Worked | Did::Changed => self.worked = true,
        }
    }

    /// A call of the step was turned back and the refusal named another route
    /// (a code-only tool in Chat, a command outside the user's PC, a tool the
    /// job does not offer). The model is redirected, not stalled.
    #[cfg(test)]
    pub fn note_redirected(&mut self) {
        self.redirected_calls += 1;
    }

    /// Tag a redirected refusal with its alternative key (e.g. tool name or
    /// refusal class). Repeating the exact same alternative
    /// [`SAME_REDIRECT_ESCALATE`] steps in a row brings the redirect note
    /// early, without counting toward the stop.
    pub fn note_redirected_for(&mut self, alternative_key: &str) {
        self.redirected_calls += 1;
        let key = alternative_key.trim();
        if !key.is_empty() {
            self.step_redirect_keys.push(key.to_string());
        }
    }

    /// True when the last step hit [`SAME_REDIRECT_ESCALATE`] consecutive
    /// repeats of the same redirect alternative.
    #[cfg(test)]
    pub fn repeated_same_redirect(&self) -> bool {
        self.same_redirect_streak >= SAME_REDIRECT_ESCALATE
    }

    /// The step's `calls` all ended, refused ones too.
    pub fn after_step(&mut self, calls: usize) -> Verdict {
        let worked = std::mem::take(&mut self.worked);
        let redirected = std::mem::take(&mut self.redirected_calls);
        let step_keys = std::mem::take(&mut self.step_redirect_keys);
        let waits = std::mem::take(&mut self.waits);
        let news = std::mem::take(&mut self.news);
        if worked {
            self.idle = 0;
            self.redirected = false;
            self.quiet = 0;
            self.redirected_steps = 0;
            self.last_redirect_key = None;
            self.same_redirect_streak = 0;
            return Verdict::Go;
        }
        if redirected > 0 && redirected >= calls {
            self.redirected_steps = self.redirected_steps.saturating_add(1);
            let same_alt_escalate =
                if !step_keys.is_empty() && step_keys.iter().all(|k| k == &step_keys[0]) {
                    let key = &step_keys[0];
                    if self.last_redirect_key.as_deref() == Some(key.as_str()) {
                        self.same_redirect_streak = self.same_redirect_streak.saturating_add(1);
                    } else {
                        self.last_redirect_key = Some(key.clone());
                        self.same_redirect_streak = 1;
                    }
                    self.same_redirect_streak >= SAME_REDIRECT_ESCALATE
                } else {
                    self.last_redirect_key = None;
                    self.same_redirect_streak = 0;
                    false
                };
            if same_alt_escalate && !self.redirected {
                self.redirected = true;
                return Verdict::Redirect(REDIRECT_NOTE);
            }
            if self.redirected_steps <= REDIRECT_REFUSALS {
                return Verdict::Go;
            }
        } else {
            self.last_redirect_key = None;
            self.same_redirect_streak = 0;
        }
        // A step that only waited leaves the count as it was, until such
        // steps have brought nothing new for long.
        if waits > 0 && waits >= calls {
            self.quiet = if news {
                0
            } else {
                self.quiet.saturating_add(1)
            };
            if self.quiet <= QUIET_WAITS {
                return Verdict::Go;
            }
        }
        self.idle = self.idle.saturating_add(1);
        if self.idle >= STOP_AFTER {
            return Verdict::Stop;
        }
        if self.idle >= REDIRECT_AFTER && !self.redirected {
            self.redirected = true;
            return Verdict::Redirect(REDIRECT_NOTE);
        }
        Verdict::Go
    }

    /// The history was compacted: a look at something seen before the
    /// summary brings it back, so it is new again.
    pub fn forget_seen(&mut self) {
        self.seen.clear();
        self.compactions += 1;
    }

    /// How often [`Self::forget_seen`] ran.
    pub fn compactions(&self) -> u32 {
        self.compactions
    }
}

/// What a call acted on, for the failure ledger: a path tool's path, a shell
/// command, otherwise the whole argument string.
fn failure_target(tool: &str, args: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(args).unwrap_or_default();
    crate::tools::tool_path_arg(tool, &value)
        .or_else(|| crate::tools::shell::command_with_dir(&value))
        .unwrap_or_else(|| args.trim().to_string())
        .trim()
        .to_string()
}

/// Identical calls in a row before triggering recovery.
pub const SAME_CALL_STALL: u32 = 3;
/// Failures of one call target the same way (no success on it between)
/// before triggering recovery.
pub const SAME_ERROR_STALL: u32 = 2;
/// Rounds with open todos and zero completed progress before triggering recovery.
pub const NO_TODO_PROGRESS_ROUNDS: u32 = 6;

/// Ordered 5-step stall recovery ladder (no silent "stop just to be safe").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryStep {
    RetryWithHint(String),
    SwitchTool(String),
    ReplanStep(String),
    EscalateOnline(String),
    Blocked(String),
}

impl RecoveryStep {
    /// Human/model-readable guidance message for this rung.
    pub fn message(&self) -> &str {
        match self {
            Self::RetryWithHint(m)
            | Self::SwitchTool(m)
            | Self::ReplanStep(m)
            | Self::EscalateOnline(m)
            | Self::Blocked(m) => m.as_str(),
        }
    }
}

/// Unified tracker across repeated calls, repeated errors, tool timeouts, and flat todos.
/// Waits (`Did::Waited`) are neutral and never advance stall counters.
#[derive(Debug, Default)]
pub struct StallTracker {
    last_call_key: Option<String>,
    same_call_count: u32,
    /// Failure ledger: (tool, target) to how the last failure went and how
    /// many times it failed that way with no success on it between. A prose
    /// failure (no kind) uses an empty target.
    failures: HashMap<(String, String), (String, u32)>,
    last_todo_completed: usize,
    rounds_without_todo_progress: u32,
    /// What successful calls brought back since the last compaction, hashed.
    seen_work: HashSet<u64>,
    seen_compactions: u32,
    /// This round's successful calls, hashed, and whether it waited.
    round_work: Vec<u64>,
    round_waited: bool,
    ladder_rung: u8,
    pending_hint: Option<String>,
    last_cause: String,
}

impl StallTracker {
    pub fn rung(&self) -> u8 {
        self.ladder_rung
    }

    pub fn take_pending_hint(&mut self) -> Option<String> {
        self.pending_hint.take()
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn advance(&mut self, cause: &str, min_rung: u8) -> RecoveryStep {
        let next = self.ladder_rung.saturating_add(1).max(min_rung).min(5);
        self.ladder_rung = next;
        self.last_cause = cause.to_string();
        let step = match next {
            1 => RecoveryStep::RetryWithHint(format!(
                "Stall recovery (1/5 retry with hint): {cause}. Adjust parameters or arguments instead of repeating the same call."
            )),
            2 => RecoveryStep::SwitchTool(format!(
                "Stall recovery (2/5 switch tool): {cause}. Switch to an equivalent built-in or connector tool rather than retrying the same path."
            )),
            3 => RecoveryStep::ReplanStep(format!(
                "Stall recovery (3/5 replan): {cause}. Replan this step with a smaller, concrete sub-goal and update todo_write."
            )),
            4 => RecoveryStep::EscalateOnline(format!(
                "Stall recovery (4/5 escalate online): {cause}. Escalate to a stronger online route before giving up."
            )),
            _ => RecoveryStep::Blocked(format!(
                "Blocked after 5 recovery attempts: {cause}. Tell the user exactly what is blocked and what is needed to continue."
            )),
        };
        if !matches!(step, RecoveryStep::Blocked(_)) {
            self.pending_hint = Some(step.message().to_string());
        }
        step
    }

    /// Step 4 found a stronger route: the rest of the turn runs on `model`.
    pub fn escalated_to(&mut self, model: &str) -> RecoveryStep {
        let step = RecoveryStep::EscalateOnline(format!(
            "Stall recovery (4/5 escalate): {}. Switched to the stronger route `{model}` for the rest of this turn.",
            self.last_cause
        ));
        self.pending_hint = Some(step.message().to_string());
        step
    }

    /// Step 4 found nothing stronger than `current`, so it goes straight to step 5.
    pub fn no_stronger_route(&mut self, current: &str) -> RecoveryStep {
        self.ladder_rung = 5;
        self.pending_hint = None;
        RecoveryStep::Blocked(format!(
            "Blocked after stall recovery: {}. No stronger route than `{current}` is available here, so step 4 was skipped. Tell the user exactly what is blocked and what is needed to continue.",
            self.last_cause
        ))
    }

    /// Move up one rung for a stall the run loop saw outside the tracker, such
    /// as project chat's failure streak or idle clock.
    pub fn note_external(&mut self, cause: &str) -> RecoveryStep {
        self.advance(cause, 1)
    }

    /// Observe a single completed/failed call.
    pub fn note_call(
        &mut self,
        tool: &str,
        args: &str,
        did: Did,
        output: &ToolOutput,
    ) -> Option<RecoveryStep> {
        if did == Did::Waited {
            self.round_waited = true;
        }
        if did == Did::Waited || (tool == TASK_READ && still_running(args, &output.text)) {
            return None;
        }
        if !output.failed {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            hash(output).hash(&mut h);
            match did {
                Did::Looked => self.round_work.push(h.finish()),
                Did::Worked | Did::Changed => {
                    (tool.trim(), args.trim()).hash(&mut h);
                    self.round_work.push(h.finish());
                }
                Did::Nothing | Did::Waited => {}
            }
        }
        let timed_out = output.failed && {
            let low = output.text.to_ascii_lowercase();
            low.contains("timed out") || low.contains("timeout")
        };

        let call_key = format!("{}::{}", tool.trim(), args.trim());
        if self.last_call_key.as_deref() == Some(&call_key) {
            self.same_call_count = self.same_call_count.saturating_add(1);
        } else {
            self.last_call_key = Some(call_key);
            self.same_call_count = 1;
        }

        if timed_out {
            return Some(self.advance(&format!("tool `{tool}` timed out"), 2));
        }

        if self.same_call_count >= SAME_CALL_STALL {
            return Some(self.advance(
                &format!(
                    "tool `{tool}` repeated {} times with identical arguments",
                    self.same_call_count
                ),
                1,
            ));
        }

        let target = failure_target(tool, args);
        if output.failed {
            // A transient fault already had its one backed-off retry; it says
            // nothing about the route.
            if output
                .error_kind
                .is_some_and(crate::tools::ToolErrorKind::is_transient)
            {
                return None;
            }
            // A kind's first line is the same generic hint for every target,
            // so a kinded failure is keyed by its target; a prose failure's
            // first line usually names what failed, so it is keyed by that.
            let (how, key_target) = match output.error_kind {
                Some(kind) => (kind.as_str().to_string(), target.clone()),
                None => (
                    output
                        .text
                        .lines()
                        .next()
                        .unwrap_or("error")
                        .trim()
                        .to_string(),
                    String::new(),
                ),
            };
            let entry = self
                .failures
                .entry((tool.trim().to_string(), key_target))
                .or_insert_with(|| (how.clone(), 0));
            if entry.0 != how {
                *entry = (how.clone(), 0);
            }
            entry.1 = entry.1.saturating_add(1);
            if entry.1 < SAME_ERROR_STALL {
                return None;
            }
            return Some(match output.recovery_hint.as_deref() {
                // A known kind is deterministic: the same route fails the
                // same way, so the model is sent to another one at once.
                Some(hint) => self.advance(
                    &format!(
                        "tool `{tool}` failed twice on `{target}` with [{how}]. {hint} Take a \
                         different route instead of retrying it"
                    ),
                    2,
                ),
                None => self.advance(&format!("tool `{tool}` failed twice with `{how}`"), 1),
            });
        }

        self.failures.remove(&(tool.trim().to_string(), target));
        self.failures
            .remove(&(tool.trim().to_string(), String::new()));
        if matches!(did, Did::Changed | Did::Worked) {
            self.ladder_rung = 0;
            self.pending_hint = None;
        }
        None
    }

    /// [`Self::note_call`] for one call of a parallel batch, with `recovery` shared
    /// by the whole batch. Every outcome is recorded, but the ladder moves one rung
    /// at most: the model wrote these calls together, before it saw any hint.
    pub fn note_batched_call(
        &mut self,
        tool: &str,
        args: &str,
        did: Did,
        output: &ToolOutput,
        recovery: &mut Option<RecoveryStep>,
    ) {
        let rung = self.ladder_rung;
        let hint = self.pending_hint.clone();
        let cause = self.last_cause.clone();
        let step = self.note_call(tool, args, did, output);
        if recovery.is_none() {
            *recovery = step;
        } else if step.is_some() {
            self.ladder_rung = rung;
            self.pending_hint = hint;
            self.last_cause = cause;
        }
    }

    /// [`Self::note_round_todos`] for a project chat, where one todo can take
    /// many rounds. A round with new work starts the count over: a read that
    /// brought back something unseen, a change or run not made before with
    /// the same result, or a wait on a running task. Only other rounds count.
    /// `compactions` ([`Stall::compactions`]) moving on makes old work new.
    pub fn note_working_round_todos(
        &mut self,
        compactions: u32,
        open_todos: usize,
        completed_todos: usize,
    ) -> Option<RecoveryStep> {
        if compactions != self.seen_compactions {
            self.seen_compactions = compactions;
            self.seen_work.clear();
        }
        let mut worked = std::mem::take(&mut self.round_waited);
        for work in self.round_work.drain(..) {
            worked |= self.seen_work.insert(work);
        }
        if worked {
            self.rounds_without_todo_progress = 0;
            if completed_todos <= self.last_todo_completed {
                self.last_todo_completed = completed_todos;
                return None;
            }
        }
        self.note_round_todos(open_todos, completed_todos)
    }

    /// Observe round-end todo counts. Only advances when open todos exist with zero completions.
    pub fn note_round_todos(
        &mut self,
        open_todos: usize,
        completed_todos: usize,
    ) -> Option<RecoveryStep> {
        if completed_todos > self.last_todo_completed {
            self.last_todo_completed = completed_todos;
            self.rounds_without_todo_progress = 0;
            self.ladder_rung = 0;
            self.pending_hint = None;
            return None;
        }
        if completed_todos < self.last_todo_completed {
            self.last_todo_completed = completed_todos;
        }
        if open_todos == 0 {
            self.rounds_without_todo_progress = 0;
            return None;
        }
        self.rounds_without_todo_progress = self.rounds_without_todo_progress.saturating_add(1);
        if self.rounds_without_todo_progress >= NO_TODO_PROGRESS_ROUNDS {
            self.rounds_without_todo_progress = 0;
            return Some(self.advance(
                &format!(
                    "{NO_TODO_PROGRESS_ROUNDS} rounds with {open_todos} open todo(s) and no completed progress"
                ),
                1,
            ));
        }
        None
    }
}

/// A look's text and any image: a screenshot's text never changes, its image does.
fn hash(output: &ToolOutput) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    output.text.hash(&mut h);
    output.image_data_url.hash(&mut h);
    h.finish()
}

#[cfg(test)]
#[path = "stall_work_tests.rs"]
mod work_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// One step whose calls did `dids`, each with output `text`.
    fn step(stall: &mut Stall, dids: &[Did], text: &str) -> Verdict {
        for did in dids {
            stall.note(*did, &ToolOutput::ok(text));
        }
        stall.after_step(dids.len())
    }

    #[test]
    fn work_resets_the_count_and_idle_steps_redirect_then_stop() {
        let mut stall = Stall::default();
        // Steady work never trips anything, however long the run.
        for _ in 0..500 {
            assert_eq!(step(&mut stall, &[Did::Worked], "x"), Verdict::Go);
        }
        // Five idle steps: still going.
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[], ""), Verdict::Go);
        }
        // The sixth gets the one redirect, the next five go on quietly.
        assert_eq!(step(&mut stall, &[], ""), Verdict::Redirect(REDIRECT_NOTE));
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[], ""), Verdict::Go);
        }
        // The twelfth idle step stops the run.
        assert_eq!(step(&mut stall, &[], ""), Verdict::Stop);
    }

    #[test]
    fn new_work_after_a_redirect_earns_a_fresh_redirect() {
        let mut stall = Stall::default();
        for _ in 0..5 {
            step(&mut stall, &[Did::Nothing], "");
        }
        assert_eq!(
            step(&mut stall, &[Did::Nothing], ""),
            Verdict::Redirect(REDIRECT_NOTE)
        );
        assert_eq!(step(&mut stall, &[Did::Worked], "x"), Verdict::Go);
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[Did::Nothing], ""), Verdict::Go);
        }
        assert_eq!(
            step(&mut stall, &[Did::Nothing], ""),
            Verdict::Redirect(REDIRECT_NOTE)
        );
    }

    #[test]
    fn a_refusal_with_a_known_alternative_never_counts_toward_the_stop() {
        let mut stall = Stall::default();
        for _ in 0..(STOP_AFTER * 2) {
            stall.note_redirected();
            assert_eq!(stall.after_step(1), Verdict::Go);
        }
        // The count of idle steps was never touched: the first idle step is
        // still the first, and the redirect still comes at the sixth.
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[], ""), Verdict::Go);
        }
        assert_eq!(step(&mut stall, &[], ""), Verdict::Redirect(REDIRECT_NOTE));
    }

    #[test]
    fn a_redirected_refusal_beside_a_failed_call_is_still_idle() {
        let mut stall = Stall::default();
        for _ in 0..5 {
            stall.note_redirected();
            assert_eq!(stall.after_step(2), Verdict::Go);
        }
        stall.note_redirected();
        assert_eq!(stall.after_step(2), Verdict::Redirect(REDIRECT_NOTE));
    }

    #[test]
    fn redirected_refusals_that_never_change_route_end_at_their_own_bound() {
        let mut stall = Stall::default();
        for _ in 0..REDIRECT_REFUSALS {
            stall.note_redirected();
            assert_eq!(stall.after_step(1), Verdict::Go);
        }
        let mut verdicts = Vec::new();
        for _ in 0..STOP_AFTER {
            stall.note_redirected();
            verdicts.push(stall.after_step(1));
        }
        assert_eq!(verdicts.first(), Some(&Verdict::Go));
        assert_eq!(verdicts.last(), Some(&Verdict::Stop));
    }

    #[test]
    fn repeated_same_alternative_redirects_escalate_early() {
        let mut stall = Stall::default();
        for _ in 0..(SAME_REDIRECT_ESCALATE - 1) {
            stall.note_redirected_for("scope:repo_map");
            assert_eq!(stall.after_step(1), Verdict::Go);
            assert!(!stall.repeated_same_redirect());
        }
        stall.note_redirected_for("scope:repo_map");
        assert_eq!(stall.after_step(1), Verdict::Redirect(REDIRECT_NOTE));
        assert!(stall.repeated_same_redirect());

        // Switching to a different alternative resets the same-alternative streak.
        stall.note_redirected_for("scope:lsp");
        assert_eq!(stall.after_step(1), Verdict::Go);
        assert!(!stall.repeated_same_redirect());
    }

    #[test]
    fn the_same_redirect_over_and_over_gets_one_early_note_and_the_usual_bound() {
        let mut stall = Stall::default();
        let verdicts: Vec<Verdict> = (0..60)
            .map(|_| {
                stall.note_redirected_for("repeat:read_file");
                stall.after_step(1)
            })
            .collect();
        let at = |want: Verdict| -> Vec<usize> {
            (1..=60).filter(|n| verdicts[n - 1] == want).collect()
        };
        assert_eq!(at(Verdict::Redirect(REDIRECT_NOTE)), [3]);
        assert_eq!(at(Verdict::Stop), [60]);
    }

    #[test]
    fn the_redirect_note_keeps_going_except_at_the_hard_limits() {
        assert!(!REDIRECT_NOTE.contains("say exactly what you need and stop"));
        assert!(REDIRECT_NOTE.contains(
            "Keep going: only a step that needs the user's approval for money, sending, \
deleting or credentials ends with saying exactly what you need and stopping."
        ));
    }

    #[test]
    fn a_look_is_work_only_when_it_brings_back_something_new() {
        let mut stall = Stall::default();
        assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        }
        assert_eq!(
            step(&mut stall, &[Did::Looked], "a"),
            Verdict::Redirect(REDIRECT_NOTE)
        );
        assert_eq!(step(&mut stall, &[Did::Looked], "b"), Verdict::Go);
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[Did::Looked], "b"), Verdict::Go);
        }
        assert_eq!(
            step(&mut stall, &[Did::Looked], "b"),
            Verdict::Redirect(REDIRECT_NOTE)
        );
    }

    #[test]
    fn a_new_image_is_a_new_look() {
        let mut stall = Stall::default();
        let shot = |image: &str| ToolOutput {
            text: "geom".into(),
            image_data_url: Some(image.into()),
            failed: false,
            mcp_app: None,
            ..Default::default()
        };
        stall.note(Did::Looked, &shot("data:image/png;base64,QQ=="));
        assert_eq!(stall.after_step(1), Verdict::Go);
        for _ in 0..5 {
            stall.note(Did::Looked, &shot("data:image/png;base64,QQ=="));
            assert_eq!(stall.after_step(1), Verdict::Go);
        }
        stall.note(Did::Looked, &shot("data:image/png;base64,Qg=="));
        assert_eq!(stall.after_step(1), Verdict::Go, "the screen changed");
    }

    #[test]
    fn a_wait_neither_resets_nor_adds_to_the_count() {
        let mut stall = Stall::default();
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[], ""), Verdict::Go);
        }
        for _ in 0..20 {
            assert_eq!(
                step(&mut stall, &[Did::Waited], "status: running"),
                Verdict::Go
            );
        }
        assert_eq!(step(&mut stall, &[], ""), Verdict::Redirect(REDIRECT_NOTE));
    }

    #[test]
    fn waits_that_bring_nothing_new_count_as_idle_after_a_long_quiet() {
        let mut stall = Stall::default();
        let wait = |stall: &mut Stall, text: &str| {
            stall.note(Did::Waited, &ToolOutput::ok(text));
            stall.after_step(1)
        };
        // The first wait brings something new, then QUIET_WAITS bring nothing.
        for _ in 0..=QUIET_WAITS {
            assert_eq!(wait(&mut stall, "status: running"), Verdict::Go);
        }
        // From there each is idle: the sixth redirects, the twelfth stops.
        for _ in 0..5 {
            assert_eq!(wait(&mut stall, "status: running"), Verdict::Go);
        }
        assert_eq!(
            wait(&mut stall, "status: running"),
            Verdict::Redirect(REDIRECT_NOTE)
        );
        // New output starts the quiet over, but not the idle count.
        assert_eq!(
            wait(&mut stall, "status: running\noutput:\nstep 1"),
            Verdict::Go
        );
        for _ in 0..QUIET_WAITS {
            assert_eq!(wait(&mut stall, "status: running"), Verdict::Go);
        }
        for _ in 0..5 {
            assert_eq!(wait(&mut stall, "status: running"), Verdict::Go);
        }
        assert_eq!(wait(&mut stall, "status: running"), Verdict::Stop);
    }

    #[test]
    fn a_wait_beside_calls_that_did_nothing_new_is_idle() {
        let mut stall = Stall::default();
        assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        // A step is left alone only when all it did was wait.
        for _ in 0..5 {
            assert_eq!(
                step(&mut stall, &[Did::Nothing, Did::Waited], "a"),
                Verdict::Go
            );
        }
        assert_eq!(
            step(&mut stall, &[Did::Looked, Did::Waited], "a"),
            Verdict::Redirect(REDIRECT_NOTE)
        );
        for _ in 0..5 {
            assert_eq!(
                step(&mut stall, &[Did::Nothing, Did::Waited], "a"),
                Verdict::Go
            );
        }
        assert_eq!(
            step(&mut stall, &[Did::Nothing, Did::Waited], "a"),
            Verdict::Stop
        );
    }

    #[test]
    fn a_wait_is_one_only_while_a_task_runs_and_it_waited_or_brought_output() {
        let wait = |args: &str, text: &str| {
            Did::of(
                "get_command_or_subagent_output",
                args,
                &ToolOutput::ok(text),
            )
        };
        let both = "s1:\nstatus: running\n\ns2:\nstatus: running";
        let joined = r#"{"task_id":"s1,s2","timeout_ms":5000}"#;
        assert_eq!(wait(joined, both), Did::Waited);
        assert_eq!(
            wait(
                r#"{"task_id":"s1, s2","timeout_ms":5000}"#,
                "s1:\nstatus: exited\nexit_code: 0\n\ns2:\nstatus: running"
            ),
            Did::Waited
        );
        assert_eq!(
            wait(
                joined,
                "s1:\nstatus: exited\nexit_code: 0\n\ns2:\nstatus: killed"
            ),
            Did::Looked
        );
        assert_eq!(
            wait(r#"{"task_id":"s1","timeout_ms":3000}"#, "status: running"),
            Did::Waited
        );
        // A snapshot that waited no time and found nothing new is a look.
        assert_eq!(wait(r#"{"task_id":"s1"}"#, "status: running"), Did::Looked);
        assert_eq!(
            wait(r#"{"task_id":"s1","timeout_ms":0}"#, "status: running"),
            Did::Looked
        );
        assert_eq!(
            wait(r#"{"task_id":"s1","timeout_ms":1}"#, "status: running"),
            Did::Looked
        );
        assert_eq!(wait(r#"{"task_id":"s1,s2"}"#, both), Did::Looked);
        assert_eq!(
            wait(r#"{"task_id":"s1"}"#, "status: running\noutput:\nbuilding"),
            Did::Waited
        );
    }

    #[test]
    fn a_look_after_a_compaction_is_new_again() {
        let mut stall = Stall::default();
        assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        }
        stall.forget_seen();
        // The sixth idle step would redirect; the re-read is new work.
        assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        for _ in 0..5 {
            assert_eq!(step(&mut stall, &[Did::Looked], "a"), Verdict::Go);
        }
        assert_eq!(
            step(&mut stall, &[Did::Looked], "a"),
            Verdict::Redirect(REDIRECT_NOTE)
        );
    }

    #[test]
    fn a_check_or_a_change_is_work_even_with_the_same_output() {
        for did in [Did::Worked, Did::Changed] {
            let mut stall = Stall::default();
            for _ in 0..30 {
                assert_eq!(step(&mut stall, &[did], "exit 0"), Verdict::Go, "{did:?}");
            }
        }
    }

    #[test]
    fn did_of_names_each_kind() {
        let ok = ToolOutput::ok("ok");
        let shell = |cmd: &str| {
            Did::of(
                "run_terminal_command",
                &serde_json::json!({ "command": cmd }).to_string(),
                &ok,
            )
        };
        let write = r#"{"path":"a.rs","content":"x"}"#;
        assert_eq!(Did::of("write", write, &ok), Did::Changed);
        assert_eq!(
            Did::of("write", write, &ToolOutput::err("denied")),
            Did::Nothing
        );
        assert_eq!(Did::of("todo_write", "{}", &ok), Did::Nothing);
        assert_eq!(Did::of("report_findings", "{}", &ok), Did::Nothing);
        assert_eq!(
            Did::of("merge_subagent_work", r#"{"work":"s1"}"#, &ok),
            Did::Changed
        );
        assert_eq!(Did::of("spawn_subagent", "{}", &ok), Did::Changed);
        let wait = r#"{"task_id":"s1"}"#;
        assert_eq!(
            Did::of(
                "get_command_or_subagent_output",
                wait,
                &ToolOutput::ok("status: running\noutput:\nbuilding")
            ),
            Did::Waited
        );
        assert_eq!(
            Did::of(
                "get_command_or_subagent_output",
                wait,
                &ToolOutput::ok("status: exited\nexit_code: 0")
            ),
            Did::Looked
        );
        assert_eq!(
            Did::of("read_file", r#"{"target_file":"a.rs"}"#, &ok),
            Did::Looked
        );
        assert_eq!(Did::of("web_search", r#"{"query":"x"}"#, &ok), Did::Looked);
        assert_eq!(Did::of("screenshot", "{}", &ok), Did::Looked);
        assert_eq!(Did::of("click", "{}", &ok), Did::Changed);
        assert_eq!(shell("sed -i s/a/b/ a.rs"), Did::Changed);
        assert_eq!(shell("echo v1 > a.txt"), Did::Changed);
        assert_eq!(shell("Set-Content a.txt v1"), Did::Changed);
        assert_eq!(shell("git status"), Did::Looked);
        assert_eq!(shell("cargo test"), Did::Worked);
        assert_eq!(shell("cargo test 2>&1 | tail -5"), Did::Worked);
        assert_eq!(shell("python -m pytest"), Did::Worked);
        assert_eq!(
            Did::of("image_generate", r#"{"prompt":"x"}"#, &ok),
            Did::Worked
        );
    }

    #[test]
    fn repeated_call_3_times_walks_recovery_ladder_1_through_5_blocked() {
        let mut tracker = StallTracker::default();
        let out = ToolOutput::ok("same output");
        assert!(tracker
            .note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out)
            .is_none());
        assert!(tracker
            .note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out)
            .is_none());

        assert!(matches!(
            tracker.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out),
            Some(RecoveryStep::RetryWithHint(_))
        ));
        assert!(matches!(
            tracker.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out),
            Some(RecoveryStep::SwitchTool(_))
        ));
        assert!(matches!(
            tracker.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out),
            Some(RecoveryStep::ReplanStep(_))
        ));
        assert!(matches!(
            tracker.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out),
            Some(RecoveryStep::EscalateOnline(_))
        ));
        assert!(matches!(
            tracker.note_call("read_file", r#"{"p":"a"}"#, Did::Looked, &out),
            Some(RecoveryStep::Blocked(msg)) if msg.contains("read_file")
        ));
        assert_eq!(tracker.rung(), 5);
    }

    #[test]
    fn repeated_error_twice_and_tool_timeout_trigger_recovery_ladder() {
        let mut tracker = StallTracker::default();
        let err = ToolOutput::err("connection refused");
        assert!(tracker
            .note_call("web_fetch", r#"{"url":"http://x"}"#, Did::Nothing, &err)
            .is_none());
        assert!(matches!(
            tracker.note_call("web_fetch", r#"{"url":"http://y"}"#, Did::Nothing, &err),
            Some(RecoveryStep::RetryWithHint(_))
        ));

        let mut timeout_tracker = StallTracker::default();
        let to = ToolOutput::err("command timed out after 120s");
        assert!(matches!(
            timeout_tracker.note_call("run_terminal_command", r#"{"cmd":"x"}"#, Did::Nothing, &to),
            Some(RecoveryStep::SwitchTool(_))
        ));
    }

    fn not_found(path: &str) -> ToolOutput {
        crate::tools::ToolOutput::err_kind(
            format!("no such file: {path}"),
            crate::tools::ToolErrorKind::NotFound,
            "Check the path with list_dir.",
        )
    }

    #[test]
    fn a_target_failing_the_same_way_twice_gets_its_hint_and_a_new_route() {
        let mut tracker = StallTracker::default();
        let miss = r#"{"target_file":"src/gone.rs"}"#;
        assert!(tracker
            .note_call("read_file", miss, Did::Nothing, &not_found("src/gone.rs"))
            .is_none());
        // Other work in between does not hide the repeat.
        let _ = tracker.note_call(
            "read_file",
            r#"{"target_file":"src/lib.rs"}"#,
            Did::Looked,
            &ToolOutput::ok("fn main() {}"),
        );
        let step = tracker
            .note_call("read_file", miss, Did::Nothing, &not_found("src/gone.rs"))
            .expect("second identical failure triggers recovery");
        assert!(matches!(step, RecoveryStep::SwitchTool(_)), "{step:?}");
        assert_eq!(
            step.message(),
            "Stall recovery (2/5 switch tool): tool `read_file` failed twice on `src/gone.rs` \
             with [not_found]. Check the path with list_dir. Take a different route instead of \
             retrying it. Switch to an equivalent built-in or connector tool rather than \
             retrying the same path."
        );
        assert_eq!(tracker.take_pending_hint().as_deref(), Some(step.message()));
    }

    #[test]
    fn different_targets_failing_the_same_kind_do_not_trigger() {
        let mut tracker = StallTracker::default();
        for path in ["a.rs", "b.rs", "c.rs"] {
            let args = format!(r#"{{"target_file":"{path}"}}"#);
            assert!(tracker
                .note_call("read_file", &args, Did::Nothing, &not_found(path))
                .is_none());
        }
        assert_eq!(tracker.rung(), 0);
    }

    #[test]
    fn a_transient_failure_never_counts_toward_the_ledger() {
        let mut tracker = StallTracker::default();
        let flaky = crate::tools::ToolOutput::err_kind(
            "connection reset",
            crate::tools::ToolErrorKind::Transient,
            "Wait briefly and retry once.",
        );
        for _ in 0..2 {
            assert!(tracker
                .note_call("web_fetch", r#"{"url":"https://a"}"#, Did::Nothing, &flaky)
                .is_none());
        }
    }

    #[test]
    fn a_success_on_the_target_clears_its_failures() {
        let mut tracker = StallTracker::default();
        let miss = r#"{"target_file":"src/new.rs"}"#;
        let _ = tracker.note_call("read_file", miss, Did::Nothing, &not_found("src/new.rs"));
        // The same file read another way succeeds: its target is clear.
        let _ = tracker.note_call(
            "read_file",
            r#"{"target_file":"src/new.rs","offset":1}"#,
            Did::Looked,
            &ToolOutput::ok("made it"),
        );
        assert!(tracker
            .note_call("read_file", miss, Did::Nothing, &not_found("src/new.rs"))
            .is_none());
    }

    #[test]
    fn waits_are_neutral_and_todo_progress_resets_rounds_counter() {
        let mut tracker = StallTracker::default();
        let wait_out = ToolOutput::ok("status: running");
        for _ in 0..10 {
            assert!(tracker
                .note_call(TASK_READ, r#"{"id":"b1"}"#, Did::Waited, &wait_out)
                .is_none());
        }
        assert_eq!(tracker.rung(), 0);

        for _ in 0..5 {
            assert!(tracker.note_round_todos(2, 0).is_none());
        }
        assert!(matches!(
            tracker.note_round_todos(2, 0),
            Some(RecoveryStep::RetryWithHint(_))
        ));
        assert!(tracker.note_round_todos(1, 1).is_none());
        assert_eq!(tracker.rung(), 0);
    }

    #[test]
    fn still_running_task_polls_stay_with_idle_stall_guard() {
        let mut tracker = StallTracker::default();
        let running = ToolOutput::ok("status: running");
        let bare = r#"{"task_id":"b1"}"#;
        let quick = r#"{"task_id":"b1","timeout_ms":1}"#;
        for _ in 0..10 {
            assert!(tracker
                .note_call(TASK_READ, bare, Did::Looked, &running)
                .is_none());
            assert!(tracker
                .note_call(TASK_READ, quick, Did::Looked, &running)
                .is_none());
        }
        assert_eq!(tracker.rung(), 0);
    }

    #[test]
    fn todo_reset_lowers_high_water_mark_so_new_completions_reset_stalls() {
        let mut tracker = StallTracker::default();
        assert!(tracker.note_round_todos(0, 3).is_none());
        // Todo list replaced with a smaller set having 0 completed.
        assert!(tracker.note_round_todos(2, 0).is_none());
        // Completing 1 todo in the fresh list still counts as progress.
        assert!(tracker.note_round_todos(1, 1).is_none());
        for _ in 0..(NO_TODO_PROGRESS_ROUNDS - 1) {
            assert!(tracker.note_round_todos(1, 1).is_none());
        }
        assert!(matches!(
            tracker.note_round_todos(1, 1),
            Some(RecoveryStep::RetryWithHint(_))
        ));
    }

    #[test]
    fn external_stalls_climb_the_ladder_and_hint_before_blocking() {
        let mut tracker = StallTracker::default();
        let first = tracker.note_external("no progress for 15 min at read_file");
        assert_eq!(
            first,
            RecoveryStep::RetryWithHint(
                "Stall recovery (1/5 retry with hint): no progress for 15 min at read_file. Adjust parameters or arguments instead of repeating the same call.".into()
            )
        );
        assert_eq!(tracker.rung(), 1);
        assert_eq!(
            tracker.take_pending_hint().as_deref(),
            Some(first.message())
        );
        for expected in 2..=4u8 {
            tracker.note_external("again");
            assert_eq!(tracker.rung(), expected);
        }
        assert!(matches!(
            tracker.note_external("again"),
            RecoveryStep::Blocked(msg) if msg.starts_with("Blocked after 5 recovery attempts: again.")
        ));
    }
}
