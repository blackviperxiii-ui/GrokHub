//! Edit-lint-test-fix verification loop before a coding turn reports done
//! (Order 24 + Order 0.13).
//!
//! When a root coding turn modifies source files and tries to finish without a
//! passing test or check run covering its latest edits, the runner first runs
//! the detected workspace lint ([`detect_lint`]: clippy, eslint, or ruff) when
//! one exists, then the checks that cover the edited files
//! ([`plan_edit_checks`]) through the shell tool. Failures feed back into the
//! conversation so the model can fix them: [`MAX_LINT_ATTEMPTS`] times for
//! lint, which then stops holding up the tests, and [`MAX_ATTEMPTS`] times for
//! the tests. Missing lint is a logged skip, not a failure.

pub(crate) mod e2e;
pub(crate) mod outcome;
mod owner;
pub(crate) mod scope;
pub mod timeouts;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serde_json::Value;

use crate::tools::ToolOutput;

/// Maximum automatic test-fix attempts per coding turn before stopping.
pub const MAX_ATTEMPTS: u8 = 3;

/// Maximum automatic lint-fix attempts before the tests run without it.
pub const MAX_LINT_ATTEMPTS: u8 = 2;

/// Maximum characters of failure output included in exhaustion / escalate notes.
const NOTE_OUTPUT_MAX: usize = 3_000;

/// Cabin / thought note when no lint tool is detected for the edited files.
pub const LINT_SKIP_NOTE: &str = "No lint command detected for these edits; skipping auto-lint.";

/// Extensions treated as code/build inputs that warrant verification on edit.
const CODE_EXTENSIONS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "c", "cpp", "cc", "h", "hpp", "java",
    "kt", "rb", "sh", "ps1",
];

/// Manifest/config filenames whose edits affect build or test behavior.
const CODE_MANIFESTS: &[&str] = &[
    "cargo.toml",
    "package.json",
    "tsconfig.json",
    "pyproject.toml",
    "go.mod",
];

/// Concrete verification command discovered for a workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyCommand {
    pub kind: &'static str,
    pub command: String,
    pub label: String,
}

/// One check of the plan for a set of edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditCheck {
    pub command: VerifyCommand,
    /// The whole suite, to run when `command` turns out to select no test.
    pub full: Option<VerifyCommand>,
}

impl EditCheck {
    fn whole(command: VerifyCommand) -> Self {
        Self {
            command,
            full: None,
        }
    }
}

/// A lint failure the turn has not fixed yet.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenLint {
    command: String,
    attempts: u8,
    /// The edit it was found at.
    edit_gen: u64,
}

/// Result of one automatic verification step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    Passed {
        command: String,
    },
    Failed {
        command: String,
        output: String,
        attempt: u8,
        max: u8,
    },
    Exhausted {
        command: String,
        output: String,
        attempts: u8,
    },
}

/// Per-turn state tracking code edits, manual checks, and bounded retries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditVerifyState {
    edit_gen: u64,
    verified_gen: u64,
    attempts: u8,
    lint_attempts: u8,
    lint_ledger: nyx_core::defect_ledger::DefectLedger,
    open_lint: Option<OpenLint>,
    /// Checks started, for a tool card id of its own each.
    runs: u32,
    edited_paths: Vec<String>,
    last_outcome: Option<VerifyOutcome>,
    /// Open defects for this turn; kept across local→frontier escalation.
    ledger: nyx_core::defect_ledger::DefectLedger,
    last_delta: Option<nyx_core::defect_ledger::DefectDelta>,
    /// Successful manual commands since the last edit, checked against the
    /// detected verification kind when the turn finishes.
    manual_candidates: Vec<String>,
    live: LiveLink,
    manual: outcome::Manual,
}

impl EditVerifyState {
    /// Records a successful write/edit tool call. Non-code files are ignored.
    pub fn note_edit(&mut self, path: &str) {
        if is_code_path(path) {
            self.arm(path.trim());
        }
    }

    /// [`note_edit`](Self::note_edit) for a known project, where a stylesheet
    /// or page counts too when a browser check can cover it.
    pub fn note_edit_in(&mut self, workspace: &Path, path: &str) {
        if self.owned() {
            if self.wants_check(workspace, path) {
                self.arm(path.trim());
            }
            return;
        }
        if is_code_path(path) || (e2e::is_ui_asset(path) && e2e::runner(workspace).is_some()) {
            self.arm(path.trim());
        }
    }

    fn arm(&mut self, trimmed: &str) {
        if !self.edited_paths.iter().any(|p| p == trimmed) {
            self.edited_paths.push(trimmed.to_string());
        }
        self.edit_gen += 1;
        self.manual_candidates.clear();
        self.manual_reset();
        if let Some(live) = &self.live.0 {
            let mut data = locked(&live.data);
            data.edit_gen = self.edit_gen;
            data.edited_paths.clone_from(&self.edited_paths);
            data.result = None;
        }
        // A later edit after exhaustion gets one fresh check so a post-exhaustion
        // fix or steer is verified instead of reporting a stale command/output.
        if self.attempts >= MAX_ATTEMPTS {
            self.attempts = MAX_ATTEMPTS - 1;
        }
    }

    /// Compact summary of the most recent failed or exhausted `edit_verify` run.
    pub fn last_failure_summary(&self) -> Option<String> {
        let (command, output) = match self.last_outcome.as_ref()? {
            VerifyOutcome::Failed {
                command, output, ..
            }
            | VerifyOutcome::Exhausted {
                command, output, ..
            } => (command, output),
            VerifyOutcome::Passed { .. } => return None,
        };
        let trimmed = output.trim();
        let summary = if trimmed.chars().count() > 400 {
            let skip = trimmed.chars().count() - 400;
            format!("…{}", trimmed.chars().skip(skip).collect::<String>())
        } else {
            trimmed.to_string()
        };
        Some(if summary.is_empty() {
            command.clone()
        } else {
            format!("{command}: {summary}")
        })
    }

    /// Records a manual shell command executed by the model during the turn.
    /// A passing test/check command satisfies verification for edits made so far.
    pub fn note_manual_command(&mut self, command: &str, ok: bool) {
        if self.edit_gen == 0 {
            return;
        }
        if ok && is_lint_command(command) {
            self.open_lint = None;
        }
        if ok && is_verify_command(command) {
            self.manual_candidates.clear();
            self.mark_verified(command);
        } else if ok {
            // Finalization knows the workspace and compares these with the
            // check planned for the edited files.
            if self.manual_candidates.len() >= 16 {
                self.manual_candidates.remove(0);
            }
            self.manual_candidates.push(command.trim().to_string());
        } else if is_verify_command(command) {
            self.manual_candidates.clear();
        }
    }

    fn mark_verified(&mut self, command: &str) {
        self.verified_gen = self.edit_gen;
        self.last_outcome = Some(VerifyOutcome::Passed {
            command: command.trim().to_string(),
        });
    }

    /// Applies manual commands matching the planned check and any Chat Test
    /// result for this turn.
    pub(crate) fn apply_manual_checks(&mut self, workspace: &Path, modified_paths: &[String]) {
        if self.edit_gen == 0 {
            return;
        }
        let detected = if self.owned() {
            self.detect(workspace, modified_paths)
                .or_else(|| self.detect(workspace, &self.edited_paths))
        } else {
            plan_verification(workspace, modified_paths)
                .or_else(|| plan_verification(workspace, &self.edited_paths))
        };
        let candidates = std::mem::take(&mut self.manual_candidates);
        for command in candidates {
            if detected
                .as_ref()
                .is_some_and(|d| matches_detected_kind(&command, d))
            {
                self.mark_verified(&command);
            }
        }
        let Some(live) = self.live.0.clone() else {
            return;
        };
        let result = locked(&live.data).result.take();
        if let Some((generation, command, ok)) = result
            && generation == self.edit_gen
        {
            self.note_manual_command(&command, ok);
            if ok
                && self.verified_gen != self.edit_gen
                && (detected
                    .as_ref()
                    .is_some_and(|d| matches_detected_kind(&command, d))
                    || plan_project_check(workspace)
                        .is_some_and(|d| matches_detected_kind(&command, &d)))
            {
                self.mark_verified(&command);
            }
        }
    }

    /// Makes a root turn visible to Chat Test in the same conversation.
    pub(crate) fn register_live(&mut self, conversation: &str, workspace: &Path) {
        if conversation.trim().is_empty() {
            return;
        }
        let live = Arc::new(LiveTurn {
            conversation: conversation.to_string(),
            workspace: normalize_workspace(workspace),
            data: Mutex::new(LiveData {
                edit_gen: self.edit_gen,
                edited_paths: self.edited_paths.clone(),
                result: None,
            }),
        });
        let mut turns = locked(&LIVE_TURNS);
        turns.retain(|t| t.strong_count() > 0);
        turns.push(Arc::downgrade(&live));
        self.live = LiveLink(Some(live));
        self.judge_strictly(conversation);
    }

    /// True when code edits remain unverified, or a lint failure was edited
    /// since, and attempts remain under [`MAX_ATTEMPTS`].
    pub fn needs_verify(&self) -> bool {
        let relint = self
            .open_lint
            .as_ref()
            .is_some_and(|lint| lint.edit_gen != self.edit_gen);
        (self.untested() || relint) && self.attempts < MAX_ATTEMPTS
    }

    /// True when no passing check covers the latest edit.
    pub fn untested(&self) -> bool {
        self.edit_gen > self.verified_gen
    }

    /// The next check's number in this turn.
    pub(crate) fn next_run(&mut self) -> u32 {
        self.runs += 1;
        self.runs
    }

