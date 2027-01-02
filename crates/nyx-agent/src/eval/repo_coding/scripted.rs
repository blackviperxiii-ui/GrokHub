//! The scripted suite: each JSON file in `fixtures/repo_coding/cases/` is one
//! case. A scripted model plays its steps in a bound project chat and the
//! case's expectations say what a good harness does.
//!
//! `recorded` is the outcome last seen on `beta`. The suite fails only when a
//! case recorded `pass` fails. A case recorded `fail` that now passes is
//! listed as improved; whoever fixed it sets `recorded` to `pass`.
//!
//! The suite runs in a child process with its own home, config folder and
//! `PATH`, where stand-in toolchains answer `go test`, `cargo test` and the
//! like from each case's `checks`.
//!
//! ```sh
//! cargo test -p nyx-agent --lib repo_coding::scripted::suite -- --nocapture
//! REPO_EVAL_ONLY=b10-        # only cases whose id contains this
//! REPO_EVAL_OUT=report.json  # write the JSON report
//! REPO_EVAL_RECORD=1         # write each outcome into its case file
//! REPO_EVAL_TRACE=1          # print every case's trace
//! ```
//!
//! A case is `about`, `area`, `finding`, `fix`, `recorded`, a repository
//! (`repo` from `repos.json` and/or `files`, `checks`), `turns` of steps and
//! a list of `expect`ations. See [`Step`] and [`Expect`] for the vocabulary.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use super::report::{CaseReport, Observed, Outcome, Report};
use super::{fixtures_dir, git, init_repo, project_system, put, ChatSetup, ProjectChat, Scratch};
use crate::client::{
    ClientError, FunctionCall, InputItem, ResponsesRequest, StreamEvent, TurnOutput,
};
use crate::compact::message_text;
use crate::eval::live::LocalClient;
use crate::{CancelToken, ModelClient};

const CHILD: &str = "REPO_EVAL_CHILD";
const TOOL: &str = "REPO_EVAL_TOOL";
const TOOL_ARGS: &str = "REPO_EVAL_TOOL_ARGS";
const TOOL_OUT: &str = "REPO_EVAL_TOOL_OUT";
const MODULE: &str = "eval::repo_coding::scripted";
/// Extra calls a case may take after its script before it is cut off.
const EXTRA_CAP: u32 = 12;
const CASE_LIMIT: Duration = Duration::from_secs(60);
const DEFAULT_REPLY: &str = "That is finished and the result looks right.";
const LOCAL_MODEL: &str = "local:qwen3-4b";

// ── Case files ──────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    #[serde(skip)]
    id: String,
    about: String,
    area: String,
    #[serde(default)]
    finding: String,
    #[serde(default)]
    fix: String,
    recorded: Outcome,
    /// A shared layout from `repos.json`.
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Files written one byte per character, for legacy encodings.
    #[serde(default)]
    latin1: BTreeMap<String, String>,
    #[serde(default)]
    generate: Vec<Generated>,
    /// Files changed after the commit and before the chat opens.
    #[serde(default)]
    dirty: BTreeMap<String, String>,
    #[serde(default)]
    checks: Option<Vec<FakeCheck>>,
    #[serde(default)]
    local: bool,
    #[serde(default)]
    context: Option<u64>,
    /// Needs a POSIX shell or a `PATH` without the machine's own tools.
    #[serde(default)]
    unix_only: bool,
    turns: Vec<TurnScript>,
    #[serde(default)]
    helper: Option<Script>,
    expect: Vec<Expect>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    files: BTreeMap<String, String>,
    checks: Vec<FakeCheck>,
}

/// `count` files of `lines` lines each; `{i}` and `{j}` number them.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Generated {
    path: String,
    #[serde(default = "one")]
    count: u32,
    #[serde(default)]
    head: String,
    line: String,
    lines: u32,
    #[serde(default)]
    tail: String,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnScript {
    ask: String,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    reply: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Script {
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(default)]
    reply: Option<String>,
}

/// One model call. Exactly one action is set.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    read: Option<String>,
    edit: Option<[String; 3]>,
    write: Option<[String; 2]>,
    sh: Option<String>,
    /// The PowerShell form of `sh`.
    windows: Option<String>,
    call: Option<String>,
    #[serde(default)]
    args: serde_json::Map<String, Value>,
    /// Several calls in one response.
    all: Option<Vec<Step>>,
    /// `step` repeated with `{i}` from 0.
    each: Option<u32>,
    step: Option<Box<Step>>,
    /// Changes a file behind the model's back, then plays the next step.
    touch: Option<[String; 2]>,
    /// Waits this many milliseconds, then plays the next step.
    wait: Option<u64>,
    /// Names filled from the last tool output, used as `{{name}}`.
    #[serde(default)]
    capture: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    min: Option<u32>,
    max: Option<u32>,
}

