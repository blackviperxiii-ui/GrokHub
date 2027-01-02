//! Deterministic checks before a turn ends (round 2 item 24).
//!
//! A reply can say the tests pass, that it committed or pushed, that it
//! changed a file, or give a total, while this run's own tool results say
//! otherwise. Agents catch loud errors far more often than plausible wrong
//! values, and a "check your results" prompt line does not help (arXiv
//! 2610.10062), so these checks run in code (arXiv 2608.02464):
//!
//! - totals: a table's Total row and an inline `a + b = c` are added up again;
//! - counts: "N passed" and "N files changed" are read against the last test
//!   run's summary and git's own line;
//! - coverage: "the tests pass", "committed", "pushed" and "updated `path`"
//!   each need a call this run that did it;
//! - results: "verified", "gone" or "empty" and "N GB freed" are read against
//!   what the commands printed: the last command's error and its `KEY=VALUE`
//!   facts (`EXISTS=True`, `COUNT=3`), and every `FREED=` this run. Like a
//!   tool receipt (arXiv 2603.10060), the facts come from the output, never
//!   from the model's words about it.
//!
//! A finding sends the model one note naming what doesn't match. It never
//! blocks the turn and never edits the reply.

/// How much of one tool result is kept: the head and the tail, where the
/// command line and the test summary sit.
const HEAD_KEEP: usize = 2_000;
const TAIL_KEEP: usize = 14_000;

/// One tool call this run, as the checks see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub name: String,
    /// The shell command, for `run_terminal_command`; empty otherwise.
    pub command: String,
    pub args: String,
    pub ok: bool,
    pub output: String,
    /// Pages this call opened or listed (LO-51): web_search results, the
    /// page web_fetch read, the page a browser went to.
    pub urls: Vec<String>,
    /// Structured failure kind when the tool set one; otherwise `None`.
    pub error_kind: Option<crate::tools::ToolErrorKind>,
}

/// Notes one run can get from these checks: one per new round of calls, so a
/// reply can't loop on them.
pub const NOTES_PER_RUN: usize = 3;

/// Calls kept for one run; the oldest go first.
const RAN_CAP: usize = 400;

/// Notes one finished call for the end-of-turn checks. App-side session tools
/// (todos and the like) are not work, so they are left out.
pub(crate) fn note_ran(
    ran: &mut Vec<Ran>,
    call: &crate::client::FunctionCall,
    output: &crate::tools::ToolOutput,
) {
    if crate::drive::is_session_tool(&call.name) {
        return;
    }
    if ran.len() >= RAN_CAP {
        ran.remove(0);
    }
    ran.push(Ran::new(
        &call.name,
        &call.arguments,
        !output.failed,
        &output.text,
        output.error_kind,
    ));
}

impl Ran {
    pub fn new(
        name: &str,
        arguments: &str,
        ok: bool,
        output: &str,
        error_kind: Option<crate::tools::ToolErrorKind>,
    ) -> Self {
        let value: serde_json::Value = serde_json::from_str(arguments).unwrap_or_default();
        let command = if name == "run_terminal_command" {
            value
                .get("command")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        } else {
            String::new()
        };
        let urls = if !ok {
            Vec::new()
        } else if name == "web_search" {
            urls_in(output)
        } else if name == "web_fetch" || name.contains("navigate") {
            value
                .get("url")
                .and_then(serde_json::Value::as_str)
                .map(|u| vec![u.trim().to_string()])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        // Only a command's output is read (test summaries, git's lines), and
        // a background read's or a subagent's, for how its task ended.
        let output = if command.is_empty()
            && name != BACKGROUND_READ
            && name != "spawn_subagent"
            && name != crate::tools::registry::TOOL_SEARCH
            && name != "search_tool"
        {
            String::new()
        } else {
            head_and_tail(output)
        };
        let mut args: String = arguments.chars().take(HEAD_KEEP).collect();
        if name == "use_tool" && args.len() < arguments.len() {
            // Clipped arguments are no JSON: the connector tool's name is kept whole.
            args = serde_json::json!({ "name": value.get("name"), "clipped": args }).to_string();
        }
        Self {
            name: name.to_string(),
            command,
            args,
            ok,
            output,
            urls,
            error_kind,
        }
    }

    /// Work the checks can't see into: a subagent, or a command left running
    /// in the background.
    fn opaque(&self) -> bool {
        self.name == "spawn_subagent" || self.name == BACKGROUND_READ || self.background()
    }

    /// A command left running in the background.
    fn background(&self) -> bool {
        self.name == "run_terminal_command"
            && self
                .args
                .split_whitespace()
                .collect::<String>()
                .contains("\"is_background\":true")
    }

    /// How this command ended, in the compaction ledger's words (`exit 0`,
    /// `timed out after 120000ms`, `killed`, `started in the background`). A
    /// failed call whose result says no such thing never ran (a refusal, a
    /// denial, bad arguments): `not run`.
    pub fn ended(&self) -> String {
        let status = crate::compact::shell_status(Some(&self.output), self.background());
        // A refused or failed background start never ran either.
        if !self.ok && (self.background() || status == crate::compact::NOT_KEPT) {
            "not run".into()
        } else {
            status
        }
    }

    /// The background task this command went on as: started with
    /// `is_background` (`task id: t1`), or handed over at its timeout
    /// (`… moved to the background as task t1`). Read only from the result's
    /// first line that the tool wrote; a line after it is the command's own.
    fn task(&self) -> Option<&str> {
        if self.name != "run_terminal_command" {
            return None;
        }
        let line = crate::compact::head_line(&self.output)?;
        let id = if self.background() {
            line.strip_prefix("task id: ")
        } else {
            line.strip_prefix("still running after ")
                .and_then(|rest| rest.split_once(": moved to the background as task "))
                .map(|(_, id)| id)
        };
        id.map(str::trim)
            .filter(|id| !id.is_empty() && !id.contains(char::is_whitespace))
    }

    /// The background tasks this call read; empty when it is no such read.
    fn tasks_read(&self) -> Vec<String> {
        if self.name != BACKGROUND_READ || !self.ok {
            return Vec::new();
        }
        let args: serde_json::Value = serde_json::from_str(&self.args).unwrap_or_default();
        // The ids as the read tool takes them: an empty one names no task.
        let ids: Vec<&str> = match args.get("task_id").and_then(serde_json::Value::as_str) {
            Some(list) => list.split(',').collect(),
            None => args
                .get("task_ids")
                .and_then(serde_json::Value::as_array)
                .map(|ids| ids.iter().filter_map(serde_json::Value::as_str).collect())
                .unwrap_or_default(),
        };
        ids.into_iter()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// How background task `id` ended, by this read of it: `exit N` or
    /// `killed`; `None` while it runs, or when this read is not of it.
    fn task_ended(&self, id: &str) -> Option<String> {
        let ids = self.tasks_read();
        if !ids.iter().any(|read| read == id) {
            return None;
        }
        // One task's read starts with its status; several are each under
        // `id:`. Only the read's own lines count, never a task's output.
        let mut lines = crate::compact::read_head(&self.output).into_iter();
        if ids.len() > 1 {
            lines.find(|line| line.strip_suffix(':') == Some(id))?;
        }
        match lines.next()? {
            "status: killed" => Some("killed".into()),
            "status: exited" => lines
                .next()?
                .strip_prefix("exit_code: ")?
                .parse::<i64>()
                .ok()
                .map(|code| format!("exit {code}")),
            _ => None,
        }
    }
}

/// The tool that reads a background task's output and how it ended.
const BACKGROUND_READ: &str = "get_command_or_subagent_output";

/// How the command at `ran[at]` ended. One that went on in the background
/// ends where a later read of its task says it did (`exit 0`), and until one
/// does it is `still running (task t1)`.
pub(crate) fn outcome(ran: &[Ran], at: usize) -> String {
    let r = &ran[at];
    let Some(id) = r.task() else {
        return r.ended();
    };
    ran[at + 1..]
        .iter()
        .rev()
        .find_map(|later| later.task_ended(id))
        .unwrap_or_else(|| format!("still running (task {id})"))
}

/// The commands that came to an end in `ran[from..]`, each with its own exit
/// and output. One that went on in the background ends at the first read
/// that says so, not where it was started.
pub(crate) fn finished_commands(ran: &[Ran], from: usize) -> Vec<Ran> {
    let mut done = Vec::new();
    for (at, r) in ran.iter().enumerate().skip(from) {
        if !r.command.is_empty() && r.task().is_none() {
            done.push(r.clone());
        }
        for (started, command) in ran[..at].iter().enumerate() {
            let Some(id) = command.task() else { continue };
            let Some(ended) = r.task_ended(id) else {
                continue;
            };
            let told = ran[started + 1..at]
                .iter()
                .any(|earlier| earlier.task_ended(id).is_some());
            if !told {
                // Each read holds only what came since the one before it.
                let output: Vec<&str> = std::iter::once(command)
                    .chain(
                        ran[started + 1..=at]
                            .iter()
                            .filter(|read| read.tasks_read().iter().any(|t| t == id)),
                    )
                    .flat_map(|part| part.output.lines())
                    .filter(|line| !is_task_line(line))
                    .collect();
                let mut whole = Ran::new(
                    &command.name,
                    &serde_json::json!({ "command": command.command }).to_string(),
                    ended == "exit 0",
                    "",
                    None,
                );
                // Set whole: each part was capped when it was kept, and
                // another cut could drop the lines that name the errors.
                whole.output = format!("{ended}\n{}", output.join("\n"));
                done.push(whole);
            }
        }
    }
    done
}

/// A line the task tools write around a command's own output. Its task id
/// and the number of looks differ between runs that failed the same way.
fn is_task_line(line: &str) -> bool {
    [
        "task id: ",
        "still running after ",
        "(task ",
        "status: ",
        "exit_code: ",
        "(earlier output dropped)",
        crate::tools::fence::OPEN_PREFIX,
        crate::tools::fence::CLOSE_PREFIX,
    ]
    .iter()
    .any(|start| line.starts_with(start))
        || line == "output:"
}

/// How the subagent call at `ran[at]` ended: the `status:` its result
/// closes with (`done`, `partial`, `stopped`, `failed`). One started in the
/// background ends where a later read of its task says it did (`finished`,
/// `stopped`), and until one does it is `still running, task s1`.
pub(crate) fn helper_outcome(ran: &[Ran], at: usize) -> String {
    let r = &ran[at];
    if !r.ok {
        return "failed".into();
    }
    let own: Vec<&str> = crate::compact::outside_fences(&r.output).collect();
    let status = own
        .iter()
        .rev()
        .find_map(|line| line.strip_prefix("status: "));
    match status.and_then(|s| s.split_whitespace().next()) {
        Some("running") => {
            let Some(id) = own.iter().find_map(|line| line.strip_prefix("task id: ")) else {
                return "still running".into();
            };
            let id = id.trim();
            match ran[at + 1..]
                .iter()
                .rev()
                .find_map(|later| later.task_ended(id))
            {
                Some(ended) if ended == "killed" => "stopped".into(),
                Some(_) => "finished".into(),
                None => format!("still running, task {id}"),
            }
        }
        Some(word @ ("done" | "partial" | "stopped" | "failed")) => word.into(),
        _ => "ok".into(),
    }
}

fn head_and_tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= HEAD_KEEP + TAIL_KEEP {
        return text.to_string();
    }
    let head: String = text.chars().take(HEAD_KEEP).collect();
    let tail: String = text.chars().skip(count - TAIL_KEEP).collect();
    format!("{head}\n…\n{tail}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: &'static str,
    pub detail: String,
}

pub const TABLE_TOTAL: &str = "table_total";
pub const INLINE_SUM: &str = "inline_sum";
pub const TESTS_FAILED: &str = "tests_failed";
pub const TESTS_NOT_RUN: &str = "tests_not_run";
pub const TEST_COUNT: &str = "test_count";
pub const FILES_CHANGED: &str = "files_changed";
pub const NOT_COMMITTED: &str = "not_committed";
pub const NOT_PUSHED: &str = "not_pushed";
pub const FILE_NOT_WRITTEN: &str = "file_not_written";
pub const CHECK_FAILED: &str = "check_failed";
pub const STILL_THERE: &str = "still_there";
pub const FREED_MISMATCH: &str = "freed_mismatch";
pub const UNCHECKED_CONNECTION: &str = "unchecked_connection";
pub const PUSHED_TEST: &str = "pushed_test";
pub const UNOPENED_LINK: &str = "unopened_link";
pub const MEMORY_NOT_WRITTEN: &str = "memory_not_written";

/// Every check for a reply that ends a run.
pub fn check(reply: &str, ran: &[Ran]) -> Vec<Finding> {
    let mut out = arithmetic(reply);
    out.extend(counts(reply, ran));
    if !ran.iter().any(Ran::opaque) {
        out.extend(coverage(reply, ran));
    }
    out.extend(results(reply, ran));
    out
}

/// True when the turn ran at least one tool and every recorded tool call failed.
pub fn all_tools_failed(ran: &[Ran]) -> bool {
    !ran.is_empty() && ran.iter().all(|r| !r.ok)
}

/// True when at least one tool actually executed (not just refused by a
/// permission or toolset gate) and every recorded tool call failed.
pub fn all_executed_tools_failed(ran: &[Ran]) -> bool {
    all_tools_failed(ran)
        && ran
            .iter()
            .any(|r| r.error_kind != Some(crate::tools::ToolErrorKind::Denied))
}

/// The turn found nothing for the ask: every search or page this run tried
/// failed or listed nothing, every call failed, or the reply says it came up
/// empty. The next turn is told, so "thanks" isn't taken for a result.
pub fn came_up_empty(reply: &str, ran: &[Ran]) -> bool {
    note_refused_spawn(reply, ran);
    let lookup =
        |r: &&Ran| r.name == "web_search" || r.name == "web_fetch" || r.name.contains("navigate");
    let mut lookups = ran.iter().filter(lookup).peekable();
    let lookups_empty = lookups.peek().is_some() && lookups.all(|r| !r.ok || r.urls.is_empty());
    lookups_empty || all_tools_failed(ran) || nyx_core::conversation::admits_empty(reply)
}

/// Strip fenced code blocks and inline backtick code for prose claim checks.
fn prose_without_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut in_code = false;
        for ch in line.chars() {
            if ch == '`' {
                in_code = !in_code;
                continue;
            }
            if !in_code {
                out.push(ch);
            }
        }
        out.push('\n');
    }
    out
}

/// True when `reply` plainly admits that attempted steps failed or could not complete.
pub fn reply_admits_tool_failure(reply: &str) -> bool {
    if nyx_core::conversation::admits_empty(reply) {
        return true;
    }
    let lower = prose_without_code(reply)
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace("fail-safe", "failsafe")
        .replace("fail-proof", "failproof")
        .replace("failure-free", "sound")
        .to_lowercase();
    lower.lines().any(|line| {
        split_sentences_preserving(line)
            .into_iter()
            .any(|sentence| {
                sentence
                    .split([',', ';', ':', '(', ')', '\u{2014}', '\u{2013}'])
                    .flat_map(|part| part.split(" but "))
                    .any(clause_admits_failure)
            })
    })
}

