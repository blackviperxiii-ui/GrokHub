//! Running a workflow's gates ([`nyx_core::workflow`]): the hard-class
//! lock on gate commands, the rule that a reviewer is never the doer, a
//! person's check that waits for an answer, and the checks that run here
//! (a command, a file, CI on GitHub, a screenshot against its reference).
//! Each one ends in a [`Proof`] for the step, or waits without counting as a
//! failed check.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nyx_core::workflow::{Gate, GateKind, Proof, Template, Verdict};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::board_github::{GhCall, GithubCall};
use crate::harness::{GateOutcome, HardHit, Step};
use crate::repair::repair_hit;

/// A command gate is killed after this long.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Output a command gate keeps, per stream.
const OUTPUT_CAP: usize = 64 * 1024;
/// Lines of output kept as evidence.
const TAIL_LINES: usize = 6;
/// A pixel differs when any channel moved by more than this.
const PIXEL_TOLERANCE: u8 = 16;

/// A gate command that is a hard-class action must be marked risky (it runs
/// behind its auto-backup), and one that changes clocks or installs a driver
/// anti-cheats flag is refused outright.
pub fn command_check(step: &str, run: &str, risky: bool) -> Result<(), String> {
    if let Some(reason) = crate::repair::repair_floor(run) {
        return Err(format!(
            "step \"{step}\" runs a command {product} never runs ({reason})",
            product = nyx_core::brand::product_name()
        ));
    }
    match repair_hit(run) {
        HardHit::Class(c) if !risky => Err(format!(
            "step \"{step}\" is a hard-class action ({}) and must be marked risky; it runs behind its auto-backup",
            c.label()
        )),
        _ => Ok(()),
    }
}

/// [`command_check`] on every command gate of `t`: a shipped or saved
/// workflow is refused when one fails.
pub fn lock_check(t: &Template) -> Result<(), String> {
    for s in &t.steps {
        if let Gate::Command { run, risky, .. } = &s.gate {
            command_check(&s.name, run, *risky)?;
        }
    }
    Ok(())
}

/// The session and model a step ran in, or a reviewer runs in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Who {
    pub session: String,
    pub model: String,
}

/// A reviewer is never the doer: it has its own session and another model.
pub fn reviewer_check(doer: &Who, reviewer: &Who) -> Result<(), String> {
    let (session, model) = (reviewer.session.trim(), reviewer.model.trim());
    if session.is_empty() || model.is_empty() {
        return Err("A review needs its own session and model.".into());
    }
    if session == doer.session.trim() {
        return Err("The reviewer can't use the session that did the work.".into());
    }
    if model.eq_ignore_ascii_case(doer.model.trim()) {
        return Err(format!(
            "The reviewer can't use {model}, the model that did the work."
        ));
    }
    Ok(())
}

/// The model to review with: the gate's own when it names one, else the
/// first model GrokHub offers that isn't the doer's.
pub fn reviewer_model(doer_model: &str, wanted: &str) -> Result<String, String> {
    let wanted = wanted.trim();
    if !wanted.is_empty() {
        return Ok(wanted.to_string());
    }
    [
        nyx_core::model_for_mode("deep"),
        nyx_core::model_for_mode("fast"),
        nyx_core::DEFAULT_MODEL,
    ]
    .into_iter()
    .find(|m| !m.eq_ignore_ascii_case(doer_model.trim()))
    .map(str::to_string)
    .ok_or_else(|| "No other model is set up to review this step.".to_string())
}

/// What the reviewer is asked: the step, what done means, the gate's
/// question, and the one-line verdict to answer with.
pub fn review_prompt(card: &str, step: &str, done_when: &str, ask: &str, work: &str) -> String {
    format!(
        "You are checking someone else's work. You did not do it. Read only; change nothing.\n\
         Card: {card}\nStep: {step}\nDone when: {done_when}\nQuestion: {ask}\n\n\
         The work so far:\n{work}\n\n\
         Answer with one first line, `PASS: <reason>` or `FAIL: <what is wrong>`, then any detail."
    )
}

