//! Work orders the harness fills in for a project chat's helper, from a plain
//! prompt or from an order that leaves fields out. Such an order may change
//! what its task needs, and its check follows what the helper changed: the
//! project's own tests for code, a judge for anything else.

use std::path::Path;

use nyx_core::work_item::{StepStatus, WorkStep};
use nyx_core::workflow::{GateKind, Proof, Verdict};
use serde_json::{json, Value};

use super::{missing, parse, Check, WorkOrder};
use crate::edit_verify::VerifyCommand;
use crate::order_check::{Checked, Ctx};
use crate::post_check::Ran;
use crate::skills::clip_chars;

/// What the harness filled in for an order in a project chat. The fields the
/// lead sent stay as sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Filled {
    /// The order named no target: its helper may change what the task needs.
    pub target: bool,
    /// The order named no check: [`check_filled`] picks one from what the
    /// helper changed.
    pub check: bool,
}

/// Paths taken from one prompt.
const NAMED_FILES: usize = 12;
/// Characters of a filled order's title.
const TITLE_CHARS: usize = 80;
/// Characters of the goal a judge criterion repeats.
const ASK_CHARS: usize = 1500;
/// Characters of files the judge reads.
const FILES_CLIP: usize = 8000;

const CHANGE_VERBS: &[&str] = &[
    "add",
    "build",
    "change",
    "convert",
    "create",
    "delete",
    "edit",
    "extend",
    "extract",
    "fix",
    "implement",
    "make",
    "migrate",
    "modify",
    "move",
    "patch",
    "port",
    "refactor",
    "remove",
    "rename",
    "replace",
    "rewrite",
    "split",
    "update",
    "upgrade",
    "wire",
    "write",
];
const LOOK_VERBS: &[&str] = &[
    "analyze",
    "analyse",
    "audit",
    "check",
    "compare",
    "describe",
    "explain",
    "explore",
    "find",
    "identify",
    "inspect",
    "investigate",
    "list",
    "locate",
    "look",
    "read",
    "research",
    "review",
    "search",
    "summarize",
    "trace",
];

/// Whether a prompt's first verb asks for a change.
fn asks_change(prompt: &str) -> bool {
    prompt
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::to_lowercase)
        .find_map(|word| {
            let word = word.as_str();
            if CHANGE_VERBS.contains(&word) {
                Some(true)
            } else if LOOK_VERBS.contains(&word) {
                Some(false)
            } else {
                None
            }
        })
        .unwrap_or(false)
}

/// `path` from the project's root, with forward slashes. `None` outside it.
fn inside(workspace: &Path, path: &str) -> Option<String> {
    let path = path.trim().replace('\\', "/");
    let root = workspace.to_string_lossy().replace('\\', "/");
    let rel = match path
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|rest| rest.strip_prefix('/'))
    {
        Some(rest) => rest,
        None if path.starts_with('/') || path.get(1..2) == Some(":") => return None,
        None => path.as_str(),
    };
    let rel = rel.trim_start_matches("./");
    (!rel.is_empty() && !rel.split('/').any(|part| part == "..")).then(|| rel.to_string())
}

/// The project files a prompt names: paths that exist, or that look like a
/// source file to be made.
fn named_files(workspace: &Path, prompt: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in prompt.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;*".contains(c)) {
        let word = raw.trim_end_matches(['.', ':', '!', '?']);
        // `src/lib.rs:42` names the file.
        let word = match word.rsplit_once(':') {
            Some((path, line)) if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit()) => {
                path
            }
            _ => word,
        };
        if word.len() < 3 || word.contains("://") || !(word.contains('.') || word.contains('/')) {
            continue;
        }
        let Some(rel) = inside(workspace, word) else {
            continue;
        };
        let full = workspace.join(&rel);
        let named = full.is_file()
            || (rel.contains('/')
                && crate::edit_verify::is_code_path(&rel)
                && full.parent().is_some_and(Path::is_dir));
        if named && !out.contains(&rel) {
            out.push(rel);
            if out.len() == NAMED_FILES {
                break;
            }
        }
    }
    out
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn judge_check(goal: &str) -> Check {
    Check::Judge {
        ask: format!(
            "The helper carried out this task and its reply reports the outcome: {}",
            clip_chars(&flat(goal), ASK_CHARS)
        ),
        model: String::new(),
    }
}

