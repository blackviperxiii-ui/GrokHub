//! Whether a check the model ran in a project chat really passed. The exit
//! code of a piped or chained line says little, a build proves no test, and
//! a run still going has no result yet.

use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;

use super::{classify_check, is_lint_command, CheckKind, EditVerifyState, MAX_ATTEMPTS};
use crate::tasks::TaskState;

/// What one manual check came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Passed,
    Failed,
    /// It proves nothing either way.
    Unknown,
}

/// Per-turn state for judging manual checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Manual {
    /// Set for project chats.
    on: bool,
    /// The chat, whose background tasks these are.
    session: String,
    /// Background checks still running: task id and command.
    pending: Vec<(String, String)>,
}

/// One command of a shell line and the operator after it.
struct Seg<'a> {
    text: &'a str,
    next: &'static str,
}

fn segments(cmd: &str) -> Vec<Seg<'_>> {
    let code = crate::shell_redirect::code(cmd);
    let b = code.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let two = b.get(i + 1) == Some(&b[i]);
        let (op, len) = match b[i] {
            b'&' if two => ("&&", 2),
            b'&' => ("&", 1),
            b'|' if two => ("||", 2),
            b'|' => ("|", if b.get(i + 1) == Some(&b'&') { 2 } else { 1 }),
            b';' => (";", 1),
            b'\n' => (";", 1),
            _ => {
                i += 1;
                continue;
            }
        };
        let text = cmd[start..i].trim();
        // An empty piece is the line break of `a &&\nb`.
        if !text.is_empty() {
            out.push(Seg { text, next: op });
        }
        i += len;
        start = i;
    }
    let text = cmd[start..].trim();
    if !text.is_empty() {
        out.push(Seg { text, next: "" });
    } else if let Some(last) = out.last_mut().filter(|l| l.next == ";") {
        last.next = "";
    }
    out
}

fn base(word: &str) -> String {
    let w = word
        .trim_matches(['"', '\'', '(', '{'])
        .to_ascii_lowercase();
    let b = w.rsplit(['/', '\\']).next().unwrap_or(&w);
    b.strip_suffix(".exe").unwrap_or(b).to_string()
}

/// `seg` without the wrappers that only run the command after them.
pub(super) fn unwrap(seg: &str) -> &str {
    let mut rest = seg.trim().trim_start_matches(['(', '{']).trim_start();
    loop {
        let mut words = rest.split_whitespace();
        let Some(first) = words.next() else {
            return rest;
        };
        let after = |n: usize| -> &str {
            let mut r = rest;
            for _ in 0..n {
                r = r.trim_start();
                r = r[r.find(char::is_whitespace).unwrap_or(r.len())..].trim_start();
            }
            r
        };
        let args: Vec<&str> = words.collect();
        let flags = |takes: &[&str]| {
            let mut i = 0;
            while let Some(a) = args.get(i).filter(|a| a.starts_with('-')) {
                i += if takes.contains(a) { 2 } else { 1 };
            }
            i
        };
        let skip = match base(first).as_str() {
            "timeout" | "gtimeout" => {
                let i = flags(&["-s", "-k", "--signal", "--kill-after"]);
                if !args
                    .get(i)
                    .is_some_and(|d| d.starts_with(|c: char| c.is_ascii_digit() || c == '$'))
                {
                    return rest;
                }
                i + 1
            }
            "env" => flags(&["-u", "-C", "--unset", "--chdir"]),
            "time" => flags(&["-f", "-o"]),
            "nice" => flags(&["-n"]),
            "ionice" => flags(&["-c", "-n"]),
            "nohup" | "command" | "exec" | "stdbuf" | "call" => flags(&[]),
            _ if first.contains('=') && !first.starts_with('-') => 0,
            _ => return rest,
        };
        rest = after(skip + 1);
    }
}