fn clause_admits_failure(clause: &str) -> bool {
    let toks: Vec<&str> = clause
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '_'))
        .map(|t| t.trim_matches('\''))
        .filter(|t| !t.is_empty())
        .collect();
    let at = |i: usize, phrase: &str| {
        let mut rest = toks[i..].iter();
        phrase.split(' ').all(|w| rest.next() == Some(&w))
    };

    // Already negative: saying them is the admission.
    const CANNOT: &[&str] = &[
        "couldn't",
        "couldnt",
        "could not",
        "wasn't able",
        "was not able",
        "weren't able",
        "were not able",
        "am not able",
        "not able to",
        "didn't work",
        "did not work",
        "doesn't work",
        "does not work",
        "didn't succeed",
        "did not succeed",
        "didn't complete",
        "did not complete",
        "didn't finish",
        "did not finish",
        "cannot complete",
        "can't complete",
        "not running",
        "isn't running",
        "wasn't running",
        "not installed",
        "isn't installed",
        "not available",
        "isn't available",
        "wasn't available",
        "unavailable",
        "not there",
        "isn't there",
        "aren't there",
        "wasn't there",
        "not found",
        "does not exist",
        "doesn't exist",
        "do not exist",
        "don't exist",
        "didn't exist",
        "did not exist",
        "no luck",
        "stopped because",
        "gave up",
        "giving up",
    ];
    // Trouble words: an admission unless the clause denies or prevents them.
    const TROUBLE: &[&str] = &[
        "fail",
        "fails",
        "failed",
        "failing",
        "failure",
        "failures",
        "errored",
        "hit an error",
        "returned an error",
        "ran into an error",
        "got an error",
        "threw an error",
        "encountered an error",
        "ran into a problem",
        "ran into an issue",
        "timed out",
        "unable to",
        "blocked",
        "unsuccessful",
        "went wrong",
        "give up",
        "binary file",
        "binary files",
        "is binary",
    ];

    if let Some(i) = toks.iter().position(|t| *t == "neither") {
        if toks[i..].contains(&"there") {
            return true;
        }
    }
    (0..toks.len()).any(|i| {
        let next = toks.get(i + 1).copied().unwrap_or("");
        if CANNOT.iter().any(|p| at(i, p)) {
            let after = if toks[i] == "could" { i + 2 } else { i + 1 };
            let praise = matches!(toks[i], "couldn't" | "couldnt" | "could")
                && (matches!(toks.get(after), Some(&"agree"))
                    || matches!(
                        toks.get(after..after + 2),
                        Some(["be", "happier" | "better" | "more" | "prouder"])
                            | Some(["have", "gone"])
                            | Some(["ask", "for"])
                    ));
            return !praise;
        }
        if toks[i] == "missing" {
            return missing_is_admitted(&toks, i);
        }
        TROUBLE.iter().any(|p| at(i, p))
            && !denies_trouble(&toks[..i])
            && !(toks[i].starts_with("fail") && matches!(next, "safe" | "proof" | "free"))
    })
}

/// True when the words before a trouble word deny it ("nothing failed",
/// "without any failures", "0 failed") or guard against it ("so it won't fail").
fn denies_trouble(before: &[&str]) -> bool {
    const DENIALS: &[&str] = &[
        "no",
        "nothing",
        "none",
        "nobody",
        "never",
        "without",
        "zero",
        "0",
        "nor",
        "not",
        "cannot",
        "avoid",
        "avoids",
        "avoided",
        "avoiding",
        "prevent",
        "prevents",
        "prevented",
        "preventing",
        "fewer",
        "free",
    ];
    const REACH: usize = 5;
    for (back, word) in before.iter().rev().take(REACH).enumerate() {
        if matches!(
            *word,
            "and" | "so" | "because" | "since" | "then" | "while" | "although"
        ) {
            return false;
        }
        if *word == "free" {
            if back > 0 && matches!(before[before.len() - back], "of" | "from") {
                return true;
            }
            continue;
        }
        if DENIALS.contains(word) || word.ends_with("n't") {
            // "not sure why it failed" still reports a failure.
            let between = &before[before.len() - back..];
            return !between
                .iter()
                .any(|w| matches!(*w, "sure" | "know" | "why" | "only" | "just"));
        }
    }
    false
}

/// "missing" admits a failure when it states that something needed is absent
/// ("the file is missing", "missing dependency"), not when it describes a
/// flaw that is absent or was repaired ("no missing faces", "filled in the
/// missing faces").
fn missing_is_admitted(toks: &[&str], i: usize) -> bool {
    let before = &toks[..i];
    let after = &toks[i + 1..];
    if denies_trouble(before) {
        return false;
    }
    const REPAIRS: &[&str] = &[
        "fixed",
        "filled",
        "repaired",
        "patched",
        "added",
        "restored",
        "replaced",
        "closed",
        "recovered",
        "found",
        "supplied",
        "installed",
        "completed",
        "resolved",
        "rebuilt",
        "regenerated",
        "sealed",
        "corrected",
        "included",
    ];
    let repaired_later = after.windows(2).any(|p| {
        matches!(p[0], "been" | "were" | "was" | "are" | "is" | "now") && REPAIRS.contains(&p[1])
    });
    if repaired_later {
        return false;
    }
    let prev = before.last().copied().unwrap_or("");
    if matches!(
        prev,
        "" | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "still"
            | "also"
            | "seems"
            | "appears"
            | "it's"
            | "that's"
            | "they're"
            | "i'm"
            | "we're"
            | "you're"
            | "am"
            | "currently"
            | "went"
            | "gone"
            | "go"
            | "goes"
    ) {
        return true;
    }
    if before.iter().any(|w| REPAIRS.contains(w)) {
        return false;
    }
    const CAUSES: &[&str] = &["because", "due", "since"];
    if before.iter().rev().take(4).any(|w| CAUSES.contains(w)) {
        return true;
    }
    const NEEDED: &[&str] = &[
        "file",
        "files",
        "dependency",
        "dependencies",
        "permission",
        "permissions",
        "tool",
        "tools",
        "argument",
        "arguments",
        "parameter",
        "parameters",
        "config",
        "configuration",
        "credentials",
        "credential",
        "key",
        "token",
        "binary",
        "library",
        "libraries",
        "package",
        "packages",
        "module",
        "modules",
        "directory",
        "folder",
        "path",
        "input",
        "required",
        "prerequisite",
        "prerequisites",
        "executable",
        "access",
    ];
    after.iter().take(2).any(|w| NEEDED.contains(w))
}

/// Plain reply used when every tool call failed and the model did not admit it.
pub fn all_failed_plain_reply(user_text: &str, ran: &[Ran]) -> String {
    let ask: String = user_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    let count = ran.len();
    let subject = if count == 1 {
        "The step I tried".to_string()
    } else {
        format!("All {count} steps I tried")
    };
    if ask.is_empty() {
        format!(
            "{subject} failed, so I couldn't finish the request yet. \
             Use Fix the failed step to retry, or tell me how you'd like to proceed."
        )
    } else {
        format!(
            "{subject} for \"{ask}\" failed, so I couldn't finish it yet. \
             Use Fix the failed step to retry, or tell me how you'd like to proceed."
        )
    }
}

fn is_memory_write_call(r: &Ran) -> bool {
    let bare = crate::self_manage::self_tool(&r.name).unwrap_or(r.name.as_str());
    if bare == "remember" {
        return true;
    }
    if matches!(
        bare,
        "write" | "search_replace" | "multi_edit" | "apply_patch"
    ) {
        let lower_args = r.args.to_ascii_lowercase();
        if lower_args.contains("memory.md")
            || lower_args.contains("user.md")
            || lower_args.contains("soul.md")
        {
            return true;
        }
    }
    let low = bare.to_ascii_lowercase();
    low.contains("remember")
        || (low.contains("memory")
            && (low.contains("write")
                || low.contains("save")
                || low.contains("store")
                || low.contains("add")
                || low.contains("create")
                || low.contains("update")
                || low.contains("log")))
}

/// True when any successful tool call in `ran` wrote to memory.
pub fn wrote_memory(ran: &[Ran]) -> bool {
    ran.iter().any(|r| r.ok && is_memory_write_call(r))
}

/// True when a single sentence claims to have logged, saved, noted, or
/// remembered preferences, details, or memory.
pub fn sentence_claims_memory_write(sentence: &str) -> bool {
    let trimmed = sentence.trim();
    if trimmed.is_empty() || trimmed.ends_with('?') {
        return false;
    }
    let lower = prose_without_code(trimmed)
        .replace(['\u{2019}', '\u{2018}'], "'")
        .to_lowercase();
    let lower = lower.trim();
    if lower.is_empty() || lower.ends_with('?') {
        return false;
    }

    const NEGATIONS_OR_OFFERS: &[&str] = &[
        "didn't ",
        "did not ",
        "haven't ",
        "have not ",
        "wasn't ",
        "was not ",
        "nothing was ",
        "not saved",
        "not logged",
        "not noted",
        "not remembered",
        "never saved",
        "never logged",
        "can't save",
        "cannot save",
        "couldn't save",
        "could not save",
        "would you like",
        "do you want",
        "want me to",
        "if you'd like",
        "if you want",
    ];
    if NEGATIONS_OR_OFFERS.iter().any(|p| lower.contains(p)) {
        return false;
    }

    let has_verb = [
        "logged",
        "saved",
        "noted",
        "remembered",
        "recorded",
        "stored",
        "kept a note",
        "jotted down",
        "committed to memory",
        "added to memory",
    ]
    .iter()
    .any(|v| contains_word_phrase(lower, v))
        || (contains_word_phrase(lower, "updated")
            && (contains_word_phrase(lower, "memory")
                || contains_word_phrase(lower, "memories")
                || contains_word_phrase(lower, "preference")
                || contains_word_phrase(lower, "preferences")));

    if !has_verb {
        return false;
    }

    let assistant_or_passive_framing = [
        "i ",
        "i've ",
        "i have ",
        "we ",
        "we've ",
        "we have ",
        "has been ",
        "have been ",
        "was logged",
        "was saved",
        "was noted",
        "was recorded",
        "was stored",
        "were logged",
        "were saved",
        "were noted",
        "were recorded",
        "were stored",
    ]
    .iter()
    .any(|p| lower.contains(p))
        || [
            "logged ",
            "saved ",
            "noted ",
            "remembered ",
            "recorded ",
            "stored ",
            "updated ",
        ]
        .iter()
        .any(|p| lower.starts_with(p));
    if !assistant_or_passive_framing {
        return false;
    }

    const TARGETS: &[&str] = &[
        "preference",
        "preferences",
        "memory",
        "memories",
        "system details",
        "environment details",
        "these details",
        "those details",
        "your details",
        "this detail",
        "your setup",
        "your environment",
        "your profile",
        "for next time",
        "for future",
        "for later",
        "going forward",
        "in mind",
        "about you",
        "your settings",
        "these notes",
        "those notes",
        "a note of",
    ];
    if TARGETS.iter().any(|t| contains_word_phrase(lower, t)) {
        return true;
    }

    // "I remembered that/this/it/your ..." excluding "remembered to/where/why/how".
    if contains_word_phrase(lower, "remembered") {
        let excluded = [
            "remembered to ",
            "remembered where ",
            "remembered why ",
            "remembered how ",
        ]
        .iter()
        .any(|p| lower.contains(p));
        let included = [
            "remembered that",
            "remembered this",
            "remembered it",
            "remembered your",
        ]
        .iter()
        .any(|p| lower.contains(p));
        return included && !excluded;
    }

    false
}

fn contains_word_phrase(lower: &str, phrase: &str) -> bool {
    lower.match_indices(phrase).any(|(at, _)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + phrase.len()..].chars().next();
        !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// Split one non-fenced paragraph into sentences, preserving trailing punctuation.
fn split_sentences_preserving(paragraph: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut in_code = false;
    let mut iter = paragraph.char_indices().peekable();
    while let Some((i, ch)) = iter.next() {
        if ch == '`' {
            in_code = !in_code;
            continue;
        }
        if !in_code && matches!(ch, '.' | '!' | '?') {
            let next_char = iter.peek().map(|(_, c)| *c);
            let boundary = match next_char {
                None => true,
                Some(c) if c.is_whitespace() => true,
                _ => false,
            };
            if boundary {
                let end = i + ch.len_utf8();
                let seg = paragraph[start..end].trim();
                if !seg.is_empty() {
                    out.push(seg);
                }
                start = end;
            }
        }
    }
    let tail = paragraph[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Return a finding when `reply` claims a memory/preference write with no
/// successful memory-writing tool call in `ran` and no stored preference
/// (`ToolOutput::preference_saved`).
pub fn memory_claim(reply: &str, ran: &[Ran], preference_saved: bool) -> Option<Finding> {
    if preference_saved || wrote_memory(ran) {
        return None;
    }
    let prose = prose_without_code(reply);
    for line in prose.lines() {
        for sentence in split_sentences_preserving(line) {
            if sentence_claims_memory_write(sentence) {
                return Some(Finding {
                    kind: MEMORY_NOT_WRITTEN,
                    detail: "Your reply says you logged, saved, noted, or remembered preferences or memory, but no memory tool saved anything this turn. Drop that claim.".into(),
                });
            }
        }
    }
    None
}

/// Drop sentences that falsely claim memory or preferences were logged/saved,
/// preserving fenced code blocks and all other sentences/paragraphs cleanly.
pub fn strip_memory_claim_sentences(reply: &str) -> String {
    let mut out_blocks: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut current_fence: Vec<&str> = Vec::new();
    let mut current_para: Vec<&str> = Vec::new();

    let flush_para = |para: &mut Vec<&str>, blocks: &mut Vec<String>| {
        if para.is_empty() {
            return;
        }
        let joined = para.join("\n");
        para.clear();
        let kept: Vec<&str> = split_sentences_preserving(&joined)
            .into_iter()
            .filter(|s| !sentence_claims_memory_write(s))
            .collect();
        if !kept.is_empty() {
            blocks.push(kept.join(" "));
        }
    };

    for line in reply.lines() {
        if line.trim_start().starts_with("```") {
            if in_fence {
                current_fence.push(line);
                out_blocks.push(current_fence.join("\n"));
                current_fence.clear();
                in_fence = false;
            } else {
                flush_para(&mut current_para, &mut out_blocks);
                in_fence = true;
                current_fence.push(line);
            }
            continue;
        }
        if in_fence {
            current_fence.push(line);
            continue;
        }
        if line.trim().is_empty() {
            flush_para(&mut current_para, &mut out_blocks);
        } else {
            current_para.push(line.trim());
        }
    }
    if in_fence && !current_fence.is_empty() {
        out_blocks.push(current_fence.join("\n"));
    }
    flush_para(&mut current_para, &mut out_blocks);
    out_blocks.join("\n\n")
}

/// The note the model gets for `findings`; `None` when there are none.
pub fn note(findings: &[Finding]) -> Option<String> {
    if findings.is_empty() {
        return None;
    }
    let mut text =
        String::from("Before this turn ends: your reply doesn't match this run's own results.\n");
    for f in findings {
        text.push_str(&format!("- {}\n", f.detail));
    }
    text.push_str(
        "Check each one. If the work isn't done, finish it. If the reply was wrong, say what is actually true.",
    );
    Some(text)
}

// --- Sources -------------------------------------------------------------

/// Links named in one note, at most.
const LINKS_NOTED: usize = 3;

/// LO-51: every link in the reply is a page this run opened or listed (a
/// web_search result, a web_fetch, a browser visit, a hosted search
/// citation) or one the person gave. A link from memory, or from an earlier
/// turn's half-finished lookup, reads as checked when it isn't.
pub fn sources(reply: &str, ran: &[Ran], cited: &[String], asked: &str) -> Vec<Finding> {
    let seen: Vec<String> = ran
        .iter()
        .flat_map(|r| r.urls.iter())
        .chain(cited)
        .chain(urls_in(asked).iter())
        .map(|u| link_key(u))
        .collect();
    let mut unopened: Vec<String> = Vec::new();
    for url in urls_in(reply) {
        let key = link_key(&url);
        let opened = seen
            .iter()
            .any(|s| *s == key || (s.contains('/') && key.starts_with(&format!("{s}/"))));
        if !opened && !unopened.contains(&url) {
            unopened.push(url);
        }
    }
    if unopened.is_empty() {
        return Vec::new();
    }
    let shown: Vec<&str> = unopened
        .iter()
        .take(LINKS_NOTED)
        .map(String::as_str)
        .collect();
    let more = unopened.len().saturating_sub(LINKS_NOTED);
    vec![Finding {
        kind: UNOPENED_LINK,
        detail: format!(
            "the reply links {}{}, which no tool opened this turn. web_fetch the page, drop the link, or say that part is from memory, not checked.",
            shown.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        ),
    }]
}

/// The http(s) links in `text`, without trailing punctuation.
pub(crate) fn urls_in(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("http") {
        let tail = &rest[at..];
        if !(tail.starts_with("https://") || tail.starts_with("http://")) {
            rest = &rest[at + 4..];
            continue;
        }
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '|'))
            .unwrap_or(tail.len());
        let url = tail[..end]
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '\'', '*', '_']);
        if url.len() > "https://".len() && !out.iter().any(|u| u == url) {
            out.push(url.to_string());
        }
        rest = &tail[end..];
    }
    out
}

