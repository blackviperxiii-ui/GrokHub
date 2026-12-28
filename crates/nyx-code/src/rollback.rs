//! Roll a commit back as a new revert commit, then push
//! it through the same push guard as the Push button.
//!
//! Fixed rules: a revert always asks first; it never resets,
//! never rewrites history and never force-pushes. A backup branch keeps the
//! commit the branch was on before anything changes. A conflict aborts the
//! revert, so the tree is left as it was. Merge commits aren't reverted.
//!
//! The push sends the revert alone. When the branch holds other commits that
//! aren't on origin, the revert stays local: pushing it would send them past
//! the review a push from Ship needs.

use crate::activity::{self as code_activity, Entry, Kind};
use crate::commit::{unread, SIGNED};
use crate::conflict;
use crate::ship::{self, Action, CodeShip};
use nyx_agent::ship_tree;
use nyx_core::proc_util::hide_windows_console;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;

/// The newest commits project chat offers to revert.
pub const SHOW: usize = 10;

pub const ALWAYS_ASKS: &str = "A revert always asks first.";
pub const DIRTY: &str = "Commit or stash your changes first; a revert needs a clean working tree.";
pub const MERGE: &str = "That's a merge commit. A project chat reverts one commit at a time.";
pub const NOT_HERE: &str = "That commit isn't on this branch.";
pub const STALE: &str =
    "The branch changed since you confirmed. Check the commands and confirm again.";
pub const CONFLICT: &str = "The revert hit a conflict, so it was stopped and nothing changed. Fix it by hand, or revert a newer commit first.";
pub const NOT_PUSHED: &str =
    "This branch has commits that aren't on origin, so the revert stays on this computer.";
pub const UNREADABLE_NAME: &str =
    "That commit changes a file whose name the app can't read. Revert it from your terminal.";
pub const NO_BACKUP: &str = "The backup branch couldn't be made, so nothing was reverted.";

/// One commit on the current branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub merge: bool,
}

/// What the confirm shows before a revert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertPlan {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub branch: Option<String>,
    /// The revert, exactly as it runs.
    pub revert_command: String,
    /// The guarded push that follows, exactly as it runs; none when the
    /// revert stays local.
    pub push_command: Option<String>,
    /// The branch that keeps the commit HEAD is on now.
    pub backup: String,
    /// Why it won't run, when it won't.
    pub blocked: Option<String>,
}

/// What the confirm showed. The backup's name holds the commit HEAD was on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Seen {
    pub revert_command: String,
    pub push_command: Option<String>,
    pub backup: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reverted {
    /// The new revert commit.
    pub commit: String,
    /// The branch that holds the commit from before the revert.
    pub backup: String,
    pub summary: String,
    pub output: String,
}

/// git's exit code, stdout and stderr. A signed commit is never checked: that
/// runs the program `gpg.program` names. Folder renames are not guessed, so a
/// revert writes only to the paths its commit names.
fn run(dir: &Path, args: &[&str]) -> Result<(i32, String, String), String> {
    let mut c = nyx_core::git_cmd::git();
    c.args(["--literal-pathspecs", "-c", "core.quotepath=false"])
        .args(["-c", "log.showSignature=false"])
        .args(["-c", "merge.directoryRenames=false"])
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0");
    hide_windows_console(&mut c);
    let out = c
        .output()
        .map_err(|_| "git isn't installed or couldn't start".to_string())?;
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// The exit code, and everything git said.
fn git(dir: &Path, args: &[&str]) -> Result<(i32, String), String> {
    run(dir, args).map(|(code, out, err)| (code, out + &err))
}

fn git_ok(dir: &Path, args: &[&str]) -> Option<String> {
    match run(dir, args) {
        Ok((0, out, _)) => Some(out.trim().to_string()),
        _ => None,
    }
}

/// The newest `limit` commits on HEAD, newest first.
pub fn commits(dir: &Path, limit: usize) -> Vec<Commit> {
    let n = format!("-n{limit}");
    let Some(raw) = git_ok(dir, &["log", &n, "--format=%H%x1f%h%x1f%P%x1f%s"]) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, '\u{1f}');
            let sha = parts.next()?.to_string();
            let short = parts.next()?.to_string();
            let merge = parts.next()?.split_whitespace().count() > 1;
            let subject = parts.next().unwrap_or("").to_string();
            Some(Commit {
                sha,
                short,
                subject,
                merge,
            })
        })
        .collect()
}

/// One commit, read the same way as `commits`.
fn one(dir: &Path, sha: &str) -> Option<Commit> {
    let raw = git_ok(
        dir,
        &["log", "-n1", "--format=%H%x1f%h%x1f%P%x1f%s", sha, "--"],
    )?;
    let mut parts = raw.splitn(4, '\u{1f}');
    Some(Commit {
        sha: parts.next()?.to_string(),
        short: parts.next()?.to_string(),
        merge: parts.next()?.split_whitespace().count() > 1,
        subject: parts.next().unwrap_or("").to_string(),
    })
}

