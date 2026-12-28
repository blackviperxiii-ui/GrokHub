//! What `delete_file`, `rename_path`, `multi_edit` and `apply_patch` share.
//! One list of the paths a call changes, for every gate that asks, and one
//! step that makes a call's changes: all of them, or none.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::lock::with_file_locks;
use super::patch::{self, Section};
use super::search_replace::{load, Missed};
use super::{full_path, reach, str_field, ToolErrorKind, ToolOutput};

pub(crate) const APPLY_PATCH: &str = "apply_patch";
pub(crate) const DELETE_FILE: &str = "delete_file";
pub(crate) const MULTI_EDIT: &str = "multi_edit";
pub(crate) const RENAME_PATH: &str = "rename_path";

/// The app's own tools that change files by path.
pub(crate) fn is_file_change(name: &str) -> bool {
    matches!(
        name,
        "write" | "search_replace" | APPLY_PATCH | DELETE_FILE | MULTI_EDIT | RENAME_PATH
    )
}

/// The argument keys that hold a file tool's one path, in the order the tool
/// reads them.
pub(crate) fn path_keys(name: &str) -> &'static [&'static str] {
    match name {
        "write" | DELETE_FILE => &["path", "file_path", "target_file"],
        "search_replace" | MULTI_EDIT => &["file_path", "path", "target_file"],
        _ => &[],
    }
}

/// What a call leaves at a path it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaves {
    File,
    /// Nothing: the file moved to another path.
    Moved,
    /// Nothing: the file was deleted.
    Deleted,
}

/// Every path a file change touches, as the call writes them, and what it
/// leaves there. Empty for any other tool, and for a call the tool itself
/// refuses because it can't be read.
pub(crate) fn changes(name: &str, args: &Value) -> Vec<(String, Leaves)> {
    let mut out = match name {
        RENAME_PATH => vec![
            (str_field(args, "from"), Leaves::Moved),
            (str_field(args, "to"), Leaves::File),
        ],
        APPLY_PATCH => patch::parse(patch_text(args))
            .unwrap_or_default()
            .into_iter()
            .flat_map(|section| match section {
                Section::Add { path, .. } => vec![(path, Leaves::File)],
                Section::Delete { path, .. } => vec![(path, Leaves::Deleted)],
                Section::Update { path, to: None, .. } => vec![(path, Leaves::File)],
                Section::Update {
                    path, to: Some(to), ..
                } => vec![(path, Leaves::Moved), (to, Leaves::File)],
            })
            .collect(),
        _ => {
            let leaves = if name == DELETE_FILE {
                Leaves::Deleted
            } else {
                Leaves::File
            };
            path_keys(name)
                .iter()
                .map(|key| str_field(args, key))
                .find(|path| !path.is_empty())
                .map(|path| (path, leaves))
                .into_iter()
                .collect()
        }
    };
    let mut seen = std::collections::HashSet::new();
    out.retain(|(path, _)| !path.is_empty() && seen.insert(path.clone()));
    out
}

