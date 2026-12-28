//! Project chat diff ranges beyond "Uncommitted": what the last agent turn
//! changed, and what this branch changed against its base.
//!
//! Both compare git trees. The working files become a tree through a scratch
//! index (`GIT_INDEX_FILE`), so the repo's own index, refs and files are never
//! touched; the only write is loose objects, which git's gc collects. A turn
//! mark is that tree, taken when an agent turn starts and kept per workspace.

use crate::repo::{capped, git_bytes, git_env, inside, status_word, Changed, Diff, FILES_CAP};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const NO_TURN: &str = "No agent turn has run in this project yet.";
pub const NO_BASE: &str = "No base branch found: there's no origin/HEAD, main or master here.";
pub const NO_TREE: &str = "git couldn't read the working files.";
pub const UNDO_FAILED: &str = "git couldn't put this file back.";
pub const KEEP_FAILED: &str = "git couldn't keep this file.";
pub const NOT_ONE_FILE: &str = "Undo and Keep work on one file at a time.";
pub const HUNK_STALE: &str = "This change moved since it was shown. Look at the diff again.";
pub const HUNK_FAILED: &str = "git couldn't apply this one change. Nothing was changed.";
pub const MAY_PREDATE: &str =
    "This file may be older than the reply, and there's no copy to put back. It was left alone.";
pub const ODD_NAME: &str = "This file's name isn't valid text, so it was left alone.";
pub const NOT_KEPT: &str =
    "The files couldn't be copied somewhere safe first, so nothing was undone.";
const MARKS: &str = "code-turn-marks.json";
/// Holds a folder per undo: the files it removed or wrote over.
const UNDONE: &str = "code-undone";
/// Undos whose files are kept however old they are.
const UNDONE_KEEP: usize = 50;
/// How long the files of any undo are kept at least.
const UNDONE_KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Workspaces whose turn mark is kept.
const MARKS_KEEP: usize = 64;
/// Bases tried, in order, after `origin/HEAD`.
const BASES: &[&str] = &["origin/main", "origin/master", "main", "master"];

/// A diff range project chat offers next to "Uncommitted".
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
    // Paths are read from the top level, whatever the person's config says.
    "-c",
    "diff.relative=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    // A repository inside this one may be set to never show as changed.
    "--ignore-submodules=none",
];

/// What a patch needs on top of [`DIFF_ARGS`], whatever the person's git
/// config says: three lines of context and the `a/` and `b/` prefixes.
const PATCH_ARGS: &[&str] = &["-U3", "--src-prefix=a/", "--dst-prefix=b/"];

/// Writes a file with the line endings it has in git.
const KEEP_LF: &[&str] = &["-c", "core.autocrlf=input"];

/// How a tree marks a repository inside this one.
const REPO_MODE: &str = "160000";

/// Most paths one git command is given.
const PATHS_AT_ONCE: usize = 100;