/// The reviewer's verdict from its first `PASS:` or `FAIL:` line. Anything
/// else fails: a review that gives no verdict passes nothing.
pub fn parse_review(text: &str, by: &str) -> Proof {
    let verdict = text.lines().find_map(|l| {
        let l = l.trim_matches(['*', '`', '_', ' ', '\t']);
        let (head, rest) = (l.get(..5)?, l.get(5..)?.trim().to_string());
        match head.to_ascii_uppercase().as_str() {
            "PASS:" => Some((Verdict::Pass, rest)),
            "FAIL:" => Some((Verdict::Fail, rest)),
            _ => None,
        }
    });
    let (verdict, reason) = match verdict {
        Some((v, r)) if !r.is_empty() => (v, r),
        Some((v, _)) => (
            v,
            match v {
                Verdict::Pass => "the reviewer passed it".into(),
                Verdict::Fail => "the reviewer failed it".into(),
            },
        ),
        None => (Verdict::Fail, "the reviewer gave no PASS or FAIL".into()),
    };
    Proof::new(GateKind::Reviewer, verdict, &reason, by).with_evidence(vec![tail(text)])
}

/// One doer turn in a workflow card's chat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DoerTurn {
    pub step: usize,
    /// What the doer wrote, oldest first.
    pub replies: Vec<String>,
    /// The files its edits changed, oldest first.
    pub files: Vec<String>,
}

/// The doer turns in a card's saved chat, oldest first. What follows a work
/// order belongs to its step until the next order, so a resumed turn and a
/// follow-up you typed count too.
pub fn doer_turns(chat: &crate::SessionInfo) -> Vec<DoerTurn> {
    use crate::ShownRow;
    let mut turns: Vec<DoerTurn> = Vec::new();
    let mut pending: Vec<(String, Vec<String>)> = Vec::new();
    for row in crate::shown_rows(chat) {
        if let ShownRow::Message { role: "user", text } = &row {
            if let Some(step) = nyx_core::workflow::drive::order_step(text) {
                turns.push(DoerTurn {
                    step,
                    ..DoerTurn::default()
                });
                pending.clear();
            }
            continue;
        }
        let Some(turn) = turns.last_mut() else {
            continue;
        };
        match row {
            ShownRow::Message { text, .. } => turn.replies.push(text.trim().to_string()),
            ShownRow::Call {
                call_id,
                name,
                arguments,
            } => {
                let files = changed_files(&name, &arguments);
                if !files.is_empty() {
                    pending.push((call_id, files));
                }
            }
            ShownRow::Output {
                call_id, failed, ..
            } => {
                let Some(at) = pending.iter().rposition(|(id, _)| *id == call_id) else {
                    continue;
                };
                let (_, files) = pending.remove(at);
                if !failed {
                    for f in files {
                        if !turn.files.contains(&f) {
                            turn.files.push(f);
                        }
                    }
                }
            }
            ShownRow::Thought(_) => {}
        }
    }
    turns
}

fn changed_files(name: &str, arguments: &str) -> Vec<String> {
    use crate::tools::file_ops;
    if name != "use_tool" && !file_ops::is_file_change(name) {
        return Vec::new();
    }
    let Ok(args) = serde_json::from_str::<Value>(arguments) else {
        return Vec::new();
    };
    let (name, args) = if name == "use_tool" {
        (
            args["name"].as_str().unwrap_or("").trim(),
            &args["arguments"],
        )
    } else {
        (name, &args)
    };
    file_ops::changes(name, args)
        .into_iter()
        .map(|(path, _)| path)
        .filter(|path| !path.is_empty())
        .collect()
}

/// A person's check: parked until you answer, however long that takes, and
/// never passed on its own.
pub fn resolve_human(ask: &str, answer: Option<bool>) -> GateOutcome {
    match answer {
        Some(true) => GateOutcome::Allow,
        Some(false) => GateOutcome::Refuse {
            reason: "you said no".into(),
        },
        None => GateOutcome::Park {
            reason: ask.to_string(),
            hard: None,
            needs_user: true,
        },
    }
}