    /// The line for a reply that goes out with lint still failing.
    pub fn lint_banner(&self) -> Option<String> {
        let lint = self.open_lint.as_ref()?;
        let times = if lint.attempts == 1 {
            "attempt"
        } else {
            "attempts"
        };
        Some(format!(
            "LINT NOT CLEAN: {} still failing after {} {times}",
            lint.command, lint.attempts
        ))
    }

    /// Code files edited during this turn.
    pub(crate) fn edited_paths(&self) -> &[String] {
        &self.edited_paths
    }

    /// Number of failed automatic verify attempts recorded so far.
    pub fn attempts(&self) -> u8 {
        self.attempts
    }

    /// True once automatic verify attempts reached [`MAX_ATTEMPTS`] without passing.
    pub fn exhausted(&self) -> bool {
        self.edit_gen > self.verified_gen && self.attempts >= MAX_ATTEMPTS
    }

    /// Resets the retry counter when escalating a failed turn to a frontier model.
    /// The defect ledger is kept so the frontier model sees prior defect history.
    pub fn reset_attempts_for_escalation(&mut self) {
        self.attempts = 0;
        self.lint_attempts = 0;
    }

    /// Most recent verification outcome recorded in this turn.
    pub fn last_outcome(&self) -> Option<&VerifyOutcome> {
        self.last_outcome.as_ref()
    }

    /// Defect ledger for this turn (survives escalation resets).
    pub fn ledger(&self) -> &nyx_core::defect_ledger::DefectLedger {
        &self.ledger
    }

    /// One-line defect summary for a resume / cabin note, when any are open.
    pub fn defect_summary(&self) -> String {
        self.ledger.summary_line()
    }

    /// Last observe delta, when a failure was just recorded.
    pub fn defect_delta(&self) -> Option<&nyx_core::defect_ledger::DefectDelta> {
        self.last_delta.as_ref()
    }

    /// Records an automatic verification execution result and returns the classified outcome.
    ///
    /// A second failure with the same defect signature and no intervening edit
    /// (`edit_gen` unchanged) ends as [`VerifyOutcome::Exhausted`] without
    /// spending a third attempt.
    pub fn record_result(&mut self, command: &str, ok: bool, output: &str) -> VerifyOutcome {
        let cmd = command.trim().to_string();
        let outcome = if ok {
            self.verified_gen = self.edit_gen;
            self.ledger.clear();
            self.last_delta = None;
            VerifyOutcome::Passed { command: cmd }
        } else {
            let (outcome, delta) = failed_attempt(
                &mut self.ledger,
                &mut self.attempts,
                MAX_ATTEMPTS,
                self.edit_gen,
                cmd,
                output,
            );
            self.last_delta = Some(delta);
            outcome
        };
        self.last_outcome = Some(outcome.clone());
        outcome
    }

    /// Records a lint run. It has its own [`MAX_LINT_ATTEMPTS`], so a lint the
    /// model can't satisfy never uses up the tests' attempts, and a pass says
    /// nothing about the tests.
    pub fn record_lint(&mut self, command: &str, ok: bool, output: &str) -> VerifyOutcome {
        let command = command.trim().to_string();
        if ok {
            self.clear_lint();
            return VerifyOutcome::Passed { command };
        }
        let (outcome, delta) = failed_attempt(
            &mut self.lint_ledger,
            &mut self.lint_attempts,
            MAX_LINT_ATTEMPTS,
            self.edit_gen,
            command.clone(),
            output,
        );
        self.last_delta = Some(delta);
        self.open_lint = Some(OpenLint {
            command,
            attempts: self.lint_attempts,
            edit_gen: self.edit_gen,
        });
        outcome
    }

    /// Forgets lint failures: lint passed, or no longer applies.
    pub(crate) fn clear_lint(&mut self) {
        self.lint_attempts = 0;
        self.lint_ledger.clear();
        self.open_lint = None;
    }

    fn failure_summary(outcome: &VerifyOutcome) -> Option<String> {
        match outcome {
            VerifyOutcome::Failed {
                command,
                attempt,
                max,
                ..
            } => Some(format!(
                "Verification failed before completing your coding turn \
                 (attempt {attempt} of {max}).\n\
                 Command: `{command}`\n\
                 Fix the failing defects, then finish so verification can re-run."
            )),
            VerifyOutcome::Passed { .. } | VerifyOutcome::Exhausted { .. } => None,
        }
    }

    /// Builds a retry instruction with clipped raw output when verification failed.
    pub fn failure_note(outcome: &VerifyOutcome) -> Option<String> {
        let mut note = Self::failure_summary(outcome)?;
        append_failure_output(&mut note, outcome);
        Some(note)
    }

    /// Like [`failure_note`], but includes the defect delta from the ledger.
    pub fn failure_note_with_delta(&self, outcome: &VerifyOutcome) -> Option<String> {
        let mut note = Self::failure_summary(outcome)?;
        let delta = self.last_delta.as_ref()?;
        note.push('\n');
        note.push_str(&nyx_core::defect_ledger::delta_note(delta));
        if !self.ledger.artifacts().is_empty() {
            note.push_str("\nFiles the failed check kept: ");
            note.push_str(&self.ledger.artifacts().join(", "));
        }
        append_failure_output(&mut note, outcome);
        Some(note)
    }
}

/// Counts a failed run against `max` and says whether another try is left.
/// The same defects with no edit in between end it early: trying again can't
/// change the result.
fn failed_attempt(
    ledger: &mut nyx_core::defect_ledger::DefectLedger,
    attempts: &mut u8,
    max: u8,
    edit_gen: u64,
    command: String,
    output: &str,
) -> (VerifyOutcome, nyx_core::defect_ledger::DefectDelta) {
    *attempts = attempts.saturating_add(1).min(max);
    let delta = ledger.observe(output, edit_gen);
    let output = clip_output(output, NOTE_OUTPUT_MAX);
    let early = delta.same_unchanged && *attempts >= 2;
    let outcome = if early || *attempts >= max {
        let reported = *attempts;
        *attempts = max;
        VerifyOutcome::Exhausted {
            command,
            output,
            attempts: reported,
        }
    } else {
        VerifyOutcome::Failed {
            command,
            output,
            attempt: *attempts,
            max,
        }
    };
    (outcome, delta)
}

/// Maximum bytes of raw output appended to a failed verification note.
const FAILURE_OUTPUT_MAX: usize = 2_000;

fn append_failure_output(note: &mut String, outcome: &VerifyOutcome) {
    let VerifyOutcome::Failed { output, .. } = outcome else {
        return;
    };
    let text = output.trim();
    let clipped = if text.is_empty() {
        "(no output)".to_string()
    } else if text.len() <= FAILURE_OUTPUT_MAX {
        text.to_string()
    } else {
        const SEPARATOR: &str = "\n…\n";
        let mut head = FAILURE_OUTPUT_MAX / 2;
        while !text.is_char_boundary(head) {
            head -= 1;
        }
        let mut tail = text.len() - (FAILURE_OUTPUT_MAX - head - SEPARATOR.len());
        while !text.is_char_boundary(tail) {
            tail += 1;
        }
        format!("{}{SEPARATOR}{}", &text[..head], &text[tail..])
    };
    let mut fence = "```".to_string();
    while clipped.contains(&fence) {
        fence.push('`');
    }
    note.push_str(&format!("\nOutput:\n{fence}\n{clipped}\n{fence}"));
}

static LIVE_TURNS: Mutex<Vec<Weak<LiveTurn>>> = Mutex::new(Vec::new());

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn normalize_workspace(workspace: &Path) -> PathBuf {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
}

struct LiveData {
    edit_gen: u64,
    edited_paths: Vec<String>,
    /// Edit generation when the Chat Test started, command, and success.
    result: Option<(u64, String, bool)>,
}

struct LiveTurn {
    conversation: String,
    workspace: PathBuf,
    data: Mutex<LiveData>,
}

/// Connection to the registry. The registry holds only weak references, so a
/// finished turn disappears when its state is dropped.
#[derive(Clone, Default)]
struct LiveLink(Option<Arc<LiveTurn>>);

impl std::fmt::Debug for LiveLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "LiveLink(active)"
        } else {
            "LiveLink(none)"
        })
    }
}