/// The working files as a tree, untracked ones included and ignored ones
/// left out. The scratch index starts as a copy of the real one, so git
/// hashes only the files that changed since it.
pub fn working_tree(dir: &Path) -> Result<String, String> {
    let scratch = private_temp_index("loadout-index")?;
    let env = [("GIT_INDEX_FILE", scratch.as_os_str())];
    let mut copied = false;
    if let Ok((0, real)) = git_env(dir, &["rev-parse", "--git-path", "index"], &[]) {
        let real = dir.join(real.trim());
        // The copy keeps the real index's time, so git still rehashes a file
        // changed in the same second the index was written ("racy git").
        if real.is_file() && std::fs::copy(&real, &scratch).is_ok() {
            copied = true;
            if let Ok(when) = std::fs::metadata(&real).and_then(|m| m.modified()) {
                let _ = std::fs::File::options()
                    .write(true)
                    .open(&scratch)
                    .and_then(|f| f.set_modified(when));
            }
        }
    }
    // A newly initialized repo has no `.git/index` yet. The private scratch
    // file starts empty, and git rejects that as "index file smaller than
    // expected". Seed a valid empty index when the copy is skipped or fails.
    if !copied {
        match git_env(dir, &["read-tree", "--empty"], &env) {
            Ok((0, _)) => {}
            _ => {
                let _ = std::fs::remove_file(&scratch);
                return Err(NO_TREE.to_string());
            }
        }
    }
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

fn private_temp_index(prefix: &str) -> Result<PathBuf, String> {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    let pid = std::process::id();
    let now = nyx_core::now_ms();
    for _ in 0..32 {
        let seq = N.fetch_add(1, Ordering::Relaxed);
        let candidate = base.join(format!("{prefix}-{pid}-{now}-{seq}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("could not create private scratch index".into())
}

fn marks_path(config_dir: &Path) -> PathBuf {
    config_dir.join(MARKS)
}

/// Where an agent turn started.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(from = "SavedMark")]
struct Mark {
    tree: String,
    /// What git ignored then, by path from the top level; a folder ends in
    /// `/`. The tree has none of it, so an ignore rule that goes away makes
    /// such a file look new. A repository inside this one is listed as a
    /// folder too: the tree names it but has none of its files. `None` when
    /// it isn't known.
    ignored: Option<Vec<String>>,
    /// When the turn started, in milliseconds since 1970.
    at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum SavedMark {
    /// Before the ignored files were kept.
    Tree(String),
    Full {
        tree: String,
        ignored: Option<Vec<String>>,
        at: Option<u64>,
    },
}

impl From<SavedMark> for Mark {
    fn from(saved: SavedMark) -> Self {
        match saved {
            SavedMark::Tree(tree) => Mark {
                tree,
                ignored: None,
                at: None,
            },
            SavedMark::Full { tree, ignored, at } => Mark { tree, ignored, at },
        }
    }
}

impl Mark {
    /// The file at `path` was last written before the turn, so the turn can
    /// only have moved it there.
    fn older(&self, path: &Path) -> bool {
        let written = path
            .symlink_metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        match (written, self.at) {
            (Some(written), Some(at)) => written.as_millis() < u128::from(at),
            _ => false,
        }
    }

    /// `rel`, a file the tree doesn't have, may have been there all the same.
    fn may_predate(&self, rel: &str) -> bool {
        self.ignored.as_ref().is_none_or(|paths| {
            paths.iter().any(|p| {
                p.trim_end_matches('/') == rel || (p.ends_with('/') && rel.starts_with(p.as_str()))
            })
        })
    }
}

/// What git ignores under `dir` now, whole folders as one entry.
fn ignored_now(dir: &Path) -> Option<Vec<String>> {
    let args = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "--full-name",
        "-z",
    ];
    match git_env(dir, &args, &[]) {
        Ok((0, out)) => Some(
            out.split('\0')
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect(),
        ),
        _ => None,
    }
}

/// A tree's entries as (mode, object id, path from the top level).
fn entries(dir: &Path, tree: &str) -> Result<Vec<(String, String, String)>, String> {
    match git_env(dir, &["ls-tree", "-r", "-z", "--full-tree", tree], &[])? {
        (0, out) => Ok(out
            .split('\0')
            .filter_map(|line| {
                let (about, path) = line.split_once('\t')?;
                let mut about = about.split(' ');
                let (mode, id) = (about.next()?, about.nth(1)?);
                Some((mode.into(), id.into(), path.into()))
            })
            .collect()),
        _ => Err(NO_TREE.into()),
    }
}

/// The files among `changed` that undoing the turn could lose for good: each
/// may be older than the turn, and the mark has no copy of it.
fn only_copies(
    dir: &Path,
    top: &Path,
    mark: &Mark,
    changed: &[Changed],
) -> Result<BTreeSet<String>, String> {
    let mut only: BTreeSet<String> = changed
        .iter()
        .filter(|f| f.status == "added" && mark.may_predate(&f.path))
        .map(|f| f.path.clone())
        .collect();
    let moved: Vec<&Changed> = changed
        .iter()
        .filter(|f| mark.older(&top.join(&f.path)))
        .collect();
    if moved.is_empty() {
        return Ok(only);
    }
    let kept: BTreeSet<String> = entries(dir, &mark.tree)?
        .into_iter()
        .map(|(_, id, _)| id)
        .collect();
    let now: BTreeMap<String, String> = entries(dir, &working_tree(dir)?)?
        .into_iter()
        .map(|(_, id, path)| (path, id))
        .collect();
    only.extend(
        moved
            .into_iter()
            .filter(|f| now.get(&f.path).is_none_or(|id| !kept.contains(id)))
            .map(|f| f.path.clone()),
    );
    Ok(only)
}

fn read_marks_checked(config_dir: &Path) -> Result<BTreeMap<String, Mark>, String> {
    let path = marks_path(config_dir);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.to_string()),
    };
    serde_json::from_str(&raw).map_err(|e| format!("corrupt {}: {e}", path.display()))
}

fn read_marks(config_dir: &Path) -> BTreeMap<String, Mark> {
    read_marks_checked(config_dir).unwrap_or_default()
}

fn key(dir: &Path) -> String {
    dir.display().to_string()
}

/// Mark the start of an agent turn in `dir`: the tree the "Last turn" range
/// compares with until the next turn starts. The last turn's mark goes first:
/// when this one can't be taken or saved, Undo must not reach back past it.
pub fn mark_turn(config_dir: &Path, dir: &Path) -> Result<(), String> {
    drop_mark(config_dir, dir)?;
    let at = Some(nyx_core::now_ms());
    let tree = working_tree(dir)?;
    let entries = entries(dir, &tree)?;
    let repos = entries
        .into_iter()
        .filter(|(mode, _, _)| mode == REPO_MODE)
        .map(|(_, _, path)| format!("{path}/"));
    let ignored = ignored_now(dir).map(|mut paths| {
        paths.extend(repos);
        paths
    });
    save_mark(config_dir, dir, Mark { tree, ignored, at })
}

fn drop_mark(config_dir: &Path, dir: &Path) -> Result<(), String> {
    let mut marks = read_marks_checked(config_dir)?;
    if marks.remove(&key(dir)).is_none() {
        return Ok(());
    }
    // A full disk can still delete. That costs the other projects their marks,
    // so they have nothing to undo until their next turn.
    write_marks(config_dir, &marks)
        .or_else(|_| std::fs::remove_file(marks_path(config_dir)).map_err(|e| e.to_string()))
}

fn save_mark(config_dir: &Path, dir: &Path, mark: Mark) -> Result<(), String> {
    let mut marks = read_marks_checked(config_dir)?;
    marks.remove(&key(dir));
    while marks.len() >= MARKS_KEEP {
        let Some(first) = marks.keys().next().cloned() else {
            break;
        };
        marks.remove(&first);
    }
    marks.insert(key(dir), mark);
    write_marks(config_dir, &marks)
}

fn write_marks(config_dir: &Path, marks: &BTreeMap<String, Mark>) -> Result<(), String> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;
    let body = serde_json::to_string(marks).map_err(|e| e.to_string())?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!("{MARKS}.{}.{seq}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, body) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&tmp, marks_path(config_dir)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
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
            .map(|mark| (mark.tree, None))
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
            rewind_step: None,
        });
    }
    files
}