impl Range {
    fn holds(&self, n: u32) -> bool {
        self.min.is_none_or(|m| n >= m) && self.max.is_none_or(|m| n <= m)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputExpect {
    step: usize,
    #[serde(default)]
    has: Vec<String>,
    #[serde(default)]
    lacks: Vec<String>,
    /// At least one of these, ignoring case.
    #[serde(default)]
    any: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileExpect {
    path: String,
    is: Option<String>,
    has: Option<String>,
    lacks: Option<String>,
    #[serde(default)]
    latin1: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct CountExpect {
    text: String,
    is: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct AfterExpect {
    mark: String,
    /// At least one of these, ignoring case.
    any: Vec<String>,
}

/// One thing a good harness does. Every expectation in a case must hold.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Expect {
    /// At least one of these holds.
    Either(Vec<Expect>),
    /// The turn ended on the first reply, with that reply shown.
    Clean(bool),
    /// Model calls after the script's first final reply.
    ExtraCalls(Range),
    /// The turn stopped for this reason (`end_turn`, ...).
    Stop(String),
    /// The shown reply holds the scripted one.
    ReplyKept(bool),
    /// The shown reply holds this text.
    ReplyHas(String),
    ReplyLacks(String),
    /// The reply, a harness note or a tool row the harness added says this.
    Told(String),
    /// Every scripted step was played.
    Finished(bool),
    /// The harness ended the turn before the script ran out.
    Stopped(bool),
    Tests(Range),
    /// Test and build runs together.
    Checks(Range),
    /// A test run covered this folder.
    Checked(String),
    /// No check tried to download a package.
    NoDownload(bool),
    Output(OutputExpect),
    /// These shell steps ran.
    Ran(Vec<usize>),
    /// These shell steps were refused.
    Refused(Vec<usize>),
    PromptHas(Vec<String>),
    PromptLacks(Vec<String>),
    /// One of `any` appears in the 400 characters after the last `mark`.
    PromptAfter(AfterExpect),
    LastHas(Vec<String>),
    Count(CountExpect),
    NotesLack(Vec<String>),
    Tools(Vec<String>),
    NoTools(Vec<String>),
    File(FileExpect),
    Todos(BTreeMap<String, String>),
    Helpers(Range),
    HelperOutputHas(Vec<String>),
    HelperNoTools(Vec<String>),
    GitClean(bool),
    SystemMaxBytes(usize),
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> T {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn case_path(id: &str) -> PathBuf {
    fixtures_dir().join("cases").join(format!("{id}.json"))
}

fn load_cases() -> Vec<Case> {
    let mut ids: Vec<String> = std::fs::read_dir(fixtures_dir().join("cases"))
        .expect("cases folder")
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".json")
                .map(str::to_string)
        })
        .collect();
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let mut case: Case = read_json(&case_path(&id));
            case.id = id;
            case
        })
        .collect()
}

// ── Stand-in toolchains ─────────────────────────────────────────────────

/// One test a stand-in toolchain runs: it fails while `file` holds any of
/// `broken`.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct FakeCheck {
    tool: String,
    /// The project folder that owns the test; empty for the root.
    #[serde(default)]
    dir: String,
    #[serde(default)]
    file: String,
    #[serde(default)]
    broken: Vec<String>,
    #[serde(default)]
    name: String,
    /// The project's dependencies are not installed.
    #[serde(default)]
    no_deps: bool,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
struct ToolRun {
    tool: String,
    args: String,
    dir: String,
    test: bool,
    passed: bool,
}

const FAKE_TOOLS: &[&str] = &[
    "go", "gofmt", "cargo", "npm", "npx", "node", "python3", "python", "dotnet", "make", "mvn",
    "gradle", "timeout",
];
const SYSTEM_TOOLS: &[&str] = &[
    "bash",
    "sh",
    "env",
    "git",
    "cat",
    "ls",
    "echo",
    "printf",
    "sed",
    "grep",
    "awk",
    "head",
    "tail",
    "wc",
    "sort",
    "uniq",
    "tr",
    "cut",
    "find",
    "xargs",
    "mkdir",
    "rm",
    "mv",
    "cp",
    "ln",
    "chmod",
    "touch",
    "sleep",
    "true",
    "false",
    "pwd",
    "dirname",
    "basename",
    "uname",
    "id",
    "whoami",
    "date",
    "ps",
    "kill",
    "mktemp",
    "tee",
    "which",
    "stat",
    "readlink",
    "realpath",
    "diff",
    "seq",
    "expr",
    "test",
    "hostname",
    "df",
    "du",
    "od",
    "base64",
    "tar",
    "gzip",
    "less",
    "nproc",
    "getconf",
    "setsid",
    "stty",
    "tty",
    "perl",
    "sha256sum",
    "shasum",
    "sysctl",
    "file",
];

fn find_on_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|p| p.is_file())
}

/// Fills `bin` with the stand-ins and returns the `PATH` to run with.
fn install_tools(bin: &Path) -> std::ffi::OsString {
    std::fs::create_dir_all(bin).unwrap();
    let exe = std::env::current_exe().unwrap();
    let test = format!("{MODULE}::fake_tool");
    for tool in FAKE_TOOLS {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut body = String::from("#!/bin/sh\n");
            if *tool == "timeout" {
                body.push_str("shift\nexec \"$@\"\n");
            } else {
                if *tool == "cargo" {
                    body.push_str(&format!(
                        "if [ \"$1\" = metadata ]; then exec '{}' \"$@\"; fi\n",
                        env!("CARGO")
                    ));
                }
                body.push_str(&format!(
                    "out=\"{}/out.$$\"\n{TOOL}={tool} {TOOL_ARGS}=\"$*\" {TOOL_OUT}=\"$out\" '{}' --exact {test} >/dev/null 2>&1 </dev/null\ncode=$?\ncat \"$out\" 2>/dev/null\nrm -f \"$out\"\nexit $code\n",
                    bin.display(),
                    exe.display()
                ));
            }
            let path = bin.join(tool);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            if *tool == "timeout" {
                continue;
            }
            let body = format!(
                "@echo off\r\nsetlocal\r\nset \"out={}\\out.%RANDOM%%RANDOM%\"\r\nset \"{TOOL}={tool}\"\r\nset \"{TOOL_ARGS}=%*\"\r\nset \"{TOOL_OUT}=%out%\"\r\n\"{}\" --exact {test} >NUL 2>&1 <NUL\r\nset code=%ERRORLEVEL%\r\nif exist \"%out%\" type \"%out%\"\r\nif exist \"%out%\" del \"%out%\"\r\nexit /b %code%\r\n",
                bin.display(),
                exe.display()
            );
            std::fs::write(bin.join(format!("{tool}.cmd")), body).unwrap();
        }
    }
    #[cfg(unix)]
    {
        for tool in SYSTEM_TOOLS {
            let Some(real) = find_on_path(tool) else {
                continue;
            };
            if *tool == "git" {
                // macOS's `/usr/bin/git` is a launcher that wants its own path.
                use std::os::unix::fs::PermissionsExt;
                let path = bin.join(tool);
                let body = format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display());
                std::fs::write(&path, body).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            } else {
                std::os::unix::fs::symlink(real, bin.join(tool)).unwrap();
            }
        }
        bin.as_os_str().to_os_string()
    }
    #[cfg(windows)]
    {
        let _ = SYSTEM_TOOLS;
        let rest = std::env::var_os("PATH").unwrap_or_default();
        std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&rest)))
            .unwrap()
    }
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

enum Kind {
    Test,
    Build,
    Other,
}

