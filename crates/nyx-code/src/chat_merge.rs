//! A merge into a protected branch from a Chat that has a project attached.
//!
//! A Chat with a project attached codes like a Code tab session, but merging
//! into `main`, the repository's default branch or a branch protected in
//! Settings stays the person's call. This reads every command the agent's
//! shell would run (`nyx_agent::harness::read_shell`) and hands back the
//! reason when one of them merges there:
//!
//! - `gh pr merge` in any form, and `gh api` on a pull request's `/merge`
//!   endpoint. The base of a pull request can't be read without the network,
//!   so every merge of one is handed to the person.
//! - `git merge` and `git pull` while the branch checked out, at that point
//!   in the command, is protected. `--abort`, `--continue`, `--quit` and
//!   `--skip` only finish or undo a merge already started, so they run.
//! - A git word that isn't one of git's own commands may be an alias that
//!   merges, so on a protected branch it is handed over too.
//!
//! A command with a part the reader can't follow that names a merge is
//! handed over as well, and so is a helper's work landing (`merge_work`)
//! while a protected branch is checked out ([`landing`]). Everything else is left to the push guard
//! (`crate::chat_push`) and the harness.

use crate::ship::{self, Blocked, CodeShip};
use nyx_agent::harness::{git_call, git_runs_own, read_shell, Run, HIDDEN};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The verbs that merge another branch into the one checked out.
const MERGES: &[&str] = &["merge", "pull"];
/// Verbs that change which branch is checked out.
const SWITCHES: &[&str] = &["checkout", "switch"];
/// Flags that only finish or undo a merge already under way.
const FINISHES: &[&str] = &["--abort", "--continue", "--quit", "--skip"];

pub const PR_MERGE: &str = "Merging a pull request is the person's call, not the agent's. Stop here and tell them the pull request is ready for them to merge.";
pub const UNREAD: &str = "Part of this command can't be read, and it names a merge. Merging into a protected branch is the person's call: stop here and tell them what is ready.";

/// The reason a merge onto `branch` waits for the person.
pub fn onto(branch: &str) -> String {
    format!(
        "Merging into {branch} is the person's call, not the agent's. Stop here and tell them the branch is ready for them to merge."
    )
}

/// `Some(reason)` when a helper's work would land in `dir` while a
/// protected branch is checked out there: `merge_work` merges into the
/// checked-out branch, so on `main` it is the person's call too.
pub fn landing(dir: &Path, cfg: &CodeShip) -> Option<String> {
    let branch = ship::current_branch(dir)?;
    let default = ship::default_branch(dir);
    is_protected(cfg, &branch, default.as_deref()).then(|| onto(&branch))
}

fn is_protected(cfg: &CodeShip, branch: &str, default: Option<&str>) -> bool {
    matches!(
        ship::protected(cfg, branch, default),
        Err(Blocked::DefaultBranch | Blocked::Protected)
    )
}

/// `Some(reason)` when `command`, run in `dir`, merges into a protected
/// branch or merges a pull request. `None` lets the command through.
pub fn decide(dir: &Path, cfg: &CodeShip, command: &str) -> Option<String> {
    let shell = read_shell(command);
    let mut cwd_default = ship::default_branch(dir);
    // The branch checked out at each point of the command: what git says now,
    // then whatever a `checkout` or `switch` earlier in the command names.
    // `None` once a switch can't be read.
    let mut onto_branch: Option<String> = ship::current_branch(dir);
    let mut cwd = dir.to_path_buf();
    // Branches after a `git -C` switch, keyed by the resolved repo path.
    let mut tracked: HashMap<PathBuf, Option<String>> = HashMap::new();
    // A prior `git -C` switch named a repo the reader could not open.
    let mut unread_c = false;
    for run in &shell.runs {
        if let Some(head) = run.words.first() {
            if matches!(head.as_str(), "cd" | "pushd") {
                if let Some(target) = run.words.get(1) {
                    if target == "-" || target.contains(HIDDEN) || target.starts_with('$') {
                        onto_branch = None;
                        cwd_default = None;
                    } else {
                        cwd = cwd.join(target);
                        onto_branch = ship::current_branch(&cwd);
                        cwd_default = ship::default_branch(&cwd);
                    }
                } else {
                    onto_branch = None;
                    cwd_default = None;
                }
                continue;
            }
            if head == "popd" {
                onto_branch = None;
                cwd_default = None;
                continue;
            }
        }
        if gh_merges(run) {
            return Some(PR_MERGE.into());
        }
        let Some(call) = git_call(run) else {
            continue;
        };
        let Some(verb) = call.verb else {
            continue;
        };
        if has_repo_override(&call.options) {
            if SWITCHES.contains(&verb) {
                onto_branch = None;
                continue;
            }
            let merges = MERGES.contains(&verb) && !finishes(call.args);
            let maybe_alias = verb.contains(HIDDEN) || (!call.dashed && !git_runs_own(verb));
            if merges || maybe_alias {
                return Some(UNREAD.into());
            }
        }
        let here = git_dir(&cwd, &call.options);
        let target = here.as_deref().unwrap_or(cwd.as_path());
        let targets_cwd = here.as_ref().is_none_or(|other| same_repo(other, &cwd));
        let (branch, default) = if targets_cwd {
            (onto_branch.clone(), cwd_default.clone())
        } else {
            let key = repo_key(target);
            let branch = tracked
                .get(&key)
                .cloned()
                .unwrap_or_else(|| ship::current_branch(target));
            (branch, ship::default_branch(target))
        };
        let protected = match &branch {
            Some(b) => is_protected(cfg, b, default.as_deref()),
            // A switch the reader couldn't follow may have landed anywhere.
            None => true,
        };
        if SWITCHES.contains(&verb) {
            // `checkout -- <file>` restores files and keeps the branch.
            if !call.args.iter().any(|a| a == "--") {
                if here.is_some() && !resolved_repo(target) {
                    unread_c = true;
                    if targets_cwd {
                        onto_branch = None;
                    } else {
                        tracked.insert(repo_key(target), None);
                    }
                } else {
                    let next = switched_to(target, call.args, branch);
                    if targets_cwd {
                        onto_branch = next;
                    } else {
                        tracked.insert(repo_key(target), next);
                    }
                }
            }
            continue;
        }
        let merges = MERGES.contains(&verb) && !finishes(call.args);
        let maybe_alias = verb.contains(HIDDEN) || (!call.dashed && !git_runs_own(verb));
        if (merges || maybe_alias) && unread_c {
            return Some(UNREAD.into());
        }
        if (merges || maybe_alias) && protected {
            return Some(branch.map_or_else(|| UNREAD.to_string(), |b| onto(&b)));
        }
    }
    if shell.hidden.is_some() {
        let lower = command.to_ascii_lowercase();
        if lower.contains("merge") || lower.contains(concat!("pul", "l")) {
            return Some(UNREAD.into());
        }
    }
    None
}