impl PartialEq for LiveLink {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Eq for LiveLink {}

fn find_live(conversation: &str, workspace: &Path) -> Option<Arc<LiveTurn>> {
    let workspace = normalize_workspace(workspace);
    locked(&LIVE_TURNS)
        .iter()
        .rev()
        .filter_map(Weak::upgrade)
        .find(|t| t.conversation == conversation && t.workspace == workspace)
}

/// The check Chat Test should run for a conversation.
pub fn chat_test_plan(conversation: Option<&str>, workspace: &Path) -> Option<VerifyCommand> {
    let paths = conversation
        .and_then(|id| find_live(id, workspace))
        .map(|t| locked(&t.data).edited_paths.clone())
        .unwrap_or_default();
    if conversation.is_some_and(crate::code_guard::is_project_chat) {
        return owner::chat_plan(workspace, &paths);
    }
    plan_verification(workspace, &paths).or_else(|| plan_project_check(workspace))
}

/// A Chat Test started during a live turn. Its result applies only to the
/// edits that existed when it started.
pub struct ChatTestTicket {
    live: Option<Weak<LiveTurn>>,
    generation: u64,
}

/// Captures the live turn before Chat Test runs.
pub fn begin_chat_test(conversation: Option<&str>, workspace: &Path) -> ChatTestTicket {
    let live = conversation.and_then(|id| find_live(id, workspace));
    let generation = live.as_ref().map(|t| locked(&t.data).edit_gen).unwrap_or(0);
    ChatTestTicket {
        live: live.as_ref().map(Arc::downgrade),
        generation,
    }
}

impl ChatTestTicket {
    /// Sends the Chat Test result to the live turn, which applies it before
    /// finishing. A run that changed project files does not verify those files.
    pub fn finish(self, command: &str, ok: bool, changed_files: bool) {
        let Some(live) = self.live.and_then(|t| t.upgrade()) else {
            return;
        };
        let mut data = locked(&live.data);
        if self.generation == 0 || data.edit_gen != self.generation {
            return;
        }
        if changed_files {
            data.result = None;
            return;
        }
        data.result = Some((self.generation, command.trim().to_string(), ok));
    }
}

/// Updates the router's local verify failure flag for on-device coding turns.
pub fn sync_local_verify_flag(outcome: &VerifyOutcome, on_local: bool) {
    if !on_local {
        return;
    }
    match outcome {
        VerifyOutcome::Passed { .. } => crate::route::local::note_local_verify_failed(false),
        VerifyOutcome::Exhausted {
            command, attempts, ..
        } => crate::route::local::note_local_verify_failed_with_reason(format!(
            "verification failed after {attempts} attempts ({command})"
        )),
        VerifyOutcome::Failed { .. } => {}
    }
}

/// Cabin instruction injected when local verification exhausts retries and
/// execution escalates mid-turn to a frontier model (Claude or Grok).
pub fn escalation_note(command: &str, output: &str, attempts: u8) -> String {
    escalation_note_with_delta(command, output, attempts, None)
}

/// Escalation note that prefers a defect delta over a raw tool dump.
pub fn escalation_note_with_delta(
    command: &str,
    output: &str,
    attempts: u8,
    delta: Option<&nyx_core::defect_ledger::DefectDelta>,
) -> String {
    let body = match delta {
        Some(d) => nyx_core::defect_ledger::delta_note(d),
        None => {
            let clipped = clip_output(output, NOTE_OUTPUT_MAX);
            format!("Last failure output:\n```\n{clipped}\n```")
        }
    };
    format!(
        "Local model verification failed after {attempts} attempts; escalating to frontier model.\n\
         Command: `{command}`\n\
         {body}\n\
         Fix the failing issue cleanly and verify the fix passes."
    )
}

/// Banner prepended to the final reply when no verification command was found.
pub fn no_detector_banner(modified_paths: &[String]) -> String {
    let files: Vec<&str> = modified_paths
        .iter()
        .map(String::as_str)
        .filter(|p| is_code_path(p))
        .collect();
    banner_for(&files)
}

fn banner_for(files: &[&str]) -> String {
    if files.is_empty() {
        return "NOT VERIFIED: no test or build command was found for these code changes."
            .to_string();
    }
    let mut shown = files
        .iter()
        .take(5)
        .map(|p| format!("`{p}`"))
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > 5 {
        shown.push_str(&format!(" and {} more", files.len() - 5));
    }
    format!("NOT VERIFIED: no test or build command was found for {shown}.")
}

/// Banner prepended to the final reply when verification retries are exhausted.
pub fn exhausted_banner(command: &str, attempts: u8) -> String {
    format!("NOT VERIFIED: {command} still failing after {attempts} attempts")
}

/// One-time cabin instruction injected when verification exhausts all retries.
pub fn exhausted_note(command: &str, output: &str, attempts: u8) -> String {
    let banner = exhausted_banner(command, attempts);
    let clipped = clip_output(output, NOTE_OUTPUT_MAX);
    format!(
        "Verification retries are exhausted. Lead your final reply with `{banner}` \
         and summarize the unresolved failure cleanly without claiming verification passed.\n\
         Command: `{command}`\n\
         Last failure output:\n```\n{clipped}\n```"
    )
}

/// Findings card body emitted when coding verification ends exhausted.
pub fn exhausted_findings_card(
    command: &str,
    output: &str,
    attempts: u8,
    artifacts: &[String],
) -> String {
    let detail = output
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .unwrap_or("verification check failed");
    let mut detail = clip_output(detail, 240);
    if !artifacts.is_empty() {
        detail.push_str(&format!(" (kept files: {})", artifacts.join(", ")));
    }
    let card = nyx_core::findings::Findings {
        items: vec![nyx_core::findings::Finding {
            severity: nyx_core::findings::Severity::High,
            text: format!("Verification failed (`{command}` after {attempts} attempts): {detail}"),
        }],
        fixes: Vec::new(),
    };
    card.to_body()
}

/// Returns `true` when `path` is a source code file or build/test manifest.
pub fn is_code_path(path: &str) -> bool {
    let norm = path.trim().replace('\\', "/").to_ascii_lowercase();
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    if CODE_MANIFESTS.contains(&file_name) {
        return true;
    }
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    CODE_EXTENSIONS.contains(&ext)
}

/// Heuristic check for whether a shell command already runs tests or builds.
pub fn is_verify_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    let trimmed = lower.trim();
    if trimmed.is_empty() {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "cargo test",
        "cargo nextest",
        "cargo check",
        "cargo clippy",
        "cargo build",
        "rustc ",
        "npm test",
        "npm run test",
        "npm run check",
        "npm run typecheck",
        "pnpm test",
        "pnpm run test",
        "yarn test",
        "bun test",
        "npx vitest",
        "npx jest",
        "npx tsc",
        "vitest",
        "jest",
        "pytest",
        "python -m pytest",
        "python3 -m pytest",
        "py -m pytest",
        "go test",
        "go build",
    ];
    trimmed
        .split(['&', ';', '|', '\n'])
        .map(str::trim)
        .filter(|seg| !seg.is_empty())
        .any(|seg| {
            if skips_verification(seg) {
                return false;
            }
            PREFIXES.iter().any(|p| seg.starts_with(p)) || classify_check(seg).is_some()
        })
}

/// A lint the model ran itself.
fn is_lint_command(command: &str) -> bool {
    ["cargo clippy", "eslint", "ruff check"]
        .iter()
        .any(|lint| command.contains(lint))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckKind {
    Cargo,
    Rustc,
    NodeTest,
    Tsc,
    Pytest,
    Go,
    Dotnet,
    Maven,
    Gradle,
    Make,
}

/// Normalized words of one shell command, without leading environment
/// assignments or wrappers.
fn command_words(seg: &str) -> Vec<String> {
    let lower = seg.to_ascii_lowercase();
    let mut words: Vec<String> = lower
        .split_whitespace()
        .map(|w| w.trim_matches(['"', '\'']).to_string())
        .collect();
    let mut start = 0;
    while let Some(w) = words.get(start) {
        let assignment = w.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        });
        if assignment || w == "env" || w == "time" || w == "command" || w == "call" {
            start += 1;
        } else {
            break;
        }
    }
    words.drain(..start);
    if let Some(first) = words.first_mut() {
        let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
        let base = [".exe", ".bat", ".cmd"]
            .iter()
            .find_map(|ext| base.strip_suffix(ext))
            .unwrap_or(base);
        *first = base.to_string();
    }
    words
}

/// Commands that only list, print help, or simulate a check.
fn skips_verification(seg: &str) -> bool {
    let words = command_words(seg);
    let Some(program) = words.first().map(String::as_str) else {
        return false;
    };
    let args = &words[1..];
    let own_args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .take_while(|w| *w != "--")
        .collect();
    if own_args
        .iter()
        .any(|w| matches!(*w, "--help" | "--version"))
    {
        return true;
    }
    match program {
        "cargo" | "cargo-nextest" => {
            if let Some(pos) = words.iter().position(|w| w == "nextest") {
                let rest = &words[pos + 1..];
                if rest.iter().any(|w| {
                    matches!(
                        w.as_str(),
                        "list" | "archive" | "self" | "show-config" | "store" | "help"
                    )
                }) {
                    return true;
                }
            }
            false
        }
        "make" | "gmake" => own_args.iter().any(|w| {
            matches!(
                *w,
                "-n" | "--dry-run" | "--just-print" | "--recon" | "--question" | "-q"
            )
        }),
        "gradle" | "gradlew" => own_args.iter().any(|w| matches!(*w, "-m" | "--dry-run")),
        _ => false,
    }
}