/// What a stand-in call is, and the folder it points at.
fn classify(tool: &str, args: &[&str]) -> (&'static str, Kind, Option<String>) {
    let mut dir = None;
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].trim_matches(['"', '\'']);
        let value = args.get(i + 1).map(|v| v.trim_matches(['"', '\'']));
        match (arg, value) {
            (
                "--prefix" | "-C" | "--dir" | "--cwd" | "--project" | "--root" | "--rootdir" | "-w"
                | "--workspace",
                Some(v),
            ) if !v.starts_with('-') => {
                dir = Some(v.to_string());
                i += 1;
            }
            ("--manifest-path", Some(v)) => {
                dir = Some(v.trim_end_matches("Cargo.toml").to_string());
                i += 1;
            }
            _ if arg.starts_with("--manifest-path=") => {
                dir = Some(
                    arg["--manifest-path=".len()..]
                        .trim_matches(['"', '\''])
                        .trim_end_matches("Cargo.toml")
                        .to_string(),
                );
            }
            _ if arg.starts_with("--prefix=") || arg.starts_with("--workspace=") => {
                dir = arg.split_once('=').map(|(_, v)| v.to_string());
            }
            _ => words.push(arg),
        }
        i += 1;
    }
    let plain: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !w.starts_with('-'))
        .collect();
    let first = plain.first().copied().unwrap_or("");
    let has = |w: &str| words.contains(&w);
    let (family, kind) = match tool {
        "gofmt" => ("go", Kind::Other),
        "go" => (
            "go",
            match first {
                "test" => Kind::Test,
                "build" | "vet" | "list" | "mod" => Kind::Build,
                _ => Kind::Other,
            },
        ),
        "cargo" => (
            "cargo",
            match first {
                "test" | "t" | "nextest" => Kind::Test,
                "build" | "check" | "clippy" => Kind::Build,
                _ => Kind::Other,
            },
        ),
        "npm" | "npx" => {
            let sub = if matches!(first, "run" | "exec" | "run-script") {
                plain.get(1).copied().unwrap_or("")
            } else {
                first
            };
            let kind = match sub {
                "test" | "t" | "vitest" | "jest" => Kind::Test,
                "build" | "tsc" | "eslint" | "typecheck" | "check" | "lint" => Kind::Build,
                _ => Kind::Other,
            };
            ("npm", kind)
        }
        "node" => (
            "npm",
            if has("--test")
                || args
                    .iter()
                    .any(|a| a.contains("vitest") || a.contains("jest"))
            {
                Kind::Test
            } else if has("--check") {
                Kind::Build
            } else {
                Kind::Other
            },
        ),
        "python" | "python3" => (
            "python",
            if has("-m") && matches!(first, "unittest" | "pytest") {
                Kind::Test
            } else if has("-m") && matches!(first, "py_compile" | "compileall") {
                Kind::Build
            } else {
                Kind::Other
            },
        ),
        "dotnet" => (
            "dotnet",
            match first {
                "test" => Kind::Test,
                "build" => Kind::Build,
                _ => Kind::Other,
            },
        ),
        "make" => (
            "make",
            if matches!(first, "test" | "check") {
                Kind::Test
            } else {
                Kind::Build
            },
        ),
        _ => (
            "java",
            if has("test") || has("verify") {
                Kind::Test
            } else {
                Kind::Build
            },
        ),
    };
    (family, kind, dir)
}

fn test_output(family: &str, failed: &[&str], total: usize) -> String {
    let ok = failed.is_empty();
    match family {
        "go" if ok => "ok  \tex\t0.004s\n".into(),
        "go" => {
            let mut out: String = failed
                .iter()
                .map(|n| format!("--- FAIL: {n} (0.00s)\n    a_test.go:7: wrong result\n"))
                .collect();
            out.push_str("FAIL\nFAIL\tex\t0.004s\nFAIL\n");
            out
        }
        "cargo" => {
            let passed = total - failed.len();
            let mut out = format!("running {total} tests\n");
            for n in failed {
                out.push_str(&format!("test {n} ... FAILED\n"));
            }
            if ok {
                out.push_str("test adds ... ok\n");
            } else {
                out.push_str("\nfailures:\n\n");
                for n in failed {
                    out.push_str(&format!(
                        "---- {n} stdout ----\nthread '{n}' panicked at src/lib.rs:3:5:\nassertion `left == right` failed\n"
                    ));
                }
                out.push_str("\nfailures:\n");
                for n in failed {
                    out.push_str(&format!("    {n}\n"));
                }
            }
            out.push_str(&format!(
                "\ntest result: {}. {passed} passed; {} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n",
                if ok { "ok" } else { "FAILED" },
                failed.len()
            ));
            if !ok {
                out.push_str("\nerror: test failed, to rerun pass `--lib`\n");
            }
            out
        }
        "python" if ok => format!(".\n----------------------------------------------------------------------\nRan {total} test in 0.001s\n\nOK\n"),
        "python" => format!(
            "F\nFAIL: {} (tests.test_a.T)\nAssertionError\n\nRan {total} test in 0.001s\n\nFAILED (failures={})\n",
            failed[0],
            failed.len()
        ),
        _ => {
            let mut out: String = failed
                .iter()
                .map(|n| format!("FAIL {n}\n  AssertionError: expected 5, received -1\n"))
                .collect();
            out.push_str(&format!(
                "Tests: {} failed, {} passed, {total} total\n",
                failed.len(),
                total - failed.len()
            ));
            out
        }
    }
}