/// A person's answer as the step's proof, or `None` while it waits.
pub fn human_proof(outcome: &GateOutcome) -> Option<Proof> {
    match outcome {
        GateOutcome::Allow => Some(Proof::new(
            GateKind::Human,
            Verdict::Pass,
            "you said yes",
            "you",
        )),
        GateOutcome::AutoBackup { reason, .. } => Some(Proof::new(
            GateKind::Human,
            Verdict::Pass,
            reason,
            "auto-backup",
        )),
        GateOutcome::Refuse { reason } => {
            Some(Proof::new(GateKind::Human, Verdict::Fail, reason, "you"))
        }
        GateOutcome::Park { .. } => None,
    }
}

/// What running a gate here came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateRun {
    /// Checked: the step's proof, pass or fail.
    Done(Proof),
    /// Not checked yet and not a failure (CI still running).
    Wait { reason: String },
    /// Won't run as written (a hard-class command not marked risky, or one
    /// its rail refuses). No attempt is counted.
    Refused(String),
}

/// Where a gate runs: the folder for its commands and paths, and GitHub for
/// CI.
pub struct GateCtx<'a> {
    pub cwd: &'a Path,
    pub github: &'a dyn GithubCall,
}

/// Run a command, file, CI or screenshot gate whose `{name}` values are filled
/// in. A reviewer or a person's check is the caller's: it needs a model
/// session or your answer.
pub fn run_gate(step: &str, gate: &Gate, ctx: &GateCtx) -> GateRun {
    match gate {
        Gate::Command {
            run,
            expect,
            risky,
            stays_up_s,
        } => {
            if let Err(e) = command_check(step, run, *risky) {
                return GateRun::Refused(e);
            }
            if *risky {
                if let Err(e) = risky_rail(run, ctx.cwd) {
                    return GateRun::Refused(e);
                }
            }
            let timeout = match stays_up_s {
                0 => COMMAND_TIMEOUT,
                s => Duration::from_secs(u64::from(*s)),
            };
            let mut proof = command_proof(&run_shell(run, ctx.cwd, timeout), expect, *stays_up_s);
            if let Some(sha) = git_head_sha(ctx.cwd) {
                proof = proof.with_artifact_version(sha);
            }
            GateRun::Done(proof)
        }
        Gate::FileExists { path } => GateRun::Done(file_proof(&resolve(ctx.cwd, path))),
        Gate::CiGreen { target } => ci_green(ctx.github, target),
        Gate::ScreenshotDiff {
            shot,
            reference,
            max_diff_pct,
        } => GateRun::Done(screenshot_proof(
            &resolve(ctx.cwd, shot),
            &resolve(ctx.cwd, reference),
            *max_diff_pct,
        )),
        Gate::Reviewer { .. } | Gate::Human { .. } => {
            GateRun::Refused("This check is run by a reviewer or by you.".into())
        }
    }
}

/// A risky command goes through the same hard gate as a shell step: run,
/// run behind a verified auto-backup, or refused with the rail's reason.
fn risky_rail(run: &str, cwd: &Path) -> Result<(), String> {
    const SHELL: &str = "run_terminal_command";
    let args = serde_json::json!({ "command": run }).to_string();
    match crate::harness::decide(Step::Tool {
        name: SHELL,
        arguments: &args,
    }) {
        GateOutcome::Allow => Ok(()),
        GateOutcome::AutoBackup { class, .. } => crate::harness::prepare_tool_backup(
            &crate::perm::config_dir(),
            Some(cwd),
            class,
            SHELL,
            &args,
        )
        .map(|_| ())
        .map_err(|e| format!("Auto-backup failed before execution: {e}")),
        GateOutcome::Refuse { reason } | GateOutcome::Park { reason, .. } => Err(reason),
    }
}

fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let p = Path::new(path.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

/// How a command gate's run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellRun {
    Done { code: Option<i32>, output: String },
    TimedOut { output: String },
    Missing(String),
}

/// Kill the gate's whole process group: its shell and any grandchildren it spawned.
#[cfg(unix)]
fn kill_tree(pid: u32) {
    let _ = nyx_core::proc_util::output_within(
        nyx_core::proc_util::command("kill").args(["-KILL", "--", &format!("-{pid}")]),
        Duration::from_secs(10),
        4 * 1024,
    );
}