/// Every file under `dir` that differs from the tree `from`, by its path from
/// the repository's top level.
fn changed_since(dir: &Path, from: &str) -> Result<Vec<Changed>, String> {
    let to = working_tree(dir)?;
    let args = [DIFF_ARGS, &["--name-status", "-z", from, &to, "--", "."]].concat();
    match git_env(dir, &args, &[])? {
        (0, out) => Ok(parse_name_status(&out)),
        _ => Err("git couldn't list the changes.".into()),
    }
}

/// The files `range` changed, up to [`FILES_CAP`].
pub fn changes(config_dir: &Path, dir: &Path, range: Range) -> Result<Changes, String> {
    let (from, base) = start(config_dir, dir, range)?;
    let files = changed_since(dir, &from)?;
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
    let patch = patch_since(dir, &from, rel)?;
    Ok(capped(rel, String::from_utf8_lossy(&patch).into_owned()))
}

/// The patch from the tree `from` to the working files, for one file named by
/// its path from the top level.
fn patch_since(dir: &Path, from: &str, rel: &str) -> Result<Vec<u8>, String> {
    let to = working_tree(dir)?;
    let spec = top_spec(rel);
    let args = [DIFF_ARGS, PATCH_ARGS, &[from, &to, "--", &spec]].concat();
    match git_bytes(dir, &args, &[])? {
        (0, patch) => Ok(patch),
        _ => Err("git couldn't show this file's changes.".into()),
    }
}

