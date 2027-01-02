//! Round 3 item 32: what survives a compaction is kept in code, not left to
//! the model's summary.
//!
//! - The ledger: files written, commands with how they ended, open todos. The
//!   harness builds it from the tool calls themselves and from the ledger the
//!   last compaction left, so it carries across any number of compactions and
//!   turns. It goes after the pinned rules on both paths (xAI's server
//!   compaction and the summary), so xAI, OpenRouter and the local model all
//!   get it.
//! - The summary's sections are merged a piece at a time: the sections that
//!   only grow (the asks, errors and fixes, the person's messages) keep any
//!   earlier line the new summary dropped; the sections about the current state
//!   take the new text.

use super::{message_text, open_todos, OpenTodo};
use crate::client::{ContentPart, InputItem};

pub(super) const LEDGER_OPEN: &str = "<harness_ledger>";
const LEDGER_CLOSE: &str = "</harness_ledger>";
const LEDGER_HEAD: &str =
    "Kept by the app from the tool calls themselves, not written by the model.";
const FILES_HEAD: &str = "Files written:";
const COMMANDS_HEAD: &str = "Commands run, newest last:";
const TODOS_HEAD: &str = "Work ledger:";
const SCREENS_HEAD: &str = "Screenshots:";
const ALREADY_READ_HEAD: &str = "Already fetched this turn:";
const LATEST_STEER_HEAD: &str = "Latest user instruction:";
/// Newest screenshots whose hash and window line the ledger keeps.
const LEDGER_SCREENSHOTS: usize = 20;
/// Maximum already-fetched entries kept in the compaction ledger.
const LEDGER_ALREADY_READ: usize = 20;
/// The head older ledgers used for the same list.
const OLD_TODOS_HEAD: &str = "Open todos:";
/// Files listed; the most recently written win.
pub(super) const LEDGER_FILES: usize = 40;
/// Commands listed; the newest win.
pub(super) const LEDGER_COMMANDS: usize = 20;
/// Characters kept from one command line.
const COMMAND_CHARS: usize = 200;

#[derive(Debug, Default, Clone)]
struct RunContext {
    latest_steer: Option<String>,
    already_read: Vec<String>,
}

fn run_contexts() -> &'static std::sync::Mutex<std::collections::HashMap<String, RunContext>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, RunContext>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Update the compact in-memory run context (latest user steer and already-fetched
/// read summary) carried into both server and local compaction ledgers.
pub(crate) fn set_run_context(
    conversation_id: &str,
    latest_steer: Option<&str>,
    already_read: Vec<String>,
) {
    if conversation_id.is_empty() {
        return;
    }
    let mut map = run_contexts().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(
        conversation_id.to_string(),
        RunContext {
            latest_steer: latest_steer
                .map(|s| one_line(s, COMMAND_CHARS))
                .filter(|s| !s.is_empty()),
            already_read: already_read
                .into_iter()
                .map(|s| one_line(&s, COMMAND_CHARS))
                .filter(|s| !s.is_empty())
                .take(LEDGER_ALREADY_READ)
                .collect(),
        },
    );
}

/// Drop the transient run context when a turn ends.
pub(crate) fn clear_run_context(conversation_id: &str) {
    if conversation_id.is_empty() {
        return;
    }
    run_contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(conversation_id);
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Ledger {
    files: Vec<String>,
    commands: Vec<String>,
    todos: Vec<String>,
    screenshots: Vec<String>,
    latest_steer: Vec<String>,
    already_read: Vec<String>,
}

/// One line, no tags that could close the ledger early.
pub(super) fn one_line(text: &str, max: usize) -> String {
    let flat = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(LEDGER_CLOSE, "")
        .replace(LEDGER_OPEN, "");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max).collect();
    out.push('…');
    out
}

