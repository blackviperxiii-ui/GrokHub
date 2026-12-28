//! The files a merge, rebase, cherry-pick or revert left in conflict, and the
//! person's pick for each: Ours, Theirs or by hand, then Mark resolved.
//!
//! A pick only writes the one file and leaves it in conflict, so another pick
//! can follow. A hand-edited file is copied to the app's data folder before a
//! pick writes over it. Marking a file resolved stages it; nothing here
//! commits, continues or aborts the merge.

use crate::range::{file_on_disk, keep_undone, one_file, top};
use nyx_agent::ship_tree;
use nyx_core::proc_util::hide_windows_console;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub const NOT_IN_CONFLICT: &str = "That file isn't in conflict any more.";
pub const STILL_MARKED: &str =
    "This file still has conflict markers. Edit it, or pick Ours or Theirs.";
pub const NOT_PLAIN: &str =
    "This is a link or a repository inside this one. Resolve it from your terminal.";
const NOT_WRITTEN: &str = "git couldn't write that version of the file.";
const NOT_MARKED: &str = "git couldn't mark this file resolved.";
const UNREAD: &str = "git couldn't list the files in conflict.";
const NOT_COPIED: &str =
    "Your edits couldn't be copied somewhere safe, so the file was left alone.";

/// What git is in the middle of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    Merge,
    /// "Ours" is the branch being rebased onto, "theirs" the person's commit.
    Rebase,
    CherryPick,
    Revert,
    /// `git am`.
    Patches,
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
            Self::Patches => "am",
        }
    }
}