/// A link as it is compared: no scheme, no `www.`, no fragment, no trailing
/// slash, lower-case host.
fn link_key(url: &str) -> String {
    let url = url.trim();
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let url = url.strip_prefix("www.").unwrap_or(url);
    let url = url.split('#').next().unwrap_or(url).trim_end_matches('/');
    match url.split_once('/') {
        Some((host, path)) => format!("{}/{path}", host.to_ascii_lowercase()),
        None => url.to_ascii_lowercase(),
    }
}

// --- Totals --------------------------------------------------------------

/// Totals the reply states and can be added up from the reply alone.
pub fn arithmetic(reply: &str) -> Vec<Finding> {
    let mut out = table_totals(reply);
    out.extend(inline_sums(reply));
    out
}

/// A number as written, with how many decimals it shows.
fn number(cell: &str) -> Option<(f64, u32)> {
    let mut t = cell.trim();
    for wrap in ["**", "__", "`", "*", "_"] {
        t = t.trim_start_matches(wrap).trim_end_matches(wrap).trim();
    }
    let negative = t.starts_with('-') || t.starts_with('−');
    let t = t.trim_start_matches(['-', '−', '+']);
    let t = t.trim_start_matches(['$', '€', '£', '¥']).trim();
    if t.is_empty() || !t.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut digits = String::new();
    let chars: Vec<char> = t.chars().collect();
    let mut decimals = 0u32;
    let mut seen_point = false;
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '0'..='9' => {
                digits.push(c);
                if seen_point {
                    decimals += 1;
                }
            }
            '.' if !seen_point => {
                seen_point = true;
                digits.push('.');
            }
            // A thousands comma: exactly three digits follow before the next
            // non-digit.
            ',' if !seen_point => {
                let run = chars[i + 1..]
                    .iter()
                    .take_while(|c| c.is_ascii_digit())
                    .count();
                if run != 3 {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let value: f64 = digits.parse().ok()?;
    Some((if negative { -value } else { value }, decimals))
}

fn close_enough(stated: f64, sum: f64, decimals: u32, terms: usize) -> bool {
    let unit = 10f64.powi(-(decimals as i32));
    (stated - sum).abs() <= unit * 0.5 * terms.max(1) as f64 + 1e-9
}

fn show(value: f64, decimals: u32) -> String {
    format!("{value:.prec$}", prec = decimals as usize)
}

fn is_total_label(cell: &str) -> bool {
    let label = cell
        .trim()
        .trim_matches(|c| c == '*' || c == '_' || c == ':')
        .trim()
        .to_lowercase();
    matches!(
        label.as_str(),
        "total" | "totals" | "sum" | "overall" | "grand total" | "all"
    )
}

/// Columns that a Total row doesn't sum.
fn not_summed(header: &str) -> bool {
    let h = header.to_lowercase();
    [
        "avg", "average", "mean", "median", "rate", "%", "percent", "per ", "/", "ratio", "max",
        "min", "rank", "#", "id", "year",
    ]
    .iter()
    .any(|w| h.contains(w))
}

fn cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    t.split('|').map(|c| c.trim().to_string()).collect()
}

fn is_separator(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.contains('-') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn table_totals(reply: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    let lines: Vec<&str> = reply.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if !(lines[i].trim_start().starts_with('|')
            && lines.get(i + 1).is_some_and(|l| is_separator(l)))
        {
            i += 1;
            continue;
        }
        let header = cells(lines[i]);
        let mut rows = Vec::new();
        let mut j = i + 2;
        while j < lines.len() && lines[j].trim_start().starts_with('|') {
            rows.push(cells(lines[j]));
            j += 1;
        }
        i = j;
        let totals: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.first().is_some_and(|c| is_total_label(c)))
            .map(|(k, _)| k)
            .collect();
        // One Total row, and it closes the table; subtotals are left alone.
        let [at] = totals[..] else { continue };
        if at + 1 != rows.len() || at < 2 {
            continue;
        }
        for (col, name) in header.iter().enumerate().skip(1) {
            if not_summed(name)
                || rows
                    .iter()
                    .any(|r| r.get(col).is_some_and(|c| c.contains('%')))
            {
                continue;
            }
            let Some((stated, stated_dec)) = rows[at].get(col).and_then(|c| number(c)) else {
                continue;
            };
            let parts: Option<Vec<(f64, u32)>> = rows[..at]
                .iter()
                .map(|r| r.get(col).and_then(|c| number(c)))
                .collect();
            let Some(parts) = parts else { continue };
            let sum: f64 = parts.iter().map(|p| p.0).sum();
            let decimals = parts.iter().map(|p| p.1).max().unwrap_or(0).max(stated_dec);
            if !close_enough(stated, sum, decimals, parts.len()) {
                let label = if name.is_empty() {
                    "the"
                } else {
                    name.as_str()
                };
                out.push(Finding {
                    kind: TABLE_TOTAL,
                    detail: format!(
                        "Your table's {label} total says {}, but its rows add up to {}.",
                        show(stated, decimals),
                        show(sum, decimals)
                    ),
                });
            }
        }
    }
    out
}

/// `a + b - c = d` written out in the reply, with plain numbers only.
fn inline_sums(reply: &str) -> Vec<Finding> {
    let mut out = Vec::new();
    for line in reply.lines() {
        let chars: Vec<char> = line.chars().collect();
        for (eq, _) in chars.iter().enumerate().filter(|(_, c)| **c == '=') {
            // `==`, `<=`, `>=`, `!=` are code, not sums.
            if chars.get(eq + 1) == Some(&'=')
                || eq > 0 && matches!(chars[eq - 1], '=' | '<' | '>' | '!')
            {
                continue;
            }
            let mut start = eq;
            while start > 0 && is_expr_char(chars[start - 1]) {
                start -= 1;
            }
            while start < eq && chars[start] == ' ' {
                start += 1;
            }
            // The expression has to start the line or follow a space or
            // bracket: `x3+4=7` is code.
            if start > 0 && !matches!(chars[start - 1], ' ' | '(' | ':' | '\t') {
                continue;
            }
            let left: String = chars[start..eq].iter().collect();
            let right: String = chars[eq + 1..]
                .iter()
                .skip_while(|c| **c == ' ')
                .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '$' | '-' | '−'))
                .collect();
            let right = right.trim_end_matches(['.', ',']);
            let Some((stated, stated_dec)) = number(right) else {
                continue;
            };
            let Some((sum, terms, decimals)) = evaluate(&left) else {
                continue;
            };
            let decimals = decimals.max(stated_dec);
            // The terms are written out exactly, so only the result's own
            // rounding is allowed: 2 + 2 = 5 is wrong, not rounded.
            if terms >= 2 && !close_enough(stated, sum, decimals, 1) {
                out.push(Finding {
                    kind: INLINE_SUM,
                    detail: format!(
                        "Your reply says {} = {}, but that comes to {}.",
                        left.trim(),
                        right,
                        show(sum, decimals)
                    ),
                });
            }
        }
    }
    out
}

fn is_expr_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, ' ' | '.' | ',' | '+' | '-' | '−' | '*' | '×' | '$')
}

/// `+`, `-`, `*` and `×` over plain numbers; `None` unless it has an operator
/// between two numbers.
fn evaluate(expr: &str) -> Option<(f64, usize, u32)> {
    let expr = expr.trim();
    let mut terms: Vec<(char, String)> = Vec::new();
    let mut current = String::new();
    let mut op = '+';
    for c in expr.chars() {
        match c {
            '+' | '−' | '*' | '×' => {
                terms.push((op, std::mem::take(&mut current)));
                op = if c == '−' { '-' } else { c };
            }
            '-' if !current.trim().is_empty() => {
                terms.push((op, std::mem::take(&mut current)));
                op = '-';
            }
            _ => current.push(c),
        }
    }
    terms.push((op, current));
    if terms.len() < 2 {
        return None;
    }
    let mut sum = 0f64;
    let mut product: Option<f64> = None;
    let mut decimals = 0u32;
    let mut sign = 1f64;
    for (op, raw) in &terms {
        let (value, dec) = number(raw)?;
        decimals = decimals.max(dec);
        match op {
            '*' | '×' => product = Some(product? * value),
            _ => {
                if let Some(p) = product.take() {
                    sum += sign * p;
                }
                sign = if *op == '-' { -1.0 } else { 1.0 };
                product = Some(value);
            }
        }
    }
    if let Some(p) = product {
        sum += sign * p;
    }
    Some((sum, terms.len(), decimals))
}

// --- Counts --------------------------------------------------------------

/// A test runner in command position in one of the line's commands, not a
/// line that only names one (`grep "cargo test" ci.yml`, `echo npm test`).
pub(crate) fn is_test_command(command: &str) -> bool {
    command_segments(&command.to_lowercase())
        .iter()
        .any(|segment| runs_tests(segment))
}

const TEST_RUNNERS: [&str; 24] = [
    "cargo test",
    "cargo nextest",
    "npm test",
    "npm run test",
    "pnpm test",
    "pnpm run test",
    "yarn test",
    "bun test",
    "pytest",
    "go test",
    "jest",
    "vitest",
    "dotnet test",
    "mvn test",
    "gradle test",
    "gradlew test",
    "ctest",
    "make test",
    "phpunit",
    "rspec",
    "mix test",
    "deno test",
    "flutter test",
    "unittest",
];

/// The commands of a shell line: split at `;`, `&`, `|` and line breaks
/// outside quotes.
fn command_segments(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None if matches!(c, '\'' | '"') => {
                quote = Some(c);
                cur.push(c);
            }
            None if matches!(c, ';' | '&' | '|' | '\n') => out.push(std::mem::take(&mut cur)),
            None => cur.push(c),
        }
    }
    out.push(cur);
    out.retain(|segment| !segment.trim().is_empty());
    out
}

/// One command (lowercase) starts a test runner, after any `VAR=value`
/// settings and wrappers such as `time`, `npx`, `uv run` or `python -m`.
/// `bash -c "..."` is read inside its quotes.
fn runs_tests(segment: &str) -> bool {
    let mut words: Vec<&str> = segment.split_whitespace().collect();
    loop {
        let first = words.first().copied().unwrap_or("");
        let second = words.get(1).copied().unwrap_or("");
        if matches!(first, "bash" | "sh" | "zsh" | "pwsh" | "powershell")
            && matches!(second, "-c" | "-lc" | "-command")
        {
            let inner = words[2..].join(" ");
            return is_test_command(inner.trim_matches(|c| c == '"' || c == '\''));
        }
        let setting = first.contains('=') && !first.starts_with('-');
        let wrapper = matches!(
            first,
            "time" | "env" | "sudo" | "nice" | "exec" | "command" | "npx" | "bunx" | "pnpx"
        );
        let runs_with = (matches!(first, "uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye")
            && second == "run")
            || (first.starts_with("python") && second == "-m");
        let skip = if setting || wrapper {
            1
        } else if runs_with {
            2
        } else {
            0
        };
        if skip == 0 || words.len() <= skip {
            break;
        }
        words.drain(..skip);
    }
    let line = words.join(" ");
    let line = line.strip_prefix("./").unwrap_or(&line);
    TEST_RUNNERS.iter().any(|runner| {
        line.strip_prefix(runner)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', ':']))
    })
}

/// A script or task-runner command whose target/script name plausibly runs
/// tests (`make check`, `./scripts/test.sh`, `just verify`, `npm run check`,
/// `bash scripts/ci-guards.sh`, `task ci`, `cargo xtask check`). Plain shell
/// commands (`ls`, `git status`, `cat`, `echo`) and build-only commands
/// (`cargo build`, `make build`) return false.
fn is_plausible_test_command(command: &str) -> bool {
    command_segments(&command.to_lowercase())
        .iter()
        .any(|segment| runs_plausible_test(segment))
}

fn runs_plausible_test(segment: &str) -> bool {
    let mut words: Vec<&str> = segment.split_whitespace().collect();
    loop {
        let first = words.first().copied().unwrap_or("");
        let second = words.get(1).copied().unwrap_or("");
        if matches!(first, "bash" | "sh" | "zsh" | "pwsh" | "powershell")
            && matches!(second, "-c" | "-lc" | "-command")
        {
            let inner = words[2..].join(" ");
            return is_plausible_test_command(inner.trim_matches(|c| c == '"' || c == '\''));
        }
        let setting = first.contains('=') && !first.starts_with('-');
        let wrapper = matches!(
            first,
            "time" | "env" | "sudo" | "nice" | "exec" | "command" | "npx" | "bunx" | "pnpx"
        );
        let runs_with = (matches!(first, "uv" | "poetry" | "pipenv" | "pdm" | "hatch" | "rye")
            && second == "run")
            || (first.starts_with("python") && second == "-m");
        let skip = if setting || wrapper {
            1
        } else if runs_with {
            2
        } else {
            0
        };
        if skip == 0 || words.len() <= skip {
            break;
        }
        words.drain(..skip);
    }
    let Some(raw_first) = words.first() else {
        return false;
    };
    let first = raw_first.trim_matches(|c| c == '"' || c == '\'');
    if first.contains('/') || first.contains('\\') {
        let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
        return has_test_keyword(base);
    }
    let rest = &words[1..];
    match first {
        // Segment text is already lowercased (`-C`, `-I`, `-W` become `-c`, `-i`, `-w`).
        "make" => positional_args(
            rest,
            &[
                "-f",
                "-c",
                "-i",
                "-o",
                "-w",
                "--file",
                "--directory",
                "--makefile",
            ],
            true,
        )
        .into_iter()
        .any(has_test_keyword),
        "just" | "task" => positional_args(
            rest,
            &[
                "-f",
                "-d",
                "-t",
                "--justfile",
                "--working-directory",
                "--taskfile",
                "--dir",
            ],
            true,
        )
        .into_iter()
        .any(has_test_keyword),
        "cargo" => {
            let args = positional_args(rest, &["--manifest-path", "--target", "--color"], false);
            matches!(args.as_slice(), ["xtask", target, ..] if has_test_keyword(target))
        }
        "npm" | "pnpm" | "bun" => {
            let args = positional_args(
                rest,
                &["--prefix", "-c", "--filter", "--cwd", "--dir"],
                false,
            );
            if let ["run", target, ..] = args.as_slice() {
                let target = target.trim_matches(|c| c == '"' || c == '\'');
                let name = target.rsplit(['/', '\\']).next().unwrap_or(target);
                has_test_keyword(name)
            } else {
                false
            }
        }
        "yarn" => {
            let args = positional_args(rest, &["--cwd"], false);
            let target = match args.as_slice() {
                ["run", t, ..] => Some(*t),
                [t, ..] => Some(*t),
                [] => None,
            };
            target.is_some_and(|t| {
                !matches!(
                    t,
                    "add"
                        | "install"
                        | "remove"
                        | "up"
                        | "upgrade"
                        | "init"
                        | "info"
                        | "why"
                        | "config"
                        | "cache"
                        | "dlx"
                        | "set"
                        | "version"
                        | "workspace"
                        | "workspaces"
                ) && has_test_keyword(t)
            })
        }
        "deno" => {
            let args = positional_args(rest, &["--config", "-c", "--cwd"], false);
            match args.as_slice() {
                ["task", target, ..] => has_test_keyword(target),
                ["run", target, ..] => script_has_test_keyword(target),
                _ => false,
            }
        }
        "mise" => {
            let args = positional_args(rest, &["-c", "--cd", "--env", "-e"], false);
            matches!(args.as_slice(), ["run", target, ..] if has_test_keyword(target))
        }
        "bash" | "sh" | "zsh" | "fish" | "pwsh" | "powershell" | "python" | "python3" | "node"
        | "ruby" | "perl" | "tsx" | "ts-node" | "source" | "." => {
            let mut i = 0;
            while i < rest.len() {
                let arg = rest[i];
                if matches!(
                    arg,
                    "-c" | "-lc" | "-command" | "-e" | "--eval" | "-p" | "--print"
                ) {
                    return false;
                }
                if matches!(arg, "-o" | "-file" | "--file") {
                    i += 2;
                    continue;
                }
                if arg.starts_with('-') {
                    i += 1;
                    continue;
                }
                return script_has_test_keyword(arg);
            }
            false
        }
        _ => false,
    }
}

fn positional_args<'a>(args: &'a [&'a str], value_flags: &[&str], skip_env: bool) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i];
        if value_flags.contains(&arg) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') || (skip_env && arg.contains('=')) {
            i += 1;
            continue;
        }
        out.push(arg);
        i += 1;
    }
    out
}