fn classify_check(seg: &str) -> Option<CheckKind> {
    if skips_verification(seg) {
        return None;
    }
    let words = command_words(seg);
    let program = words.first()?.as_str();
    let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
    match program {
        "cargo" => {
            let mut i = 0;
            while let Some(&arg) = args.get(i) {
                if arg.starts_with('+')
                    || matches!(
                        arg,
                        "--locked"
                            | "--offline"
                            | "--frozen"
                            | "-q"
                            | "--quiet"
                            | "-v"
                            | "-vv"
                            | "--verbose"
                    )
                    || arg.starts_with("--color=")
                    || arg.starts_with("--config=")
                {
                    i += 1;
                } else if matches!(arg, "--color" | "-Z" | "--config" | "-C") {
                    i += 2;
                } else {
                    break;
                }
            }
            match *args.get(i)? {
                "test" | "t" | "check" | "c" | "clippy" | "build" | "b" => Some(CheckKind::Cargo),
                "nextest" => match args.get(i + 1).copied() {
                    None | Some("run" | "r" | "t" | "test") => Some(CheckKind::Cargo),
                    Some(flag) if flag.starts_with('-') => Some(CheckKind::Cargo),
                    _ => None,
                },
                _ => None,
            }
        }
        "cargo-nextest" => {
            let rest = if args.first() == Some(&"nextest") {
                &args[1..]
            } else {
                &args[..]
            };
            matches!(rest.first(), Some(&("run" | "r" | "t"))).then_some(CheckKind::Cargo)
        }
        "rustc" => Some(CheckKind::Rustc),
        "dotnet" => {
            let sub = args.iter().find(|a| !a.starts_with('-')).copied()?;
            matches!(sub, "test" | "build" | "vstest").then_some(CheckKind::Dotnet)
        }
        "mvn" | "mvnw" => args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .any(|a| {
                let goal = a.rsplit(':').next().unwrap_or(a);
                matches!(
                    goal,
                    "test"
                        | "verify"
                        | "package"
                        | "install"
                        | "compile"
                        | "test-compile"
                        | "integration-test"
                )
            })
            .then_some(CheckKind::Maven),
        "gradle" | "gradlew" => args
            .iter()
            .filter(|a| !a.starts_with('-'))
            .any(|a| {
                let task = a.rsplit(':').next().unwrap_or(a);
                matches!(
                    task,
                    "test"
                        | "check"
                        | "build"
                        | "assemble"
                        | "connectedcheck"
                        | "integrationtest"
                        | "testclasses"
                        | "testdebugunittest"
                        | "testreleaseunittest"
                )
            })
            .then_some(CheckKind::Gradle),
        "make" | "gmake" => {
            let mut i = 0;
            while let Some(&arg) = args.get(i) {
                if matches!(
                    arg,
                    "-c" | "-f" | "-j" | "--directory" | "--file" | "--jobs" | "-o"
                ) {
                    // -j may take an optional number; handle that below.
                    if arg == "-j" || arg == "--jobs" {
                        if args
                            .get(i + 1)
                            .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
                        {
                            i += 1;
                        }
                    } else {
                        i += 1;
                    }
                } else if !arg.starts_with('-')
                    && matches!(
                        arg,
                        "test"
                            | "tests"
                            | "check"
                            | "verify"
                            | "build"
                            | "all"
                            | "unit-test"
                            | "unittest"
                    )
                {
                    return Some(CheckKind::Make);
                }
                i += 1;
            }
            None
        }
        "vitest" | "jest" => Some(CheckKind::NodeTest),
        "tsc" => Some(CheckKind::Tsc),
        "npm" | "pnpm" | "yarn" | "bun" | "npx" | "bunx" => classify_node(program, &args),
        "pytest" | "py.test" => Some(CheckKind::Pytest),
        "python" | "python3" | "py" => {
            let pos = args.iter().position(|a| *a == "-m")?;
            matches!(args.get(pos + 1), Some(&("pytest" | "unittest"))).then_some(CheckKind::Pytest)
        }
        "uv" | "poetry" | "pipenv" | "pdm" | "hatch" => {
            let pos = args.iter().position(|a| matches!(*a, "run" | "exec"))?;
            let rest = args.get(pos + 1..)?;
            if rest.is_empty() {
                return None;
            }
            classify_check(&rest.join(" "))
        }
        "go" => {
            let sub = args.first().copied()?;
            matches!(sub, "test" | "build" | "vet").then_some(CheckKind::Go)
        }
        _ => None,
    }
}

fn classify_node(program: &str, args: &[&str]) -> Option<CheckKind> {
    let mut i = 0;
    while let Some(&arg) = args.get(i) {
        if matches!(
            arg,
            "--prefix" | "-c" | "--dir" | "--cwd" | "--filter" | "-f" | "--workspace" | "-w"
        ) {
            i += 2;
        } else if arg.starts_with('-') {
            i += 1;
        } else {
            break;
        }
    }
    let sub = *args.get(i)?;
    match sub {
        "test" | "t" | "tst" if !matches!(program, "npx" | "bunx") => Some(CheckKind::NodeTest),
        "run" | "run-script" => match args.get(i + 1).copied()? {
            "test" | "check" | "typecheck" => Some(CheckKind::NodeTest),
            s if s.starts_with("test:") => Some(CheckKind::NodeTest),
            "type-check" | "tsc" => Some(CheckKind::Tsc),
            _ => None,
        },
        "exec" | "x" | "dlx" => {
            let rest = args.get(i + 1..)?;
            classify_node("npx", rest)
        }
        "vitest" | "jest" => Some(CheckKind::NodeTest),
        "tsc" => Some(CheckKind::Tsc),
        "check" | "typecheck" if matches!(program, "pnpm" | "yarn") => Some(CheckKind::NodeTest),
        _ => None,
    }
}

/// True when a successful command runs the same kind of check as the planned one.
fn matches_detected_kind(command: &str, detected: &VerifyCommand) -> bool {
    if command.trim() == detected.command.trim() {
        return true;
    }
    let expected = match detected.kind {
        "cargo" | "cargo-crate" => CheckKind::Cargo,
        "rustc-test" => CheckKind::Rustc,
        "npm-test" => CheckKind::NodeTest,
        "tsc" => CheckKind::Tsc,
        "pytest" => CheckKind::Pytest,
        "go-test" => CheckKind::Go,
        "dotnet" => CheckKind::Dotnet,
        "maven" => CheckKind::Maven,
        "gradle" => CheckKind::Gradle,
        "make" => CheckKind::Make,
        _ => return false,
    };
    command
        .split(['&', ';', '|', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|seg| classify_check(seg) == Some(expected))
}

/// Detects a lint command for `workspace` given the files modified
/// in the current turn (clippy, eslint, or ruff). Returns `None` when no
/// linter config or toolchain match is found, or ruff is configured but not
/// on `PATH` — callers should skip with [`LINT_SKIP_NOTE`], not treat it as a
/// failure.
pub fn detect_lint(workspace: &Path, modified_paths: &[String]) -> Option<VerifyCommand> {
    if !modified_paths.iter().any(|p| is_code_path(p)) {
        return None;
    }

    // 1. Cargo clippy when Rust sources changed in a Cargo project.
    if workspace.join("Cargo.toml").is_file()
        && modified_paths
            .iter()
            .any(|p| has_ext(p, "rs") || file_name_eq(p, "cargo.toml"))
    {
        let (which, dirs) = scope::rust_packages(workspace, modified_paths)
            .or_else(|| {
                let dir = single_workspace_crate(workspace, modified_paths)?;
                let name = package_name(workspace, &dir);
                Some((format!(" -p {name}"), vec![dir]))
            })
            .unwrap_or_default();
        let mut command = format!("cargo clippy{which}");
        // Clippy exits 0 on warnings, so a lint step that denies none of them
        // could never fail.
        if !denies_lints(workspace, &dirs) {
            command.push_str(" -- -D warnings");
        }
        return Some(VerifyCommand {
            kind: "cargo-clippy",
            label: command.clone(),
            command,
        });
    }

    // 2. ESLint scoped to changed JS/TS files when an eslint config is present.
    let js_paths: Vec<&str> = modified_paths
        .iter()
        .map(String::as_str)
        .filter(|p| {
            has_ext(p, "ts")
                || has_ext(p, "tsx")
                || has_ext(p, "js")
                || has_ext(p, "jsx")
                || has_ext(p, "mjs")
                || has_ext(p, "cjs")
        })
        .collect();
    if !js_paths.is_empty() && has_eslint_config(workspace) {
        let mut command = String::from("npx eslint --no-error-on-unmatched-pattern");
        for p in &js_paths {
            command.push(' ');
            command.push_str(&shell_single_arg(p));
        }
        return Some(VerifyCommand {
            kind: "eslint",
            command,
            label: "eslint".to_string(),
        });
    }

    // 3. Ruff scoped to changed Python files when a ruff config is present
    // and ruff is installed. A config alone is no linter: a missing binary
    // would fail every attempt and the tests would never run.
    let py_paths: Vec<&str> = modified_paths
        .iter()
        .map(String::as_str)
        .filter(|p| has_ext(p, "py"))
        .collect();
    if !py_paths.is_empty() && has_ruff_config(workspace) && crate::repair::on_path("ruff") {
        let mut command = String::from("ruff check");
        for p in &py_paths {
            command.push(' ');
            command.push_str(&shell_single_arg(p));
        }
        return Some(VerifyCommand {
            kind: "ruff",
            command,
            label: "ruff check".to_string(),
        });
    }

    None
}

/// Detects the most targeted test or build command for `workspace`
/// given the files modified in the current turn.
pub fn detect_command(workspace: &Path, modified_paths: &[String]) -> Option<VerifyCommand> {
    if !modified_paths.iter().any(|p| is_code_path(p)) {
        return None;
    }

    // 1. Standalone single-task Rust fixture (Eval v1 layout: `tests/check.rs` without Cargo.toml).
    if workspace.join("tests").join("check.rs").is_file()
        && !workspace.join("Cargo.toml").is_file()
        && modified_paths.iter().any(|p| has_ext(p, "rs"))
    {
        const WIN_RUSTC_CMD: &str = "rustc --edition 2021 --test --color never tests/check.rs -o eval-verify-bin.exe; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; .\\eval-verify-bin.exe; $rc = $LASTEXITCODE; Remove-Item -Force eval-verify-bin.exe -ErrorAction SilentlyContinue; exit $rc";
        const UNIX_RUSTC_CMD: &str = "rustc --edition 2021 --test --color never tests/check.rs -o ./eval-verify-bin && { ./eval-verify-bin; rc=$?; rm -f ./eval-verify-bin; exit $rc; }";
        let command = if cfg!(windows) {
            WIN_RUSTC_CMD
        } else {
            UNIX_RUSTC_CMD
        };
        return Some(VerifyCommand {
            kind: "rustc-test",
            command: command.to_string(),
            label: "rustc --test tests/check.rs".to_string(),
        });
    }

    // 2. Cargo workspace or package.
    if workspace.join("Cargo.toml").is_file()
        && modified_paths
            .iter()
            .any(|p| has_ext(p, "rs") || file_name_eq(p, "cargo.toml"))
    {
        if let Some(dir) = single_workspace_crate(workspace, modified_paths) {
            let pkg = package_name(workspace, &dir);
            return Some(VerifyCommand {
                kind: "cargo-crate",
                command: format!("cargo test -p {pkg}"),
                label: format!("cargo test -p {pkg}"),
            });
        }
        return Some(VerifyCommand {
            kind: "cargo",
            command: "cargo test".to_string(),
            label: "cargo test".to_string(),
        });
    }

    // 3. Node / TypeScript project.
    let pkg_json = workspace.join("package.json");
    if pkg_json.is_file()
        && modified_paths.iter().any(|p| {
            has_ext(p, "ts")
                || has_ext(p, "tsx")
                || has_ext(p, "js")
                || has_ext(p, "jsx")
                || has_ext(p, "mjs")
                || has_ext(p, "cjs")
                || file_name_eq(p, "package.json")
                || file_name_eq(p, "tsconfig.json")
        })
    {
        if has_real_npm_test(workspace) {
            let command = if workspace.join("pnpm-lock.yaml").is_file() {
                "pnpm test"
            } else if workspace.join("yarn.lock").is_file() {
                "yarn test"
            } else {
                "npm test"
            };
            return Some(VerifyCommand {
                kind: "npm-test",
                command: command.to_string(),
                label: command.to_string(),
            });
        }
        if workspace.join("tsconfig.json").is_file() {
            return Some(scope::tsc(workspace));
        }
    }

    // 4. Python project.
    if modified_paths.iter().any(|p| has_ext(p, "py"))
        && (workspace.join("pyproject.toml").is_file()
            || workspace.join("pytest.ini").is_file()
            || workspace.join("setup.cfg").is_file()
            || workspace.join("tests").is_dir())
    {
        return Some(VerifyCommand {
            kind: "pytest",
            command: "pytest -q".to_string(),
            label: "pytest -q".to_string(),
        });
    }

    // 5. Go module.
    if workspace.join("go.mod").is_file() && modified_paths.iter().any(|p| has_ext(p, "go")) {
        return Some(VerifyCommand {
            kind: "go-test",
            command: "go test ./...".to_string(),
            label: "go test ./...".to_string(),
        });
    }

    None
}

/// The single planner used by automatic edit verification and Chat Test.
/// With code edits, selects the check for those files; otherwise selects the
/// project's test command.
pub fn plan_verification(workspace: &Path, modified_paths: &[String]) -> Option<VerifyCommand> {
    if modified_paths.iter().any(|p| is_code_path(p)) {
        detect_command(workspace, modified_paths)
    } else {
        plan_project_check(workspace)
    }
}

/// Everything a finished turn runs for its edits, in order: the tests that
/// cover them (or the whole suite when that can't be told), the type check or
/// dependents those tests leave out, and a browser smoke check for UI files.
pub fn plan_edit_checks(workspace: &Path, modified_paths: &[String]) -> Vec<EditCheck> {
    let mut checks = detect_command(workspace, modified_paths)
        .map(|found| checks_for(workspace, modified_paths, found))
        .unwrap_or_default();
    checks.extend(e2e::smoke(workspace, modified_paths).map(EditCheck::whole));
    checks
}

/// The checks that stand in for `found` when `modified_paths` changed.
fn checks_for(workspace: &Path, modified_paths: &[String], found: VerifyCommand) -> Vec<EditCheck> {
    // One crate's tests are already a guess, not what to fall back on.
    let full = if found.kind == "cargo-crate" && !scope::is_only_package(workspace) {
        scope::check("cargo", "cargo test".to_string())
    } else {
        found
    };
    let type_check = (full.kind == "npm-test")
        .then(|| scope::type_check(workspace))
        .flatten();
    let mut checks = scope::narrow(workspace, modified_paths, &full)
        .unwrap_or_else(|| vec![EditCheck::whole(full)]);
    checks.extend(type_check.map(EditCheck::whole));
    checks
}

/// The project's own files from its root, or `None` for more than can be read
/// at once.
pub fn project_files(workspace: &Path) -> Option<Vec<String>> {
    scope::files(workspace)
}

/// Project-wide test command, using the same detection as edit verification.
pub fn plan_project_check(workspace: &Path) -> Option<VerifyCommand> {
    for (manifest, probe) in [
        ("Cargo.toml", "Cargo.toml"),
        ("package.json", "package.json"),
        ("go.mod", "main.go"),
    ] {
        if workspace.join(manifest).is_file()
            && let Some(found) = detect_command(workspace, &[probe.to_string()])
            && found.kind != "tsc"
        {
            return Some(found);
        }
    }
    if workspace.join("pyproject.toml").is_file()
        || workspace.join("pytest.ini").is_file()
        || workspace.join("setup.cfg").is_file()
    {
        return detect_command(workspace, &["main.py".to_string()]);
    }
    None
}

/// The name in a package's manifest, or its folder's name.
fn package_name(workspace: &Path, dir: &str) -> String {
    let manifest = std::fs::read_to_string(workspace.join(dir).join("Cargo.toml"));
    manifest
        .unwrap_or_default()
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("[package]"))
        .skip(1)
        .take_while(|l| !l.trim_start().starts_with('['))
        .filter_map(|l| l.split_once('='))
        .find(|(key, _)| key.trim() == "name")
        .and_then(|(_, value)| {
            // A comment may follow the closing quote.
            let value = value.trim_start();
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            value[1..].split(quote).next().map(str::to_string)
        })
        .unwrap_or_else(|| dir.rsplit('/').next().unwrap_or(dir).to_string())
}