/// The ledger the last compaction left in `items`, if any.
fn prior_ledger(items: &[InputItem]) -> Ledger {
    let Some(text) = items.iter().rev().find_map(|item| {
        let text = message_text(item);
        text.trim_start().starts_with(LEDGER_OPEN).then_some(text)
    }) else {
        return Ledger::default();
    };
    let mut ledger = Ledger::default();
    let mut list: Option<&mut Vec<String>> = None;
    for line in text.lines() {
        let line = line.trim();
        match line {
            FILES_HEAD => list = Some(&mut ledger.files),
            COMMANDS_HEAD => list = Some(&mut ledger.commands),
            TODOS_HEAD | OLD_TODOS_HEAD => list = Some(&mut ledger.todos),
            SCREENS_HEAD => list = Some(&mut ledger.screenshots),
            LATEST_STEER_HEAD => list = Some(&mut ledger.latest_steer),
            ALREADY_READ_HEAD => list = Some(&mut ledger.already_read),
            _ => {
                if let (Some(rest), Some(list)) = (line.strip_prefix("- "), list.as_deref_mut()) {
                    list.push(rest.to_string());
                }
            }
        }
    }
    ledger
}

/// What [`shell_status`] says when a result holds no line saying how it ended.
pub(crate) const NOT_KEPT: &str = "result not kept";

/// A file-change tool result that succeeded (not a missing or failed call).
fn write_result_succeeded(output: Option<&str>) -> bool {
    let Some(text) = output.map(str::trim).filter(|t| !t.is_empty()) else {
        return false;
    };
    !looks_like_tool_failure(text)
}

/// Plain or structured failure text from a file tool's history result.
fn looks_like_tool_failure(text: &str) -> bool {
    if let Some(rest) = text.strip_prefix('[') {
        if let Some((kind, _)) = rest.split_once(']') {
            if !kind.is_empty() && kind.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                return true;
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("must not be empty")
        || lower.starts_with("file_path is required")
        || lower.starts_with("path is required")
        || lower.starts_with("old_string is required")
        || lower.starts_with("new_string is required")
        || lower.starts_with("content is required")
        || lower.starts_with("path is a directory")
        || lower.contains("was not executed")
        || lower.starts_with("arguments must")
        || lower.starts_with("arguments are not")
}

/// Normalize a ledger path: peel `/C:/` forms and unify separators.
fn normalize_ledger_path(path: &str) -> String {
    crate::harness::backup::normalize_windows_drive_path(path).replace('\\', "/")
}

/// How a shell call ended, read from its result by [`ended_line`].
pub(crate) fn shell_status(output: Option<&str>, background: bool) -> String {
    if background {
        return "started in the background".into();
    }
    match output {
        None => "no result".into(),
        Some(output) => ended_line(output).unwrap_or_else(|| NOT_KEPT.into()),
    }
}

/// The shell tool's own line saying how a command ended, in its own shapes
/// only (`exit 0`, `timed out after 120000ms`, `killed`): the result's first
/// line, or the one right after the fence or the compaction header that
/// opens it. A line further on is the command's own output, so it is never
/// taken for one.
pub(crate) fn ended_line(output: &str) -> Option<String> {
    let line = head_line(output)?;
    if let Some(code) = line.strip_prefix("exit ") {
        return code.parse::<i64>().ok().map(|code| format!("exit {code}"));
    }
    if let Some(ms) = line
        .strip_prefix("timed out after ")
        .and_then(|rest| rest.strip_suffix("ms"))
    {
        return ms
            .parse::<u64>()
            .ok()
            .map(|ms| format!("timed out after {ms}ms"));
    }
    (line == "killed").then(|| line.to_string())
}

/// The first line of a tool's result that the tool wrote: line 1, or the
/// line after the fence or the compaction header that opens the result.
pub(crate) fn head_line(output: &str) -> Option<&str> {
    let mut lines = output.lines().map(str::trim);
    let first = lines.next()?;
    if first.starts_with("<<<UNTRUSTED source=") || first.starts_with("<tool_output_compact ") {
        lines.next()
    } else {
        Some(first)
    }
}

/// `output`'s lines outside its fences, trimmed: the lines our own code
/// wrote, never a page's, a task's or a helper's words.
pub(crate) fn outside_fences(output: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    output.lines().map(str::trim).filter(move |line| {
        let open = line.starts_with("<<<UNTRUSTED source=");
        let was = fenced;
        fenced = if was {
            !line.starts_with("<<<END_UNTRUSTED ")
        } else {
            open
        };
        !was && !open
    })
}

/// The lines of a background read that the read wrote: each task's `id:`
/// header when it read several, and the task's `status:` and `exit_code:`
/// lines. A header opens the read or a block after a blank line, or comes
/// right after the task before it; what a task printed is fenced.
pub(crate) fn read_head(output: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut fenced, mut block_start, mut in_head) = (false, true, true);
    for (n, line) in output.lines().map(str::trim).enumerate() {
        if n == 0 && line.starts_with("<tool_output_compact ") {
            continue;
        }
        if fenced {
            fenced = !line.starts_with("<<<END_UNTRUSTED ");
            continue;
        }
        let header = line.strip_suffix(':').is_some_and(|id| {
            !id.is_empty() && id != "output" && !id.contains(char::is_whitespace)
        });
        let status = line.starts_with("status: ") || line.starts_with("exit_code: ");
        if (header && (block_start || in_head)) || (status && in_head) {
            out.push(line);
            in_head = true;
        } else {
            in_head = false;
            fenced = line.starts_with("<<<UNTRUSTED source=");
        }
        block_start = line.is_empty();
    }
    out
}

/// The lines of `tool`'s result that the tool wrote and a compacted result
/// keeps above its summary: how a command ended or where it went on
/// (`exit 0`, `… moved to the background as task t1`), a background read's
/// headers and statuses, and a subagent's `status:` and `task id:` lines.
pub(crate) fn own_head<'a>(tool: &str, output: &'a str) -> Vec<&'a str> {
    match tool {
        "run_terminal_command" => head_line(output)
            .filter(|line| {
                ended_line(line).is_some()
                    || line.starts_with("still running after ")
                    || line.starts_with("task id: ")
            })
            .into_iter()
            .collect(),
        "get_command_or_subagent_output" => read_head(output),
        "spawn_subagent" => outside_fences(output)
            .filter(|line| line.starts_with("status: ") || line.starts_with("task id: "))
            .collect(),
        _ => Vec::new(),
    }
}