fn kind(seg: &str) -> Option<CheckKind> {
    let inner = unwrap(seg).trim_end_matches([')', '}']).trim();
    classify_check(inner).or_else(|| {
        let w = super::command_words(inner);
        let w: Vec<&str> = w.iter().map(String::as_str).collect();
        match w[..] {
            ["node", ..] if w.contains(&"--test") => Some(CheckKind::NodeTest),
            ["mocha", ..] | ["npx", "mocha", ..] => Some(CheckKind::NodeTest),
            _ => None,
        }
    })
}

/// Whether a recognized check runs tests, or only builds or lints.
fn runs_tests(seg: &str) -> bool {
    let inner = unwrap(seg).trim_end_matches([')', '}']).trim();
    let words = super::command_words(inner);
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let has = |names: &[&str]| w.iter().any(|a| names.contains(a));
    let Some(kind) = kind(inner) else {
        return false;
    };
    if has(&[
        "--no-run",
        "--collect-only",
        "--co",
        "--list",
        "--listtests",
        "--list-tests",
        "-list",
    ]) {
        return false;
    }
    match kind {
        CheckKind::Cargo => has(&["test", "t", "nextest", "cargo-nextest"]),
        CheckKind::Rustc => true,
        CheckKind::Tsc => false,
        CheckKind::Go => has(&["test"]) && !has(&["-c", "-n"]),
        CheckKind::Pytest => true,
        CheckKind::NodeTest => !has(&["typecheck", "type-check", "tsc"]),
        CheckKind::Dotnet => has(&["test", "vstest"]),
        CheckKind::Maven => {
            !w.iter()
                .any(|a| a.contains("skiptests") || a.contains("maven.test.skip"))
                && has(&["test", "verify", "package", "install", "integration-test"])
        }
        CheckKind::Gradle => {
            !inner.contains("-x test")
                && w.iter().any(|a| {
                    let t = a.rsplit(':').next().unwrap_or(a);
                    matches!(t, "check" | "build" | "connectedcheck")
                        || (t.contains("test") && t != "testclasses")
                })
        }
        CheckKind::Make => has(&["test", "tests", "check", "verify", "unit-test", "unittest"]),
    }
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("outcome pattern")
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\[[0-9;?]*[A-Za-z]"));
static FAILED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?m)^\s*(?:--- FAIL|FAIL\b|FAILED\b|ERROR\b.*::|error(?:\[E\d+\])?:",
        r"|npm (?:ERR!|error)|.*\btest result: FAILED|BUILD FAILURE|BUILD FAILED|Failed!)",
        r"|\b[1-9]\d* (?:failed|failing|errors?)\b|\b(?:Failures|Errors): [1-9]|Found [1-9]\d* errors?",
        r"|error TS\d+|^\s*[#ℹ] fail [1-9]"
    ))
});
static PASSED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?m)^\s*(?:ok\s+\S+|PASS\b|OK\b|BUILD SUCCESS|Passed!|All checks passed)",
        r"|^\s*(?:\[INFO\] )?BUILD SUCCESS|\b0 failures\b|All tests passed|all tests passed",
        r"|test result: ok\. [1-9]|\b[1-9]\d* (?:passed|passing)\b|^\s*[#ℹ] pass [1-9]",
        r"|Tests run: [1-9]\d*, Failures: 0, Errors: 0|\b0 failures, 0 errors"
    ))
});
static BUILT: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^\s*Finished\b|Found 0 errors|Build succeeded|built in "));
static NONE_RAN: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?im)no tests? (?:ran|found|to run|were found|executed)|no test files found|no test is available",
        r"|collected 0 items|^\s*ran 0 tests|\b0 passing\b|^\s*[#ℹ] tests 0\b|Tests run: 0,",
        r"|Tests:?\s+no tests"
    ))
});

fn clean(output: &str) -> String {
    ANSI.replace_all(output, "").into_owned()
}