fn command(run: &str) -> Check {
    Check::Command {
        run: run.to_string(),
        expect: String::new(),
        risky: false,
    }
}

/// The project's own check for changes to `paths`, when it can run here.
fn detected(workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
    let found = if paths.iter().any(|p| crate::edit_verify::is_code_path(p)) {
        crate::edit_verify::detect_command(workspace, paths)?
    } else if paths.is_empty() {
        crate::edit_verify::plan_project_check(workspace)?
    } else {
        return None;
    };
    runnable(workspace, &found).then_some(found)
}

/// A Node project's check needs its installed dependencies; without them it
/// fails for that alone, or downloads a tool nobody asked for.
fn runnable(workspace: &Path, found: &VerifyCommand) -> bool {
    if !matches!(found.kind, "npm-test" | "tsc") || workspace.join("node_modules").is_dir() {
        return true;
    }
    let manifest: Value = std::fs::read_to_string(workspace.join("package.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    found.kind != "tsc"
        && ["dependencies", "devDependencies"].iter().all(|key| {
            manifest
                .get(key)
                .and_then(Value::as_object)
                .is_none_or(|deps| deps.is_empty())
        })
}

/// A work order for a project chat's helper, with what `value` leaves out
/// filled in: a title, a markdown report, and a check. `value` needs only a
/// goal. A complete order comes back as [`parse`] reads it.
pub(crate) fn fill(
    workspace: &Path,
    value: &Value,
    description: &str,
) -> Result<(WorkOrder, Filled), String> {
    let gaps = missing(value);
    if !value.is_object() || gaps.is_empty() || gaps.contains(&"goal") {
        return parse(value).map(|order| (order, Filled::default()));
    }
    let mut value = value.clone();
    let goal = value["goal"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_string();
    let filled = Filled {
        target: gaps.contains(&"target"),
        check: gaps.contains(&"acceptance"),
    };
    if gaps.contains(&"report.format") {
        match value.get_mut("report") {
            Some(Value::Object(report)) => {
                report.insert("format".into(), json!("markdown"));
            }
            None | Some(Value::Null) => value["report"] = json!({"format": "markdown"}),
            Some(_) => {}
        }
    }
    if filled.target && value.get("target").is_none_or(Value::is_null) {
        value["target"] = json!({});
    }
    let unset = |key: &str| match value.get(key) {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => items.is_empty(),
        Some(_) => false,
    };
    if filled.check && unset("acceptance") {
        value["acceptance"] = json!([]);
    }
    let mut order: WorkOrder =
        serde_json::from_value(value).map_err(|err| format!("work_order is not valid: {err}"))?;
    for (at, check) in order.acceptance.iter().enumerate() {
        if let Check::Command { run, risky, .. } = check {
            crate::workflow_gate::command_check(&format!("acceptance {}", at + 1), run, *risky)?;
        }
    }
    if order.title.trim().is_empty() {
        let raw = match description.trim() {
            "" => goal.lines().next().unwrap_or_default().trim(),
            given => given,
        };
        order.title = clip_chars(raw, TITLE_CHARS);
    }
    let files = if filled.target {
        let files = named_files(workspace, &goal);
        for file in &files {
            if !order.context.files.contains(file) {
                order.context.files.push(file.clone());
            }
        }
        files
    } else {
        order.target.writes.clone()
    };
    if filled.check {
        let explicit = order.verify.trim().to_string();
        let check = if !explicit.is_empty() {
            crate::workflow_gate::command_check("verify", &explicit, false)?;
            command(&explicit)
        } else if (filled.target && asks_change(&goal)) || !order.target.writes.is_empty() {
            detected(workspace, &files)
                .map_or_else(|| judge_check(&goal), |found| command(&found.command))
        } else {
            judge_check(&goal)
        };
        order.acceptance = vec![check];
    }
    Ok((order, filled))
}

/// Whether [`check_filled`] will run the project's check on code a helper
/// changes in `workspace`.
pub(crate) fn checks_code(
    order: &WorkOrder,
    filled: Filled,
    workspace: &Path,
    may_run: &dyn Fn(&str) -> bool,
) -> bool {
    filled.check
        && order.verify.trim().is_empty()
        && detected(workspace, &[]).is_some_and(|found| may_run(&found.command))
}

impl WorkOrder {
    /// The task text of an order the harness filled in. The check it names
    /// follows what the helper changes.
    pub(crate) fn render_filled(&self, filled: Filled) -> String {
        let mut text = self.render();
        if filled.check && self.verify.trim().is_empty() {
            let shown = format!(
                "Done when every check passes:\n- {}",
                self.acceptance
                    .iter()
                    .map(Check::line)
                    .collect::<Vec<_>>()
                    .join("\n- ")
            );
            let rule = match self.acceptance.first() {
                Some(check @ Check::Command { .. }) => format!(
                    "Done when the task is finished and {} after your last change. If you \
                     change no code, a reviewer checks your report.",
                    check.line()
                ),
                _ => "Done when the task is finished. A reviewer checks your report against \
                      what your tool calls did; code you change must pass the project's tests."
                    .to_string(),
            };
            text = text.replace(&shown, &rule);
        }
        text
    }
}

/// What a filled order's helper did, from its run's record.
pub(crate) struct Did<'a> {
    pub changed: &'a [String],
    pub ran: &'a [Ran],
    /// Whether the helper's own rules let this command run.
    pub may_run: &'a dyn Fn(&str) -> bool,
    pub halted: &'a dyn Fn() -> bool,
}

/// Checks a helper's finished work on an order whose check the harness
/// filled in. Code it changed must pass the project's check; other work, and
/// work whose check can't run here, goes to the judge. Returns the order
/// with the checks that ran.
pub(crate) fn check_filled(
    order: &WorkOrder,
    filled: Filled,
    ctx: &Ctx,
    said: &str,
    did: &Did<'_>,
    usage: &mut crate::Usage,
) -> (WorkOrder, Checked) {
    let mut used = order.clone();
    let changed: Vec<String> = did
        .changed
        .iter()
        .filter_map(|path| inside(ctx.cwd, path))
        .filter(|path| ctx.cwd.join(path).is_file())
        .collect();
    if filled.target {
        used.target.writes = changed.clone();
    }
    if !filled.check {
        let checked = crate::order_check::check(&used, ctx, said, usage);
        return (used, checked);
    }
    if !order.verify.trim().is_empty() {
        let checked = crate::order_check::check(&used, ctx, said, usage);
        return (used, checked);
    }
    let version = crate::workflow_gate::paths_version(ctx.cwd, &used.target.writes);
    let stamp = |check: &Check, proof: Proof| {
        let status = match proof.verdict {
            Verdict::Pass => StepStatus::Done,
            _ => StepStatus::Failed,
        };
        let mut step = WorkStep::new(check.line(), status);
        step.gate = Some(check.gate());
        step.attempts = 1;
        step.proof = vec![match &version {
            Some(v) => proof.with_artifact_version(v.clone()),
            None => proof,
        }];
        step
    };
    let mut skipped = String::new();
    let code: Vec<String> = did
        .changed
        .iter()
        .filter_map(|path| inside(ctx.cwd, path))
        .collect();
    if let Some(found) = crate::edit_verify::detect_command(ctx.cwd, &code) {
        let runs = if let Some(ran) = passed_since_change(did.ran, &found) {
            let proof = Proof::new(
                GateKind::Command,
                Verdict::Pass,
                "exit 0 after the helper's last change",
                "shell",
            );
            Ok(vec![(ran.command.trim().to_string(), proof)])
        } else if runnable(ctx.cwd, &found) {
            run_detected(ctx, &code, did)
        } else {
            Err(format!(
                "`{}` needs the project's dependencies installed",
                found.label
            ))
        };
        match runs {
            Ok(runs) if !runs.is_empty() => {
                let mut steps = Vec::new();
                used.acceptance.clear();
                for (run, proof) in runs {
                    let check = command(&run);
                    steps.push(stamp(&check, proof));
                    used.acceptance.push(check);
                }
                let unchecked = None;
                return (used, Checked { steps, unchecked });
            }
            Ok(_) => {}
            Err(why) => skipped = why,
        }
    }
    let check = judge_check(&order.goal);
    used.acceptance = vec![check.clone()];
    let how = how_to_check(ctx.cwd, &used.target.writes, did, &skipped);
    let criteria = crate::judge::order_criteria(&used);
    let verdict = crate::judge::grade(&mut crate::judge::JudgeIn {
        criteria: &criteria,
        model: ctx.model,
        client: ctx.client,
        cancel: ctx.cancel,
        conversation_id: ctx.conversation_id,
        last_assistant: said,
        ran: did.ran,
        written: did.changed,
        usage,
        how_to_check: Some(&how),
    });
    let graded = |verdict, why: &str| Checked {
        steps: vec![stamp(
            &check,
            Proof::new(GateKind::Reviewer, verdict, why, ctx.model),
        )],
        unchecked: None,
    };
    let unchecked = |why: String| Checked {
        steps: Vec::new(),
        unchecked: Some(why),
    };
    let checked = match verdict {
        crate::judge::Verdict::Satisfied => graded(Verdict::Pass, "met"),
        crate::judge::Verdict::Unmet(unmet) => graded(
            Verdict::Fail,
            unmet
                .first()
                .map(|u| u.reason.as_str())
                .filter(|why| !why.is_empty())
                .unwrap_or("not met"),
        ),
        crate::judge::Verdict::Failed(why) => {
            unchecked(format!("the independent judge could not grade it: {why}"))
        }
        crate::judge::Verdict::Cancelled => unchecked("the judge was stopped".into()),
    };
    (used, checked)
}

/// The test run that passed after the helper's last edit, when its last
/// test run since then passed.
fn passed_since_change<'a>(ran: &'a [Ran], found: &VerifyCommand) -> Option<&'a Ran> {
    let from = ran
        .iter()
        .rposition(|r| {
            r.ok && !crate::tools::file_ops::changed_paths_in(&r.name, &r.args).is_empty()
        })
        .map_or(0, |at| at + 1);
    let last = ran[from..]
        .iter()
        .rev()
        .find(|r| r.name == "run_terminal_command" && crate::checkpoint::runs_tests(&r.command))?;
    // `cargo test || true` and `cargo test | tail` say nothing by exit code.
    let plain = !last.command.contains(['|', ';', '\n']);
    (plain
        && last.ok
        && last.ended() == "exit 0"
        && !crate::edit_verify::scope::chose_nothing(found, &last.output))
    .then_some(last)
}