fn is_background(arguments: &serde_json::Value) -> bool {
    arguments
        .get("is_background")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn push_newest(list: &mut Vec<String>, line: String, cap: usize) {
    list.retain(|l| l != &line);
    list.push(line);
    if list.len() > cap {
        let extra = list.len() - cap;
        list.drain(..extra);
    }
}

fn todo_line(todo: &OpenTodo) -> String {
    one_line(
        &format!("[{}] {}: {}", todo.status, todo.id, todo.content),
        COMMAND_CHARS,
    )
}

/// A session row's ledger line: its state, the helper and verdict on a
/// helper's row, and its newest findings.
fn ledger_line(row: &crate::session_tools::TodoItem) -> String {
    let mut line = format!("[{}] {}: {}", row.status, row.id, row.content);
    if let Some(worker) = &row.worker {
        line.push_str(&format!(" (helper {worker}"));
        if let Some(v) = row.verification.as_ref().filter(|v| !v.verdict.is_empty()) {
            line.push_str(&format!(", verdict {}", v.verdict));
        }
        line.push(')');
    }
    let found: Vec<&str> = row
        .findings
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(String::as_str)
        .collect();
    if !found.is_empty() {
        line.push_str(&format!(" — found: {}", found.join("; ")));
    }
    one_line(&line, COMMAND_CHARS * 2)
}

fn build(conversation_id: &str, folded: &[InputItem], modified_paths: &[String]) -> Ledger {
    let mut ledger = prior_ledger(folded);
    let outputs: std::collections::HashMap<&str, &str> = folded
        .iter()
        .filter_map(|item| match item {
            InputItem::FunctionCallOutput { call_id, output } => {
                Some((call_id.as_str(), output.as_str()))
            }
            _ => None,
        })
        .collect();
    for item in folded {
        let InputItem::FunctionCall {
            call_id,
            name,
            arguments,
        } = item
        else {
            continue;
        };
        let result = outputs.get(call_id.as_str()).copied();
        if crate::tools::file_ops::is_file_change(name) && write_result_succeeded(result) {
            for path in crate::tools::file_ops::changed_paths_in(name, arguments) {
                let path = normalize_ledger_path(&path);
                if path.is_empty() {
                    continue;
                }
                // Same file through different spellings collapses to one line.
                let key = path.to_ascii_lowercase();
                ledger.files.retain(|p| p.to_ascii_lowercase() != key);
                push_newest(
                    &mut ledger.files,
                    one_line(&path, COMMAND_CHARS),
                    LEDGER_FILES,
                );
            }
        }
        if name != "run_terminal_command" {
            continue;
        }
        let args: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
        let Some(shown_cmd) = crate::tools::shell::command_with_dir(&args) else {
            continue;
        };
        let shown_cmd = shown_cmd.trim();
        if shown_cmd.is_empty() {
            continue;
        }
        let status = shell_status(result, is_background(&args));
        // A rerun replaces the older line, so the ledger shows how it ended last.
        let shown = format!("`{}`", one_line(shown_cmd, COMMAND_CHARS).replace('`', "'"));
        ledger
            .commands
            .retain(|l| !l.starts_with(&format!("{shown} →")));
        push_newest(
            &mut ledger.commands,
            format!("{shown} → {status}"),
            LEDGER_COMMANDS,
        );
    }
    for path in modified_paths {
        let path = normalize_ledger_path(path.trim());
        if path.is_empty() {
            continue;
        }
        let key = path.to_ascii_lowercase();
        ledger.files.retain(|p| p.to_ascii_lowercase() != key);
        push_newest(
            &mut ledger.files,
            one_line(&path, COMMAND_CHARS),
            LEDGER_FILES,
        );
    }
    // The session's own list is the truth: its unfinished rows and every
    // helper's row. A helper has none, so its todo calls stand in, and with
    // none of those the last ledger's list stays.
    let session = crate::session_tools::todos_for(conversation_id);
    let has_todo_calls = folded
        .iter()
        .any(|item| matches!(item, InputItem::FunctionCall { name, .. } if name == "todo_write"));
    if !session.is_empty() {
        ledger.todos = session
            .iter()
            .filter(|t| crate::ledger::kept(t))
            .map(ledger_line)
            .collect();
    } else if has_todo_calls {
        ledger.todos = open_todos(folded).iter().map(todo_line).collect();
    }
    for line in super::dropped_screenshot_lines(folded) {
        if !ledger.screenshots.iter().any(|seen| seen == &line) {
            ledger.screenshots.push(line);
        }
    }
    if ledger.screenshots.len() > LEDGER_SCREENSHOTS {
        let drop = ledger.screenshots.len() - LEDGER_SCREENSHOTS;
        ledger.screenshots.drain(..drop);
    }
    if !conversation_id.is_empty() {
        let ctx = run_contexts()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(conversation_id)
            .cloned();
        if let Some(ctx) = ctx {
            if let Some(steer) = ctx.latest_steer {
                ledger.latest_steer = vec![steer];
            }
            for line in ctx.already_read {
                if !ledger.already_read.iter().any(|seen| seen == &line) {
                    ledger.already_read.push(line);
                }
            }
            if ledger.already_read.len() > LEDGER_ALREADY_READ {
                let drop = ledger.already_read.len() - LEDGER_ALREADY_READ;
                ledger.already_read.drain(..drop);
            }
        }
        // A coding session reads again what compaction took out, and what it
        // kept is still in the tail.
        if super::is_coding_session(conversation_id) {
            ledger.already_read.clear();
        }
    }
    ledger
}

/// The ledger message, or `None` when there is nothing to keep.
pub(super) fn ledger_message(
    conversation_id: &str,
    folded: &[InputItem],
    modified_paths: &[String],
) -> Option<InputItem> {
    let ledger = build(conversation_id, folded, modified_paths);
    if ledger == Ledger::default() {
        return None;
    }
    let mut body = format!("{LEDGER_OPEN}\n{LEDGER_HEAD}\n");
    for (head, list) in [
        (LATEST_STEER_HEAD, &ledger.latest_steer),
        (ALREADY_READ_HEAD, &ledger.already_read),
        (FILES_HEAD, &ledger.files),
        (COMMANDS_HEAD, &ledger.commands),
        (TODOS_HEAD, &ledger.todos),
        (SCREENS_HEAD, &ledger.screenshots),
    ] {
        if list.is_empty() {
            continue;
        }
        body.push('\n');
        body.push_str(head);
        body.push('\n');
        for line in list {
            body.push_str("- ");
            body.push_str(line);
            body.push('\n');
        }
    }
    body.push_str(LEDGER_CLOSE);
    Some(InputItem::Message {
        role: "user".into(),
        content: vec![ContentPart::InputText(body)],
    })
}

/// Sections that only grow: an earlier line the new summary dropped is kept.
const CUMULATIVE: [&str; 3] = [
    "primary request and intent",
    "errors and fixes",
    "all user messages",
];
/// Characters of carried lines kept per section; the newest win.
pub(super) const CARRY_CHARS: usize = 3_000;
const CARRIED_HEAD: &str = "Carried from earlier summaries:";

/// The section titles the summary prompt asks for, lowercased.
const TITLES: [&str; 9] = [
    "primary request and intent",
    "key technical concepts",
    "files and code sections",
    "errors and fixes",
    "problem solving",
    "all user messages",
    "pending tasks",
    "current work",
    "work in progress",
];

/// The title when `line` opens one of the prompt's numbered sections, as in
/// `1. Primary Request and Intent: …` (headings and bold allowed). A numbered
/// line inside a section ("1. Wire auth: …") is not a header.
fn section_title(line: &str) -> Option<String> {
    let bare = line.trim().trim_start_matches(['#', '*', ' ']);
    let mut chars = bare.chars();
    let digit = chars.next()?;
    if !digit.is_ascii_digit() {
        return None;
    }
    let rest = chars.as_str().strip_prefix('.')?.trim_start();
    let title = rest.split(':').next()?.trim().trim_end_matches('*').trim();
    let title = title.to_ascii_lowercase();
    (rest.contains(':') && TITLES.contains(&title.as_str())).then_some(title)
}

/// Split into the text before the first section, then each section's title
/// and lines (header line first).
fn sections(text: &str) -> (Vec<String>, Vec<(String, Vec<String>)>) {
    let mut head = Vec::new();
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        if let Some(title) = section_title(line) {
            out.push((title, vec![line.to_string()]));
        } else if let Some((_, lines)) = out.last_mut() {
            lines.push(line.to_string());
        } else {
            head.push(line.to_string());
        }
    }
    (head, out)
}