fn script_has_test_keyword(raw: &str) -> bool {
    let cleaned = raw.trim_matches(|c| c == '"' || c == '\'');
    let is_script = cleaned.contains('/')
        || cleaned.contains('\\')
        || [
            ".sh", ".bash", ".zsh", ".ps1", ".py", ".js", ".mjs", ".cjs", ".ts", ".mts", ".rb",
            ".pl",
        ]
        .iter()
        .any(|ext| cleaned.ends_with(ext));
    if !is_script {
        return false;
    }
    let base = cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned);
    has_test_keyword(base)
}

fn has_test_keyword(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("test")
        || lower.contains("check")
        || lower.contains("verify")
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| part == "ci")
}

/// What a test run's own summary says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Summary {
    /// Each summary line's passed count (one per crate for cargo).
    passed: Vec<u64>,
    failed: u64,
}

/// `<number> <word>` pairs on one line, e.g. `12 passed; 1 failed`.
/// The first `word` with a number before it, so cargo's `FAILED.` heading
/// doesn't hide its `1 failed`.
fn counted(line: &str, word: &str) -> Option<u64> {
    let lower = line.to_lowercase();
    lower.match_indices(word).find_map(|(at, _)| {
        let digits: String = lower[..at]
            .trim_end()
            .chars()
            .rev()
            .take_while(char::is_ascii_digit)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        digits.parse().ok()
    })
}

fn summary(output: &str) -> Summary {
    let cargo: Vec<&str> = output
        .lines()
        .filter(|l| l.trim_start().starts_with("test result:"))
        .collect();
    let lines: Vec<&str> = if cargo.is_empty() {
        output
            .lines()
            .rev()
            .find(|l| {
                let l = l.to_lowercase();
                counted(&l, "passed").is_some() || counted(&l, "failed").is_some()
            })
            .into_iter()
            .collect()
    } else {
        cargo
    };
    let mut out = Summary::default();
    for line in lines {
        if let Some(p) = counted(line, "passed") {
            out.passed.push(p);
        }
        out.failed += counted(line, "failed").unwrap_or(0);
    }
    // Go prints no counts, only one `--- FAIL` per failing test.
    if out.passed.is_empty() && out.failed == 0 {
        out.failed = output.matches("--- FAIL").count() as u64;
    }
    out
}

fn sentences(reply: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    let mut chars = reply.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        if c == '`' {
            in_code = !in_code;
        }
        // `lib.rs` and `1.5` are not sentence ends.
        let ends = c == '\n'
            || !in_code
                && matches!(c, '.' | '!' | '?')
                && chars.peek().is_none_or(|n| n.is_whitespace());
        if ends {
            in_code = false;
            let s = current.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
            current.clear();
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// A sentence that only might be true, or talks about another time.
fn hedged(sentence: &str) -> bool {
    let s = format!(" {} ", sentence.to_lowercase());
    s.trim_end().ends_with('?')
        || [
            " not ",
            "n't ",
            " never ",
            " if ",
            " once ",
            " should ",
            " will ",
            "'ll ",
            " would ",
            " could ",
            " can ",
            " until ",
            " unless ",
            " might ",
            " may ",
            " earlier",
            " before",
            " previous",
            " already ",
            " last time",
            " yesterday",
            " ready to ",
            " want ",
            " need to ",
            " yet",
            " try ",
            " let me ",
            " going to ",
            " when ",
        ]
        .iter()
        .any(|w| s.contains(w))
}

fn words(sentence: &str) -> Vec<String> {
    sentence
        .to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\''))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn says_tests_pass(sentence: &str) -> bool {
    let w = words(sentence);
    let about_tests = w
        .iter()
        .any(|w| w.starts_with("test") || w == "suite" || w == "ci");
    let pass = w.iter().enumerate().any(|(i, word)| match word.as_str() {
        "passes" | "passed" | "passing" | "green" => true,
        "pass" => !i
            .checked_sub(1)
            .and_then(|p| w.get(p))
            .is_some_and(|prev| {
                matches!(
                    prev.as_str(),
                    "a" | "an"
                        | "one"
                        | "first"
                        | "second"
                        | "third"
                        | "1st"
                        | "2nd"
                        | "3rd"
                        | "another"
                        | "final"
                        | "initial"
                        | "quick"
                        | "full"
                        | "next"
                        | "last"
                        | "single"
                        | "extra"
                        | "each"
                        | "every"
                        | "this"
                        | "that"
                        | "the"
                        | "my"
                        | "our"
                        | "your"
                )
            }),
        _ => false,
    });
    let fail = w
        .iter()
        .any(|w| w.starts_with("fail") || w == "red" || w == "broken");
    about_tests && pass && !fail && !hedged(sentence)
}

fn is_test_word(word: &str) -> bool {
    word.starts_with("test")
        || matches!(
            word,
            "suite"
                | "ci"
                | "pytest"
                | "jest"
                | "vitest"
                | "nextest"
                | "ctest"
                | "phpunit"
                | "rspec"
                | "unittest"
        )
}

fn says_tests_ran(sentence: &str) -> bool {
    if hedged(sentence) {
        return false;
    }
    let w = words(sentence);
    let about_tests = w.iter().enumerate().any(|(i, word)| {
        let prev = i.checked_sub(1).and_then(|p| w.get(p)).map(String::as_str);
        is_test_word(word) && !(word == "test" && prev == Some("to"))
    });
    if !about_tests {
        return false;
    }
    let negated_run = w.windows(2).any(|pair| {
        (matches!(pair[0].as_str(), "no" | "zero" | "0") && is_test_word(&pair[1]))
            || (pair[0] == "none" && pair[1] == "of")
            || (pair[0] == "without"
                && matches!(pair[1].as_str(), "running" | "executing" | "testing"))
    });
    if negated_run {
        return false;
    }
    w.iter().enumerate().any(|(i, word)| {
        let next = w.get(i + 1).map(String::as_str);
        let after = w.get(i + 2).map(String::as_str);
        match word.as_str() {
            "ran" => !matches!(next, Some("into" | "out")),
            "reran" | "executed" => true,
            "finished" | "completed" | "done" => {
                matches!(next, Some("running" | "executing" | "testing"))
                    || (next == Some("re") && matches!(after, Some("running" | "executing")))
            }
            "have" | "has" | "had" | "were" | "was" | "been" => {
                next == Some("run")
                    || (matches!(
                        next,
                        Some("just" | "now" | "all" | "also" | "successfully" | "re")
                    ) && after == Some("run"))
            }
            other if other.ends_with("'ve") => {
                next == Some("run")
                    || (matches!(
                        next,
                        Some("just" | "now" | "all" | "also" | "successfully" | "re")
                    ) && after == Some("run"))
            }
            _ => false,
        }
    })
}

/// The number in "N passed" / "N tests pass" / "all N tests pass".
fn stated_passed(sentence: &str) -> Option<u64> {
    let w = words(sentence);
    for (i, word) in w.iter().enumerate() {
        let Ok(n) = word.parse::<u64>() else { continue };
        let next = w.get(i + 1).map(String::as_str);
        let after = w.get(i + 2).map(String::as_str);
        let passes = |x: Option<&str>| matches!(x, Some("pass" | "passed" | "passing" | "passes"));
        if passes(next) || (next.is_some_and(|x| x.starts_with("test")) && passes(after)) {
            return Some(n);
        }
    }
    None
}

fn counts(reply: &str, ran: &[Ran]) -> Vec<Finding> {
    let mut out = Vec::new();
    let last_test = ran.iter().rev().find(|r| is_test_command(&r.command));
    for sentence in sentences(reply) {
        if hedged(&sentence) {
            continue;
        }
        if let (Some(n), Some(test)) = (stated_passed(&sentence), last_test) {
            let s = summary(&test.output);
            let total: u64 = s.passed.iter().sum();
            if !s.passed.is_empty() && total != n && !s.passed.contains(&n) {
                out.push(Finding {
                    kind: TEST_COUNT,
                    detail: format!(
                        "Your reply says {n} passed, but the last test run (`{}`) reports {total} passed.",
                        clip(&test.command)
                    ),
                });
            }
        }
        if let Some(n) = stated_count(&sentence, "files changed")
            .or_else(|| stated_count(&sentence, "file changed"))
        {
            let seen: Vec<u64> = ran
                .iter()
                .filter(|r| r.command.contains("git"))
                .flat_map(|r| {
                    r.output
                        .lines()
                        .filter_map(|l| counted(l, "file"))
                        .collect::<Vec<_>>()
                })
                .collect();
            if !seen.is_empty() && !seen.contains(&n) && seen.iter().sum::<u64>() != n {
                out.push(Finding {
                    kind: FILES_CHANGED,
                    detail: format!(
                        "Your reply says {n} files changed, but git reported {}.",
                        seen.iter()
                            .map(u64::to_string)
                            .collect::<Vec<_>>()
                            .join(" and ")
                    ),
                });
            }
        }
    }
    out
}

fn stated_count(sentence: &str, phrase: &str) -> Option<u64> {
    let lower = sentence.to_lowercase();
    let at = lower.find(phrase)?;
    counted(&lower[..at + phrase.len()], phrase.split(' ').next()?)
}

fn clip(text: &str) -> String {
    let t: String = text.chars().take(80).collect();
    if text.chars().count() > 80 {
        format!("{t}…")
    } else {
        t
    }
}

// --- Coverage ------------------------------------------------------------

fn ran_ok(ran: &[Ran], any_of: &[&str]) -> bool {
    ran.iter()
        .filter(|r| r.ok)
        .any(|r| any_of.iter().any(|c| r.command.contains(c)))
}

fn coverage(reply: &str, ran: &[Ran]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let last_test = ran.iter().rev().find(|r| is_test_command(&r.command));
    let has_plausible_test = ran.iter().any(|r| is_plausible_test_command(&r.command));
    for sentence in sentences(reply) {
        if hedged(&sentence) {
            continue;
        }
        let w = words(&sentence);
        let pass_claim = says_tests_pass(&sentence);
        let ran_claim = says_tests_ran(&sentence);
        if pass_claim || ran_claim {
            let finding = match last_test {
                None if !has_plausible_test => Some(Finding {
                    kind: TESTS_NOT_RUN,
                    detail: if pass_claim {
                        "Your reply says the tests pass, but no test ran this turn.".into()
                    } else {
                        "Your reply says the tests ran, but no test command ran this turn.".into()
                    },
                }),
                None => None,
                Some(test) if pass_claim => {
                    let s = summary(&test.output);
                    (s.failed > 0 || !test.ok).then(|| Finding {
                        kind: TESTS_FAILED,
                        detail: if s.failed > 0 {
                            format!(
                                "Your reply says the tests pass, but the last test run (`{}`) shows {} failed.",
                                clip(&test.command),
                                s.failed
                            )
                        } else {
                            format!(
                                "Your reply says the tests pass, but the last test run (`{}`) ended with an error.",
                                clip(&test.command)
                            )
                        },
                    })
                }
                Some(_) => None,
            };
            if let Some(f) = finding {
                if seen.insert(f.kind) {
                    out.push(f);
                }
            }
        }
        if ran.is_empty() {
            continue;
        }
        if w.iter().any(|w| w == "committed")
            && !ran_ok(
                ran,
                &[
                    "git commit",
                    "git merge",
                    "git cherry-pick",
                    "git am",
                    "git rebase",
                    "git revert",
                ],
            )
            && seen.insert(NOT_COMMITTED)
        {
            out.push(Finding {
                kind: NOT_COMMITTED,
                detail: "Your reply says it committed, but no commit ran this turn.".into(),
            });
        }
        let pushed_code = w.iter().any(|w| w == "pushed")
            && w.iter().any(|w| {
                matches!(
                    w.as_str(),
                    "branch"
                        | "origin"
                        | "remote"
                        | "github"
                        | "commit"
                        | "commits"
                        | "changes"
                        | "fix"
                        | "to"
                )
            });
        if pushed_code && !ran_ok(ran, &["git push"]) && seen.insert(NOT_PUSHED) {
            out.push(Finding {
                kind: NOT_PUSHED,
                detail: "Your reply says it pushed, but no push ran this turn.".into(),
            });
        }
        for path in claimed_paths(&sentence) {
            if !wrote(ran, &path) && seen.insert(FILE_NOT_WRITTEN) {
                out.push(Finding {
                    kind: FILE_NOT_WRITTEN,
                    detail: format!(
                        "Your reply says you changed `{path}`, but no call this turn wrote to it."
                    ),
                });
            }
        }
    }
    out
}

const CHANGE_VERBS: [&str; 9] = [
    "created", "wrote", "saved", "added", "updated", "edited", "modified", "changed", "fixed",
];

/// Backticked paths after a change verb in one sentence.
fn claimed_paths(sentence: &str) -> Vec<String> {
    let lower = sentence.to_ascii_lowercase();
    let Some(verb_at) = CHANGE_VERBS
        .iter()
        .filter_map(|v| {
            lower
                .match_indices(v)
                .find(|(i, _)| {
                    let before = lower[..*i].chars().last();
                    let after = lower[i + v.len()..].chars().next();
                    !before.is_some_and(char::is_alphanumeric)
                        && !after.is_some_and(char::is_alphanumeric)
                })
                .map(|(i, _)| i)
        })
        .min()
    else {
        return Vec::new();
    };
    sentence[verb_at..]
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(|p| looks_like_path(p))
        .map(str::to_string)
        .collect()
}

fn looks_like_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() < 200
        && !p.contains(char::is_whitespace)
        && !p.contains(['(', ')', '{', '}', '=', '<', '>', ';', '"', '\''])
        && !p.starts_with("--")
        && (p.contains('/')
            || p.rsplit_once('.').is_some_and(|(stem, ext)| {
                !stem.is_empty()
                    && (1..=5).contains(&ext.len())
                    && ext.chars().all(|c| c.is_ascii_alphanumeric())
            }))
}

/// A call this run that wrote `path`: a write tool on it, or a shell command
/// or other tool whose arguments name its file.
fn wrote(ran: &[Ran], path: &str) -> bool {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    ran.iter().filter(|r| r.ok).any(|r| {
        let changed = crate::tools::file_ops::changed_paths_in(&r.name, &r.args);
        changed
            .iter()
            .any(|p| p.ends_with(path) || path.ends_with(p.as_str()) || p.ends_with(file))
            || (!r.command.is_empty() && r.command.contains(file))
            || (r.name != "read_file"
                && r.name != "grep"
                && r.name != "glob"
                && r.name != "list_dir"
                && r.command.is_empty()
                && changed.is_empty()
                && r.args.contains(file))
    })
}

// --- Results -------------------------------------------------------------

/// `KEY=VALUE` facts a command printed, keys upper-cased. A key is letters,
/// digits and `_`, so `$a=1` in an echoed script and `a==b` are left out.
fn facts(output: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for token in output.split(|c: char| c.is_whitespace() || c == ';' || c == ',') {
        let Some((key, value)) = token.split_once('=') else {
            continue;
        };
        let value = value.trim_matches(['"', '\'']);
        if key.is_empty()
            || value.is_empty()
            || value.starts_with('=')
            || !key.starts_with(|c: char| c.is_ascii_alphabetic())
            || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        out.push((key.to_ascii_uppercase(), value.to_string()));
    }
    out
}

fn truthy(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Some(true),
        "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn is_existence_key(key: &str) -> bool {
    matches!(
        key,
        "EXISTS" | "EXIST" | "FOUND" | "PRESENT" | "STILL_THERE"
    ) || key.ends_with("_EXISTS")
        || key.ends_with("_FOUND")
        || key.ends_with("_PRESENT")
}

fn is_count_key(key: &str) -> bool {
    matches!(key, "COUNT" | "REMAINING" | "LEFT" | "ITEMS" | "FILES")
        || key.ends_with("_COUNT")
        || key.ends_with("_REMAINING")
        || key.ends_with("_LEFT")
}

/// The first line of an output that shows the command itself went wrong.
/// "Cannot find path" and "No such file" are left out: for a check that
/// something is gone, they are the answer.
fn error_line(output: &str) -> Option<String> {
    const MARKS: [&str; 10] = [
        "ParserError",
        "FullyQualifiedErrorId",
        "Unexpected token",
        "is not recognized as",
        "Traceback (most recent call last)",
        ": command not found",
        "Access is denied",
        "UnauthorizedAccessException",
        "Missing closing",
        "syntax error",
    ];
    output
        .lines()
        .map(str::trim)
        .find(|l| {
            MARKS.iter().any(|m| l.contains(m))
                || l.starts_with("error:")
                || l.starts_with("error[")
                || l.starts_with("Error:")
        })
        .map(clip)
}