fn full_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn revert_command(sha: &str) -> String {
    format!("git revert --no-edit {sha}")
}

/// The backup branch for `branch` at `head`. The commit is in the name, so a
/// second revert from the same commit uses the same backup.
fn backup_name(branch: &str, head: &str) -> String {
    let short: String = head.chars().take(12).collect();
    format!("nyx-backup/{branch}-{short}")
}

/// A file on disk that git doesn't hold, where reverting `sha` could write.
/// git writes over an ignored file without a word, and no backup branch has it.
fn in_the_way(top: &Path, sha: &str) -> Result<Option<String>, String> {
    let read = |args: &[&str]| match run(top, args)? {
        (0, out, _) => Ok(out),
        _ => Err("git couldn't read that commit's files.".to_string()),
    };
    // A file the commit added is only removed, and only when git holds it.
    let touched = read(&[
        "diff-tree",
        "-r",
        "-z",
        "--root",
        "--no-commit-id",
        "--no-renames",
        "--no-relative",
        "--name-only",
        "--diff-filter=a",
        sha,
    ])?;
    // Bytes that aren't UTF-8 were replaced, so the file can't be looked for.
    if touched.contains(char::REPLACEMENT_CHARACTER) {
        return Err(UNREADABLE_NAME.into());
    }
    let tracked = read(&["ls-files", "-z"])?;
    let tracked: HashSet<&str> = tracked.split('\0').collect();
    for rel in touched.split('\0').filter(|rel| !rel.is_empty()) {
        // The file itself, or a file or link where one of its folders goes.
        let ends = rel.match_indices('/').map(|(at, _)| at).chain([rel.len()]);
        for part in ends.map(|end| &rel[..end]) {
            let Ok(meta) = top.join(part).symlink_metadata() else {
                break;
            };
            if meta.is_dir() && part != rel {
                continue;
            }
            let local = if meta.is_dir() {
                !read(&["ls-files", "-z", "--others", "--", part])?.is_empty()
            } else {
                !tracked.contains(part)
            };
            if local {
                return Ok(Some(part.to_string()));
            }
            break;
        }
    }
    Ok(None)
}

/// What the repository itself has against reverting `sha`.
fn repo_block(dir: &Path, sha: &str) -> Result<Option<String>, String> {
    ship::refuse_untrusted(dir)?;
    let (top, _) = ship_tree::head(dir).map_err(|err| unread(&err))?;
    if let Some(key) = conflict::own_merge_driver(&top)? {
        return Ok(Some(ship::untrusted_sentence(&key)));
    }
    if let Some(op) = conflict::operation(&top)? {
        return Ok(Some(format!(
            "A {} is in progress. Finish it before you revert a commit.",
            op.name()
        )));
    }
    if ship_tree::author(&top).map_err(|err| unread(&err))?.signs {
        return Ok(Some(SIGNED.into()));
    }
    if !clean(dir) {
        return Ok(Some(DIRTY.into()));
    }
    Ok(in_the_way(&top, sha)?.map(|rel| {
        let rel: String = rel.chars().filter(|c| !c.is_control()).collect();
        format!("{rel} is on this computer but not in git, and the revert could write over it. Move it first.")
    }))
}

/// What reverting `sha` would run, and why it won't when it won't.
pub fn plan(config_dir: &Path, dir: &Path, cfg: &CodeShip, sha: &str) -> RevertPlan {
    let push = ship::plan(config_dir, dir, cfg, Action::Push);
    let head = git_ok(dir, &["rev-parse", "HEAD"]).unwrap_or_default();
    let branch = push.branch.clone().unwrap_or_default();
    let on_origin = git_ok(
        dir,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/origin/{branch}"),
        ],
    );
    let mut out = RevertPlan {
        sha: sha.to_string(),
        short: sha.chars().take(7).collect(),
        subject: String::new(),
        branch: push.branch.clone(),
        revert_command: revert_command(sha),
        push_command: (on_origin.as_ref() == Some(&head)).then(|| push.command.clone()),
        backup: backup_name(&branch, &head),
        blocked: None,
    };
    let found = full_sha(sha)
        .then(|| one(dir, sha))
        .flatten()
        .filter(|_| git_ok(dir, &["merge-base", "--is-ancestor", sha, "HEAD"]).is_some());
    let blocked = match &found {
        _ if push.blocked.is_some() => push.blocked.clone(),
        None => Some(NOT_HERE.to_string()),
        Some(c) if c.merge => Some(MERGE.to_string()),
        Some(_) => repo_block(dir, sha).unwrap_or_else(Some),
    };
    if let Some(c) = found {
        out.short = c.short;
        out.subject = c.subject;
    }
    out.blocked = blocked;
    out
}

/// Keep `head` under the branch `name`. A backup already there must hold the
/// same commit. True when this call made it.
fn back_up(dir: &Path, name: &str, head: &str) -> Result<bool, String> {
    let full = format!("refs/heads/{name}");
    if git_ok(dir, &["rev-parse", "--verify", "-q", &full]).as_deref() == Some(head) {
        return Ok(false);
    }
    // The empty old value: only made when no such branch is there.
    match git(dir, &["update-ref", "-m", "before revert", &full, head, ""])? {
        (0, _) => Ok(true),
        _ => Err(NO_BACKUP.into()),
    }
}