/// True when the project already says which lints fail its build, in its
/// Cargo config, a `[lints]` table, or a crate attribute.
fn denies_lints(workspace: &Path, dirs: &[String]) -> bool {
    use std::sync::LazyLock;
    static FLAG: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?m)^[^#\n]*(?:-D|-F|--deny|--forbid)["',\s=]*(?:warnings|clippy)"#)
            .expect("lint flag pattern")
    });
    static ATTRIBUTE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^\s*#!\[[^\]]*(?:deny|forbid)\([^)]*(?:warnings|clippy)")
            .expect("lint attribute pattern")
    });
    let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    if [concat!(".cargo/config", ".toml"), ".cargo/config"]
        .iter()
        .any(|name| FLAG.is_match(&read(workspace.join(name))))
        || lints_table_denies(&read(workspace.join("Cargo.toml")))
    {
        return true;
    }
    std::iter::once("")
        .chain(dirs.iter().map(String::as_str))
        .map(|dir| workspace.join(dir))
        .any(|dir| {
            lints_table_denies(&read(dir.join("Cargo.toml")))
                || ["lib.rs", "main.rs"]
                    .iter()
                    .any(|file| ATTRIBUTE.is_match(&read(dir.join("src").join(file))))
        })
}

fn lints_table_denies(manifest: &str) -> bool {
    let mut table = String::new();
    manifest.lines().any(|line| {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some(name) = line.strip_prefix('[') {
            table = name.trim_end_matches(']').replace(' ', "");
            return false;
        }
        let key = format!("{table}.{}", line.split('=').next().unwrap_or(""));
        let key = key.strip_prefix("workspace.").unwrap_or(&key);
        let lint = key.starts_with("lints.clippy") || key.trim().starts_with("lints.rust.warnings");
        lint && (line.contains("\"deny\"") || line.contains("\"forbid\""))
    })
}

/// The one `crates/<name>` folder every Rust edit is in.
fn single_workspace_crate(workspace: &Path, modified_paths: &[String]) -> Option<String> {
    let mut found: Option<String> = None;
    for raw in modified_paths {
        if !has_ext(raw, "rs") && !file_name_eq(raw, "cargo.toml") {
            continue;
        }
        let norm = raw.trim().replace('\\', "/");
        let trimmed = norm.strip_prefix("./").unwrap_or(&norm);
        let rest = trimmed.strip_prefix("crates/")?;
        let pkg = rest.split('/').next()?.trim();
        if pkg.is_empty()
            || !workspace
                .join("crates")
                .join(pkg)
                .join("Cargo.toml")
                .is_file()
        {
            return None;
        }
        match &found {
            Some(prev) if prev.strip_prefix("crates/") != Some(pkg) => return None,
            Some(_) => {}
            None => found = Some(format!("crates/{pkg}")),
        }
    }
    found
}

fn has_eslint_config(workspace: &Path) -> bool {
    const FILES: &[&str] = &[
        "eslint.config.js",
        "eslint.config.mjs",
        "eslint.config.cjs",
        "eslint.config.ts",
        ".eslintrc",
        ".eslintrc.js",
        ".eslintrc.cjs",
        ".eslintrc.json",
        ".eslintrc.yml",
        ".eslintrc.yaml",
    ];
    if FILES.iter().any(|name| workspace.join(name).is_file()) {
        return true;
    }
    let pkg = workspace.join("package.json");
    let Ok(raw) = std::fs::read_to_string(&pkg) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    for section in ["dependencies", "devDependencies", "peerDependencies"] {
        if val
            .get(section)
            .and_then(|d| d.get("eslint"))
            .and_then(Value::as_str)
            .is_some()
        {
            return true;
        }
    }
    false
}

fn has_ruff_config(workspace: &Path) -> bool {
    if workspace.join("ruff.toml").is_file() || workspace.join(".ruff.toml").is_file() {
        return true;
    }
    let pyproject = workspace.join("pyproject.toml");
    let Ok(raw) = std::fs::read_to_string(pyproject) else {
        return false;
    };
    raw.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == "[tool.ruff]" || trimmed.starts_with("[tool.ruff.")
    })
}

/// Quote a path for the active platform shell (`powershell` on Windows, POSIX `bash` elsewhere).
#[cfg(windows)]
fn shell_single_arg(path: &str) -> String {
    if path.is_empty() {
        return "''".to_string();
    }
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '.' | '_' | '-' | ':'))
    {
        return path.to_string();
    }
    format!("'{}'", path.replace('\'', "''"))
}