/// Whether the output shows that no test ran.
fn ran_nothing(out: &str) -> bool {
    let go: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("ok ") || l.starts_with("ok\t") || l.starts_with('?'))
        .collect();
    if !go.is_empty() {
        return go
            .iter()
            .all(|l| l.contains("[no tests to run]") || l.contains("[no test files]"));
    }
    if super::scope::ran_no_rust_test(out) {
        return true;
    }
    let cargo: Vec<&str> = out.lines().filter(|l| l.contains("test result:")).collect();
    if !cargo.is_empty() {
        return cargo.iter().all(|l| l.contains(" 0 passed; 0 failed"));
    }
    NONE_RAN.is_match(out) && !some_passed(out)
}

fn some_passed(out: &str) -> bool {
    static SOME: LazyLock<Regex> = LazyLock::new(|| {
        re(r"\b[1-9]\d* (?:passed|passing)\b|Tests run: [1-9]|Ran [1-9]\d* tests?")
    });
    SOME.is_match(out)
}

/// The background task a shell result left running.
fn task_of(output: &str) -> Option<String> {
    let first = crate::compact::head_line(output)?;
    let id = first.strip_prefix("task id: ").or_else(|| {
        first
            .starts_with("still running after ")
            .then(|| first.split_once("moved to the background as task "))
            .flatten()
            .map(|(_, id)| id)
    })?;
    let id = id.trim();
    (!id.is_empty() && !id.contains(char::is_whitespace)).then(|| id.to_string())
}

