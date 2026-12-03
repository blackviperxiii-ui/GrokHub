//! Code tab diff ranges beyond "Uncommitted": what the last agent turn
//! changed, and what this branch changed against its base.
//!
//! Both compare git trees. The working files become a tree through a scratch
//! index (`GIT_INDEX_FILE`), so the repo's own index, refs and files are never
//! touched; the only write is loose objects, which git's gc collects. A turn
//! mark is that tree, taken when an agent turn starts and kept per workspace.

use crate::repo::{capped, git_env, inside, status_word, Changed, Diff, FILES_CAP};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const NO_TURN: &str = "No agent turn has run in this project yet.";
pub const NO_BASE: &str = "No base branch found: there's no origin/HEAD, main or master here.";
pub const NO_TREE: &str = "git couldn't read the working files.";
const MARKS: &str = "code-turn-marks.json";
/// Workspaces whose turn mark is kept.
const MARKS_KEEP: usize = 64;
/// Bases tried, in order, after `origin/HEAD`.
const BASES: &[&str] = &["origin/main", "origin/master", "main", "master"];

/// A diff range the Code tab offers next to "Uncommitted".
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Range {
    /// Since the last agent turn started.
    Turn,
    /// Since this branch left its base.
    Branch,
}

/// The files a range changed.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    pub files: Vec<Changed>,
    /// More files changed than [`FILES_CAP`].
    pub more: bool,
    /// The base the branch range compares with, such as `origin/main`.
    pub base: Option<String>,
}

const DIFF_ARGS: &[&str] = &[
    "--no-pager",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
];

/// The working files as a tree, untracked ones included and ignored ones
/// left out. The scratch index starts as a copy of the real one, so git
/// hashes only the files that changed since it.
pub fn working_tree(dir: &Path) -> Result<String, String> {
    static N: AtomicU64 = AtomicU64::new(0);
    let scratch = std::env::temp_dir().join(format!(
        "loadout-index-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    if let Ok((0, real)) = git_env(dir, &["rev-parse", "--git-path", "index"], &[]) {
        let real = dir.join(real.trim());
        if real.is_file() {
            let _ = std::fs::copy(&real, &scratch);
        }
    }
    let env = [("GIT_INDEX_FILE", scratch.as_os_str())];
    let tree = git_env(dir, &["add", "-A", "--", "."], &env).and_then(|(code, _)| {
        if code != 0 {
            return Err(NO_TREE.to_string());
        }
        match git_env(dir, &["write-tree"], &env)? {
            (0, out) if !out.trim().is_empty() => Ok(out.trim().to_string()),
            _ => Err(NO_TREE.to_string()),
        }
    });
    let _ = std::fs::remove_file(&scratch);
    tree
}

fn marks_path(config_dir: &Path) -> PathBuf {
    config_dir.join(MARKS)
}

fn read_marks(config_dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(marks_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn key(dir: &Path) -> String {
    dir.display().to_string()
}

/// Mark the start of an agent turn in `dir`: the tree the "Last turn" range
/// compares with until the next turn starts.
pub fn mark_turn(config_dir: &Path, dir: &Path) -> Result<(), String> {
    let tree = working_tree(dir)?;
    let mut marks = read_marks(config_dir);
    marks.remove(&key(dir));
    while marks.len() >= MARKS_KEEP {
        let Some(first) = marks.keys().next().cloned() else {
            break;
        };
        marks.remove(&first);
    }
    marks.insert(key(dir), tree);
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_string(&marks).map_err(|e| e.to_string())?;
    let tmp = config_dir.join(format!("{MARKS}.tmp"));
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, marks_path(config_dir)).map_err(|e| e.to_string())
}

/// The base branch: `origin/HEAD` when set, else the first of [`BASES`].
pub fn base_branch(dir: &Path) -> Option<String> {
    if let Ok((0, out)) = git_env(
        dir,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--verify",
            "--quiet",
            "origin/HEAD",
        ],
        &[],
    ) {
        let name = out.trim();
        if !name.is_empty() && name != "origin/HEAD" {
            return Some(name.to_string());
        }
    }
    BASES.iter().find_map(|b| {
        let spec = format!("{b}^{{commit}}");
        matches!(
            git_env(dir, &["rev-parse", "--verify", "--quiet", &spec], &[]),
            Ok((0, _))
        )
        .then(|| b.to_string())
    })
}

/// The tree-ish a range starts from, and the base's name for the branch range.
fn start(config_dir: &Path, dir: &Path, range: Range) -> Result<(String, Option<String>), String> {
    match range {
        Range::Turn => read_marks(config_dir)
            .remove(&key(dir))
            .map(|tree| (tree, None))
            .ok_or_else(|| NO_TURN.to_string()),
        Range::Branch => {
            let base = base_branch(dir).ok_or_else(|| NO_BASE.to_string())?;
            match git_env(dir, &["merge-base", "HEAD", &base], &[])? {
                (0, out) if !out.trim().is_empty() => Ok((out.trim().to_string(), Some(base))),
                _ => Err(NO_BASE.to_string()),
            }
        }
    }
}

/// `git diff --name-status -z` records: a status letter, then the path.
pub fn parse_name_status(out: &str) -> Vec<Changed> {
    let mut files = Vec::new();
    let mut parts = out.split('\0').filter(|s| !s.is_empty());
    while let (Some(code), Some(path)) = (parts.next(), parts.next()) {
        let x = code.chars().next().unwrap_or(' ');
        let status = match x {
            'T' => "changed",
            _ => status_word(x, ' '),
        };
        files.push(Changed {
            path: path.to_string(),
            status: status.into(),
            staged: false,
        });
    }
    files
}

/// The files `range` changed, up to [`FILES_CAP`].
pub fn changes(config_dir: &Path, dir: &Path, range: Range) -> Result<Changes, String> {
    let (from, base) = start(config_dir, dir, range)?;
    let to = working_tree(dir)?;
    let args = [DIFF_ARGS, &["--name-status", "-z", &from, &to]].concat();
    let (code, out) = git_env(dir, &args, &[])?;
    if code != 0 {
        return Err("git couldn't list the changes.".into());
    }
    let files = parse_name_status(&out);
    Ok(Changes {
        more: files.len() > FILES_CAP,
        files: files.into_iter().take(FILES_CAP).collect(),
        base,
    })
}

/// One file's diff in `range`. Capped like [`crate::repo::diff`].
pub fn diff(config_dir: &Path, dir: &Path, rel: &str, range: Range) -> Result<Diff, String> {
    let rel = inside(rel)?;
    let (from, _) = start(config_dir, dir, range)?;
    let to = working_tree(dir)?;
    let args = [DIFF_ARGS, &[&from, &to, "--", rel]].concat();
    match git_env(dir, &args, &[])? {
        (0, text) => Ok(capped(rel, text)),
        _ => Err("git couldn't show this file's changes.".into()),
    }
}

#[cfg(test)]
#[path = "range_tests.rs"]
mod tests;