/// Quote a path for a POSIX-ish shell so spaces and special characters stay one arg.
#[cfg(not(windows))]
fn shell_single_arg(path: &str) -> String {
    if path.is_empty() {
        return "''".to_string();
    }
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '@' | '+' | '='))
    {
        return path.to_string();
    }
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// True when `npm test` runs something. `npm init` writes a script that only
/// fails, and some templates one that only prints or exits.
fn has_real_npm_test(workspace: &Path) -> bool {
    let Some(pkg) = scope::package_json(workspace) else {
        return false;
    };
    let script = pkg
        .get("scripts")
        .and_then(|s| s.get("test"))
        .and_then(Value::as_str)
        .unwrap_or("");
    !script.to_ascii_lowercase().contains("no test specified")
        && script
            .split(['&', '|', ';'])
            .filter_map(|part| part.split_whitespace().next())
            .any(|program| !matches!(program, "echo" | "exit" | "true" | "false" | ":"))
}

fn has_ext(path: &str, ext: &str) -> bool {
    let norm = path.trim().replace('\\', "/").to_ascii_lowercase();
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    file_name.rsplit_once('.').is_some_and(|(_, e)| e == ext)
}

fn file_name_eq(path: &str, expected_lower: &str) -> bool {
    let norm = path.trim().replace('\\', "/").to_ascii_lowercase();
    let file_name = norm.rsplit('/').next().unwrap_or(norm.as_str());
    file_name == expected_lower
}

fn clip_output(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let total = trimmed.chars().count();
    if total <= max_chars {
        return trimmed.to_string();
    }
    let head_len = max_chars / 2;
    let tail_len = max_chars.saturating_sub(head_len + 8);
    let head: String = trimmed.chars().take(head_len).collect();
    let tail: String = trimmed.chars().skip(total - tail_len).collect();
    format!("{head}\n…\n{tail}")
}

/// Runs `cmd` through the shell tool's plain path, as `run_terminal_command` does.
pub fn run_verify(
    workspace: &Path,
    session: Option<&str>,
    cmd: &VerifyCommand,
    stop: crate::tools::shell::StopChecks<'_>,
) -> ToolOutput {
    #[cfg(test)]
    if let Some(mock) = next_test_override(workspace, cmd) {
        return mock;
    }
    let limit = timeouts::timeout_ms(workspace, cmd.kind);
    // A nested project's check starts in its folder, on every shell.
    let nested = session
        .filter(|s| crate::code_guard::is_project_chat(s))
        .and_then(|_| owner::split(&cmd.command));
    let (cwd, command) = match nested {
        Some((dir, command)) => (workspace.join(dir), command),
        None => (workspace.to_path_buf(), cmd.command.as_str()),
    };
    let args = serde_json::json!({ "command": command });
    let mut out = crate::tools::shell::run_limited(&cwd, session, &args, limit, stop, None, None);
    if out.error_kind == Some(crate::tools::ToolErrorKind::Timeout) {
        out.text.push_str(&timeouts::hint(cmd.kind, limit));
    }
    out
}

#[cfg(test)]
type TestRunner = Box<dyn FnMut(&Path, &VerifyCommand) -> ToolOutput + Send>;