/// The paths of [`changes`].
pub(crate) fn changed_paths(name: &str, args: &Value) -> Vec<String> {
    changes(name, args)
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

/// [`changed_paths`] for arguments still in JSON text.
pub(crate) fn changed_paths_in(name: &str, arguments: &str) -> Vec<String> {
    if !is_file_change(name) {
        return Vec::new();
    }
    serde_json::from_str(arguments)
        .map(|args| changed_paths(name, &args))
        .unwrap_or_default()
}

/// Whether a call deletes a file: `delete_file`, or a patch with a deleted
/// file in it.
pub(crate) fn deletes(name: &str, arguments: &str) -> bool {
    is_file_change(name)
        && serde_json::from_str::<Value>(arguments).is_ok_and(|args| {
            changes(name, &args)
                .iter()
                .any(|(_, leaves)| *leaves == Leaves::Deleted)
        })
}

pub(super) fn patch_text(args: &Value) -> &str {
    ["patch", "input"]
        .iter()
        .find_map(|key| args.get(key).and_then(Value::as_str))
        .unwrap_or("")
}

/// One file's change, with the bytes it had.
pub(super) enum Change {
    Write {
        path: PathBuf,
        old: Option<Vec<u8>>,
        new: Vec<u8>,
    },
    Remove {
        path: PathBuf,
        old: Vec<u8>,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
        old: Vec<u8>,
        /// New text, when the move also edits the file.
        new: Option<Vec<u8>>,
    },
}

impl Change {
    fn paths(&self) -> impl Iterator<Item = &PathBuf> {
        let (path, to) = match self {
            Self::Write { path, .. } | Self::Remove { path, .. } => (path, None),
            Self::Move { from, to, .. } => (from, Some(to)),
        };
        std::iter::once(path).chain(to)
    }
}

type Undo<'a> = Box<dyn FnOnce() -> io::Result<()> + 'a>;

/// Make every change, or put back the ones made and say why. Each file gets
/// an undo copy for `/rewind step` first. Call it with the files locked.
pub(super) fn commit(
    workspace: &Path,
    session: Option<&str>,
    changes: &[Change],
) -> Result<(), String> {
    for change in changes {
        for path in change.paths() {
            crate::checkpoint::before_write(path)?;
            // The step keeps no copy of a private file. Were its new place
            // noted, a rewind would clear that and leave the file nowhere.
            if matches!(change, Change::Move { from, .. } if from == path)
                && crate::file_checkpoint::never_copied(path)
            {
                break;
            }
        }
    }
    let mut undo: Vec<Undo<'_>> = Vec::new();
    for change in changes {
        let Err(err) = make(change, &mut undo) else {
            continue;
        };
        let stuck = undo
            .into_iter()
            .rev()
            .filter_map(|put_back| put_back().err())
            .map(|err| err.to_string())
            .collect::<Vec<_>>();
        return Err(if stuck.is_empty() {
            format!("{err}. Nothing was changed.")
        } else {
            format!(
                "{err}. Some files could not be put back ({}); /rewind step can restore them.",
                stuck.join("; ")
            )
        });
    }
    drop(undo);
    for change in changes {
        match change {
            Change::Write { path, new, .. } => super::seen::note(session, path, new),
            Change::Remove { path, .. } => super::seen::forget(session, path),
            Change::Move { from, to, old, new } => {
                super::seen::forget(session, from);
                super::seen::note(session, to, new.as_ref().unwrap_or(old));
            }
        }
    }
    let paths: Vec<PathBuf> = changes.iter().flat_map(Change::paths).cloned().collect();
    crate::code_graph::mark_dirty(workspace, &paths);
    Ok(())
}

/// Make one change. `undo` gets what puts it back, each part as it is done.
fn make<'a>(change: &'a Change, undo: &mut Vec<Undo<'a>>) -> Result<(), String> {
    let write = |path: &Path, bytes: &[u8]| {
        crate::atomic_write::atomic_write(path, bytes)
            .map_err(|err| format!("could not write {}: {err}", path.display()))
    };
    match change {
        Change::Write { path, old, new } => {
            if old.is_none() {
                make_room(path, undo)?;
            }
            write(path, new)?;
            undo.push(match old {
                Some(old) => Box::new(move || crate::atomic_write::atomic_write(path, old)),
                None => Box::new(move || std::fs::remove_file(path)),
            });
        }
        Change::Remove { path, old } => {
            let fail = |err| format!("could not delete {}: {err}", path.display());
            let mode = std::fs::metadata(path).map_err(fail)?.permissions();
            std::fs::remove_file(path).map_err(fail)?;
            undo.push(Box::new(move || {
                crate::atomic_write::atomic_write(path, old)?;
                std::fs::set_permissions(path, mode)
            }));
        }
        Change::Move { from, to, old, new } => {
            make_room(to, undo)?;
            move_file(from, to)
                .map_err(|err| format!("could not rename {}: {err}", from.display()))?;
            undo.push(Box::new(move || move_file(to, from)));
            if let Some(new) = new {
                write(to, new)?;
                undo.push(Box::new(move || crate::atomic_write::atomic_write(to, old)));
            }
        }
    }
    Ok(())
}

/// Ready the place for a new file: its missing folders are made, and nothing
/// may be there. A folder made just now can turn the path into a file only
/// the person changes, so that is checked again.
fn make_room(path: &Path, undo: &mut Vec<Undo<'_>>) -> Result<(), String> {
    let missing: Vec<PathBuf> = path
        .ancestors()
        .skip(1)
        .take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists())
        .map(Path::to_path_buf)
        .collect();
    if let Some(parent) = path.parent().filter(|_| !missing.is_empty()) {
        // Deepest first. One that got other files meanwhile stays.
        undo.push(Box::new(move || {
            for dir in &missing {
                let _ = std::fs::remove_dir(dir);
            }
            Ok(())
        }));
        std::fs::create_dir_all(parent).map_err(|err| format!("could not create parent: {err}"))?;
    }
    if std::fs::symlink_metadata(path).is_ok() {
        return Err(format!("{} already exists", path.display()));
    }
    match super::person_only_file(&crate::perm::config_dir(), path) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// A rename, or a copy and a delete when the two are on different disks.
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::rename(from, to) {
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => std::fs::copy(from, to)
            .and_then(|_| std::fs::remove_file(from))
            .inspect_err(|_| {
                let _ = std::fs::remove_file(to);
            }),
        done => done,
    }
}

/// What a finished [`commit`] means for the notes kept beside files: the
/// stored-outside-text marks and the memory index. Call it with no file
/// locked.
pub(super) fn after_commit(workspace: &Path, changes: &[Change]) {
    for change in changes {
        match change {
            Change::Write { path, old, .. } => {
                super::taint::after_write(workspace, path, old.is_none());
                crate::memory::after_model_write(workspace, path);
            }
            Change::Remove { .. } => {}
            Change::Move { from, to, new, .. } => {
                super::taint::after_move(workspace, from, to);
                if new.is_some() {
                    super::taint::after_write(workspace, to, false);
                }
                crate::memory::after_model_write(workspace, to);
            }
        }
    }
}