fn turn_mark(config_dir: &Path, dir: &Path) -> Result<Mark, String> {
    read_marks(config_dir)
        .remove(&key(dir))
        .ok_or_else(|| NO_TURN.to_string())
}

/// The repository's top level: the paths a range lists are relative to it.
pub(crate) fn top(dir: &Path) -> Result<PathBuf, String> {
    match git_env(dir, &["rev-parse", "--show-toplevel"], &[])? {
        (0, out) if !out.trim().is_empty() => Ok(PathBuf::from(out.trim())),
        _ => Err(NO_TREE.into()),
    }
}

/// `rel` as a pathspec from the repository's top level, read literally.
fn top_spec(rel: &str) -> String {
    format!(":(top,literal){rel}")
}

/// `rel` as one file path from the top level: plain names only, no `.`/`..`.
/// git's output is read as text, so a name that isn't valid text comes with
/// the replacement character and could be the name of another file.
pub(crate) fn one_file(rel: &str) -> Result<&str, String> {
    let rel = inside(rel)?;
    if rel.contains(char::REPLACEMENT_CHARACTER) {
        return Err(ODD_NAME.into());
    }
    if Path::new(rel)
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        Ok(rel)
    } else {
        Err(NOT_ONE_FILE.into())
    }
}

/// Whether `rel` was a file when the turn began. A folder there is refused,
/// and a mark git can't read is an error, never "not there".
fn file_at_mark(dir: &Path, mark: &str, rel: &str) -> Result<bool, String> {
    match git_env(dir, &["cat-file", "-t", mark], &[])? {
        (0, kind) if kind.trim() == "tree" => {}
        _ => return Err(NO_TURN.into()),
    }
    match git_env(dir, &["cat-file", "-t", &format!("{mark}:{rel}")], &[])? {
        (0, kind) if kind.trim() == "blob" => Ok(true),
        (0, _) => Err(NOT_ONE_FILE.into()),
        _ => Ok(false),
    }
}

/// `rel` on disk under `top`: never a folder, and never reached through a
/// linked folder that leads out of the repository. Something else standing
/// where one of its folders was is refused too: git would remove it.
pub(crate) fn file_on_disk(top: &Path, rel: &str) -> Result<PathBuf, String> {
    let path = top.join(rel);
    if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(NOT_ONE_FILE.into());
    }
    let mut above = top.to_path_buf();
    for part in Path::new(rel)
        .parent()
        .into_iter()
        .flat_map(Path::components)
    {
        above.push(part);
        if above.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            return Err(NOT_ONE_FILE.into());
        }
    }
    let root = top.canonicalize().map_err(|_| NO_TREE.to_string())?;
    match path.parent().map(Path::canonicalize) {
        Some(Ok(parent)) if !parent.starts_with(&root) => Err(NOT_ONE_FILE.into()),
        _ => Ok(path),
    }
}

/// Git options for writing `path` in the working files. `core.autocrlf` would
/// turn a file that has only LF line endings into CRLF, every line of it.
fn line_endings(path: &Path) -> &'static [&'static str] {
    let lf_only = path.symlink_metadata().is_ok_and(|m| m.is_file())
        && std::fs::read(path).is_ok_and(|bytes| !bytes.windows(2).any(|w| w == b"\r\n"));
    if lf_only {
        KEEP_LF
    } else {
        &[]
    }
}