#[cfg(test)]
std::thread_local! {
    static TEST_RUNNER: std::cell::RefCell<Option<TestRunner>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn next_test_override(workspace: &Path, cmd: &VerifyCommand) -> Option<ToolOutput> {
    TEST_RUNNER.with(|slot| {
        let mut guard = slot.borrow_mut();
        guard.as_mut().map(|runner| runner(workspace, cmd))
    })
}

/// Scoped thread-local override for [`run_verify`] in deterministic unit tests.
#[cfg(test)]
pub(crate) struct TestRunnerGuard(Option<TestRunner>);

#[cfg(test)]
impl TestRunnerGuard {
    pub(crate) fn set(
        runner: impl FnMut(&Path, &VerifyCommand) -> ToolOutput + Send + 'static,
    ) -> Self {
        let prev = TEST_RUNNER.with(|slot| slot.borrow_mut().replace(Box::new(runner)));
        Self(prev)
    }
}

#[cfg(test)]
impl Drop for TestRunnerGuard {
    fn drop(&mut self) {
        TEST_RUNNER.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// `PATH` set to one folder for a test that depends on which tools are
/// installed. The old value comes back on drop, even when an assert fails.
#[cfg(test)]
pub(crate) struct PathGuard(Option<std::ffi::OsString>);

#[cfg(test)]
impl PathGuard {
    pub(crate) fn set(dir: &Path) -> Self {
        let prev = std::env::var_os("PATH");
        unsafe { std::env::set_var("PATH", dir) };
        Self(prev)
    }
}

#[cfg(test)]
impl Drop for PathGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(v) => unsafe { std::env::set_var("PATH", v) },
            None => unsafe { std::env::remove_var("PATH") },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-edit-verify-{tag}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detect_lint_rust_triggers_clippy_before_tests() {
        let dir = temp_ws("lint-rust");
        std::fs::create_dir_all(dir.join("crates/alpha/src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/alpha/Cargo.toml"),
            "[package]\nname=\"alpha\"\n",
        )
        .unwrap();

        let paths = vec!["crates/alpha/src/lib.rs".to_string()];
        let lint = detect_lint(&dir, &paths).expect("clippy for rust edit");
        assert_eq!(lint.kind, "cargo-clippy");
        assert_eq!(lint.command, "cargo clippy -p alpha -- -D warnings");

        let test = detect_command(&dir, &paths).expect("cargo test after lint");
        assert_eq!(test.kind, "cargo-crate");
        assert_eq!(test.command, "cargo test -p alpha");
        // Lint is a distinct phase that must run before the test command.
        assert_ne!(lint.command, test.command);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_lint_failure_feeds_retry_under_max_attempts() {
        let mut st = EditVerifyState::default();
        st.note_edit("crates/alpha/src/lib.rs");
        assert!(st.needs_verify());

        let outcome = st.record_lint(
            "cargo clippy -p alpha",
            false,
            "error: this function has too many arguments\n  --> crates/alpha/src/lib.rs:12:1\n   = note: `#[deny(clippy::too_many_arguments)]` on by default\n",
        );
        assert!(matches!(outcome, VerifyOutcome::Failed { attempt: 1, .. }));
        let note = st.failure_note_with_delta(&outcome).expect("retry message");
        assert!(
            note.contains("attempt 1 of 2"),
            "expected bounded retry note, got: {note}"
        );
        assert!(
            note.contains("cargo clippy -p alpha"),
            "expected lint command in note, got: {note}"
        );
        assert!(
            note.contains("Still failing:") && note.contains("clippy::too_many_arguments"),
            "expected defect delta in note, got: {note}"
        );
        assert!(
            note.contains("Output:\n```\nerror: this function has too many arguments"),
            "retry note must include the raw output: {note}"
        );
        assert!(st.needs_verify());
        assert_eq!(st.attempts(), 0, "lint has its own attempts");
    }

    #[test]
    fn lint_has_two_attempts_and_leaves_three_for_the_tests() {
        let mut st = EditVerifyState::default();
        st.note_edit("src/lib.rs");
        let first = st.record_lint("cargo clippy", false, "error: unused variable: `a`");
        assert!(matches!(
            first,
            VerifyOutcome::Failed {
                attempt: 1,
                max: 2,
                ..
            }
        ));
        st.note_edit("src/lib.rs");
        let second = st.record_lint("cargo clippy", false, "error: unused variable: `b`");
        assert!(matches!(
            second,
            VerifyOutcome::Exhausted { attempts: 2, .. }
        ));
        assert!(st.needs_verify() && !st.exhausted());

        for attempt in 1..=2 {
            let out = st.record_result("cargo test", false, &format!("failed {attempt}"));
            assert!(
                matches!(out, VerifyOutcome::Failed { max: 3, .. }),
                "{out:?}"
            );
        }
        st.record_result("cargo test", true, "ok");
        assert!(!st.needs_verify());
        assert_eq!(
            st.lint_banner().as_deref(),
            Some("LINT NOT CLEAN: cargo clippy still failing after 2 attempts")
        );

        // A later edit is linted again even when the model ran the tests itself.
        st.note_edit("src/lib.rs");
        st.note_manual_command("cargo test", true);
        assert!(st.needs_verify() && !st.untested());
        st.record_lint("cargo clippy", true, "");
        assert!(!st.needs_verify());
        assert_eq!(st.lint_banner(), None);
    }

    #[test]
    fn clippy_denies_warnings_only_when_the_project_does_not_decide() {
        let dir = temp_ws("clippy-deny");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        let package = "[package]\nname=\"app\"\nversion=\"0.1.0\"\nedition=\"2021\"\n";
        let command = |lints: &str, code: &str, config: &str| {
            std::fs::write(dir.join("Cargo.toml"), format!("{package}{lints}")).unwrap();
            std::fs::write(dir.join("src/lib.rs"), code).unwrap();
            std::fs::write(dir.join(concat!(".cargo/config", ".toml")), config).unwrap();
            detect_lint(&dir, &["src/lib.rs".to_string()])
                .unwrap()
                .command
        };
        let denied = "cargo clippy -- -D warnings";
        assert_eq!(command("", "", ""), denied);
        assert_eq!(command("", "#![forbid(unsafe_code)]\n", ""), denied);
        assert_eq!(command("[lints.clippy]\nall = \"warn\"\n", "", ""), denied);
        assert_eq!(
            command("", "", "[build]\n# rustflags = [\"-D\", \"warnings\"]\n"),
            denied
        );
        assert_eq!(
            command("[lints.clippy]\nall = \"deny\"\n", "", ""),
            "cargo clippy"
        );
        assert_eq!(
            command("[lints]\nclippy.all = \"deny\"\n", "", ""),
            "cargo clippy"
        );
        assert_eq!(
            command("[lints.rust]\nwarnings = { level = \"deny\" }\n", "", ""),
            "cargo clippy"
        );
        assert_eq!(command("", "#![deny(clippy::all)]\n", ""), "cargo clippy");
        assert_eq!(
            command("", "", "[build]\nrustflags = [\"-D\", \"warnings\"]\n"),
            "cargo clippy"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_that_times_out_names_the_file_that_raises_its_limit() {
        let dir = temp_ws("verify-timeout");
        std::fs::create_dir_all(dir.join(".nyxagent")).unwrap();
        std::fs::write(
            dir.join(timeouts::FILE),
            r#"{"timeouts":{"shell-check":5}}"#,
        )
        .unwrap();
        let cmd = VerifyCommand {
            kind: "shell-check",
            command: "sleep 30".to_string(),
            label: "sleep".to_string(),
        };
        let started = std::time::Instant::now();
        let out = run_verify(&dir, None, &cmd, (&|| false, &|| false));
        assert!(out.failed);
        assert!(started.elapsed() < std::time::Duration::from_secs(25));
        assert!(
            out.text.contains(".nyxagent/verify.json") && out.text.contains("5 seconds"),
            "{}",
            out.text
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_lint_skips_cleanly_when_no_linter() {
        let dir = temp_ws("lint-none");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("src/bug.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();
        std::fs::write(dir.join("tests/check.rs"), "#[test] fn t() {}\n").unwrap();

        // Eval v1 rustc layout: tests exist, but no Cargo.toml → no clippy.
        assert!(detect_lint(&dir, &["src/bug.rs".to_string()]).is_none());
        assert_eq!(
            LINT_SKIP_NOTE,
            "No lint command detected for these edits; skipping auto-lint."
        );

        let test = detect_command(&dir, &["src/bug.rs".to_string()]).unwrap();
        assert_eq!(test.kind, "rustc-test");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_lint_eslint_and_ruff_scope_changed_files() {
        let node = temp_ws("lint-eslint");
        std::fs::write(node.join("eslint.config.js"), "export default [];\n").unwrap();
        std::fs::write(
            node.join("package.json"),
            r#"{"scripts":{"test":"vitest run"}}"#,
        )
        .unwrap();
        let lint = detect_lint(
            &node,
            &["src/app.ts".to_string(), "src/util.js".to_string()],
        )
        .unwrap();
        assert_eq!(lint.kind, "eslint");
        assert!(lint
            .command
            .starts_with("npx eslint --no-error-on-unmatched-pattern"));
        assert!(lint.command.contains("src/app.ts"));
        assert!(lint.command.contains("src/util.js"));
        let _ = std::fs::remove_dir_all(&node);

        let py = temp_ws("lint-ruff");
        std::fs::write(py.join("ruff.toml"), "line-length = 100\n").unwrap();
        let bin = py.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let ruff = if cfg!(windows) { "ruff.exe" } else { "ruff" };
        std::fs::write(bin.join(ruff), b"").unwrap();
        let path = PathGuard::set(&bin);
        let lint = detect_lint(&py, &["app.py".to_string(), "pkg/mod.py".to_string()]).unwrap();
        assert_eq!(lint.kind, "ruff");
        assert!(lint.command.starts_with("ruff check"));
        assert!(lint.command.contains("app.py"));
        assert!(lint.command.contains("pkg/mod.py"));
        drop(path);
        let _ = std::fs::remove_dir_all(&py);

        let plain = temp_ws("lint-plain-py");
        std::fs::write(plain.join("pyproject.toml"), "[project]\nname=\"x\"\n").unwrap();
        assert!(detect_lint(&plain, &["app.py".to_string()]).is_none());
        let _ = std::fs::remove_dir_all(&plain);
    }

    #[test]
    fn detect_lint_skips_ruff_when_it_is_not_installed() {
        let py = temp_ws("lint-ruff-missing");
        std::fs::write(
            py.join("pyproject.toml"),
            "[project]\nname=\"demo\"\n\n[tool.ruff]\nline-length = 100\n",
        )
        .unwrap();
        let empty = py.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let path = PathGuard::set(&empty);
        assert_eq!(detect_lint(&py, &["app.py".to_string()]), None);
        assert_eq!(
            detect_command(&py, &["app.py".to_string()]).map(|c| c.command),
            Some("pytest -q".to_string())
        );
        drop(path);
        let _ = std::fs::remove_dir_all(&py);
    }

    #[test]
    fn detect_eval_v1_layout_uses_rustc_test() {
        let dir = temp_ws("eval-v1");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("src/bug.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();
        std::fs::write(dir.join("tests/check.rs"), "#[test] fn t() {}\n").unwrap();

        let cmd = detect_command(&dir, &["src/bug.rs".to_string()]).expect("eval v1 detected");
        assert_eq!(cmd.kind, "rustc-test");
        assert!(cmd.command.contains("tests/check.rs"), "{}", cmd.command);
        assert!(cmd.command.contains("rustc"), "{}", cmd.command);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_cargo_targets_single_workspace_crate_or_whole_workspace() {
        let dir = temp_ws("cargo");
        std::fs::create_dir_all(dir.join("crates/alpha/src")).unwrap();
        std::fs::create_dir_all(dir.join("crates/beta/src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[workspace]\nmembers=[\"crates/*\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/alpha/Cargo.toml"),
            "[package]\nname=\"alpha\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("crates/beta/Cargo.toml"),
            "[package]\nname=\"beta\"\n",
        )
        .unwrap();

        let single = detect_command(&dir, &["crates/alpha/src/lib.rs".to_string()]).unwrap();
        assert_eq!(single.command, "cargo test -p alpha");

        let both = detect_command(
            &dir,
            &[
                "crates/alpha/src/lib.rs".to_string(),
                "crates/beta/src/lib.rs".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(both.command, "cargo test");

        let docs_only = detect_command(&dir, &["README.md".to_string()]);
        assert!(docs_only.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_node_python_go_and_empty_workspaces() {
        let node = temp_ws("node");
        std::fs::write(
            node.join("package.json"),
            r#"{"scripts":{"test":"vitest run"}}"#,
        )
        .unwrap();
        let npm_cmd = detect_command(&node, &["src/app.ts".to_string()]).unwrap();
        assert_eq!(npm_cmd.command, "npm test");

        std::fs::write(
            node.join("package.json"),
            r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#,
        )
        .unwrap();
        std::fs::write(node.join("tsconfig.json"), "{}").unwrap();
        let tsc_cmd = detect_command(&node, &["src/app.ts".to_string()]).unwrap();
        assert_eq!(tsc_cmd.command, "npx tsc --noEmit");
        let _ = std::fs::remove_dir_all(&node);

        let py = temp_ws("py");
        std::fs::write(py.join("pyproject.toml"), "[project]\nname=\"x\"\n").unwrap();
        let py_cmd = detect_command(&py, &["app.py".to_string()]).unwrap();
        assert_eq!(py_cmd.command, "pytest -q");
        let _ = std::fs::remove_dir_all(&py);

        let go = temp_ws("go");
        std::fs::write(go.join("go.mod"), "module example.com/m\n").unwrap();
        let go_cmd = detect_command(&go, &["main.go".to_string()]).unwrap();
        assert_eq!(go_cmd.command, "go test ./...");
        let _ = std::fs::remove_dir_all(&go);

        let plain = temp_ws("plain");
        assert!(detect_command(&plain, &["notes.rs".to_string()]).is_none());
        let _ = std::fs::remove_dir_all(&plain);
    }

    #[test]
    fn state_tracks_manual_runs_rearms_on_new_edit_and_bounds_retries() {
        let mut st = EditVerifyState::default();
        assert!(!st.needs_verify());

        st.note_edit("README.md");
        assert!(!st.needs_verify());

        st.note_edit("src/lib.rs");
        assert!(st.needs_verify());

        // Passing manual verify satisfies current edit generation.
        st.note_manual_command("cargo test -p nyx-agent", true);
        assert!(!st.needs_verify());

        // New edit re-arms verification.
        st.note_edit("src/lib.rs");
        assert!(st.needs_verify());

        let o1 = st.record_result("cargo test", false, "assertion failed 1");
        assert!(matches!(o1, VerifyOutcome::Failed { attempt: 1, .. }));
        assert!(EditVerifyState::failure_note(&o1).is_some());
        assert!(st.needs_verify());

        let o2 = st.record_result("cargo test", false, "assertion failed 2");
        assert!(matches!(o2, VerifyOutcome::Failed { attempt: 2, .. }));
        assert!(st.needs_verify());

        let o3 = st.record_result("cargo test", false, "assertion failed 3");
        assert!(matches!(o3, VerifyOutcome::Exhausted { attempts: 3, .. }));
        assert!(!st.needs_verify());
        assert!(st.exhausted());
        assert!(EditVerifyState::failure_note(&o3).is_none());
    }

    #[test]
    fn run_verify_runs_the_command_in_the_workspace() {
        let dir = temp_ws("verify-exec");
        let cmd = VerifyCommand {
            kind: "shell-check",
            // `;` and not `&&`: Windows runs commands in PowerShell 5.1, which has no `&&`.
            command: "echo verify-ok > verify.txt; echo done".to_string(),
            label: "echo".to_string(),
        };
        let out = run_verify(&dir, None, &cmd, (&|| false, &|| false));
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("done"), "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(dir.join("verify.txt"))
                .unwrap()
                .trim_start_matches('\u{feff}')
                .trim(),
            "verify-ok"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_local_verify_flag_sets_on_exhausted_and_clears_on_pass() {
        crate::route::local::note_local_verify_failed(false);

        let exhausted = VerifyOutcome::Exhausted {
            command: "cargo test".into(),
            output: "failed".into(),
            attempts: MAX_ATTEMPTS,
        };
        sync_local_verify_flag(&exhausted, false);
        assert!(!crate::route::local::local_verify_failed());
        assert!(crate::route::local::local_verify_reason().is_none());

        sync_local_verify_flag(&exhausted, true);
        assert!(crate::route::local::local_verify_failed());
        assert!(crate::route::local::local_verify_reason()
            .is_some_and(|r| r.contains("3 attempts") && r.contains("cargo test")));

        let passed = VerifyOutcome::Passed {
            command: "cargo test".into(),
        };
        sync_local_verify_flag(&passed, true);
        assert!(!crate::route::local::local_verify_failed());
        assert!(crate::route::local::local_verify_reason().is_none());

        let mut st = EditVerifyState::default();
        st.note_edit("src/lib.rs");
        let _ = st.record_result("cargo test", false, "err");
        assert_eq!(st.attempts(), 1);
        assert!(!st.ledger().is_empty());
        st.reset_attempts_for_escalation();
        assert_eq!(st.attempts(), 0);
        assert!(
            !st.ledger().is_empty(),
            "escalation must keep defect history"
        );
        assert!(st.needs_verify());
    }

    #[test]
    fn same_signature_unchanged_diff_exhausts_without_attempt_three() {
        let mut st = EditVerifyState::default();
        st.note_edit("src/lib.rs");
        let fail = "---- edit_verify::bar_breaks stdout ----\npanic\ntest edit_verify::bar_breaks ... FAILED\n";
        let o1 = st.record_result("cargo test", false, fail);
        assert!(matches!(o1, VerifyOutcome::Failed { attempt: 1, .. }));
        // No new edit → same edit_gen → same defect stall on attempt 2.
        let o2 = st.record_result("cargo test", false, fail);
        assert!(
            matches!(o2, VerifyOutcome::Exhausted { attempts: 2, .. }),
            "expected early Exhausted on attempt 2, got {o2:?}"
        );
        assert!(st.exhausted());
        assert!(!st.needs_verify());
        assert_eq!(st.attempts(), MAX_ATTEMPTS);
    }

    #[test]
    fn partly_fixed_failure_note_includes_delta_and_raw_output() {
        let mut st = EditVerifyState::default();
        st.note_edit("src/lib.rs");
        let both = "---- a::one stdout ----\npanic\ntest a::one ... FAILED\n\
                    ---- a::two stdout ----\npanic\ntest a::two ... FAILED\n";
        let o1 = st.record_result("cargo test", false, both);
        let n1 = st.failure_note_with_delta(&o1).expect("note");
        assert!(n1.contains("a::one") && n1.contains("a::two"), "{n1}");

        st.note_edit("src/lib.rs"); // code changed
        let only = "---- a::two stdout ----\npanic\ntest a::two ... FAILED\n";
        let o2 = st.record_result("cargo test", false, only);
        assert!(matches!(o2, VerifyOutcome::Failed { attempt: 2, .. }));
        let n2 = st.failure_note_with_delta(&o2).expect("delta note");
        assert!(n2.contains("Fixed: test:a::one"), "{n2}");
        assert!(n2.contains("Still failing: test:a::two"), "{n2}");
        assert!(
            n2.contains(
                "Output:\n```\n---- a::two stdout ----\npanic\ntest a::two ... FAILED\n```"
            ),
            "{n2}"
        );
    }

    #[test]
    fn shell_single_arg_escapes_quotes_for_platform() {
        assert_eq!(shell_single_arg(""), "''");
        assert_eq!(shell_single_arg("src/lib.rs"), "src/lib.rs");
        let quoted = shell_single_arg("src/it's file.ts");
        #[cfg(windows)]
        assert_eq!(quoted, "'src/it''s file.ts'");
        #[cfg(not(windows))]
        assert_eq!(quoted, "'src/it'\\''s file.ts'");
    }
    #[test]
    fn recognizes_nextest_dotnet_maven_gradle_and_make_checks() {
        for command in [
            "cargo +nightly nextest run --workspace",
            "cargo --locked nextest run",
            "cargo nextest r -p alpha",
            "cargo-nextest nextest run",
            "RUST_BACKTRACE=1 cargo nextest run",
            "dotnet test",
            "dotnet build --no-restore",
            "mvn -q clean test",
            "./mvnw verify",
            "gradle test",
            "./gradlew :app:test",
            r".\gradlew.bat check",
            "make test",
            "make -C app -j4 check",
        ] {
            assert!(is_verify_command(command), "should recognize {command}");
        }
        let echo = nyx_core::test_support::shell::echo_line("gradle test");
        for command in [
            "cargo nextest list",
            "cargo nextest archive",
            "cargo test --help",
            "dotnet --info",
            "mvn clean",
            "gradle tasks",
            "gradle test --dry-run",
            "make clean",
            "make -n test",
            echo.as_str(),
        ] {
            assert!(
                !is_verify_command(command),
                "should not recognize {command}"
            );
        }
    }

    #[test]
    fn successful_command_matching_detected_kind_verifies_edits() {
        let dir = temp_ws("matching-kind");
        std::fs::write(dir.join("go.mod"), "module example.com/m\n").unwrap();
        let paths = vec!["main.go".to_string()];
        let mut st = EditVerifyState::default();
        st.note_edit("main.go");

        st.note_manual_command("go vet ./...", false);
        st.apply_manual_checks(&dir, &paths);
        assert!(st.needs_verify());

        st.note_manual_command("go env GOPATH", true);
        st.apply_manual_checks(&dir, &paths);
        assert!(st.needs_verify());

        st.note_manual_command("go vet ./...", true);
        st.note_edit("main.go");
        st.apply_manual_checks(&dir, &paths);
        assert!(
            st.needs_verify(),
            "a later edit invalidates the earlier check"
        );

        st.note_manual_command("go vet ./...", true);
        st.apply_manual_checks(&dir, &paths);
        assert!(!st.needs_verify());
        assert_eq!(
            st.last_outcome(),
            Some(&VerifyOutcome::Passed {
                command: "go vet ./...".into()
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_test_clears_only_the_live_turns_current_edits() {
        let dir = temp_ws("chat-test");
        std::fs::create_dir_all(dir.join("crates/alpha")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
        std::fs::write(dir.join("crates/alpha/Cargo.toml"), "[package]\n").unwrap();
        let paths = vec!["crates/alpha/lib.rs".to_string()];

        let mut st = EditVerifyState::default();
        st.register_live("chat-test-conv", &dir);
        st.note_edit("crates/alpha/lib.rs");
        assert_eq!(
            chat_test_plan(Some("chat-test-conv"), &dir)
                .unwrap()
                .command,
            "cargo test -p alpha"
        );
        assert_eq!(chat_test_plan(None, &dir).unwrap().command, "cargo test");

        begin_chat_test(Some("another-conv"), &dir).finish("cargo test", true, false);
        st.apply_manual_checks(&dir, &paths);
        assert!(st.needs_verify());

        let stale = begin_chat_test(Some("chat-test-conv"), &dir);
        st.note_edit("crates/alpha/lib.rs");
        stale.finish("cargo test -p alpha", true, false);
        st.apply_manual_checks(&dir, &paths);
        assert!(st.needs_verify(), "stale test must not verify newer edits");

        begin_chat_test(Some("chat-test-conv"), &dir).finish("cargo test -p alpha", false, false);
        st.apply_manual_checks(&dir, &paths);
        assert!(st.needs_verify());

        begin_chat_test(Some("chat-test-conv"), &dir).finish("cargo test -p alpha", true, true);
        st.apply_manual_checks(&dir, &paths);
        assert!(
            st.needs_verify(),
            "a test that changed files must not verify"
        );

        begin_chat_test(Some("chat-test-conv"), &dir).finish("cargo test -p alpha", true, false);
        st.apply_manual_checks(&dir, &paths);
        assert!(!st.needs_verify());
        assert_eq!(
            st.last_outcome(),
            Some(&VerifyOutcome::Passed {
                command: "cargo test -p alpha".into()
            })
        );

        let late = begin_chat_test(Some("chat-test-conv"), &dir);
        drop(st);
        late.finish("cargo test", true, false);
        assert!(find_live("chat-test-conv", &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_verification_note_includes_bounded_raw_output() {
        let mut st = EditVerifyState::default();
        st.note_edit("app.py");
        let output = format!("START {} END", "é".repeat(3000));
        let outcome = VerifyOutcome::Failed {
            command: "pytest -q".into(),
            output,
            attempt: 1,
            max: 3,
        };
        st.record_result(
            "pytest -q",
            false,
            "FAILED tests/test_app.py::test_one - boom",
        );
        for note in [
            EditVerifyState::failure_note(&outcome).unwrap(),
            st.failure_note_with_delta(&outcome).unwrap(),
        ] {
            let raw = note
                .split_once("Output:\n```\n")
                .expect("raw output section")
                .1
                .strip_suffix("\n```")
                .expect("closing fence");
            assert!(raw.starts_with("START "), "{raw}");
            assert!(raw.ends_with(" END"), "{raw}");
            assert!(raw.contains('\n'));
            assert!(raw.len() <= 2000, "raw output has {} bytes", raw.len());
        }

        let empty = VerifyOutcome::Failed {
            command: "pytest -q".into(),
            output: String::new(),
            attempt: 1,
            max: 3,
        };
        assert!(EditVerifyState::failure_note(&empty)
            .unwrap()
            .ends_with("Output:\n```\n(no output)\n```"));
    }
}

#[cfg(test)]
mod outcome_tests;

#[cfg(test)]
mod owner_tests;