/// Where a file the model edits is. Links are followed, as `write` does.
pub(super) fn target(workspace: &Path, raw: &str) -> Result<PathBuf, Missed> {
    let path = reach(workspace, raw)?;
    match super::person_only_file(&crate::perm::config_dir(), &path) {
        Some(why) => Err(Missed::from(why)),
        None => Ok(path),
    }
}

/// [`target`] for a path whose own name appears or goes away. A link is
/// refused: following it would act on another file than the one named.
pub(super) fn named(workspace: &Path, raw: &str) -> Result<PathBuf, Missed> {
    let raw = raw.trim();
    let path = target(workspace, raw)?;
    let written = full_path(raw).unwrap_or_else(|| workspace.join(raw));
    let folder = raw.ends_with(['/', std::path::MAIN_SEPARATOR]) || written.file_name().is_none();
    if folder || path.is_dir() {
        return Err(Missed::from(format!(
            "{raw} is a folder. This takes one file's full path; use the shell for a folder"
        )));
    }
    if std::fs::symlink_metadata(&written).is_ok_and(|meta| meta.is_symlink()) {
        return Err(Missed::from(format!(
            "{raw} is a link. Name the file it points to, or change the link with the shell"
        )));
    }
    Ok(path)
}

/// A rename to the same file, which on Windows and macOS is also one that
/// only changes upper and lower case.
pub(super) fn same_file(raw: &str) -> Missed {
    Missed::kind(
        format!("{raw} and its new name are the same file on this disk"),
        ToolErrorKind::BadArguments,
        "Nothing was changed. To change only upper or lower case, rename it with the shell.",
    )
}

/// Refuses a new file where something already is.
pub(super) fn check_free(path: &Path, raw: &str) -> Result<(), Missed> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(Missed::kind(
            format!("{raw} already exists"),
            ToolErrorKind::StaleOrConflict,
            "Pick another path, or edit or delete the file that is there.",
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Missed::from(format!("could not look at {raw}: {err}"))),
    }
}

pub(super) fn delete_schema() -> Value {
    json!({
        "type": "function",
        "name": DELETE_FILE,
        "description": "Delete one file. A copy is kept, so /rewind step can bring it back. Folders and links are refused.",
        "parameters": {
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path relative to the workspace, or a full path."}
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

pub(super) fn rename_schema() -> Value {
    json!({
        "type": "function",
        "name": RENAME_PATH,
        "description": "Rename or move one file. Missing folders on the way to `to` are created. Refused when `to` exists. Folders and links are refused.",
        "parameters": {
            "type": "object",
            "properties": {
                "from": {"type": "string", "description": "The file's path now, relative to the workspace, or a full path."},
                "to": {"type": "string", "description": "Its full new path, file name included."}
            },
            "required": ["from", "to"],
            "additionalProperties": false
        }
    })
}

pub(super) fn run_delete(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    let Some(raw) = changed_paths(DELETE_FILE, args).pop() else {
        return ToolOutput::err("path is required");
    };
    match delete(workspace, session, &raw) {
        Ok(()) => ToolOutput::ok(format!("deleted {raw}")),
        Err(missed) => missed.into_output(),
    }
}

fn delete(workspace: &Path, session: Option<&str>, raw: &str) -> Result<(), Missed> {
    let path = named(workspace, raw)?;
    with_file_locks([path.as_path()], || {
        let old = load(session, &path, raw)?;
        let path = path.clone();
        commit(workspace, session, &[Change::Remove { path, old }])?;
        Ok(())
    })
}

pub(super) fn run_rename(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    let (from, to) = (str_field(args, "from"), str_field(args, "to"));
    if from.is_empty() || to.is_empty() {
        return ToolOutput::err("from and to are required");
    }
    match rename(workspace, session, &from, &to) {
        Ok(()) => ToolOutput::ok(format!("renamed {from} to {to}")),
        Err(missed) => missed.into_output(),
    }
}

fn rename(workspace: &Path, session: Option<&str>, from: &str, to: &str) -> Result<(), Missed> {
    let source = named(workspace, from)?;
    let dest = named(workspace, to)?;
    if source == dest {
        return Err(same_file(from));
    }
    let change = with_file_locks([source.as_path(), dest.as_path()], || {
        let old = load(session, &source, from)?;
        check_free(&dest, to)?;
        check_no_secrets(&dest, to, &old)?;
        let change = [Change::Move {
            from: source.clone(),
            to: dest.clone(),
            old,
            new: None,
        }];
        commit(workspace, session, &change)?;
        Ok::<_, Missed>(change)
    })?;
    after_commit(workspace, &change);
    Ok(())
}

/// Every chat reads a `MEMORY.md`, so no file with a secret in it becomes one.
pub(super) fn check_no_secrets(path: &Path, raw: &str, bytes: &[u8]) -> Result<(), Missed> {
    let text = String::from_utf8_lossy(bytes);
    if crate::memory::redact_model_text(path, &text) != text {
        return Err(Missed::from(format!(
            "the file holds a secret, so it can't become {raw}, which every chat reads"
        )));
    }
    Ok(())
}
