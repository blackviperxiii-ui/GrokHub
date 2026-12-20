//! Chat's `/sh` and `$ ` lines: one shell line on the bound project. A line
//! never runs here. It is checked, then queued to the agent as a chat
//! message, so it runs on the agent's own rails like any step it takes.
//!
//! Before it goes, the line passes the cabin's host checks: the
//! bound-project fence and, for a typed `git push`, the Code tab's push
//! guard.

use std::path::Path;

use serde::Serialize;

use crate::code_ship::{self, Blocked, CodeShip, Facts, Host, Pr};

pub const EMPTY: &str = "Type a command first.";
pub const ONE_LINE: &str = "One line at a time: the box runs a single command.";
pub const OUTSIDE: &str = "That reaches outside the project folder, so it doesn't run from here.";
pub const FORCE_PUSH: &str = "Force pushes never run from here.";

/// What Chat does with a line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "verdict",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Verdict {
    /// It goes to the agent now.
    Queue { command: String, prompt: String },
    /// It doesn't run, and `message` says why.
    Blocked { command: String, message: String },
}

/// What the push guard needs about the repo a typed `git push` runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub ship: CodeShip,
    pub current_branch: Option<String>,
    pub default_branch: Option<String>,
    /// Where `origin` pushes; `None` with no origin.
    pub host: Option<Host>,
}

/// The chat message that asks the agent to run `command`.
pub use nyx_core::shell_line::prompt as agent_prompt;

/// Reads `line` against the host checks. `project_root` is the bound
/// project; `home` expands `~` in paths.
pub fn judge(line: &str, project_root: &str, home: Option<&str>, repo: &Repo) -> Verdict {
    let command = line.trim().to_string();
    if let Some(message) = refusal(&command, project_root, home, repo) {
        return Verdict::Blocked { command, message };
    }
    Verdict::Queue {
        prompt: agent_prompt(&command),
        command,
    }
}

/// Why `command` doesn't run at all, if it doesn't.
fn refusal(command: &str, project_root: &str, home: Option<&str>, repo: &Repo) -> Option<String> {
    if command.is_empty() {
        return Some(EMPTY.into());
    }
    if command.contains(['\n', '\r']) {
        return Some(ONE_LINE.into());
    }
    if nyx_core::project::host_cmd_leaves_project_in(command, project_root, home) {
        return Some(OUTSIDE.into());
    }
    push_refusal(command, repo)
}

/// One `git push` in a line: its flags and its positional words.
#[derive(Debug, Default, PartialEq, Eq)]
struct Push {
    force: bool,
    words: Vec<String>,
}

fn strip_shell_prefix(word: &str) -> &str {
    let mut w = word.trim_matches(['"', '\'']);
    loop {
        if let Some(rest) = w
            .strip_prefix("$(")
            .or_else(|| w.strip_prefix('('))
            .or_else(|| w.strip_prefix('{'))
            .or_else(|| w.strip_prefix('`'))
            .or_else(|| w.strip_prefix('\\'))
        {
            w = rest.trim_matches(['"', '\'']);
        } else {
            break;
        }
    }
    w
}

fn is_git_cmd(word: &str) -> bool {
    let w = strip_shell_prefix(word);
    let base = w.rsplit(['/', '\\']).next().unwrap_or(w);
    base.eq_ignore_ascii_case("git") || base.eq_ignore_ascii_case("git.exe")
}