/// Kill the gate's shell and every process under it on Windows.
#[cfg(not(unix))]
fn kill_tree(pid: u32) {
    let mut c = nyx_core::proc_util::command("taskkill");
    c.args(["/PID", &pid.to_string(), "/T", "/F"]);
    let _ = nyx_core::proc_util::output_within(&mut c, Duration::from_secs(10), 4 * 1024);
}

/// Run `command` in the platform shell in `cwd`, killed at `timeout`, each
/// stream capped.
pub fn run_shell(command: &str, cwd: &Path, timeout: Duration) -> ShellRun {
    let mut cmd = if cfg!(windows) {
        let mut c = nyx_core::proc_util::command("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c
    } else {
        let mut c = nyx_core::proc_util::command("sh");
        c.args(["-c", command]);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            c.process_group(0);
        }
        c
    };
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    nyx_core::proc_util::hide_windows_console(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ShellRun::Missing(e.to_string()),
    };
    let sink = Arc::new(Mutex::new(Vec::new()));
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut pipe| {
        let sink = Arc::clone(&sink);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                if let Ok(mut b) = sink.lock() {
                    let room = (2 * OUTPUT_CAP).saturating_sub(b.len());
                    b.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        })
    })
    .collect();
    let start = Instant::now();
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code()),
            Ok(None) if start.elapsed() >= timeout => {
                kill_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return ShellRun::Missing(e.to_string()),
        }
    };
    for r in readers {
        let _ = r.join();
    }
    let bytes = sink.lock().map(|b| b.clone()).unwrap_or_default();
    let output = nyx_core::redact_secrets(&String::from_utf8_lossy(&bytes));
    let (output, _) = nyx_core::redact_pii(&output);
    match code {
        Some(code) => ShellRun::Done { code, output },
        None => ShellRun::TimedOut { output },
    }
}

/// The last few non-empty lines of `text`.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

/// A command gate's verdict. With `stays_up_s`, still running at the end is
/// the pass; otherwise exit 0, and the output matches `expect` when one is set.
pub fn command_proof(run: &ShellRun, expect: &str, stays_up_s: u32) -> Proof {
    let (verdict, reason, output) = match run {
        ShellRun::Missing(e) => (
            Verdict::Fail,
            format!("it could not start: {e}"),
            String::new(),
        ),
        ShellRun::TimedOut { output } if stays_up_s > 0 => (
            Verdict::Pass,
            format!("still running after {stays_up_s}s"),
            output.clone(),
        ),
        ShellRun::TimedOut { output } => (
            Verdict::Fail,
            format!("no result after {}s", COMMAND_TIMEOUT.as_secs()),
            output.clone(),
        ),
        ShellRun::Done { code, output } if stays_up_s > 0 => (
            Verdict::Fail,
            format!("it stopped before {stays_up_s}s (exit {})", exit(*code)),
            output.clone(),
        ),
        ShellRun::Done {
            code: Some(0),
            output,
        } => match expect_match(expect, output) {
            Ok(()) => (Verdict::Pass, "exit 0".to_string(), output.clone()),
            Err(e) => (Verdict::Fail, e, output.clone()),
        },
        ShellRun::Done { code, output } => (
            Verdict::Fail,
            format!("exit {}", exit(*code)),
            output.clone(),
        ),
    };
    let evidence = Some(tail(&output))
        .filter(|t| !t.is_empty())
        .into_iter()
        .collect();
    Proof::new(GateKind::Command, verdict, &reason, "shell").with_evidence(evidence)
}

fn exit(code: Option<i32>) -> String {
    code.map_or_else(|| "signal".to_string(), |c| c.to_string())
}

fn expect_match(expect: &str, output: &str) -> Result<(), String> {
    if expect.is_empty() {
        return Ok(());
    }
    let re = regex::Regex::new(expect).map_err(|e| format!("expect is not a valid regex: {e}"))?;
    if re.is_match(output) {
        Ok(())
    } else {
        Err(format!(
            "exit 0, but the output has no match for `{expect}`"
        ))
    }
}