/// `git restore` for the working files alone. `submodule.recurse` would reset
/// a repository inside this one, uncommitted edits included.
fn restore(tree: &str) -> [&str; 7] {
    [
        "-c",
        "submodule.recurse=false",
        "restore",
        "--source",
        tree,
        "--worktree",
        "--",
    ]
}

/// `path` is a folder with nothing but folders in it, at any depth, and none
/// of them is a repository's.
fn only_folders(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_dir())
        && path.file_name().is_none_or(|name| name != ".git")
        && std::fs::read_dir(path).is_ok_and(|entries| {
            entries
                .into_iter()
                .all(|entry| entry.is_ok_and(|e| only_folders(&e.path())))
        })
}

/// Remove a folder that has [`only_folders`] in it, one empty folder at a time.
fn remove_folders(path: &Path) {
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        remove_folders(&entry.path());
    }
    let _ = std::fs::remove_dir(path);
}

/// Refuse to undo `rel` when that could lose the only copy of a file.
fn check_copy(dir: &Path, top: &Path, mark: &Mark, rel: &str, there: bool) -> Result<(), String> {
    let file = Changed {
        path: rel.into(),
        status: if there { "modified" } else { "added" }.into(),
        staged: false,
        rewind_step: None,
    };
    if only_copies(dir, top, mark, &[file])?.is_empty() {
        Ok(())
    } else {
        Err(MAY_PREDATE.into())
    }
}

/// Copy the files an undo is about to remove or write over into a folder of
/// their own under `config_dir`, and return it. git can't always tell a file
/// the turn made from the last copy of an older one, so nothing is undone
/// until this worked. `None` when none of `rels` is on disk.
pub(crate) fn keep_undone<'a>(
    config_dir: &Path,
    top: &Path,
    rels: impl IntoIterator<Item = &'a str>,
) -> Result<Option<PathBuf>, String> {
    static N: AtomicU64 = AtomicU64::new(0);
    let all = config_dir.join(UNDONE);
    let seq = N.fetch_add(1, Ordering::Relaxed);
    // Named by time, so the oldest sorts first.
    let name = format!("{:013}-{seq:06}-{}", nyx_core::now_ms(), std::process::id());
    let folder = all.join(name);
    let mut any = false;
    for rel in rels {
        let Ok(path) = one_file(rel).and_then(|rel| file_on_disk(top, rel)) else {
            continue;
        };
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if !any {
            private_dir(&folder).map_err(|_| NOT_KEPT)?;
            any = true;
        }
        let copy = folder.join(rel);
        let made = copy.parent().map_or(Ok(()), std::fs::create_dir_all);
        made.and_then(|()| {
            if meta.is_symlink() {
                // Where it leads, the way git stores a link.
                let to = std::fs::read_link(&path)?;
                std::fs::write(&copy, to.as_os_str().as_encoded_bytes())
            } else {
                std::fs::copy(&path, &copy).map(|_| ())
            }
        })
        .map_err(|_| {
            let _ = std::fs::remove_dir_all(&folder);
            NOT_KEPT
        })?;
    }
    if !any {
        return Ok(None);
    }
    let mut kept: Vec<PathBuf> = std::fs::read_dir(&all)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    kept.sort();
    let week_ago = nyx_core::now_ms().saturating_sub(UNDONE_KEEP_MS);
    let old = |path: &&PathBuf| {
        let name = path.file_name().and_then(|n| n.to_str());
        let at = name.and_then(|n| n.split('-').next()?.parse::<u64>().ok());
        at.is_some_and(|at| at < week_ago)
    };
    for old in kept.iter().rev().skip(UNDONE_KEEP).filter(old) {
        let _ = std::fs::remove_dir_all(old);
    }
    Ok(Some(folder))
}

