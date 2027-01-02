// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! `run_terminal_command`. Bash on Unix, PowerShell on Windows.
//! The child is its own process group or job so a stop kills the whole tree.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::time::Instant;

use serde_json::{json, Value};

use super::term_text::{settle_overwrites, Live, LiveChunk, Waiting};
use super::ToolOutput;

const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_TIMEOUT_MS: u64 = 300_000;
const MARKER: &str = "\n\n... (output truncated) ...\n\n";
const POLL: Duration = Duration::from_millis(20);
/// How long a command that is told to stop gets to end by itself.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// The size a command's terminal says it has.
const PTY_COLS: u16 = 120;
const PTY_ROWS: u16 = 40;

pub fn schema() -> Value {
    let description = if super::registry::bound_chat_only() {
        super::pc_scope::PC_SHELL_DESCRIPTION
    } else {
        "Run a shell command in the workspace. Bash on Linux, PowerShell on Windows. timeout is milliseconds (default 120000, max 300000). Timeout may move it to the background; halt kills it. Set elevated: true for admin (native UAC/polkit/macOS); never claim you lack admin unless the user declined or no prompt showed."
    };
    json!({
        "type": "function",
        "name": "run_terminal_command",
        "description": description,
        "parameters": {
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "timeout": {"type": "integer", "description": "Milliseconds. Default 120000. Maximum 300000. Ignored when is_background is true."},
                "is_background": {"type": "boolean", "description": "Return a task id immediately. Read it with get_command_or_subagent_output."},
                "working_directory": {"type": "string", "description": "Folder to run in, instead of cd. Default: workspace."},
                "pty": {"type": "boolean", "description": "Run in a terminal, for programs that need one. No input."},
                "elevated": {"type": "boolean", "description": "Default false. Native OS admin prompt (UAC/polkit/macOS). No Nyx confirmation. Not with is_background or pty. On cancel, stop — do not retry."}
            },
            "required": ["command"],
            "additionalProperties": false
        }
    })
}

/// The folder `args` ask to run in, when they name one: absolute, under `~`,
/// or relative to `workspace`. Any folder on the computer is fine.
pub(crate) fn working_dir(workspace: &Path, args: &Value) -> Result<Option<PathBuf>, String> {
    let raw = match args.get("working_directory") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(raw)) => raw.trim(),
        Some(_) => return Err("working_directory must be a folder path. Nothing ran.".into()),
    };
    if raw.is_empty() {
        return Ok(None);
    }
    let path = crate::harness::backup::resolve_path(raw, Some(workspace));
    match path.canonicalize() {
        Ok(path) if path.is_dir() => Ok(Some(path)),
        Ok(_) => Err(format!(
            "working_directory `{raw}` is a file, not a folder. Nothing ran."
        )),
        Err(err) => Err(format!(
            "working_directory `{raw}` can't be opened: {err}. Nothing ran."
        )),
    }
}

/// `args`' command as one line that also says where it runs (`cd '<folder>'
/// && <command>`), so a check that reads commands sees a
/// `working_directory` the way it sees a typed `cd`.
pub fn command_with_dir(args: &Value) -> Option<String> {
    let command = args.get("command")?.as_str()?;
    let dir = args
        .get("working_directory")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|dir| !dir.is_empty());
    let Some(dir) = dir else {
        return Some(command.to_string());
    };
    // `~` only means the home folder outside the quotes.
    let (home, rest) = match dir.strip_prefix('~') {
        Some("") => ("~", ""),
        Some(rest) if rest.starts_with(['/', '\\']) => ("~/", &rest[1..]),
        _ => ("", dir),
    };
    let quoted = if rest.is_empty() {
        String::new()
    } else {
        format!("'{}'", rest.replace('\'', "'\\''"))
    };
    Some(format!("cd {home}{quoted} && {command}"))
}

/// Package-manager names whose Windows install puts a `.ps1` shim ahead of
/// the `.cmd` one; PowerShell's execution policy then blocks the bare name.
const CMD_SHIMS: &[&str] = &["npm", "npx", "pnpm", "yarn", "corepack"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PsUnixRewrite {
    Unchanged,
    Rewritten(String),
    Hint(String),
}

const HEAD_HINT: &str = "PowerShell hint: use `Get-Content -TotalCount N <file>` (or pipe into `| Select-Object -First N`) instead of `head`.";
const LS_HINT: &str = "PowerShell hint: use `Get-ChildItem -Force` (or `-Recurse` / `-Name`) instead of Unix `ls` flags.";

fn split_pipe_segments(command: &str) -> Option<Vec<String>> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let chars: Vec<(usize, char)> = command.char_indices().collect();
    let mut idx = 0;
    while idx < chars.len() {
        let (pos, ch) = chars[idx];
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if matches!(ch, ';' | '\n' | '\r') => return None,
            None if ch == '&' => {
                if chars.get(idx + 1).is_some_and(|(_, next)| *next == '&') {
                    return None;
                }
            }
            None if ch == '|' => {
                if chars.get(idx + 1).is_some_and(|(_, next)| *next == '|') {
                    return None;
                }
                segments.push(command[start..pos].trim().to_string());
                start = pos + ch.len_utf8();
            }
            None => {}
        }
        idx += 1;
    }
    if quote.is_some() {
        return None;
    }
    segments.push(command[start..].trim().to_string());
    Some(segments)
}

fn split_simple_words(segment: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut i = 0;
    while i < segment.len() {
        let rest = &segment[i..];
        let trimmed = rest.trim_start();
        let skipped = rest.len() - trimmed.len();
        i += skipped;
        if i >= segment.len() {
            break;
        }
        let start = i;
        let mut quote: Option<char> = None;
        while i < segment.len() {
            let ch = segment[i..].chars().next().expect("i in bounds");
            let n = ch.len_utf8();
            match quote {
                Some(q) if ch == q => {
                    quote = None;
                    i += n;
                }
                Some(_) => i += n,
                None if ch == '\'' || ch == '"' => {
                    quote = Some(ch);
                    i += n;
                }
                None if ch.is_whitespace() => break,
                None => i += n,
            }
        }
        words.push(&segment[start..i]);
    }
    words
}

fn rewrite_ps_ls(words: &[&str]) -> Option<PsUnixRewrite> {
    let first = words.first()?;
    if !first.eq_ignore_ascii_case("ls") {
        return None;
    }
    let mut saw_unix_flag = false;
    let mut force = false;
    let mut recurse = false;
    let mut name_only = false;
    let mut paths: Vec<&str> = Vec::new();
    let mut stop_flags = false;
    for &w in &words[1..] {
        if stop_flags {
            paths.push(w);
            continue;
        }
        if w == "--" {
            stop_flags = true;
            continue;
        }
        if w.starts_with("--") {
            match w {
                "--all" | "--almost-all" => {
                    saw_unix_flag = true;
                    force = true;
                }
                "--recursive" => {
                    saw_unix_flag = true;
                    recurse = true;
                }
                "--human-readable" | "--reverse" => {
                    saw_unix_flag = true;
                }
                _ => return Some(PsUnixRewrite::Hint(LS_HINT.to_string())),
            }
            continue;
        }
        if let Some(cluster) = w.strip_prefix('-').filter(|c| !c.is_empty()) {
            // Leave native PowerShell flags (`-Force`, `-Path`, `-Recurse`, etc.) untouched.
            let all_unix = cluster.chars().all(|c| {
                matches!(
                    c,
                    'l' | 'a' | 'A' | 'h' | 'R' | 'r' | 't' | 'S' | '1' | 'd' | 'F' | 'p'
                )
            });
            if !all_unix {
                return None;
            }
            saw_unix_flag = true;
            for c in cluster.chars() {
                match c {
                    'a' | 'A' => force = true,
                    'R' => recurse = true,
                    '1' => name_only = true,
                    _ => {}
                }
            }
            continue;
        }
        paths.push(w);
    }
    if !saw_unix_flag {
        return None;
    }
    let mut out = vec!["Get-ChildItem".to_string()];
    if force {
        out.push("-Force".to_string());
    }
    if recurse {
        out.push("-Recurse".to_string());
    }
    if name_only {
        out.push("-Name".to_string());
    }
    for p in paths {
        out.push(p.to_string());
    }
    Some(PsUnixRewrite::Rewritten(out.join(" ")))
}

fn rewrite_ps_head(words: &[&str], piped: bool) -> Option<PsUnixRewrite> {
    let first = words.first()?;
    if !first.eq_ignore_ascii_case("head") {
        return None;
    }
    let mut count: u64 = 10;
    let mut files: Vec<&str> = Vec::new();
    let mut i = 1;
    let mut stop_flags = false;
    while i < words.len() {
        let w = words[i];
        if stop_flags {
            files.push(w);
            i += 1;
            continue;
        }
        if w == "--" {
            stop_flags = true;
            i += 1;
            continue;
        }
        if w == "-n" || w == "--lines" {
            let Some(val) = words.get(i + 1) else {
                return Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()));
            };
            let Ok(n) = val.parse::<u64>() else {
                return Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()));
            };
            count = n;
            i += 2;
            continue;
        }
        if let Some(val) = w.strip_prefix("--lines=") {
            let Ok(n) = val.parse::<u64>() else {
                return Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()));
            };
            count = n;
            i += 1;
            continue;
        }
        if let Some(val) = w.strip_prefix("-n").filter(|s| !s.is_empty()) {
            let Ok(n) = val.parse::<u64>() else {
                return Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()));
            };
            count = n;
            i += 1;
            continue;
        }
        if let Some(digits) = w
            .strip_prefix('-')
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
        {
            let Ok(n) = digits.parse::<u64>() else {
                return Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()));
            };
            count = n;
            i += 1;
            continue;
        }
        if w.starts_with('-') {
            return Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()));
        }
        files.push(w);
        i += 1;
    }
    if piped && files.is_empty() {
        return Some(PsUnixRewrite::Rewritten(format!(
            "Select-Object -First {count}"
        )));
    }
    if !piped && files.len() == 1 {
        return Some(PsUnixRewrite::Rewritten(format!(
            "Get-Content -TotalCount {count} {}",
            files[0]
        )));
    }
    Some(PsUnixRewrite::Hint(HEAD_HINT.to_string()))
}

/// Translate common Unix `ls` and `head` idioms into native PowerShell, or
/// return a crisp one-line hint when flags cannot be translated faithfully.
pub(crate) fn translate_ps_unix_command(command: &str) -> PsUnixRewrite {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return PsUnixRewrite::Unchanged;
    }
    let Some(segments) = split_pipe_segments(trimmed) else {
        return PsUnixRewrite::Unchanged;
    };
    let mut changed = false;
    let mut out_segments = Vec::with_capacity(segments.len());
    for (idx, seg) in segments.into_iter().enumerate() {
        let words = split_simple_words(&seg);
        let rewritten = rewrite_ps_ls(&words).or_else(|| rewrite_ps_head(&words, idx > 0));
        match rewritten {
            Some(PsUnixRewrite::Hint(h)) => return PsUnixRewrite::Hint(h),
            Some(PsUnixRewrite::Rewritten(r)) => {
                changed = true;
                out_segments.push(r);
            }
            Some(PsUnixRewrite::Unchanged) | None => out_segments.push(seg),
        }
    }
    if changed {
        PsUnixRewrite::Rewritten(out_segments.join(" | "))
    } else {
        PsUnixRewrite::Unchanged
    }
}

/// Rewrite bare `npm` / `npx` / `pnpm` / `yarn` / `corepack` to the matching
/// `.cmd` shim so PowerShell does not hit a blocked `.ps1`. Only rewrites
/// tokens in command position (start of the line / after `;` `&&` `||` `|` `&`
/// newline / `(` / a leading `KEY=value` env prefix). Arguments and quoted
/// text are left alone. Operates on UTF-8 `&str` slices so non-ASCII text is
/// preserved. Does not change the user's execution policy.
pub(crate) fn prefer_cmd_shims(command: &str) -> String {
    let mut out = String::with_capacity(command.len() + 16);
    let mut i = 0;
    let mut at_command = true;
    while i < command.len() {
        let c = command[i..].chars().next().expect("i in bounds");
        let c_len = c.len_utf8();

        if c.is_whitespace() {
            out.push(c);
            if c == '\n' || c == '\r' {
                at_command = true;
            }
            i += c_len;
            continue;
        }

        // Command separators: `;`, `|`, `||`, `&`, `&&`, `(`, `)`.
        if matches!(c, ';' | '|' | '&' | '(' | ')') {
            out.push(c);
            i += c_len;
            if (c == '|' || c == '&') && command[i..].starts_with(c) {
                out.push(c);
                i += c_len;
            }
            at_command = true;
            continue;
        }

        // One shell word, keeping quoted spans intact (UTF-8 safe).
        let start = i;
        let mut quote: Option<char> = None;
        while i < command.len() {
            let ch = command[i..].chars().next().expect("i in bounds");
            let n = ch.len_utf8();
            match quote {
                Some(q) if ch == q => {
                    quote = None;
                    i += n;
                }
                Some(_) => i += n,
                None if ch == '"' || ch == '\'' => {
                    quote = Some(ch);
                    i += n;
                }
                None if ch.is_whitespace()
                    || matches!(ch, ';' | '|' | '&' | '(' | ')') =>
                {
                    break;
                }
                None => i += n,
            }
        }
        let word = &command[start..i];
        if at_command {
            if env_assignment_prefix(word) {
                out.push_str(word);
                // Still waiting for the real command after KEY=value.
            } else if let Some(shim) = bare_cmd_shim(word) {
                out.push_str(shim);
                at_command = false;
            } else {
                out.push_str(word);
                at_command = false;
            }
        } else {
            out.push_str(word);
        }
    }
    out
}

/// `KEY=value` env prefix that keeps the next word in command position.
fn env_assignment_prefix(word: &str) -> bool {
    if word.starts_with(['-', '"', '\'']) {
        return false;
    }
    let Some((key, _)) = word.split_once('=') else {
        return false;
    };
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

fn bare_cmd_shim(word: &str) -> Option<&'static str> {
    let bare = word.trim_matches(|c| matches!(c, '"' | '\''));
    if bare.contains(['/', '\\']) || bare.contains('.') {
        return None;
    }
    let lower = bare.to_ascii_lowercase();
    CMD_SHIMS.iter().find_map(|name| {
        (lower == *name).then_some(match *name {
            "npm" => "npm.cmd",
            "npx" => "npx.cmd",
            "pnpm" => "pnpm.cmd",
            "yarn" => "yarn.cmd",
            "corepack" => "corepack.cmd",
            _ => unreachable!(),
        })
    })
}

/// Hint naming the `.cmd` form when PowerShell still blocked a script shim.
fn execution_policy_hint(body: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    if !(lower.contains("running scripts is disabled")
        || lower.contains("cannot be loaded because running scripts")
        || lower.contains("unauthorizedaccess"))
    {
        return None;
    }
    for name in CMD_SHIMS {
        let ps1 = format!("{name}.ps1");
        if lower.contains(&ps1) || body.contains(name) {
            return Some(format!(
                "PowerShell blocked `{name}.ps1`. Run `{name}.cmd` instead (execution policy was not changed)."
            ));
        }
    }
    Some(
        "PowerShell blocked a `.ps1` shim. Run the matching `.cmd` form instead (execution policy was not changed)."
            .into(),
    )
}

/// Folders earlier commands or writes in this session used, so a later miss
/// in the default workspace can name the project folder.
static EARLIER_DIRS: Mutex<crate::lru_map::LruMap<String>> =
    Mutex::new(crate::lru_map::LruMap::new(64));

/// Remember a project folder this session's shell or file tools used.
pub(crate) fn note_earlier_dir(session: &str, dir: &Path) {
    if session.is_empty() {
        return;
    }
    let shown = dir.to_string_lossy().replace('\\', "/");
    if shown.is_empty() {
        return;
    }
    let mut map = EARLIER_DIRS.lock().unwrap_or_else(|e| e.into_inner());
    map.insert(session, shown);
}

/// The folder earlier tools in `session` used, when it is not `workspace`.
pub(crate) fn earlier_dir_hint(session: Option<&str>, workspace: &Path) -> Option<String> {
    let session = session.filter(|s| !s.is_empty())?;
    let mut map = EARLIER_DIRS.lock().unwrap_or_else(|e| e.into_inner());
    let earlier = map.get(session)?.clone();
    let ws = workspace.to_string_lossy().replace('\\', "/");
    let earlier_norm = earlier.replace('\\', "/");
    if earlier_norm.eq_ignore_ascii_case(&ws) {
        return None;
    }
    Some(earlier_norm)
}

/// Signs a failed command ran in the wrong folder (the session workspace).
fn wrong_folder_miss(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("could not find")
        || lower.contains("no such file")
        || lower.contains("cannot find path")
        || lower.contains("cannot find the path")
        || lower.contains("not found")
            && (lower.contains("cargo.toml")
                || lower.contains(".ts")
                || lower.contains(".js")
                || lower.contains("package.json")
                || lower.contains("src/"))
}

/// When a miss looks like the default workspace was used instead of the
/// folder earlier commands wrote to, append that folder.
fn maybe_folder_hint(session: Option<&str>, workspace: &Path, used_default: bool, body: &str) -> Option<String> {
    if !used_default || !wrong_folder_miss(body) {
        return None;
    }
    let earlier = earlier_dir_hint(session, workspace)?;
    Some(format!(
        "This command ran in the session workspace (`{}`). Earlier commands in this run used `{earlier}`. Pass working_directory for that folder (or cd there) and try again.",
        workspace.to_string_lossy().replace('\\', "/")
    ))
}

/// `call` without a `working_directory` that is the workspace itself, so
/// the checks see a plain command and not a move to another folder.
pub(crate) fn drop_workspace_dir(
    workspace: &Path,
    call: &crate::FunctionCall,
) -> crate::FunctionCall {
    let mut call = call.clone();
    if call.name != "run_terminal_command" {
        return call;
    }
    let Ok(Value::Object(mut args)) = serde_json::from_str(&call.arguments) else {
        return call;
    };
    let here = args.contains_key("working_directory")
        && match working_dir(workspace, &Value::Object(args.clone())) {
            Ok(None) => true,
            Ok(Some(dir)) => workspace.canonicalize().is_ok_and(|ws| ws == dir),
            Err(_) => false,
        };
    if here {
        args.remove("working_directory");
        call.arguments = Value::Object(args).to_string();
    }
    call
}

fn wants_pty(args: &Value) -> bool {
    args.get("pty").and_then(Value::as_bool).unwrap_or(false)
}

/// How a command is started, in the foreground or the background.
pub(crate) struct Launch<'a> {
    pub cwd: &'a Path,
    pub command: &'a str,
    /// Give it a terminal in place of plain pipes.
    pub pty: bool,
}

impl<'a> Launch<'a> {
    pub(crate) fn new(cwd: &'a Path, command: &'a str, args: &Value) -> Self {
        Self {
            cwd,
            command,
            pty: wants_pty(args),
        }
    }
}

/// Linux and macOS pass the command as one argument to bash, and the kernel
/// caps one argument at 128 KB (`MAX_ARG_STRLEN`). Windows stages a long
/// command in a script file instead, so it has no cap here.
#[cfg(unix)]
const ONE_ARG_MAX: usize = 128 * 1024;

/// A plain refusal for a command too long to start, before the OS gives a
/// bare "Argument list too long".
pub(crate) fn too_long(command: &str) -> Option<String> {
    #[cfg(unix)]
    if command.len() >= ONE_ARG_MAX {
        return Some(format!(
            "This command is {} KB, over the 128 KB one command can carry. Put the long part in a file with the write tool and run that file.",
            command.len() / 1024
        ));
    }
    let _ = command;
    None
}

/// Tools a model sometimes types into the shell as if they were programs
/// (`bash: web_search: command not found`, then the same call twice more).
const TOOLS_NOT_COMMANDS: [&str; 11] = [
    "web_search",
    "web_fetch",
    "report_findings",
    "todo_write",
    "tool_search",
    "load_tool_schema",
    "search_replace",
    "multi_edit",
    "apply_patch",
    "delete_file",
    "rename_path",
];

/// A plain answer for a command that runs one of the cabin's own tool names
/// anywhere (`cd x && web_search q`, `bash -c "web_search q"`,
/// `web_search("q")`), so the model calls the tool instead of retrying the
/// shell. A program whose name only contains a tool's name
/// (`./web_search.sh`, `my_web_search`) is not one.
pub(crate) fn names_a_tool(command: &str) -> Option<String> {
    let tool = simple_commands(command)
        .iter()
        .find_map(|cmd| tool_in(cmd).map(|(tool, _)| tool))?;
    Some(format!(
        "`{tool}` is a tool you call directly, not a shell command. Nothing ran. Call the {tool} tool itself."
    ))
}

/// A program word as its lowercase name without folder or `.exe`/`.cmd`/`.bat`.
fn program_name(word: &str) -> String {
    let leaf = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_ascii_lowercase();
    leaf.strip_suffix(".exe")
        .or_else(|| leaf.strip_suffix(".cmd"))
        .or_else(|| leaf.strip_suffix(".bat"))
        .unwrap_or(&leaf)
        .to_string()
}

/// The tool call a command stands for when the whole command is one
/// read-only lookup (`web_search "q"`, `web_fetch https://…`) whose argument
/// reads plainly, with nothing a shell would expand or redirect. Anything
/// else is `None` and is turned back by [`names_a_tool`]. Nothing here ever
/// runs a shell.
pub(crate) fn lookup_in_shell(command: &str) -> Option<(&'static str, Value)> {
    let cmds = simple_commands(command);
    let [cmd] = cmds.as_slice() else {
        return None;
    };
    if cmd.needs_shell {
        return None;
    }
    let (tool, rest) = tool_in(cmd)?;
    let arg = lookup_arg(&rest)?;
    match tool {
        "web_search" => Some((tool, json!({ "query": arg }))),
        "web_fetch" if is_http_url(&arg) => Some((tool, json!({ "url": arg }))),
        _ => None,
    }
}

/// The line a repaired lookup's result starts with.
pub(crate) fn repaired_note(tool: &str) -> String {
    format!("`{tool}` is a tool, not a shell command, so this ran as the {tool} tool (nothing ran in the shell). Call {tool} directly next time.")
}

/// One simple command of a shell line (`a && b; c | d` holds four): its
/// words with the quotes taken off. `needs_shell` marks one with something a
/// shell would expand, substitute or redirect (`$`, a backtick, `<`, `>`, a
/// brace) outside single quotes, or an unclosed quote.
#[derive(Debug, Default)]
struct SimpleCommand {
    words: Vec<String>,
    needs_shell: bool,
}

/// Programs that run a script given with `-c`, or read one from their input.
const SHELLS: [&str; 12] = [
    "bash", "sh", "zsh", "dash", "ksh", "mksh", "ash", "fish", "csh", "tcsh", "yash", "posh",
];

/// True when `name` is a POSIX-style shell.
fn is_shell(name: &str) -> bool {
    SHELLS.contains(&name)
}

/// What a shell runs, read from the words after its name.
#[derive(Debug, Default, PartialEq, Eq)]
struct ShellRun<'a> {
    /// Scripts given on the line: `-c '…'` (after any other flags, as in
    /// `bash -e -c`), fish's `-C` / `--init-command`, and a `<<<` here-string.
    pub scripts: Vec<&'a str>,
}