/// Returns the trimmed `git rev-parse HEAD` commit SHA in `cwd`, if available.
fn git_head_sha(cwd: &Path) -> Option<String> {
    let mut cmd = nyx_core::proc_util::command("git");
    cmd.args(["rev-parse", "HEAD"]).current_dir(cwd);
    let out = nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(5), 256)?;
    let sha = out.trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

/// Files hashed for one [`paths_version`] at most.
const VERSION_FILES: usize = 5000;

/// One artifact version for everything under `paths` (each relative to
/// `cwd`): SHA-256 over every file's path and its own SHA-256, in path
/// order, a missing path counted as missing. `None` when `paths` is empty.
pub fn paths_version(cwd: &Path, paths: &[String]) -> Option<String> {
    let paths: Vec<&str> = paths
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    if paths.is_empty() {
        return None;
    }
    let mut files = Vec::new();
    for path in &paths {
        collect_files(&resolve(cwd, path), &mut files);
    }
    files.sort();
    files.dedup();
    files.truncate(VERSION_FILES);
    let mut hash = Sha256::new();
    for file in &files {
        hash.update(file.to_string_lossy().as_bytes());
        hash.update(file_sha256(file).as_deref().unwrap_or("missing").as_bytes());
    }
    for path in &paths {
        if !resolve(cwd, path).exists() {
            hash.update(format!("{path}:missing").as_bytes());
        }
    }
    Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn collect_files(path: &Path, out: &mut Vec<PathBuf>) {
    if out.len() >= VERSION_FILES {
        return;
    }
    if path.is_file() {
        out.push(path.to_path_buf());
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if child.file_name().is_some_and(|n| n == ".git") {
            continue;
        }
        collect_files(&child, out);
    }
}

/// Computes lowercase hex SHA-256 of the file bytes at `path`.
fn file_sha256(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let digest = Sha256::digest(&bytes);
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn file_proof(path: &Path) -> Proof {
    let shown = path.display().to_string();
    if path.exists() {
        let mut proof = Proof::new(
            GateKind::FileExists,
            Verdict::Pass,
            "the file is there",
            "disk",
        )
        .with_evidence(vec![shown]);
        if let Some(hash) = file_sha256(path) {
            proof = proof.with_artifact_version(hash);
        }
        proof
    } else {
        Proof::new(
            GateKind::FileExists,
            Verdict::Fail,
            "no file at that path",
            "disk",
        )
        .with_evidence(vec![shown])
    }
}

/// `owner/repo#123` (a pull request) or `owner/repo@ref`.
fn ci_target(target: &str) -> Result<(String, String, CiRef), String> {
    let bad = || format!("`{target}` is not owner/repo#123 or owner/repo@ref.");
    let (repo, at) = if let Some((r, n)) = target.trim().split_once('#') {
        (r, CiRef::Pull(n.parse::<u64>().map_err(|_| bad())?))
    } else if let Some((r, git_ref)) = target.trim().split_once('@') {
        (r, CiRef::Ref(git_ref.to_string()))
    } else {
        return Err(bad());
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let (owner, name) = repo.split_once('/').ok_or_else(bad)?;
    if !ok(owner) || !ok(name) {
        return Err(bad());
    }
    if let CiRef::Ref(r) = &at {
        if r.is_empty()
            || !r
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
        {
            return Err(bad());
        }
    }
    Ok((owner.to_string(), name.to_string(), at))
}

enum CiRef {
    Pull(u64),
    Ref(String),
}

/// Every check run on the pull request's head (or the ref) finished as a
/// success, neutral or skip. Read-only: two GETs.
pub fn ci_green(github: &dyn GithubCall, target: &str) -> GateRun {
    let (owner, repo, at) = match ci_target(target) {
        Ok(t) => t,
        Err(e) => return GateRun::Refused(e),
    };
    let get = |path: String| {
        github.call(&GhCall {
            method: "GET",
            path,
            body: None,
        })
    };
    let sha = match at {
        CiRef::Ref(r) => r,
        CiRef::Pull(n) => match get(format!("/repos/{owner}/{repo}/pulls/{n}")) {
            Ok(v) => match v["head"]["sha"].as_str() {
                Some(s) => s.to_string(),
                None => {
                    return GateRun::Wait {
                        reason: "GitHub sent no head commit".into(),
                    }
                }
            },
            Err(e) => return GateRun::Wait { reason: e },
        },
    };
    match get(format!(
        "/repos/{owner}/{repo}/commits/{sha}/check-runs?per_page=100"
    )) {
        Ok(v) => ci_proof(&v, target, &sha),
        Err(e) => GateRun::Wait { reason: e },
    }
}

fn ci_proof(runs: &Value, target: &str, head_sha: &str) -> GateRun {
    let list = runs["check_runs"].as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return GateRun::Wait {
            reason: "no checks have started yet".into(),
        };
    }
    let name = |r: &Value| r["name"].as_str().unwrap_or("a check").to_string();
    let running: Vec<String> = list
        .iter()
        .filter(|r| r["status"].as_str() != Some("completed"))
        .map(name)
        .collect();
    if !running.is_empty() {
        return GateRun::Wait {
            reason: format!("{} of {} checks still running", running.len(), list.len()),
        };
    }
    let failed: Vec<String> = list
        .iter()
        .filter(|r| {
            !matches!(
                r["conclusion"].as_str(),
                Some("success" | "neutral" | "skipped")
            )
        })
        .map(|r| {
            format!(
                "{}: {}",
                name(r),
                r["conclusion"].as_str().unwrap_or("unknown")
            )
        })
        .collect();
    let proof = if failed.is_empty() {
        Proof::new(
            GateKind::CiGreen,
            Verdict::Pass,
            &format!("all {} checks passed", list.len()),
            "GitHub",
        )
    } else {
        Proof::new(
            GateKind::CiGreen,
            Verdict::Fail,
            &format!("{} of {} checks failed", failed.len(), list.len()),
            "GitHub",
        )
    };
    let mut evidence = vec![target.to_string()];
    evidence.extend(failed.into_iter().take(3));
    GateRun::Done(
        proof
            .with_evidence(evidence)
            .with_artifact_version(head_sha),
    )
}

/// `shot` against `reference`: the share of pixels where any channel moved by
/// more than [`PIXEL_TOLERANCE`] must be at most `max_diff_pct`.
pub fn screenshot_proof(shot: &Path, reference: &Path, max_diff_pct: u8) -> Proof {
    let fail = |reason: String| {
        Proof::new(GateKind::ScreenshotDiff, Verdict::Fail, &reason, "pixels")
            .with_evidence(vec![shot.display().to_string()])
    };
    let open = |p: &Path| image::open(p).map(|i| i.to_rgba8());
    let (a, b) = match (open(shot), open(reference)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) => return fail(format!("the screenshot won't open: {e}")),
        (_, Err(e)) => return fail(format!("the reference won't open: {e}")),
    };
    if a.dimensions() != b.dimensions() {
        let (w, h) = a.dimensions();
        let (rw, rh) = b.dimensions();
        return fail(format!("it is {w}x{h}; the reference is {rw}x{rh}"));
    }
    let total = u64::from(a.width()) * u64::from(a.height());
    let differ = a
        .pixels()
        .zip(b.pixels())
        .filter(|(p, q)| {
            p.0.iter()
                .zip(q.0.iter())
                .any(|(x, y)| x.abs_diff(*y) > PIXEL_TOLERANCE)
        })
        .count() as u64;
    let tenths = (differ * 1000).checked_div(total).unwrap_or(0);
    let reason = format!("{}.{}% of pixels differ", tenths / 10, tenths % 10);
    let verdict = if differ * 100 <= u64::from(max_diff_pct) * total {
        Verdict::Pass
    } else {
        Verdict::Fail
    };
    let mut proof = Proof::new(
        GateKind::ScreenshotDiff,
        verdict,
        &format!("{reason} (at most {max_diff_pct}%)"),
        "pixels",
    )
    .with_evidence(vec![
        shot.display().to_string(),
        format!("{differ} of {total} pixels"),
    ]);
    if let Some(hash) = file_sha256(shot) {
        proof = proof.with_artifact_version(hash);
    }
    proof
}

#[cfg(test)]
mod tests;