/// A folder only this person can open: ignored files may hold secrets.
fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        make.mode(0o700);
    }
    make.create(path)
}

/// Undo one file of the last turn: it goes back to how the turn found it.
/// A file the turn added is removed. Only that file is touched; the repo's
/// index and other files stay as they are.
pub fn undo(config_dir: &Path, dir: &Path, rel: &str) -> Result<(), String> {
    let rel = one_file(rel)?;
    let mark = turn_mark(config_dir, dir)?;
    let spec = top_spec(rel);
    let top = top(dir)?;
    let path = file_on_disk(&top, rel)?;
    let there = file_at_mark(dir, &mark.tree, rel)?;
    check_copy(dir, &top, &mark, rel, there)?;
    keep_undone(config_dir, &top, [rel])?;
    if !there {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(UNDO_FAILED.into()),
        };
    }
    let args = [line_endings(&path), &restore(&mark.tree), &[&spec]].concat();
    match git_env(dir, &args, &[])? {
        (0, _) => Ok(()),
        _ => Err(UNDO_FAILED.into()),
    }
}

/// Keep one file of the last turn: the turn mark takes the file as it is
/// now, so it leaves the "Last turn" list and Undo no longer reaches it.
pub fn keep(config_dir: &Path, dir: &Path, rel: &str) -> Result<(), String> {
    let rel = one_file(rel)?;
    let mark = turn_mark(config_dir, dir)?;
    let top = top(dir)?;
    let path = file_on_disk(&top, rel)?;
    file_at_mark(dir, &mark.tree, rel)?;
    let spec = top_spec(rel);
    // A file gone from disk leaves the mark too; `add` would refuse a path
    // that matches no file.
    let take: &[&str] = if path.symlink_metadata().is_ok() {
        &["add", "-A", "--"]
    } else {
        &["rm", "--cached", "-q", "--ignore-unmatch", "--"]
    };
    let take = [take, &[spec.as_str()]].concat();
    let tree = edit_tree(dir, &mark.tree, &take, KEEP_FAILED)?;
    save_mark(config_dir, dir, Mark { tree, ..mark })
}

/// The tree `from` after one git command changed it in a scratch index.
fn edit_tree(dir: &Path, from: &str, change: &[&str], failed: &str) -> Result<String, String> {
    let scratch = private_temp_index("loadout-keep")?;
    let env = [("GIT_INDEX_FILE", scratch.as_os_str())];
    let run = |args: &[&str]| match git_env(dir, args, &env)? {
        (0, out) => Ok(out),
        _ => Err(failed.to_string()),
    };
    let tree = run(&["read-tree", from])
        .and_then(|_| run(change))
        .and_then(|_| run(&["write-tree"]));
    let _ = std::fs::remove_file(&scratch);
    match tree?.trim() {
        "" => Err(failed.to_string()),
        tree => Ok(tree.to_string()),
    }
}

/// What to do with one hunk of the last turn's diff.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HunkChoice {
    /// Keep it: the turn mark takes the hunk, so it leaves the diff.
    Accept,
    /// Undo it on disk.
    Reject,
}