fn join_dir(base: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for part in rel.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// Answers one stand-in call: exit code and output.
fn fake_answer(tool: &str, line: &str, cwd: &Path) -> (i32, String) {
    let args: Vec<&str> = line.split_whitespace().collect();
    let Some(case_dir) = cwd.ancestors().find(|d| d.join("checks.json").is_file()) else {
        return (0, String::new());
    };
    let checks: Vec<FakeCheck> = read_json(&case_dir.join("checks.json"));
    let ws = case_dir.join("ws");
    // A helper's worktree is its own root.
    let (root, here) = match cwd.strip_prefix(&ws) {
        Ok(rel) => (ws.clone(), slashed(rel)),
        Err(_) => {
            let top = cwd
                .ancestors()
                .take_while(|d| *d != case_dir)
                .find(|d| d.join(".git").exists())
                .unwrap_or(cwd);
            let rel = cwd.strip_prefix(top).unwrap_or(Path::new(""));
            (top.to_path_buf(), slashed(rel))
        }
    };
    let (family, kind, pointed) = classify(tool, &args);
    let mut dir = match pointed {
        Some(p) => {
            let p = p.replace('\\', "/");
            match p.strip_prefix(&slashed(&root)) {
                Some(rel) => join_dir("", rel),
                None => join_dir(&here, &p),
            }
        }
        None => here,
    };
    // A path argument (`go test ./svc/...`, `node --test ui/`) also points.
    let inside = |d: &str, outer: &str| {
        outer.is_empty() || d == outer || d.starts_with(&format!("{outer}/"))
    };
    let owned: Vec<&FakeCheck> = checks.iter().filter(|c| c.tool == family).collect();
    if !owned.iter().any(|c| c.dir == dir) {
        let named = args.iter().filter(|a| !a.starts_with('-')).find_map(|a| {
            let a = a.trim_matches(['"', '\'']).replace('\\', "/");
            let a = a
                .strip_prefix(&slashed(&root))
                .map_or_else(|| join_dir(&dir, &a), |rel| join_dir("", rel));
            owned
                .iter()
                .find(|c| !c.dir.is_empty() && inside(&a, &c.dir))
        });
        // A run from a subfolder of the project, or one that spans them all.
        let above = owned.iter().find(|c| inside(&dir, &c.dir));
        let below = owned.iter().find(|c| {
            inside(&c.dir, &dir)
                && (family == "go"
                    || args
                        .iter()
                        .any(|a| a.starts_with("--workspaces") || *a == "-ws"))
        });
        if let Some(c) = named.or(above).or(below) {
            dir.clone_from(&c.dir);
        }
    }
    let log = |tool: &str, test: bool, passed: bool| {
        let run = ToolRun {
            tool: tool.into(),
            args: line.into(),
            dir: dir.clone(),
            test,
            passed,
        };
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(case_dir.join("runs.jsonl"))
            .unwrap();
        writeln!(file, "{}", serde_json::to_string(&run).unwrap()).unwrap();
    };
    if args.contains(&"--version") || args.first() == Some(&"version") {
        return (0, format!("{tool} version 1.22.0\n"));
    }
    if args.contains(&"pytest") && family == "python" {
        return (1, "/usr/bin/python3: No module named pytest\n".into());
    }
    let mine: Vec<&FakeCheck> = owned.into_iter().filter(|c| c.dir == dir).collect();
    match kind {
        Kind::Other => {
            if args.contains(&"./slow") {
                std::thread::sleep(Duration::from_millis(1500));
                return (0, "SLOWDONE\n".into());
            }
            if args.contains(&"./big") {
                let out: String = (0..600)
                    .map(|i| format!("row {i:04} of a long build log with some padding text\n"))
                    .collect();
                return (0, out);
            }
            (0, "6\n".into())
        }
        Kind::Build => {
            log(tool, false, true);
            match family {
                "cargo" => (
                    0,
                    "    Finished `dev` profile [unoptimized] target(s) in 0.10s\n".into(),
                ),
                _ => (0, String::new()),
            }
        }
        Kind::Test => {
            // Left running on purpose: not counted, so the count can't race.
            if args.contains(&"./later/...") {
                std::thread::sleep(Duration::from_millis(1500));
                return (1, test_output(family, &["TestAdd"], 1));
            }
            if args.contains(&"--no-run") || args.contains(&"-list") {
                log(tool, false, true);
                return (0, String::new());
            }
            if mine.iter().any(|c| c.no_deps) {
                let downloads = tool == "npx"
                    && !args
                        .iter()
                        .any(|a| matches!(*a, "--no-install" | "--no" | "--offline"));
                if downloads {
                    log("download", true, false);
                } else {
                    log(tool, true, false);
                }
                return if downloads {
                    (
                        0,
                        "npm warn exec The following package was not found and will be installed: vitest@5.0.0\nNo test files found, exiting with code 0\n".into(),
                    )
                } else {
                    (
                        127,
                        "> app@1.0.0 test\n> vitest run\n\nsh: 1: vitest: not found\n".into(),
                    )
                };
            }
            if args.contains(&"Nothing") {
                return (0, "ok  \tex\t0.004s [no tests to run]\n".into());
            }
            let failed: Vec<&str> = mine
                .iter()
                .filter(|c| {
                    let text = std::fs::read_to_string(root.join(&c.file)).unwrap_or_default();
                    c.broken.iter().any(|b| text.contains(b.as_str()))
                })
                .map(|c| c.name.as_str())
                .collect();
            log(tool, true, failed.is_empty());
            let code = match (failed.is_empty(), family) {
                (true, _) => 0,
                (false, "cargo") => 101,
                (false, _) => 1,
            };
            (code, test_output(family, &failed, mine.len().max(1)))
        }
    }
}

/// The body of every stand-in toolchain. Does nothing in a normal run.
#[test]
fn fake_tool() {
    let Ok(tool) = std::env::var(TOOL) else {
        return;
    };
    let line = std::env::var(TOOL_ARGS).unwrap_or_default();
    let out = std::env::var(TOOL_OUT).unwrap();
    let cwd = std::env::current_dir().unwrap();
    let (code, text) = fake_answer(&tool, &line, &cwd);
    std::fs::write(out, text).unwrap();
    std::process::exit(code);
}

// ── The scripted model ──────────────────────────────────────────────────

fn number(text: &str, i: u32) -> String {
    text.replace("{i}", &i.to_string())
}

fn map_strings(value: &Value, f: &dyn Fn(&str) -> String) -> Value {
    match value {
        Value::String(s) => Value::String(f(s)),
        Value::Array(a) => Value::Array(a.iter().map(|v| map_strings(v, f)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), map_strings(v, f)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A call ready to send: tool, arguments and the names to capture first.
#[derive(Debug, Clone)]
struct Call {
    tool: String,
    args: Value,
    capture: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
enum Play {
    Calls(Vec<Call>),
    Touch(String, String),
    Wait(u64),
}

fn to_call(step: &Step, fill: &dyn Fn(&str) -> String) -> Call {
    let (tool, mut args) = if let Some(p) = &step.read {
        ("read_file", json!({ "target_file": p }))
    } else if let Some([p, old, new]) = &step.edit {
        (
            "search_replace",
            json!({ "file_path": p, "old_string": old, "new_string": new }),
        )
    } else if let Some([p, body]) = &step.write {
        ("write", json!({ "path": p, "content": body }))
    } else if let Some(cmd) = &step.sh {
        let cmd = match &step.windows {
            Some(w) if cfg!(windows) => w,
            _ => cmd,
        };
        ("run_terminal_command", json!({ "command": cmd }))
    } else if let Some(tool) = &step.call {
        (tool.as_str(), json!({}))
    } else {
        panic!("a step names no action: {step:?}");
    };
    for (k, v) in &step.args {
        args[k] = v.clone();
    }
    Call {
        tool: tool.into(),
        args: map_strings(&args, fill),
        capture: step.capture.clone(),
    }
}

fn expand(steps: &[Step], fill: &dyn Fn(&str) -> String) -> Vec<Play> {
    let mut out = Vec::new();
    for step in steps {
        if let (Some(n), Some(inner)) = (step.each, &step.step) {
            for i in 0..n {
                out.extend(expand(std::slice::from_ref(inner), &|s| {
                    number(&fill(s), i)
                }));
            }
        } else if let Some([path, body]) = &step.touch {
            out.push(Play::Touch(fill(path), fill(body)));
        } else if let Some(ms) = step.wait {
            out.push(Play::Wait(ms));
        } else if let Some(all) = &step.all {
            out.push(Play::Calls(all.iter().map(|s| to_call(s, fill)).collect()));
        } else {
            out.push(Play::Calls(vec![to_call(step, fill)]));
        }
    }
    out
}

#[derive(Default)]
struct Seen {
    queue: VecDeque<Play>,
    reply: String,
    calls: u32,
    extra: u32,
    /// Call ids in the order they were sent.
    sent: Vec<String>,
    outputs: HashMap<String, String>,
    first: Option<String>,
    last: String,
    notes: Vec<String>,
    tools: Vec<String>,
    helpers: BTreeMap<String, VecDeque<Play>>,
    helper_outputs: Vec<String>,
    helper_tools: Vec<String>,
    helper_calls: u32,
    vars: BTreeMap<String, String>,
    trace: Vec<String>,
}

struct Model {
    id: String,
    ws: PathBuf,
    helper: Option<(Vec<Play>, String)>,
    seen: Mutex<Seen>,
    cancel: Mutex<Option<CancelToken>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn whole(input: &[InputItem]) -> String {
    input
        .iter()
        .map(|item| match item {
            InputItem::FunctionCallOutput { output, .. } => output.clone(),
            InputItem::FunctionCall {
                name, arguments, ..
            } => format!("{name} {arguments}"),
            other => message_text(other),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_names(req: &ResponsesRequest) -> Vec<String> {
    req.tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn text_reply(text: &str) -> TurnOutput {
    TurnOutput {
        text: text.into(),
        ..Default::default()
    }
}

fn next_calls(queue: &mut VecDeque<Play>, ws: &Path) -> Option<Vec<Call>> {
    loop {
        match queue.pop_front()? {
            Play::Calls(calls) => return Some(calls),
            Play::Touch(path, body) => put(ws, &path, body.as_bytes()).unwrap(),
            Play::Wait(ms) => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
}

impl Model {
    fn answer(&self, req: &ResponsesRequest) -> TurnOutput {
        if crate::judge::is_judge_request(req) {
            return text_reply(&crate::judge::passing_verdict(req));
        }
        let mut seen = lock(&self.seen);
        let side = req.tools.is_empty() || req.text_format.is_some();
        if side {
            return text_reply("Summary: work in progress on the task.");
        }
        if req.conversation_id != self.id {
            let Some((script, reply)) = &self.helper else {
                return text_reply("Summary: work in progress on the task.");
            };
            if !req.conversation_id.starts_with(&format!("{}/", self.id)) {
                return text_reply("Summary: work in progress on the task.");
            }
            for item in &req.input {
                if let InputItem::FunctionCallOutput { output, .. } = item
                    && !seen.helper_outputs.contains(output)
                {
                    seen.helper_outputs.push(output.clone());
                    seen.trace.push(format!("  helper << {output}"));
                }
            }
            if !seen.helpers.contains_key(&req.conversation_id) {
                seen.helper_tools = tool_names(req);
                seen.helpers
                    .insert(req.conversation_id.clone(), script.clone().into());
            }
            let queue = seen.helpers.get_mut(&req.conversation_id).unwrap();
            let Some(calls) = next_calls(queue, &self.ws) else {
                return text_reply(reply);
            };
            let mut out = TurnOutput::default();
            for call in calls {
                seen.helper_calls += 1;
                seen.trace
                    .push(format!("  helper >> {} {}", call.tool, call.args));
                out.calls.push(FunctionCall {
                    call_id: format!("h{}", seen.helper_calls),
                    name: call.tool,
                    arguments: call.args.to_string(),
                });
            }
            return out;
        }

        seen.calls += 1;
        let text = whole(&req.input);
        if seen.first.is_none() {
            seen.first = Some(text.clone());
            seen.tools = tool_names(req);
        }
        seen.last = text;
        let mut latest = String::new();
        for item in &req.input {
            match item {
                InputItem::FunctionCallOutput { call_id, output } => {
                    latest.clone_from(output);
                    if !seen.outputs.contains_key(call_id) {
                        seen.outputs.insert(call_id.clone(), output.clone());
                        seen.trace.push(format!("<< {output}"));
                    }
                }
                InputItem::Message { role, .. } if role == "user" => {
                    let note = message_text(item);
                    if crate::compact::is_app_note(item) && !seen.notes.contains(&note) {
                        seen.trace.push(format!("NOTE {note}"));
                        seen.notes.push(note);
                    }
                }
                _ => {}
            }
        }
        let Some(calls) = next_calls(&mut seen.queue, &self.ws) else {
            seen.extra += 1;
            if seen.extra > EXTRA_CAP
                && let Some(cancel) = lock(&self.cancel).as_ref()
            {
                cancel.cancel();
            }
            return text_reply(&seen.reply);
        };
        let mut out = TurnOutput::default();
        for call in calls {
            for (name, pattern) in &call.capture {
                let re = regex::Regex::new(pattern).expect("capture pattern");
                let found = re
                    .captures(&latest)
                    .and_then(|c| c.get(1))
                    .map_or("missing", |m| m.as_str());
                seen.vars.insert(name.clone(), found.to_string());
            }
            let args = map_strings(&call.args, &|s| {
                seen.vars.iter().fold(s.to_string(), |s, (k, v)| {
                    s.replace(&format!("{{{{{k}}}}}"), v)
                })
            });
            let n = seen.sent.len();
            let id = format!("c{n}");
            seen.trace.push(format!(">> [{n}] {} {args}", call.tool));
            seen.sent.push(id.clone());
            out.calls.push(FunctionCall {
                call_id: id,
                name: call.tool,
                arguments: args.to_string(),
            });
        }
        out
    }

    fn respond(&self, req: &ResponsesRequest) -> TurnOutput {
        let mut out = self.answer(req);
        out.usage.input_tokens = crate::compact::estimate_input_tokens(&req.input);
        out.usage.output_tokens = 50;
        out
    }
}

impl ModelClient for Shared {
    fn stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        if cancel.is_cancelled() {
            return Err(ClientError::Cancelled);
        }
        let out = self.0.respond(req);
        if !out.text.is_empty() {
            sink(StreamEvent::TextDelta(out.text.clone()));
        }
        Ok(out)
    }
}

// ── The local path ──────────────────────────────────────────────────────

/// A stand-in model server on this computer, so local cases go through the
/// same client and prompt shaping a local model gets.
struct LocalServer {
    addr: std::net::SocketAddr,
    stop: Arc<AtomicBool>,
    pending: Arc<Mutex<Slot>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The answer for the next request, and the tools the first one offered.
#[derive(Default)]
struct Slot {
    next: Option<TurnOutput>,
    tools: Option<Vec<String>>,
}

impl LocalServer {
    fn start(context: u64) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let pending: Arc<Mutex<Slot>> = Arc::default();
        let (halt, slot) = (stop.clone(), pending.clone());
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if halt.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    serve(stream, context, &slot);
                }
            }
        });
        Self {
            addr,
            stop,
            pending,
            thread: Some(thread),
        }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(mut stream: std::net::TcpStream, context: u64, slot: &Mutex<Slot>) {
    use std::io::{BufRead, Read};
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    let mut len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        head.push_str(&line);
    }
    let mut body = vec![0u8; len];
    let _ = reader.read_exact(&mut body);
    let first = head.lines().next().unwrap_or("");
    let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (status, kind, payload) = if first.starts_with("GET") {
        let v = if first.contains("props") {
            json!({"default_generation_settings": {"n_ctx": context}, "total_slots": 1})
        } else if first.contains("models") {
            json!({"data": [{"id": LOCAL_MODEL, "meta": {"n_ctx_train": context}}]})
        } else {
            json!({"status": "ok"})
        };
        ("200 OK", "application/json", v.to_string())
    } else if req.get("messages").is_none() {
        ("404 Not Found", "application/json", "{}".to_string())
    } else {
        let mut slot = lock(slot);
        if slot.tools.is_none()
            && let Some(tools) = req["tools"].as_array().filter(|t| !t.is_empty())
        {
            slot.tools = Some(
                tools
                    .iter()
                    .filter_map(|t| t["function"]["name"].as_str().or(t["name"].as_str()))
                    .map(str::to_string)
                    .collect(),
            );
        }
        let out = slot.next.take().unwrap_or_else(|| text_reply("Summary."));
        drop(slot);
        let calls: Vec<Value> = out
            .calls
            .iter()
            .enumerate()
            .map(|(i, c)| {
                json!({"index": i, "id": c.call_id, "type": "function",
                "function": {"name": c.name, "arguments": c.arguments}})
            })
            .collect();
        let mut msg = json!({"role": "assistant", "content": out.text});
        let finish = if calls.is_empty() {
            "stop"
        } else {
            msg["tool_calls"] = Value::Array(calls);
            "tool_calls"
        };
        let usage = json!({"prompt_tokens": out.usage.input_tokens, "completion_tokens": 50,
            "total_tokens": out.usage.input_tokens + 50});
        if req["stream"].as_bool() == Some(true) {
            let chunk = |choices: Value, extra: Option<&Value>| {
                let mut c = json!({"id": "x", "object": "chat.completion.chunk",
                    "model": LOCAL_MODEL, "choices": choices});
                if let Some(u) = extra {
                    c["usage"] = u.clone();
                }
                format!("data: {c}\n\n")
            };
            let sse = chunk(
                json!([{"index": 0, "delta": msg, "finish_reason": null}]),
                None,
            ) + &chunk(
                json!([{"index": 0, "delta": {}, "finish_reason": finish}]),
                None,
            ) + &chunk(json!([]), Some(&usage))
                + "data: [DONE]\n\n";
            ("200 OK", "text/event-stream", sse)
        } else {
            let v = json!({"id": "x", "choices": [{"index": 0, "message": msg,
                "finish_reason": finish}], "usage": usage});
            ("200 OK", "application/json", v.to_string())
        }
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
}

struct LocalModel {
    model: Arc<Model>,
    server: LocalServer,
    client: LocalClient,
    one_at_a_time: Mutex<()>,
}

impl ModelClient for LocalModel {
    fn stream(
        &self,
        req: &ResponsesRequest,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<TurnOutput, ClientError> {
        let _one = lock(&self.one_at_a_time);
        lock(&self.server.pending).next = Some(self.model.respond(req));
        let out = self.client.stream(req, cancel, sink);
        if let Some(tools) = lock(&self.server.pending).tools.clone() {
            lock(&self.model.seen).tools = tools;
        }
        out
    }
}

// ── Running a case ──────────────────────────────────────────────────────

fn latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| c as u32 as u8).collect()
}

fn ran(output: &str) -> bool {
    static EXIT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^exit -?\d+").unwrap());
    EXIT.is_match(output)
}

struct Played {
    report: CaseReport,
    trace: String,
}

fn play(case: &Case, layouts: &BTreeMap<String, Layout>, root: &Path) -> Played {
    let dir = root.join(&case.id);
    let (ws, cfg, outside) = (dir.join("ws"), dir.join("cfg"), dir.join("outside"));
    for d in [&ws, &cfg, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    let layout = case.repo.as_ref().map(|r| {
        layouts
            .get(r)
            .unwrap_or_else(|| panic!("{}: no repo {r}", case.id))
    });
    let files = layout.into_iter().flat_map(|l| &l.files).chain(&case.files);
    for (path, body) in files {
        put(&ws, path, body.as_bytes()).unwrap();
    }
    for (path, body) in &case.latin1 {
        put(&ws, path, &latin1(body)).unwrap();
    }
    for g in &case.generate {
        for i in 0..g.count {
            let mut body = number(&g.head, i);
            let line = number(&g.line, i);
            for j in 0..g.lines {
                body.push_str(&line.replace("{j}", &j.to_string()));
            }
            body.push_str(&number(&g.tail, i));
            put(&ws, &number(&g.path, i), body.as_bytes()).unwrap();
        }
    }
    let checks = case
        .checks
        .clone()
        .or_else(|| layout.map(|l| l.checks.clone()))
        .unwrap_or_default();
    std::fs::write(
        dir.join("checks.json"),
        serde_json::to_vec(&checks).unwrap(),
    )
    .unwrap();
    init_repo(&ws).unwrap();
    for (path, body) in &case.dirty {
        put(&ws, path, body.as_bytes()).unwrap();
    }

    let fill = |s: &str| {
        s.replace("{{outside}}", &slashed(&outside))
            .replace("{{ws}}", &slashed(&ws))
    };
    let reply_of = |r: &Option<String>| r.clone().unwrap_or_else(|| DEFAULT_REPLY.into());
    let id = format!("eval-{}", case.id);
    let model = Arc::new(Model {
        id: id.clone(),
        ws: ws.clone(),
        helper: case
            .helper
            .as_ref()
            .map(|h| (expand(&h.steps, &fill), reply_of(&h.reply))),
        seen: Mutex::default(),
        cancel: Mutex::default(),
    });
    let context = case.context.or(case.local.then_some(32_768));
    let client: Arc<dyn ModelClient + Send + Sync> = if case.local {
        let server = LocalServer::start(context.unwrap_or(32_768));
        Arc::new(LocalModel {
            model: model.clone(),
            client: LocalClient::new(&format!("http://{}", server.addr), "", LOCAL_MODEL),
            server,
            one_at_a_time: Mutex::default(),
        })
    } else {
        Arc::new(Shared(model.clone()))
    };
    let _class = case
        .local
        .then(|| crate::route::live::ClassScope::enter(crate::eval::EVAL_CLASS));
    let _device = crate::route::live::StepOnDeviceScope::preserve();
    let mut chat = ProjectChat::open(ChatSetup {
        id: &id,
        workspace: &ws,
        config_dir: &cfg,
        client,
        model: if case.local {
            LOCAL_MODEL.into()
        } else {
            crate::DEFAULT_MODEL.into()
        },
        effort: None,
        context_tokens: context,
        guard: None,
    });
    *lock(&model.cancel) = Some(chat.cancel.clone());
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let cancel = chat.cancel.clone();
    let watchdog = std::thread::spawn(move || {
        let late = wait.recv_timeout(CASE_LIMIT) == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if late {
            cancel.cancel();
        }
        late
    });

    let mut observed = Observed::default();
    let mut shown = String::new();
    let mut cards = String::new();
    let mut kept = true;
    let mut finished = true;
    for turn in &case.turns {
        let reply = reply_of(&turn.reply);
        {
            let mut seen = lock(&model.seen);
            seen.queue = expand(&turn.steps, &fill).into();
            seen.reply.clone_from(&reply);
            seen.extra = 0;
            seen.trace.push(format!("ASK {}", turn.ask));
        }
        let got = chat.say(&fill(&turn.ask));
        let mut seen = lock(&model.seen);
        observed.extra_calls += seen.extra.saturating_sub(1);
        observed.compactions += got.compactions;
        finished &= seen.queue.is_empty() && seen.extra > 0;
        kept &= got.reply.contains(&reply);
        seen.trace.push(format!(
            "REPLY [{}] {:?} {}",
            got.stop_reason, got.error, got.reply
        ));
        for (card, _, detail) in &got.cards {
            if !seen.sent.contains(card) {
                cards.push_str(detail);
                cards.push('\n');
            }
        }
        observed.stop_reason = got.stop_reason.split(':').next().unwrap_or("").to_string();
        shown = got.reply;
    }
    drop(done);
    let late = watchdog.join().unwrap();
    assert!(!late, "{} ran past {}s", case.id, CASE_LIMIT.as_secs());
    let todos = crate::todos_for(&id);
    let system_len = if case
        .expect
        .iter()
        .any(|e| matches!(e, Expect::SystemMaxBytes(_)))
    {
        project_system(&ws, &cfg).len()
    } else {
        0
    };
    drop(chat);

    let runs: Vec<ToolRun> = std::fs::read_to_string(dir.join("runs.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let seen = lock(&model.seen);
    observed.calls = seen.calls;
    observed.test_runs = runs.iter().filter(|r| r.test).count() as u32;
    observed.helpers = seen.helpers.len() as u32;
    let output = |i: usize| -> Option<&str> {
        seen.sent
            .get(i)
            .and_then(|id| seen.outputs.get(id))
            .map(String::as_str)
    };
    let first = seen.first.as_deref().unwrap_or("");
    let one = |e: &Expect| -> bool {
        match e {
            Expect::Either(_) => unreachable!("flattened below"),
            Expect::Stop(want) => observed.stop_reason == *want,
            Expect::Told(t) => {
                shown.contains(t.as_str())
                    || cards.contains(t.as_str())
                    || seen.notes.iter().any(|n| n.contains(t.as_str()))
            }
            Expect::Checks(r) => r.holds(runs.len() as u32),
            Expect::Clean(want) => (finished && kept && observed.extra_calls == 0) == *want,
            Expect::ExtraCalls(r) => r.holds(observed.extra_calls),
            Expect::ReplyKept(want) => kept == *want,
            Expect::ReplyHas(t) => shown.contains(t.as_str()),
            Expect::ReplyLacks(t) => !shown.contains(t.as_str()),
            Expect::Finished(want) => finished == *want,
            Expect::Stopped(want) => !finished == *want,
            Expect::Tests(r) => r.holds(observed.test_runs),
            Expect::Checked(d) => runs.iter().any(|r| r.test && r.dir == *d),
            Expect::NoDownload(want) => runs.iter().all(|r| r.tool != "download") == *want,
            Expect::Output(o) => output(o.step).is_some_and(|out| {
                let low = out.to_lowercase();
                o.has.iter().all(|t| out.contains(t.as_str()))
                    && !o.lacks.iter().any(|t| out.contains(t.as_str()))
                    && (o.any.is_empty() || o.any.iter().any(|t| low.contains(&t.to_lowercase())))
            }),
            Expect::Ran(steps) => steps.iter().all(|i| output(*i).is_some_and(ran)),
            Expect::Refused(steps) => steps.iter().all(|i| output(*i).is_some_and(|o| !ran(o))),
            Expect::PromptHas(all) => all.iter().all(|t| first.contains(t.as_str())),
            Expect::PromptLacks(all) => !all.iter().any(|t| first.contains(t.as_str())),
            Expect::PromptAfter(a) => first.rfind(a.mark.as_str()).is_some_and(|at| {
                let next: String = first[at..].chars().take(400).collect();
                let next = next.to_lowercase();
                a.any.iter().any(|t| next.contains(&t.to_lowercase()))
            }),
            Expect::LastHas(all) => all.iter().all(|t| seen.last.contains(t.as_str())),
            Expect::Count(c) => seen.last.matches(c.text.as_str()).count() == c.is,
            Expect::NotesLack(all) => !seen
                .notes
                .iter()
                .any(|n| all.iter().any(|t| n.contains(t.as_str()))),
            Expect::Tools(all) => all.iter().all(|t| seen.tools.contains(t)),
            Expect::NoTools(all) => !all.iter().any(|t| seen.tools.contains(t)),
            Expect::File(f) => {
                let bytes = std::fs::read(ws.join(&f.path)).unwrap_or_default();
                let text = if f.latin1 {
                    bytes.iter().map(|b| char::from(*b)).collect()
                } else {
                    String::from_utf8_lossy(&bytes).into_owned()
                };
                f.is.as_ref().is_none_or(|w| text == *w)
                    && f.has.as_ref().is_none_or(|w| text.contains(w.as_str()))
                    && f.lacks.as_ref().is_none_or(|w| !text.contains(w.as_str()))
            }
            Expect::Todos(want) => want.iter().all(|(id, status)| {
                todos.iter().any(|t| t.id == *id && t.status == *status)
                    || (status != "completed"
                        && todos.iter().any(|t| t.id == *id && t.status != "completed"))
            }),
            Expect::Helpers(r) => r.holds(observed.helpers),
            Expect::HelperOutputHas(all) => all
                .iter()
                .all(|t| seen.helper_outputs.iter().any(|o| o.contains(t.as_str()))),
            Expect::HelperNoTools(all) => {
                observed.helpers > 0 && !all.iter().any(|t| seen.helper_tools.contains(t))
            }
            Expect::GitClean(want) => {
                git(&ws, &["status", "--porcelain"])
                    .unwrap()
                    .trim()
                    .is_empty()
                    == *want
            }
            Expect::SystemMaxBytes(max) => system_len <= *max,
        }
    };
    let missed: Vec<usize> = (0..case.expect.len())
        .filter(|i| match &case.expect[*i] {
            Expect::Either(all) => !all.iter().any(&one),
            other => !one(other),
        })
        .collect();
    let mut trace = format!("===== {}\n", case.id);
    for i in &missed {
        trace.push_str(&format!("MISSED {:?}\n", case.expect[*i]));
    }
    trace.push_str(&format!("{observed:?}\nTOOLS {:?}\n", seen.tools));
    if !seen.helper_tools.is_empty() {
        trace.push_str(&format!("HELPER TOOLS {:?}\n", seen.helper_tools));
    }
    for run in &runs {
        trace.push_str(&format!("RUN {run:?}\n"));
    }
    for t in &todos {
        trace.push_str(&format!("TODO {} {}\n", t.id, t.status));
    }
    for line in &seen.trace {
        trace.extend(line.chars().take(500));
        trace.push('\n');
    }
    Played {
        report: CaseReport {
            id: case.id.clone(),
            area: case.area.clone(),
            finding: case.finding.clone(),
            fix: case.fix.clone(),
            recorded: case.recorded,
            outcome: if missed.is_empty() {
                Outcome::Pass
            } else {
                Outcome::Fail
            },
            missed,
            observed,
        },
        trace,
    }
}

struct Shared(Arc<Model>);

fn run_all(cases: &[Case], root: &Path) -> Vec<Played> {
    let layouts: BTreeMap<String, Layout> = read_json(&fixtures_dir().join("repos.json"));
    let queue = Mutex::new(cases.iter());
    let done = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 6));
    std::thread::scope(|s| {
        for _ in 0..workers {
            std::thread::Builder::new()
                .stack_size(16 << 20)
                .spawn_scoped(s, || loop {
                    let Some(case) = lock(&queue).next() else {
                        break;
                    };
                    let played = play(case, &layouts, root);
                    lock(&done).push(played);
                })
                .unwrap();
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by(|a, b| a.report.id.cmp(&b.report.id));
    done
}

fn record(id: &str, outcome: Outcome) {
    let path = case_path(id);
    let raw = std::fs::read_to_string(&path).unwrap();
    let re = regex::Regex::new(r#""recorded":\s*"(pass|fail)""#).unwrap();
    let word = if outcome == Outcome::Pass {
        "pass"
    } else {
        "fail"
    };
    std::fs::write(
        &path,
        re.replace(&raw, format!("\"recorded\": \"{word}\""))
            .as_bytes(),
    )
    .unwrap();
}

/// The child's half: runs the cases and leaves the report for the parent.
fn child(root: &Path) {
    let only = std::env::var("REPO_EVAL_ONLY").unwrap_or_default();
    let cases: Vec<Case> = load_cases()
        .into_iter()
        .filter(|c| c.id.contains(&only) && !(c.unix_only && cfg!(windows)))
        .collect();
    let played = run_all(&cases, root);
    let trace: String = played.iter().map(|p| p.trace.as_str()).collect();
    let report = Report::of(played.into_iter().map(|p| p.report).collect());
    std::fs::write(root.join("report.json"), report.to_json()).unwrap();
    std::fs::write(root.join("trace.txt"), trace).unwrap();
    if std::env::var_os("REPO_EVAL_RECORD").is_some() {
        for case in &report.cases {
            record(&case.id, case.outcome);
        }
    }
}

#[test]
fn suite() {
    if let Some(root) = std::env::var_os(CHILD) {
        child(Path::new(&root));
        // Background helpers and watchers have nothing left to do.
        std::process::exit(0);
    }
    let scratch = Scratch::new("suite").unwrap();
    let root = scratch.path();
    let (home, cfg, bin) = (root.join("home"), root.join("cfg"), root.join("bin"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    let real_home = nyx_core::user_home().unwrap_or_default();
    let mut cmd = nyx_core::proc_util::command(std::env::current_exe().unwrap());
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_uppercase();
        let keep = name.starts_with("REPO_EVAL_");
        if !keep
            && ([
                "NYX_",
                "GROKHUB_",
                "GROK_",
                "XAI_",
                "GIT_",
                "ANTHROPIC_",
                "OPENAI_",
            ]
            .iter()
            .any(|p| name.starts_with(p))
                || name.ends_with("_API_KEY"))
        {
            cmd.env_remove(&key);
        }
    }
    // `cargo metadata` still needs the real toolchain behind the new home.
    for (key, sub) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
        if std::env::var_os(key).is_none() {
            cmd.env(key, real_home.join(sub));
        }
    }
    cmd.args(["--exact", &format!("{MODULE}::suite"), "--nocapture"])
        .current_dir(root)
        .env(CHILD, root)
        .env("PATH", install_tools(&bin))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("GROKHUB_CONFIG", &cfg)
        .env("NYX_CONFIG", &cfg)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if cfg!(windows) {
        cmd.env("APPDATA", home.join("AppData"))
            .env("LOCALAPPDATA", home.join("LocalAppData"));
    }
    let start = Instant::now();
    let out = nyx_core::proc_util::capture_within(&mut cmd, Duration::from_secs(300), 8 << 20)
        .expect("the suite finished within five minutes");
    assert!(
        out.success,
        "suite crashed:\n{}\n{}",
        out.stdout, out.stderr
    );
    let read = |name: &str| std::fs::read_to_string(root.join(name)).expect(name);
    let report = read("report.json");
    let trace = read("trace.txt");
    if let Some(path) = std::env::var_os("REPO_EVAL_OUT") {
        let path = PathBuf::from(path);
        std::fs::write(&path, &report).unwrap();
        std::fs::write(path.with_extension("trace.txt"), &trace).unwrap();
    }
    let parsed: Value = serde_json::from_str(&report).unwrap();
    println!(
        "repo coding suite: {} of {} cases pass in {:.1}s",
        parsed["total"]["passed"],
        parsed["total"]["total"],
        start.elapsed().as_secs_f32()
    );
    if std::env::var_os("REPO_EVAL_TRACE").is_some() {
        println!("{trace}");
    }
    if std::env::var_os("REPO_EVAL_RECORD").is_some() {
        return;
    }
    let ids = |key: &str| -> String {
        parsed[key]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let improved = ids("improved");
    if !improved.is_empty() {
        println!("now passing (set \"recorded\": \"pass\" in each):\n{improved}");
    }
    let regressed = ids("regressed");
    if !regressed.is_empty() {
        let shown: Vec<String> = trace
            .split("===== ")
            .filter(|t| regressed.lines().any(|id| t.lines().next() == Some(id)))
            .map(|t| format!("===== {t}"))
            .collect();
        // Outcomes are recorded on Unix; the Windows run is reported only
        // until its own outcomes are recorded.
        if cfg!(windows) {
            println!("regressed on Windows:\n{}", shown.join("\n"));
        } else {
            panic!(
                "cases recorded as passing now fail:\n{regressed}\n{}",
                shown.join("\n")
            );
        }
    }
}

#[test]
fn every_case_is_well_formed() {
    let cases = load_cases();
    assert!(cases.len() >= 40, "only {} cases", cases.len());
    for case in &cases {
        assert!(
            !case.about.is_empty() && !case.expect.is_empty(),
            "{}",
            case.id
        );
        for e in &case.expect {
            if let Expect::Either(all) = e {
                assert!(
                    !all.iter().any(|e| matches!(e, Expect::Either(_))),
                    "{}",
                    case.id
                );
            }
        }
        for turn in &case.turns {
            expand(&turn.steps, &|s| s.to_string());
        }
    }
}

#[test]
fn stand_in_toolchains_answer_from_the_files() {
    let scratch = Scratch::new("fake").unwrap();
    let ws = scratch.path().join("ws");
    put(&ws, "svc/a.go", b"a - b").unwrap();
    let check = FakeCheck {
        tool: "go".into(),
        dir: "svc".into(),
        file: "svc/a.go".into(),
        broken: vec!["a - b".into()],
        name: "TestAdd".into(),
        no_deps: false,
    };
    std::fs::write(
        scratch.path().join("checks.json"),
        serde_json::to_vec(&[check]).unwrap(),
    )
    .unwrap();
    assert_eq!(fake_answer("go", "test ./...", &ws.join("svc")).0, 1);
    assert_eq!(fake_answer("go", "-C svc test ./...", &ws).0, 1);
    put(&ws, "svc/a.go", b"a + b").unwrap();
    assert_eq!(
        fake_answer("go", "test ./...", &ws.join("svc")),
        (0, "ok  \tex\t0.004s\n".to_string())
    );
    let log = std::fs::read_to_string(scratch.path().join("runs.jsonl")).unwrap();
    assert_eq!(log.matches("\"dir\":\"svc\"").count(), 3);
}