fn has_repo_override(options: &[(&str, Option<&str>)]) -> bool {
    options.iter().any(|(name, _)| {
        matches!(*name, "--git-dir" | "--work-tree")
            || name.starts_with("--git-dir=")
            || name.starts_with("--work-tree=")
    })
}

/// `gh pr merge …` or `gh api …/pulls/<n>/merge`.
fn gh_merges(run: &Run) -> bool {
    let Some(head) = run.words.first() else {
        return false;
    };
    let leaf = head.rsplit(['/', '\\']).next().unwrap_or(head);
    let leaf = leaf.to_ascii_lowercase();
    if leaf != "gh" && leaf != "gh.exe" {
        return false;
    }
    let words: Vec<String> = run.words[1..]
        .iter()
        .map(|w| w.to_ascii_lowercase())
        .collect();
    let pr = words.iter().position(|w| w == "pr");
    if pr.is_some_and(|at| words[at + 1..].iter().any(|w| w == "merge")) {
        return true;
    }
    words.iter().any(|w| w == "api")
        && words.iter().any(|w| {
            w.split(['?', '#'])
                .next()
                .unwrap_or(w)
                .trim_end_matches('/')
                .ends_with("/merge")
                || w.contains("mergepullrequest")
        })
}

/// The folder a `git -C <dir>` call works in, when it names one.
fn git_dir(dir: &Path, options: &[(&str, Option<&str>)]) -> Option<PathBuf> {
    options
        .iter()
        .filter(|(name, _)| *name == "-C")
        .filter_map(|(_, value)| *value)
        .fold(None, |at: Option<PathBuf>, value| {
            Some(at.unwrap_or_else(|| dir.to_path_buf()).join(value))
        })
}

fn repo_key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn same_repo(a: &Path, b: &Path) -> bool {
    repo_key(a) == repo_key(b)
}

fn resolved_repo(path: &Path) -> bool {
    if path.to_string_lossy().contains(HIDDEN) || !path.is_dir() {
        return false;
    }
    let mut git = nyx_core::git_cmd::git();
    git.args(["rev-parse", "--git-dir"]).current_dir(path);
    git.output().is_ok_and(|out| out.status.success())
}

/// The branch a `checkout` or `switch` leaves checked out after `current`,
/// `None` when it can't be told. Only an existing local branch, or one the
/// command creates, is a switch: `checkout <file>` and `checkout <commit>
/// <paths>` restore files and keep the branch, and any other word may be a
/// switch that fails and leaves the branch as it was.
fn switched_to(dir: &Path, args: &[String], current: Option<String>) -> Option<String> {
    let mut words = args.iter();
    let mut names = Vec::new();
    while let Some(word) = words.next() {
        match word.as_str() {
            "-B" | "-C" | "--orphan" => return words.next().cloned(),
            // Creating a branch that already exists fails and stays put.
            "-b" | "-c" => {
                let name = words.next()?;
                return (!name.contains(HIDDEN) && !is_branch(dir, name)).then(|| name.clone());
            }
            "-" => return None,
            w if w.contains(HIDDEN) => return None,
            w if w.starts_with('-') => {}
            w => names.push(w),
        }
    }
    match names.as_slice() {
        [] => current,
        [name] if is_branch(dir, name) => Some(name.to_string()),
        [name] if dir.join(name).exists() => current,
        [_] => None,
        _ => current,
    }
}

/// `name` is a local branch in `dir`.
fn is_branch(dir: &Path, name: &str) -> bool {
    let mut git = nyx_core::git_cmd::git();
    git.args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .current_dir(dir);
    git.output().is_ok_and(|out| out.status.success())
}

fn finishes(args: &[String]) -> bool {
    args.iter().any(|a| FINISHES.contains(&a.as_str()))
}

#[cfg(test)]
#[path = "chat_merge_tests.rs"]
mod tests;