/// Accept or reject one hunk of `rel`'s last-turn diff and touch no other
/// hunk. `shown` is the hunk as [`diff`] gave it, from its `@@` line on; when
/// the diff has no such hunk now, nothing changes.
pub fn hunk(
    config_dir: &Path,
    dir: &Path,
    rel: &str,
    shown: &str,
    choice: HunkChoice,
) -> Result<(), String> {
    let rel = one_file(rel)?;
    let mark = turn_mark(config_dir, dir)?;
    let top = top(dir)?;
    let path = file_on_disk(&top, rel)?;
    let there = file_at_mark(dir, &mark.tree, rel)?;
    if choice == HunkChoice::Reject {
        check_copy(dir, &top, &mark, rel, there)?;
    }
    let patch = one_hunk_patch(&patch_since(dir, &mark.tree, rel)?, shown, choice)?;
    let file = private_temp_index("loadout-hunk")?;
    let done = std::fs::write(&file, patch)
        .map_err(|e| e.to_string())
        .and_then(|()| {
            let name = file.to_string_lossy();
            // Git config can turn on whitespace fixes, which would change
            // lines outside the hunk's own edit.
            let apply = |how: &'static str| {
                [
                    "apply",
                    "--whitespace=nowarn",
                    "--no-ignore-whitespace",
                    how,
                    &name,
                ]
            };
            match choice {
                HunkChoice::Accept => {
                    let tree = edit_tree(&top, &mark.tree, &apply("--cached"), HUNK_FAILED)?;
                    save_mark(config_dir, dir, Mark { tree, ..mark })
                }
                HunkChoice::Reject => {
                    keep_undone(config_dir, &top, [rel])?;
                    let args = [line_endings(&path), &apply("--reverse")].concat();
                    match git_env(&top, &args, &[])? {
                        (0, _) => Ok(()),
                        _ => Err(HUNK_FAILED.into()),
                    }
                }
            }
        });
    let _ = std::fs::remove_file(&file);
    done
}

/// `patch` cut down to its header and the hunk `shown`.
fn one_hunk_patch(patch: &[u8], shown: &str, choice: HunkChoice) -> Result<Vec<u8>, String> {
    let mut head: Vec<&[u8]> = Vec::new();
    let mut hunks: Vec<Vec<&[u8]>> = Vec::new();
    for line in patch.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"@@ ") {
            hunks.push(vec![line]);
        } else if line.starts_with(b"diff --git ") && !head.is_empty() {
            // A file that became a link is two patches; one hunk of it is no
            // state the file can be in.
            return Err(HUNK_FAILED.into());
        } else if let Some(hunk) = hunks.last_mut() {
            hunk.push(line);
        } else if !line.starts_with(b"old mode ") && !line.starts_with(b"new mode ") {
            head.push(line);
        }
    }
    let shown = shown.trim_end_matches('\n');
    let hunk = hunks
        .into_iter()
        .map(|lines| lines.concat())
        .find(|h| String::from_utf8_lossy(h).trim_end_matches('\n') == shown)
        .ok_or(HUNK_STALE)?;
    let split = hunk.iter().position(|b| *b == b'\n').ok_or(HUNK_STALE)?;
    let at = String::from_utf8_lossy(&hunk[..split]).into_owned();
    let mut out = head.concat();
    out.extend_from_slice(alone(&at, choice).ok_or(HUNK_FAILED)?.as_bytes());
    out.extend_from_slice(&hunk[split..]);
    Ok(out)
}

/// A hunk's `@@` line for a patch that holds only that hunk. git looks for the
/// hunk where it would sit with every earlier hunk applied. Here none is, so
/// both sides start where the file being patched has it, or a repeated block
/// could take the change in the wrong place.
fn alone(at: &str, choice: HunkChoice) -> Option<String> {
    let mut parts = at.split(' ');
    let (old, new) = (parts.nth(1)?, parts.next()?);
    let side = |s: &str, sign: char| {
        let s = s.strip_prefix(sign)?;
        let (from, count) = s.split_once(',').unwrap_or((s, "1"));
        Some((from.parse::<usize>().ok()?, count.parse::<usize>().ok()?))
    };
    let ((old_at, old_n), (new_at, new_n)) = (side(old, '-')?, side(new, '+')?);
    // An empty side starts at 0 and is the whole file, so nothing shifts.
    let (old_at, new_at) = match choice {
        _ if old_n == 0 || new_n == 0 => (old_at, new_at),
        HunkChoice::Accept => (old_at, old_at),
        HunkChoice::Reject => (new_at, new_at),
    };
    Some(format!("@@ -{old_at},{old_n} +{new_at},{new_n} @@"))
}

/// What [`undo_all`] did.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Undone {
    /// Paths that are still changed.
    pub left: Vec<String>,
    /// The folder with the files it removed or wrote over, as they were.
    pub kept: Option<PathBuf>,
}