/// What the working file holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Holds {
    Markers,
    Ours,
    Theirs,
    /// Neither side, and no markers: edited by hand.
    Edited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    pub path: String,
    pub holds: Holds,
    /// Our side deleted the file, so Ours removes it.
    pub ours_deleted: bool,
    pub theirs_deleted: bool,
    /// Why it can't be resolved here, when it can't.
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conflicts {
    pub operation: Option<Operation>,
    /// The command that finishes the operation once no file is in conflict.
    pub finish: Option<String>,
    pub files: Vec<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Pick {
    Ours,
    Theirs,
    /// Put the markers back when a side was picked; hand edits stay.
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Picked {
    pub conflicts: Conflicts,
    /// The folder with the file as it was, when the pick wrote over edits.
    pub kept: Option<String>,
}

/// One side of a file in conflict, as the index holds it.
#[derive(Debug, Clone)]
struct Side {
    mode: String,
    blob: String,
}

#[derive(Debug, Clone, Default)]
struct Sides {
    base: Option<Side>,
    ours: Option<Side>,
    theirs: Option<Side>,
}

impl Sides {
    fn plain(&self) -> bool {
        [&self.base, &self.ours, &self.theirs]
            .into_iter()
            .flatten()
            .all(|side| side.mode.starts_with("100"))
    }
}

/// git with no hooks and every path read literally: the exit code and stdout.
fn git(top: &Path, args: &[&str]) -> Result<(i32, Vec<u8>), String> {
    let mut c = nyx_core::git_cmd::git();
    c.args(["--literal-pathspecs", "-c", "core.quotepath=false"])
        .args(args)
        .current_dir(top)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0");
    hide_windows_console(&mut c);
    let out = c
        .output()
        .map_err(|_| "git isn't installed or couldn't start".to_string())?;
    Ok((out.status.code().unwrap_or(-1), out.stdout))
}

fn named(key: &str, instead: &str) -> String {
    let key: String = key.chars().filter(|c| !c.is_control()).take(120).collect();
    format!("This repository's own git config sets {key}; {instead} from your terminal.")
}

/// Refuses when the repository's own git config names a program that reading
/// or writing a file would run.
fn refuse_untrusted(top: &Path) -> Result<(), String> {
    match ship_tree::untrusted_config(top) {
        Ok(None) => Ok(()),
        Ok(Some(key)) => Err(named(&key, "resolve this")),
        Err(err) => Err(format!(
            "The repository's git config could not be read: {err}."
        )),
    }
}

fn done(top: &Path, args: &[&str], failed: &str) -> Result<(), String> {
    match git(top, args)? {
        (0, _) => Ok(()),
        _ => Err(failed.into()),
    }
}

/// What git is in the middle of in this repository, if anything.
pub fn operation(top: &Path) -> Result<Option<Operation>, String> {
    let there = |name: &str| -> Result<bool, String> {
        match git(top, &["rev-parse", "--git-path", name])? {
            (0, out) => Ok(top
                .join(String::from_utf8_lossy(&out).trim_end_matches(['\n', '\r']))
                .exists()),
            _ => Err(UNREAD.into()),
        }
    };
    // A rebase stops on a commit it cherry-picks, so it is asked for first.
    for (mark, found) in [
        ("rebase-merge", Operation::Rebase),
        ("rebase-apply/applying", Operation::Patches),
        ("rebase-apply", Operation::Rebase),
        ("MERGE_HEAD", Operation::Merge),
        ("CHERRY_PICK_HEAD", Operation::CherryPick),
        ("REVERT_HEAD", Operation::Revert),
    ] {
        if there(mark)? {
            return Ok(Some(found));
        }
    }
    // Several commits picked or reverted at once: the ones still to do are
    // listed here, also after a `git reset --hard` in the middle.
    if there("sequencer")? {
        let (_, out) = git(top, &["rev-parse", "--git-path", "sequencer/todo"])?;
        let todo = top.join(String::from_utf8_lossy(&out).trim_end_matches(['\n', '\r']));
        let reverts = std::fs::read_to_string(todo).is_ok_and(|text| text.starts_with("revert"));
        return Ok(Some(if reverts {
            Operation::Revert
        } else {
            Operation::CherryPick
        }));
    }
    Ok(None)
}

fn unmerged(top: &Path) -> Result<BTreeMap<String, Sides>, String> {
    let (0, out) = git(top, &["ls-files", "-u", "-z"])? else {
        return Err(UNREAD.into());
    };
    let mut files: BTreeMap<String, Sides> = BTreeMap::new();
    for entry in String::from_utf8_lossy(&out)
        .split('\0')
        .filter(|entry| !entry.is_empty())
    {
        let (about, path) = entry.split_once('\t').ok_or(UNREAD)?;
        let mut about = about.split(' ');
        let (Some(mode), Some(blob), Some(stage)) = (about.next(), about.next(), about.next())
        else {
            return Err(UNREAD.into());
        };
        let side = Some(Side {
            mode: mode.into(),
            blob: blob.into(),
        });
        let sides = files.entry(path.to_string()).or_default();
        match stage {
            "1" => sides.base = side,
            "2" => sides.ours = side,
            "3" => sides.theirs = side,
            _ => return Err(UNREAD.into()),
        }
    }
    Ok(files)
}

/// The shortest conflict marker the file can have: git's own 7, or less when
/// `.gitattributes` asks for less.
fn marker_size(top: &Path, rel: &str) -> Result<usize, String> {
    let (0, out) = git(
        top,
        &["check-attr", "-z", "conflict-marker-size", "--", rel],
    )?
    else {
        return Err(UNREAD.into());
    };
    let out = String::from_utf8_lossy(&out);
    let size = out.split('\0').nth(2).and_then(|size| size.parse().ok());
    Ok(size.filter(|n| *n > 0).unwrap_or(7).min(7))
}

fn has_markers(bytes: &[u8], size: usize) -> bool {
    bytes.split(|b| *b == b'\n').any(|line| {
        let run = |mark: u8| line.iter().take_while(|b| **b == mark).count();
        let n = run(b'<').max(run(b'>'));
        n >= size && line.get(n) == Some(&b' ')
    })
}

/// What the file at `path` holds, told by the id git would store it under, or
/// the id of its bytes as they are: a side stored with CRLF keeps them on disk.
fn holds(top: &Path, rel: &str, path: &Path, sides: &Sides) -> Result<Holds, String> {
    let id = |args: &[&str]| match git(top, args)? {
        (0, out) => Ok(String::from_utf8_lossy(&out).trim().to_string()),
        _ => Err(UNREAD.to_string()),
    };
    let now = if path.symlink_metadata().is_ok() {
        Some([
            id(&["hash-object", "--", rel])?,
            id(&["hash-object", "--no-filters", "--", rel])?,
        ])
    } else {
        None
    };
    let is = |side: &Option<Side>| match (side, &now) {
        (Some(side), Some(ids)) => ids.contains(&side.blob),
        (side, now) => side.is_none() && now.is_none(),
    };
    if is(&sides.ours) {
        return Ok(Holds::Ours);
    }
    if is(&sides.theirs) {
        return Ok(Holds::Theirs);
    }
    if now.is_none() {
        return Ok(Holds::Edited);
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(if has_markers(&bytes, marker_size(top, rel)?) {
        Holds::Markers
    } else {
        Holds::Edited
    })
}

fn file(top: &Path, rel: &str, sides: &Sides) -> File {
    let read = || {
        if !sides.plain() {
            return Err(NOT_PLAIN.to_string());
        }
        let path = file_on_disk(top, one_file(rel)?)?;
        if path.is_symlink() {
            return Err(NOT_PLAIN.into());
        }
        holds(top, rel, &path, sides)
    };
    let (holds, blocked) = match read() {
        Ok(holds) => (holds, None),
        Err(why) => (Holds::Edited, Some(why)),
    };
    File {
        path: rel.to_string(),
        holds,
        ours_deleted: sides.ours.is_none(),
        theirs_deleted: sides.theirs.is_none(),
        blocked,
    }
}

/// The files in conflict in the repository `dir` is in. A folder that is no
/// repository has none. Read only.
pub fn list(dir: &Path) -> Result<Conflicts, String> {
    let Ok(top) = top(dir) else {
        return Ok(Conflicts::default());
    };
    let files = unmerged(&top)?;
    // `hash-object` runs the repository's clean filter.
    if !files.is_empty() {
        refuse_untrusted(&top)?;
    }
    let operation = operation(&top)?;
    Ok(Conflicts {
        operation,
        finish: operation.map(|op| format!("git {} --continue", op.name())),
        files: files
            .iter()
            .map(|(rel, sides)| file(&top, rel, sides))
            .collect(),
    })
}

/// The one file in conflict a click names, checked again.
fn in_conflict(dir: &Path, rel: &str) -> Result<(PathBuf, PathBuf, Sides, Holds), String> {
    let top = top(dir)?;
    let sides = unmerged(&top)?.remove(rel).ok_or(NOT_IN_CONFLICT)?;
    refuse_untrusted(&top)?;
    let found = file(&top, rel, &sides);
    if let Some(why) = found.blocked {
        return Err(why);
    }
    let path = file_on_disk(&top, one_file(rel)?)?;
    Ok((top, path, sides, found.holds))
}

/// The merge driver the repository's own config names, if any: git would run
/// it as a program.
pub(crate) fn own_merge_driver(top: &Path) -> Result<Option<String>, String> {
    let (code, out) = git(
        top,
        &[
            "config",
            "--show-scope",
            "--includes",
            "--get-regexp",
            r"^merge\..*\.driver$",
        ],
    )?;
    match code {
        0 => Ok(String::from_utf8_lossy(&out).lines().find_map(|line| {
            let (scope, rest) = line.split_once('\t')?;
            matches!(scope, "local" | "worktree")
                .then(|| rest.split(' ').next().unwrap_or(rest).to_string())
        })),
        // git's answer when no key matches.
        1 => Ok(None),
        _ => Err("The repository's git config could not be read.".into()),
    }
}

/// Write one version of a file in conflict. It stays in conflict until
/// [`mark_resolved`].
pub fn pick(config_dir: &Path, dir: &Path, rel: &str, pick: Pick) -> Result<Picked, String> {
    let (top, path, sides, now) = in_conflict(dir, rel)?;
    let by_hand = matches!(now, Holds::Markers | Holds::Edited);
    let mut kept = None;
    // `None` removes the file: that side deleted it.
    let write = match pick {
        Pick::Manual if by_hand => None,
        Pick::Ours if now == Holds::Ours => None,
        Pick::Theirs if now == Holds::Theirs => None,
        Pick::Ours => Some(sides.ours.as_ref().map(|_| "--ours")),
        Pick::Theirs => Some(sides.theirs.as_ref().map(|_| "--theirs")),
        Pick::Manual => Some(match (&sides.ours, &sides.theirs) {
            (Some(_), Some(_)) => {
                if let Some(key) = own_merge_driver(&top)? {
                    return Err(named(&key, "resolve this"));
                }
                Some("--merge")
            }
            (Some(_), None) => Some("--ours"),
            (None, Some(_)) => Some("--theirs"),
            (None, None) => None,
        }),
    };
    if let Some(version) = write {
        if by_hand && path.symlink_metadata().is_ok() {
            let folder = keep_undone(config_dir, &top, [rel])
                .map_err(|_| NOT_COPIED)?
                .ok_or(NOT_COPIED)?;
            kept = Some(folder.display().to_string());
        }
        match version {
            Some(side) => done(&top, &["checkout", "-q", side, "--", rel], NOT_WRITTEN)?,
            None => match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(NOT_WRITTEN.into())
                }
                _ => {}
            },
        }
    }
    Ok(Picked {
        conflicts: list(dir)?,
        kept,
    })
}

/// Stage one file as it is now, which ends its conflict. A file that still
/// has conflict markers is refused.
pub fn mark_resolved(dir: &Path, rel: &str) -> Result<Conflicts, String> {
    let (top, _, _, now) = in_conflict(dir, rel)?;
    if now == Holds::Markers {
        return Err(STILL_MARKED.into());
    }
    done(&top, &["add", "-A", "--", rel], NOT_MARKED)?;
    list(dir)
}

#[cfg(test)]
#[path = "conflict_tests.rs"]
mod tests;