/// [`ShellRun`] for a shell given `args`.
fn shell_run(args: &[String]) -> ShellRun<'_> {
    let mut run = ShellRun::default();
    let mut command = false;
    let mut positional: Option<&str> = None;
    let mut options = true;
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        i += 1;
        if arg.starts_with('<') || arg.starts_with('>') || arg.starts_with("&>") {
            let op_only = arg.chars().all(|c| matches!(c, '<' | '>' | '&'));
            let operand = if op_only {
                i += 1;
                args.get(i - 1).map(String::as_str)
            } else {
                Some(arg.trim_start_matches(['<', '>', '&']))
            };
            if arg.starts_with("<<<") {
                run.scripts.extend(operand);
            }
            continue;
        }
        if !options {
            positional.get_or_insert(arg);
            continue;
        }
        if arg == "--" || arg == "-" {
            options = false;
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            match long.split_once('=') {
                Some(("command" | "init-command", script)) => run.scripts.push(script),
                Some(_) => {}
                None if long == "command" => command = true,
                None if long == "init-command" => {
                    run.scripts.extend(args.get(i).map(String::as_str));
                    i += 1;
                }
                None if matches!(long, "rcfile" | "init-file") => i += 1,
                None => {}
            }
            continue;
        }
        let flags = arg.strip_prefix(['-', '+']).unwrap_or("");
        if !flags.is_empty() && flags.chars().all(|c| c.is_ascii_alphabetic()) {
            if arg.starts_with('-') {
                command |= flags.contains('c');
            }
            // fish's `-C` takes a script; bash's (noclobber) takes nothing.
            let fish_init = args.get(i).filter(|v| !v.starts_with('-'));
            if let Some(script) = fish_init.filter(|_| flags.ends_with('C') && arg.starts_with('-'))
            {
                run.scripts.push(script);
                i += 1;
            } else if flags.ends_with(['o', 'O']) {
                i += 1;
            }
            continue;
        }
        options = false;
        positional = Some(arg);
    }
    if command {
        run.scripts.extend(positional);
    }
    run
}

/// `command` split on `&&`, `||`, `;`, `|`, `&` and newlines outside quotes,
/// with each `bash -c '…'` script opened up into its own commands.
fn simple_commands(command: &str) -> Vec<SimpleCommand> {
    let mut out = Vec::new();
    open_scripts(command, 0, &mut out);
    out
}

fn open_scripts(command: &str, depth: u8, out: &mut Vec<SimpleCommand>) {
    for cmd in split_commands(command) {
        let head = cmd
            .words
            .iter()
            .position(|w| !is_assignment(w))
            .filter(|_| depth < 3)
            .filter(|&i| is_shell(&program_name(&cmd.words[i])));
        let scripts = head.map_or_else(Vec::new, |i| shell_run(&cmd.words[i + 1..]).scripts);
        if scripts.is_empty() {
            out.push(cmd);
            continue;
        }
        for script in scripts {
            open_scripts(script, depth + 1, out);
        }
    }
}

fn split_commands(command: &str) -> Vec<SimpleCommand> {
    fn end_word(out: &mut [SimpleCommand], word: &mut Option<String>) {
        if let (Some(w), Some(cmd)) = (word.take(), out.last_mut()) {
            cmd.words.push(w);
        }
    }
    let mut out = vec![SimpleCommand::default()];
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        let mut flag = false;
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), c) => word.get_or_insert_with(String::new).push(c),
            (Some(_), '\\') => {
                if let Some(next) = chars.next() {
                    word.get_or_insert_with(String::new).push(next);
                }
            }
            (Some(_), c) => {
                flag = matches!(c, '$' | '`');
                word.get_or_insert_with(String::new).push(c);
            }
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            (None, '\\') => {
                if let Some(next) = chars.next().filter(|n| *n != '\n') {
                    word.get_or_insert_with(String::new).push(next);
                }
            }
            (None, ';' | '\n' | '|' | '&') => {
                end_word(&mut out, &mut word);
                if matches!(c, '|' | '&') && chars.peek() == Some(&c) {
                    chars.next();
                }
                out.push(SimpleCommand::default());
            }
            (None, c) if c.is_whitespace() => end_word(&mut out, &mut word),
            (None, c) => {
                flag = matches!(c, '$' | '`' | '<' | '>' | '{' | '}');
                word.get_or_insert_with(String::new).push(c);
            }
        }
        if flag {
            if let Some(cmd) = out.last_mut() {
                cmd.needs_shell = true;
            }
        }
    }
    end_word(&mut out, &mut word);
    if quote.is_some() {
        if let Some(cmd) = out.last_mut() {
            cmd.needs_shell = true;
        }
    }
    out.retain(|cmd| !cmd.words.is_empty());
    out
}

/// `NAME=value`, a variable set for the command that follows it.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The cabin tool a simple command runs, and its words after the name. The
/// name may carry `(`, `:` or `)` (`web_search("q")`, `web_search: q`), which
/// starts the words after it; any other character after it (`.sh`, `_cli`)
/// makes it some other program.
fn tool_in(cmd: &SimpleCommand) -> Option<(&'static str, Vec<String>)> {
    let i = cmd.words.iter().position(|w| !is_assignment(w))?;
    let word = cmd.words[i].trim_start_matches(['(', '$', '`']);
    let end = word
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(word.len());
    let (name, tail) = word.split_at(end);
    if !(tail.is_empty() || tail.starts_with(['(', ':', ')', '`'])) {
        return None;
    }
    let tool = TOOLS_NOT_COMMANDS.iter().find(|t| **t == name)?;
    let rest = std::iter::once(tail.to_string())
        .filter(|t| !t.is_empty())
        .chain(cmd.words[i + 1..].iter().cloned())
        .collect();
    Some((tool, rest))
}

/// A lookup's one argument from the words after its name: `q`, `"q"`,
/// `("q")`, `(query="q")`, `: q`, `--query q`, or `'{"query":"q"}'`.
fn lookup_arg(rest: &[String]) -> Option<String> {
    let joined = rest.join(" ");
    let mut text = joined.trim();
    text = text.strip_prefix(':').unwrap_or(text).trim();
    if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        text = inner.trim();
    }
    for key in [
        "--query=", "--url=", "query=", "url=", "q=", "--query ", "--url ", "-q ",
    ] {
        if let Some(value) = text.strip_prefix(key) {
            text = value.trim();
            break;
        }
    }
    let arg = if text.starts_with('{') {
        let value: Value = serde_json::from_str(text).ok()?;
        ["query", "url"]
            .iter()
            .find_map(|k| value.get(*k).and_then(Value::as_str))?
            .trim()
            .to_string()
    } else {
        text.to_string()
    };
    (!arg.is_empty()).then_some(arg)
}

fn is_http_url(arg: &str) -> bool {
    let rest = arg
        .strip_prefix("https://")
        .or_else(|| arg.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.contains(char::is_whitespace))
}

/// [`run_adoptable`] with no chat and nothing to adopt a slow command, for tests.
#[cfg(test)]
pub fn run(workspace: &Path, args: &Value, stop: &dyn Fn() -> bool) -> ToolOutput {
    run_adoptable(workspace, None, args, (stop, &|| false), None, None)
}

/// What [`run_adoptable`] hands a command that outlived its timeout to: the
/// still-running process. It answers with the new background task's id and
/// where the rest of the output goes, or gives the process back when it
/// can't take the command (a halted session), and the command is killed as
/// before.
pub(crate) type Adopt<'a> = Handover<'a>;

/// Whether to stop the command, and whether everything was halted, which
/// ends it at once with no time to clean up.
pub(crate) type StopChecks<'a> = (&'a dyn Fn() -> bool, &'a dyn Fn() -> bool);

/// Where an adopted command's later output goes: its background task.
pub(crate) type Feed = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// [`run`], with a command that outlives its timeout handed to `adopt` in
/// place of being killed. The answer then holds the output so far and the
/// background task's id. `session` is the chat, whose held secrets stay out
/// of a long output's saved copy. `live` gets the output in chunks while the
/// command runs, on the calling thread.
pub(crate) fn run_adoptable(
    workspace: &Path,
    session: Option<&str>,
    args: &Value,
    stop: StopChecks<'_>,
    adopt: Option<Adopt<'_>>,
    live: Option<&dyn Fn(LiveChunk)>,
) -> ToolOutput {
    run_limited(
        workspace,
        session,
        args,
        timeout_ms(args),
        stop,
        adopt,
        live,
    )
}

/// [`run_adoptable`] with a time limit the app chose, which may be longer
/// than the one a model can ask for.
pub(crate) fn run_limited(
    workspace: &Path,
    session: Option<&str>,
    args: &Value,
    timeout_ms: u64,
    stop: StopChecks<'_>,
    adopt: Option<Adopt<'_>>,
    live: Option<&dyn Fn(LiveChunk)>,
) -> ToolOutput {
    let raw_command = args
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if raw_command.is_empty() {
        return ToolOutput::err("command is required");
    }
    let elevated = args
        .get("elevated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if elevated {
        if args
            .get("is_background")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return ToolOutput::err(
                "elevated: true cannot run in the background; drop is_background and try again.",
            );
        }
        if args.get("pty").and_then(|v| v.as_bool()).unwrap_or(false) {
            return ToolOutput::err(
                "elevated: true cannot use a pty; drop pty and try again.",
            );
        }
    }
    // On Windows, translate common Unix `ls`/`head` habits (or emit a concise
    // PowerShell hint) and prefer `.cmd` shims over blocked `.ps1` ones.
    let command = if cfg!(windows) {
        match translate_ps_unix_command(&raw_command) {
            PsUnixRewrite::Unchanged => prefer_cmd_shims(&raw_command),
            PsUnixRewrite::Rewritten(rewritten) => prefer_cmd_shims(&rewritten),
            PsUnixRewrite::Hint(hint) => return ToolOutput::err(hint),
        }
    } else {
        raw_command.clone()
    };
    if crate::sudo_pass::names_helper(&command) {
        return ToolOutput::err(*crate::sudo_pass::HELPER_REFUSAL);
    }
    if let Some(why) = names_a_tool(&command) {
        return ToolOutput::err(why);
    }
    if let Some(why) = too_long(&command) {
        return ToolOutput::err(why);
    }
    let cwd = match workspace.canonicalize() {
        Ok(path) => path,
        Err(err) => return ToolOutput::err(super::workspace_unavailable_error(workspace, &err)),
    };
    let named_dir = match working_dir(&cwd, args) {
        Ok(dir) => dir,
        Err(why) => return ToolOutput::err(why),
    };
    let used_default = named_dir.is_none();
    let run_in = named_dir.unwrap_or_else(|| cwd.clone());
    // Snapshot the whole workspace before any command that isn't a plain
    // read, so `/rewind step` can undo whatever it did to the tree.
    crate::file_checkpoint::before_shell(&cwd, &command);
    if elevated {
        // Cap after saving the whole elevated text (same as the unelevated path).
        let mut output = run_elevated_shell(&command, &run_in, timeout_ms, stop);
        let keep = super::spool::Keep {
            workspace: &cwd,
            session,
            outside: false,
        };
        output.text = cap_output(&output.text, Some(&keep));
        if let Some(session) = session.filter(|s| !s.is_empty()) {
            if !output.failed && !used_default {
                note_earlier_dir(session, &run_in);
            }
        }
        return output;
    }
    // Long output is cut here, where the workspace is known, and saved whole
    // first.
    OUTPUT_INCOMPLETE.with(|flag| flag.set(false));
    let launch = Launch::new(&run_in, &command, args);
    let result = spawn_and_wait(&launch, timeout_ms, stop, adopt, Live::new(live));
    let incomplete = OUTPUT_INCOMPLETE.with(|flag| flag.replace(false));
    let result = result.map(|mut output| {
        let keep = super::spool::Keep {
            workspace: &cwd,
            session,
            outside: false,
        };
        output.text = if incomplete {
            let mut text = cap_output(&output.text, None);
            text.push_str(
                "\n(part of this output could not be saved to disk; only its beginning and end are shown)",
            );
            text
        } else {
            cap_output(&output.text, Some(&keep))
        };
        output
    });
    let note = crate::package_age::lockfile_hint(&command, &run_in);
    let mut output = match (result, note) {
        (Ok(mut output), Some(note)) => {
            output.text = format!("{}\n{note}", output.text);
            output
        }
        (Ok(output), None) => output,
        (Err(err), Some(note)) => ToolOutput::err(format!("{err}\n{note}")),
        (Err(err), None) => ToolOutput::err(err),
    };
    if let Some(session) = session.filter(|s| !s.is_empty()) {
        if !output.failed && !used_default {
            note_earlier_dir(session, &run_in);
        }
    }
    if output.failed {
        if let Some(hint) = execution_policy_hint(&output.text) {
            output.text = format!("{}\n{hint}", output.text);
        } else if let Some(hint) =
            maybe_folder_hint(session, &cwd, used_default, &output.text)
        {
            output.text = format!("{}\n{hint}", output.text);
        } else if crate::elevate::looks_like_elevation_error(&output.text) {
            output.text = format!("{}\n{}", output.text, crate::elevate::ELEVATION_HINT);
        }
    }
    output
}

/// Run `command` behind the native OS admin prompt and return shell-shaped
/// tool output (`exit N` + streams, or a clear dismiss / no-prompt message).
/// Honors the caller's timeout and Stop/Halt checks.
fn run_elevated_shell(
    command: &str,
    run_in: &Path,
    timeout_ms: u64,
    stop: StopChecks<'_>,
) -> ToolOutput {
    use crate::elevate::{
        admin_ps_capture_timed, admin_sh_capture_timed, root_sh_capture_timed,
    };
    use std::time::Duration;

    let script = elevated_script(command, run_in);
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let cancelled = || (stop.0)() || (stop.1)();
    let captured = if cfg!(windows) {
        admin_ps_capture_timed(&script, timeout, &cancelled)
    } else if cfg!(target_os = "macos") {
        admin_sh_capture_timed(&script, timeout, &cancelled)
    } else {
        root_sh_capture_timed(&script, timeout, &cancelled)
    };
    elevated_capture_to_tool(&captured)
}

/// Map a captured elevate result to shell tool output without opening a prompt.
fn elevated_capture_to_tool(captured: &crate::elevate::ElevatedOutput) -> ToolOutput {
    use crate::elevate::{is_stopped, is_timed_out, Elevated};
    if is_stopped(&captured.outcome) {
        return ToolOutput::err("Elevated command was stopped; nothing more ran.");
    }
    if is_timed_out(&captured.outcome) {
        let why = match &captured.outcome {
            Elevated::Failed(why) => why.as_str(),
            _ => "timed out",
        };
        let body = merge_elevated_streams(&captured.stdout, &captured.stderr);
        return finish(why, body.as_bytes(), true);
    }
    match &captured.outcome {
        Elevated::Dismissed => ToolOutput::err(
            "User declined the admin (UAC) prompt; nothing was changed.",
        ),
        Elevated::NoPrompt => ToolOutput::err(
            "No admin prompt could be shown on this computer; nothing was changed.",
        ),
        Elevated::Done | Elevated::Failed(_) => {
            let code = captured.code.unwrap_or(match &captured.outcome {
                Elevated::Done => 0,
                _ => 1,
            });
            let body = merge_elevated_streams(&captured.stdout, &captured.stderr);
            finish(&format!("exit {code}"), body.as_bytes(), code != 0)
        }
    }
}

/// Build the elevated script: `cd` / `Set-Location` into `run_in`, then the
/// user command. Windows strips `\\?\` via [`plain_dir`] and fails before the
/// command if the directory change fails.
fn elevated_script(command: &str, run_in: &Path) -> String {
    if cfg!(windows) {
        let raw = run_in.to_string_lossy().replace('/', "\\");
        let dir = crate::elevate::escape_ps_single(&plain_dir(&raw));
        // -ErrorAction Stop + catch: do not run the user command in the wrong folder.
        format!(
            "try {{ Set-Location -LiteralPath '{dir}' -ErrorAction Stop }} \
             catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}; {command}"
        )
    } else {
        let dir = run_in.to_string_lossy();
        let quoted = format!("'{}'", dir.replace('\'', "'\\''"));
        // `cd &&` already fails closed if the folder is missing.
        format!("cd {quoted} && {command}")
    }
}

fn merge_elevated_streams(stdout: &str, stderr: &str) -> String {
    let stderr = {
        let cleaned = plain_stderr(stderr.as_bytes().to_vec());
        String::from_utf8_lossy(&cleaned).into_owned()
    };
    match (stdout.is_empty(), stderr.is_empty()) {
        (true, true) => String::new(),
        (false, true) => stdout.to_string(),
        (true, false) => stderr,
        (false, false) => format!("{stdout}\n{stderr}"),
    }
}

fn timeout_ms(args: &Value) -> u64 {
    let Some(n) = args.get("timeout").and_then(|v| v.as_u64()) else {
        return DEFAULT_TIMEOUT_MS;
    };
    if n == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        n.min(MAX_TIMEOUT_MS)
    }
}

/// Keeps the head and tail of long output; shell and background tasks share
/// it. With `keep`, the whole text is saved first and the marker says where.
/// The char budget comes from [`super::output_budget`] (live context window).
pub(crate) fn cap_output(raw: &str, keep: Option<&super::spool::Keep<'_>>) -> String {
    let text = raw.trim();
    let max_chars = super::output_budget::current_chars();
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let saved = keep.and_then(|keep| super::spool::save(keep, text));
    cut_middle(text, saved.as_deref(), max_chars)
}

/// `text`'s first and last `max_chars / 2` characters. With `saved`, the
/// marker between them names the lines it cut (as `read_file` counts them)
/// and the file that holds them all.
fn cut_middle(text: &str, saved: Option<&str>, max_chars: usize) -> String {
    let half = max_chars / 2;
    let total = text.chars().count();
    let front: String = text.chars().take(half).collect();
    let back: String = text.chars().skip(total.saturating_sub(half)).collect();
    let Some(path) = saved else {
        return format!("{front}{MARKER}{back}");
    };
    let lines = text.matches('\n').count() + 1;
    let first = front.matches('\n').count() + 1;
    let last = lines - back.matches('\n').count();
    let cut = if first == last {
        format!("line {first} of {lines} is cut")
    } else {
        format!("lines {first}-{last} of {lines} are cut")
    };
    format!(
        "{front}\n\n... (output truncated: {cut}. The whole output is in `{path}`; read_file it with offset {first}.) ...\n\n{back}"
    )
}

#[cfg(test)]
pub(super) fn finish_for_test(status: &str, raw: &[u8], failed: bool) -> ToolOutput {
    finish(status, raw, failed)
}

fn finish(status: &str, raw: &[u8], failed: bool) -> ToolOutput {
    let text_raw = String::from_utf8_lossy(raw);
    // Cut later, in `run_adoptable`, where the whole text can be saved.
    let body = text_raw.trim();
    let text = if body.is_empty() {
        status.to_string()
    } else {
        format!("{status}\n{body}")
    };
    if failed {
        if let Some((kind, hint)) = shell_error_kind(status, body) {
            return ToolOutput::err_kind(text, kind, hint);
        }
    }
    ToolOutput {
        text,
        image_data_url: None,
        failed,
        mcp_app: None,
        ..Default::default()
    }
}

/// Exit 126/127/9009, a timeout, or shell "command not found" prose.
fn shell_error_kind(status: &str, body: &str) -> Option<(super::ToolErrorKind, &'static str)> {
    use super::ToolErrorKind;
    if status.starts_with("timed out") {
        return Some((
            ToolErrorKind::Timeout,
            "Raise the timeout or split the command.",
        ));
    }
    let code = status
        .strip_prefix("exit ")
        .and_then(|code| code.trim().parse::<i64>().ok());
    match code {
        Some(127 | 9009) => Some((
            ToolErrorKind::NotFound,
            "Install the command or fix its path.",
        )),
        Some(126) => Some((
            ToolErrorKind::Denied,
            "Make the file executable or choose another command.",
        )),
        _ => {
            const SIGNS: &[&str] = &[
                "command not found",
                "is not recognized as",
                "CommandNotFoundException",
                "ParserError",
            ];
            SIGNS.iter().any(|sign| body.contains(sign)).then_some((
                ToolErrorKind::NotFound,
                "Install the command or fix its path.",
            ))
        }
    }
}

struct CapBuf {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    overflow: bool,
    /// Bytes that fell out between head and tail.
    dropped: usize,
    /// Set once the command was handed to a background task: what arrives
    /// from then on goes there.
    forward: Option<Feed>,
    /// What arrives also waits here to be shown while the command runs.
    live: Option<Arc<Waiting>>,
    /// Keep every byte of a long stream in a temporary file while it runs.
    keep_full: bool,
    capture: Option<super::spool::Capture>,
    capture_failed: bool,
}

thread_local! {
    /// Set when the command on this thread lost part of its output because
    /// the temporary file could not be written or read.
    static OUTPUT_INCOMPLETE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl CapBuf {
    const KEEP: usize = 96 * 1024;

    fn new() -> Self {
        Self {
            head: Vec::new(),
            tail: std::collections::VecDeque::new(),
            overflow: false,
            dropped: 0,
            forward: None,
            live: None,
            keep_full: false,
            capture: None,
            capture_failed: false,
        }
    }

    fn full(live: Option<Arc<Waiting>>) -> Self {
        Self {
            live,
            keep_full: true,
            ..Self::new()
        }
    }

    fn record(&mut self, data: &[u8]) {
        if !self.keep_full || self.capture_failed {
            return;
        }
        let result = if let Some(capture) = self.capture.as_mut() {
            capture.write(data)
        } else if self.head.len().saturating_add(data.len()) > Self::KEEP {
            super::spool::Capture::create().and_then(|mut capture| {
                capture.write(&self.head)?;
                capture.write(data)?;
                self.capture = Some(capture);
                Ok(())
            })
        } else {
            Ok(())
        };
        if result.is_err() {
            self.capture = None;
            self.capture_failed = true;
        }
    }

    fn push(&mut self, data: &[u8]) {
        if let Some(forward) = &self.forward {
            forward(data);
            return;
        }
        if let Some(live) = &self.live {
            live.push(data);
        }
        self.record(data);
        if !self.overflow {
            let room = Self::KEEP.saturating_sub(self.head.len());
            let n = room.min(data.len());
            self.head.extend_from_slice(&data[..n]);
            if n == data.len() {
                return;
            }
            self.overflow = true;
            self.push_tail(&data[n..]);
            return;
        }
        self.push_tail(data);
    }

    fn push_tail(&mut self, data: &[u8]) {
        for byte in data {
            if self.tail.len() == Self::KEEP {
                self.tail.pop_front();
                self.dropped += 1;
            }
            self.tail.push_back(*byte);
        }
    }

    /// The whole stream when it was kept on disk; otherwise head and tail,
    /// with a line between them saying how much fell out.
    fn bytes(mut self) -> Vec<u8> {
        if let Some(capture) = self.capture.take() {
            match capture.read() {
                Ok(out) => return out,
                Err(_) => self.capture_failed = true,
            }
        }
        if self.capture_failed {
            OUTPUT_INCOMPLETE.with(|flag| flag.set(true));
        }
        let mut out = self.head;
        if self.dropped > 0 {
            out.extend_from_slice(
                format!("\n... ({} bytes not kept) ...\n", self.dropped).as_bytes(),
            );
        }
        out.extend(self.tail);
        out
    }
}

pub(crate) enum WaitPoll {
    Running,
    Exited(i32),
    Failed(String),
}

/// Asks a command's process tree to end, ends it by force after
/// [`STOP_GRACE`], and says which of the two it took.
pub(crate) type Stopper = Arc<dyn Fn() -> &'static str + Send + Sync>;

/// A command in its own process group or job. Drop kills the tree unless disarmed.
pub(crate) struct BgProc {
    pub stdout: Option<Box<dyn std::io::Read + Send>>,
    pub stderr: Option<Box<dyn std::io::Read + Send>>,
    armed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    kill: std::sync::Arc<dyn Fn() + Send + Sync>,
    stop: Stopper,
    wait: std::sync::Mutex<Box<dyn FnMut() -> WaitPoll + Send>>,
}

impl BgProc {
    pub(crate) fn killer(&self) -> std::sync::Arc<dyn Fn() + Send + Sync> {
        let kill = std::sync::Arc::clone(&self.kill);
        let armed = std::sync::Arc::clone(&self.armed);
        std::sync::Arc::new(move || {
            if armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                kill();
            }
        })
    }

    /// Stops the tree gracefully. [`BgProc::killer`] still ends it at once
    /// when it runs meanwhile. Once the command itself ended, its id may
    /// belong to another process, so nothing is signaled.
    pub(crate) fn stopper(&self) -> Stopper {
        let stop = Arc::clone(&self.stop);
        let armed = Arc::clone(&self.armed);
        Arc::new(move || {
            if armed.load(std::sync::atomic::Ordering::SeqCst) {
                stop()
            } else {
                "the command had already ended, so nothing was signaled"
            }
        })
    }

    pub(crate) fn kill_tree(&self) {
        (self.killer())();
    }

    pub(crate) fn disarm(&self) {
        self.armed.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn poll(&mut self) -> WaitPoll {
        let mut wait = self.wait.lock().unwrap_or_else(|err| err.into_inner());
        wait()
    }
}

/// A child in its own process group, as a [`BgProc`]. The pipes of a command
/// that ran in the foreground stay with the readers it started; they feed
/// its task.
#[cfg(unix)]
fn bg_child(child: std::process::Child, pgid: i32) -> BgProc {
    use std::sync::atomic::AtomicBool;
    let child = Mutex::new(child);
    BgProc {
        stdout: None,
        stderr: None,
        armed: Arc::new(AtomicBool::new(pgid > 1)),
        kill: Arc::new(move || kill_group(pgid)),
        // The task's own thread polls the child, which reaps it.
        stop: Arc::new(move || stop_group(pgid, &mut || {}, &|| false)),
        wait: Mutex::new(Box::new(move || {
            let mut child = child.lock().unwrap_or_else(|err| err.into_inner());
            match child.try_wait() {
                Ok(Some(status)) => WaitPoll::Exited(status.code().unwrap_or(1)),
                Ok(None) => WaitPoll::Running,
                Err(err) => WaitPoll::Failed(err.to_string()),
            }
        })),
    }
}

/// Stop a process that could not be handed over, and say how it ended.
fn stop_and_reap(mut proc: BgProc, halted: &dyn Fn() -> bool) -> &'static str {
    let kill = proc.killer();
    let mut halt = false;
    let stop = proc.stopper();
    let stopping = std::thread::spawn(move || stop());
    while !stopping.is_finished() {
        if !halt && halted() {
            halt = true;
            kill();
        }
        let _ = proc.poll();
        std::thread::sleep(POLL);
    }
    let mut how = stopping.join().unwrap_or_default();
    if halt {
        how = ENDED_BY_HALT;
    }
    proc.kill_tree();
    let deadline = Instant::now() + Duration::from_secs(2);
    while matches!(proc.poll(), WaitPoll::Running) && Instant::now() < deadline {
        std::thread::sleep(POLL);
    }
    how
}