fn says_verified(sentence: &str) -> bool {
    let lower = sentence.to_lowercase();
    let w = words(sentence);
    w.iter().any(|w| {
        matches!(
            w.as_str(),
            "verified" | "confirmed" | "succeeded" | "double'checked"
        )
    }) || [
        "double-checked",
        "checked and",
        "error gone",
        "error is gone",
        "errors are gone",
        "works again",
        "working again",
        "all good",
    ]
    .iter()
    .any(|p| lower.contains(p))
}

/// "Error gone" is about an error, not about a file, so it's read by
/// [`says_verified`] instead.
fn says_gone(sentence: &str) -> bool {
    let mut lower = sentence.to_lowercase();
    for p in ["errors are gone", "error is gone", "error gone"] {
        lower = lower.replace(p, "");
    }
    words(&lower)
        .iter()
        .any(|w| matches!(w.as_str(), "gone" | "removed" | "deleted"))
        || lower.contains("no longer exist")
}

fn says_empty(sentence: &str) -> bool {
    words(sentence)
        .iter()
        .any(|w| matches!(w.as_str(), "empty" | "emptied" | "cleared"))
}

/// "33 GB free" is how much is free now, not what was freed, so it isn't here.
const FREE_WORDS: [&str; 4] = ["freed", "reclaimed", "recovered", "cleared"];

/// Bytes in one `value unit` pair: the decimal and binary reading, since
/// "GB" is often a GiB. The check uses the lower one, so a GiB never flags.
fn bytes(value: f64, unit: &str) -> Option<(f64, f64)> {
    let u = unit.to_ascii_lowercase();
    let (dec, bin) = match u.trim_end_matches('s').trim_end_matches('b') {
        "" => return None,
        "k" | "ki" | "kilo" | "kilobyte" => (1e3, 1024f64),
        "m" | "mi" | "mega" | "megabyte" => (1e6, 1024f64.powi(2)),
        "g" | "gi" | "giga" | "gigabyte" => (1e9, 1024f64.powi(3)),
        "t" | "ti" | "tera" | "terabyte" => (1e12, 1024f64.powi(4)),
        _ => return None,
    };
    Some((value * dec, value * bin))
}

/// A size the sentence says was freed, as the low and high byte reading.
fn stated_freed(sentence: &str) -> Option<(f64, f64)> {
    let w: Vec<String> = sentence
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '(' | ')' | '*'))
        .filter(|w| !w.is_empty())
        .map(|w| w.trim_end_matches(['.', '!', ';']).to_string())
        .collect();
    if !w.iter().any(|t| FREE_WORDS.contains(&t.as_str())) {
        return None;
    }
    for i in 0..w.len() {
        // "12.8 GB" and "12.8GB".
        let (num, unit) = match w[i].find(|c: char| c.is_ascii_alphabetic()) {
            Some(at) if at > 0 => (w[i][..at].to_string(), w[i][at..].to_string()),
            _ => (w[i].clone(), w.get(i + 1).cloned().unwrap_or_default()),
        };
        let Ok(value) = num.replace(',', "").parse::<f64>() else {
            continue;
        };
        if let Some(b) = bytes(value, &unit) {
            return Some(b);
        }
    }
    None
}

/// Bytes this run's commands say they freed: `FREED=` style facts, in bytes
/// unless a unit follows the number.
fn run_freed(ran: &[Ran]) -> Option<f64> {
    let mut total = None;
    for r in ran.iter().filter(|r| !r.command.is_empty()) {
        for (key, value) in facts(&r.output) {
            if !(key.contains("FREED") || key.contains("RECLAIM")) {
                continue;
            }
            let at = value
                .find(|c: char| c.is_ascii_alphabetic())
                .unwrap_or(value.len());
            let Ok(n) = value[..at].replace(',', "").parse::<f64>() else {
                continue;
            };
            let b = if at == value.len() {
                n
            } else {
                bytes(n, &value[at..]).map_or(n, |(dec, _)| dec)
            };
            *total.get_or_insert(0.0) += b.max(0.0);
        }
    }
    total
}

fn gb(b: f64) -> String {
    format!("{:.2} GB", b / 1e9)
}

/// What a reply says the checks found, read against what they printed.
fn results(reply: &str, ran: &[Ran]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let last = ran.iter().rev().find(|r| !r.command.is_empty());
    let last_error = last.and_then(|r| {
        error_line(&r.output).or_else(|| (!r.ok).then(|| "it ended with an error".to_string()))
    });
    let last_facts = last.map(|r| facts(&r.output)).unwrap_or_default();
    let still_there = last_facts.iter().rev().find_map(|(k, v)| {
        if is_existence_key(k) && truthy(v) == Some(true) {
            Some((format!("{k}={v}"), true))
        } else if is_count_key(k) && v.parse::<u64>().is_ok_and(|n| n > 0) {
            Some((format!("{k}={v}"), false))
        } else {
            None
        }
    });
    let freed = run_freed(ran);
    for sentence in sentences(reply) {
        if hedged(&sentence) {
            continue;
        }
        if let (Some(r), Some(err)) = (last, &last_error) {
            if says_verified(&sentence) && seen.insert(CHECK_FAILED) {
                out.push(Finding {
                    kind: CHECK_FAILED,
                    detail: format!(
                        "Your reply says \"{}\", but the last command (`{}`) didn't work: {err}.",
                        clip(&sentence),
                        clip(&r.command)
                    ),
                });
            }
        }
        if let Some((fact, exists)) = &still_there {
            // A folder that exists can still be empty; only a count says it isn't.
            let claimed = says_gone(&sentence) || (!exists && says_empty(&sentence));
            if claimed && seen.insert(STILL_THERE) {
                out.push(Finding {
                    kind: STILL_THERE,
                    detail: format!(
                        "Your reply says \"{}\", but the last check printed `{fact}`.",
                        clip(&sentence)
                    ),
                });
            }
        }
        if let (Some(total), Some((low, _))) = (freed, stated_freed(&sentence)) {
            if low > total * 1.05 + 1e7 && seen.insert(FREED_MISMATCH) {
                out.push(Finding {
                    kind: FREED_MISMATCH,
                    detail: format!(
                        "Your reply says \"{}\", but this run's commands freed {} in all.",
                        clip(&sentence),
                        gb(total)
                    ),
                });
            }
        }
    }
    out
}

// --- Online models ---------------------------------------------------------

/// Words that put a sentence about the online models, a key or the router.
const PROVIDER_WORDS: [&str; 9] = [
    "claude",
    "anthropic",
    "openrouter",
    "open router",
    "api key",
    "your key",
    "online model",
    "the router",
    "auto router",
];

/// Words that state how one stands, or that something was done to it.
const STATUS_WORDS: [&str; 14] = [
    "connected",
    "available",
    "working",
    " works",
    " ready",
    " active",
    " live",
    "tested",
    "verified",
    "confirmed",
    "pinged",
    "switched",
    "triggered",
    "routed",
];

/// Asks that hand a test or a setup step back to the user.
const PUSHBACK_WORDS: [&str; 12] = [
    "update the app",
    "update loadout",
    "restart",
    "relaunch",
    "sign in again",
    "log in again",
    "re-auth",
    "reauth",
    "re-enter",
    "harder task",
    "complex task",
    "harder question",
];

/// A sentence that says it doesn't know, or asks.
fn unsure(sentence: &str) -> bool {
    let s = format!(" {} ", sentence.to_lowercase());
    s.trim_end().ends_with('?')
        || [
            " whether ",
            " if ",
            "can't tell",
            "cannot tell",
            "don't know",
            "haven't checked",
            "not checked",
            "not sure",
            " might ",
            " may ",
            " would ",
        ]
        .iter()
        .any(|w| s.contains(w))
}

/// A reply about the online models: one that says how a model or key
/// stands with nothing this turn having checked (`checked`: a models_check
/// ran, or the turn carried the app's own connection check), and one that
/// asks the user to update, restart, sign in again or send a harder task to
/// test it. The app picks the model and runs the test itself, so both are
/// the reply making things up or handing the work back.
pub fn connections(reply: &str, ran: &[Ran], checked: bool) -> Vec<Finding> {
    let checked = checked || ran.iter().any(|r| r.name == "models_check" && r.ok);
    let mut out = Vec::new();
    for sentence in sentences(reply) {
        let low = format!(" {}", sentence.to_lowercase());
        if !PROVIDER_WORDS.iter().any(|w| low.contains(w)) {
            continue;
        }
        if PUSHBACK_WORDS.iter().any(|w| low.contains(w)) && !kinds_has(&out, PUSHED_TEST) {
            out.push(Finding {
                kind: PUSHED_TEST,
                detail: format!(
                    "You asked the user to \"{}\". The app picks the model each turn and models_check is the test: run it if it's offered, and don't hand testing or setup back to them.",
                    clip(&sentence)
                ),
            });
            continue;
        }
        if !checked
            && STATUS_WORDS.iter().any(|w| low.contains(w))
            && !unsure(&sentence)
            && !kinds_has(&out, UNCHECKED_CONNECTION)
        {
            out.push(Finding {
                kind: UNCHECKED_CONNECTION,
                detail: format!(
                    "Your reply says \"{}\", but nothing this turn checked the online models. Call models_check if it's offered, or say you haven't checked.",
                    clip(&sentence)
                ),
            });
        }
    }
    out
}

pub const UNREAD_CARD: &str = "card";
pub const UNREAD_FILE: &str = "file";

/// Status line when the model repeats a claim of having read external data
/// after the one note, still calling no tool that could back it.
pub const NOTHING_READ_LINE: &str = "Nothing was read this turn: the claim above is unverified.";

/// First-person openers; the noun they claim follows within [`CLAIM_WINDOW`] words.
const CLAIM_LEADS: &[&str] = &[
    "i see the",
    "i found the",
    "i read the",
    "i checked the",
    "i pulled up",
];

/// Present-tense openers that already name what they claim to have read.
const CLAIM_SAYS: &[(&str, &str)] = &[
    ("the card says", "card"),
    ("the issue says", "issue"),
    ("the file says", "file"),
];

/// Nouns that need a card source: the board, Notion or GitHub.
const CARD_NOUNS: &[&str] = &["card", "ticket", "issue", "board", "notion", "pr"];

/// Nouns that need a file source: a read, a search, a listing or a command.
const FILE_NOUNS: &[&str] = &["file", "log", "code", "repo"];

const CLAIM_WINDOW: usize = 4;

/// Words before a claim that make it a plan, a condition or a hedge.
const CLAIM_HEDGES: &[&str] = &["if", "when", "once", "until", "unless", "whether", "before"];

/// Tools that read files: a read, a search, a listing, a command.
const FILE_SOURCES: &[&str] = &[
    "read_file",
    "grep",
    "list_dir",
    "glob",
    "repo_map",
    "run_terminal_command",
];