/// Runs the project's checks for `changed`, up to the first that fails.
/// `Err` says why a check could not run at all.
fn run_detected(
    ctx: &Ctx,
    changed: &[String],
    did: &Did<'_>,
) -> Result<Vec<(String, Proof)>, String> {
    use crate::workflow_gate::{command_proof, ShellRun};
    let stop = || ctx.cancel.is_cancelled() || (did.halted)();
    let run = |cmd: &VerifyCommand| {
        if !(did.may_run)(&cmd.command) {
            return Err(format!("this helper's rules don't run `{}`", cmd.label));
        }
        Ok(crate::edit_verify::run_verify(
            ctx.cwd,
            Some(ctx.conversation_id),
            cmd,
            (&stop, &|| false),
        ))
    };
    let mut runs = Vec::new();
    for planned in crate::edit_verify::plan_edit_checks(ctx.cwd, changed) {
        if planned.command.kind == "e2e" {
            continue;
        }
        let mut cmd = planned.command;
        let mut out = run(&cmd)?;
        if let Some(full) = planned.full
            && crate::edit_verify::scope::chose_nothing(&cmd, &out.text)
        {
            cmd = full;
            out = run(&cmd)?;
        }
        let ended = crate::compact::shell_status(Some(&out.text), false);
        let code = ended
            .strip_prefix("exit ")
            .and_then(|code| code.parse::<i32>().ok());
        if out.failed && !ran_and_failed(cmd.kind, code, &out) {
            return Err(format!("`{}` could not run here", cmd.label));
        }
        let proof = if out.failed {
            let output = crate::close_check::cleaned(&out.text);
            command_proof(&ShellRun::Done { code, output }, "", 0)
        } else {
            Proof::new(GateKind::Command, Verdict::Pass, "exit 0", "shell")
        };
        runs.push((cmd.command, proof));
        if out.failed {
            break;
        }
    }
    Ok(runs)
}