fn norm(text: &str) -> String {
    text.trim()
        .trim_start_matches(['-', '*', '•', ' '])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The body of a section: what follows the header's colon, then its lines.
fn body_lines(lines: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((_, after)) = lines[0].split_once(':') {
        let after = after.trim().trim_start_matches('*').trim();
        if !after.is_empty() {
            out.push(after.to_string());
        }
    }
    out.extend(lines[1..].iter().cloned());
    out
}

/// Merge the new summary with the prior one, a section at a time. With no
/// prior summary, or one with no numbered sections, the new text is kept.
pub(super) fn merge_summaries(prior: Option<&str>, new: &str) -> String {
    let Some(prior) = prior else {
        return new.to_string();
    };
    let (_, old_sections) = sections(prior);
    let (head, mut new_sections) = sections(new);
    if old_sections.is_empty() || new_sections.is_empty() {
        return new.to_string();
    }
    for (title, lines) in &mut new_sections {
        if !CUMULATIVE.iter().any(|c| title.starts_with(c)) {
            continue;
        }
        let Some((_, old_lines)) = old_sections.iter().find(|(t, _)| t == title) else {
            continue;
        };
        let new_text = norm(&lines.join("\n"));
        let mut carried: Vec<String> = Vec::new();
        for line in body_lines(old_lines) {
            let n = norm(&line);
            if n.is_empty()
                || n == "none"
                || n == norm(CARRIED_HEAD)
                || new_text.contains(&n)
                || carried.iter().any(|c| norm(c) == n)
            {
                continue;
            }
            carried.push(line.trim_end().to_string());
        }
        // The newest carried lines win the budget.
        let mut used = 0usize;
        let mut keep_from = carried.len();
        for (i, line) in carried.iter().enumerate().rev() {
            let cost = line.chars().count() + 1;
            if used + cost > CARRY_CHARS {
                break;
            }
            used += cost;
            keep_from = i;
        }
        let carried = &carried[keep_from..];
        if carried.is_empty() {
            continue;
        }
        let only_none = body_lines(lines).iter().all(|l| {
            let n = norm(l);
            n.is_empty() || n == "none"
        });
        if only_none {
            // "None" from the new summary, but earlier summaries had lines.
            let header = lines[0]
                .split_once(':')
                .map(|(h, _)| format!("{h}:"))
                .unwrap_or_else(|| lines[0].clone());
            *lines = vec![header];
        }
        lines.push(CARRIED_HEAD.to_string());
        lines.extend(carried.iter().cloned());
    }
    let mut out = head;
    for (_, lines) in new_sections {
        out.extend(lines);
    }
    out.join("\n")
}

#[cfg(test)]
#[path = "compact_ledger_tests.rs"]
mod tests;