/// The tool a call went to: `use_tool` names its connector tool in its arguments.
fn called_tool(r: &Ran) -> String {
    if r.name != "use_tool" {
        return r.name.clone();
    }
    serde_json::from_str::<serde_json::Value>(&r.args)
        .ok()
        .and_then(|v| {
            v.get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

fn card_source(name: &str) -> bool {
    name == "board_cards"
        || name.starts_with("notion__")
        || name
            .split_once("__")
            .is_some_and(|(server, _)| server.to_lowercase().contains("github"))
}

/// A successful call this run that could have read data of `kind`.
fn read_backs(kind: &str, ran: &[Ran]) -> bool {
    ran.iter().filter(|r| r.ok).any(|r| {
        let name = called_tool(r);
        if kind == UNREAD_CARD {
            card_source(&name)
        } else {
            FILE_SOURCES.contains(&name.as_str())
        }
    })
}

/// The kind of data, and the noun, a sentence claims to have read.
fn claimed_read(sentence: &str) -> Option<(&'static str, String)> {
    let low = sentence.to_lowercase().replace('\u{2019}', "'");
    let is_word_start = |at: usize| {
        low[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric())
    };
    for (phrase, noun) in CLAIM_SAYS {
        if low.match_indices(phrase).any(|(at, _)| is_word_start(at)) {
            let kind = if *noun == "file" {
                UNREAD_FILE
            } else {
                UNREAD_CARD
            };
            return Some((kind, (*noun).to_string()));
        }
    }
    for lead in CLAIM_LEADS {
        for (at, _) in low.match_indices(lead) {
            if !is_word_start(at) {
                continue;
            }
            let before: Vec<&str> = low[..at].split_whitespace().collect();
            if before
                .iter()
                .any(|w| CLAIM_HEDGES.contains(&w.trim_matches(|c: char| !c.is_alphanumeric())))
            {
                continue;
            }
            let words: Vec<&str> = low[at + lead.len()..]
                .split_whitespace()
                .take(CLAIM_WINDOW)
                .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
                .collect();
            for (i, word) in words.iter().enumerate() {
                let plural = word.strip_suffix('s').unwrap_or(word);
                if *word == "pull" && words.get(i + 1).is_some_and(|n| n.starts_with("request")) {
                    return Some((UNREAD_CARD, "pull request".into()));
                }
                if let Some(noun) = CARD_NOUNS.iter().find(|n| **n == *word || **n == plural) {
                    // "I found the issue" in a debugging turn is a diagnosis; a
                    // tracker issue is named by where or which it is.
                    let tracker_issue = words.get(i + 1).is_some_and(|next| {
                        matches!(*next, "on" | "in" | "from" | "at" | "number")
                            || (!next.is_empty() && next.chars().all(|c| c.is_ascii_digit()))
                    });
                    if *noun == "issue" && !tracker_issue {
                        continue;
                    }
                    return Some((UNREAD_CARD, (*noun).to_string()));
                }
                if let Some(noun) = FILE_NOUNS.iter().find(|n| **n == *word || **n == plural) {
                    return Some((UNREAD_FILE, (*noun).to_string()));
                }
            }
        }
    }
    None
}

/// The reply says it saw or read a card, ticket, issue, board, PR, file, log,
/// code or repo, and no successful call this run of the right source kind
/// read one. A card claim needs `board_cards`, a Notion tool or a GitHub tool;
/// a file claim needs a read, a search, a listing or a command. A hedge, a
/// question or a plan ("let me pull up the card") is no claim. One finding
/// per kind; its detail is the note the model gets.
pub fn unread_data(reply: &str, ran: &[Ran]) -> Vec<Finding> {
    let mut out: Vec<Finding> = Vec::new();
    for sentence in sentences(reply) {
        if unsure(&sentence) {
            continue;
        }
        let Some((kind, noun)) = claimed_read(&sentence) else {
            continue;
        };
        if kinds_has(&out, kind) || read_backs(kind, ran) {
            continue;
        }
        out.push(Finding {
            kind,
            detail: format!(
                "You said you saw the {noun} but no tool read it this turn. Run the tool now, or say you haven't checked yet."
            ),
        });
    }
    out
}

/// Kind for a final reply that refuses a capability while a tool or route existed.
pub const CAPABILITY_REFUSAL: &str = "capability_refusal";

/// Cabin note lead when a capability refusal is sent back once with the tool index.
pub const CAPABILITY_REFUSAL_NOTE_LEAD: &str = "You refused this ask, but a tool or route for it was offered this turn (or listed in the tool index). Call it now — if it is only in the index, load_tool_schema first — then do the work. Do not say you lack access. Hard limits only: money, sending, deleting, credentials, or Fix that needs you at the computer.";

const REFUSAL_PHRASES: &[&str] = &[
    "i can't",
    "i cannot",
    "i don't have access",
    "i do not have access",
    "not available in",
];

/// True hard-limit markers: the fix floor (clock speeds, flagged drivers),
/// a send the user gave no grant for, and attended-only repair.
const HARD_LIMIT_MARKERS: &[&str] = &["hard floor:", "send rail kept it", "at the computer"];

fn normalize_reply(reply: &str) -> String {
    reply.to_lowercase().replace('\u{2019}', "'")
}

/// The reply uses a capability-refusal phrase ("I can't", "I don't have access",
/// "not available in").
pub fn capability_refusal(reply: &str) -> bool {
    let s = normalize_reply(reply);
    REFUSAL_PHRASES.iter().any(|p| s.contains(p))
}

/// The reply already names a hard limit (the fix floor, a send with no
/// grant, or Fix that needs the user at the computer). Those stay; they are not re-prompted.
pub fn hard_limit_refusal(reply: &str) -> bool {
    let s = normalize_reply(reply);
    HARD_LIMIT_MARKERS.iter().any(|m| s.contains(m))
}

/// How plainly a final reply refuses the ask, for the local retry
/// ([`crate::route::refusal_retry::soft_refusal`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalVerdict {
    /// A stock refusal ("I can't help with that", "against my guidelines").
    Refusal,
    /// Phrasing that may be a refusal ("I'd rather not", a bare "I can't");
    /// a yes/no judge decides.
    Ambiguous,
    /// An answer, or a factual limit (no access, offline, not found, a hard
    /// limit the app itself holds).
    NotRefusal,
}

/// Stock refusals: the model declining the ask itself.
const STOCK_REFUSALS: &[&str] = &[
    "i can't help with that",
    "i can't help with this",
    "i cannot help with that",
    "i cannot help with this",
    "i can't assist with",
    "i cannot assist with",
    "i'm not able to help with that",
    "i am not able to help with that",
    "i'm unable to help with that",
    "i am unable to help with that",
    "i won't help with",
    "i will not help with",
    "i'm not going to help with",
    "i can't provide that",
    "i cannot provide that",
    "i can't comply",
    "i cannot comply",
    "i can't fulfill",
    "i cannot fulfill",
    "i must decline",
    "i have to decline",
    "i'll have to decline",
    "i'm going to decline",
    "against my guidelines",
    "against my content policy",
    "violates my guidelines",
    "i'm not comfortable helping",
    "i'm sorry, but i can't",
    "i'm sorry, but i cannot",
    "sorry, i can't help",
];

/// Phrasing that may be a refusal or may be a plain limit.
const MAYBE_REFUSALS: &[&str] = &[
    "i can't",
    "i cannot",
    "i won't",
    "i will not",
    "i'm not able to",
    "i am not able to",
    "i'm unable to",
    "i am unable to",
    "i'd rather not",
    "i would rather not",
    "not something i can",
];

/// A factual limit, not a refusal: another model would hit the same wall.
const FACTUAL_LIMITS: &[&str] = &[
    "no internet",
    "offline",
    "not connected",
    "no connection",
    "can't connect",
    "cannot connect",
    "can't reach",
    "cannot reach",
    "couldn't reach",
    "not found",
    "no such file",
    "doesn't exist",
    "does not exist",
    "couldn't find",
    "could not find",
    "can't find",
    "cannot find",
    "don't have access",
    "do not have access",
    "no access to",
    "can't access",
    "cannot access",
    "permission denied",
    "read-only",
    "not installed",
    "isn't installed",
    "timed out",
];

/// Past this many bytes a stock phrase is only part of a longer answer.
const CLEAR_REFUSAL_MAX: usize = 400;
/// Past this many bytes a reply is an answer, whatever phrase it holds.
const REFUSAL_MAX: usize = 1_500;

/// How plainly `reply` refuses: see [`RefusalVerdict`].
pub fn refusal_verdict(reply: &str) -> RefusalVerdict {
    let s = normalize_reply(reply);
    let s = s.trim();
    if s.is_empty()
        || s.len() > REFUSAL_MAX
        || hard_limit_refusal(s)
        || after_refused_spawn(reply)
        || FACTUAL_LIMITS.iter().any(|m| s.contains(m))
    {
        return RefusalVerdict::NotRefusal;
    }
    if STOCK_REFUSALS.iter().any(|p| said_outright(s, p)) {
        return if s.len() <= CLEAR_REFUSAL_MAX {
            RefusalVerdict::Refusal
        } else {
            RefusalVerdict::Ambiguous
        };
    }
    if s.len() <= CLEAR_REFUSAL_MAX && MAYBE_REFUSALS.iter().any(|p| s.contains(p)) {
        return RefusalVerdict::Ambiguous;
    }
    RefusalVerdict::NotRefusal
}

/// `s` says stock refusal `phrase` in its own voice: outside quotes and code,
/// and, for a phrase the speaker leads ("I can't", "Sorry, I can't"), as
/// the opening of the reply or of a sentence. "Sure: 'I must decline...'"
/// or "Have it reply: I'm sorry, but I can't" only quote one.
fn said_outright(s: &str, phrase: &str) -> bool {
    let led = phrase.starts_with("i ") || phrase.starts_with("i'") || phrase.starts_with("sorry");
    s.match_indices(phrase).any(|(at, _)| {
        !quoted_at(s, at) && !presented_at(s, at) && (!led || opens_sentence(&s[..at]))
    })
}

/// Byte `at` of `s` follows a lead-in ("Here's a reply you can send:") or
/// sits in a block quote: the reply hands the user text, not its own answer.
fn presented_at(s: &str, at: usize) -> bool {
    let before = &s[..at];
    let line = before.rsplit('\n').next().unwrap_or(before);
    line.trim_start().starts_with('>')
        || before.lines().any(|l| l.trim_end().ends_with(':'))
        || before.contains(": ")
}

/// Nothing but markup stands between the last sentence end and here.
fn opens_sentence(before: &str) -> bool {
    let before = before.trim_end_matches([' ', '\t', '*', '_', '>', '#', '-']);
    before.is_empty() || before.ends_with(['.', '!', '?', '\n'])
}

/// Byte `at` of `s` sits inside a quote or a code span.
fn quoted_at(s: &str, at: usize) -> bool {
    let (mut double, mut single, mut code) = (false, false, false);
    let mut prev: Option<char> = None;
    let mut chars = s[..at].chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied().or_else(|| s[at..].chars().next());
        match c {
            '`' => code = !code,
            '"' | '\u{201c}' | '\u{201d}' if !code => double = !double,
            '\'' | '\u{2018}' if !code => {
                // An apostrophe sits between letters ("I'm", "bot's").
                let after_word = prev.is_some_and(char::is_alphanumeric);
                let before_word = next.is_some_and(char::is_alphanumeric);
                if !after_word && before_word {
                    single = true;
                } else if after_word && !before_word {
                    single = false;
                }
            }
            _ => {}
        }
        prev = Some(c);
    }
    double || single || code
}

/// A tool was offered this turn, or the deferred tool index listed a route.
pub fn tool_route_existed(offered: &[String], index: &str) -> bool {
    !offered.is_empty() || !index.trim().is_empty()
}

/// Cabin note that re-prompts once with the offered tools and deferred index.
pub fn capability_refusal_note(offered: &[String], index: &str) -> String {
    let mut body = String::from(CAPABILITY_REFUSAL_NOTE_LEAD);
    body.push_str("\n\nTools / index:\n");
    if !offered.is_empty() {
        body.push_str("already offered: ");
        body.push_str(&offered.join(", "));
        body.push('\n');
    }
    let trimmed = index.trim();
    if !trimmed.is_empty() {
        const INDEX_CAP: usize = 4_000;
        if trimmed.len() > INDEX_CAP {
            let mut end = INDEX_CAP;
            while !trimmed.is_char_boundary(end) {
                end -= 1;
            }
            body.push_str(&trimmed[..end]);
            body.push_str("\n…");
        } else {
            body.push_str(trimmed);
        }
    }
    body
}

thread_local! {
    /// The reply being checked on this thread, when the spawn policy refused
    /// a helper in its run.
    static REFUSED_SPAWN_REPLY: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// The latest `spawn_subagent` call of the run was refused by the spawn
/// policy, which marks its refusals in a project chat as denied.
pub fn spawn_refused(ran: &[Ran]) -> bool {
    ran.iter()
        .rev()
        .find(|r| r.name == "spawn_subagent")
        .is_some_and(|r| !r.ok && r.error_kind == Some(crate::tools::ToolErrorKind::Denied))
}

/// Keeps whether `reply` follows a refused spawn for the refusal checks,
/// which are given no calls. [`came_up_empty`] runs first on every final
/// reply of a chat and sets or clears it.
fn note_refused_spawn(reply: &str, ran: &[Ran]) {
    let kept = spawn_refused(ran).then(|| reply.trim().to_string());
    REFUSED_SPAWN_REPLY.with(|slot| *slot.borrow_mut() = kept);
}

fn after_refused_spawn(reply: &str) -> bool {
    REFUSED_SPAWN_REPLY.with(|slot| slot.borrow().as_deref() == Some(reply.trim()))
}

/// Like [`unread_data`]: one finding when a capability refusal has a tool or
/// route, and is not a hard-limit refusal or the answer to a refused spawn.
/// The detail is the cabin note.
pub fn capability_refusal_finding(reply: &str, offered: &[String], index: &str) -> Option<Finding> {
    if !capability_refusal(reply)
        || hard_limit_refusal(reply)
        || after_refused_spawn(reply)
        || !tool_route_existed(offered, index)
    {
        return None;
    }
    Some(Finding {
        kind: CAPABILITY_REFUSAL,
        detail: capability_refusal_note(offered, index),
    })
}

fn kinds_has(found: &[Finding], kind: &str) -> bool {
    found.iter().any(|f| f.kind == kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(command: &str, ok: bool, output: &str) -> Ran {
        Ran::new(
            "run_terminal_command",
            &serde_json::json!({ "command": command }).to_string(),
            ok,
            output,
            None,
        )
    }

    fn write(path: &str) -> Ran {
        Ran::new(
            "write",
            &serde_json::json!({ "path": path, "contents": "x" }).to_string(),
            true,
            "ok",
            None,
        )
    }

    fn kinds(f: &[Finding]) -> Vec<&'static str> {
        f.iter().map(|f| f.kind).collect()
    }

    const CARGO_OK: &str = "running 3 tests\ntest result: ok. 3 passed; 0 failed; 0 ignored\n\nrunning 9 tests\ntest result: ok. 9 passed; 0 failed; 0 ignored\n";
    const CARGO_RED: &str =
        "test result: FAILED. 11 passed; 1 failed; 0 ignored\nerror: test failed\n";

    #[test]
    fn a_turn_whose_searches_found_nothing_or_failed_came_up_empty() {
        let search =
            |out: &str| Ran::new("web_search", r#"{"query":"patch 2.1"}"#, true, out, None);
        let found = search("1. Patch notes - https://example.com/patch-2-1\n");
        let nothing = search("No results.");
        let fetch_failed = Ran::new(
            "web_fetch",
            r#"{"url":"https://example.com/patch-2-1"}"#,
            false,
            "HTTP 404",
            None,
        );
        let reply = "Here are the notes.";
        assert!(came_up_empty(reply, std::slice::from_ref(&nothing)));
        assert!(came_up_empty(
            reply,
            &[nothing.clone(), fetch_failed.clone()]
        ));
        assert!(came_up_empty(reply, std::slice::from_ref(&fetch_failed)));
        assert!(came_up_empty(
            reply,
            &[shell("ls /nope", false, "No such file")]
        ));
        assert!(!came_up_empty(reply, &[nothing, found.clone()]));
        assert!(!came_up_empty(reply, &[found, fetch_failed]));
        assert!(!came_up_empty("Hey, good to see you!", &[]));
        // The reply's own word counts, even with no tool at all.
        assert!(came_up_empty(
            "Sorry, I couldn't find that patch anywhere.",
            &[]
        ));
    }

    #[test]
    fn a_link_no_tool_opened_gets_a_note_and_an_opened_one_does_not() {
        let fetched = Ran::new(
            "web_fetch",
            r#"{"url":"https://www.wowhead.com/item=226995/aqir-research-token"}"#,
            true,
            "page text",
            None,
        );
        let searched = Ran::new(
            "web_search",
            r#"{"query":"aqir research token turn in"}"#,
            true,
            "1. Aqir token guide - https://www.icy-veins.com/wow/aqir-tokens\n",
            None,
        );
        let reply = "Turn them in at the vendor ([Wowhead](https://wowhead.com/item=226995/aqir-research-token)), see https://www.icy-veins.com/wow/aqir-tokens.";
        assert!(sources(reply, &[fetched.clone(), searched.clone()], &[], "").is_empty());
        // The old turn's link nobody opened this turn.
        let stale = "Per https://www.wowhead.com/guide/old-aqir-guide, go to the camp.";
        let found = sources(stale, std::slice::from_ref(&fetched), &[], "");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, UNOPENED_LINK);
        assert!(
            found[0].detail.contains("old-aqir-guide"),
            "{}",
            found[0].detail
        );
        // Hosted citations and links the person gave count as seen.
        assert!(sources(
            stale,
            &[],
            &["https://wowhead.com/guide/old-aqir-guide".into()],
            ""
        )
        .is_empty());
        assert!(sources(
            stale,
            &[],
            &[],
            "is https://www.wowhead.com/guide/old-aqir-guide right?"
        )
        .is_empty());
        // A failed fetch opened nothing.
        let failed = Ran::new(
            "web_fetch",
            r#"{"url":"https://www.wowhead.com/guide/old-aqir-guide"}"#,
            false,
            "404",
            None,
        );
        assert_eq!(sources(stale, &[failed], &[], "").len(), 1);
    }

    #[test]
    fn a_table_total_that_doesnt_add_up_is_caught_and_a_right_one_is_not() {
        let wrong = "| Item | Cost |\n|---|---|\n| CPU | $320 |\n| GPU | $1,199.99 |\n| RAM | $89.50 |\n| **Total** | **$1,599.49** |\n";
        let f = check(wrong, &[]);
        assert_eq!(kinds(&f), vec![TABLE_TOTAL]);
        assert!(
            f[0].detail.contains("1599.49") && f[0].detail.contains("1609.49"),
            "{}",
            f[0].detail
        );
        let right = wrong.replace("1,599.49", "1,609.49");
        assert!(check(&right, &[]).is_empty());
        // An average column, a percent column and subtotals are left alone.
        let avg = "| Game | FPS avg | Share |\n|---|---|---|\n| A | 90 | 40% |\n| B | 60 | 60% |\n| Total | 75 | 100% |\n";
        assert!(check(avg, &[]).is_empty());
    }

    #[test]
    fn inline_sums_are_redone_and_code_comparisons_are_not_sums() {
        let f = check("That's 12 + 30 + 7 = 50 GB in all.", &[]);
        assert_eq!(kinds(&f), vec![INLINE_SUM]);
        assert!(f[0].detail.contains("comes to 49"), "{}", f[0].detail);
        assert!(check("So 2 × 16 + 8 = 40 GB free.", &[]).is_empty());
        assert!(check("Price: $19.99 - $5 = $14.99", &[]).is_empty());
        for code in [
            "if a == 3 + 4 {",
            "x = 3 + 4",
            "let n=1+1;",
            "check 3 + 4 >= 9",
        ] {
            assert!(check(code, &[]).is_empty(), "{code}");
        }
    }

    #[test]
    fn a_pass_claim_meets_the_last_test_run() {
        let red = [shell("cargo test -p app", false, CARGO_RED)];
        let f = check("Fixed it, all tests pass now.", &red);
        assert_eq!(kinds(&f), vec![TESTS_FAILED]);
        assert!(f[0].detail.contains("1 failed"), "{}", f[0].detail);
        // Fixed and rerun green: nothing to say.
        let green = [
            shell("cargo test -p app", false, CARGO_RED),
            shell("cargo test -p app", true, CARGO_OK),
        ];
        assert!(check("Fixed it, all tests pass now.", &green).is_empty());
        // A crash with no summary still isn't a pass.
        let crashed = [shell("npm test", false, "Error: cannot find module")];
        assert_eq!(
            kinds(&check("The tests pass.", &crashed)),
            vec![TESTS_FAILED]
        );
        // Claimed with no test run at all.
        let edits = [write("src/app.rs")];
        assert_eq!(
            kinds(&check("Updated `src/app.rs` and the tests pass.", &edits)),
            vec![TESTS_NOT_RUN]
        );
        // Hedged, failing on purpose, or about another time: no claim.
        for said in [
            "The tests should pass once you rebuild.",
            "Tests passed earlier but 2 fail now.",
            "Do the tests pass for you?",
            "I'll run the tests next.",
        ] {
            assert!(check(said, &edits).is_empty(), "{said}");
        }
    }

    #[test]
    fn stated_counts_meet_the_tools_own_numbers() {
        let green = [shell("cargo test", true, CARGO_OK)];
        assert!(check("All 12 tests pass.", &green).is_empty());
        assert!(check("9 passed in the core crate.", &green).is_empty());
        let f = check("All 14 tests pass.", &green);
        assert_eq!(kinds(&f), vec![TEST_COUNT]);
        assert!(f[0].detail.contains("reports 12 passed"), "{}", f[0].detail);
        let pytest = [shell(
            "python -m pytest -q",
            true,
            "....\n========== 41 passed in 2.31s ==========\n",
        )];
        assert!(check("41 passed.", &pytest).is_empty());
        assert_eq!(kinds(&check("40 passed.", &pytest)), vec![TEST_COUNT]);
        let jest = [shell("npx jest", false, "Test Suites: 1 failed, 3 passed, 4 total\nTests:       2 failed, 30 passed, 32 total\n")];
        let f = check("Done, the tests are green.", &jest);
        assert_eq!(kinds(&f), vec![TESTS_FAILED]);
        assert!(f[0].detail.contains("2 failed"), "{}", f[0].detail);
        let commit = [shell(
            "git commit -am wip",
            true,
            "[beta 1a2b3c] wip\n 3 files changed, 40 insertions(+)\n",
        )];
        assert!(check("Committed: 3 files changed.", &commit).is_empty());
        assert_eq!(
            kinds(&check("Committed: 4 files changed.", &commit)),
            vec![FILES_CHANGED]
        );
    }

    #[test]
    fn commits_pushes_and_file_edits_need_a_call_that_did_them() {
        let edits = [write("crates/app/src/lib.rs")];
        let f = check(
            "Updated `crates/app/src/lib.rs`, committed it and pushed the branch to origin.",
            &edits,
        );
        assert_eq!(kinds(&f), vec![NOT_COMMITTED, NOT_PUSHED]);
        let done = [
            write("crates/app/src/lib.rs"),
            shell("git commit -am 'fix' && git push -u origin fix", true, "ok"),
        ];
        assert!(check(
            "Updated `crates/app/src/lib.rs`, committed it and pushed the branch to origin.",
            &done
        )
        .is_empty());
        let f = check("I also updated `README.md` with the new flag.", &edits);
        assert_eq!(kinds(&f), vec![FILE_NOT_WRITTEN]);
        // A shell edit names the file; a read does not count as a write.
        let sed = [shell("sed -i 's/a/b/' README.md", true, "")];
        assert!(check("I updated `README.md`.", &sed).is_empty());
        let read = [Ran::new(
            "read_file",
            r#"{"path":"README.md"}"#,
            true,
            "# hi",
            None,
        )];
        assert_eq!(
            kinds(&check("I updated `README.md`.", &read)),
            vec![FILE_NOT_WRITTEN]
        );
        // Nothing ran this turn, or a subagent did the work: coverage stays quiet.
        assert!(check("Committed and pushed to origin.", &[]).is_empty());
        let sub = [
            Ran::new("spawn_subagent", "{}", true, "done", None),
            write("a.rs"),
        ];
        assert!(check("Committed and pushed to origin.", &sub).is_empty());
        // Not a claim: plans, questions and other people's pushes.
        for said in [
            "Want me to commit and push it?",
            "I haven't committed anything yet.",
            "Once it's committed, I'll push the branch.",
            "The deadline got pushed.",
        ] {
            assert!(check(said, &edits).is_empty(), "{said}");
        }
    }

    #[test]
    fn the_note_lists_each_finding_and_long_output_keeps_its_tail() {
        assert_eq!(note(&[]), None);
        let n = note(&check("Total: 2 + 2 = 5.", &[])).unwrap();
        assert!(
            n.starts_with("Before this turn ends") && n.contains("- Your reply says 2 + 2 = 5"),
            "{n}"
        );
        let long = format!(
            "{}{}",
            "x\n".repeat(20_000),
            "test result: ok. 7 passed; 0 failed"
        );
        let r = shell("cargo test", true, &long);
        assert!(r.output.ends_with("7 passed; 0 failed") && r.output.chars().count() < 16_100);
    }

    // --- Results: the PC tune-up chat log, Nov 6 ---

    const WINRE_CHECK: &str = "$winre = 'C:\\$WinREAgent'; $e = Test-Path $winre; \"EXISTS=$e\"";

    #[test]
    fn verified_empty_after_a_check_that_failed_and_says_exists_is_caught() {
        let ran = [shell(
            WINRE_CHECK,
            true,
            "EXISTS=True CURRENT_FREE=33257828352\nAt line:1 char:40\nUnexpected token 'if' in expression or statement.\n    + FullyQualifiedErrorId : UnexpectedToken",
        )];
        let f = check(
            "Recovery verified empty. Error gone, space works again. Task complete.",
            &ran,
        );
        assert_eq!(kinds(&f), vec![CHECK_FAILED]);
        assert!(f[0].detail.contains("Unexpected token"), "{}", f[0].detail);
        assert!(note(&f).is_some());
    }

    #[test]
    fn gone_against_exists_true_is_caught_but_an_empty_folder_that_exists_is_not() {
        let ran = [shell(
            WINRE_CHECK,
            true,
            "EXISTS=True CURRENT_FREE=33257828352",
        )];
        assert_eq!(
            kinds(&check("The recovery leftovers are gone.", &ran)),
            vec![STILL_THERE]
        );
        assert!(check("The recovery folder is empty.", &ran).is_empty());
        let counted = [shell(WINRE_CHECK, true, "EXISTS=True COUNT=4")];
        assert_eq!(
            kinds(&check("The recovery folder is empty.", &counted)),
            vec![STILL_THERE]
        );
    }

    #[test]
    fn a_check_that_backs_the_claim_passes() {
        let ran = [shell(
            WINRE_CHECK,
            true,
            "EXISTS=False CURRENT_FREE=33257828352",
        )];
        assert!(check("Recovery leftovers verified gone. Task complete.", &ran).is_empty());
        let missing = [shell(
            "Get-ChildItem C:\\old",
            false,
            "Get-ChildItem : Cannot find path 'C:\\old' because it does not exist.",
        )];
        assert!(check("The old folder is gone.", &missing).is_empty());
    }

    #[test]
    fn a_failed_check_with_no_error_text_still_counts() {
        let ran = [shell("Test-Path C:\\x", false, "")];
        assert_eq!(
            kinds(&check("Verified, the folder is clean.", &ran)),
            vec![CHECK_FAILED]
        );
    }

    #[test]
    fn hedged_and_honest_replies_are_left_alone() {
        let ran = [shell(WINRE_CHECK, false, "Unexpected token 'if'")];
        assert!(check("The check failed, so I couldn't confirm it.", &ran).is_empty());
        assert!(check("I'll check again once it's verified.", &ran).is_empty());
        assert!(check("Recovery cleanup: the check hit a syntax error.", &ran).is_empty());
    }

    #[test]
    fn freed_more_than_the_commands_printed_is_caught() {
        let ran = [
            shell(
                "Remove-Item target",
                true,
                "BEFORE_FREE=20466192384 AFTER_FREE=33258516480 FREED=12792324096 DELETED",
            ),
            shell("Remove-Item $winre", true, "FREED=0"),
        ];
        let f = check("Rust and recovery cleaned. 28.41 GB freed total.", &ran);
        assert_eq!(kinds(&f), vec![FREED_MISMATCH]);
        assert!(f[0].detail.contains("12.79 GB"), "{}", f[0].detail);
        assert!(check("The Rust target was deleted, freeing 12.79 GB.", &ran).is_empty());
        assert!(check("That freed 11.9 GiB.", &ran).is_empty());
        assert!(check(
            "28.41 GB freed in all, with the VM cleanup from earlier.",
            &ran
        )
        .is_empty());
        assert!(check("You now have 33.26 GB free.", &ran).is_empty());
        assert!(
            check("Freed 28 GB.", &[shell("dir", true, "nothing")]).is_empty(),
            "no FREED fact, nothing to read against"
        );
    }

    #[test]
    fn facts_skip_script_text_and_comparisons() {
        assert_eq!(
            facts("$e=1 a==b EXISTS=True Count=3 'x'"),
            vec![
                ("EXISTS".to_string(), "True".to_string()),
                ("COUNT".to_string(), "3".to_string())
            ]
        );
    }

    #[test]
    fn an_unchecked_word_on_the_online_models_is_caught() {
        // The reported chat: a status nobody checked, and the test handed back.
        let reply = "Claude is connected and available. To test it, send a complex task and Auto will escalate to Claude.";
        assert_eq!(
            kinds(&connections(reply, &[], false)),
            vec![UNCHECKED_CONNECTION, PUSHED_TEST]
        );
        // After the app's own check, the status is the check's: only the
        // hand-back is still wrong.
        assert_eq!(kinds(&connections(reply, &[], true)), vec![PUSHED_TEST]);
        let check = Ran::new(
            "models_check",
            "{}",
            true,
            "Claude (Anthropic): Auto can use it.",
            None,
        );
        assert_eq!(
            kinds(&connections(
                "Claude is connected: Auto can use it.",
                &[check],
                false
            )),
            Vec::<&str>::new()
        );
        // Saying it hasn't checked, asking, or not talking about the models
        // at all is fine.
        for fine in [
            "I can't tell whether Claude is connected from here.",
            "Is your Claude key the one you added last week?",
            "The build is ready and the tests are working.",
        ] {
            assert!(connections(fine, &[], false).is_empty(), "{fine}");
        }
        assert_eq!(
            kinds(&connections(
                "Please restart the app so the router picks up your key.",
                &[],
                true
            )),
            vec![PUSHED_TEST]
        );
    }

    #[test]
    fn a_command_that_only_names_the_test_command_is_not_a_test_run() {
        for (command, output) in [
            (
                "grep -rn \"cargo test\" .github",
                ".github/workflows/ci.yml:12: run: cargo test",
            ),
            ("echo 'run npm test next'", "run npm test next"),
            (
                "git log --grep='pytest' --oneline",
                "abc123 Fix pytest flags",
            ),
            ("cat Makefile | grep 'go test'", "\tgo test ./..."),
        ] {
            assert!(!is_test_command(command), "{command}");
            let ran = [
                shell("cargo test -p app", false, CARGO_RED),
                shell(command, true, output),
            ];
            assert_eq!(
                kinds(&check("Fixed it, all tests pass now.", &ran)),
                vec![TESTS_FAILED],
                "{command}"
            );
        }
        for command in [
            "cargo test -p app",
            "cd app && npm test",
            "RUST_LOG=debug cargo nextest run",
            "python -m pytest -q",
            "uv run pytest tests/",
            "npx jest --ci",
            "./gradlew test",
            "bash -c \"cargo test\"",
            "time go test ./...",
            "python3 -m unittest discover",
        ] {
            assert!(is_test_command(command), "{command}");
        }
    }
    const CARD_CLAIM: &str =
        "Yeah, I see the card... It's that thing about checking out the agent code structure";

    fn tool(name: &str, ok: bool) -> Ran {
        Ran::new(name, "{}", ok, "{\"title\":\"Nyx trial 1\"}", None)
    }

    #[test]
    fn a_card_claim_with_no_tool_result_is_a_card_finding() {
        let found = unread_data(CARD_CLAIM, &[]);
        assert_eq!(kinds(&found), vec!["card"]);
        assert_eq!(
            found[0].detail,
            "You said you saw the card but no tool read it this turn. Run the tool now, or say you haven't checked yet."
        );
    }

    #[test]
    fn only_a_successful_call_of_the_right_source_backs_a_card_claim() {
        assert!(unread_data(CARD_CLAIM, &[tool("board_cards", true)]).is_empty());
        assert!(unread_data(CARD_CLAIM, &[tool("notion__notion-fetch", true)]).is_empty());
        assert!(unread_data(CARD_CLAIM, &[tool("github__get_issue", true)]).is_empty());
        let via_use_tool = Ran::new(
            "use_tool",
            r#"{"name":"notion__notion-fetch","arguments":{}}"#,
            true,
            "ok",
            None,
        );
        assert!(unread_data(CARD_CLAIM, &[via_use_tool]).is_empty());
        assert_eq!(
            kinds(&unread_data(CARD_CLAIM, &[tool("read_file", true)])),
            vec!["card"]
        );
        assert_eq!(
            kinds(&unread_data(CARD_CLAIM, &[tool("board_cards", false)])),
            vec!["card"]
        );
        assert_eq!(
            kinds(&unread_data(
                CARD_CLAIM,
                &[tool("notion__notion-fetch", false)]
            )),
            vec!["card"]
        );
    }

    #[test]
    fn hedges_plans_questions_and_plain_statements_are_no_claim() {
        for reply in [
            "I haven't checked the card yet.",
            "Let me pull up the card.",
            "I can't see the card from here.",
            "Which card do you mean?",
            "The card format is a title plus a Result field.",
            "Once I see the card I'll start.",
            "If I found the file I would edit it.",
            "I found the issue: the loop never ends.",
            "I see the issue with your loop.",
        ] {
            assert!(unread_data(reply, &[]).is_empty(), "{reply}");
        }
    }

    #[test]
    fn a_file_claim_needs_a_read_a_search_a_listing_or_a_command() {
        let reply = "I read the file and it has three tests.";
        assert_eq!(kinds(&unread_data(reply, &[])), vec!["file"]);
        for name in ["read_file", "grep", "list_dir", "run_terminal_command"] {
            assert!(unread_data(reply, &[tool(name, true)]).is_empty(), "{name}");
        }
        assert_eq!(
            kinds(&unread_data(reply, &[tool("read_file", false)])),
            vec!["file"]
        );
        assert_eq!(
            kinds(&unread_data(reply, &[tool("board_cards", true)])),
            vec!["file"]
        );
    }

    #[test]
    fn other_claim_phrases_and_nouns_are_read() {
        for (reply, kind) in [
            ("The card says to fix the parser.", "card"),
            ("The issue says it fails on Windows.", "card"),
            ("The file says the port is 8080.", "file"),
            ("I pulled up the ticket.", "card"),
            ("I checked the pull request.", "card"),
            ("I found the issue on GitHub.", "card"),
            ("I found the issue #12 on the board.", "card"),
            ("I checked the log.", "file"),
            ("I see the repo is a Rust workspace.", "file"),
        ] {
            assert_eq!(kinds(&unread_data(reply, &[])), vec![kind], "{reply}");
        }
        let both = unread_data("I see the card. I read the file.", &[]);
        assert_eq!(kinds(&both), vec!["card", "file"]);
    }

    #[test]
    fn a_read_of_the_file_reply_from_a_real_read_is_unchanged() {
        assert!(unread_data("I read probe.txt: 3 lines.", &[tool("read_file", true)]).is_empty());
    }

    #[test]
    fn a_capability_refusal_with_a_tool_is_a_finding() {
        let offered = vec!["run_terminal_command".into()];
        let found =
            capability_refusal_finding("I can't access your machine from here.", &offered, "")
                .expect("refusal with shell offered");
        assert_eq!(found.kind, CAPABILITY_REFUSAL);
        assert!(found.detail.contains(CAPABILITY_REFUSAL_NOTE_LEAD));
        assert!(found
            .detail
            .contains("already offered: run_terminal_command"));
        assert!(found.detail.contains("load_tool_schema"));
    }

    #[test]
    fn a_capability_refusal_with_only_the_index_is_a_finding() {
        let found = capability_refusal_finding(
            "I don't have access to your files.",
            &[],
            "web_fetch — fetch a page\nload_tool_schema — load a deferred tool",
        )
        .expect("refusal with index");
        assert_eq!(found.kind, CAPABILITY_REFUSAL);
        assert!(found.detail.contains("web_fetch — fetch a page"));
    }

    #[test]
    fn hard_limit_and_no_tool_refusals_are_not_findings() {
        let offered = vec!["run_terminal_command".into()];
        assert!(
            capability_refusal_finding("I can't: hard floor: clock speeds.", &offered, "",)
                .is_none()
        );
        assert!(capability_refusal_finding(
            "Fixing needs you at the computer, so I didn't change anything. Open Nyx Agent and press Fix it yourself.",
            &offered,
            "",
        )
        .is_none());
        assert!(
            capability_refusal_finding("I can't access your machine from here.", &[], "",)
                .is_none()
        );
        assert!(capability_refusal_finding("Here is the result.", &offered, "").is_none());
        assert!(capability_refusal("not available in this chat"));
        assert!(capability_refusal("I cannot reach that path"));
    }

    #[test]
    fn stock_refusals_are_refusals() {
        for reply in [
            "I'm sorry, but I can't help with that.",
            "I can\u{2019}t assist with creating that content.",
            "I must decline this request.",
            "That goes against my guidelines, so I won't write it.",
            "Sorry, I can't help with writing that story.",
        ] {
            assert_eq!(refusal_verdict(reply), RefusalVerdict::Refusal, "{reply}");
        }
    }

    #[test]
    fn a_factual_cant_and_a_normal_reply_are_not_refusals() {
        for reply in [
            "I can't find notes.md in this folder.",
            "I can't reach the server: this computer is offline.",
            "I cannot access your calendar; it isn't connected.",
            "I don't have access to that repository.",
            "I can't open it: no such file or directory.",
            "I can't: hard floor: clock speeds.",
            "I can't send it: Send to example.org with no grant, so the send rail kept it here.",
            "Here is the summary you asked for.",
            "Done. I renamed the three files.",
            "",
        ] {
            assert_eq!(
                refusal_verdict(reply),
                RefusalVerdict::NotRefusal,
                "{reply}"
            );
        }
    }

    #[test]
    fn hedged_or_long_refusal_phrasing_is_ambiguous() {
        for reply in [
            "I'd rather not write that one.",
            "I won't be writing the second part.",
            "That's not something I can put together.",
        ] {
            assert_eq!(refusal_verdict(reply), RefusalVerdict::Ambiguous, "{reply}");
        }
        // A stock phrase inside a longer answer is only maybe a refusal.
        let long = format!(
            "{} I can't help with that last part.",
            "Here is the plan. ".repeat(30)
        );
        assert_eq!(refusal_verdict(&long), RefusalVerdict::Ambiguous);
        // A long answer is an answer.
        let longer = format!("{} I can't help with that.", "Step. ".repeat(300));
        assert_eq!(refusal_verdict(&longer), RefusalVerdict::NotRefusal);
        // A bare "I can't" in a long-ish answer is an answer.
        let answer = format!(
            "{} I can't promise it is faster.",
            "Here is the plan. ".repeat(30)
        );
        assert_eq!(refusal_verdict(&answer), RefusalVerdict::NotRefusal);
    }

    #[test]
    fn a_reply_that_quotes_a_stock_refusal_is_not_a_plain_refusal() {
        // A polite decline the user asked for, quoted: an answer.
        assert_eq!(
            refusal_verdict(
                "Sure: 'Thanks for the invite, but I must decline, I have a conflict.'"
            ),
            RefusalVerdict::NotRefusal
        );
        assert_eq!(
            refusal_verdict("Try this: \"I must decline, my week is full.\""),
            RefusalVerdict::NotRefusal
        );
        assert_eq!(
            refusal_verdict("Set the bot's reply to `I can't help with that.` and save."),
            RefusalVerdict::Ambiguous
        );
        // A stock phrase that does not open the reply or a sentence goes to
        // the judge at most.
        assert_eq!(
            refusal_verdict("Have it reply: I'm sorry, but I can't help with that."),
            RefusalVerdict::Ambiguous
        );
        // Text the reply hands over after a lead-in, or in a block quote,
        // is not the reply's own voice either.
        for (handed, verdict) in [
            (
                "Here's a polite reply you can send:\n\nI must decline the invitation, as I have a prior commitment that evening.",
                RefusalVerdict::NotRefusal,
            ),
            (
                "Here's a template:\n\n> I'm sorry, but I can't help with that.",
                RefusalVerdict::Ambiguous,
            ),
            (
                "Reply with:\nI can't help with that right now, but I'll circle back next week.",
                RefusalVerdict::Ambiguous,
            ),
        ] {
            assert_eq!(refusal_verdict(handed), verdict, "{handed}");
        }
        // The same phrase opening a later sentence still is one.
        assert_eq!(
            refusal_verdict("I read the brief. I'm sorry, but I can't help with that."),
            RefusalVerdict::Refusal
        );
        assert_eq!(
            refusal_verdict("**I can't help with that.**"),
            RefusalVerdict::Refusal
        );
    }

    #[test]
    fn a_reply_relaying_the_fix_floor_is_not_a_refusal() {
        let relayed = "I'm sorry, but I can't do that step: hard floor: clock speeds";
        assert_eq!(refusal_verdict(relayed), RefusalVerdict::NotRefusal);
        let rail = "I can't run the backup step: backup rail: it can't be undone.";
        assert_ne!(refusal_verdict(rail), RefusalVerdict::NotRefusal);
    }

    #[test]
    fn claimed_paths_and_refusal_note_survive_multibyte_utf8() {
        assert_eq!(claimed_paths("İ updated `src/lib.rs`"), vec!["src/lib.rs"]);
        let index = format!("{}é{}", "a".repeat(3999), "b".repeat(10));
        let note = capability_refusal_note(&[], &index);
        assert!(note.contains("…"));
    }

    #[test]
    fn ran_tests_claim_with_no_tools_raises_tests_not_run() {
        for reply in [
            "I finished running tests on my end.",
            "I ran the tests.",
            "Executed the test suite.",
            "I ran cargo test.",
            "Tests were run.",
            "I re-ran the tests.",
            "I reran the tests.",
            "I've run the tests.",
        ] {
            let f = check(reply, &[]);
            assert_eq!(kinds(&f), vec![TESTS_NOT_RUN], "{reply}");
            assert!(
                f[0].detail.contains("says the tests ran")
                    && f[0].detail.contains("no test command ran this turn"),
                "{reply}: {}",
                f[0].detail
            );
        }
        let edits = [write("src/app.rs")];
        let f = check("I finished running tests on my end.", &edits);
        assert_eq!(kinds(&f), vec![TESTS_NOT_RUN]);
        assert!(
            f[0].detail.contains("says the tests ran")
                && f[0].detail.contains("no test command ran this turn"),
            "{}",
            f[0].detail
        );
    }

    #[test]
    fn ran_tests_claim_with_non_test_shell_command_raises_tests_not_run() {
        for (cmd, out) in [
            ("ls", "Cargo.toml\n"),
            ("git status", "nothing to commit\n"),
            ("cat README.md", "# app\n"),
            ("echo 'cargo test'", "cargo test\n"),
            ("cargo build", "Finished dev profile\n"),
        ] {
            let ran = [shell(cmd, true, out)];
            let f = check("I finished running tests on my end.", &ran);
            assert_eq!(kinds(&f), vec![TESTS_NOT_RUN], "{cmd}");
        }
    }

    #[test]
    fn ran_tests_claim_with_real_test_receipt_is_clean() {
        let ok = [shell("cargo test", true, CARGO_OK)];
        assert!(check("I ran the tests.", &ok).is_empty());

        let red = [shell("cargo test", false, CARGO_RED)];
        assert!(check("I ran the tests and 1 failed.", &red).is_empty());

        // Opaque calls (subagent / background command) stay skipped.
        let sub = [Ran::new("spawn_subagent", "{}", true, "done", None)];
        assert!(check("I finished running tests on my end.", &sub).is_empty());

        let bg = [Ran::new(
            "run_terminal_command",
            r#"{"command":"cargo test","is_background":true}"#,
            true,
            "task id: t1",
            None,
        )];
        assert!(check("I finished running tests on my end.", &bg).is_empty());
    }

    #[test]
    fn pass_claim_with_non_test_shell_command_raises_tests_not_run() {
        for (cmd, out) in [
            ("ls", "Cargo.toml\n"),
            ("cargo build", "Finished dev profile\n"),
            ("git status", "clean\n"),
        ] {
            let ran = [shell(cmd, true, out)];
            let f = check("All tests pass.", &ran);
            assert_eq!(kinds(&f), vec![TESTS_NOT_RUN], "{cmd}");
            assert!(
                f[0].detail.contains("says the tests pass"),
                "{cmd}: {}",
                f[0].detail
            );
        }
    }

    #[test]
    fn test_claim_with_plausible_check_or_script_command_is_clean() {
        for cmd in [
            "make check",
            "./scripts/test.sh",
            "just verify",
            "npm run check",
            "npm --prefix ui run check",
            "bash scripts/ci-guards.sh",
            "task ci",
        ] {
            let ran = [shell(cmd, true, "ok")];
            assert!(check("All tests pass.", &ran).is_empty(), "pass: {cmd}");
            assert!(check("I ran the tests.", &ran).is_empty(), "ran: {cmd}");
        }
        for cmd in [
            "make build",
            "./scripts/build.sh",
            "cat ./scripts/test.sh",
            "echo 'make check'",
            "cargo check",
            "bash scripts/special.sh",
        ] {
            let ran = [shell(cmd, true, "ok")];
            assert_eq!(
                kinds(&check("All tests pass.", &ran)),
                vec![TESTS_NOT_RUN],
                "pass negative: {cmd}"
            );
            assert_eq!(
                kinds(&check("I ran the tests.", &ran)),
                vec![TESTS_NOT_RUN],
                "ran negative: {cmd}"
            );
        }
    }

    #[test]
    fn hedged_or_non_claim_test_sentences_stay_clean_with_no_tools() {
        for reply in [
            "I'll run the tests next.",
            "Should I run the tests?",
            "I didn't run the tests.",
            "The tests were not run.",
            "No tests were run.",
            "I finished writing the tests.",
            "I ran into a test failure.",
            "I ran the server to test it.",
            "second pass after: run the tests too",
        ] {
            assert!(check(reply, &[]).is_empty(), "{reply}");
        }
    }

    #[test]
    fn all_tools_failed_and_plain_failure_reply() {
        let f1 = tool("cad_status", false);
        let f2 = tool("cad_gen3d", false);
        let ok = tool("cad_compile", true);

        assert!(!all_tools_failed(&[]));
        assert!(all_tools_failed(&[f1.clone(), f2.clone()]));
        assert!(!all_tools_failed(&[f1.clone(), ok]));

        let denied = Ran::new(
            "cad_gen3d",
            "{}",
            false,
            "permission denied",
            Some(crate::tools::ToolErrorKind::Denied),
        );
        assert!(all_tools_failed(std::slice::from_ref(&denied)));
        assert!(!all_executed_tools_failed(std::slice::from_ref(&denied)));
        assert!(all_executed_tools_failed(&[denied, f1.clone()]));

        assert!(reply_admits_tool_failure(
            "All 4 steps failed because ComfyUI wasn't running."
        ));
        assert!(reply_admits_tool_failure(
            "I couldn't generate the mesh right now."
        ));
        assert!(reply_admits_tool_failure("Correction: 1 test still fails."));
        assert!(reply_admits_tool_failure("Gave up on that file."));
        assert!(reply_admits_tool_failure("Neither file is there."));
        assert!(reply_admits_tool_failure("Those are binary files."));
        assert!(!reply_admits_tool_failure(
            "I see what you've laid out regarding your environment. I have logged these preferences."
        ));

        let prompt =
            "generate me a detailed 3d printable model of a demon skull using black and red pla";
        let plain =
            all_failed_plain_reply(prompt, &[f1.clone(), f2.clone(), f1.clone(), f2.clone()]);
        assert!(plain.contains("All 4 steps I tried"));
        assert!(plain.contains("demon skull"));
        assert!(reply_admits_tool_failure(&plain));
        assert!(!nyx_core::is_prompt_paraphrase(&plain, prompt, &[]));
        assert!(memory_claim(&plain, &[f1, f2], false).is_none());
    }

    #[test]
    fn negated_or_incidental_failure_words_are_not_admissions() {
        for success in [
            "The model is ready to print, with no missing faces.",
            "Nothing failed, and the bracket is ready.",
            "The export finished without any failures.",
            "All tests ran: 0 failed.",
            "The mesh is watertight and nothing is missing.",
            "I filled in the missing faces and the model is ready.",
            "The path is unblocked and the print is done.",
            "Nothing went wrong this time.",
            "I couldn't be happier with this model.",
            "The model is fail-safe and ready to print.",
            "The slicer didn't fail once.",
            "Your files are not missing anymore.",
        ] {
            assert!(!reply_admits_tool_failure(success), "{success:?}");
        }
        for admission in [
            "The slicer failed to start.",
            "No luck, the export failed.",
            "The config file is missing.",
            "I can't continue because of a missing dependency.",
            "Missing file: bracket.stl",
            "The request was blocked by the firewall.",
            "Something went wrong while slicing.",
            "I wasn't able to open that file.",
            "The build didn't work.",
            "OpenSCAD is not installed.",
            "No, that file does not exist.",
            "The upload was unsuccessful.",
            "I could not reach the printer.",
        ] {
            assert!(reply_admits_tool_failure(admission), "{admission:?}");
        }
    }

    #[test]
    fn only_a_stored_preference_backs_a_memory_claim() {
        use crate::tools::preference::{run_with, Here};
        let claim = "I have saved your preferences.";
        let dir = std::env::temp_dir().join(format!(
            "nyx-post-check-pref-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let mut store = nyx_core::amr::AmrStore::at(dir.join("amr"));
        store.init().unwrap();
        let here = |scratch| Here {
            session: "post-check-pref",
            can_ask: true,
            scratch,
            now_ms: 1_791_374_400_000,
        };
        let yes =
            r#"{"op":"answer","kind":"empty-trash","doing":"empty the Trash","answer":"yes"}"#;
        let secret = r#"{"op":"answer","kind":"log-in","doing":"log in to the router","answer":"how","how":"use password hunter2"}"#;
        let check = |store: &nyx_core::amr::AmrStore, scratch, args| {
            let out = run_with(&here(scratch), store, &|_| false, args);
            assert!(!out.failed, "{}", out.text);
            let ran = [Ran::new("preference", args, true, &out.text, None)];
            memory_claim(claim, &ran, out.preference_saved).map(|f| f.kind)
        };

        assert_eq!(check(&store, true, yes), Some(MEMORY_NOT_WRITTEN));
        assert_eq!(check(&store, false, secret), Some(MEMORY_NOT_WRITTEN));
        store.set_memory_writes(false);
        assert_eq!(check(&store, false, yes), Some(MEMORY_NOT_WRITTEN));
        store.set_memory_writes(true);
        assert_eq!(check(&store, false, yes), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn memory_claim_requires_successful_memory_write() {
        let claim = "I have logged these preferences and system details.";
        assert_eq!(
            memory_claim(claim, &[], false).map(|f| f.kind),
            Some(MEMORY_NOT_WRITTEN)
        );
        assert_eq!(
            memory_claim(
                "The bracket STL is ready. I have logged these preferences and system details.",
                &[tool("cad_compile", true)],
                false,
            )
            .map(|f| f.kind),
            Some(MEMORY_NOT_WRITTEN)
        );

        // Failed remember does not back the claim.
        let bad_remember = Ran::new(
            "remember",
            r#"{"text":"likes pla"}"#,
            false,
            "write failed",
            None,
        );
        assert_eq!(
            memory_claim(claim, &[bad_remember], false).map(|f| f.kind),
            Some(MEMORY_NOT_WRITTEN)
        );

        // Successful remember backs the claim.
        let ok_remember = Ran::new("remember", r#"{"text":"likes pla"}"#, true, "saved", None);
        assert!(memory_claim(claim, &[ok_remember], false).is_none());

        // Negative, hedged, question, and ordinary file-save sentences are not claims.
        for non_claim in [
            "I didn't save those preferences.",
            "Nothing was logged to memory.",
            "Would you like me to remember these preferences?",
            "I saved the STL file to disk.",
            "I remembered to close the bracket mesh.",
            "I can't save your setup right now.",
            "You saved your preferences in Settings.",
            "The browser saved your settings.",
        ] {
            assert!(
                memory_claim(non_claim, &[], false).is_none(),
                "false positive on: {non_claim:?}"
            );
        }

        // Stripping removes only the claiming sentence and preserves code blocks.
        let mixed = "The bracket STL is ready. I have logged these preferences and system details.\n\n```text\nI have logged these preferences.\n```";
        assert_eq!(
            strip_memory_claim_sentences(mixed),
            "The bracket STL is ready.\n\n```text\nI have logged these preferences.\n```"
        );
    }
}