fn clean(dir: &Path) -> bool {
    matches!(git_ok(dir, &["status", "--porcelain", "--untracked-files=no"]), Some(s) if s.is_empty())
}

/// What git says stopped it: its errors with the files they name, else its
/// last line.
fn reason(raw: &str) -> String {
    let lines = || raw.lines().map(str::trim).filter(|line| !line.is_empty());
    let errors: Vec<&str> = lines()
        .skip_while(|line| !line.starts_with("error:"))
        .filter(|line| {
            *line != "Aborting" && !line.starts_with("fatal:") && !line.starts_with("hint:")
        })
        .collect();
    if errors.is_empty() {
        return lines().next_back().unwrap_or("no reason given").to_string();
    }
    errors.join(" ").chars().take(400).collect()
}

fn log(
    config_dir: &Path,
    cfg: &CodeShip,
    dir: &Path,
    p: &RevertPlan,
    approved_by: &str,
    exit: Option<i32>,
    summary: &str,
) {
    let host = ship::push_host(dir).unwrap_or(ship::Host::Other);
    // No kind of its own: the activity log's readers match on every kind, so a
    // revert is logged as a push-side entry with its own command.
    let kind = if approved_by == "none" {
        Kind::Blocked
    } else {
        Kind::Push
    };
    let _ = code_activity::append(
        config_dir,
        &Entry {
            ts_ms: nyx_core::now_ms(),
            kind,
            repo_key: crate::runs::repo_key(dir, crate::repo::origin_url(dir).as_deref()),
            host: host.id().into(),
            branch: p.branch.clone().unwrap_or_default(),
            command: p.revert_command.clone(),
            mode: String::new(),
            approved_by: approved_by.into(),
            exit,
            summary: summary.into(),
        },
        cfg.activity_keep,
    );
}

/// Back up the branch, revert `sha` as a new commit, then push it through the
/// push guard. Always needs `confirmed`, and what the person saw, so a yes
/// given for one branch or commit never runs for another.
pub fn revert(
    config_dir: &Path,
    dir: &Path,
    cfg: &CodeShip,
    sha: &str,
    confirmed: bool,
    seen: &Seen,
) -> Result<Reverted, String> {
    if !confirmed {
        return Err(ALWAYS_ASKS.into());
    }
    let p = plan(config_dir, dir, cfg, sha);
    if let Some(why) = p.blocked.clone() {
        log(
            config_dir,
            cfg,
            dir,
            &p,
            "none",
            None,
            &format!("Revert {}: {why}", p.short),
        );
        return Err(why);
    }
    if seen.revert_command != p.revert_command
        || seen.push_command != p.push_command
        || seen.backup != p.backup
    {
        return Err(STALE.into());
    }
    let head = git_ok(dir, &["rev-parse", "HEAD"]).ok_or(NO_BACKUP)?;
    let made_backup = back_up(dir, &p.backup, &head)?;
    let (exit, raw) = git(dir, &["revert", "--no-edit", sha])?;
    if exit != 0 {
        let conflicted = conflict::list(dir).is_ok_and(|found| !found.files.is_empty());
        let _ = git(dir, &["revert", "--abort"]);
        if git_ok(dir, &["rev-parse", "HEAD"]).as_deref() != Some(head.as_str()) || !clean(dir) {
            let why = format!(
                "The revert stopped and couldn't be undone. The branch from before is kept as {}.",
                p.backup
            );
            log(config_dir, cfg, dir, &p, "user", Some(exit), &why);
            return Err(why);
        }
        if made_backup {
            let full = format!("refs/heads/{}", p.backup);
            let _ = git(dir, &["update-ref", "-d", &full, &head]);
        }
        let why = if conflicted {
            CONFLICT.to_string()
        } else {
            format!(
                "git couldn't make the revert, so nothing changed: {}",
                reason(&ship::clean_output(&raw))
            )
        };
        log(config_dir, cfg, dir, &p, "user", Some(exit), &why);
        return Err(why);
    }
    let commit = git_ok(dir, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    let made = format!("Reverted {} as new commit {commit}.", p.short);
    log(config_dir, cfg, dir, &p, "user", Some(0), &made);
    let mut output = ship::clean_output(&raw);
    // The push runs the guard again, with the command the person saw.
    let summary = match &p.push_command {
        None => format!("{made} {NOT_PUSHED}"),
        Some(push) => match ship::ship(config_dir, dir, cfg, Action::Push, Some(push)) {
            Ok(done) => {
                output.push_str(&done.output);
                format!("{made} {}", done.summary)
            }
            Err(why) => format!("{made} It wasn't pushed: {why}"),
        },
    };
    Ok(Reverted {
        commit,
        backup: p.backup,
        summary,
        output,
    })
}

#[cfg(test)]
#[path = "rollback_tests.rs"]
mod tests;