/// Whether the line's exit code is the exit code of its command `at`.
fn code_holds(segs: &[Seg<'_>], at: usize) -> bool {
    segs[at..].iter().enumerate().all(|(i, s)| match s.next {
        "" | "&&" => true,
        // `a || exit 1` keeps the failure.
        "||" => segs
            .get(at + i + 1)
            .is_some_and(|n| n.text.starts_with("exit") && n.text != "exit 0"),
        _ => false,
    })
}

/// Judges a finished run of `cmd`. `None` when it ran no check that counts.
/// `tests` says the planned check runs tests, so a build alone is not enough.
pub(crate) fn judge(cmd: &str, ok: bool, output: &str, tests: bool) -> Option<Outcome> {
    let segs = segments(cmd);
    let checks: Vec<usize> = (0..segs.len())
        .filter(|&i| kind(segs[i].text).is_some())
        .collect();
    if checks.is_empty() {
        return None;
    }
    let out = clean(output);
    let failed = FAILED.is_match(&out);
    let counts: Vec<usize> = checks
        .iter()
        .copied()
        .filter(|&i| !tests || runs_tests(segs[i].text))
        .collect();
    let Some(&at) = counts.last() else {
        // A failed build still undoes an earlier pass.
        return Some(if !ok || failed {
            Outcome::Failed
        } else {
            Outcome::Unknown
        });
    };
    let holds = code_holds(&segs, at);
    if !ok {
        // `cargo test && something` may have failed later on.
        let later = segs[at].next == "&&" && at + 1 < segs.len();
        if later && !failed && PASSED.is_match(&out) {
            return Some(Outcome::Passed);
        }
        return Some(if holds || failed {
            Outcome::Failed
        } else {
            Outcome::Unknown
        });
    }
    let tested = runs_tests(segs[at].text);
    if tested && ran_nothing(&out) {
        return Some(Outcome::Unknown);
    }
    if holds {
        return Some(Outcome::Passed);
    }
    if failed {
        return Some(Outcome::Failed);
    }
    let shown = if tested {
        PASSED.is_match(&out)
    } else {
        BUILT.is_match(&out) || PASSED.is_match(&out)
    };
    Some(if shown {
        Outcome::Passed
    } else {
        Outcome::Unknown
    })
}

impl Manual {
    pub(super) fn strict(&self) -> bool {
        self.on
    }
}

impl EditVerifyState {
    pub(super) fn judge_strictly(&mut self, session: &str) {
        self.manual.on = crate::code_guard::is_project_chat(session);
        self.manual.session = session.to_string();
    }

    pub(super) fn manual_reset(&mut self) {
        self.manual.pending.clear();
    }

    fn plans_tests(&self, workspace: &Path) -> bool {
        self.detect(workspace, &self.edited_paths)
            .is_some_and(|d| segments(&d.command).iter().any(|s| runs_tests(s.text)))
    }

    /// Records a shell command the model ran, with what it printed.
    pub(crate) fn note_manual_run(
        &mut self,
        workspace: &Path,
        command: &str,
        ok: bool,
        output: &str,
    ) {
        if !self.manual.on {
            self.note_manual_command(command, ok);
            return;
        }
        if self.edit_gen == 0 {
            return;
        }
        let known = segments(command).iter().any(|s| kind(s.text).is_some());
        if ok && is_lint_command(command) {
            self.open_lint = None;
        }
        if !self.manual.pending.is_empty() {
            let hub = crate::tasks::hub_for(&self.manual.session);
            self.settle_finished(workspace, &hub);
        }
        if !known {
            if ok && task_of(output).is_none() {
                if self.manual_candidates.len() >= 16 {
                    self.manual_candidates.remove(0);
                }
                self.manual_candidates.push(command.trim().to_string());
            }
            return;
        }
        if let Some(id) = task_of(output) {
            self.manual.pending.push((id, command.to_string()));
            return;
        }
        self.settle(workspace, command, ok, output);
    }

    fn settle(&mut self, workspace: &Path, command: &str, ok: bool, output: &str) {
        let mut outcome = judge(command, ok, output, self.plans_tests(workspace));
        if ok
            && outcome == Some(Outcome::Unknown)
            && self
                .detect(workspace, &self.edited_paths)
                .is_some_and(|d| d.command.trim() == command.trim())
            && !ran_nothing(&clean(output))
        {
            outcome = Some(Outcome::Passed);
        }
        match outcome {
            Some(Outcome::Passed) => {
                self.manual_candidates.clear();
                self.mark_verified(command);
            }
            Some(Outcome::Failed) => {
                self.manual_candidates.clear();
                if self.verified_gen == self.edit_gen {
                    self.verified_gen = self.edit_gen - 1;
                    self.last_outcome = None;
                    // The automatic check gets to look once more.
                    self.attempts = self.attempts.min(MAX_ATTEMPTS - 1);
                }
            }
            Some(Outcome::Unknown) | None => {}
        }
    }

    /// Settles the background checks that already ended, so their result
    /// counts before a later command's.
    fn settle_finished(&mut self, workspace: &Path, hub: &crate::tasks::TaskHub) {
        let rows = hub.rows();
        for (id, command) in std::mem::take(&mut self.manual.pending) {
            match rows.iter().find(|r| r.id == id).map(|r| &r.state) {
                Some(TaskState::Running) => self.manual.pending.push((id, command)),
                Some(TaskState::Exited(code)) => {
                    let out = hub.peek(&id).map(|p| p.result).unwrap_or_default();
                    self.settle(workspace, &command, *code == 0, &out);
                }
                Some(TaskState::Killed) | None => {}
            }
        }
    }

    /// Waits for background checks, up to the planned check's time limit.
    pub(crate) fn await_pending(
        &mut self,
        workspace: &Path,
        hub: Option<&crate::tasks::TaskHub>,
        stop: &dyn Fn() -> bool,
    ) {
        let pending = std::mem::take(&mut self.manual.pending);
        let Some(hub) = hub.filter(|_| !pending.is_empty()) else {
            return;
        };
        let kind = self
            .detect(workspace, &self.edited_paths)
            .map_or("", |d| d.kind);
        let limit = Duration::from_millis(super::timeouts::timeout_ms(workspace, kind));
        let deadline = Instant::now() + limit;
        for (id, command) in pending {
            loop {
                let state = hub.rows().into_iter().find(|r| r.id == id).map(|r| r.state);
                match state {
                    Some(TaskState::Running) => {
                        if Instant::now() >= deadline || stop() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Some(TaskState::Exited(code)) => {
                        let out = hub.peek(&id).map(|p| p.result).unwrap_or_default();
                        self.settle(workspace, &command, code == 0, &out);
                        break;
                    }
                    Some(TaskState::Killed) | None => break,
                }
            }
        }
    }
}