/// Undo every file of the last turn, past [`FILES_CAP`] too. Left as they are,
/// and named: a file that may be older than the turn, a
/// repository inside this one, or one git or the disk refused. One such file
/// never stops the others. The repo's index stays as it is.
pub fn undo_all(config_dir: &Path, dir: &Path) -> Result<Undone, String> {
    let mark = turn_mark(config_dir, dir)?;
    let mut files = changed_since(dir, &mark.tree)?;
    let top = top(dir)?;
    let only = only_copies(dir, &top, &mark, &files)?;
    files.retain(|f| !only.contains(&f.path));
    let kept = keep_undone(config_dir, &top, files.iter().map(|f| f.path.as_str()))?;
    let before = working_tree(dir)?;
    let ids = |tree: &str| -> Result<BTreeMap<String, (String, String)>, String> {
        let entries = entries(dir, tree)?.into_iter();
        Ok(entries.map(|(mode, id, path)| (path, (mode, id))).collect())
    };
    let (at_mark, now) = (ids(&mark.tree)?, ids(&before)?);
    let (added, back): (Vec<&Changed>, Vec<&Changed>) =
        files.iter().partition(|f| f.status == "added");
    // New files go first: one may stand where a folder of the turn's start
    // was, or the other way round.
    let mut removed = Vec::new();
    for f in added {
        if let Ok(path) = one_file(&f.path).and_then(|rel| file_on_disk(&top, rel)) {
            let endings = line_endings(&path);
            if std::fs::remove_file(path).is_ok() {
                removed.push((&f.path, endings));
            }
        }
    }
    let (lf, other): (Vec<&Changed>, Vec<&Changed>) = back
        .into_iter()
        // A name that isn't UTF-8 can't be handed back to git, which would
        // then restore none of the files named with it.
        .filter(|f| !f.path.contains(char::REPLACEMENT_CHARACTER))
        // git has only the commit of a repository inside this one, so nothing
        // here can put its files back.
        .filter(|f| {
            at_mark
                .get(&f.path)
                .is_some_and(|(mode, _)| mode != REPO_MODE)
        })
        // A folder that still holds a file is not the turn's to remove.
        .filter(|f| {
            let path = top.join(&f.path);
            if only_folders(&path) {
                remove_folders(&path);
            }
            file_on_disk(&top, &f.path).is_ok()
        })
        .partition(|f| !line_endings(&top.join(&f.path)).is_empty());
    for (options, group) in [(KEEP_LF, lf), (&[][..], other)] {
        for some in group.chunks(PATHS_AT_ONCE) {
            let specs: Vec<String> = some.iter().map(|f| top_spec(&f.path)).collect();
            let mut args = [options, &restore(&mark.tree)].concat();
            args.extend(specs.iter().map(String::as_str));
            git_env(dir, &args, &[])?;
        }
    }
    let still_changed = || {
        changed_since(dir, &mark.tree).map_err(|e| match &kept {
            Some(kept) => format!("{e} The undone files are kept in {}.", kept.display()),
            None => e,
        })
    };
    let mut left = still_changed()?;
    // A file whose old name could not be put back returns to its new one.
    let lost: BTreeSet<&String> = left
        .iter()
        .filter_map(|f| at_mark.get(&f.path).map(|(_, id)| id))
        .collect();
    let again: Vec<_> = removed
        .into_iter()
        .filter(|(path, _)| now.get(*path).is_some_and(|(_, id)| lost.contains(id)))
        .filter(|(path, _)| file_on_disk(&top, path).is_ok())
        .collect();
    if !again.is_empty() {
        for (path, endings) in again {
            let spec = top_spec(path);
            let args = [endings, &restore(&before), &[&spec]].concat();
            git_env(dir, &args, &[])?;
        }
        left = still_changed()?;
    }
    Ok(Undone {
        left: left.into_iter().map(|f| f.path).collect(),
        kept,
    })
}

#[cfg(test)]
#[path = "range_tests.rs"]
mod tests;