impl Drop for BgProc {
    fn drop(&mut self) {
        self.kill_tree();
    }
}

/// Start the child in its own Unix session (and therefore its own process
/// group whose pgid and sid equal the child's pid). Unifies Linux and macOS so
/// `live_members` / `signal_tree` catch descendants even if they create child
/// process groups, and `sudo` never tries to prompt on a hidden terminal.
#[cfg(unix)]
fn start_new_session(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and only changes the child.
    // The new session's process group id is the child's pid.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Bash for one agent command in its own session and process group, so a stop
/// kills the whole tree uniformly on Linux and macOS.
#[cfg(unix)]
fn bash(cwd: &Path, command: &str) -> std::process::Command {
    use std::process::Stdio;

    let mut cmd = nyx_core::proc_util::command("bash");
    cmd.args(["--noprofile", "--norc", "-c", command]);
    // `bash -c` still sources $BASH_ENV, and `sh` sources $ENV, even with
    // --noprofile --norc. Neither belongs in an agent command.
    cmd.current_dir(cwd)
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .envs(crate::sudo_pass::shell_env())
        .envs(crate::package_age::env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    start_new_session(&mut cmd);
    cmd
}

/// Output of a started command: stdout and stderr, or a terminal's one stream.
#[cfg(unix)]
type Pipes = [Option<Box<dyn std::io::Read + Send>>; 2];

#[cfg(unix)]
fn start(launch: &Launch<'_>) -> Result<(std::process::Child, Pipes), String> {
    let mut cmd = bash(launch.cwd, launch.command);
    if launch.pty {
        let (child, screen) =
            in_terminal(cmd).map_err(|err| format!("could not start a terminal: {err}"))?;
        let screen = super::term_text::TermReader::new(screen);
        return Ok((child, [Some(Box::new(screen)), None]));
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("could not start bash: {err}"))?;
    let stdout = child.stdout.take().map(|pipe| Box::new(pipe) as _);
    let stderr = child.stderr.take().map(|pipe| Box::new(pipe) as _);
    Ok((child, [stdout, stderr]))
}

/// Starts `cmd`, which already makes its own session, with a new terminal as
/// its input, output and controlling terminal. The file reads what it shows.
#[cfg(unix)]
fn in_terminal(
    mut cmd: std::process::Command,
) -> std::io::Result<(std::process::Child, std::fs::File)> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;

    let mut size = libc::winsize {
        ws_row: PTY_ROWS,
        ws_col: PTY_COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let (mut ours, mut theirs) = (-1, -1);
    // SAFETY: `openpty` writes two new descriptors, owned from here on. The
    // name and settings may be null, and `size` outlives the call.
    let (ours, theirs) = unsafe {
        let opened = libc::openpty(
            &mut ours,
            &mut theirs,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // Linux takes a const pointer here, macOS a mut one.
            std::ptr::from_mut(&mut size),
        );
        if opened != 0 {
            return Err(std::io::Error::last_os_error());
        }
        (OwnedFd::from_raw_fd(ours), OwnedFd::from_raw_fd(theirs))
    };
    for fd in [&ours, &theirs] {
        // SAFETY: sets a flag on a descriptor this function owns, so no
        // other child keeps the terminal open.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    cmd.stdin(theirs.try_clone()?)
        .stdout(theirs.try_clone()?)
        .stderr(theirs)
        .env("TERM", "xterm-256color")
        // Nobody can press a key, so a pager or a sign-in prompt would wait
        // until the timeout.
        .env("PAGER", "cat")
        .env("GIT_PAGER", "cat")
        .env("GIT_TERMINAL_PROMPT", "0");
    // SAFETY: `ioctl` is async-signal-safe and only changes the child, whose
    // input is the terminal by now and which leads its own session.
    unsafe {
        cmd.pre_exec(|| {
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // `cmd` holds this side's copies of the child's end; dropping it on
    // return is what lets a read end when the command does.
    let child = cmd.spawn()?;
    Ok((child, std::fs::File::from(ours)))
}

#[cfg(unix)]
pub(crate) fn spawn_background(launch: &Launch<'_>) -> Result<BgProc, String> {
    if crate::sudo_pass::names_helper(launch.command) {
        return Err((*crate::sudo_pass::HELPER_REFUSAL).to_string());
    }
    let (child, [stdout, stderr]) = start(launch)?;
    let pgid = child.id() as i32;
    let mut proc = bg_child(child, pgid);
    proc.stdout = stdout;
    proc.stderr = stderr;
    Ok(proc)
}

#[cfg(windows)]
pub(crate) fn spawn_background(launch: &Launch<'_>) -> Result<BgProc, String> {
    win::spawn_background(launch)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn spawn_background(_launch: &Launch<'_>) -> Result<BgProc, String> {
    Err("shell is not available on this system".into())
}

/// How a CLIXML block starts.
pub(super) const CLIXML_HEAD: &str = "#< CLIXML";

/// Windows PowerShell writes a piped stderr as CLIXML (`#< CLIXML` then
/// XML records), and a nested `powershell` writes the same into the middle
/// of the output. The model and the chat need the error text itself: each
/// block keeps its records' text, decoded, and drops progress records. Text
/// around the blocks, and output with none, comes back as it was.
pub(super) fn plain_stderr(stderr: Vec<u8>) -> Vec<u8> {
    const HEAD: &str = CLIXML_HEAD;
    let text = String::from_utf8_lossy(&stderr);
    if !text.contains(HEAD) {
        return stderr;
    }
    let mut out = String::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    while let Some(at) = rest.find(HEAD) {
        let before = &rest[..at];
        // A block at the very start owns the stream; elsewhere keep what came before.
        if !before.trim().is_empty() {
            out.push_str(before);
            if !before.ends_with('\n') {
                out.push('\n');
            }
        }
        let block = &rest[at..];
        let end = block
            .find("</Objs>")
            .map_or(block.len(), |e| e + "</Objs>".len());
        out.push_str(&clixml_records(&block[..end]));
        rest = block[end..].trim_start_matches(['\r', '\n']);
    }
    out.push_str(rest);
    out.into_bytes()
}

/// The decoded text of every `<S S="...">` record in one CLIXML block.
fn clixml_records(block: &str) -> String {
    let mut out = String::new();
    let mut rest = block;
    while let Some(at) = rest.find("<S S=\"") {
        rest = &rest[at..];
        let Some(open_end) = rest.find('>') else {
            break;
        };
        let Some(close) = rest[open_end..].find("</S>") else {
            break;
        };
        out.push_str(&clixml_unescape(&rest[open_end + 1..open_end + close]));
        rest = &rest[open_end + close + 4..];
    }
    out
}

/// XML entities, then CLIXML's `_xHHHH_` UTF-16 code units (`_x000D__x000A_`
/// is a line break; a literal underscore comes as `_x005F_`).
fn clixml_unescape(raw: &str) -> String {
    let xml = raw
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    let mut units: Vec<u16> = Vec::with_capacity(xml.len());
    let mut i = 0;
    let bytes = xml.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'_' && i + 7 <= bytes.len() && bytes[i + 1] == b'x' && bytes[i + 6] == b'_'
        {
            if let Some(unit) = xml
                .get(i + 2..i + 6)
                .and_then(|hex| u16::from_str_radix(hex, 16).ok())
            {
                units.push(unit);
                i += 7;
                continue;
            }
        }
        let ch = xml[i..].chars().next().unwrap_or('\u{fffd}');
        let mut buf = [0u16; 2];
        units.extend_from_slice(ch.encode_utf16(&mut buf));
        i += ch.len_utf8();
    }
    String::from_utf16_lossy(&units).replace("\r\n", "\n")
}

/// Everything a command wrote. In a terminal, a line that was written over
/// (a progress bar) reads as it last was.
fn whole_output(stdout: Vec<u8>, stderr: Vec<u8>, pty: bool) -> Vec<u8> {
    let raw = merge_output(stdout, stderr);
    if pty {
        settle_overwrites(&raw)
    } else {
        raw
    }
}

fn merge_output(stdout: Vec<u8>, stderr: Vec<u8>) -> Vec<u8> {
    let stdout = plain_stderr(stdout);
    let stderr = plain_stderr(stderr);
    if stderr.is_empty() {
        return stdout;
    }
    if stdout.is_empty() {
        return stderr;
    }
    let mut out = stdout;
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    out.extend(stderr);
    out
}

/// Hands a command that outlived its timeout to a background task: the task
/// id and where its later output goes, or the process back to be killed.
type Handover<'a> = &'a mut dyn FnMut(BgProc) -> Result<(String, Feed), BgProc>;

#[cfg(unix)]
fn spawn_and_wait(
    launch: &Launch<'_>,
    timeout_ms: u64,
    (stop, halted): StopChecks<'_>,
    mut handover: Option<Handover<'_>>,
    mut live: Live<'_>,
) -> Result<ToolOutput, String> {
    use std::thread;

    let (mut child, [stdout, stderr]) = start(launch)?;
    let pgid = child.id() as i32;
    let mut group = Group {
        pgid,
        armed: pgid > 1,
    };
    let out_buf = Arc::new(Mutex::new(CapBuf::full(live.stream())));
    let err_buf = Arc::new(Mutex::new(CapBuf::full(live.stream())));
    let readers = [
        spawn_reader(stdout, Arc::clone(&out_buf)),
        spawn_reader(stderr, Arc::clone(&err_buf)),
    ];
    let started = Instant::now();
    let limit = Duration::from_millis(timeout_ms);
    let stop_child = |child: &mut std::process::Child| {
        let mut reap = || {
            let _ = child.try_wait();
        };
        let how = stop_group(pgid, &mut reap, halted);
        // One that can't be ended, such as a root process, is not waited for.
        if how != NOT_ENDED {
            let _ = child.wait();
        }
        how
    };
    let ended = loop {
        live.tick();
        if stop() {
            let how = stop_child(&mut child);
            group.disarm();
            break Ended::Killed(how);
        }
        if started.elapsed() >= limit {
            if let Some(handover) = handover.take() {
                group.disarm();
                match handover(bg_child(child, pgid)) {
                    Ok((id, feed)) => {
                        let stdout = hand_over(&out_buf, Arc::clone(&feed));
                        let stderr = hand_over(&err_buf, feed);
                        live.finish();
                        let raw = whole_output(stdout, stderr, launch.pty);
                        return Ok(handed_over(timeout_ms, &id, &raw));
                    }
                    Err(proc) => break Ended::TimedOut(stop_and_reap(proc, halted)),
                }
            }
            let how = stop_child(&mut child);
            group.disarm();
            break Ended::TimedOut(how);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                group.disarm();
                break Ended::Exited(i64::from(status.code().unwrap_or(1)));
            }
            Ok(None) => thread::sleep(POLL),
            Err(err) => {
                kill_group(group.pgid);
                group.disarm();
                let _ = child.wait();
                return Err(format!("could not wait for bash: {err}"));
            }
        }
    };
    // A process that left the group (setsid, a daemon) can keep the pipes open
    // after bash is gone. Wait a moment for the rest of the output, never past
    // Stop, then answer with what arrived.
    let drained = match ended {
        Ended::Exited(_) => drain_readers(&readers, stop, DRAIN_GRACE),
        _ => drain_readers(&readers, &|| false, STOPPED_GRACE),
    };
    live.finish();
    let raw = whole_output(take_buf(&out_buf), take_buf(&err_buf), launch.pty);
    Ok(ended.output(raw, drained, timeout_ms))
}

#[cfg(unix)]
fn read_pipe(pipe: Option<impl std::io::Read>) -> Vec<u8> {
    let mut cap = CapBuf::new();
    let Some(mut pipe) = pipe else {
        return cap.bytes();
    };
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => cap.push(&buf[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    cap.bytes()
}

/// How long to keep reading after the shell ends, for output still in flight.
const DRAIN_GRACE: Duration = Duration::from_secs(2);
/// The same after a stop, which already ended everything it could reach.
#[cfg(unix)]
const STOPPED_GRACE: Duration = Duration::from_millis(500);
const HELD_OPEN: &str =
    "\n(a background process still holds this command's output; stopped waiting for it)";

/// How a foreground command's wait ended. A stop also says what it took to
/// end the process tree.
enum Ended {
    Exited(i64),
    TimedOut(&'static str),
    Killed(&'static str),
}

impl Ended {
    /// The tool's answer. The first line is only the status, which the
    /// checks after a run read; how a stop went comes last.
    fn output(self, mut raw: Vec<u8>, drained: bool, timeout_ms: u64) -> ToolOutput {
        if !drained {
            raw.extend_from_slice(HELD_OPEN.as_bytes());
        }
        let (status, how) = match self {
            Self::Exited(code) => return finish(&format!("exit {code}"), &raw, code != 0),
            Self::TimedOut(how) => (format!("timed out after {timeout_ms}ms"), how),
            Self::Killed(how) => ("killed".to_string(), how),
        };
        raw.truncate(raw.trim_ascii_end().len());
        raw.extend_from_slice(format!("\n({how})").as_bytes());
        finish(&status, &raw, true)
    }
}

fn spawn_reader(
    pipe: Option<impl std::io::Read + Send + 'static>,
    into: Arc<Mutex<CapBuf>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Some(mut pipe) = pipe else {
            return;
        };
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => into
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .push(&buf[..n]),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

/// True once every reader hit end of file; false when the grace ran out or
/// Stop was pressed first. Readers left running end when their pipe closes.
fn drain_readers(
    readers: &[std::thread::JoinHandle<()>],
    stop: &dyn Fn() -> bool,
    grace: Duration,
) -> bool {
    let started = Instant::now();
    loop {
        if readers.iter().all(|r| r.is_finished()) {
            return true;
        }
        if stop() || started.elapsed() >= grace {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

/// What `buf` holds so far, with the rest of the command's output sent to
/// `feed` from now on. Both happen under the buffer's lock, so no byte is
/// lost or sent twice.
fn hand_over(buf: &Mutex<CapBuf>, feed: Feed) -> Vec<u8> {
    let mut held = buf.lock().unwrap_or_else(|err| err.into_inner());
    let mut fresh = CapBuf::new();
    fresh.forward = Some(feed);
    std::mem::replace(&mut *held, fresh).bytes()
}

/// The answer for a command handed to background task `id` at its timeout:
/// what it wrote so far, and how to follow it.
fn handed_over(timeout_ms: u64, id: &str, raw: &[u8]) -> ToolOutput {
    let mut out = finish(
        &format!("still running after {timeout_ms}ms: moved to the background as task {id}"),
        raw,
        false,
    );
    out.text.push_str(&format!(
        "\n(task {id} keeps running. Read the rest with get_command_or_subagent_output, or stop it with kill_command_or_subagent.)"
    ));
    out
}

fn take_buf(buf: &Mutex<CapBuf>) -> Vec<u8> {
    std::mem::replace(
        &mut *buf.lock().unwrap_or_else(|err| err.into_inner()),
        CapBuf::new(),
    )
    .bytes()
}

#[cfg(unix)]
struct Group {
    pgid: i32,
    armed: bool,
}

#[cfg(unix)]
impl Group {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        if self.armed {
            kill_group(self.pgid);
        }
    }
}

/// Ends a process tree at once.
#[cfg(unix)]
pub(crate) fn kill_group(pgid: i32) {
    signal_tree(pgid, libc::SIGKILL);
}

/// Sends `signal` to the group `pgid`, and on Linux and macOS to every other
/// process of the session it leads, such as the jobs of an interactive shell.
#[cfg(unix)]
fn signal_tree(pgid: i32, signal: i32) {
    if pgid <= 1 {
        return;
    }
    let others = live_members(pgid).into_iter().filter(|m| m.group != pgid);
    let others: Vec<i32> = others.map(|m| m.pid).collect();
    // SAFETY: only sends a signal, to processes of the command's own tree.
    unsafe {
        libc::kill(-pgid, signal);
        for pid in others {
            libc::kill(pid, signal);
        }
    }
}

#[cfg(unix)]
struct Member {
    pid: i32,
    group: i32,
}

/// The processes in the group `pgid` or the session it leads that still run.
/// `/proc` tells a dead process nobody collected yet from a running one.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn live_members(pgid: i32) -> Vec<Member> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let member = |entry: std::fs::DirEntry| {
        let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read(entry.path().join("stat")).ok()?;
        // `pid (name) state parent group session …`; the name can hold
        // anything, a `)` too.
        let after = stat.iter().rposition(|b| *b == b')')? + 1;
        let rest = String::from_utf8_lossy(&stat[after..]).into_owned();
        let mut fields = rest.split_ascii_whitespace();
        let state = fields.next()?;
        let group: i32 = fields.nth(1)?.parse().ok()?;
        let session: i32 = fields.next()?.parse().ok()?;
        let ours = group == pgid || session == pgid;
        (ours && !matches!(state, "Z" | "X")).then_some(Member { pid, group })
    };
    entries.flatten().filter_map(member).collect()
}

/// A dead process counts until its parent collects it: the caller does that
/// for its own child, and launchd for the rest.
#[cfg(target_os = "macos")]
fn live_members(pgid: i32) -> Vec<Member> {
    let mut pids = vec![0i32; 4096];
    let count = loop {
        let bytes = i32::try_from(std::mem::size_of_val(&pids[..])).unwrap_or(i32::MAX);
        // SAFETY: writes at most `bytes` bytes of pids into the buffer.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        let count = usize::try_from(count).unwrap_or(0);
        if count < pids.len() {
            break count;
        }
        pids.resize(pids.len() * 2, 0);
    };
    let member = |pid: i32| {
        // SAFETY: both only read a process's ids, and answer -1 when it is gone.
        let (group, session) = unsafe { (libc::getpgid(pid), libc::getsid(pid)) };
        (pid > 0 && (group == pgid || session == pgid)).then_some(Member { pid, group })
    };
    pids[..count].iter().copied().filter_map(member).collect()
}

#[cfg(all(
    unix,
    not(any(target_os = "linux", target_os = "android", target_os = "macos"))
))]
fn live_members(pgid: i32) -> Vec<Member> {
    // SAFETY: signal 0 only asks if the group has a process.
    let alive = unsafe { libc::kill(-pgid, 0) } == 0;
    let member = Member {
        pid: pgid,
        group: pgid,
    };
    alive.then_some(member).into_iter().collect()
}

#[cfg(any(unix, windows))]
const ENDED_BY_HALT: &str = "ended at once by Halt";
#[cfg(unix)]
const ENDED_ON_TERM: &str = "stopped with SIGTERM";
#[cfg(unix)]
const ENDED_ON_KILL: &str = "still running 2 seconds after SIGTERM, so it was ended with SIGKILL";

#[cfg(unix)]
const NOT_ENDED: &str =
    "sent SIGTERM and then SIGKILL, but some of its processes are still running";
/// How long processes get to be gone after SIGKILL before one counts as
/// still running, such as one that runs as another user.
#[cfg(unix)]
const KILL_SETTLE: Duration = Duration::from_millis(500);

/// Asks the tree of `pgid` to end with SIGTERM, waits up to [`STOP_GRACE`]
/// for every process of it to go, then ends what is left with SIGKILL.
/// `reap` collects the direct child, whose exit would otherwise look like a
/// running process. Once `halted`, SIGKILL comes with no wait. The answer
/// says which signal it took.
#[cfg(unix)]
fn stop_group(pgid: i32, reap: &mut dyn FnMut(), halted: &dyn Fn() -> bool) -> &'static str {
    let mut halt = halted();
    if !halt {
        let deadline = Instant::now() + STOP_GRACE;
        signal_tree(pgid, libc::SIGTERM);
        // A paused process only sees SIGTERM once it runs again.
        signal_tree(pgid, libc::SIGCONT);
        loop {
            reap();
            if live_members(pgid).is_empty() {
                return ENDED_ON_TERM;
            }
            halt = halted();
            if halt || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(POLL);
        }
    }
    kill_group(pgid);
    let deadline = Instant::now() + KILL_SETTLE;
    loop {
        reap();
        if live_members(pgid).is_empty() {
            return if halt { ENDED_BY_HALT } else { ENDED_ON_KILL };
        }
        if Instant::now() >= deadline {
            return NOT_ENDED;
        }
        std::thread::sleep(POLL);
    }
}

/// Result of one hook command. `timed_out` means the process tree was killed.
pub(crate) struct HookProc {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

#[cfg(unix)]
pub(crate) fn run_hook_command(
    cwd: &Path,
    command: &str,
    stdin_bytes: &[u8],
    env: &[(String, String)],
    timeout: Duration,
    source_dir: &Path,
) -> Result<HookProc, String> {
    use std::io::Write;
    use std::process::Stdio;

    let (program, args) = hook_argv(command, source_dir);
    let mut cmd = nyx_core::proc_util::command(&program);
    cmd.args(&args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    start_new_session(&mut cmd);
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("could not start hook: {err}"))?;
    // Feed stdin on its own thread so a hook that never reads it (or fills stdout
    // first) cannot block us before the timeout loop starts.
    if let Some(mut stdin) = child.stdin.take() {
        let input = stdin_bytes.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let pgid = child.id() as i32;
    let mut group = Group {
        pgid,
        armed: pgid > 1,
    };
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || read_pipe(stdout_pipe));
    let err_thread = std::thread::spawn(move || read_pipe(stderr_pipe));
    let started = Instant::now();
    let status = loop {
        if started.elapsed() >= timeout {
            kill_group(group.pgid);
            group.disarm();
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                group.disarm();
                break Some(status.code().unwrap_or(1));
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(err) => {
                kill_group(group.pgid);
                group.disarm();
                let _ = child.wait();
                return Err(format!("could not wait for hook: {err}"));
            }
        }
    };
    let stdout = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&err_thread.join().unwrap_or_default()).into_owned();
    Ok(match status {
        Some(code) => HookProc {
            exit_code: Some(code),
            stdout,
            stderr,
            timed_out: false,
        },
        None => HookProc {
            exit_code: None,
            stdout,
            stderr,
            timed_out: true,
        },
    })
}

#[cfg(unix)]
fn hook_argv(command: &str, source_dir: &Path) -> (std::path::PathBuf, Vec<String>) {
    let meta = command.chars().any(|ch| {
        matches!(
            ch,
            ' ' | '|' | '&' | ';' | '>' | '<' | '$' | '~' | '\n' | '\t'
        )
    });
    if !meta {
        let path = Path::new(command);
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            source_dir.join(path)
        };
        let regular = std::fs::symlink_metadata(&candidate)
            .map(|meta| meta.file_type().is_file())
            .unwrap_or(false);
        if regular {
            return (candidate, Vec::new());
        }
    }
    (
        std::path::PathBuf::from("sh"),
        vec!["-c".into(), command.to_string()],
    )
}

#[cfg(windows)]
pub(crate) fn run_hook_command(
    cwd: &Path,
    command: &str,
    stdin_bytes: &[u8],
    env: &[(String, String)],
    timeout: Duration,
    source_dir: &Path,
) -> Result<HookProc, String> {
    let env = ps_hook_env(env);
    let path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let mut roots: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Programs"));
    }
    let bash = git_bash(&path, &roots).map(|bash| bash.display().to_string());
    let command = ps_hook_command(command, cwd, source_dir, &env, bash.as_deref());
    win::run_hook(cwd, &command, stdin_bytes, &env, timeout)
}

/// Variables the hook runner sets, which hook commands written for a POSIX
/// shell read as `$NAME` or `${NAME}`.
#[cfg(any(windows, test))]
const HOOK_VARS: &[&str] = &[
    "CLAUDE_PROJECT_DIR",
    "CLAUDE_PLUGIN_ROOT",
    "GROK_PLUGIN_ROOT",
    "GROK_HOOK_EVENT",
    "GROK_SESSION_ID",
    "GROK_WORKSPACE_ROOT",
    "GROK_CWD",
    "GROK_TOOL_NAME",
    "GROK_TOOL_INPUT",
];

/// The hook variables that hold a folder.
#[cfg(any(windows, test))]
fn hook_dir_var(name: &str) -> bool {
    matches!(
        name,
        "CLAUDE_PROJECT_DIR"
            | "CLAUDE_PLUGIN_ROOT"
            | "GROK_PLUGIN_ROOT"
            | "GROK_WORKSPACE_ROOT"
            | "GROK_CWD"
    )
}

/// The hook environment on Windows. The folders Claude-style hooks name get
/// forward slashes, which PowerShell and Git Bash both read, even unquoted.
#[cfg(any(windows, test))]
fn ps_hook_env(env: &[(String, String)]) -> Vec<(String, String)> {
    env.iter()
        .map(|(key, value)| {
            let value = if matches!(
                key.as_str(),
                "CLAUDE_PROJECT_DIR" | "CLAUDE_PLUGIN_ROOT" | "GROK_PLUGIN_ROOT"
            ) {
                plain_dir(value).replace('\\', "/")
            } else {
                value.clone()
            };
            (key.clone(), value)
        })
        .collect()
}

/// The hook variable at the start of `text` (just past a `$`) and how many
/// bytes name it.
#[cfg(any(windows, test))]
fn hook_var(text: &str) -> Option<(&'static str, usize)> {
    let (name, len) = match text.strip_prefix('{') {
        Some(rest) => {
            let end = rest.find('}')?;
            (&rest[..end], end + 2)
        }
        None => {
            let end = text
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(text.len());
            (&text[..end], end)
        }
    };
    HOOK_VARS
        .iter()
        .find(|known| **known == name)
        .map(|known| (*known, len))
}

/// One word of a hook command, read the way a POSIX shell reads it.
#[cfg(any(windows, test))]
enum HookPiece {
    Text(String),
    Var(&'static str),
}

/// The pieces of `word`, or `None` when it holds syntax this reader leaves
/// to PowerShell (another variable, a subexpression, an escape, an open
/// quote).
#[cfg(any(windows, test))]
fn hook_pieces(word: &str) -> Option<Vec<HookPiece>> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut quote: Option<char> = None;
    let mut at = 0;
    while let Some(c) = word[at..].chars().next() {
        at += c.len_utf8();
        match (quote, c) {
            (Some('\''), '\'') | (Some('"'), '"') => quote = None,
            (Some('\''), _) => text.push(c),
            (_, '$') => {
                let (name, len) = hook_var(&word[at..])?;
                at += len;
                if !text.is_empty() {
                    pieces.push(HookPiece::Text(std::mem::take(&mut text)));
                }
                pieces.push(HookPiece::Var(name));
            }
            (_, '`') => return None,
            (Some('"'), '\\') if word[at..].starts_with(['"', '$']) => return None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | ')' | '{' | '}' | ',' | '@') => return None,
            _ => text.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !text.is_empty() {
        pieces.push(HookPiece::Text(text));
    }
    Some(pieces)
}

/// `pieces` as one double-quoted PowerShell string.
#[cfg(any(windows, test))]
fn ps_hook_string(pieces: &[HookPiece]) -> String {
    let mut out = String::from("\"");
    for piece in pieces {
        match piece {
            HookPiece::Var(name) => out.push_str(&format!("${{env:{name}}}")),
            HookPiece::Text(text) => {
                for c in text.chars() {
                    if matches!(c, '"' | '$' | '`' | '\u{201c}' | '\u{201d}' | '\u{201e}') {
                        out.push('`');
                    }
                    out.push(c);
                }
            }
        }
    }
    out.push('"');
    out
}

/// `word` with its hook variables in `${env:NAME}` form and nothing else
/// changed, for words [`hook_pieces`] can't read.
#[cfg(any(windows, test))]
fn ps_hook_vars(word: &str) -> String {
    let mut out = String::new();
    let mut quote: Option<char> = None;
    let mut at = 0;
    while let Some(c) = word[at..].chars().next() {
        at += c.len_utf8();
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None | Some('"'), '$') => {
                if let Some((name, len)) = hook_var(&word[at..]) {
                    at += len;
                    out.push_str(&format!("${{env:{name}}}"));
                    continue;
                }
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// Split `command` into words and the separators between them; `true` marks
/// a word.
#[cfg(any(windows, test))]
fn hook_words(command: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for (at, c) in command.char_indices() {
        let word = match quote {
            Some(q) => {
                if q == c {
                    quote = None;
                }
                true
            }
            None => {
                if c == '\'' || c == '"' {
                    quote = Some(c);
                }
                !(c.is_whitespace() || matches!(c, ';' | '|' | '&' | '<' | '>'))
            }
        };
        if word != in_word {
            if at > start {
                out.push((in_word, &command[start..at]));
            }
            start = at;
            in_word = word;
        }
    }
    if start < command.len() {
        out.push((in_word, &command[start..]));
    }
    out
}

/// What runs the script at `path` on Windows when Windows itself can't: a
/// `.sh` file, or a file with no extension that opens with `#!`.
#[cfg(any(windows, test))]
fn hook_interpreter(path: &Path, bash: Option<&str>) -> Option<String> {
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase());
    match ext.as_deref() {
        Some("sh" | "bash") => return bash.map(str::to_string),
        Some(_) => return None,
        None => {}
    }
    use std::io::Read as _;
    let mut head = [0u8; 128];
    let read = std::fs::File::open(path).ok()?.read(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head[..read]);
    let line = head.strip_prefix("#!")?.lines().next()?.to_string();
    let program = line
        .split_whitespace()
        .map(|part| part.rsplit('/').next().unwrap_or(part))
        .find(|part| *part != "env" && !part.starts_with('-'))?;
    match program {
        "sh" | "bash" | "dash" | "zsh" => bash.map(str::to_string),
        "node" => Some("node".into()),
        _ if program.starts_with("python") => Some("python".into()),
        _ => None,
    }
}

/// Git for Windows' `bash.exe`, looked for beside `git.exe` on `path` and in
/// the usual install folders. A `bash.exe` found on PATH itself is skipped:
/// the one in System32 starts WSL, which can't see these variables.
#[cfg(any(windows, test))]
fn git_bash(path: &[PathBuf], roots: &[PathBuf]) -> Option<PathBuf> {
    let beside_git = path
        .iter()
        .filter(|dir| dir.join("git.exe").is_file())
        .flat_map(|dir| dir.ancestors().skip(1).take(2))
        .map(|git| git.join("bin").join("bash.exe"));
    let installed = roots
        .iter()
        .map(|root| root.join("Git").join("bin").join("bash.exe"));
    beside_git.chain(installed).find(|bash| bash.is_file())
}

/// A hook command as PowerShell runs it on Windows. Claude Code hooks are
/// written for a POSIX shell: `$CLAUDE_PROJECT_DIR` and the other hook
/// variables become `${env:…}`, a leading path is called with `&`, and a
/// bare file name is looked up beside the hook file, as on Unix. `bash` runs
/// shell scripts that are invoked directly.
#[cfg(any(windows, test))]
fn ps_hook_command(
    command: &str,
    cwd: &Path,
    source_dir: &Path,
    env: &[(String, String)],
    bash: Option<&str>,
) -> String {
    let call = |pieces: &[HookPiece], path: &Path| {
        let target = ps_hook_string(pieces);
        match hook_interpreter(path, bash) {
            Some(program) => format!("& {} {target}", ps_hook_string(&[HookPiece::Text(program)])),
            None => format!("& {target}"),
        }
    };
    let is_file = |path: &Path| {
        std::fs::symlink_metadata(path)
            .map(|meta| meta.file_type().is_file())
            .unwrap_or(false)
    };
    let bare = !command.is_empty()
        && !command
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '|' | '&' | ';' | '>' | '<' | '$' | '~'));
    if bare {
        let path = source_dir.join(command);
        if is_file(&path) {
            let text = plain_dir(&path.display().to_string());
            return call(&[HookPiece::Text(text)], &path);
        }
    }
    let mut out = String::new();
    let mut first = true;
    let mut called = false;
    for (is_word, word) in hook_words(command) {
        if !is_word {
            if first && word.trim() == "&" {
                called = true;
            } else if word.contains([';', '|', '&', '<', '>', '\n']) {
                first = false;
            }
            out.push_str(word);
            continue;
        }
        let leading = std::mem::take(&mut first);
        if leading && !called && matches!(word, "bash" | "sh") {
            if let Some(bash) = bash {
                out.push_str("& ");
                out.push_str(&ps_hook_string(&[HookPiece::Text(bash.to_string())]));
                continue;
            }
        }
        let Some(pieces) = hook_pieces(word) else {
            out.push_str(&ps_hook_vars(word));
            continue;
        };
        let has_var = pieces.iter().any(|p| matches!(p, HookPiece::Var(_)));
        if leading {
            let value: String = pieces
                .iter()
                .map(|piece| match piece {
                    HookPiece::Text(text) => text.as_str(),
                    HookPiece::Var(name) => env
                        .iter()
                        .find(|(key, _)| key == name)
                        .map_or("", |(_, value)| value.as_str()),
                })
                .collect();
            let path = cwd.join(&value);
            let slashed = value.contains(['/', '\\']);
            let names_dir = pieces
                .iter()
                .any(|p| matches!(p, HookPiece::Var(name) if hook_dir_var(name)));
            let quoted = word.starts_with(['"', '\'']);
            let run = if has_var {
                names_dir || slashed
            } else {
                slashed && path.is_file() && (quoted || hook_interpreter(&path, bash).is_some())
            };
            if run {
                let line = call(&pieces, &path);
                out.push_str(if called {
                    line.strip_prefix("& ").unwrap_or(&line)
                } else {
                    &line
                });
                continue;
            }
        }
        // `"$DIR"/x` is one word to a POSIX shell and two to PowerShell.
        if has_var && word.contains(['"', '\'']) {
            // `-Name:"$DIR"` stays a cmdlet parameter.
            let flag = match pieces.first() {
                Some(HookPiece::Text(text)) if word.starts_with('-') && !word.starts_with("--") => {
                    text.find(':').map(|end| &text[..=end])
                }
                _ => None,
            };
            match (flag, pieces.first()) {
                (Some(flag), Some(HookPiece::Text(text))) => {
                    out.push_str(flag);
                    let rest = text[flag.len()..].to_string();
                    let mut value = vec![HookPiece::Text(rest)];
                    value.extend(pieces.into_iter().skip(1));
                    out.push_str(&ps_hook_string(&value));
                }
                _ => out.push_str(&ps_hook_string(&pieces)),
            }
        } else if has_var {
            out.push_str(&ps_hook_vars(word));
        } else {
            out.push_str(word);
        }
    }
    out
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn run_hook_command(
    _cwd: &Path,
    _command: &str,
    _stdin_bytes: &[u8],
    _env: &[(String, String)],
    _timeout: Duration,
    _source_dir: &Path,
) -> Result<HookProc, String> {
    Err("hooks are not available on this system".into())
}

#[cfg(windows)]
fn spawn_and_wait(
    launch: &Launch<'_>,
    timeout_ms: u64,
    stop: StopChecks<'_>,
    handover: Option<Handover<'_>>,
    live: Live<'_>,
) -> Result<ToolOutput, String> {
    win::run(launch, timeout_ms, stop, handover, live)
}

#[cfg(not(any(unix, windows)))]
fn spawn_and_wait(
    _launch: &Launch<'_>,
    _timeout_ms: u64,
    _stop: StopChecks<'_>,
    _handover: Option<Handover<'_>>,
    _live: Live<'_>,
) -> Result<ToolOutput, String> {
    Err("shell is not available on this system".into())
}

/// The working folder a child process starts in, without the `\\?\` verbatim
/// prefix `canonicalize` adds on Windows. Windows PowerShell treats a
/// verbatim current folder as a provider path it can't resolve, so relative
/// paths (`Set-Content inside.txt`) fail with "object does not exist".
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn plain_dir(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => path.to_string(),
    }
}

/// Opens every agent and hook script: UTF-8 in and out, so text that
/// isn't ASCII survives the pipes (Windows PowerShell 5.1 otherwise uses
/// the console's OEM code page and the output decodes as `?`), and no
/// progress records, which reach a piped stderr as CLIXML noise. Plain
/// .NET calls, so no module loads for it. On a line of its own, so an
/// error shows the command's whole line and the right column. Each
/// switch is tried on its own, so one that fails leaves the others.
#[cfg(any(windows, test))]
const PS_PRELUDE: &str = "$GrokHubUtf8 = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = $GrokHubUtf8; $PSDefaultParameterValues['Out-File:Encoding'] = 'utf8'; $ProgressPreference = 'SilentlyContinue'; try { [Console]::OutputEncoding = $GrokHubUtf8 } catch {}; try { [Console]::InputEncoding = $GrokHubUtf8 } catch {}\n";

/// Runs after the prelude, before the command: nothing the agent types can
/// make Windows show its "Select an app to open" chooser. Running or opening
/// a file with no extension, or with one no program is registered for
/// (`.\check_test`, `& path`, `Invoke-Item`/`ii`, `Start-Process`/`start`/
/// `saps`, piped items too), fails with a plain line the model can act on;
/// `.exe`, `.com`, `.bat`, `.cmd`, `.ps1`, PATH programs and files with a
/// program run as before. The program check reads the same registry places as
/// `nyx_core::open_guard::has_program`. Native programs go through
/// `PostCommandLookupAction`; the two cmdlets get proxies built from their own
/// metadata, so every parameter still binds. `-ErrorAction Ignore` and the
/// closing `$Error.Clear()` leave no error record for the exit epilogue.
#[cfg(any(windows, test))]
const PS_OPEN_GUARD: &str = r##"function GrokHubHasProgram([string]$x) { $x = $x.ToLowerInvariant(); if ($x -in '.exe','.com','.bat','.cmd','.ps1') { return $true }; if (-not $x -or $x -eq '.') { return $false }; $k = Get-Item -LiteralPath "Registry::HKEY_CLASSES_ROOT\$x" -ErrorAction Ignore; if ($k -and ($k.GetValue('') -or $k.GetValue('PerceivedType') -or (@($k.GetSubKeyNames()) -match '^(OpenWithProgids|shell)$'))) { return $true }; Test-Path -LiteralPath "Registry::HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\$x\UserChoice" }
function GrokHubNoProgram($Paths) { foreach ($p in @($Paths)) { if ($null -eq $p -or "$p" -eq '') { continue }; $f = @(Get-Item -LiteralPath "$p" -Force -ErrorAction Ignore); if (-not $f) { $f = @(Get-Item -Path "$p" -Force -ErrorAction Ignore) }; foreach ($i in $f) { if ($i -is [IO.FileInfo] -and -not (GrokHubHasProgram $i.Extension)) { throw "'$($i.Name)' is a file with no program to open it; read it with Get-Content or delete it instead." } } } }
foreach ($GrokHubC in 'Invoke-Item', 'Start-Process') { try { $GrokHubB = [System.Management.Automation.ProxyCommand]::Create([System.Management.Automation.CommandMetadata]::new((Get-Command "Microsoft.PowerShell.Management\$GrokHubC" -CommandType Cmdlet))); $GrokHubB = [regex]::Replace($GrokHubB, '(?m)^(begin|process)\r?\n\{', "`$0`n    GrokHubNoProgram @(`$PSBoundParameters['FilePath'], `$PSBoundParameters['Path'], `$PSBoundParameters['LiteralPath'])"); Set-Item -LiteralPath "function:global:$GrokHubC" -Value ([scriptblock]::Create($GrokHubB)) } catch {} }
$ExecutionContext.InvokeCommand.PostCommandLookupAction = { param($n, $e) if ($e.Command -is [System.Management.Automation.ApplicationInfo] -and -not (GrokHubHasProgram ([IO.Path]::GetExtension($e.Command.Path)))) { $m = "'$([IO.Path]::GetFileName($e.Command.Path))' is a file with no program to open it; read it with Get-Content or delete it instead."; $e.CommandScriptBlock = [scriptblock]::Create("throw '$($m.Replace("'", "''"))'") } }; $Error.Clear()
"##;

/// Closes every agent and hook script so the process exit code is the exit
/// code of the last command the agent wrote, as in bash. Windows PowerShell
/// 5.1 otherwise ends a `-EncodedCommand` run with 1 whenever `$?` is false,
/// and wraps each stderr line of `native 2>&1` (cargo's progress, say) as an
/// error record that turns `$?` false although the program exited 0.
///
/// - `$?` true: the last statement worked, so 0. A `$LASTEXITCODE` left by an
///   earlier program never leaks into a later cmdlet.
/// - `$?` false and the last program's code is not 0: that code.
/// - `$?` false, a program ran and exited 0, and the newest error record is
///   absent or came from a program's stderr: 0. Only stderr text failed `$?`.
/// - Anything else (a failed cmdlet, `Write-Error`, no program run): 1.
///
/// An `exit N` in the command ends the process before this runs.
#[cfg(any(windows, test))]
const PS_EXIT_EPILOGUE: &str = "$GrokHubOk = $?; $GrokHubCode = $global:LASTEXITCODE; $GrokHubErr = if ($Error.Count -gt 0) { $Error[0] } else { $null }\nif ($GrokHubOk) { exit 0 }\nif ($GrokHubCode -is [int] -and $GrokHubCode -ne 0) { exit $GrokHubCode }\nif ($GrokHubCode -is [int] -and ($null -eq $GrokHubErr -or \"$($GrokHubErr.FullyQualifiedErrorId)\" -like 'NativeCommandError*')) { exit 0 }\nexit 1\n";

/// `command` followed by the exit-code epilogue, on a line of its own so a
/// trailing `#` comment cannot swallow it. After [`format_ps_objects`]
/// wrapped it, the epilogue reads the `$?` saved inside the block.
#[cfg(any(windows, test))]
fn with_exit_epilogue(command: &str) -> String {
    if command.starts_with(PS_WRAP_OPEN) && command.ends_with(PS_WRAP_CLOSE) {
        let epilogue =
            PS_EXIT_EPILOGUE.replacen("$GrokHubOk = $?;", "$GrokHubOk = $global:GrokHubInner;", 1);
        return format!("{command}\n{epilogue}");
    }
    format!("{command}\n{PS_EXIT_EPILOGUE}")
}

/// Opens and closes a wrapped command. `$?` is saved inside the block,
/// because after it `$?` only says `Out-String` worked; it stays true when a
/// `return` skips the save. `-Stream` lets output out as it comes, so an
/// `exit` or a timeout keeps what was printed before.
#[cfg(any(windows, test))]
const PS_WRAP_OPEN: &str = "$global:GrokHubInner = $true; & { ";
#[cfg(any(windows, test))]
const PS_WRAP_CLOSE: &str = "\n$global:GrokHubInner = $?\n} | Out-String -Width 4096 -Stream";

/// True when `command` already formats objects to text (or JSON/CSV).
#[cfg(any(windows, test))]
fn ps_already_formats(lower: &str) -> bool {
    lower.contains("out-string")
        || lower.contains("format-table")
        || lower.contains("format-list")
        || lower.contains("format-wide")
        || lower.contains("format-custom")
        || lower.contains("convertto-json")
        || lower.contains("convertto-csv")
}

/// True when `command` looks like a PowerShell object pipeline that would
/// otherwise capture as empty text under redirected stdout.
#[cfg(any(windows, test))]
fn ps_object_pipeline(lower: &str) -> bool {
    lower.contains("select-object")
        || lower.contains("where-object")
        || lower.contains("group-object")
        || lower.contains("sort-object")
        || lower.contains("measure-object")
        || lower.contains("foreach-object")
        || lower.contains(" get-childitem")
        || lower.starts_with("get-childitem")
        || lower.contains(" get-item")
        || lower.starts_with("get-item")
        || lower.contains(" get-process")
        || lower.starts_with("get-process")
        || lower.contains(" get-service")
        || lower.starts_with("get-service")
        || lower.contains(" get-content")
        || lower.starts_with("get-content")
}

/// Render PowerShell object pipelines (e.g. `Select-Object FullName`) as
/// text before capture, so a successful listing is never an empty `exit 0`.
/// Native commands (`cargo test`, `npm.cmd`, …) stay untouched.
#[cfg(any(windows, test))]
fn format_ps_objects(command: &str) -> String {
    let lower = command.to_ascii_lowercase();
    if ps_already_formats(&lower) || !ps_object_pipeline(&lower) {
        return command.to_string();
    }
    format!("{PS_WRAP_OPEN}{command}{PS_WRAP_CLOSE}")
}

/// The whole script PowerShell runs for `command`: the prelude, the open
/// guard, the command (with object formatting), then the epilogue.
#[cfg(any(windows, test))]
fn ps_script(command: &str) -> String {
    let body = format_ps_objects(command);
    format!("{PS_PRELUDE}{PS_OPEN_GUARD}{}", with_exit_epilogue(&body))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tool_typed_into_the_shell_is_turned_back() {
        for typed in [
            "web_search \"aqir research tokens\"",
            "  web_fetch https://example.com",
            "FOO=1 report_findings '{}'",
        ] {
            let why = super::names_a_tool(typed).unwrap_or_default();
            assert!(
                why.contains("is a tool you call directly"),
                "{typed}: {why}"
            );
        }
        for real in ["ls -la", "cargo test web_search", "echo web_fetch", ""] {
            assert_eq!(super::names_a_tool(real), None, "{real}");
        }
    }

    #[test]
    fn a_tool_anywhere_in_the_command_is_turned_back() {
        for typed in [
            "web_search(\"best ssd 2026\")",
            "web_search: best ssd",
            "cd notes && web_search best ssd",
            "bash -c \"web_search best ssd\"",
            "sh -lc 'todo_write {}'",
            "echo hi | web_search",
            "; web_search best ssd",
            "ls\nsearch_replace a b",
            "true || \"web_fetch\" https://example.com",
            "$(web_search best ssd)",
        ] {
            let why = super::names_a_tool(typed).unwrap_or_default();
            assert!(
                why.contains("is a tool you call directly"),
                "{typed}: {why}"
            );
        }
        // A real program whose name only contains a tool's name still runs.
        for real in [
            "./web_search.sh best ssd",
            "web_search.sh best ssd",
            "my_web_search best ssd",
            "web_searcher best ssd",
            "/usr/local/bin/web_search_cli q",
            "grep -rn web_search src && echo done",
            "git log --grep=\"web_search\"",
            "bash -c \"echo web_search\"",
            "cargo test web_search | tail -5",
        ] {
            assert_eq!(super::names_a_tool(real), None, "{real}");
        }
    }

    #[test]
    fn a_lone_lookup_typed_into_the_shell_becomes_the_tool_call() {
        let search = |q: &str| Some(("web_search", serde_json::json!({ "query": q })));
        for (typed, want) in [
            ("web_search \"best ssd 2026\"", search("best ssd 2026")),
            ("web_search best ssd 2026", search("best ssd 2026")),
            ("web_search(\"best ssd\")", search("best ssd")),
            ("web_search(query=\"best ssd\")", search("best ssd")),
            ("web_search: best ssd", search("best ssd")),
            ("web_search --query 'best ssd'", search("best ssd")),
            ("web_search '{\"query\": \"best ssd\"}'", search("best ssd")),
            ("bash -c \"web_search 'best ssd'\"", search("best ssd")),
            ("  web_search what is rust?  ", search("what is rust?")),
            (
                "web_fetch https://example.com/a?b=1",
                Some((
                    "web_fetch",
                    serde_json::json!({ "url": "https://example.com/a?b=1" }),
                )),
            ),
        ] {
            assert_eq!(super::lookup_in_shell(typed), want, "{typed}");
        }
        // Anything more than the one lookup, or an argument that would need a
        // shell to read, is turned back instead.
        for typed in [
            "cd notes && web_search best ssd",
            "web_search best ssd | head -3",
            "web_search $(cat query.txt)",
            "web_search \"$HOME\"",
            "web_search best ssd > hits.txt",
            "web_search `whoami`",
            "web_search",
            "web_search \"\"",
            "web_fetch example.com",
            "web_fetch file:///etc/passwd",
            "web_fetch https://a.example https://b.example",
            "todo_write '{}'",
            "search_replace a b",
            "./web_search.sh best ssd",
            "ls -la",
        ] {
            assert_eq!(super::lookup_in_shell(typed), None, "{typed}");
        }
    }

    #[test]
    fn a_child_starts_in_a_plain_folder_not_a_verbatim_one() {
        assert_eq!(super::plain_dir(r"\\?\C:\Users\me\ws"), r"C:\Users\me\ws");
        assert_eq!(
            super::plain_dir(r"\\?\UNC\server\share\ws"),
            r"\\server\share\ws"
        );
        assert_eq!(super::plain_dir(r"C:\Users\me\ws"), r"C:\Users\me\ws");
        assert_eq!(super::plain_dir("/home/user/ws"), "/home/user/ws");
        // A verbatim device path has no plain form, so it stays as it is.
        assert_eq!(super::plain_dir(r"\\?\Volume{x}\ws"), r"\\?\Volume{x}\ws");
    }

    #[cfg(any(unix, windows))]
    use super::run;
    use serde_json::json;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    #[cfg(any(unix, windows))]
    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-sh-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn commands_that_call_the_sudo_helper_never_run() {
        let dir = scratch("askpass");
        let out = run(
            &dir,
            &json!({"command": "sudo -u \"$USER\" \"$SUDO_ASKPASS\""}),
            &|| false,
        );
        assert!(out.failed);
        assert_eq!(out.text, *crate::sudo_pass::HELPER_REFUSAL);
        assert_eq!(
            super::spawn_background(&super::Launch::new(
                &dir,
                "echo \"$SUDO_ASKPASS\"",
                &json!({})
            ))
            .err()
            .as_deref(),
            Some(*crate::sudo_pass::HELPER_REFUSAL)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeout_is_clamped() {
        assert_eq!(super::timeout_ms(&json!({})), 120_000);
        assert_eq!(super::timeout_ms(&json!({"timeout": 0})), 120_000);
        assert_eq!(super::timeout_ms(&json!({"timeout": 200})), 200);
        assert_eq!(super::timeout_ms(&json!({"timeout": 900_000})), 300_000);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_left_holding_the_output_does_not_hang_the_command() {
        let dir = scratch("escaped");
        // setsid leaves the process group, so the group kill misses it, and it
        // keeps the stdout pipe open after bash exits.
        let started = Instant::now();
        let out = run(
            &dir,
            &json!({"command": "setsid sleep 30 & echo started"}),
            &|| false,
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(out.text.contains("exit 0"), "{}", out.text);
        assert!(out.text.contains("started"), "{}", out.text);
        assert!(
            out.text.contains("still holds this command's output"),
            "{}",
            out.text
        );
    }

    #[cfg(unix)]
    #[test]
    fn stop_ends_the_wait_on_a_process_left_holding_the_output() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let dir = scratch("escaped-stop");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            flag.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        let out = run(
            &dir,
            &json!({"command": "setsid sleep 30 & sleep 20"}),
            &|| stop.load(Ordering::SeqCst),
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(out.text.starts_with("killed"), "{}", out.text);
    }

    #[test]
    fn the_powershell_script_for_cargo_test_is_the_prelude_the_command_and_the_exit_epilogue() {
        let expected =
            "$GrokHubUtf8 = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = $GrokHubUtf8; $PSDefaultParameterValues['Out-File:Encoding'] = 'utf8'; $ProgressPreference = 'SilentlyContinue'; try { [Console]::OutputEncoding = $GrokHubUtf8 } catch {}; try { [Console]::InputEncoding = $GrokHubUtf8 } catch {}\n";
        let epilogue = concat!(
            "cargo test\n",
            "$GrokHubOk = $?; $GrokHubCode = $global:LASTEXITCODE; $GrokHubErr = if ($Error.Count -gt 0) { $Error[0] } else { $null }\n",
            "if ($GrokHubOk) { exit 0 }\n",
            "if ($GrokHubCode -is [int] -and $GrokHubCode -ne 0) { exit $GrokHubCode }\n",
            "if ($GrokHubCode -is [int] -and ($null -eq $GrokHubErr -or \"$($GrokHubErr.FullyQualifiedErrorId)\" -like 'NativeCommandError*')) { exit 0 }\n",
            "exit 1\n",
        );
        assert_eq!(
            super::ps_script("cargo test"),
            format!("{expected}{}{epilogue}", super::PS_OPEN_GUARD)
        );
    }

    #[test]
    fn the_open_guard_covers_every_route_to_the_os_opener_and_says_what_to_do() {
        let guard = super::PS_OPEN_GUARD;
        assert_eq!(guard.lines().count(), 4, "{guard}");
        assert!(guard.ends_with("; $Error.Clear()\n"), "{guard}");
        for part in [
            "$ExecutionContext.InvokeCommand.PostCommandLookupAction = {",
            "[System.Management.Automation.ApplicationInfo]",
            "foreach ($GrokHubC in 'Invoke-Item', 'Start-Process')",
            "Microsoft.PowerShell.Management\\$GrokHubC",
            "$PSBoundParameters['FilePath'], `$PSBoundParameters['Path'], `$PSBoundParameters['LiteralPath']",
            "if ($x -in '.exe','.com','.bat','.cmd','.ps1') { return $true }",
            "Registry::HKEY_CLASSES_ROOT\\$x",
            "Explorer\\FileExts\\$x\\UserChoice",
            "is a file with no program to open it; read it with Get-Content or delete it instead.",
        ] {
            assert!(guard.contains(part), "missing {part}");
        }
        assert!(
            !guard.contains("SilentlyContinue"),
            "errors must not reach $Error"
        );
        // The same words as the shared check project chat and the app use.
        assert_eq!(
            nyx_core::open_guard::no_program_message("check_test"),
            "'check_test' is a file with no program to open it; read it with Get-Content or delete it instead."
        );
    }

    /// The guard really runs in the agent's PowerShell. With its program
    /// check forced to "none" a harmless real program (`where.exe`) stands
    /// in for an unassociated file, so a broken guard just runs where.exe
    /// and never shows the Windows chooser. Reads and deletes still work.
    #[cfg(windows)]
    #[test]
    fn windows_the_open_guard_refuses_before_the_os_is_asked() {
        let dir = scratch("open-guard");
        std::fs::write(dir.join("check_test"), b"").unwrap();
        let refused = run(
            &dir,
            &json!({"command": "function global:GrokHubHasProgram { $false }; where.exe /?"}),
            &|| false,
        );
        assert!(refused.failed, "{}", refused.text);
        assert!(refused.text.starts_with("exit 1"), "{}", refused.text);
        assert!(
            refused.text.contains("'where.exe' is a file with no program to open it; read it with Get-Content or delete it instead."),
            "{}",
            refused.text
        );
        let started = run(
            &dir,
            &json!({"command": "function global:GrokHubHasProgram { $false }; Start-Process -FilePath \"$env:SystemRoot\\System32\\where.exe\" -WindowStyle Hidden"}),
            &|| false,
        );
        assert!(
            started
                .text
                .contains("'where.exe' is a file with no program to open it"),
            "{}",
            started.text
        );
        let checks = run(
            &dir,
            &json!({"command": "\"$(GrokHubHasProgram '') $(GrokHubHasProgram '.gh-no-such-ext-7f3a') $(GrokHubHasProgram '.txt') $(GrokHubHasProgram '.exe') $((Get-Command .\\check_test).CommandType)\""}),
            &|| false,
        );
        assert_eq!(
            checks.text.trim_end().replace("\r\n", "\n"),
            "exit 0\nFalse False True True Application",
            "{}",
            checks.text
        );
        let kept = run(
            &dir,
            &json!({"command": "Get-Content check_test; Remove-Item check_test; Test-Path check_test; cmd /c \"exit 0\""}),
            &|| false,
        );
        assert_eq!(
            kept.text.trim_end().replace("\r\n", "\n"),
            "exit 0\nFalse",
            "{}",
            kept.text
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_command_ending_in_a_comment_keeps_the_epilogue_on_its_own_line() {
        let script = super::with_exit_epilogue("cargo test # all of it");
        assert_eq!(
            script.lines().next(),
            Some("cargo test # all of it"),
            "{script}"
        );
        assert_eq!(
            script.lines().nth(1),
            Some("$GrokHubOk = $?; $GrokHubCode = $global:LASTEXITCODE; $GrokHubErr = if ($Error.Count -gt 0) { $Error[0] } else { $null }"),
            "{script}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_bash_command_that_exits_4_still_reports_4() {
        let dir = scratch("bash-exit-4");
        let out = run(&dir, &json!({"command": "bash -c \"exit 4\""}), &|| false);
        assert!(out.failed, "{}", out.text);
        assert!(out.text.starts_with("exit 4"), "{}", out.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The first line of a shell result, `exit N`, for a command run through
    /// the real tool on Windows PowerShell.
    #[cfg(windows)]
    fn windows_exit_line(tag: &str, command: &str) -> String {
        let dir = scratch(tag);
        let out = run(&dir, &json!({"command": command}), &|| false);
        let _ = std::fs::remove_dir_all(dir);
        out.text.lines().next().unwrap_or_default().to_string()
    }

    #[cfg(windows)]
    #[test]
    fn windows_powershell_exit_codes_are_those_of_the_last_command() {
        for (command, line) in [
            (r#"cmd /c "exit 0""#, "exit 0"),
            (r#"cmd /c "echo err 1>&2 & exit 0""#, "exit 0"),
            (r#"cmd /c "echo err 1>&2 & exit 0" 2>&1"#, "exit 0"),
            (
                r#"cmd /c "echo err 1>&2 & exit 0" 2>&1 | Select-Object -Last 1"#,
                "exit 0",
            ),
            (r#"cmd /c "exit 3""#, "exit 3"),
            (r#"cmd /c "exit 3" | Select-Object -Last 1"#, "exit 3"),
            (r"Get-Item C:\nope-nyx-missing", "exit 1"),
            (r"Get-Item C:\ | Select-Object Name", "exit 0"),
            (r#"cmd /c "exit 3"; Get-Date"#, "exit 0"),
            ("Write-Error boom", "exit 1"),
            ("exit 7", "exit 7"),
        ] {
            assert_eq!(windows_exit_line("exit-codes", command), line, "{command}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_wrapped_commands_keep_output_from_before_an_exit_or_timeout() {
        let dir = scratch("wrapped-early");
        let out = run(
            &dir,
            &json!({"command": "'early' | ForEach-Object { $_ }; exit 7"}),
            &|| false,
        );
        assert!(out.text.starts_with("exit 7"), "{}", out.text);
        assert!(out.text.contains("early"), "{}", out.text);
        let out = run(
            &dir,
            &json!({"command": "'early' | ForEach-Object { $_ }; Start-Sleep 60", "timeout": 8000}),
            &|| false,
        );
        assert!(out.text.contains("timed out after 8000ms"), "{}", out.text);
        assert!(out.text.contains("early"), "{}", out.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Runs `command` wrapped as on Windows in `pwsh`, where one is
    /// installed off Windows: exit code, stdout and stderr. The open guard
    /// reads the Windows registry, so it is left out.
    #[cfg(unix)]
    fn pwsh(
        command: &str,
        cwd: &std::path::Path,
        env: &[(String, String)],
    ) -> Option<(i32, String, String)> {
        use base64::Engine as _;
        let body = super::with_exit_epilogue(&super::format_ps_objects(command));
        let bytes: Vec<u8> = format!("{}{body}", super::PS_PRELUDE)
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let out = nyx_core::proc_util::command("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
            .current_dir(cwd)
            .envs(env.iter().map(|(key, value)| (key, value)))
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        Some((
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }

    #[cfg(unix)]
    #[test]
    fn rewritten_hooks_run_their_script_in_powershell() {
        let dir = scratch("ps hook run");
        let hooks = dir.join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(
            hooks.join("check.sh"),
            "printf 'hooked-%s' \"$1\" >&2\nexit 2\n",
        )
        .unwrap();
        let env = vec![("CLAUDE_PROJECT_DIR".to_string(), dir.display().to_string())];
        if pwsh("exit 0", &dir, &env).is_none() {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        for (command, message) in [
            ("$CLAUDE_PROJECT_DIR/hooks/check.sh a", "hooked-a"),
            (r#""$CLAUDE_PROJECT_DIR"/hooks/check.sh b"#, "hooked-b"),
            (
                r#"bash "${CLAUDE_PROJECT_DIR}/hooks/check.sh" c"#,
                "hooked-c",
            ),
            ("check.sh", "hooked-"),
        ] {
            let script = super::ps_hook_command(command, &dir, &hooks, &env, Some("/bin/sh"));
            let (code, _, err) = pwsh(&script, &dir, &env).unwrap();
            assert_eq!((code, err.as_str()), (2, message), "{command}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn wrapped_powershell_commands_keep_their_exit_code_and_early_output() {
        let cwd = std::env::temp_dir();
        let pwsh = |command: &str| pwsh(command, &cwd, &[]).map(|(code, out, _)| (code, out));
        if pwsh("exit 0").is_none() {
            return;
        }
        for (command, code, text) in [
            (r#"sh -c "exit 3" | Select-Object -Last 1"#, 3, ""),
            ("Get-Item /nope-nyx-missing", 1, ""),
            ("Get-Content /nope-nyx-missing", 1, ""),
            (
                r#"sh -c "printf err >&2" 2>&1 | Select-Object -Last 1"#,
                0,
                "err",
            ),
            (r#"sh -c "exit 3"; 'ok' | ForEach-Object { $_ }"#, 0, "ok"),
            ("'early' | ForEach-Object { $_ }; exit 7 # done", 7, "early"),
            ("'early' | ForEach-Object { $_ }; return", 0, "early"),
        ] {
            assert_eq!(pwsh(command), Some((code, text.to_string())), "{command}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_tool_result_shows_exit_3_for_a_failing_command_and_exit_0_for_a_passing_one() {
        let dir = scratch("exit-result");
        let bad = run(&dir, &json!({"command": r#"cmd /c "exit 3""#}), &|| false);
        assert!(bad.failed, "{}", bad.text);
        assert!(bad.text.starts_with("exit 3"), "{}", bad.text);
        let good = run(&dir, &json!({"command": r#"cmd /c "exit 0""#}), &|| false);
        assert!(!good.failed, "{}", good.text);
        assert!(good.text.starts_with("exit 0"), "{}", good.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_long_command_keeps_the_exit_code() {
        let filler = "a".repeat(14_000);
        let command = format!("$x = '{filler}'; cmd /c \"exit 5\"");
        assert_eq!(windows_exit_line("exit-long", &command), "exit 5");
    }

    /// A command writes to a Downloads folder outside the workspace: nothing
    /// fences it in. The home is this test's own, never the real one.
    #[cfg(windows)]
    #[test]
    fn windows_a_command_writes_to_the_downloads_folder() {
        let dir = scratch("downloads-write");
        let home = scratch("downloads-write-home");
        let downloads = home.join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let name = format!("nyx-shell-write-{}.txt", std::process::id());
        let target = downloads.join(&name);
        let args = json!({
            "command": format!("Set-Content -LiteralPath '{}' -Value 'nyx-wrote-this'", target.display())
        });
        let out = run(&dir, &args, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap().trim(),
            "nyx-wrote-this"
        );
        let _ = std::fs::remove_dir_all(home);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A command writes outside its workspace: nothing fences it in.
    #[cfg(unix)]
    #[test]
    fn a_command_writes_outside_its_workspace() {
        let dir = scratch("outside-write");
        let elsewhere = scratch("outside-write-target");
        let target = elsewhere.join("out.txt");
        let args = json!({
            "command": format!("echo nyx-wrote-this > '{}'", target.display())
        });
        let out = run(&dir, &args, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&target).unwrap().trim(),
            "nyx-wrote-this"
        );
        let _ = std::fs::remove_dir_all(elsewhere);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_a_pty_command_sees_a_console_streams_and_ends_on_stop() {
        let dir = scratch("win-pty");
        let seen = std::cell::RefCell::new(String::new());
        let live = |chunk: super::LiveChunk| seen.borrow_mut().push_str(&chunk.text);
        let tty = "Write-Output \"redirected=$([Console]::IsOutputRedirected)\"";
        let args = json!({"command": tty, "pty": true, "timeout": 60000});
        let out =
            super::run_adoptable(&dir, None, &args, (&|| false, &|| false), None, Some(&live));
        assert!(out.text.starts_with("exit 0\n"), "{}", out.text);
        assert!(out.text.contains("redirected=False"), "{}", out.text);
        let plain = run(&dir, &json!({"command": tty, "timeout": 60000}), &|| false);
        assert_eq!(plain.text, "exit 0\nredirected=True");

        seen.borrow_mut().clear();
        let args = json!({
            "command": "Write-Output started; Start-Sleep -Seconds 60",
            "pty": true,
            "timeout": 60000,
        });
        let begun = std::time::Instant::now();
        let stop = || seen.borrow().contains("started");
        let out = super::run_adoptable(&dir, None, &args, (&stop, &|| false), None, Some(&live));
        assert!(out.text.starts_with("killed\n"), "{}", out.text);
        assert!(out.text.contains("Ctrl+C"), "{}", out.text);
        assert!(begun.elapsed() < std::time::Duration::from_secs(40));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_a_background_pty_task_ends_and_keeps_its_output() {
        let dir = scratch("win-pty-bg");
        let hub = crate::tasks::TaskHub::new("win-pty-bg");
        let args = json!({"command": "Write-Output hello", "pty": true});
        let launch = super::Launch::new(&dir, "Write-Output hello", &args);
        let id = hub.spawn_for(&dir, &launch, None).unwrap();
        let read = hub.read_output(&id, 60_000).unwrap();
        assert!(read.contains("exit_code: 0"), "{read}");
        assert!(read.contains("hello"), "{read}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_working_directory_is_where_the_command_runs() {
        let dir = scratch("win-cwd");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let args = json!({"command": "(Get-Location).Path", "working_directory": "sub"});
        let out = run(&dir, &args, &|| false);
        assert!(out.text.trim_end().ends_with("\\sub"), "{}", out.text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn output_reaches_the_chat_before_the_command_ends() {
        let dir = scratch("live");
        // The command only ends once the test saw its first line.
        let chunks = std::cell::RefCell::new(Vec::new());
        let live = |chunk: super::LiveChunk| {
            chunks.borrow_mut().push(chunk.text);
            std::fs::write(dir.join("seen"), "").unwrap();
        };
        let out = super::run_adoptable(
            &dir,
            None,
            &json!({"command": "echo first; until [ -e seen ]; do sleep 0.02; done; echo second", "timeout": 10000}),
            (&|| false, &|| false),
            None,
            Some(&live),
        );
        assert_eq!(out.text, "exit 0\nfirst\nsecond");
        let chunks = chunks.into_inner();
        assert_eq!(chunks.first().map(String::as_str), Some("first\n"));
        assert_eq!(chunks.concat(), "first\nsecond\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_pty_command_sees_a_terminal_and_a_plain_one_does_not() {
        let dir = scratch("pty");
        let command = "test -t 0 && test -t 1 && test -t 2 && echo terminal; stty size; printf '10%%\\r\\033[32m100%%\\033[0m\\n'; (: </dev/tty) && echo controlling";
        let out = run(&dir, &json!({"command": command, "pty": true}), &|| false);
        assert_eq!(out.text, "exit 0\nterminal\n40 120\n100%\ncontrolling");
        let plain = run(
            &dir,
            &json!({"command": "test -t 1 && echo terminal"}),
            &|| false,
        );
        assert_eq!(plain.text, "exit 1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_pty_command_streams_and_its_whole_tree_ends_on_stop() {
        let dir = scratch("pty-stop");
        let seen = std::cell::RefCell::new(String::new());
        let live = |chunk: super::LiveChunk| seen.borrow_mut().push_str(&chunk.text);
        // `bash -i` gives its job a process group of its own.
        let out = super::run_adoptable(
            &dir,
            None,
            &json!({"command": "bash --norc -ic 'sleep 60 & echo \"pid $! $$\"; wait'", "pty": true, "timeout": 20000}),
            (
                &|| seen.borrow().contains('\n') && seen.borrow().contains("pid "),
                &|| false,
            ),
            None,
            Some(&live),
        );
        assert!(out.failed);
        assert!(out.text.starts_with("killed\n"), "{}", out.text);
        let seen = seen.into_inner();
        let pids = seen.split("pid ").nth(1).unwrap().split_whitespace();
        let pids: Vec<i32> = pids.take(2).map(|pid| pid.parse().unwrap()).collect();
        for pid in pids {
            let deadline = Instant::now() + Duration::from_secs(5);
            while process_alive(pid) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!process_alive(pid), "{pid} still alive: {seen}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_stop_asks_first_and_forces_after_two_seconds() {
        let dir = scratch("stop");
        let stop_when = |file: &'static str| {
            let file = dir.join(file);
            move || file.exists()
        };
        let started = Instant::now();
        let tidy = run(
            &dir,
            &json!({"command": "trap 'echo tidied; exit 0' TERM; touch a; while :; do sleep 0.05; done"}),
            &stop_when("a"),
        );
        assert!(tidy.text.starts_with("killed\ntidied\n"), "{}", tidy.text);
        assert!(
            tidy.text.ends_with("\n(stopped with SIGTERM)"),
            "{}",
            tidy.text
        );
        assert!(started.elapsed() < Duration::from_secs(2));

        let started = Instant::now();
        let deaf = run(
            &dir,
            &json!({"command": "trap '' TERM; echo $$ > b; while :; do sleep 0.05; done"}),
            &stop_when("b"),
        );
        let took = started.elapsed();
        assert_eq!(
            deaf.text,
            "killed\n(still running 2 seconds after SIGTERM, so it was ended with SIGKILL)"
        );
        assert!(took >= Duration::from_secs(2), "{took:?}");
        assert!(took < Duration::from_secs(5), "{took:?}");
        let pid = std::fs::read_to_string(dir.join("b")).unwrap();
        assert!(!process_alive(pid.trim().parse().unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Halt ends a command that ignores SIGTERM with no wait, also when it
    /// comes while an ordinary stop still waits.
    #[cfg(unix)]
    #[test]
    fn a_halt_ends_a_command_at_once() {
        for halt_after in [Duration::ZERO, Duration::from_millis(300)] {
            let dir = scratch("halt");
            let ready = dir.join("pid");
            let stopped = std::cell::Cell::new(None);
            let stop = || {
                let written = std::fs::read_to_string(&ready).is_ok_and(|pid| pid.ends_with('\n'));
                if written && stopped.get().is_none() {
                    stopped.set(Some(Instant::now()));
                }
                written
            };
            let halted = || {
                stopped
                    .get()
                    .is_some_and(|at: Instant| at.elapsed() >= halt_after)
            };
            let out = super::run_adoptable(
                &dir,
                None,
                &json!({"command": "trap '' TERM; echo $$ > pid; while :; do sleep 0.05; done"}),
                (&stop, &halted),
                None,
                None,
            );
            let took = stopped.get().unwrap().elapsed();
            assert_eq!(out.text, "killed\n(ended at once by Halt)");
            assert!(took < Duration::from_millis(1500), "{took:?}");
            let pid = std::fs::read_to_string(&ready).unwrap();
            assert!(!process_alive(pid.trim().parse().unwrap()));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_timeout_waits_for_a_child_that_ignores_sigterm_then_forces_it() {
        let dir = scratch("stop-timeout");
        // Bash itself ends on SIGTERM; the child it started does not.
        let out = run(
            &dir,
            &json!({"command": "(trap '' TERM; while :; do sleep 0.05; done) & wait", "timeout": 300}),
            &|| false,
        );
        assert_eq!(
            out.text,
            "[timeout] Raise the timeout or split the command.\ntimed out after 300ms\n(still running 2 seconds after SIGTERM, so it was ended with SIGKILL)"
        );
        assert_eq!(out.error_kind, Some(super::super::ToolErrorKind::Timeout));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn working_directory_is_where_the_command_runs() {
        let dir = scratch("cwd");
        std::fs::create_dir_all(dir.join("in side")).unwrap();
        std::fs::write(dir.join("file"), "").unwrap();
        let other = scratch("cwd-other");
        let pwd = |at: &str| {
            run(
                &dir,
                &json!({"command": "pwd", "working_directory": at}),
                &|| false,
            )
        };
        let shown =
            |path: &std::path::Path| format!("exit 0\n{}", path.canonicalize().unwrap().display());
        assert_eq!(pwd("in side").text, shown(&dir.join("in side")));
        // Outside the workspace is fine: full PC access.
        assert_eq!(pwd(&other.display().to_string()).text, shown(&other));
        assert_eq!(pwd(" ").text, shown(&dir));
        let gone = pwd("nope");
        assert!(gone.failed);
        assert!(
            gone.text
                .starts_with("working_directory `nope` can't be opened"),
            "{}",
            gone.text
        );
        assert_eq!(
            pwd("file").text,
            "working_directory `file` is a file, not a folder. Nothing ran."
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn a_working_directory_reads_as_the_cd_it_stands_for() {
        let line = |args| super::command_with_dir(&args).unwrap();
        assert_eq!(line(json!({"command": "ls"})), "ls");
        assert_eq!(
            line(json!({"command": "ls", "working_directory": "it's here"})),
            "cd 'it'\\''s here' && ls"
        );
        assert_eq!(
            line(json!({"command": "cat id", "working_directory": "~/.ssh"})),
            "cd ~/'.ssh' && cat id"
        );
        assert_eq!(
            line(json!({"command": "ls", "working_directory": "~"})),
            "cd ~ && ls"
        );
    }

    #[test]
    fn a_working_directory_that_is_the_workspace_is_dropped() {
        let dir = scratch("cwd-same");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let kept = |at: &str| {
            let call = crate::FunctionCall {
                call_id: "c".into(),
                name: "run_terminal_command".into(),
                arguments: json!({"command": "git status", "working_directory": at}).to_string(),
            };
            let args = super::drop_workspace_dir(&dir, &call).arguments;
            args.contains("working_directory")
        };
        assert!(!kept("."));
        assert!(!kept(&dir.display().to_string()));
        assert!(kept("sub"));
        assert!(kept("missing"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn shell_echo_timeout_cap_and_tree_kill() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let dir = scratch("echo");
        let ok = run(&dir, &json!({"command": "printf 'hello\\n'"}), &|| false);
        assert!(!ok.failed, "{}", ok.text);
        assert!(ok.text.contains("exit 0"), "{}", ok.text);
        assert!(ok.text.contains("hello"), "{}", ok.text);

        let bad = run(&dir, &json!({"command": "exit 7"}), &|| false);
        assert!(bad.failed, "{}", bad.text);
        assert!(bad.text.contains("exit 7"), "{}", bad.text);

        let started = Instant::now();
        let timed = run(
            &dir,
            &json!({"command": "sleep 30", "timeout": 200}),
            &|| false,
        );
        assert!(timed.failed, "{}", timed.text);
        assert!(
            timed.text.contains("timed out after 200ms"),
            "{}",
            timed.text
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timeout took {:?}",
            started.elapsed()
        );

        // A long output is saved whole in the config folder, pinned here.
        let cfg = scratch("echo-cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let noisy = run(
            &dir,
            &json!({"command": "dd if=/dev/zero bs=30000 count=1 status=none | tr '\\0' 'x'"}),
            &|| false,
        );
        assert!(!noisy.failed, "{}", noisy.text);
        assert!(
            noisy.text.contains(
                "\n\n... (output truncated: line 2 of 2 is cut. The whole output is in `"
            ),
            "{}",
            noisy.text.chars().take(80).collect::<String>()
        );
        assert!(
            noisy.text.chars().count() < 30_000,
            "{}",
            noisy.text.chars().count()
        );

        let tree = scratch("tree");
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let tree_job = tree.clone();
        let worker = std::thread::spawn(move || {
            run(
                &tree_job,
                &json!({"command": "sleep 30 & echo \"$$ $!\" > child.pid; wait", "timeout": 20000}),
                &|| flag.load(Ordering::SeqCst),
            )
        });
        let pidfile = tree.join("child.pid");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pgid = 0i32;
        let mut pid = 0i32;
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&pidfile) {
                let mut pids = text
                    .split_whitespace()
                    .map(|value| value.parse::<i32>().unwrap_or(0));
                pgid = pids.next().unwrap_or(0);
                pid = pids.next().unwrap_or(0);
                if pgid > 1 && pid > 1 {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(pgid > 1 && pid > 1, "process ids were not written");
        let own = unsafe { libc::getpgrp() };
        assert_ne!(own, pgid, "refusing to signal the test process group");
        stop.store(true, Ordering::SeqCst);
        let output = worker.join().expect("shell thread");
        assert!(output.failed, "{}", output.text);
        assert!(output.text.contains("killed"), "{}", output.text);
        let deadline = Instant::now() + Duration::from_secs(10);
        while (process_group_alive(pgid) || process_alive(pid)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_alive(pid), "child {pid} still alive");
        assert!(
            !process_group_alive(pgid),
            "process group {pgid} still has a live member"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&tree);
    }

    #[cfg(unix)]
    fn process_alive(pid: i32) -> bool {
        if pid <= 0 {
            return false;
        }
        let rc = unsafe { libc::kill(pid, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[cfg(unix)]
    fn process_group_alive(pgid: i32) -> bool {
        if pgid <= 0 {
            return false;
        }
        let rc = unsafe { libc::kill(-pgid, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }

    #[test]
    fn powershell_clixml_errors_read_as_plain_text() {
        let raw = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T></TN><MS><I64 N=\"SourceId\">1</I64></MS></Obj><S S=\"Error\">At line:2 char:17_x000D__x000A_</S><S S=\"Error\">+ echo a &amp;&amp; echo b_x000D__x000A_</S><S S=\"Error\">my_x005F_file h\u{e9}llo &lt;x&gt;_x000D__x000A_</S></Objs>";
        let plain = String::from_utf8(super::plain_stderr(raw.as_bytes().to_vec())).unwrap();
        assert_eq!(
            plain,
            "At line:2 char:17\n+ echo a && echo b\nmy_file h\u{e9}llo <x>\n"
        );
        // Progress alone leaves nothing; ordinary stderr is untouched.
        let progress =
            "#< CLIXML\n<Objs Version=\"1.1.0.1\"><Obj S=\"progress\" RefId=\"0\"></Obj></Objs>";
        assert!(super::plain_stderr(progress.as_bytes().to_vec()).is_empty());
        assert_eq!(
            super::plain_stderr(b"oops _x0041_\n".to_vec()),
            b"oops _x0041_\n".to_vec()
        );
        // A nested powershell's block in the middle of the output.
        let mid = format!("FREE=5713272832\r\n{progress}\r\nEXISTS=True\n");
        assert_eq!(
            String::from_utf8(super::plain_stderr(mid.into_bytes())).unwrap(),
            "FREE=5713272832\r\nEXISTS=True\n"
        );
        let merged = super::merge_output(b"out".to_vec(), raw.as_bytes().to_vec());
        assert!(String::from_utf8(merged)
            .unwrap()
            .starts_with("out\nAt line:2"));
    }

    #[test]
    fn a_cut_names_the_lines_it_left_out_and_the_file_that_has_them() {
        let max = super::super::output_budget::MAX_CHARS;
        let numbers: Vec<String> = (1..=6000).map(|n| n.to_string()).collect();
        let text = format!("exit 0\n{}", numbers.join("\n"));
        assert_eq!(text.chars().count(), 28_899);
        let cut = super::cut_middle(&text, Some("/c/tool-output/ab/shell-1.txt"), max);
        assert!(
            cut.contains("\n\n... (output truncated: lines 2222-4001 of 6001 are cut. The whole output is in `/c/tool-output/ab/shell-1.txt`; read_file it with offset 2222.) ...\n\n"),
            "{}",
            &cut[9_990..10_200]
        );
        assert!(cut.starts_with("exit 0\n1\n2\n3\n"), "{}", &cut[..20]);
        assert!(cut.ends_with("5999\n6000"), "{}", &cut[cut.len() - 20..]);
        let plain = super::cut_middle(&text, None, max);
        assert!(plain.contains(super::MARKER));
        assert_eq!(plain.chars().count(), 20_030);
        let one_line = format!("exit 0\n{}", "x".repeat(30_000));
        assert!(
            super::cut_middle(&one_line, Some("/p"), max)
                .contains("(output truncated: line 2 of 2 is cut."),
            "one long line"
        );
        // Short output is never cut, so nothing is saved for it.
        assert_eq!(super::cap_output("  short\n", None), "short");
    }

    #[test]
    fn tool_output_budget_scales_with_context_and_keeps_spill_path() {
        let big = format!("exit 0\n{}", "x".repeat(30_000));
        let _small = super::super::output_budget::bind(8_192);
        let cut_small = super::cap_output(&big, None);
        assert!(
            cut_small.chars().count() < super::super::output_budget::MAX_CHARS,
            "ctx 8192 must cap below today's 20k, got {}",
            cut_small.chars().count()
        );
        assert_eq!(
            cut_small.chars().count(),
            super::super::output_budget::chars_for_context(8_192) + super::MARKER.chars().count()
        );
        drop(_small);

        let _large = super::super::output_budget::bind(131_072);
        let cut_large = super::cap_output(&big, None);
        assert_eq!(
            cut_large.chars().count(),
            super::super::output_budget::MAX_CHARS + super::MARKER.chars().count()
        );
        drop(_large);

        let root = crate::harness::test_dir("shell-budget-spill");
        let cfg = root.join("cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let _budget = super::super::output_budget::bind(8_192);
        let keep = super::super::spool::Keep {
            workspace: &ws,
            session: Some("budget-spill"),
            outside: false,
        };
        let with_spill = super::cap_output(&big, Some(&keep));
        assert!(
            with_spill.chars().count() < super::super::output_budget::MAX_CHARS
                || with_spill.contains("tool-output"),
            "spill cut still under or naming the file"
        );
        assert!(
            with_spill.contains("The whole output is in `")
                && with_spill.contains("tool-output")
                && with_spill.contains("read_file it with offset"),
            "spill path must be named in the cut message: {with_spill}"
        );
    }

    #[test]
    fn a_buffer_past_its_size_says_how_many_bytes_fell_out() {
        let mut buf = super::CapBuf::new();
        buf.push(&vec![b'a'; 204_800]);
        let bytes = buf.bytes();
        let marker = b"\n... (8192 bytes not kept) ...\n";
        assert_eq!(bytes.len(), 196_608 + marker.len());
        assert_eq!(&bytes[98_304..98_304 + marker.len()], marker);
        assert!(bytes[..98_304].iter().all(|b| *b == b'a'));
        assert!(bytes[98_304 + marker.len()..].iter().all(|b| *b == b'a'));
        let mut small = super::CapBuf::new();
        small.push(b"abc");
        assert_eq!(small.bytes(), b"abc");
    }

    #[test]
    fn a_long_stream_is_written_to_disk_while_it_runs() {
        let mut buf = super::CapBuf::full(None);
        let first = vec![b'a'; 96 * 1024];
        buf.push(&first);
        assert!(buf.capture.is_none());
        buf.push(b"middle");
        let path = buf.capture.as_ref().expect("spooled").path().to_path_buf();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 96 * 1024 + 6);
        let last = vec![b'z'; 150 * 1024];
        buf.push(&last);
        assert_eq!(buf.head.len(), 96 * 1024);
        assert_eq!(buf.tail.len(), 96 * 1024);
        let mut expected = first;
        expected.extend_from_slice(b"middle");
        expected.extend(last);
        assert_eq!(buf.bytes(), expected);
        assert!(!path.exists(), "temporary capture is removed");
    }

    #[test]
    fn a_failed_capture_marks_the_output_incomplete() {
        let mut buf = super::CapBuf::full(None);
        buf.push(&vec![b'a'; 250 * 1024]);
        let path = buf.capture.as_ref().unwrap().path().to_path_buf();
        // A file opened only for reading cannot take more output.
        buf.capture.as_mut().unwrap().make_read_only_for_test();
        buf.push(b"more");
        super::OUTPUT_INCOMPLETE.with(|flag| flag.set(false));
        let bytes = buf.bytes();
        assert!(super::OUTPUT_INCOMPLETE.with(|flag| flag.replace(false)));
        assert!(String::from_utf8_lossy(&bytes).contains("bytes not kept"));
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn output_past_the_buffer_is_spooled_whole_from_both_streams() {
        let root = crate::harness::test_dir("shell-spool-full");
        let cfg = root.join("cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut stdout = String::new();
        let mut stderr = String::new();
        for n in 0..12_000 {
            stdout.push_str(&format!("stdout line {n:05}\n"));
        }
        for n in 0..8_000 {
            stderr.push_str(&format!("stderr line {n:05}\n"));
        }
        assert!(stdout.len() > 192 * 1024 && stderr.len() > 96 * 1024);
        std::fs::write(ws.join("out.txt"), &stdout).unwrap();
        std::fs::write(ws.join("err.txt"), &stderr).unwrap();
        let out = super::run_adoptable(
            &ws,
            None,
            &json!({"command": "cat out.txt; cat err.txt >&2"}),
            (&|| false, &|| false),
            None,
            None,
        );
        assert!(!out.failed, "{}", out.text);
        let path = out
            .text
            .split("The whole output is in `")
            .nth(1)
            .and_then(|rest| rest.split('`').next())
            .expect("the marker names the file");
        let saved = std::fs::read_to_string(path).unwrap();
        let expected = format!("exit 0\n{}", format!("{stdout}{stderr}").trim());
        assert_eq!(saved.len(), expected.len());
        assert!(
            saved == expected,
            "saved output differs from the full output"
        );
        assert!(!saved.contains("bytes not kept"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_long_output_is_saved_whole_and_read_file_reads_its_middle() {
        let root = crate::harness::test_dir("shell-spool");
        let cfg = root.join("cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let (ws, ws2) = (root.join("ws"), root.join("ws2"));
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&ws2).unwrap();
        let session = format!("shell-spool-{}", std::process::id());
        let ctx = crate::tools::ToolCtx {
            workspace: &ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(&session),
            live: None,
        };
        let short =
            crate::tools::dispatch(&ctx, "run_terminal_command", r#"{"command":"seq 1 3"}"#);
        assert_eq!(short.text, "exit 0\n1\n2\n3");
        assert!(
            !cfg.join("tool-output").exists(),
            "a short output is not saved"
        );

        let _budget = super::super::output_budget::bind(131_072);
        let out =
            crate::tools::dispatch(&ctx, "run_terminal_command", r#"{"command":"seq 1 6000"}"#);
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text
                .contains("(output truncated: lines 2222-4001 of 6001 are cut."),
            "{}",
            &out.text[9_990..10_200]
        );
        let path = out
            .text
            .split("The whole output is in `")
            .nth(1)
            .and_then(|rest| rest.split('`').next())
            .expect("the marker names the file");
        let numbers: Vec<String> = (1..=6000).map(|n| n.to_string()).collect();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            format!("exit 0\n{}", numbers.join("\n"))
        );

        let read = |ws: &std::path::Path, target: &str| {
            crate::tools::execute(
                ws,
                &session,
                "read_file",
                &json!({"target_file": target, "offset": 2222, "limit": 3}).to_string(),
            )
        };
        let middle = read(&ws, path);
        assert!(!middle.failed, "{}", middle.text);
        assert_eq!(middle.text, "2222|2221\n2223|2222\n2224|2223\n");
        assert!(!crate::tools::fence::looks_fenced(&middle.text));

        // Another workspace reads it too: the file tools take any path.
        let elsewhere = read(&ws2, path);
        assert!(!elsewhere.failed, "{}", elsewhere.text);
        assert!(elsewhere.text.contains(&middle.text), "{}", elsewhere.text);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn unix_bash_starts_its_own_session_and_kills_child_process_groups() {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-sh009-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Verify bash() puts non-PTY commands in their own session (sid == pgid == pid)
        // uniformly on Unix (Linux and macOS alike), so grandchildren that join a
        // separate process group still belong to the same session and die on kill_group.
        let out = super::bash(&dir, "ps -o pid=,pgid=,sid= -p $$")
            .output()
            .expect("spawn bash");
        assert!(out.status.success(), "{:?}", out);
        let line = String::from_utf8_lossy(&out.stdout);
        let nums: Vec<i32> = line
            .split_whitespace()
            .filter_map(|s| s.parse::<i32>().ok())
            .collect();
        assert_eq!(nums.len(), 3, "expected pid pgid sid, got: {line:?}");
        assert_eq!(
            nums[0], nums[1],
            "bash must lead its own process group: {line:?}"
        );
        assert_eq!(
            nums[0], nums[2],
            "bash must lead its own session for unified kill-tree: {line:?}"
        );

        // Spawn a background shell that starts a child in a new process group (`set -m`)
        // and verify kill_group terminates the whole session tree.
        let pidfile = dir.join("sub.pid");
        let cmd_str = format!("set -m; sleep 30 & echo $! > {}; wait", pidfile.display());
        let launch = super::Launch::new(&dir, &cmd_str, &json!({}));
        let mut bg = super::spawn_background(&launch).expect("spawn_background");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sub_pid = 0i32;
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&pidfile) {
                if let Ok(n) = text.trim().parse::<i32>() {
                    if n > 1 {
                        sub_pid = n;
                        break;
                    }
                }
            }
            std::thread::sleep(super::POLL);
        }
        assert!(sub_pid > 1, "sub-group child pid was not written");

        bg.kill_tree();
        let reap_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < reap_deadline {
            let _ = bg.poll();
            // SAFETY: signal 0 only checks liveness.
            if unsafe { libc::kill(sub_pid, 0) } != 0 {
                break;
            }
            std::thread::sleep(super::POLL);
        }
        assert_ne!(
            unsafe { libc::kill(sub_pid, 0) },
            0,
            "sub-group descendant {sub_pid} must be killed with session"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bare_package_managers_prefer_cmd_shims() {
        assert_eq!(super::prefer_cmd_shims("npm --version"), "npm.cmd --version");
        assert_eq!(super::prefer_cmd_shims("npx --version"), "npx.cmd --version");
        assert_eq!(
            super::prefer_cmd_shims("cargo --version; npm --version; yarn -v"),
            "cargo --version; npm.cmd --version; yarn.cmd -v"
        );
        assert_eq!(
            super::prefer_cmd_shims("pnpm install && corepack prepare"),
            "pnpm.cmd install && corepack.cmd prepare"
        );
        assert_eq!(
            super::prefer_cmd_shims("npm test && npx tsc --noEmit"),
            "npm.cmd test && npx.cmd tsc --noEmit"
        );
        assert_eq!(super::prefer_cmd_shims("npm.cmd -v"), "npm.cmd -v");
        assert_eq!(
            super::prefer_cmd_shims(r"C:\tools\npm.ps1 -v"),
            r"C:\tools\npm.ps1 -v"
        );
        // Arguments and quoted text are not commands — leave them alone.
        assert_eq!(super::prefer_cmd_shims("echo npm"), "echo npm");
        assert_eq!(
            super::prefer_cmd_shims("git commit -m \"fix npm\""),
            "git commit -m \"fix npm\""
        );
        assert_eq!(
            super::prefer_cmd_shims("echo npx; echo yarn"),
            "echo npx; echo yarn"
        );
        // Non-ASCII text must survive byte-for-byte; only the command-position
        // shim after `&&` is rewritten.
        assert_eq!(
            super::prefer_cmd_shims("echo \"café — 日本語\" && npm --version"),
            "echo \"café — 日本語\" && npm.cmd --version"
        );
        assert_eq!(
            super::prefer_cmd_shims("FOO=1 npm install"),
            "FOO=1 npm.cmd install"
        );
    }

    #[test]
    fn execution_policy_hint_names_the_cmd_form() {
        let body = r"npx : File C:\Program Files\nodejs\npx.ps1 cannot be loaded because running scripts is disabled on this system.";
        let hint = super::execution_policy_hint(body).expect("hint");
        assert!(hint.contains("npx.cmd"), "{hint}");
        assert!(hint.contains("execution policy was not changed"), "{hint}");
        assert_eq!(super::execution_policy_hint("exit 0\nok"), None);
    }

    #[test]
    fn a_wrapped_command_saves_its_status_inside_the_block_and_streams() {
        let script = super::with_exit_epilogue(&super::format_ps_objects("Get-Item x"));
        let lines: Vec<&str> = script.lines().take(4).collect();
        assert_eq!(
            lines,
            [
                "$global:GrokHubInner = $true; & { Get-Item x",
                "$global:GrokHubInner = $?",
                "} | Out-String -Width 4096 -Stream",
                "$GrokHubOk = $global:GrokHubInner; $GrokHubCode = $global:LASTEXITCODE; $GrokHubErr = if ($Error.Count -gt 0) { $Error[0] } else { $null }",
            ]
        );
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn powershell_hooks_read_hook_variables_from_the_environment() {
        let dir = scratch("ps-hook-rewrite");
        std::fs::write(dir.join("check.cmd"), "").unwrap();
        let env = vec![("CLAUDE_PROJECT_DIR".to_string(), "C:/my proj".to_string())];
        let ps = |command: &str| super::ps_hook_command(command, &dir, &dir, &env, None);
        for (given, want) in [
            (
                "$CLAUDE_PROJECT_DIR/.claude/hooks/check.cmd",
                r#"& "${env:CLAUDE_PROJECT_DIR}/.claude/hooks/check.cmd""#,
            ),
            (
                r#""$CLAUDE_PROJECT_DIR"/.claude/hooks/check.cmd --fast"#,
                r#"& "${env:CLAUDE_PROJECT_DIR}/.claude/hooks/check.cmd" --fast"#,
            ),
            (
                r#"python3 "$CLAUDE_PROJECT_DIR/.claude/hooks/check.py""#,
                r#"python3 "${env:CLAUDE_PROJECT_DIR}/.claude/hooks/check.py""#,
            ),
            (
                r#"node "$CLAUDE_PROJECT_DIR"/a.js ${GROK_SESSION_ID}"#,
                r#"node "${env:CLAUDE_PROJECT_DIR}/a.js" ${env:GROK_SESSION_ID}"#,
            ),
            (
                r#""${CLAUDE_PLUGIN_ROOT}/run.cmd""#,
                r#"& "${env:CLAUDE_PLUGIN_ROOT}/run.cmd""#,
            ),
            ("Write-Output ($GROK_CWD)", "Write-Output (${env:GROK_CWD})"),
            (
                r#"Get-Thing -Path:"$CLAUDE_PROJECT_DIR" --root="$CLAUDE_PROJECT_DIR""#,
                r#"Get-Thing -Path:"${env:CLAUDE_PROJECT_DIR}" "--root=${env:CLAUDE_PROJECT_DIR}""#,
            ),
            (
                "& $CLAUDE_PROJECT_DIR/x.cmd",
                r#"& "${env:CLAUDE_PROJECT_DIR}/x.cmd""#,
            ),
            ("$GROK_SESSION_ID", "${env:GROK_SESSION_ID}"),
            // Left for the inner shell, or already PowerShell.
            (
                "bash -c '$CLAUDE_PROJECT_DIR/x'",
                "bash -c '$CLAUDE_PROJECT_DIR/x'",
            ),
            (
                "& $env:CLAUDE_PROJECT_DIR/x.cmd",
                "& $env:CLAUDE_PROJECT_DIR/x.cmd",
            ),
            ("$x = 'a'; Write-Output $x", "$x = 'a'; Write-Output $x"),
            (
                r#"'{"decision":"allow","reason":"a/b"}'"#,
                r#"'{"decision":"allow","reason":"a/b"}'"#,
            ),
            ("missing.cmd", "missing.cmd"),
        ] {
            assert_eq!(ps(given), want, "{given}");
        }
        assert_eq!(
            ps("check.cmd"),
            format!(r#"& "{}""#, dir.join("check.cmd").display())
        );
        assert_eq!(ps(r#""./check.cmd" go"#), r#"& "./check.cmd" go"#);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn powershell_hooks_run_shell_scripts_with_git_bash() {
        let dir = scratch("ps-hook-bash");
        std::fs::write(dir.join("run"), "#!/usr/bin/env bash\nexit 0\n").unwrap();
        std::fs::write(dir.join("tool"), "#!/usr/bin/env node\n").unwrap();
        let root = dir.display().to_string();
        let env = vec![("CLAUDE_PLUGIN_ROOT".to_string(), root)];
        let ps = |command: &str| {
            super::ps_hook_command(command, &dir, &dir, &env, Some("C:/Git/bin/bash.exe"))
        };
        assert_eq!(
            ps("${CLAUDE_PLUGIN_ROOT}/run -v"),
            r#"& "C:/Git/bin/bash.exe" "${env:CLAUDE_PLUGIN_ROOT}/run" -v"#
        );
        assert_eq!(
            ps("${CLAUDE_PLUGIN_ROOT}/tool"),
            r#"& "node" "${env:CLAUDE_PLUGIN_ROOT}/tool""#
        );
        assert_eq!(
            ps("$CLAUDE_PROJECT_DIR/x.sh"),
            r#"& "C:/Git/bin/bash.exe" "${env:CLAUDE_PROJECT_DIR}/x.sh""#
        );

        assert_eq!(
            ps(r#"bash "$CLAUDE_PLUGIN_ROOT/run""#),
            r#"& "C:/Git/bin/bash.exe" "${env:CLAUDE_PLUGIN_ROOT}/run""#
        );
        assert_eq!(
            super::ps_hook_env(&[
                ("CLAUDE_PROJECT_DIR".into(), r"\\?\C:\my proj".into()),
                ("GROK_TOOL_INPUT".into(), r#"{"a":"b\c"}"#.into()),
            ]),
            [
                ("CLAUDE_PROJECT_DIR".to_string(), "C:/my proj".to_string()),
                ("GROK_TOOL_INPUT".to_string(), r#"{"a":"b\c"}"#.to_string()),
            ]
        );

        let git = dir.join("Git");
        for sub in ["cmd", "bin"] {
            std::fs::create_dir_all(git.join(sub)).unwrap();
        }
        std::fs::write(git.join("cmd").join("git.exe"), "").unwrap();
        std::fs::write(dir.join("bash.exe"), "").unwrap();
        assert_eq!(super::git_bash(std::slice::from_ref(&dir), &[]), None);
        let bash = git.join("bin").join("bash.exe");
        std::fs::write(&bash, "").unwrap();
        assert_eq!(super::git_bash(&[git.join("cmd")], &[]), Some(bash.clone()));
        assert_eq!(super::git_bash(&[], std::slice::from_ref(&dir)), Some(bash));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn powershell_object_pipelines_get_out_string() {
        let wrapped = super::format_ps_objects("Get-ChildItem | Select-Object FullName");
        assert!(wrapped.contains("Out-String -Width 4096"), "{wrapped}");
        assert!(wrapped.contains("Select-Object FullName"), "{wrapped}");
        let already = super::format_ps_objects("Get-ChildItem | Format-Table");
        assert_eq!(already, "Get-ChildItem | Format-Table");
        let script = super::ps_script("Get-ChildItem | Select-Object Name");
        assert!(script.contains("Out-String -Width 4096"), "{script}");
        // Native commands stay bare so LASTEXITCODE / $? stay meaningful.
        assert_eq!(super::format_ps_objects("cargo test"), "cargo test");
        assert_eq!(super::format_ps_objects("npm.cmd --version"), "npm.cmd --version");
    }

    #[test]
    fn earlier_folder_hint_names_the_project_dir() {
        let ws = std::env::temp_dir().join("gh-shell-ws-hint");
        let project = std::env::temp_dir().join("gh-shell-project-hint");
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&project);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        let session = "shell-folder-hint";
        super::note_earlier_dir(session, &project);
        let hint = super::maybe_folder_hint(
            Some(session),
            &ws,
            true,
            "error: could not find `Cargo.toml` in the workspace",
        )
        .expect("hint");
        assert!(
            hint.contains(&project.to_string_lossy().replace('\\', "/")),
            "{hint}"
        );
        assert!(hint.contains("working_directory"), "{hint}");
        assert_eq!(
            super::maybe_folder_hint(Some(session), &ws, false, "could not find Cargo.toml"),
            None
        );
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&project);
    }

    #[test]
    fn schema_includes_elevated_and_documents_uac() {
        let schema = super::schema();
        let props = &schema["parameters"]["properties"];
        assert_eq!(props["elevated"]["type"], "boolean");
        let elev = props["elevated"]["description"].as_str().unwrap_or("");
        assert!(elev.contains("UAC"), "{elev}");
        assert!(elev.contains("do not retry"), "{elev}");
        let desc = schema["description"].as_str().unwrap_or("");
        assert!(desc.contains("elevated: true"), "{desc}");
    }

    #[test]
    fn elevated_with_background_or_pty_is_refused() {
        let dir = scratch("elev-refuse");
        let stop = || false;
        let bg = super::run_limited(
            &dir,
            None,
            &json!({
                "command": "echo hi",
                "elevated": true,
                "is_background": true,
            }),
            5_000,
            (&stop, &|| false),
            None,
            None,
        );
        assert!(bg.failed, "{bg:?}");
        assert!(
            bg.text.contains("cannot run in the background"),
            "{}",
            bg.text
        );

        let pty = super::run_limited(
            &dir,
            None,
            &json!({
                "command": "echo hi",
                "elevated": true,
                "pty": true,
            }),
            5_000,
            (&stop, &|| false),
            None,
            None,
        );
        assert!(pty.failed, "{pty:?}");
        assert!(pty.text.contains("cannot use a pty"), "{}", pty.text);
    }

    #[test]
    fn unelevated_permission_denied_appends_elevated_hint() {
        let dir = scratch("elev-hint");
        let stop = || false;
        let command = if cfg!(windows) {
            "Write-Output 'Access is denied.'; exit 1"
        } else {
            "printf '%s\\n' 'Access is denied.'; exit 1"
        };
        let out = super::run_limited(
            &dir,
            None,
            &json!({
                "command": command,
                "timeout": 15000,
            }),
            15_000,
            (&stop, &|| false),
            None,
            None,
        );
        assert!(out.failed, "{out:?}");
        assert!(
            out.text.contains(crate::elevate::ELEVATION_HINT),
            "{}",
            out.text
        );
    }

    #[test]
    fn elevated_script_cds_into_working_directory() {
        let dir = std::path::PathBuf::from("/tmp/nyx-elev-wd");
        let script = super::elevated_script("echo hi", &dir);
        if cfg!(windows) {
            assert!(script.contains("Set-Location -LiteralPath"), "{script}");
            assert!(script.contains("-ErrorAction Stop"), "{script}");
            assert!(script.contains("exit 1"), "{script}");
            assert!(script.contains("echo hi"), "{script}");
        } else {
            assert!(script.starts_with("cd '/tmp/nyx-elev-wd' && "), "{script}");
            assert!(script.ends_with("echo hi"), "{script}");
        }
    }

    #[test]
    fn elevated_script_strips_windows_verbatim_prefix() {
        let dir = std::path::PathBuf::from(r"\\?\C:\Users\user\ws");
        let script = super::elevated_script("Get-Location", &dir);
        if cfg!(windows) {
            assert!(
                script.contains(r"C:\Users\user\ws"),
                "plain path missing: {script}"
            );
            assert!(
                !script.contains(r"\\?\C:"),
                "verbatim prefix left in: {script}"
            );
            assert!(script.contains("-ErrorAction Stop"), "{script}");
        } else {
            // Non-Windows still quotes the path as given.
            assert!(script.contains("cd "), "{script}");
        }
    }

    #[test]
    fn merge_elevated_streams_joins_both() {
        assert_eq!(super::merge_elevated_streams("", ""), "");
        assert_eq!(super::merge_elevated_streams("out", ""), "out");
        assert_eq!(super::merge_elevated_streams("", "err"), "err");
        assert_eq!(super::merge_elevated_streams("out", "err"), "out\nerr");
    }

    #[test]
    fn merge_elevated_streams_strips_clixml_noise() {
        let raw = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><S S=\"Error\">Access is denied._x000D__x000A_</S></Objs>";
        let merged = super::merge_elevated_streams("", raw);
        assert!(!merged.contains("CLIXML"), "{merged}");
        assert!(merged.contains("Access is denied."), "{merged}");
    }

    #[test]
    fn elevated_dismissed_and_done_map_to_tool_text() {
        use crate::elevate::{Elevated, ElevatedOutput, ELEVATED_STOPPED};
        let dismissed = ElevatedOutput {
            outcome: Elevated::Dismissed,
            stdout: String::new(),
            stderr: String::new(),
            code: Some(1223),
        };
        let text = super::elevated_capture_to_tool(&dismissed);
        assert!(text.failed);
        assert!(
            text.text.contains("User declined the admin (UAC) prompt"),
            "{}",
            text.text
        );

        let done = ElevatedOutput {
            outcome: Elevated::Done,
            stdout: "ok\n".into(),
            stderr: String::new(),
            code: Some(0),
        };
        let text = super::elevated_capture_to_tool(&done);
        assert!(!text.failed);
        assert!(text.text.starts_with("exit 0\n"), "{}", text.text);
        assert!(text.text.contains("ok"), "{}", text.text);

        let failed = ElevatedOutput {
            outcome: Elevated::Failed("boom".into()),
            stdout: String::new(),
            stderr: "boom\n".into(),
            code: Some(1),
        };
        let text = super::elevated_capture_to_tool(&failed);
        assert!(text.failed);
        assert!(text.text.starts_with("exit 1\n"), "{}", text.text);

        let stopped = ElevatedOutput {
            outcome: Elevated::Failed(ELEVATED_STOPPED.into()),
            stdout: String::new(),
            stderr: String::new(),
            code: None,
        };
        let text = super::elevated_capture_to_tool(&stopped);
        assert!(text.failed);
        assert!(text.text.contains("was stopped"), "{}", text.text);

        let timed = ElevatedOutput {
            outcome: Elevated::Failed("timed out after 120s; it may still be running".into()),
            stdout: "partial".into(),
            stderr: String::new(),
            code: None,
        };
        let text = super::elevated_capture_to_tool(&timed);
        assert!(text.failed);
        assert!(
            text.text.contains("timed out after 120s"),
            "{}",
            text.text
        );
        assert!(text.text.contains("partial"), "{}", text.text);
    }

    #[test]
    fn translates_unix_ls_and_head_for_powershell_and_hints_unsupported_flags() {
        use super::{translate_ps_unix_command, PsUnixRewrite};
        assert_eq!(
            translate_ps_unix_command("ls -la"),
            PsUnixRewrite::Rewritten("Get-ChildItem -Force".into())
        );
        assert_eq!(
            translate_ps_unix_command("ls -lah src"),
            PsUnixRewrite::Rewritten("Get-ChildItem -Force src".into())
        );
        assert_eq!(
            translate_ps_unix_command("ls -R"),
            PsUnixRewrite::Rewritten("Get-ChildItem -Recurse".into())
        );
        assert_eq!(
            translate_ps_unix_command("ls -1"),
            PsUnixRewrite::Rewritten("Get-ChildItem -Name".into())
        );
        assert_eq!(
            translate_ps_unix_command("git log | head -n 5"),
            PsUnixRewrite::Rewritten("git log | Select-Object -First 5".into())
        );
        assert_eq!(
            translate_ps_unix_command("head -20 Cargo.toml"),
            PsUnixRewrite::Rewritten("Get-Content -TotalCount 20 Cargo.toml".into())
        );
        assert_eq!(
            translate_ps_unix_command("ls -Force"),
            PsUnixRewrite::Unchanged
        );
        assert!(matches!(
            translate_ps_unix_command("head -c 10 Cargo.toml"),
            PsUnixRewrite::Hint(h) if h.contains("Get-Content -TotalCount")
        ));
        assert!(matches!(
            translate_ps_unix_command("ls --color=always"),
            PsUnixRewrite::Hint(h) if h.contains("Get-ChildItem -Force")
        ));
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::ptr;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{format_ps_objects, ps_script, with_exit_epilogue, PS_OPEN_GUARD, PS_PRELUDE};
    use base64::Engine;
    use windows_sys::Win32::Foundation::{
        CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        STILL_ACTIVE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Console::{
        ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
        InitializeProcThreadAttributeList, ResumeThread, TerminateProcess,
        UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
        PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    };

    use super::super::term_text::{Live, TermReader};
    use super::{CapBuf, Ended, Launch, ENDED_BY_HALT, POLL, PTY_COLS, PTY_ROWS, STOP_GRACE};

    /// A plain Windows process has no signal to answer.
    const ENDED_BY_JOB: &str = "ended at once with its whole process tree: Windows has no SIGTERM";
    const ENDED_ON_CTRL_C: &str = "stopped with Ctrl+C";
    const ENDED_AFTER_CTRL_C: &str =
        "still running 2 seconds after Ctrl+C, so its whole process tree was ended";

    /// After the job is ended, how long its pipes get to close.
    const LEFTOVER_GRACE: Duration = Duration::from_millis(500);

    pub(super) fn run_hook(
        cwd: &Path,
        command: &str,
        stdin: &[u8],
        env: &[(String, String)],
        timeout: Duration,
    ) -> Result<super::HookProc, String> {
        let mut child =
            JobChild::spawn_io(cwd, command, stdin, env, [CapBuf::new(), CapBuf::new()])?;
        let started = Instant::now();
        let timed_out = loop {
            if started.elapsed() >= timeout {
                child.kill();
                break true;
            }
            match child.poll() {
                Poll::Running => thread::sleep(POLL),
                Poll::Exited(code) => {
                    let (stdout, stderr, _) = child.output_split(&|| false);
                    return Ok(super::HookProc {
                        exit_code: Some(i32::try_from(code).unwrap_or(1)),
                        stdout: String::from_utf8_lossy(&stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&super::plain_stderr(stderr)).into_owned(),
                        timed_out: false,
                    });
                }
                Poll::Failed(err) => return Err(err),
            }
        };
        let (stdout, stderr, _) = child.output_split(&|| false);
        let _ = timed_out;
        Ok(super::HookProc {
            exit_code: None,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&super::plain_stderr(stderr)).into_owned(),
            timed_out: true,
        })
    }

    fn env_wide(extra: &[(String, String)]) -> Vec<u16> {
        // Round 3 item 38: the package cooldown.
        let extra: Vec<(String, String)> = crate::package_age::env()
            .into_iter()
            .chain(extra.iter().cloned())
            .collect();
        // Windows names are case-insensitive and the block is sorted that way:
        // key by upper case so an extra `HTTPS_PROXY` replaces `https_proxy`.
        let mut map = std::collections::BTreeMap::new();
        if !extra.is_empty() {
            for (key, value) in std::env::vars() {
                map.insert(key.to_uppercase(), (key, value));
            }
            for (key, value) in &extra {
                if key.contains('=') || key.contains('\0') || value.contains('\0') {
                    continue;
                }
                map.insert(key.to_uppercase(), (key.clone(), value.clone()));
            }
        }
        if map.is_empty() {
            return vec![0, 0];
        }
        let mut wide = Vec::new();
        for (key, value) in map.into_values() {
            let pair = format!("{key}={value}");
            wide.extend(OsStr::new(&pair).encode_wide());
            wide.push(0);
        }
        wide.push(0);
        wide
    }

    fn env_block_ptr(env_block: &[u16], flags: &mut u32) -> *const core::ffi::c_void {
        if env_block.len() <= 2 {
            ptr::null()
        } else {
            *flags |= CREATE_UNICODE_ENVIRONMENT;
            env_block.as_ptr().cast()
        }
    }

    pub fn run(
        launch: &Launch<'_>,
        timeout_ms: u64,
        (stop, halted): super::StopChecks<'_>,
        mut handover: Option<super::Handover<'_>>,
        mut live: Live<'_>,
    ) -> Result<super::ToolOutput, String> {
        let bufs = [CapBuf::full(live.stream()), CapBuf::full(live.stream())];
        let mut child = if launch.pty {
            JobChild::spawn_pty(launch, bufs)?
        } else {
            JobChild::spawn_io(launch.cwd, launch.command, &[], &[], bufs)?
        };
        let started = Instant::now();
        let limit = Duration::from_millis(timeout_ms);
        let ended = loop {
            live.tick();
            if stop() {
                break Ended::Killed(child.stop(halted));
            }
            if started.elapsed() >= limit {
                if let Some(handover) = handover.take() {
                    let (proc, out_buf, err_buf) = child.into_bg();
                    match handover(proc) {
                        Ok((id, feed)) => {
                            let stdout = super::hand_over(&out_buf, Arc::clone(&feed));
                            let stderr = super::hand_over(&err_buf, feed);
                            live.finish();
                            let raw = super::whole_output(stdout, stderr, launch.pty);
                            return Ok(super::handed_over(timeout_ms, &id, &raw));
                        }
                        Err(proc) => {
                            let how = super::stop_and_reap(proc, halted);
                            live.finish();
                            let raw = super::whole_output(
                                super::take_buf(&out_buf),
                                super::take_buf(&err_buf),
                                launch.pty,
                            );
                            return Ok(Ended::TimedOut(how).output(raw, true, timeout_ms));
                        }
                    }
                }
                break Ended::TimedOut(child.stop(halted));
            }
            match child.poll() {
                Poll::Running => thread::sleep(POLL),
                Poll::Exited(code) => break Ended::Exited(i64::from(code)),
                Poll::Failed(err) => {
                    child.kill();
                    return Err(err);
                }
            }
        };
        let (stdout, stderr, drained) = child.output_split(stop);
        live.finish();
        let raw = super::whole_output(stdout, stderr, launch.pty);
        Ok(ended.output(raw, drained, timeout_ms))
    }

    /// A pseudo console (ConPTY) and the end that types into it. The console
    /// host only lets go of the output pipe once the console is closed, so
    /// whoever sees the command end closes it.
    struct Console {
        host: Mutex<Option<HPCON>>,
        keys: Mutex<File>,
    }

    impl Console {
        fn press_ctrl_c(&self) {
            let mut keys = self.keys.lock().unwrap_or_else(|err| err.into_inner());
            let _ = std::io::Write::write_all(&mut *keys, b"\x03");
        }

        /// Closing waits until the output was read, so a reader must still
        /// run or be gone.
        fn close(&self) {
            let host = self
                .host
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .take();
            if let Some(host) = host {
                // SAFETY: made by `CreatePseudoConsole`, and closed only here.
                unsafe { ClosePseudoConsole(host) };
            }
        }
    }

    impl Drop for Console {
        fn drop(&mut self) {
            self.close();
        }
    }

    /// Stops a command that runs in `job` and says how: Ctrl+C first where
    /// it has a console, then the whole job. Once `halted`, the job at once.
    ///
    /// # Safety
    /// `job` and `process` are open handles, or null.
    unsafe fn stop_job(
        job: HANDLE,
        process: HANDLE,
        console: Option<&Console>,
        halted: &dyn Fn() -> bool,
    ) -> &'static str {
        let mut how = if halted() {
            ENDED_BY_HALT
        } else {
            ENDED_BY_JOB
        };
        if let Some(console) = console.filter(|_| how != ENDED_BY_HALT) {
            console.press_ctrl_c();
            let deadline = Instant::now() + STOP_GRACE;
            let step = u32::try_from(POLL.as_millis()).unwrap_or(1);
            how = loop {
                if unsafe { WaitForSingleObject(process, step) } == WAIT_OBJECT_0 {
                    break ENDED_ON_CTRL_C;
                }
                if halted() {
                    break ENDED_BY_HALT;
                }
                if Instant::now() >= deadline {
                    break ENDED_AFTER_CTRL_C;
                }
            };
        }
        unsafe { end_job(job, console) };
        how
    }

    /// Ends every process of `job`, then the console they drew on.
    ///
    /// # Safety
    /// `job` is an open handle, or null.
    unsafe fn end_job(job: HANDLE, console: Option<&Console>) {
        if !job.is_null() {
            unsafe { TerminateJobObject(job, 1) };
        }
        if let Some(console) = console {
            console.close();
        }
    }

    /// A PowerShell command in its own job with a console, and what the
    /// console shows. Its handles are in the guard.
    fn start_pty(launch: &Launch<'_>) -> Result<(SpawnGuard, Console, File), String> {
        let mut guard = SpawnGuard::blank();
        // SAFETY: every handle made here is owned by `guard` or `console`,
        // and every pointer outlives the call it is passed to.
        unsafe {
            guard.job = new_job()?;
            (guard.stdin_read, guard.stdin_write) = make_pipe()?;
            (guard.stdout_read, guard.stdout_write) = make_pipe()?;
            for handle in [
                guard.stdin_read,
                guard.stdin_write,
                guard.stdout_read,
                guard.stdout_write,
            ] {
                hide_inherit(handle)?;
            }
            let size = COORD {
                X: PTY_COLS as i16,
                Y: PTY_ROWS as i16,
            };
            let mut host: HPCON = std::mem::zeroed();
            let made =
                CreatePseudoConsole(size, guard.stdin_read, guard.stdout_write, 0, &mut host);
            if made < 0 {
                return Err(format!("could not start a terminal: error {made:#x}"));
            }
            // The console host has its own copies of these two.
            close(&mut guard.stdin_read);
            close(&mut guard.stdout_write);
            let console = Console {
                host: Mutex::new(Some(host)),
                keys: Mutex::new(take_file(&mut guard.stdin_write)),
            };
            let screen = take_file(&mut guard.stdout_read);

            let mut bytes = 0usize;
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut bytes);
            // Pointer-sized items keep the list aligned.
            let mut list = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
            let attributes = list.as_mut_ptr().cast();
            if InitializeProcThreadAttributeList(attributes, 1, 0, &mut bytes) == 0 {
                return Err(os_err("could not set up a terminal"));
            }
            let set = UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                host as *const core::ffi::c_void,
                std::mem::size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null(),
            );
            if set == 0 {
                let err = os_err("could not set up a terminal");
                DeleteProcThreadAttributeList(attributes);
                return Err(err);
            }
            let exe = powershell_exe();
            let mut cmdline = wide(&ps_command_line(&exe, launch.command, &[])?);
            let app = wide(&exe);
            let dir = wide(&super::plain_dir(&launch.cwd.display().to_string()));
            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = u32::try_from(std::mem::size_of::<STARTUPINFOEXW>()).unwrap_or(0);
            // Null handles make the child open the console's, not inherit
            // whatever this process has.
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.lpAttributeList = attributes;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let env_block = env_wide(&[
                ("PAGER".to_string(), "cat".to_string()),
                ("GIT_PAGER".to_string(), "cat".to_string()),
                ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
            ]);
            let mut flags = CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT;
            let env_ptr = env_block_ptr(&env_block, &mut flags);
            let created = CreateProcessW(
                app.as_ptr(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                flags,
                env_ptr,
                dir.as_ptr(),
                &si.StartupInfo,
                &mut pi,
            );
            let failed = (created == 0).then(|| os_err("could not start PowerShell"));
            DeleteProcThreadAttributeList(attributes);
            if let Some(err) = failed {
                return Err(err);
            }
            guard.process = pi.hProcess;
            guard.thread = pi.hThread;
            if AssignProcessToJobObject(guard.job, guard.process) == 0 {
                return Err(os_err("could not assign job"));
            }
            if ResumeThread(guard.thread) == u32::MAX {
                return Err(os_err("could not resume process"));
            }
            Ok((guard, console, screen))
        }
    }

    /// A job that ends its processes with it.
    unsafe fn new_job() -> Result<HANDLE, String> {
        unsafe {
            let mut job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err(os_err("could not create job"));
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const _,
                u32::try_from(std::mem::size_of_val(&limits)).unwrap_or(u32::MAX),
            );
            if set == 0 {
                let err = os_err("could not set job limits");
                close(&mut job);
                return Err(err);
            }
            Ok(job)
        }
    }

    /// `CreateProcessW` with inherited handles.
    unsafe fn create_process(
        app: &[u16],
        cmdline: &mut [u16],
        flags: u32,
        env: *const core::ffi::c_void,
        dir: &[u16],
        si: &STARTUPINFOW,
        pi: &mut PROCESS_INFORMATION,
    ) -> i32 {
        // SAFETY: every pointer is valid for the call; the caller owns the
        // handles it inherits.
        unsafe {
            CreateProcessW(
                app.as_ptr(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                TRUE,
                flags,
                env,
                dir.as_ptr(),
                si,
                pi,
            )
        }
    }

    enum Poll {
        Running,
        Exited(u32),
        Failed(String),
    }

    struct JobChild {
        job: HANDLE,
        process: HANDLE,
        thread: HANDLE,
        stdout_read: HANDLE,
        stderr_read: HANDLE,
        stdout_write: HANDLE,
        stderr_write: HANDLE,
        stdin_read: HANDLE,
        stdin_write: HANDLE,
        readers: Vec<thread::JoinHandle<()>>,
        out_buf: Arc<Mutex<CapBuf>>,
        err_buf: Arc<Mutex<CapBuf>>,
        console: Option<Console>,
    }

    impl JobChild {
        fn spawn_io(
            cwd: &Path,
            command: &str,
            stdin: &[u8],
            env: &[(String, String)],
            bufs: [CapBuf; 2],
        ) -> Result<Self, String> {
            let mut child = Self::blank(bufs);
            unsafe {
                child.job = new_job()?;
                let (stdout_read, stdout_write) = make_pipe()?;
                let (stderr_read, stderr_write) = make_pipe()?;
                let (stdin_read, stdin_write) = make_pipe()?;
                child.stdout_read = stdout_read;
                child.stderr_read = stderr_read;
                child.stdout_write = stdout_write;
                child.stderr_write = stderr_write;
                child.stdin_read = stdin_read;
                child.stdin_write = stdin_write;
                hide_inherit(child.stdout_read)?;
                hide_inherit(child.stderr_read)?;
                hide_inherit(child.stdin_write)?;
                let exe = powershell_exe();
                let mut cmdline = wide(&ps_command_line(&exe, command, env)?);
                let app = wide(&exe);
                let dir = wide(&super::plain_dir(&cwd.display().to_string()));
                let mut si: STARTUPINFOW = std::mem::zeroed();
                si.cb = u32::try_from(std::mem::size_of::<STARTUPINFOW>()).unwrap_or(0);
                si.dwFlags = STARTF_USESTDHANDLES;
                si.hStdInput = child.stdin_read;
                si.hStdOutput = child.stdout_write;
                si.hStdError = child.stderr_write;
                let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
                let env_block = env_wide(env);
                let mut flags = CREATE_SUSPENDED | CREATE_NO_WINDOW;
                let env_ptr = env_block_ptr(&env_block, &mut flags);
                let created =
                    create_process(&app, &mut cmdline, flags, env_ptr, &dir, &si, &mut pi);
                if created == 0 {
                    return Err(os_err("could not start PowerShell"));
                }
                child.process = pi.hProcess;
                child.thread = pi.hThread;
                if AssignProcessToJobObject(child.job, child.process) == 0 {
                    return Err(os_err("could not assign job"));
                }
                // Written on its own thread after resume: a write into the pipe before
                // the child runs (or while nobody reads stdout) could block forever.
                let stdin_file = if stdin.is_empty() {
                    None
                } else {
                    Some(take_file(&mut child.stdin_write))
                };
                if ResumeThread(child.thread) == u32::MAX {
                    return Err(os_err("could not resume process"));
                }
                close(&mut child.stdout_write);
                close(&mut child.stderr_write);
                close(&mut child.stdin_read);
                close(&mut child.stdin_write);
                if let Some(mut file) = stdin_file {
                    let input = stdin.to_vec();
                    thread::spawn(move || {
                        let _ = std::io::Write::write_all(&mut file, &input);
                    });
                }
                let stdout = take_file(&mut child.stdout_read);
                let stderr = take_file(&mut child.stderr_read);
                child.readers = vec![
                    super::spawn_reader(Some(stdout), Arc::clone(&child.out_buf)),
                    super::spawn_reader(Some(stderr), Arc::clone(&child.err_buf)),
                ];
            }
            Ok(child)
        }

        fn blank([out, err]: [CapBuf; 2]) -> Self {
            Self {
                job: ptr::null_mut(),
                process: ptr::null_mut(),
                thread: ptr::null_mut(),
                stdout_read: ptr::null_mut(),
                stderr_read: ptr::null_mut(),
                stdout_write: ptr::null_mut(),
                stderr_write: ptr::null_mut(),
                stdin_read: ptr::null_mut(),
                stdin_write: ptr::null_mut(),
                readers: Vec::new(),
                out_buf: Arc::new(Mutex::new(out)),
                err_buf: Arc::new(Mutex::new(err)),
                console: None,
            }
        }

        fn spawn_pty(launch: &Launch<'_>, bufs: [CapBuf; 2]) -> Result<Self, String> {
            let (mut guard, console, screen) = start_pty(launch)?;
            let mut child = Self::blank(bufs);
            child.job = std::mem::replace(&mut guard.job, ptr::null_mut());
            child.process = std::mem::replace(&mut guard.process, ptr::null_mut());
            child.thread = std::mem::replace(&mut guard.thread, ptr::null_mut());
            child.console = Some(console);
            child.readers = vec![super::spawn_reader(
                Some(TermReader::new(screen)),
                Arc::clone(&child.out_buf),
            )];
            Ok(child)
        }

        /// [`stop_job`], and a moment for the process to be gone.
        fn stop(&mut self, halted: &dyn Fn() -> bool) -> &'static str {
            // SAFETY: the handles are open until `self` drops.
            unsafe {
                let how = stop_job(self.job, self.process, self.console.as_ref(), halted);
                let _ = WaitForSingleObject(self.process, 2_000);
                how
            }
        }

        fn kill(&mut self) {
            unsafe {
                end_job(self.job, self.console.as_ref());
                if !self.process.is_null() {
                    let _ = WaitForSingleObject(self.process, 2_000);
                }
            }
        }

        fn poll(&self) -> Poll {
            unsafe {
                let wait = WaitForSingleObject(self.process, 0);
                if wait == WAIT_TIMEOUT {
                    return Poll::Running;
                }
                if wait != WAIT_OBJECT_0 {
                    return Poll::Failed(os_err("wait failed"));
                }
                let mut code = 0u32;
                if GetExitCodeProcess(self.process, &mut code) == 0 {
                    return Poll::Failed(os_err("exit code failed"));
                }
                if code == STILL_ACTIVE as u32 {
                    Poll::Running
                } else {
                    Poll::Exited(code)
                }
            }
        }

        /// This command as a [`super::BgProc`] for a background task, with
        /// the buffers its readers keep filling. The job, process and thread
        /// move to the task; the pipe ends this side wrote with are closed.
        fn into_bg(
            mut self,
        ) -> (
            super::BgProc,
            Arc<Mutex<super::CapBuf>>,
            Arc<Mutex<super::CapBuf>>,
        ) {
            close(&mut self.stdout_write);
            close(&mut self.stderr_write);
            close(&mut self.stdin_write);
            close(&mut self.stdin_read);
            let job = std::mem::replace(&mut self.job, ptr::null_mut());
            let process = std::mem::replace(&mut self.process, ptr::null_mut());
            let thread = std::mem::replace(&mut self.thread, ptr::null_mut());
            let out_buf = Arc::clone(&self.out_buf);
            let err_buf = Arc::clone(&self.err_buf);
            let console = self.console.take();
            (bg_proc(job, process, thread, console), out_buf, err_buf)
        }

        /// What the command wrote, and whether every reader reached the end.
        /// A process that broke out of the job (or one still in it after the
        /// shell ended) can keep a pipe open: wait a moment, never past Stop,
        /// end the job, and answer with what arrived.
        fn output_split(mut self, stop: &dyn Fn() -> bool) -> (Vec<u8>, Vec<u8>, bool) {
            close(&mut self.stdout_write);
            close(&mut self.stderr_write);
            close(&mut self.stdin_write);
            close(&mut self.stdin_read);
            if self.console.is_some() {
                unsafe { end_job(self.job, self.console.as_ref()) };
            }
            let mut drained = super::drain_readers(&self.readers, stop, super::DRAIN_GRACE);
            if !drained {
                unsafe {
                    if !self.job.is_null() {
                        TerminateJobObject(self.job, 1);
                    }
                }
                drained = super::drain_readers(&self.readers, &|| false, LEFTOVER_GRACE);
            }
            if drained {
                for reader in self.readers.drain(..) {
                    let _ = reader.join();
                }
            }
            (
                super::take_buf(&self.out_buf),
                super::take_buf(&self.err_buf),
                drained,
            )
        }
    }

    impl Drop for JobChild {
        fn drop(&mut self) {
            unsafe {
                end_job(self.job, self.console.as_ref());
                if !self.process.is_null() {
                    TerminateProcess(self.process, 1);
                }
            }
            close(&mut self.thread);
            close(&mut self.process);
            close(&mut self.job);
            close(&mut self.stdout_read);
            close(&mut self.stderr_read);
            close(&mut self.stdout_write);
            close(&mut self.stderr_write);
            close(&mut self.stdin_read);
            close(&mut self.stdin_write);
        }
    }

    fn take_file(handle: &mut HANDLE) -> File {
        let raw = std::mem::replace(handle, ptr::null_mut());
        // The pipe end is exclusively owned from here. Drop closes it.
        unsafe { File::from_raw_handle(raw) }
    }

    fn os_err(prefix: &str) -> String {
        let err = std::io::Error::last_os_error();
        format!("{prefix}: {err}")
    }

    fn close(handle: &mut HANDLE) {
        if !handle.is_null() && *handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(*handle);
            }
            *handle = ptr::null_mut();
        }
    }

    unsafe fn make_pipe() -> Result<(HANDLE, HANDLE), String> {
        unsafe {
            let mut attrs: SECURITY_ATTRIBUTES = std::mem::zeroed();
            attrs.nLength = u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0);
            attrs.bInheritHandle = TRUE;
            attrs.lpSecurityDescriptor = ptr::null_mut();
            let mut read = ptr::null_mut();
            let mut write = ptr::null_mut();
            if CreatePipe(&mut read, &mut write, &attrs, 0) == 0 {
                return Err(os_err("could not create pipe"));
            }
            Ok((read, write))
        }
    }

    unsafe fn hide_inherit(handle: HANDLE) -> Result<(), String> {
        unsafe {
            if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) == 0 {
                return Err(os_err("could not set handle flags"));
            }
            Ok(())
        }
    }

    fn powershell_exe() -> String {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe")
    }

    /// CreateProcess takes 32,767 UTF-16 units for the whole command line.
    pub(super) const CMDLINE_MAX: usize = 32_000;

    /// The PowerShell command line for `command`. A command whose encoded
    /// form won't fit one command line (about 12,000 characters) goes to a
    /// script file that a short bootstrap reads, deletes and runs in the same
    /// scope, instead of failing to start.
    pub(super) fn ps_command_line(
        exe: &str,
        command: &str,
        env: &[(String, String)],
    ) -> Result<String, String> {
        let line = |script: &str| {
            format!(
                "\"{exe}\" -NoProfile -NonInteractive -EncodedCommand {}",
                encode_ps(script)
            )
        };
        let direct = line(&ps_script(command));
        if direct.len() <= CMDLINE_MAX {
            return Ok(direct);
        }
        let dir = env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("TEMP"))
            .map(|(_, v)| std::path::PathBuf::from(v))
            .unwrap_or_else(std::env::temp_dir);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = dir.join(format!(
            "grokhub-cmd-{}-{}.ps1",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let staged = with_exit_epilogue(&format_ps_objects(command));
        std::fs::write(&path, staged.as_bytes())
            .map_err(|err| format!("could not stage a long command: {err}"))?;
        let quoted = path.display().to_string().replace('\'', "''");
        Ok(line(&format!(
            "{PS_PRELUDE}{PS_OPEN_GUARD}$p = '{quoted}'; $s = [IO.File]::ReadAllText($p); try {{ [IO.File]::Delete($p) }} catch {{}}; . ([scriptblock]::Create($s))"
        )))
    }

    fn encode_ps(script: &str) -> String {
        let bytes: Vec<u8> = script
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct WinProc {
        job: usize,
        process: usize,
        thread: usize,
        console: Option<Console>,
    }

    unsafe impl Send for WinProc {}
    unsafe impl Sync for WinProc {}

    impl Drop for WinProc {
        fn drop(&mut self) {
            let mut thread = self.thread as HANDLE;
            let mut process = self.process as HANDLE;
            let mut job = self.job as HANDLE;
            close(&mut thread);
            close(&mut process);
            close(&mut job);
        }
    }

    struct SpawnGuard {
        job: HANDLE,
        process: HANDLE,
        thread: HANDLE,
        stdout_read: HANDLE,
        stderr_read: HANDLE,
        stdout_write: HANDLE,
        stderr_write: HANDLE,
        stdin_read: HANDLE,
        stdin_write: HANDLE,
    }

    impl SpawnGuard {
        fn blank() -> Self {
            Self {
                job: ptr::null_mut(),
                process: ptr::null_mut(),
                thread: ptr::null_mut(),
                stdout_read: ptr::null_mut(),
                stderr_read: ptr::null_mut(),
                stdout_write: ptr::null_mut(),
                stderr_write: ptr::null_mut(),
                stdin_read: ptr::null_mut(),
                stdin_write: ptr::null_mut(),
            }
        }

        /// The started command as a [`super::BgProc`] with no pipes yet.
        fn into_bg(mut self, console: Option<Console>) -> super::BgProc {
            let job = std::mem::replace(&mut self.job, ptr::null_mut());
            let process = std::mem::replace(&mut self.process, ptr::null_mut());
            let thread = std::mem::replace(&mut self.thread, ptr::null_mut());
            bg_proc(job, process, thread, console)
        }
    }

    impl Drop for SpawnGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.job.is_null() {
                    TerminateJobObject(self.job, 1);
                }
                if !self.process.is_null() {
                    TerminateProcess(self.process, 1);
                }
            }
            close(&mut self.thread);
            close(&mut self.process);
            close(&mut self.job);
            close(&mut self.stdout_read);
            close(&mut self.stderr_read);
            close(&mut self.stdout_write);
            close(&mut self.stderr_write);
            close(&mut self.stdin_read);
            close(&mut self.stdin_write);
        }
    }

    pub(super) fn spawn_background(launch: &Launch<'_>) -> Result<super::BgProc, String> {
        let (cwd, command) = (launch.cwd, launch.command);
        if launch.pty {
            let (guard, console, screen) = start_pty(launch)?;
            let mut proc = guard.into_bg(Some(console));
            proc.stdout = Some(Box::new(TermReader::new(screen)));
            return Ok(proc);
        }
        let env: &[(String, String)] = &[];
        let env_block = env_wide(env);
        let mut guard = SpawnGuard::blank();
        unsafe {
            guard.job = new_job()?;
            let (stdout_read, stdout_write) = make_pipe()?;
            let (stderr_read, stderr_write) = make_pipe()?;
            let (stdin_read, stdin_write) = make_pipe()?;
            guard.stdout_read = stdout_read;
            guard.stderr_read = stderr_read;
            guard.stdout_write = stdout_write;
            guard.stderr_write = stderr_write;
            guard.stdin_read = stdin_read;
            guard.stdin_write = stdin_write;
            hide_inherit(guard.stdout_read)?;
            hide_inherit(guard.stderr_read)?;
            hide_inherit(guard.stdin_write)?;
            let exe = powershell_exe();
            let mut cmdline = wide(&ps_command_line(&exe, command, env)?);
            let app = wide(&exe);
            let dir = wide(&super::plain_dir(&cwd.display().to_string()));
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = u32::try_from(std::mem::size_of::<STARTUPINFOW>()).unwrap_or(0);
            si.dwFlags = STARTF_USESTDHANDLES;
            si.hStdInput = guard.stdin_read;
            si.hStdOutput = guard.stdout_write;
            si.hStdError = guard.stderr_write;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let mut flags = CREATE_SUSPENDED | CREATE_NO_WINDOW;
            let env_ptr = env_block_ptr(&env_block, &mut flags);
            let created = create_process(&app, &mut cmdline, flags, env_ptr, &dir, &si, &mut pi);
            if created == 0 {
                return Err(os_err("could not start PowerShell"));
            }
            guard.process = pi.hProcess;
            guard.thread = pi.hThread;
            if AssignProcessToJobObject(guard.job, guard.process) == 0 {
                return Err(os_err("could not assign job"));
            }
            if ResumeThread(guard.thread) == u32::MAX {
                return Err(os_err("could not resume process"));
            }
            close(&mut guard.stdout_write);
            close(&mut guard.stderr_write);
            close(&mut guard.stdin_read);
            close(&mut guard.stdin_write);
        }
        let stdout = take_file(&mut guard.stdout_read);
        let stderr = take_file(&mut guard.stderr_read);
        let mut proc = guard.into_bg(None);
        proc.stdout = Some(Box::new(stdout));
        proc.stderr = Some(Box::new(stderr));
        Ok(proc)
    }

    /// A [`super::BgProc`] that owns `job`, `process` and `thread`.
    fn bg_proc(
        job: HANDLE,
        process: HANDLE,
        thread: HANDLE,
        console: Option<Console>,
    ) -> super::BgProc {
        use std::sync::atomic::AtomicBool;

        let shared = Arc::new(WinProc {
            job: job as usize,
            process: process as usize,
            thread: thread as usize,
            console,
        });
        let armed = Arc::new(AtomicBool::new(shared.job != 0));
        let kill_proc = Arc::clone(&shared);
        let kill: Arc<dyn Fn() + Send + Sync> = Arc::new(move || unsafe {
            let job = kill_proc.job as HANDLE;
            if !job.is_null() {
                TerminateJobObject(job, 1);
            }
        });
        let stop_proc = Arc::clone(&shared);
        let stop: super::Stopper = Arc::new(move || unsafe {
            stop_job(
                stop_proc.job as HANDLE,
                stop_proc.process as HANDLE,
                stop_proc.console.as_ref(),
                &|| false,
            )
        });
        let wait_proc = Arc::clone(&shared);
        let wait: Mutex<Box<dyn FnMut() -> super::WaitPoll + Send>> =
            Mutex::new(Box::new(move || unsafe {
                let process = wait_proc.process as HANDLE;
                let waited = WaitForSingleObject(process, 0);
                if waited == WAIT_TIMEOUT {
                    return super::WaitPoll::Running;
                }
                if waited != WAIT_OBJECT_0 {
                    return super::WaitPoll::Failed(os_err("wait failed"));
                }
                let mut code = 0u32;
                if GetExitCodeProcess(process, &mut code) == 0 {
                    return super::WaitPoll::Failed(os_err("exit code failed"));
                }
                if code == STILL_ACTIVE as u32 {
                    super::WaitPoll::Running
                } else {
                    if let Some(console) = &wait_proc.console {
                        // What is left on it goes with the shell, and the
                        // task's reader reaches the end.
                        end_job(wait_proc.job as HANDLE, Some(console));
                    }
                    super::WaitPoll::Exited(i32::try_from(code).unwrap_or(1))
                }
            }));
        super::BgProc {
            stdout: None,
            stderr: None,
            armed,
            kill,
            stop,
            wait,
        }
    }

    #[cfg(test)]
    fn process_alive(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            ok != 0 && code == STILL_ACTIVE as u32
        }
    }

    #[test]
    fn shell_cancel_kills_the_child_tree() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let dir =
            std::env::temp_dir().join(format!("gh-sh-win-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = concat!(
            "$p = Start-Process -PassThru -WindowStyle Hidden -FilePath $env:ComSpec ",
            "-ArgumentList '/c','ping -n 40 127.0.0.1 >nul'; ",
            "Set-Content -LiteralPath 'child.pid' -Value $p.Id; ",
            "Wait-Process -Id $p.Id"
        );
        let args = serde_json::json!({"command": script, "timeout": 20000});
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let dir_job = dir.clone();
        let worker =
            thread::spawn(move || super::run(&dir_job, &args, &|| flag.load(Ordering::SeqCst)));
        let pidfile = dir.join("child.pid");
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut pid = 0u32;
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(&pidfile) {
                if let Ok(n) = text.trim().parse::<u32>() {
                    if n > 1 {
                        pid = n;
                        break;
                    }
                }
            }
            thread::sleep(POLL);
        }
        assert!(pid > 1, "child pid was not written");
        stop.store(true, Ordering::SeqCst);
        let output = worker.join().expect("shell thread");
        assert!(output.failed, "{}", output.text);
        assert!(output.text.contains("killed"), "{}", output.text);
        let deadline = Instant::now() + Duration::from_secs(10);
        while process_alive(pid) && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        assert!(!process_alive(pid), "child {pid} still alive");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn env_block_ptr_enables_unicode_env_when_extra_is_empty() {
        let block = super::win::env_wide(&[]);
        assert!(
            block.len() > 2,
            "package_age env entries should populate env_wide"
        );
        let mut flags = 0u32;
        let ptr = super::win::env_block_ptr(&block, &mut flags);
        assert!(!ptr.is_null());
        assert_ne!(flags, 0);
    }
}