/// Every `git push` in `command`, across `&&`, `||`, `;` and `|`.
fn pushes(command: &str) -> Vec<Push> {
    let mut out = Vec::new();
    for seg in command.split(['&', '|', ';']) {
        let words: Vec<&str> = seg.split_whitespace().collect();
        let Some(git) = words.iter().position(|w| is_git_cmd(w)) else {
            continue;
        };
        // `git -C dir -c k=v --work-tree . push`: skip git's own options to the subcommand.
        let mut i = git + 1;
        while let Some(w) = words.get(i) {
            let flag = w.trim_matches(['"', '\'']);
            if matches!(
                flag,
                "-C" | "-c"
                    | "--git-dir"
                    | "--work-tree"
                    | "--namespace"
                    | "--super-prefix"
                    | "--config-env"
            ) {
                i += 2;
            } else if flag.starts_with('-') {
                i += 1;
            } else {
                break;
            }
        }
        if words
            .get(i)
            .map(|w| w.trim_matches(['"', '\'', ')', '}', '`']))
            != Some("push")
        {
            continue;
        }
        let mut push = Push::default();
        let mut j = i + 1;
        while let Some(raw) = words.get(j) {
            let w = raw.trim_matches(['"', '\'', ')', '}', '`']);
            if let Some(long) = w.strip_prefix("--") {
                if long.starts_with("force")
                    || matches!(long, "mirror" | "all" | "prune" | "delete")
                {
                    push.force = true;
                } else if let Some(repo) = long.strip_prefix("repo=") {
                    if !repo.is_empty() {
                        push.words.insert(0, repo.to_string());
                    }
                } else if matches!(long, "repo" | "push-option" | "receive-pack" | "exec") {
                    if long == "repo" {
                        if let Some(next) = words.get(j + 1) {
                            push.words
                                .insert(0, next.trim_matches(['"', '\'', ')', '}', '`']).into());
                        }
                    }
                    j += 1;
                }
            } else if let Some(short) = w.strip_prefix('-') {
                if short.contains('f') || short.contains('d') {
                    push.force = true;
                } else if short == "o" {
                    j += 1;
                }
            } else {
                if w.starts_with('+') || w.starts_with(':') {
                    push.force = true;
                }
                push.words.push(w.to_string());
            }
            j += 1;
        }
        out.push(push);
    }
    out
}

/// The branches a push's refspecs land on: `src:dst` lands on `dst`,
/// `HEAD` and a bare `git push` on the current branch.
fn targets(words: &[String], current: Option<&str>) -> Vec<String> {
    let specs = words.get(1..).unwrap_or(&[]);
    if specs.is_empty() {
        return current.map(str::to_string).into_iter().collect();
    }
    specs
        .iter()
        .filter_map(|spec| {
            let spec = spec.trim_start_matches('+');
            let dst = spec.rsplit_once(':').map_or(spec, |(_, d)| d);
            let dst = dst
                .strip_prefix("refs/heads/")
                .or_else(|| dst.strip_prefix("heads/"))
                .unwrap_or(dst);
            if dst == "HEAD" || dst.is_empty() {
                current.map(str::to_string)
            } else {
                Some(dst.to_string())
            }
        })
        .collect()
}

/// The Code tab's push guard for a typed `git push`.
fn push_refusal(command: &str, repo: &Repo) -> Option<String> {
    for push in pushes(command) {
        if push.force {
            return Some(FORCE_PUSH.into());
        }
        let Some(host) = repo.host else {
            return Some(Blocked::NoRemote.message(""));
        };
        let branches = targets(&push.words, repo.current_branch.as_deref());
        if branches.is_empty() {
            return Some(Blocked::Detached.message(""));
        }
        for branch in branches {
            let facts = Facts {
                branch: branch.clone(),
                default_branch: repo.default_branch.clone(),
                app_made: false,
                host,
                pr: Pr::None,
            };
            if let Err(why) = code_ship::guard(&repo.ship, &facts) {
                return Some(why.message(&branch));
            }
        }
    }
    None
}

/// The push guard's facts for the repo in `workspace`.
pub fn repo_facts(workspace: &Path, ship: CodeShip) -> Repo {
    Repo {
        ship,
        current_branch: code_ship::current_branch(workspace),
        default_branch: code_ship::default_branch(workspace),
        host: code_ship::push_host(workspace),
    }
}

/// Checks `line` for a chat's `/sh` or `$ ` line.
pub fn check(workspace: &Path, line: &str, ship: CodeShip) -> Verdict {
    let home = std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok());
    let root = workspace.to_string_lossy().replace('\\', "/");
    judge(line, &root, home.as_deref(), &repo_facts(workspace, ship))
}

#[cfg(test)]
#[path = "command_box_tests.rs"]
mod tests;