/// Whether a failed check ran and found a defect, as opposed to a missing
/// tool, a timeout or a project with no tests.
fn ran_and_failed(kind: &str, code: Option<i32>, out: &crate::tools::ToolOutput) -> bool {
    let Some(code) = code else {
        return false;
    };
    if out.error_kind == Some(crate::tools::ToolErrorKind::Timeout)
        || matches!(code, 126 | 127 | 9009)
        || out.text.contains("is not recognized as")
    {
        return false;
    }
    match kind {
        "pytest" => !matches!(code, 4 | 5) && !out.text.contains("No module named pytest"),
        _ => true,
    }
}

/// The files the helper read.
fn files_read(ran: &[Ran]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for call in ran.iter().filter(|r| r.ok && r.name == "read_file") {
        let args: Value = serde_json::from_str(&call.args).unwrap_or_default();
        let path = args["target_file"].as_str().unwrap_or_default().trim();
        if !path.is_empty() && !out.iter().any(|p| p == path) {
            out.push(path.to_string());
        }
    }
    out
}

/// What the judge reads beside the report and the tool record: what the
/// helper looked up, and the files it changed or, with none changed, read.
fn how_to_check(cwd: &Path, writes: &[String], did: &Did<'_>, skipped: &str) -> String {
    let mut out = vec![
        "This task was a plain request to a helper. A task that asks to look into, explain \
         or plan something is met by a reply that answers it, with no file written. A task \
         that asks for a change is met only when the files written or the commands show \
         that change."
            .to_string(),
    ];
    let lookups = did
        .ran
        .iter()
        .filter(|r| r.ok && crate::subagent_policy::EXPLORE_TOOLS.contains(&r.name.as_str()))
        .count();
    let files = files_read(did.ran);
    if lookups > 0 {
        let read = if files.is_empty() {
            String::new()
        } else {
            let shown: Vec<&str> = files.iter().take(NAMED_FILES).map(String::as_str).collect();
            format!(": {}", shown.join(", "))
        };
        out.push(format!(
            "Read and search calls that worked: {lookups}{read}"
        ));
    }
    if !skipped.is_empty() {
        out.push(format!(
            "The project's tests were not run ({skipped}). Judge from the files below."
        ));
    }
    let shown: Vec<String> = if writes.is_empty() {
        files
            .iter()
            .filter_map(|path| inside(cwd, path))
            .filter(|path| cwd.join(path).is_file())
            .take(3)
            .collect()
    } else {
        writes.to_vec()
    };
    let files = crate::order_check::artifact(cwd, &shown, "");
    let files = files.strip_prefix("Report:").unwrap_or(&files).trim();
    if !files.is_empty() {
        out.push("Files as they are now:".into());
        out.push(clip_chars(files, FILES_CLIP));
    }
    crate::close_check::cleaned(&out.join("\n"))
}
