//! Per-step copy-before-write for agent file edits.
//!
//! Store layout: `<config>/checkpoints/<conversation>/<step>/` with a
//! `manifest.json` and opaque blobs. Before the first shell command of a
//! step that may write, the whole workspace (minus ignored folders, `.git`
//! and big files) is snapshotted into a content-addressed `objects/` store
//! shared by the conversation's steps, so `/rewind step` can put back every
//! file a shell command changed or deleted and move aside the ones it made.
//! Unchanged files are found by size and mtime and cost no copy. Sensitive `$HOME` leaves (via [`nyx_core::rewind_sensitive`]) are never
//! copied. What a step could not keep (a file over the caps, a private one)
//! makes it partial, and the listing and the restore say so. Retention keeps
//! the last [`MAX_RUNS`] conversation runs or [`MAX_BYTES`] of store,
//! whichever bound hits first.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::perm;

/// Keep at most this many conversation runs under `checkpoints/`.
pub const MAX_RUNS: usize = 20;
/// Soft size cap for the whole checkpoints tree (200 MB).
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;
/// Most files a workspace snapshot walks. Past it the snapshot is partial,
/// and a restore of it moves no new files aside, since it can't tell them
/// from files it never saw.
const SNAPSHOT_MAX_FILES: usize = 20_000;
/// Most new bytes one workspace snapshot copies into the store. Files past it
/// are left out (and a restore leaves them alone).
const SNAPSHOT_MAX_NEW_BYTES: u64 = 64 * 1024 * 1024;
/// Files larger than this are left out of a workspace snapshot.
const SNAPSHOT_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// A cached object is reused only for a file whose mtime is at least this
/// much older than when it was hashed, so a write in the same clock tick as
/// the hash can't hide behind an unchanged size and mtime (git's "racy" rule).
const RACY_NANOS: u128 = 2_000_000_000;

/// Left-out files a partial step names before "and N more".
const GAPS_NAMED: usize = 5;

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// Running helpers that share their parent's workspace, each with the
/// conversation their steps are filed under.
static SHARED: Mutex<std::collections::BTreeMap<String, String>> =
    Mutex::new(std::collections::BTreeMap::new());

fn shared() -> MutexGuard<'static, std::collections::BTreeMap<String, String>> {
    SHARED.lock().unwrap_or_else(|err| err.into_inner())
}

/// While it lives, a helper's steps go under the chat that started it.
pub(crate) struct SharedSteps(String);

impl Drop for SharedSteps {
    fn drop(&mut self) {
        shared().remove(&self.0);
    }
}

/// File `helper`'s steps under the conversation `parent` files its own
/// under, so `/rewind` and Changes in that chat see the helper's edits.
pub(crate) fn share_steps(helper: &str, parent: &str) -> SharedSteps {
    let mut map = shared();
    let root = map
        .get(parent)
        .cloned()
        .unwrap_or_else(|| parent.to_string());
    map.insert(helper.to_string(), root);
    SharedSteps(helper.to_string())
}

#[derive(Clone)]
struct Active {
    conversation: String,
    step: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    step: u64,
    created_at: u64,
    files: Vec<FileEntry>,
    /// The workspace as it stood before the step's first shell command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<Snapshot>,
    /// Changes the step made that it holds nothing to undo with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unsaved: Vec<Unsaved>,
}

impl Manifest {
    fn new(step: u64) -> Self {
        Self {
            step,
            created_at: now_secs(),
            files: Vec::new(),
            snapshot: None,
            unsaved: Vec::new(),
        }
    }

    /// What this step's restore can't put back, for the person; `None` when
    /// the step holds everything.
    fn gaps(&self) -> Option<String> {
        let mut gaps = Vec::new();
        if let Some(snap) = &self.snapshot {
            let missing: Vec<&str> = snap
                .left_out
                .iter()
                .map(String::as_str)
                .filter(|rel| {
                    // An edit before the command kept its own copy. A copy made
                    // after it may already hold what the command changed.
                    let key = format!("{}/{rel}", snap.root);
                    let canon = canonical_key(&PathBuf::from(
                        key.replace('/', std::path::MAIN_SEPARATOR_STR),
                    ));
                    !self.files.iter().take(snap.edits_before).any(|f| {
                        f.path == key
                            || canonical_key(&PathBuf::from(
                                f.path.replace('/', std::path::MAIN_SEPARATOR_STR),
                            )) == canon
                    })
                })
                .collect();
            if !missing.is_empty() {
                let more = match missing.len().saturating_sub(GAPS_NAMED) {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                gaps.push(format!(
                    "{} file(s) too big, private or unreadable to save: {}{more}",
                    missing.len(),
                    missing[..missing.len().min(GAPS_NAMED)].join(", ")
                ));
            }
            if !snap.complete {
                gaps.push(format!(
                    "some of the workspace: it has more than {SNAPSHOT_MAX_FILES} files or a folder that can't be read"
                ));
            }
        }
        gaps.extend(self.unsaved.iter().map(|gap| {
            match gap {
                Unsaved::PrivateFile => "an edit to a private file, which is never copied",
                Unsaved::Shell => {
                    "a shell command's changes, in a folder that can't be saved whole"
                }
            }
            .to_string()
        }));
        (!gaps.is_empty()).then(|| gaps.join("; "))
    }

    fn set_snapshot(&mut self, mut snap: Snapshot) {
        snap.edits_before = self.files.len();
        self.snapshot = Some(snap);
    }

    fn note_unsaved(&mut self, gap: Unsaved) {
        if !self.unsaved.contains(&gap) {
            self.unsaved.push(gap);
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Unsaved {
    /// An edit to a sensitive file.
    PrivateFile,
    /// A shell command that ran with no workspace snapshot.
    Shell,
}

/// The workspace before a shell command: every walked file, by path under
/// `root`, with its object in the conversation's `objects/` store.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    /// Canonical workspace root with `/` separators.
    root: String,
    /// The command it was taken before, redacted and cut, for the listing.
    command: String,
    files: Vec<SnapFile>,
    /// Files walked but not copied (too big, over budget, unreadable or
    /// sensitive): a restore neither writes them nor moves them aside.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    left_out: Vec<String>,
    /// How many of the step's `files` were copied before this snapshot.
    #[serde(default)]
    edits_before: usize,
    /// The walk saw the whole workspace; only then may a restore move aside
    /// files the snapshot doesn't hold.
    complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct SnapFile {
    /// Path under the snapshot root, `/` separated.
    path: String,
    /// SHA-256 hex of the bytes, the file's name under `objects/`.
    object: String,
}

/// Last known object for a path, so an unchanged file isn't read again.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexEntry {
    len: u64,
    mtime: u128,
    hashed_at: u128,
    object: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct FileEntry {
    /// Absolute path with `/` separators.
    path: String,
    kind: EntryKind,
    /// Blob filename under `blobs/` when `kind` is `Content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blob: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum EntryKind {
    /// File existed; bytes are in `blob`.
    Content,
    /// File did not exist before the write (restore removes it).
    Created,
}

/// One step as shown by `/rewind step`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StepInfo {
    pub step: u64,
    pub created_at: u64,
    pub files: Vec<String>,
    /// What the step could not save, so its restore is not a whole undo.
    pub partial: Option<String>,
}

/// Begin a new step for this conversation's next tool batch. Returns the step id.
pub fn begin_step(conversation_id: &str) -> Option<u64> {
    let conv = match shared().get(conversation_id) {
        Some(root) => sanitize_id(root),
        None => sanitize_id(conversation_id),
    };
    if conv.is_empty() {
        return None;
    }
    let root = conv_dir(&conv);
    let mut step = next_step_id(&root);
    // Helpers file steps here at the same time: each takes a folder of its own.
    if fs::create_dir_all(&root).is_ok() {
        while let Err(err) = fs::create_dir(step_dir(&conv, step)) {
            if err.kind() != std::io::ErrorKind::AlreadyExists {
                break;
            }
            step = step.saturating_add(1);
        }
    }
    let dir = step_dir(&conv, step);
    // Even when the folder below can't be made: then `before_write` tries
    // again and refuses the edit, instead of filing it under an older step or
    // letting it go with no copy.
    ACTIVE.with(|slot| {
        *slot.borrow_mut() = Some(Active {
            conversation: conv,
            step,
        });
    });
    if let Err(err) = fs::create_dir_all(dir.join("blobs")) {
        eprintln!("file_checkpoint: could not create step dir: {err}");
        return None;
    }
    if let Err(err) = save_manifest(&dir, &Manifest::new(step)) {
        eprintln!("file_checkpoint: could not write manifest: {err}");
        return None;
    }
    Some(step)
}

/// Clear the active step (tests).
#[cfg(test)]
pub fn clear_active_for_tests() {
    ACTIVE.with(|slot| *slot.borrow_mut() = None);
}

/// Snapshot `path` before an agent write. No-op when there is no active step,
/// the path is sensitive, or this path was already snapshotted in the step.
/// On an error the file has no undo copy, so the caller must not write it.
/// Call it under the file's lock, once the write is sure to go ahead.
pub fn before_write(path: &Path) -> Result<(), String> {
    keep_before_write(path)
        .map_err(|err| format!("could not save an undo copy, so nothing was changed: {err}"))
}

/// A private file (`~/.ssh`, the app's own settings): steps never copy it.
pub(crate) fn never_copied(path: &Path) -> bool {
    let homes = home_keys();
    sensitive(&path_key(path), &homes) || sensitive(&canonical_key(path), &homes)
}

fn keep_before_write(path: &Path) -> Result<(), String> {
    let Some(active) = ACTIVE.with(|slot| slot.borrow().clone()) else {
        return Ok(());
    };
    let key = path_key(path);
    if key.is_empty() {
        return Ok(());
    }
    let step_dir = step_dir(&active.conversation, active.step);
    fs::create_dir_all(step_dir.join("blobs")).map_err(|e| e.to_string())?;
    let mut manifest = open_manifest(&step_dir, active.step)?;
    if never_copied(path) {
        manifest.note_unsaved(Unsaved::PrivateFile);
        return save_manifest(&step_dir, &manifest);
    }
    let canon = canonical_key(path);
    if manifest.files.iter().any(|f| {
        f.path == key
            || canonical_key(&PathBuf::from(
                f.path.replace('/', std::path::MAIN_SEPARATOR_STR),
            )) == canon
    }) || in_snapshot(&manifest, &canon)
    {
        return Ok(());
    }
    // Only a file that is surely not there counts as made by the write: a
    // restore moves those aside.
    let exists = match fs::metadata(path) {
        Ok(meta) => meta.is_file(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => return Err(err.to_string()),
    };
    let entry = if exists {
        let blob = blob_name(&canon);
        copy_file_bytes(path, &step_dir.join("blobs").join(&blob))?;
        FileEntry {
            path: key,
            kind: EntryKind::Content,
            blob: Some(blob),
        }
    } else {
        FileEntry {
            path: key,
            kind: EntryKind::Created,
            blob: None,
        }
    };
    manifest.files.push(entry);
    save_manifest(&step_dir, &manifest)?;
    prune_keeping(Some(&active.conversation));
    Ok(())
}

/// Commands that write files whatever their arguments, lowercased: the sh
/// ones and PowerShell's, with Windows PowerShell 5.1's short names.
const WRITERS: &[&str] = &[
    "rm",
    "mv",
    "cp",
    "tee",
    "truncate",
    "patch",
    "touch",
    "dd",
    "mkdir",
    "set-content",
    "add-content",
    "clear-content",
    "out-file",
    "tee-object",
    "new-item",
    "remove-item",
    "copy-item",
    "move-item",
    "rename-item",
    "del",
    "erase",
    "ri",
    "copy",
    "cpi",
    "move",
    "mi",
    "ren",
    "rni",
    "ni",
    "ac",
    "clc",
];
/// `git` subcommands that change the working tree.
const GIT_WRITERS: &[&str] = &[
    "checkout",
    "switch",
    "reset",
    "restore",
    "apply",
    "am",
    "clean",
    "rm",
    "mv",
    "stash",
    "pull",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
];
/// `git stash` subcommands that only read.
const STASH_READS: &[&str] = &["list", "show"];
/// Package managers' subcommands that change the project's files or the
/// packages installed in it.
const PACKAGE_WRITERS: &[(&str, &[&str])] = &[
    ("cargo", &["add", "remove", "rm", "fix"]),
    (
        "npm",
        &["install", "i", "ci", "add", "remove", "uninstall", "rm"],
    ),
    ("pnpm", &["install", "i", "add", "remove", "rm"]),
    ("yarn", &["install", "add", "remove"]),
    ("pip", &["install", "uninstall"]),
    ("pip3", &["install", "uninstall"]),
];
/// Shell words that come before the command they start: `then rm a.txt`.
const KEYWORDS: &[&str] = &["if", "then", "else", "elif", "do", "while", "until", "!"];

/// True when `command` clearly changes files: a redirect that writes a file
/// (not `2>&1` or `> /dev/null`), or a command whose program writes
/// ([`WRITERS`]), `sed`, `perl` or `ruby` with `-i`, a `git` or package
/// manager subcommand that changes the tree, a formatter that writes, or
/// `find` with `-delete` or an `-exec` that writes. Only
/// the program's own position counts (`sudo rm` does, `ls rm` doesn't), names
/// are read lowercased, and quoted text, comments and here-document bodies
/// are data. An interpreter (`python -m pytest`, `bash -c …`) may or may not
/// write, so it doesn't count.
pub(crate) fn changes_files(command: &str) -> bool {
    if crate::shell_redirect::redirects(command)
        .iter()
        .any(|r| r.file.is_some())
    {
        return true;
    }
    commands(&without_heredoc_bodies(command))
        .iter()
        .any(|words| writes(words))
}

/// `command` is one command alone: no `&&`, `;`, pipe or line break joins
/// another to it.
pub(crate) fn one_command(command: &str) -> bool {
    commands(&without_heredoc_bodies(command)).len() == 1
}

/// One command, as its words, clearly writes files.
fn writes(words: &[&str]) -> bool {
    let Some((name, args)) = program(words) else {
        return false;
    };
    // A formatter told to check or show a diff writes nothing.
    let checks = args.iter().any(|w| matches!(*w, "--check" | "--diff"));
    let first = args.first().copied().unwrap_or("");
    match name.as_str() {
        "git" => git_subcommand(args).is_some_and(|(sub, rest)| {
            GIT_WRITERS.contains(&sub.as_str())
                && !(sub == "stash" && rest.first().is_some_and(|w| STASH_READS.contains(w)))
        }),
        "sed" | "perl" | "ruby" => args.iter().any(|w| in_place(w)),
        "cargo" if first == "fmt" => !checks,
        "rustfmt" | "black" => !checks,
        "prettier" => args.iter().any(|w| matches!(*w, "--write" | "-w")),
        "eslint" => args.contains(&"--fix"),
        "gofmt" => args.contains(&"-w"),
        "find" => {
            args.contains(&"-delete")
                || args
                    .iter()
                    .position(|w| matches!(*w, "-exec" | "-execdir" | "-ok" | "-okdir"))
                    .is_some_and(|at| writes(&args[at + 1..]))
        }
        name => {
            WRITERS.contains(&name)
                || PACKAGE_WRITERS
                    .iter()
                    .any(|(tool, subs)| *tool == name && subs.contains(&first))
        }
    }
}

/// Words that run the command after them: `sudo rm`, `xargs rm`,
/// `timeout 10 rm`.
const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "time", "nohup", "nice", "ionice", "timeout", "xargs", "command",
    "exec", "stdbuf", "chrt", "builtin",
];

/// The program a command runs, lowercased and without its folder, and the
/// words after it. `NAME=value` settings, shell keywords ([`KEYWORDS`]) and
/// wrappers before it are passed over, with a wrapper's flags and numbers
/// (`nice -n 5`, `timeout 10`).
fn program<'a, 'w>(words: &'a [&'w str]) -> Option<(String, &'a [&'w str])> {
    let mut i = 0;
    let mut after_wrapper = false;
    while let Some(word) = words.get(i) {
        let setting = !word.starts_with('-')
            && word.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            });
        let wrapper_arg = after_wrapper
            && (word.starts_with('-') || word.chars().all(|c| c.is_ascii_digit() || c == '.'));
        let name = base_name(word);
        if setting || wrapper_arg || KEYWORDS.contains(word) {
            i += 1;
        } else if WRAPPERS.contains(&name.as_str()) {
            after_wrapper = true;
            i += 1;
        } else {
            return Some((name, &words[i + 1..]));
        }
    }
    None
}

/// `word` lowercased, without any folder before it.
fn base_name(word: &str) -> String {
    word.rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// The subcommand of a `git` command whose arguments are `args`, past the
/// options before it (`git -C sub reset`), and the words after it.
fn git_subcommand<'a, 'w>(args: &'a [&'w str]) -> Option<(String, &'a [&'w str])> {
    let mut i = 0;
    while let Some(word) = args.get(i) {
        if matches!(
            *word,
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
        ) {
            i += 2;
        } else if word.starts_with('-') {
            i += 1;
        } else {
            return Some((word.to_ascii_lowercase(), &args[i + 1..]));
        }
    }
    None
}

/// The edit-in-place flag of `sed`, `perl` and `ruby`: `-i`, `-i.bak`,
/// `--in-place`, or a short cluster such as `-pi` or `-Ei`. Case matters:
/// perl's `-I` adds an include path.
fn in_place(word: &str) -> bool {
    if word == "--in-place" || word.starts_with("--in-place=") {
        return true;
    }
    word.strip_prefix('-')
        .filter(|flags| !flags.starts_with('-'))
        .is_some_and(|flags| {
            let letters: String = flags
                .chars()
                .take_while(char::is_ascii_alphabetic)
                .collect();
            letters.len() <= 3 && letters.contains('i')
        })
}

/// `command` with each here-document's body left out: the lines after a
/// line that opens one (`<<EOF`, `<<-'EOF'`), up to its closing word.
fn without_heredoc_bodies(command: &str) -> String {
    let mut kept = String::new();
    let mut lines = command.lines();
    while let Some(line) = lines.next() {
        kept.push_str(line);
        kept.push('\n');
        for delimiter in heredoc_delimiters(line) {
            for body in lines.by_ref() {
                if body.trim() == delimiter {
                    break;
                }
            }
        }
    }
    kept
}

/// The closing words of the here-documents `line` opens, in order. A `<<<`
/// here-string and a shift (`$((1<<2))`) open none.
fn heredoc_delimiters(line: &str) -> Vec<String> {
    line.match_indices("<<")
        .filter(|(at, _)| !line[..*at].ends_with('<') && !line[at + 2..].starts_with('<'))
        .filter_map(|(at, _)| {
            let rest = line[at + 2..]
                .trim_start_matches('-')
                .trim_start()
                .trim_start_matches(['\'', '"']);
            let word: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            (!word.is_empty() && !word.chars().all(|c| c.is_ascii_digit())).then_some(word)
        })
        .collect()
}

/// Each command of `command` as its words outside quotes, in order. A new
/// command starts after `;`, `|`, `&`, a newline, a paren, a brace or a
/// backtick. Quoted text and a comment make no word.
fn commands(command: &str) -> Vec<Vec<&str>> {
    let mut out = Vec::new();
    let mut words = Vec::new();
    let mut start = None;
    let mut quote = None;
    let mut comment = false;
    for (i, c) in command.char_indices() {
        if comment && c != '\n' {
            continue;
        }
        comment = false;
        if let Some(open) = quote {
            if c == open {
                quote = None;
            }
            continue;
        }
        let splits = matches!(c, ';' | '|' | '&' | '(' | ')' | '{' | '}' | '`' | '\n');
        if c.is_whitespace() || splits || matches!(c, '\'' | '"') {
            if let Some(at) = start.take() {
                words.push(&command[at..i]);
            }
            if matches!(c, '\'' | '"') {
                quote = Some(c);
            } else if splits && !words.is_empty() {
                out.push(std::mem::take(&mut words));
            }
        } else if c == '#' && start.is_none() {
            comment = true;
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(at) = start {
        words.push(&command[at..]);
    }
    if !words.is_empty() {
        out.push(words);
    }
    out
}

/// Snapshot the whole workspace before a shell command that may write
/// (Card 957), so `/rewind step` can undo anything it did to the tree:
/// changed and deleted files come back, new ones are moved aside.
///
/// No-op when there is no active step, the command is read-only, or the step
/// already holds a snapshot (the first one is the state before the step).
/// Returns the number of files the step's snapshot holds.
pub fn before_shell(workspace: &Path, command: &str) -> usize {
    let Some(active) = ACTIVE.with(|slot| slot.borrow().clone()) else {
        return 0;
    };
    if reads_only(command) {
        return 0;
    }
    let dir = step_dir(&active.conversation, active.step);
    let mut manifest = match open_manifest(&dir, active.step) {
        Ok(manifest) => manifest,
        Err(err) => {
            eprintln!("file_checkpoint: {err}");
            return 0;
        }
    };
    if let Some(snap) = &manifest.snapshot {
        return snap.files.len();
    }
    let snap = workspace
        .canonicalize()
        .ok()
        .and_then(|root| take_snapshot(&active.conversation, &root, command));
    let Some(snap) = snap else {
        manifest.note_unsaved(Unsaved::Shell);
        if let Err(err) = save_manifest(&dir, &manifest) {
            eprintln!("file_checkpoint: could not write manifest: {err}");
        }
        return 0;
    };
    let count = snap.files.len();
    manifest.set_snapshot(snap);
    if let Err(err) = save_manifest(&dir, &manifest) {
        eprintln!("file_checkpoint: could not write manifest: {err}");
        return 0;
    }
    prune_keeping(Some(&active.conversation));
    count
}

/// Programs that only read the tree whatever their arguments, lowercased.
const READERS: &[&str] = &[
    "ls",
    "dir",
    "cat",
    "type",
    "head",
    "tail",
    "less",
    "more",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "wc",
    "pwd",
    "echo",
    "printf",
    "which",
    "where",
    "whereis",
    "stat",
    "file",
    "du",
    "df",
    "tree",
    "sort",
    "uniq",
    "cut",
    "tr",
    "jq",
    "diff",
    "cmp",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "date",
    "env",
    "printenv",
    "true",
    "false",
    "test",
    "uname",
    "whoami",
    "hostname",
    "get-content",
    "gc",
    "get-childitem",
    "gci",
    "select-string",
    "sls",
    "get-item",
    "gi",
    "get-location",
    "gl",
    "test-path",
    "resolve-path",
    "measure-object",
    "write-output",
    "write-host",
];

/// `git` subcommands that only read the tree.
const GIT_READERS: &[&str] = &[
    "status",
    "log",
    "diff",
    "show",
    "blame",
    "ls-files",
    "ls-tree",
    "rev-parse",
    "rev-list",
    "describe",
    "shortlog",
    "grep",
    "cat-file",
    "whatchanged",
];

/// True when every command in `command` plainly only reads (`git status`,
/// `cat a | grep b`); anything else, a build or test runner included, gets a
/// workspace snapshot first. `sort -o`, `find`, and git with `-c` or
/// `--output` may write, so they don't count as reads.
fn reads_only(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains('>') || changes_files(trimmed) {
        return false;
    }
    let body = without_heredoc_bodies(trimmed);
    let cmds = commands(&body);
    !cmds.is_empty()
        && cmds.iter().all(|words| {
            let Some((name, args)) = program(words) else {
                return true;
            };
            if name == "git" {
                let risky = args
                    .iter()
                    .any(|a| matches!(*a, "-c" | "--config-env") || a.starts_with("--output"));
                return !risky
                    && git_subcommand(args)
                        .is_some_and(|(sub, _)| GIT_READERS.contains(&sub.as_str()));
            }
            let writes_out = name == "sort"
                && args
                    .iter()
                    .any(|a| a.starts_with("-o") || a.starts_with("--output"));
            READERS.contains(&name.as_str()) && !writes_out
        })
}

/// `key` is a file the step's workspace snapshot already holds, so its
/// earlier bytes are kept and a later copy-before-write would only keep a
/// newer state.
fn in_snapshot(manifest: &Manifest, key: &str) -> bool {
    let Some(snap) = &manifest.snapshot else {
        return false;
    };
    key.strip_prefix(snap.root.as_str())
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|rel| snap.files.iter().any(|f| f.path == rel))
}

/// A root a snapshot may walk: not a drive or filesystem root, not `$HOME`
/// itself and not a sensitive leaf under it.
fn snapshot_root_ok(key: &str, home: &str) -> bool {
    let plain = key
        .strip_prefix("//?/")
        .unwrap_or(key)
        .trim_end_matches('/');
    let home = home
        .strip_prefix("//?/")
        .unwrap_or(home)
        .trim_end_matches('/');
    let drive_root = plain.len() <= 2 && plain.ends_with(':');
    !(plain.is_empty()
        || drive_root
        || (!home.is_empty() && plain.eq_ignore_ascii_case(home))
        || nyx_core::rewind_sensitive(plain, home))
}

/// The workspace's regular files, as the grep tool walks it: `.gitignore`d
/// and `.git` left out, dotfiles in, links not followed. The flag is false
/// when the walk stopped at `limit` files or could not read a folder.
fn walk_files(root: &Path, limit: usize) -> (Vec<(PathBuf, String)>, bool) {
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .follow_links(false)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .hidden(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|ent| ent.file_name() != ".git")
        .build();
    let mut out = Vec::new();
    let mut whole = true;
    for ent in walker {
        let Ok(ent) = ent else {
            whole = false;
            continue;
        };
        if !ent.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = ent.path().strip_prefix(root) else {
            continue;
        };
        if out.len() >= limit {
            return (out, false);
        }
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        out.push((ent.path().to_path_buf(), rel));
    }
    (out, whole)
}

fn take_snapshot(conv: &str, root: &Path, command: &str) -> Option<Snapshot> {
    let homes = home_keys();
    let root_key = path_key(root);
    if !homes.iter().all(|h| snapshot_root_ok(&root_key, h)) {
        return None;
    }
    let objects = conv_dir(conv).join("objects");
    if let Err(err) = fs::create_dir_all(&objects) {
        eprintln!("file_checkpoint: could not create object store: {err}");
        return None;
    }
    let mut index = load_index(conv);
    let (walked, complete) = walk_files(root, SNAPSHOT_MAX_FILES);
    let mut files = Vec::new();
    let mut left_out = Vec::new();
    let mut new_bytes = 0u64;
    for (path, rel) in walked {
        let key = path_key(&path);
        let meta = fs::metadata(&path).ok();
        let len = meta.as_ref().map(|m| m.len());
        if sensitive(&key, &homes) || len.is_none_or(|n| n > SNAPSHOT_MAX_FILE_BYTES) {
            left_out.push(rel);
            continue;
        }
        let len = len.unwrap_or(0);
        let mtime = meta.as_ref().map(mtime_nanos).unwrap_or(0);
        let cached = index.get(&key).filter(|e| {
            e.len == len
                && e.mtime == mtime
                && e.hashed_at >= mtime.saturating_add(RACY_NANOS)
                && holds(&objects.join(&e.object), len)
        });
        if let Some(hit) = cached {
            files.push(SnapFile {
                path: rel,
                object: hit.object.clone(),
            });
            continue;
        }
        if new_bytes.saturating_add(len) > SNAPSHOT_MAX_NEW_BYTES {
            left_out.push(rel);
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            left_out.push(rel);
            continue;
        };
        let object = sha_hex(&bytes);
        let dest = objects.join(&object);
        if !holds(&dest, bytes.len() as u64) {
            if let Err(err) = write_object(&dest, &bytes) {
                eprintln!("file_checkpoint: could not store {}: {err}", path.display());
                left_out.push(rel);
                continue;
            }
            new_bytes = new_bytes.saturating_add(bytes.len() as u64);
        }
        index.insert(
            key,
            IndexEntry {
                len: bytes.len() as u64,
                mtime,
                hashed_at: now_nanos(),
                object: object.clone(),
            },
        );
        files.push(SnapFile { path: rel, object });
    }
    save_index(conv, &index);
    let command = nyx_core::redact_secrets(command.trim());
    let mut shown: String = command.chars().take(60).collect();
    if shown.len() < command.len() {
        shown.push('…');
    }
    Some(Snapshot {
        root: root_key,
        command: shown,
        files,
        left_out,
        edits_before: 0,
        complete,
    })
}

fn is_link(path: &Path, meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        fs::read_link(path).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

fn safe_rel_path(raw: &str, label: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    if raw.is_empty()
        || raw.contains('\0')
        || raw.starts_with(['/', '\\'])
        || raw.ends_with(['/', '\\'])
        || raw.as_bytes().get(1) == Some(&b':')
    {
        return Err(format!("invalid {label}: `{raw}`"));
    }
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(part) => {
                if part.to_string_lossy().contains(':') {
                    return Err(format!("invalid {label}: `{raw}`"));
                }
                out.push(part);
            }
            _ => return Err(format!("invalid {label}: `{raw}`")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("invalid {label}: `{raw}`"));
    }
    Ok(out)
}

fn safe_bare_name(raw: &str, label: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains('\0')
        || raw.contains(['/', '\\', ':'])
    {
        return Err(format!("invalid {label}: `{raw}`"));
    }
    let mut comps = Path::new(raw).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(part)), None) => Ok(PathBuf::from(part)),
        _ => Err(format!("invalid {label}: `{raw}`")),
    }
}

fn check_regular_store_file(path: &Path, label: &str) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("missing {label} {}: {e}", path.display()))?;
    if is_link(path, &meta) || !meta.is_file() {
        return Err(format!("refusing non-regular {label} {}", path.display()));
    }
    Ok(())
}

fn check_snapshot_root(raw: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    if raw.is_empty() || raw.contains('\0') {
        return Err(format!("invalid snapshot root: `{raw}`"));
    }
    let root = PathBuf::from(raw.replace('/', std::path::MAIN_SEPARATOR_STR));
    if !root.is_absolute() || root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("invalid snapshot root: `{raw}`"));
    }
    match fs::symlink_metadata(&root) {
        Ok(meta) if is_link(&root, &meta) => {
            return Err(format!(
                "refusing symlinked snapshot root {}",
                root.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("stat snapshot root {}: {e}", root.display())),
    }
    Ok(root)
}

fn check_no_symlinks_under(root: &Path, rel: &Path, check_leaf: bool) -> Result<(), String> {
    use std::path::Component;

    match fs::symlink_metadata(root) {
        Ok(meta) if is_link(root, &meta) => {
            return Err(format!(
                "refusing symlinked snapshot root {}",
                root.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("stat snapshot root {}: {e}", root.display())),
    }
    let parts: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(p) => Some(p),
            _ => None,
        })
        .collect();
    let last_idx = parts.len().saturating_sub(1);
    let mut cur = root.to_path_buf();
    for (idx, part) in parts.into_iter().enumerate() {
        cur.push(part);
        let is_leaf = idx == last_idx;
        if is_leaf && !check_leaf {
            break;
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) if is_link(&cur, &meta) => {
                return Err(format!(
                    "refusing to restore through symlink {}",
                    cur.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("stat {}: {e}", cur.display())),
        }
    }
    Ok(())
}

fn check_no_symlinks_abs(
    path: &Path,
    recorded_root: Option<&Path>,
    check_leaf: bool,
) -> Result<(), String> {
    use std::path::Component;

    if path.as_os_str().is_empty()
        || path.to_string_lossy().contains('\0')
        || !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!("invalid restore path: {}", path.display()));
    }
    if let Some(root) = recorded_root {
        let root_canon = fs::canonicalize(root).ok();
        let matched = path
            .strip_prefix(root)
            .ok()
            .map(|rel| (root, rel))
            .or_else(|| {
                root_canon
                    .as_deref()
                    .and_then(|c| path.strip_prefix(c).ok().map(|rel| (c, rel)))
            });
        // A file written outside the snapshot's folder in the same step is
        // checked like one in a step with no snapshot.
        if let Some((base, rel)) = matched {
            if rel.as_os_str().is_empty() {
                return Err(format!("invalid restore path: {}", path.display()));
            }
            return check_no_symlinks_under(base, rel, check_leaf);
        }
    }

    let limit = if check_leaf {
        Some(path)
    } else {
        path.parent()
    };
    let Some(walk_to) = limit else {
        return Ok(());
    };
    let mut cur = PathBuf::new();
    #[cfg(target_os = "macos")]
    let mut normal_depth = 0usize;
    for comp in walk_to.components() {
        cur.push(comp);
        if !matches!(comp, Component::Normal(_)) {
            continue;
        }
        #[cfg(target_os = "macos")]
        {
            normal_depth += 1;
            if normal_depth == 1 && matches!(cur.to_str(), Some("/var" | "/tmp" | "/etc")) {
                continue;
            }
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) if is_link(&cur, &meta) => {
                return Err(format!(
                    "refusing to restore through symlink {}",
                    cur.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("stat {}: {e}", cur.display())),
        }
    }
    Ok(())
}

fn move_symlink_aside(src: &Path, stash: &Path) -> Result<(), String> {
    if let Some(parent) = stash.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if fs::rename(src, stash).is_ok() {
        return Ok(());
    }
    if let Ok(link_dest) = fs::read_link(src) {
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&link_dest, stash);
        #[cfg(windows)]
        let _ = if link_dest.is_dir() {
            std::os::windows::fs::symlink_dir(&link_dest, stash)
        } else {
            std::os::windows::fs::symlink_file(&link_dest, stash)
        };
    }
    #[cfg(windows)]
    let res = fs::remove_file(src).or_else(|_| fs::remove_dir(src));
    #[cfg(not(windows))]
    let res = fs::remove_file(src);
    res.map_err(|e| e.to_string())
}

/// What a snapshot restore did, in files.
#[derive(Default)]
struct PutBack {
    written: usize,
    /// Keys of the new files moved aside.
    moved: std::collections::HashSet<String>,
    /// New files too big for the undo step, so not moved aside.
    left_big: usize,
}

/// Put the workspace back as `snap` holds it. Files it holds are rewritten
/// when they differ; when the walk was complete, files it never saw are moved
/// into `stash`.
fn restore_snapshot(
    conv: &str,
    snap: &Snapshot,
    stash: &Path,
    homes: &[String],
) -> Result<PutBack, String> {
    let root = check_snapshot_root(&snap.root)?;
    let objects = conv_dir(conv).join("objects");
    let mut back = PutBack::default();
    for f in &snap.files {
        let rel = safe_rel_path(&f.path, "snapshot path")?;
        let obj_name = safe_bare_name(&f.object, "snapshot object")?;
        let obj_path = objects.join(&obj_name);
        check_regular_store_file(&obj_path, "snapshot object")?;
        check_no_symlinks_under(&root, &rel, true)?;
        let path = root.join(&rel);
        if sensitive(&path_key(&path), homes) || sensitive(&canonical_key(&path), homes) {
            continue;
        }
        let bytes = fs::read(&obj_path)
            .map_err(|e| format!("missing snapshot bytes for {}: {e}", f.path))?;
        if fs::read(&path).is_ok_and(|now| now == bytes) {
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create parent: {e}"))?;
        }
        crate::atomic_write::atomic_write(&path, &bytes)
            .map_err(|e| format!("restore {}: {e}", f.path))?;
        back.written += 1;
    }
    if !snap.complete {
        return Ok(back);
    }
    let known: std::collections::HashSet<&str> = snap
        .files
        .iter()
        .map(|f| f.path.as_str())
        .chain(snap.left_out.iter().map(String::as_str))
        .collect();
    let (now, _) = walk_files(&root, SNAPSHOT_MAX_FILES.saturating_mul(2));
    for (path, rel) in now {
        let key = path_key(&path);
        if known.contains(rel.as_str())
            || sensitive(&key, homes)
            || sensitive(&canonical_key(&path), homes)
        {
            continue;
        }
        // A big new file stays where it is: the undo snapshot can't hold it.
        if fs::metadata(&path).is_ok_and(|m| m.len() > SNAPSHOT_MAX_FILE_BYTES) {
            back.left_big += 1;
            continue;
        }
        let real = canonical_key(&path);
        let dest = stash.join(blob_name(&key));
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if fs::rename(&path, &dest).is_err() {
            copy_file_bytes(&path, &dest)?;
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        back.moved.insert(real);
    }
    Ok(back)
}

fn index_path(conv: &str) -> PathBuf {
    conv_dir(conv).join("objects").join("index.json")
}

fn load_index(conv: &str) -> std::collections::HashMap<String, IndexEntry> {
    fs::read(index_path(conv))
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn save_index(conv: &str, index: &std::collections::HashMap<String, IndexEntry>) {
    if let Ok(raw) = serde_json::to_vec(index) {
        let _ = write_object(&index_path(conv), &raw);
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// The store holds `len` bytes at `object`. A power cut can leave a short one,
/// since objects are not synced one by one.
fn holds(object: &Path, len: u64) -> bool {
    fs::metadata(object).is_ok_and(|m| m.is_file() && m.len() == len)
}

/// Write an object whole or not at all, so a crash can't leave a torn one
/// under its hash.
fn write_object(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

fn sha_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn mtime_nanos(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Steps for a conversation, oldest first.
pub fn list_steps(conversation_id: &str) -> Vec<StepInfo> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Vec::new();
    }
    let root = conv_dir(&conv);
    let Ok(rd) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut steps: Vec<u64> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u64>().ok())
        .collect();
    steps.sort_unstable();
    steps
        .into_iter()
        .filter_map(|step| {
            let dir = step_dir(&conv, step);
            let m = load_manifest(&dir)?;
            if m.files.is_empty() && m.snapshot.is_none() && m.unsaved.is_empty() {
                return None;
            }
            let mut files: Vec<String> = m.files.iter().map(|f| display_path(&f.path)).collect();
            if let Some(snap) = &m.snapshot {
                files.insert(
                    0,
                    format!(
                        "workspace before `{}` ({} files)",
                        snap.command,
                        snap.files.len()
                    ),
                );
            }
            Some(StepInfo {
                step: m.step,
                created_at: m.created_at,
                files,
                partial: m.gaps(),
            })
        })
        .collect()
}

/// The newest step whose restore would change a file, for `/rewind files`.
/// A step that can't be read counts, so its restore can say why.
pub fn newest_changed_step(conversation_id: &str) -> Option<u64> {
    let conv = sanitize_id(conversation_id);
    list_steps(&conv)
        .into_iter()
        .rev()
        .filter(|s| !s.files.is_empty())
        .map(|s| s.step)
        .find(|&step| {
            let dir = step_dir(&conv, step);
            load_manifest(&dir).is_some_and(|m| differs(&conv, &dir, &m))
        })
}

/// Whether restoring `manifest` would change anything on disk.
fn differs(conv: &str, dir: &Path, manifest: &Manifest) -> bool {
    let homes = home_keys();
    let on_disk = |key: &str| PathBuf::from(key.replace('/', std::path::MAIN_SEPARATOR_STR));
    for entry in &manifest.files {
        let path = on_disk(&entry.path);
        if sensitive(&entry.path, &homes) || sensitive(&canonical_key(&path), &homes) {
            continue;
        }
        let changed = match entry.kind {
            EntryKind::Created => fs::symlink_metadata(&path).is_ok(),
            EntryKind::Content => {
                let saved = entry
                    .blob
                    .as_deref()
                    .and_then(|blob| safe_bare_name(blob, "checkpoint blob").ok())
                    .and_then(|blob| fs::read(dir.join("blobs").join(blob)).ok());
                saved.is_none() || saved != fs::read(&path).ok()
            }
        };
        if changed {
            return true;
        }
    }
    let Some(snap) = &manifest.snapshot else {
        return false;
    };
    let Ok(root) = check_snapshot_root(&snap.root) else {
        return true;
    };
    let objects = conv_dir(conv).join("objects");
    let index = load_index(conv);
    for f in &snap.files {
        let Ok(rel) = safe_rel_path(&f.path, "snapshot path") else {
            return true;
        };
        let path = root.join(rel);
        let key = path_key(&path);
        if sensitive(&key, &homes) || sensitive(&canonical_key(&path), &homes) {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            return true;
        };
        let same = index.get(&key).is_some_and(|e| {
            e.object == f.object
                && e.len == meta.len()
                && e.mtime == mtime_nanos(&meta)
                && e.hashed_at >= e.mtime.saturating_add(RACY_NANOS)
                && holds(&objects.join(&e.object), e.len)
        });
        if !same && !fs::read(&path).is_ok_and(|now| sha_hex(&now) == f.object) {
            return true;
        }
    }
    if !snap.complete {
        return false;
    }
    let known: std::collections::HashSet<&str> = snap
        .files
        .iter()
        .map(|f| f.path.as_str())
        .chain(snap.left_out.iter().map(String::as_str))
        .collect();
    let (now, _) = walk_files(&root, SNAPSHOT_MAX_FILES.saturating_mul(2));
    now.iter().any(|(path, rel)| {
        !known.contains(rel.as_str())
            && !sensitive(&path_key(path), &homes)
            && !sensitive(&canonical_key(path), &homes)
            && fs::metadata(path).is_ok_and(|m| m.len() <= SNAPSHOT_MAX_FILE_BYTES)
    })
}

/// Human-readable listing for `/rewind step`.
pub fn format_steps(conversation_id: &str) -> String {
    let steps = list_steps(conversation_id);
    if steps.is_empty() {
        return "No agent file checkpoints yet. Edit a file in this chat, then /rewind step again."
            .into();
    }
    let mut lines = vec![
        "Agent file checkpoints — /rewind step <n> restores that step (current files are saved first so you can undo):"
            .to_string(),
    ];
    for s in &steps {
        let files = if s.files.is_empty() {
            "(no files)".to_string()
        } else {
            s.files.join(", ")
        };
        let partial = s
            .partial
            .as_ref()
            .map(|gaps| format!(" (partial, not saved: {gaps})"))
            .unwrap_or_default();
        lines.push(format!("  step {}: {files}{partial}", s.step));
    }
    lines.join("\n")
}

/// Save what a restore of `manifest` is about to change into step `undo`.
fn save_undo(
    conv: &str,
    undo: u64,
    manifest: &Manifest,
    snap_root: Option<&Path>,
) -> Result<(), String> {
    for entry in &manifest.files {
        let path = PathBuf::from(entry.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        if fs::symlink_metadata(&path).is_ok_and(|m| is_link(&path, &m)) {
            continue;
        }
        before_write(&path)?;
    }
    if let (Some(root), Some(target)) = (snap_root, &manifest.snapshot) {
        let now = take_snapshot(conv, root, "/rewind step")
            .ok_or("Could not save the workspace as it is now, so nothing was restored")?;
        // A file the restore overwrites but this snapshot left out (grown past
        // the caps, say) gets its own copy, or the restore would lose it.
        let held: std::collections::HashSet<&str> =
            now.files.iter().map(|f| f.path.as_str()).collect();
        let homes = home_keys();
        for f in target
            .files
            .iter()
            .filter(|f| !held.contains(f.path.as_str()))
        {
            let path = root.join(safe_rel_path(&f.path, "snapshot path")?);
            let private =
                sensitive(&path_key(&path), &homes) || sensitive(&canonical_key(&path), &homes);
            if !private && (path.exists() || !now.complete) {
                before_write(&path)?;
            }
        }
        let undo_dir = step_dir(conv, undo);
        let mut undo_manifest = open_manifest(&undo_dir, undo)?;
        undo_manifest.set_snapshot(now);
        save_manifest(&undo_dir, &undo_manifest)?;
    }
    Ok(())
}

/// What a restore did, in files.
struct Done {
    restored: usize,
    removed: usize,
    left_big: usize,
}

/// Put back everything step `step` holds.
fn put_back(
    conv: &str,
    step: u64,
    manifest: &Manifest,
    snap_root: Option<&Path>,
    homes: &[String],
) -> Result<Done, String> {
    let src_dir = step_dir(conv, step);
    let mut restored = 0usize;
    let mut removed = 0usize;
    let mut left_big = 0usize;
    let mut moved = std::collections::HashSet::new();
    let mut edits_before = 0usize;
    // The snapshot is the state before the step's first shell command. A
    // file's own copy is older, or is of a file the snapshot doesn't hold, so
    // it goes last.
    if let Some(snap) = &manifest.snapshot {
        let back = restore_snapshot(conv, snap, &src_dir.join("removed"), homes)?;
        restored += back.written;
        removed += back.moved.len();
        moved = back.moved;
        edits_before = snap.edits_before;
        left_big = back.left_big;
    }
    for (at, entry) in manifest.files.iter().enumerate() {
        let path = PathBuf::from(entry.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        if sensitive(&entry.path, homes) || sensitive(&canonical_key(&path), homes) {
            continue;
        }
        // The command made this file and an edit then copied it: moving it
        // aside was the whole undo.
        if at >= edits_before && moved.contains(&canonical_key(&path)) {
            continue;
        }
        match entry.kind {
            EntryKind::Content => {
                check_no_symlinks_abs(&path, snap_root, true)?;
                let blob = entry
                    .blob
                    .as_deref()
                    .ok_or_else(|| format!("missing blob for {}", entry.path))?;
                let blob_name = safe_bare_name(blob, "checkpoint blob")?;
                let src = src_dir.join("blobs").join(&blob_name);
                check_regular_store_file(&src, "checkpoint blob")?;
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        fs::create_dir_all(parent).map_err(|e| format!("create parent: {e}"))?;
                    }
                }
                copy_file_bytes(&src, &path).map_err(|e| format!("restore {}: {e}", entry.path))?;
                restored += 1;
            }
            EntryKind::Created => {
                check_no_symlinks_abs(&path, snap_root, false)?;
                let stash = src_dir.join("removed").join(blob_name(&entry.path));
                match fs::symlink_metadata(&path) {
                    Ok(meta) if is_link(&path, &meta) => {
                        move_symlink_aside(&path, &stash)?;
                        removed += 1;
                    }
                    Ok(meta) if meta.is_file() => {
                        // Bytes already sit in the undo step; move the live file into the store.
                        if let Some(parent) = stash.parent() {
                            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        if fs::rename(&path, &stash).is_err() {
                            copy_file_bytes(&path, &stash)?;
                            fs::remove_file(&path).map_err(|e| e.to_string())?;
                        }
                        removed += 1;
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
    }
    Ok(Done {
        restored,
        removed,
        left_big,
    })
}

/// Restore files from `step`. Checkpoints the current state first so restore is undoable.
pub fn restore_step(conversation_id: &str, step: u64) -> Result<String, String> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Err("No conversation id".into());
    }
    let src_dir = step_dir(&conv, step);
    let manifest =
        load_manifest(&src_dir).ok_or_else(|| format!("No checkpoint for step {step}"))?;
    if manifest.files.is_empty() && manifest.snapshot.is_none() {
        return Err(match manifest.gaps() {
            Some(gaps) => format!("Step {step} can't be undone. Not saved: {gaps}"),
            None => format!("Step {step} has no files"),
        });
    }
    let homes = home_keys();
    let snap_root = match &manifest.snapshot {
        Some(snap) => Some(check_snapshot_root(&snap.root)?),
        None => None,
    };
    if let (Some(snap), Some(root)) = (&manifest.snapshot, snap_root.as_deref()) {
        let objects = conv_dir(&conv).join("objects");
        for f in &snap.files {
            let rel = safe_rel_path(&f.path, "snapshot path")?;
            let obj_name = safe_bare_name(&f.object, "snapshot object")?;
            let object = objects.join(&obj_name);
            check_regular_store_file(&object, "snapshot object")?;
            let bytes = fs::read(&object)
                .map_err(|e| format!("missing snapshot bytes for {}: {e}", f.path))?;
            if sha_hex(&bytes) != f.object {
                return Err(format!(
                    "The saved copy of {} is damaged, so nothing was restored",
                    f.path
                ));
            }
            check_no_symlinks_under(root, &rel, true)?;
        }
    }
    for entry in &manifest.files {
        let path = PathBuf::from(entry.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        check_no_symlinks_abs(
            &path,
            snap_root.as_deref(),
            entry.kind == EntryKind::Content,
        )?;
        if entry.kind == EntryKind::Content
            && !sensitive(&entry.path, &homes)
            && !sensitive(&canonical_key(&path), &homes)
        {
            let blob = entry
                .blob
                .as_deref()
                .ok_or_else(|| format!("missing blob for {}", entry.path))?;
            let blob_name = safe_bare_name(blob, "checkpoint blob")?;
            check_regular_store_file(&src_dir.join("blobs").join(&blob_name), "checkpoint blob")?;
        }
    }

    // Undo step: snapshot current bytes for every path we are about to change,
    // and the whole workspace when the step holds a workspace snapshot.
    let saved = begin_step(&conv)
        .ok_or_else(|| "Could not open undo step".to_string())
        .and_then(|undo| {
            save_undo(&conv, undo, &manifest, snap_root.as_deref())?;
            Ok(undo)
        });
    ACTIVE.with(|slot| *slot.borrow_mut() = None);
    let undo = saved?;

    let done = put_back(&conv, step, &manifest, snap_root.as_deref(), &homes).map_err(|err| {
        format!("{err}. Some files may already be put back; /rewind step {undo} undoes that")
    })?;
    prune_keeping(Some(&conv));
    let Done {
        restored,
        removed,
        left_big,
    } = done;
    let done = format!("{restored} file(s), {removed} new file(s) moved aside");
    let undo_gaps = load_manifest(&step_dir(&conv, undo)).and_then(|m| m.gaps());
    let mut msg = match manifest.gaps() {
        None => format!("Restored step {step} ({done})."),
        Some(gaps) => format!(
            "Partly restored step {step} ({done}). It is partial, so changes to these stay: {gaps}."
        ),
    };
    if manifest.snapshot.is_some() {
        msg.push_str(" Git-ignored files and links a command changed are not covered.");
    }
    if left_big > 0 {
        msg.push_str(&format!(
            " {left_big} new file(s) too big to save were left in place."
        ));
    }
    msg.push_str(&format!(" Undo with /rewind step {undo}"));
    msg.push_str(match undo_gaps {
        Some(_) => " (that step is partial too).",
        None => ".",
    });
    Ok(msg)
}

/// One changed file derived from `file_checkpoint` (used for Changes without git
/// and for linking Changes rows to their `/rewind` step).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointChangedFile {
    /// Workspace-relative path with `/` separators.
    pub path: String,
    /// `added`, `modified`, or `deleted`.
    pub status: String,
    /// Earliest `/rewind` step holding this file's pre-change baseline.
    pub step: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeptBaseline {
    kind: EntryKind,
    /// Content-addressed object name under `objects/` when `kind == EntryKind::Content`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    object: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnMark {
    since_step: u64,
    #[serde(default)]
    kept: std::collections::HashMap<String, KeptBaseline>,
}

fn turn_mark_path(conv: &str) -> PathBuf {
    conv_dir(conv).join("turn-mark.json")
}

fn load_turn_mark(conv: &str) -> TurnMark {
    let Ok(bytes) = fs::read(turn_mark_path(conv)) else {
        return TurnMark {
            since_step: 1,
            kept: std::collections::HashMap::new(),
        };
    };
    serde_json::from_slice(&bytes).unwrap_or(TurnMark {
        since_step: 1,
        kept: std::collections::HashMap::new(),
    })
}

fn save_turn_mark(conv: &str, mark: &TurnMark) -> Result<(), String> {
    let dir = conv_dir(conv);
    fs::create_dir_all(&dir).map_err(|e| format!("could not create checkpoint dir: {e}"))?;
    let body = serde_json::to_vec_pretty(mark).map_err(|e| e.to_string())?;
    fs::write(turn_mark_path(conv), body).map_err(|e| format!("could not save turn mark: {e}"))
}

/// Mark the start of a new turn (or `Keep all`) for non-git Changes tracking.
pub fn checkpoint_mark_turn(conversation_id: &str) -> Result<(), String> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Err("No conversation id".into());
    }
    let since_step = next_step_id(&conv_dir(&conv));
    save_turn_mark(
        &conv,
        &TurnMark {
            since_step,
            kept: std::collections::HashMap::new(),
        },
    )
}

/// Mark one file as kept by saving its current on-disk contents (or absence)
/// as the replacement baseline in `turn-mark.json`, so subsequent edits diff
/// against the accepted state and Undo restores the accepted state.
pub fn checkpoint_keep_file(
    conversation_id: &str,
    workspace: &Path,
    rel_path: &str,
) -> Result<(), String> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Err("No conversation id".into());
    }
    let rel = safe_rel_path(rel_path, "path")?;
    let display_rel = rel.to_string_lossy().replace('\\', "/");
    let mut mark = load_turn_mark(&conv);
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    check_no_symlinks_under(&ws, &rel, false)?;
    let abs = ws.join(&rel);
    let key = canonical_key(&abs);
    let entry = match fs::read(&abs) {
        Ok(bytes) => {
            let object = sha_hex(&bytes);
            let objects_dir = conv_dir(&conv).join("objects");
            fs::create_dir_all(&objects_dir)
                .map_err(|e| format!("could not create objects dir: {e}"))?;
            let dest = objects_dir.join(&object);
            if !holds(&dest, bytes.len() as u64) {
                write_object(&dest, &bytes)
                    .map_err(|e| format!("could not store kept copy of {display_rel}: {e}"))?;
            }
            KeptBaseline {
                kind: EntryKind::Content,
                object: Some(object),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => KeptBaseline {
            kind: EntryKind::Created,
            object: None,
        },
        Err(e) => return Err(format!("could not read {display_rel}: {e}")),
    };
    mark.kept.insert(key, entry);
    save_turn_mark(&conv, &mark)
}

struct Baseline {
    step: u64,
    kind: EntryKind,
    /// Pre-change bytes for `EntryKind::Content` (None for `Created`).
    bytes: Option<Vec<u8>>,
    /// Optional SHA-256 hex (present for snapshot/kept entries to avoid reading unchanged objects).
    object_sha: Option<String>,
    /// Optional path to the saved object/blob on disk (for lazy read).
    store_path: Option<PathBuf>,
}

fn rel_under_workspace(entry_path: &str, ws_prefix: &str) -> Option<String> {
    let canon = canonical_key(&PathBuf::from(
        entry_path.replace('/', std::path::MAIN_SEPARATOR_STR),
    ));
    let rel = canon.strip_prefix(ws_prefix)?;
    if rel.is_empty() {
        return None;
    }
    Some(rel.to_string())
}

fn workspace_prefix(workspace: &Path) -> String {
    let key = canonical_key(workspace);
    if key.ends_with('/') {
        key
    } else {
        format!("{key}/")
    }
}

fn load_gitignore(dir: &Path, file: &Path) -> Option<ignore::gitignore::Gitignore> {
    if !file.is_file() {
        return None;
    }
    let mut builder = ignore::gitignore::GitignoreBuilder::new(dir);
    let _ = builder.add(file);
    builder.build().ok()
}

fn is_ignored_by(matchers: &[ignore::gitignore::Gitignore], path: &Path, is_dir: bool) -> bool {
    for gi in matchers.iter().rev() {
        match gi.matched(path, is_dir) {
            ignore::Match::Ignore(_) => return true,
            ignore::Match::Whitelist(_) => return false,
            ignore::Match::None => {}
        }
    }
    false
}

/// True when `walk_files` + `take_snapshot` would cover `rel` under `ws`
/// (i.e. not under `.git`, not excluded by `.gitignore` or `.git/info/exclude`,
/// not a symlink, and not a sensitive path). Paths excluded from snapshots must
/// retain their explicit `manifest.files` baselines instead of being inferred
/// as newly created from snapshot absence.
fn snapshot_covers_rel(ws: &Path, rel: &str, homes: &[String], rules: &SavedRules) -> bool {
    let Ok(rel_path) = safe_rel_path(rel, "path") else {
        return false;
    };
    let comps: Vec<_> = rel_path.components().collect();
    if comps.is_empty()
        || comps
            .iter()
            .any(|c| c.as_os_str() == std::ffi::OsStr::new(".git"))
    {
        return false;
    }

    let mut matchers = Vec::new();
    if let Some(gi) = load_gitignore(ws, &ws.join(".git").join("info").join("exclude")) {
        matchers.push(gi);
    }
    let mut under = String::new();
    matchers.extend(rules.matcher(ws, &under));

    let mut cur = ws.to_path_buf();
    for (idx, comp) in comps.iter().enumerate() {
        cur.push(comp);
        let is_last = idx + 1 == comps.len();
        if fs::symlink_metadata(&cur).is_ok_and(|m| is_link(&cur, &m)) {
            return false;
        }
        if is_ignored_by(&matchers, &cur, !is_last) {
            return false;
        }
        if !is_last {
            under.push_str(&comp.as_os_str().to_string_lossy());
            under.push('/');
            matchers.extend(rules.matcher(&cur, &under));
        }
    }
    !sensitive(&path_key(&cur), homes)
}

/// The `.gitignore` files as a snapshot saved them. A file they hid was
/// there all along, whatever the rules say now.
struct SavedRules {
    /// Saved copy by path under the root; `None` when the snapshot left it out.
    files: std::collections::HashMap<String, Option<PathBuf>>,
    cache: RefCell<std::collections::HashMap<String, Option<ignore::gitignore::Gitignore>>>,
}

impl SavedRules {
    fn of(snap: &Snapshot, objects: &Path) -> Self {
        let is_rules = |rel: &str| rel == ".gitignore" || rel.ends_with("/.gitignore");
        let mut files = std::collections::HashMap::new();
        for f in snap.files.iter().filter(|f| is_rules(&f.path)) {
            let saved = safe_bare_name(&f.object, "snapshot object")
                .ok()
                .map(|name| objects.join(name));
            files.insert(f.path.clone(), saved);
        }
        for rel in snap.left_out.iter().filter(|rel| is_rules(rel)) {
            files.insert(rel.clone(), None);
        }
        Self {
            files,
            cache: RefCell::default(),
        }
    }

    /// The rules of folder `dir`, whose path under the root is `under`
    /// (empty, or ending in `/`).
    fn matcher(&self, dir: &Path, under: &str) -> Option<ignore::gitignore::Gitignore> {
        let rel = format!("{under}.gitignore");
        let saved = self.files.get(&rel)?;
        self.cache
            .borrow_mut()
            .entry(rel)
            .or_insert_with(|| match saved {
                Some(copy) if copy.is_file() => load_gitignore(dir, copy),
                _ => load_gitignore(dir, &dir.join(".gitignore")),
            })
            .clone()
    }
}

fn collect_baselines(
    conv: &str,
    workspace: &Path,
    mark: &TurnMark,
) -> std::collections::BTreeMap<String, Baseline> {
    let min_step = mark.since_step.max(1);
    let mut out = std::collections::BTreeMap::new();
    let root = conv_dir(conv);
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let ws_prefix = workspace_prefix(&ws);
    let objects_dir = root.join("objects");
    let homes = home_keys();

    if let Ok(rd) = fs::read_dir(&root) {
        let mut steps: Vec<u64> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_string_lossy().parse::<u64>().ok())
            .filter(|&s| s >= min_step)
            .collect();
        steps.sort_unstable();

        let mut complete_snap: Option<(u64, Snapshot, SavedRules)> = None;
        let mut snap_known: Option<(
            u64,
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        )> = None;

        for step in steps {
            let dir = step_dir(conv, step);
            let Some(manifest) = load_manifest(&dir) else {
                continue;
            };
            for entry in &manifest.files {
                let Some(rel) = rel_under_workspace(&entry.path, &ws_prefix) else {
                    continue;
                };
                if out.contains_key(&rel) {
                    continue;
                }
                if let Some((snap_step, ref snap_paths, ref left_out)) = snap_known
                    && !snap_paths.contains(&rel)
                    && !left_out.contains(&rel)
                    && complete_snap
                        .as_ref()
                        .is_some_and(|(_, _, rules)| snapshot_covers_rel(&ws, &rel, &homes, rules))
                {
                    out.insert(
                        rel,
                        Baseline {
                            step: snap_step,
                            kind: EntryKind::Created,
                            bytes: None,
                            object_sha: None,
                            store_path: None,
                        },
                    );
                    continue;
                }
                let store_path = match entry.kind {
                    EntryKind::Created => None,
                    EntryKind::Content => {
                        let Some(blob) = entry.blob.as_deref() else {
                            continue;
                        };
                        let Ok(blob_name) = safe_bare_name(blob, "checkpoint blob") else {
                            continue;
                        };
                        let p = dir.join("blobs").join(blob_name);
                        if check_regular_store_file(&p, "checkpoint blob").is_err() {
                            continue;
                        }
                        Some(p)
                    }
                };
                out.insert(
                    rel,
                    Baseline {
                        step,
                        kind: entry.kind,
                        bytes: None,
                        object_sha: None,
                        store_path,
                    },
                );
            }
            if let Some(snap) = &manifest.snapshot {
                let snap_prefix = workspace_prefix(&PathBuf::from(
                    snap.root.replace('/', std::path::MAIN_SEPARATOR_STR),
                ));
                if snap_prefix == ws_prefix {
                    for f in &snap.files {
                        if out.contains_key(&f.path) {
                            continue;
                        }
                        let Ok(obj_name) = safe_bare_name(&f.object, "snapshot object") else {
                            continue;
                        };
                        let p = objects_dir.join(obj_name);
                        if check_regular_store_file(&p, "snapshot object").is_err() {
                            continue;
                        }
                        out.insert(
                            f.path.clone(),
                            Baseline {
                                step,
                                kind: EntryKind::Content,
                                bytes: None,
                                object_sha: Some(f.object.clone()),
                                store_path: Some(p),
                            },
                        );
                    }
                    if snap.complete && complete_snap.is_none() {
                        let paths: std::collections::HashSet<String> =
                            snap.files.iter().map(|f| f.path.clone()).collect();
                        let left_out: std::collections::HashSet<String> =
                            snap.left_out.iter().cloned().collect();
                        snap_known = Some((step, paths, left_out));
                        complete_snap =
                            Some((step, snap.clone(), SavedRules::of(snap, &objects_dir)));
                    }
                }
            }
        }

        // Files created solely by a shell command after a complete workspace
        // snapshot are absent from both `manifest.files` and `snap.files`:
        // walk the workspace with the same exclusions to mark them as `Created`.
        if let Some((snap_step, snap, rules)) = complete_snap {
            let snap_paths: std::collections::HashSet<&str> =
                snap.files.iter().map(|f| f.path.as_str()).collect();
            let left_out: std::collections::HashSet<&str> =
                snap.left_out.iter().map(String::as_str).collect();
            let (walked, _) = walk_files(&ws, SNAPSHOT_MAX_FILES);
            for (abs, rel) in walked {
                if out.contains_key(&rel)
                    || snap_paths.contains(rel.as_str())
                    || left_out.contains(rel.as_str())
                {
                    continue;
                }
                let key = path_key(&abs);
                if sensitive(&key, &homes) {
                    continue;
                }
                if fs::metadata(&abs).is_ok_and(|m| m.len() > SNAPSHOT_MAX_FILE_BYTES) {
                    continue;
                }
                if !rules.files.is_empty() && !snapshot_covers_rel(&ws, &rel, &homes, &rules) {
                    continue;
                }
                out.insert(
                    rel,
                    Baseline {
                        step: snap_step,
                        kind: EntryKind::Created,
                        bytes: None,
                        object_sha: None,
                        store_path: None,
                    },
                );
            }
        }
    }

    // Apply kept baselines scoped to this workspace so subsequent edits diff
    // against and undo to the accepted contents (or accepted absence), never
    // back to pre-Keep state or across different workspaces in the same chat.
    for (abs_key, kept) in &mark.kept {
        let Some(rel) = rel_under_workspace(abs_key, &ws_prefix) else {
            continue;
        };
        let step = out.get(&rel).map(|b| b.step).unwrap_or(min_step);
        match kept.kind {
            EntryKind::Created => {
                out.insert(
                    rel,
                    Baseline {
                        step,
                        kind: EntryKind::Created,
                        bytes: None,
                        object_sha: None,
                        store_path: None,
                    },
                );
            }
            EntryKind::Content => {
                let Some(object) = kept.object.as_deref() else {
                    continue;
                };
                let Ok(obj_name) = safe_bare_name(object, "kept object") else {
                    continue;
                };
                let p = objects_dir.join(obj_name);
                if check_regular_store_file(&p, "kept object").is_err() {
                    continue;
                }
                out.insert(
                    rel,
                    Baseline {
                        step,
                        kind: EntryKind::Content,
                        bytes: None,
                        object_sha: Some(object.to_string()),
                        store_path: Some(p),
                    },
                );
            }
        }
    }
    out
}

fn read_baseline_bytes(base: &Baseline) -> Option<Vec<u8>> {
    if base.kind == EntryKind::Created {
        return None;
    }
    if let Some(bytes) = &base.bytes {
        return Some(bytes.clone());
    }
    base.store_path.as_ref().and_then(|p| fs::read(p).ok())
}

/// Map workspace-relative paths to their latest `/rewind` step id for linking
/// Changes entries directly to `/rewind` steps (works in both git and non-git folders).
pub fn latest_step_for_files(
    conversation_id: &str,
    workspace: &Path,
) -> std::collections::HashMap<String, u64> {
    let mut map = std::collections::HashMap::new();
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return map;
    }
    let root = conv_dir(&conv);
    let Ok(rd) = fs::read_dir(&root) else {
        return map;
    };
    let mut steps: Vec<u64> = rd
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u64>().ok())
        .collect();
    steps.sort_unstable();
    let ws_prefix = workspace_prefix(workspace);
    for step in steps {
        let dir = step_dir(&conv, step);
        let Some(manifest) = load_manifest(&dir) else {
            continue;
        };
        for entry in &manifest.files {
            if let Some(rel) = rel_under_workspace(&entry.path, &ws_prefix) {
                map.insert(rel, step);
            }
        }
    }
    map
}

/// List workspace files changed relative to saved `file_checkpoint` steps since
/// the last turn mark (or conversation start), enabling Changes without git.
pub fn checkpoint_changes(conversation_id: &str, workspace: &Path) -> Vec<CheckpointChangedFile> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Vec::new();
    }
    let mark = load_turn_mark(&conv);
    let baselines = collect_baselines(&conv, workspace, &mark);
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let mut changed = Vec::new();
    for (rel, base) in baselines {
        let Ok(rel_path) = safe_rel_path(&rel, "path") else {
            continue;
        };
        let abs = ws.join(&rel_path);
        let current = fs::read(&abs).ok();
        let status = match (base.kind, current) {
            (EntryKind::Created, Some(_)) => Some("added"),
            (EntryKind::Created, None) => None,
            (EntryKind::Content, None) => Some("deleted"),
            (EntryKind::Content, Some(cur_bytes)) => {
                if let Some(expected_sha) = &base.object_sha {
                    if *expected_sha == sha_hex(&cur_bytes) {
                        None
                    } else {
                        Some("modified")
                    }
                } else {
                    match read_baseline_bytes(&base) {
                        Some(before) if before == cur_bytes => None,
                        Some(_) => Some("modified"),
                        None => None,
                    }
                }
            }
        };
        if let Some(status) = status {
            changed.push(CheckpointChangedFile {
                path: rel,
                status: status.to_string(),
                step: base.step,
            });
        }
    }
    changed
}

/// Unified diff of `rel_path` comparing its saved `file_checkpoint` pre-edit
/// baseline against the current file on disk (no git required).
pub fn checkpoint_diff(
    conversation_id: &str,
    workspace: &Path,
    rel_path: &str,
) -> Result<(String, bool), String> {
    const DIFF_CAP_BYTES: usize = 256 * 1024;
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Err("No conversation id".into());
    }
    let rel = safe_rel_path(rel_path, "path")?;
    let rel_key = rel.to_string_lossy().replace('\\', "/");
    let mark = load_turn_mark(&conv);
    let baselines = collect_baselines(&conv, workspace, &mark);
    let base = baselines
        .get(&rel_key)
        .ok_or_else(|| format!("No saved checkpoint baseline for {rel_key}"))?;
    let ws = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let before = read_baseline_bytes(base);
    let after = fs::read(ws.join(&rel)).ok();
    if before == after {
        return Ok((String::new(), false));
    }
    let before_bytes = before.as_deref().unwrap_or(&[]);
    let after_bytes = after.as_deref().unwrap_or(&[]);
    let (Ok(old_text), Ok(new_text)) = (
        std::str::from_utf8(before_bytes),
        std::str::from_utf8(after_bytes),
    ) else {
        return Ok((
            format!(
                "diff --git a/{rel_key} b/{rel_key}\nBinary files a/{rel_key} and b/{rel_key} differ\n"
            ),
            false,
        ));
    };
    let mut text = build_unified_diff(
        &rel_key,
        before.is_some(),
        after.is_some(),
        old_text,
        new_text,
    );
    let cut = text.len() > DIFF_CAP_BYTES;
    if cut {
        let mut end = DIFF_CAP_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    Ok((text, cut))
}

fn build_unified_diff(
    rel: &str,
    had_before: bool,
    has_after: bool,
    old_text: &str,
    new_text: &str,
) -> String {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let old_header = if had_before {
        format!("a/{rel}")
    } else {
        "/dev/null".to_string()
    };
    let new_header = if has_after {
        format!("b/{rel}")
    } else {
        "/dev/null".to_string()
    };
    let mut out = format!("diff --git a/{rel} b/{rel}\n--- {old_header}\n+++ {new_header}\n");

    // Trim shared prefix and suffix so typical edits yield crisp, small hunks.
    let mut prefix = 0usize;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix && new_end > prefix && old_lines[old_end - 1] == new_lines[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }

    let ctx = 3usize;
    let hunk_old_start = prefix.saturating_sub(ctx);
    let hunk_new_start = prefix.saturating_sub(ctx);
    let hunk_old_end = (old_end + ctx).min(old_lines.len());
    let hunk_new_end = (new_end + ctx).min(new_lines.len());
    let old_count = hunk_old_end - hunk_old_start;
    let new_count = hunk_new_end - hunk_new_start;
    let old_start_1 = if old_count == 0 {
        0
    } else {
        hunk_old_start + 1
    };
    let new_start_1 = if new_count == 0 {
        0
    } else {
        hunk_new_start + 1
    };

    out.push_str(&format!(
        "@@ -{old_start_1},{old_count} +{new_start_1},{new_count} @@\n"
    ));
    for line in &old_lines[hunk_old_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[prefix..old_end] {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    for line in &new_lines[prefix..new_end] {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    for line in &old_lines[old_end..hunk_old_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Undo one changed file from `file_checkpoint` (without git), saving the
/// current on-disk version into a new `/rewind` step first. Returns the new
/// undo step number.
pub fn checkpoint_undo_file(
    conversation_id: &str,
    workspace: &Path,
    rel_path: &str,
) -> Result<u64, String> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Err("No conversation id".into());
    }
    let rel = safe_rel_path(rel_path, "path")?;
    let rel_key = rel.to_string_lossy().replace('\\', "/");
    let mark = load_turn_mark(&conv);
    let baselines = collect_baselines(&conv, workspace, &mark);
    let base = baselines
        .get(&rel_key)
        .ok_or_else(|| format!("No saved checkpoint baseline for {rel_key}"))?;
    let ws = workspace
        .canonicalize()
        .map_err(|e| format!("workspace unavailable: {e}"))?;
    check_no_symlinks_under(&ws, &rel, base.kind == EntryKind::Content)?;
    let abs = ws.join(&rel);
    let undo = begin_step(&conv).ok_or_else(|| "Could not open undo step".to_string())?;
    let saved = before_write(&abs);
    ACTIVE.with(|slot| *slot.borrow_mut() = None);
    saved?;

    match base.kind {
        EntryKind::Created => {
            if abs.exists() {
                fs::remove_file(&abs).map_err(|e| format!("could not remove {rel_key}: {e}"))?;
            }
        }
        EntryKind::Content => {
            let bytes = read_baseline_bytes(base)
                .ok_or_else(|| format!("missing saved bytes for {rel_key}"))?;
            if let Some(parent) = abs.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("could not restore folder for {rel_key}: {e}"))?;
            }
            fs::write(&abs, bytes).map_err(|e| format!("could not restore {rel_key}: {e}"))?;
        }
    }
    prune_keeping(Some(&conv));
    Ok(undo)
}

/// Undo every currently changed file from `file_checkpoint` (without git),
/// saving their current on-disk versions into one new `/rewind` step first.
/// Returns `(left_alone, undo_step)`.
pub fn checkpoint_undo_all(
    conversation_id: &str,
    workspace: &Path,
) -> Result<(Vec<String>, Option<u64>), String> {
    let conv = sanitize_id(conversation_id);
    if conv.is_empty() {
        return Err("No conversation id".into());
    }
    let changed = checkpoint_changes(conversation_id, workspace);
    if changed.is_empty() {
        return Ok((Vec::new(), None));
    }
    let mark = load_turn_mark(&conv);
    let baselines = collect_baselines(&conv, workspace, &mark);
    let ws = workspace
        .canonicalize()
        .map_err(|e| format!("workspace unavailable: {e}"))?;

    let undo = begin_step(&conv).ok_or_else(|| "Could not open undo step".to_string())?;
    let mut left = Vec::new();
    let mut ready = Vec::new();
    for item in &changed {
        let Ok(rel) = safe_rel_path(&item.path, "path") else {
            left.push(item.path.clone());
            continue;
        };
        let Some(base) = baselines.get(&item.path) else {
            left.push(item.path.clone());
            continue;
        };
        if check_no_symlinks_under(&ws, &rel, base.kind == EntryKind::Content).is_err() {
            left.push(item.path.clone());
            continue;
        }
        let abs = ws.join(&rel);
        if before_write(&abs).is_err() {
            left.push(item.path.clone());
            continue;
        }
        ready.push((item.path.clone(), abs, base));
    }
    ACTIVE.with(|slot| *slot.borrow_mut() = None);

    for (rel_key, abs, base) in ready {
        match base.kind {
            EntryKind::Created => {
                if abs.exists() && fs::remove_file(&abs).is_err() {
                    left.push(rel_key);
                }
            }
            EntryKind::Content => {
                let Some(bytes) = read_baseline_bytes(base) else {
                    left.push(rel_key);
                    continue;
                };
                if let Some(parent) = abs.parent() {
                    if fs::create_dir_all(parent).is_err() {
                        left.push(rel_key);
                        continue;
                    }
                }
                if fs::write(&abs, bytes).is_err() {
                    left.push(rel_key);
                }
            }
        }
    }
    prune_keeping(Some(&conv));
    Ok((left, Some(undo)))
}

/// Drop oldest conversation runs past [`MAX_RUNS`] or over [`MAX_BYTES`]
/// (runs that saved nothing don't count), but
/// never the run named `keep`: the one being written or restored right now
/// still counts toward the caps, it just isn't a victim.
/// Oldest first by sub-second mtime, ties broken by name, so runs made in the
/// same second don't drop in directory order.
fn prune_keeping(keep: Option<&str>) {
    let root = checkpoints_root();
    let Ok(rd) = fs::read_dir(&root) else {
        return;
    };
    let mut runs: Vec<(PathBuf, u128, u64)> = Vec::new();
    let mut kept = 0usize;
    let mut total: u64 = 0;
    for ent in rd.flatten() {
        let path = ent.path();
        if !path.is_dir() {
            continue;
        }
        let size = dir_size(&path);
        total += size;
        if holds_nothing(&path) {
            continue;
        }
        if keep.is_some_and(|k| ent.file_name() == k) {
            kept += 1;
            continue;
        }
        let mtime = dir_mtime_nanos(&path);
        runs.push((path, mtime, size));
    }
    runs.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut count = runs.len() + kept;
    for (path, _, size) in runs {
        if count <= MAX_RUNS && total <= MAX_BYTES {
            break;
        }
        let _ = fs::remove_dir_all(&path);
        total = total.saturating_sub(size);
        count -= 1;
    }
}

/// A run that only opened steps and saved nothing in them.
fn holds_nothing(run: &Path) -> bool {
    let Ok(rd) = fs::read_dir(run) else {
        return false;
    };
    rd.flatten().all(|ent| {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        if name == "turn-mark.json" {
            return fs::read(&path)
                .ok()
                .and_then(|raw| serde_json::from_slice::<TurnMark>(&raw).ok())
                .is_some_and(|mark| mark.kept.is_empty());
        }
        name.parse::<u64>().is_ok()
            && load_manifest(&path)
                .is_some_and(|m| m.files.is_empty() && m.snapshot.is_none() && m.unsaved.is_empty())
    })
}

fn checkpoints_root() -> PathBuf {
    perm::config_dir().join("checkpoints")
}

fn conv_dir(conv: &str) -> PathBuf {
    checkpoints_root().join(conv)
}

fn step_dir(conv: &str, step: u64) -> PathBuf {
    conv_dir(conv).join(step.to_string())
}

fn next_step_id(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(dir) else {
        return 1;
    };
    let mut max = 0u64;
    for ent in rd.flatten() {
        if let Ok(n) = ent.file_name().to_string_lossy().parse::<u64>() {
            max = max.max(n);
        }
    }
    max.saturating_add(1).max(1)
}

fn sanitize_id(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .take(120)
        .collect();
    while s.contains("..") {
        s = s.replace("..", "__");
    }
    if s.is_empty() || s == "." {
        return "_".to_string();
    }
    s
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Every spelling of the user's home a path key may start with: as set, and
/// canonical (a Windows short name like `RUNNER~1`, a verbatim prefix, a link).
fn home_keys() -> Vec<String> {
    let Some(home) = nyx_core::user_home() else {
        return vec![String::new()];
    };
    let mut keys = vec![path_key(&home)];
    if let Ok(full) = home.canonicalize() {
        let full = path_key(&full);
        if !keys.contains(&full) {
            keys.push(full);
        }
    }
    keys
}

/// `key` is a sensitive `$HOME` leaf under any spelling of home.
fn sensitive(key: &str, homes: &[String]) -> bool {
    homes.iter().any(|h| nyx_core::rewind_sensitive(key, h))
}

/// `path` spelled the way a snapshot's canonical root is, so a short or
/// differently cased spelling (Windows `RUNNER~1`) still matches. Falls back
/// to the parent's canonical form for a path that does not exist yet.
fn canonical_key(path: &Path) -> String {
    if let Ok(full) = path.canonicalize() {
        return path_key(&full);
    }
    match (
        path.parent().and_then(|p| p.canonicalize().ok()),
        path.file_name(),
    ) {
        (Some(parent), Some(name)) => path_key(&parent.join(name)),
        _ => path_key(path),
    }
}

fn display_path(key: &str) -> String {
    // Prefer the leaf name for the list; keep full when short.
    let leaf = key.rsplit('/').next().unwrap_or(key);
    if key.len() <= 48 {
        key.to_string()
    } else {
        format!("…/{leaf}")
    }
}

fn blob_name(key: &str) -> String {
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn manifest_path(step_dir: &Path) -> PathBuf {
    step_dir.join("manifest.json")
}

fn load_manifest(step_dir: &Path) -> Option<Manifest> {
    let raw = fs::read(manifest_path(step_dir)).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// The step's manifest, or a new one when there is none yet. One that is
/// there but can't be read is an error: a new one over it would drop every
/// copy it lists.
fn open_manifest(step_dir: &Path, step: u64) -> Result<Manifest, String> {
    match fs::read(manifest_path(step_dir)) {
        Ok(raw) => serde_json::from_slice(&raw).map_err(|e| format!("unreadable manifest: {e}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Manifest::new(step)),
        Err(err) => Err(format!("unreadable manifest: {err}")),
    }
}

fn save_manifest(step_dir: &Path, manifest: &Manifest) -> Result<(), String> {
    let raw = serde_json::to_vec_pretty(manifest).map_err(|e| e.to_string())?;
    crate::atomic_write::atomic_write(&manifest_path(step_dir), &raw).map_err(|e| e.to_string())
}

/// Copy a file. A new one gets the source's mode, so a deleted script comes
/// back executable; one that is there keeps its own.
fn copy_file_bytes(src: &Path, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let bytes = fs::read(src).map_err(|e| e.to_string())?;
    let new = !dest.exists();
    crate::atomic_write::atomic_write(dest, &bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    if new {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(src)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o777;
        fs::set_permissions(dest, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = new;
    Ok(())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn dir_mtime_nanos(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(rd) = fs::read_dir(path) else {
        return 0;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size(&p));
        } else if let Ok(meta) = ent.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perm::ConfigGuard;

    fn scratch(tag: &str) -> (PathBuf, PathBuf, ConfigGuard) {
        let base = std::env::temp_dir().join(format!(
            "gh-fcp-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&base);
        let cfg = base.join("cfg");
        let ws = base.join("ws");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&ws).unwrap();
        let guard = ConfigGuard::set(&cfg);
        clear_active_for_tests();
        (base, ws, guard)
    }

    #[test]
    fn edit_twice_restore_step_one_gives_original_bytes() {
        let (base, ws, _guard) = scratch("twice");
        let path = ws.join("note.txt");
        fs::write(&path, b"original").unwrap();

        assert_eq!(begin_step("conv-a"), Some(1));
        before_write(&path).unwrap();
        fs::write(&path, b"first-edit").unwrap();

        assert_eq!(begin_step("conv-a"), Some(2));
        before_write(&path).unwrap();
        fs::write(&path, b"second-edit").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"second-edit");
        let msg = restore_step("conv-a", 1).unwrap();
        assert!(msg.contains("Restored step 1"), "{msg}");
        assert_eq!(fs::read(&path).unwrap(), b"original");

        // Restore created an undo step; re-restoring that undoes the restore.
        let steps = list_steps("conv-a");
        assert!(steps.len() >= 3, "{steps:?}");
        let undo = steps.last().unwrap().step;
        let _ = restore_step("conv-a", undo).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second-edit");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn new_file_restore_moves_aside_not_hard_delete_only() {
        let (base, ws, _guard) = scratch("new");
        let path = ws.join("fresh.txt");

        assert_eq!(begin_step("conv-b"), Some(1));
        before_write(&path).unwrap();
        assert!(!path.exists());
        fs::write(&path, b"brand-new").unwrap();
        assert!(path.is_file());

        let msg = restore_step("conv-b", 1).unwrap();
        assert!(msg.contains("Restored"), "{msg}");
        assert!(!path.exists(), "new file should be gone from workspace");
        // Undo step kept the bytes.
        let undo_steps = list_steps("conv-b");
        let undo = undo_steps.last().unwrap().step;
        let undo_dir = step_dir("conv-b", undo);
        let m = load_manifest(&undo_dir).unwrap();
        assert_eq!(m.files.len(), 1);
        assert_eq!(m.files[0].kind, EntryKind::Content);
        let blob = m.files[0].blob.as_ref().unwrap();
        let bytes = fs::read(undo_dir.join("blobs").join(blob)).unwrap();
        assert_eq!(bytes, b"brand-new");
        let _ = fs::remove_dir_all(&base);
    }

    /// Home set as one spelling (here a link; on Windows a short name like
    /// `RUNNER~1`) and the key written through another is still left out.
    #[cfg(unix)]
    #[test]
    fn a_sensitive_path_under_another_spelling_of_home_is_never_copied() {
        let (base, _ws, _guard) = scratch("sens-link");
        let real_home = base.join("home");
        let ssh = real_home.join(".ssh").join("id_test_checkpoint");
        fs::create_dir_all(ssh.parent().unwrap()).unwrap();
        fs::write(&ssh, b"secret-key-material").unwrap();
        let link = base.join("home-link");
        std::os::unix::fs::symlink(&real_home, &link).unwrap();

        let prev_home = std::env::var_os("HOME");
        unsafe { std::env::set_var("HOME", &link) };
        assert_eq!(begin_step("conv-l"), Some(1));
        before_write(&ssh).unwrap();
        let m = load_manifest(&step_dir("conv-l", 1));
        match prev_home {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        assert!(
            m.as_ref().map(|m| m.files.is_empty()).unwrap_or(true),
            "sensitive must not be copied: {m:?}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sensitive_paths_are_never_copied() {
        let (base, _ws, _guard) = scratch("sens");
        let fake_home = base.join("home");
        let ssh = fake_home.join(".ssh").join("id_test_checkpoint");
        fs::create_dir_all(ssh.parent().unwrap()).unwrap();
        fs::write(&ssh, b"secret-key-material").unwrap();

        // Windows reads home from USERPROFILE first.
        let prev_home = std::env::var_os("HOME");
        let prev_profile = std::env::var_os("USERPROFILE");
        unsafe { std::env::set_var("HOME", &fake_home) };
        unsafe { std::env::set_var("USERPROFILE", &fake_home) };

        assert_eq!(begin_step("conv-c"), Some(1));
        before_write(&ssh).unwrap();
        let dir = step_dir("conv-c", 1);
        let m = load_manifest(&dir);
        assert!(
            m.as_ref().map(|m| m.files.is_empty()).unwrap_or(true),
            "sensitive must not be copied: {m:?}"
        );

        for (name, prev) in [("HOME", prev_home), ("USERPROFILE", prev_profile)] {
            match prev {
                Some(v) => unsafe { std::env::set_var(name, v) },
                None => unsafe { std::env::remove_var(name) },
            }
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn retention_prunes_oldest_runs() {
        let (base, ws, _guard) = scratch("prune");
        let path = ws.join("x.txt");
        fs::write(&path, b"v").unwrap();
        for i in 0..(MAX_RUNS + 3) {
            let id = format!("run-{i:02}");
            assert!(begin_step(&id).is_some());
            before_write(&path).unwrap();
            let marker = conv_dir(&sanitize_id(&id)).join("touched");
            fs::write(&marker, [i as u8]).unwrap();
            // Ensure distinct mtimes across platforms.
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        prune_keeping(None);
        let root = checkpoints_root();
        let count = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_dir())
            .count();
        assert!(count <= MAX_RUNS, "kept {count} runs, cap is {MAX_RUNS}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_run_being_written_is_never_pruned_even_when_it_is_the_oldest() {
        let (base, _ws, _guard) = scratch("keep");
        let root = checkpoints_root();
        for i in 0..(MAX_RUNS + 3) {
            let run = root.join(format!("run-{i:02}"));
            fs::create_dir_all(&run).unwrap();
            fs::write(run.join("touched"), [i as u8]).unwrap();
        }
        // run-00 is the oldest by mtime and by name: plain pruning drops it.
        prune_keeping(Some("run-00"));
        assert!(root.join("run-00").is_dir(), "the active run was pruned");
        let left = fs::read_dir(&root).unwrap().flatten().count();
        assert_eq!(left, MAX_RUNS, "the kept run still counts toward the cap");
        assert!(
            !root.join("run-01").exists(),
            "the next oldest goes instead"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn format_steps_lists_files() {
        let (base, ws, _guard) = scratch("fmt");
        let path = ws.join("a.txt");
        fs::write(&path, b"hi").unwrap();
        begin_step("conv-fmt").unwrap();
        before_write(&path).unwrap();
        let text = format_steps("conv-fmt");
        assert!(text.contains("step 1"), "{text}");
        assert!(text.contains("a.txt"), "{text}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn before_shell_snapshots_mutated_files_and_rewinds_them() {
        let (base, ws, _guard) = scratch("shell");
        let path = ws.join("notes.txt");
        fs::write(&path, b"original content").unwrap();
        let step = begin_step("conv-shell").unwrap();

        // Read-only command does not snapshot.
        assert!(reads_only("git status"));
        assert_eq!(before_shell(&ws, "cat notes.txt"), 0);

        // Mutating shell command snapshots referenced workspace file.
        assert!(!reads_only("rm -f notes.txt"));
        assert_eq!(before_shell(&ws, "rm -f notes.txt"), 1);

        // Simulate shell mutation (deletion) and rewind.
        fs::remove_file(&path).unwrap();
        assert!(!path.exists());
        let restored = restore_step("conv-shell", step).unwrap();
        assert!(restored.contains("1 file"), "{restored}");
        assert_eq!(fs::read(&path).unwrap(), b"original content");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn powershell_writers_and_any_case_get_a_snapshot() {
        assert!(!reads_only("Set-Content a.txt x"));
        assert!(!reads_only(
            "(Get-Content a.rs) -replace 'a','b' | Set-Content a.rs"
        ));
        assert!(!reads_only("Remove-Item -Recurse build"));
        assert!(!reads_only("RM -f notes.txt"));
        // Windows PowerShell 5.1's short names.
        assert!(!reads_only("del a.txt"));
        assert!(!reads_only("copy a b"));
        assert!(!reads_only("Clear-Content a.txt"));
        assert!(!reads_only("Tee-Object -FilePath a.txt"));
        assert!(reads_only("Get-Content a.txt"));
        assert!(reads_only("git status"));
        // Still as wide as before: an interpreter, or any `>`.
        assert!(!reads_only("python -m pytest"));
        assert!(!reads_only("cargo test 2>&1 | tail -5"));
    }

    #[test]
    fn only_a_command_that_clearly_writes_changes_files() {
        for cmd in [
            "echo v1 > a.txt",
            "cat a >> log.txt",
            "sed -i s/a/b/ a.rs",
            "sed -i.bak 's/a/b/' a.rs",
            "perl -pi -e 's/a/b/' a.rs",
            "ruby -i -pe 'sub(/a/, \"b\")' a.txt",
            "printf x | tee a.txt",
            "rm -f a.txt",
            "/bin/cp a b",
            "sudo rm -rf build",
            "FOO=1 timeout 10 touch a.txt",
            "find . -name '*.tmp' -delete",
            "find . -name '*.tmp' -exec rm {} \\;",
            "cargo test && git checkout -- a.rs",
            "git -C sub reset --hard",
            "Set-Content a.txt v1",
            "(Get-Content a.rs) -replace 'a','b' | Set-Content a.rs",
            "Get-ChildItem *.tmp | Remove-Item",
            "New-Item -ItemType File a.txt",
            "Rename-Item a.txt b.txt",
            // Subcommands that change the tree or the project's files.
            "git stash",
            "git stash pop",
            "git switch other",
            "git pull",
            "git merge x",
            "git rebase main",
            "git cherry-pick abc123",
            "git revert HEAD",
            "git am fix.patch",
            "cargo add serde",
            "cargo fmt",
            "cargo fix --allow-dirty",
            "npm install x",
            "pnpm add x",
            "yarn remove x",
            "pip install x",
            "mkdir d",
            "rustfmt src/a.rs",
            "prettier --write .",
            // A command after a shell keyword.
            "for f in src/*.rs; do sed -i 's/old/new/' \"$f\"; done",
            "if true; then rm a.txt; fi",
            "while read f; do rm \"$f\"; done",
            "if test -f a.txt; then echo ok; else touch a.txt; fi",
            // PowerShell 5.1's short names and the rest of its writers.
            "del src\\old.rs",
            "erase a.txt",
            "copy a.rs.bak a.rs",
            "move a b",
            "ren a b",
            "ri a.txt",
            "ni a.txt",
            "ac a.txt x",
            "Tee-Object -FilePath a.txt",
            "Clear-Content a.txt",
        ] {
            assert!(changes_files(cmd), "{cmd}");
            assert!(!reads_only(cmd), "{cmd}");
        }
        for cmd in [
            "cargo test 2>&1 | tail -5",
            "cargo build > /dev/null 2>&1",
            "npm test *> $null",
            "python -m pytest",
            "node test.js",
            "bash -c 'rm a.txt'",
            "sed -n 1,20p a.rs",
            "cat a.rs | sed -n p; grep -i main a.rs",
            "perl -I lib -e 'print 1'",
            "grep -rn \"rm\" src",
            "ls cp",
            "echo rm a.txt",
            "git log --oneline -- reset.rs",
            "git status",
            "find . -name '*.rs'",
            "# rm a.txt\necho ok",
            "cat <<EOF\nrm a.txt\nEOF\necho ok",
            "Get-Content a.txt",
            "git stash list",
            "git stash show -p",
            "cargo fmt --check",
            "cargo fmt -- --check",
            "rustfmt --check src/a.rs",
            "cargo build",
            "npm test",
            "pip list",
            "prettier --check .",
            "for f in src/*.rs; do cat \"$f\"; done",
            "if test -f a.txt; then echo yes; fi",
        ] {
            assert!(!changes_files(cmd), "{cmd}");
        }
    }

    #[test]
    fn a_shell_step_rewinds_the_whole_workspace_and_undoes_cleanly() {
        let (base, ws, _guard) = scratch("wsnap");
        fs::write(ws.join(".gitignore"), "build/\n").unwrap();
        fs::create_dir_all(ws.join("src")).unwrap();
        fs::create_dir_all(ws.join("build")).unwrap();
        fs::write(ws.join("src/lib.rs"), b"fn old() {}").unwrap();
        fs::write(ws.join("keep.txt"), b"keep me").unwrap();
        fs::write(ws.join("build/out.bin"), b"ignored output").unwrap();

        let step = begin_step("conv-ws").unwrap();
        // The command names no file: the snapshot doesn't guess from it.
        assert_eq!(before_shell(&ws, "python tool.py"), 3);
        // What the command did: changed one file, deleted one, made two
        // (one in a new folder), and rebuilt the ignored output.
        fs::write(ws.join("src/lib.rs"), b"fn new() {}").unwrap();
        fs::remove_file(ws.join("keep.txt")).unwrap();
        fs::write(ws.join("made.txt"), b"made").unwrap();
        fs::create_dir_all(ws.join("gen")).unwrap();
        fs::write(ws.join("gen/x.rs"), b"generated").unwrap();
        fs::write(ws.join("build/out.bin"), b"rebuilt").unwrap();

        let shown = format_steps("conv-ws");
        assert!(
            shown.contains("workspace before `python tool.py` (3 files)"),
            "{shown}"
        );
        let msg = restore_step("conv-ws", step).unwrap();
        assert!(
            msg.contains("2 file(s), 2 new file(s) moved aside"),
            "{msg}"
        );
        assert_eq!(fs::read(ws.join("src/lib.rs")).unwrap(), b"fn old() {}");
        assert_eq!(fs::read(ws.join("keep.txt")).unwrap(), b"keep me");
        assert!(!ws.join("made.txt").exists());
        assert!(!ws.join("gen/x.rs").exists());
        // Ignored folders are neither snapshotted nor touched.
        assert_eq!(fs::read(ws.join("build/out.bin")).unwrap(), b"rebuilt");

        // The restore's own undo step puts the command's result back.
        let undo = list_steps("conv-ws").last().unwrap().step;
        assert_ne!(undo, step);
        restore_step("conv-ws", undo).unwrap();
        assert_eq!(fs::read(ws.join("src/lib.rs")).unwrap(), b"fn new() {}");
        assert!(!ws.join("keep.txt").exists());
        assert_eq!(fs::read(ws.join("made.txt")).unwrap(), b"made");
        assert_eq!(fs::read(ws.join("gen/x.rs")).unwrap(), b"generated");
        let _ = fs::remove_dir_all(&base);
    }

    /// A workspace reached by another spelling (a link here, a short
    /// `RUNNER~1` name on Windows) still matches the snapshot's canonical root.
    #[cfg(unix)]
    #[test]
    fn an_edit_through_another_spelling_of_the_workspace_keeps_the_snapshot() {
        let (base, ws, _guard) = scratch("wlink");
        let link = base.join("ws-link");
        std::os::unix::fs::symlink(&ws, &link).unwrap();
        let path = link.join("a.txt");
        fs::write(&path, b"v1").unwrap();
        let step = begin_step("conv-link").unwrap();
        assert_eq!(before_shell(&link, "rm -f b.txt"), 1);
        fs::write(&path, b"v2").unwrap();
        before_write(&path).unwrap();
        let m = load_manifest(&step_dir("conv-link", step)).unwrap();
        assert!(m.files.is_empty(), "{:?}", m.files);
        restore_step("conv-link", step).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"v1");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_step_keeps_its_first_snapshot_and_its_earliest_bytes() {
        let (base, ws, _guard) = scratch("wfirst");
        let path = ws.join("a.txt");
        fs::write(&path, b"v1").unwrap();
        let step = begin_step("conv-first").unwrap();
        assert_eq!(before_shell(&ws, "rm -f b.txt"), 1);
        fs::write(&path, b"v2").unwrap();
        fs::write(ws.join("b.txt"), b"later").unwrap();
        // A second shell command and an edit in the same step keep v1.
        assert_eq!(before_shell(&ws, "rm -f a.txt"), 1);
        before_write(&path).unwrap();
        fs::write(&path, b"v3").unwrap();
        let m = load_manifest(&step_dir("conv-first", step)).unwrap();
        assert!(m.files.is_empty(), "{:?}", m.files);
        restore_step("conv-first", step).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"v1");
        assert!(!ws.join("b.txt").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unchanged_files_add_no_bytes_to_the_store() {
        let (base, ws, _guard) = scratch("wdedupe");
        fs::write(ws.join("a.txt"), b"same").unwrap();
        fs::write(ws.join("b.txt"), b"same").unwrap();
        let objects = conv_dir("conv-dedupe").join("objects");
        let count = || {
            fs::read_dir(&objects)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name() != "index.json")
                .count()
        };
        begin_step("conv-dedupe").unwrap();
        assert_eq!(before_shell(&ws, "make"), 2);
        assert_eq!(count(), 1);
        begin_step("conv-dedupe").unwrap();
        assert_eq!(before_shell(&ws, "make"), 2);
        assert_eq!(count(), 1);
        fs::write(ws.join("a.txt"), b"changed").unwrap();
        begin_step("conv-dedupe").unwrap();
        before_shell(&ws, "make");
        assert_eq!(count(), 2);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_big_file_is_left_out_and_left_alone() {
        let (base, ws, _guard) = scratch("wbig");
        let big = vec![b'x'; (SNAPSHOT_MAX_FILE_BYTES + 1) as usize];
        fs::write(ws.join("big.bin"), &big).unwrap();
        fs::write(ws.join("small.txt"), b"s").unwrap();
        let step = begin_step("conv-big").unwrap();
        assert_eq!(before_shell(&ws, "make"), 1);
        fs::write(ws.join("big.bin"), b"shrunk").unwrap();
        fs::write(ws.join("small.txt"), b"changed").unwrap();
        fs::write(ws.join("new-big.bin"), &big).unwrap();
        let listed = format_steps("conv-big");
        assert!(
            listed.contains(
                "(partial, not saved: 1 file(s) too big, private or unreadable to save: big.bin)"
            ),
            "{listed}"
        );
        assert_eq!(
            restore_step("conv-big", step).unwrap(),
            "Partly restored step 1 (1 file(s), 0 new file(s) moved aside). It is partial, so changes to these stay: 1 file(s) too big, private or unreadable to save: big.bin. Git-ignored files and links a command changed are not covered. 1 new file(s) too big to save were left in place. Undo with /rewind step 2 (that step is partial too)."
        );
        assert_eq!(fs::read(ws.join("small.txt")).unwrap(), b"s");
        // Not in the snapshot, so not moved aside as new either.
        assert_eq!(fs::read(ws.join("big.bin")).unwrap(), b"shrunk");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_a_plain_read_skips_the_snapshot() {
        for cmd in [
            "git status",
            "cat a.txt | grep x",
            "ls -la && git diff HEAD~1",
            "Get-Content a.txt",
            "rg foo src",
            "",
        ] {
            assert!(reads_only(cmd), "{cmd}");
        }
        for cmd in [
            "make",
            "cargo build",
            "npm run build",
            "./gen.sh",
            "cat a > b",
            "git checkout -- a.txt",
            "git -c diff.external=x diff",
            "git diff --output=patch.txt",
            "sort -o a.txt a.txt",
            "find . -delete",
            "ls && rm a",
        ] {
            assert!(!reads_only(cmd), "{cmd}");
        }
    }

    #[test]
    fn a_snapshot_never_walks_home_or_a_filesystem_root() {
        assert!(!snapshot_root_ok("/", "/home/v"));
        assert!(!snapshot_root_ok("/home/v", "/home/v"));
        assert!(!snapshot_root_ok("C:", "C:/Users/v"));
        assert!(!snapshot_root_ok("//?/C:/Users/V", "C:/Users/v"));
        assert!(!snapshot_root_ok("/home/v/.ssh", "/home/v"));
        assert!(!snapshot_root_ok("//?/C:/Users/V", "//?/C:/Users/v"));
        assert!(!snapshot_root_ok("//?/C:/Users/V/.ssh", "C:/Users/v"));
        assert!(snapshot_root_ok("/home/v/code/app", "/home/v"));
        assert!(snapshot_root_ok("//?/C:/Users/v/code", "C:/Users/v"));
    }

    #[test]
    fn sanitize_id_blocks_dot_traversal_and_save_manifest_is_atomic() {
        assert_eq!(sanitize_id(""), "_");
        assert_eq!(sanitize_id("."), "_");
        assert!(!sanitize_id("..").contains(".."));
        assert!(!sanitize_id("../etc/passwd").contains(".."));
        assert_eq!(sanitize_id("conv-1.2_ok"), "conv-1.2_ok");

        let (base, _ws, _guard) = scratch("manifest-atomic");
        let step_dir = base.join("step1");
        fs::create_dir_all(&step_dir).unwrap();
        let m = Manifest {
            step: 1,
            created_at: 0,
            files: Vec::new(),
            snapshot: None,
            unsaved: Vec::new(),
        };
        save_manifest(&step_dir, &m).unwrap();
        assert!(manifest_path(&step_dir).is_file());
        assert!(load_manifest(&step_dir).is_some());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn restore_snapshot_refuses_file_and_parent_symlinks() {
        let (base, ws, _guard) = scratch("snap-sym");
        let outside = base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim.txt");
        fs::write(&victim, b"untouched").unwrap();

        let sub = ws.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("a.txt");
        fs::write(&file, b"snap-bytes").unwrap();

        let step = begin_step("conv-snap-sym").unwrap();
        assert_eq!(before_shell(&ws, "rm -f sub/a.txt"), 1);

        // 1. Leaf symlink at restored path is refused
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&victim, &file).unwrap();
        let err = restore_step("conv-snap-sym", step).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");

        // 2. Parent directory swapped for symlink is refused
        fs::remove_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        let err = restore_step("conv-snap-sym", step).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert!(!outside.join("a.txt").exists());
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn restore_step_refuses_symlinks_and_moves_created_symlink_aside_safely() {
        let (base, ws, _guard) = scratch("step-sym");
        let outside = base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim.txt");
        fs::write(&victim, b"untouched").unwrap();

        // 1. EntryKind::Content leaf symlink refused
        let file = ws.join("note.txt");
        fs::write(&file, b"orig").unwrap();
        let s1 = begin_step("conv-step-leaf").unwrap();
        before_write(&file).unwrap();
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&victim, &file).unwrap();
        assert!(restore_step("conv-step-leaf", s1).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");
        fs::remove_file(&file).unwrap();

        // 2. EntryKind::Content parent symlink refused
        let sub = ws.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let sub_file = sub.join("x.txt");
        fs::write(&sub_file, b"orig-sub").unwrap();
        let s2 = begin_step("conv-step-parent").unwrap();
        before_write(&sub_file).unwrap();
        fs::remove_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        assert!(restore_step("conv-step-parent", s2).is_err());
        assert!(!outside.join("x.txt").exists());
        fs::remove_file(&sub).unwrap();

        // 3. EntryKind::Created under symlinked parent is refused and leaves outside file intact
        let created_sub = sub.join("created.txt");
        let s3 = begin_step("conv-step-created-parent").unwrap();
        before_write(&created_sub).unwrap();
        let outside_created = outside.join("created.txt");
        fs::write(&outside_created, b"keep-outside").unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        assert!(restore_step("conv-step-created-parent", s3).is_err());
        assert_eq!(fs::read(&outside_created).unwrap(), b"keep-outside");
        fs::remove_file(&sub).unwrap();

        // 4. EntryKind::Created leaf symlink is moved aside without touching its target
        let created_link = ws.join("new-link");
        let s4 = begin_step("conv-step-created-link").unwrap();
        before_write(&created_link).unwrap();
        std::os::unix::fs::symlink(&victim, &created_link).unwrap();
        let msg = restore_step("conv-step-created-link", s4).unwrap();
        assert!(msg.contains("1 new file(s) moved aside"), "{msg}");
        assert!(fs::symlink_metadata(&created_link).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");

        // 5. An entry outside manifest.snapshot.root is checked like one in a
        // step with no snapshot: a symlinked parent is refused.
        fs::write(ws.join("seed.txt"), b"s").unwrap();
        let s5 = begin_step("conv-step-outside-root").unwrap();
        assert_eq!(before_shell(&ws, "rm -f seed.txt"), 1);
        let dir5 = step_dir("conv-step-outside-root", s5);
        let mut m5 = load_manifest(&dir5).unwrap();
        let away = base.join("away");
        std::os::unix::fs::symlink(&outside, &away).unwrap();
        m5.files.push(FileEntry {
            path: path_key(&away.join(victim.file_name().unwrap())),
            kind: EntryKind::Created,
            blob: None,
        });
        save_manifest(&dir5, &m5).unwrap();
        let err = restore_step("conv-step-outside-root", s5).unwrap_err();
        assert!(err.contains("through symlink"), "{err}");
        assert_eq!(fs::read(&victim).unwrap(), b"untouched");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_rejects_traversal_in_snapshot_and_step_manifest() {
        let (base, ws, _guard) = scratch("trav");
        let root_key = path_key(&ws);
        let conv = "conv-trav";
        let objects = conv_dir(conv).join("objects");
        fs::create_dir_all(&objects).unwrap();
        let good_obj = "0123456789abcdef";
        fs::write(objects.join(good_obj), b"ok").unwrap();

        let make_step = |step: u64, m: &Manifest| {
            let dir = step_dir(conv, step);
            fs::create_dir_all(dir.join("blobs")).unwrap();
            save_manifest(&dir, m).unwrap();
        };

        // f.path traversal and absolute path
        for (idx, bad_path) in ["../escape.txt", "/etc/passwd"].into_iter().enumerate() {
            let step = (idx + 1) as u64;
            make_step(
                step,
                &Manifest {
                    step,
                    created_at: 0,
                    files: Vec::new(),
                    snapshot: Some(Snapshot {
                        root: root_key.clone(),
                        command: "cmd".into(),
                        files: vec![SnapFile {
                            path: bad_path.into(),
                            object: good_obj.into(),
                        }],
                        left_out: Vec::new(),
                        edits_before: 0,
                        complete: false,
                    }),
                    unsaved: Vec::new(),
                },
            );
            assert!(
                restore_step(conv, step).is_err(),
                "f.path={bad_path} must fail"
            );
        }

        // f.object traversal
        make_step(
            3,
            &Manifest {
                step: 3,
                created_at: 0,
                files: Vec::new(),
                snapshot: Some(Snapshot {
                    root: root_key.clone(),
                    command: "cmd".into(),
                    files: vec![SnapFile {
                        path: "ok.txt".into(),
                        object: "../secret".into(),
                    }],
                    left_out: Vec::new(),
                    edits_before: 0,
                    complete: false,
                }),
                unsaved: Vec::new(),
            },
        );
        assert!(
            restore_step(conv, 3).is_err(),
            "f.object traversal must fail"
        );

        // entry.blob traversal
        make_step(
            4,
            &Manifest {
                step: 4,
                created_at: 0,
                files: vec![FileEntry {
                    path: path_key(&ws.join("a.txt")),
                    kind: EntryKind::Content,
                    blob: Some("../secret".into()),
                }],
                snapshot: None,
                unsaved: Vec::new(),
            },
        );
        assert!(
            restore_step(conv, 4).is_err(),
            "entry.blob traversal must fail"
        );

        // entry.path with ..
        make_step(
            5,
            &Manifest {
                step: 5,
                created_at: 0,
                files: vec![FileEntry {
                    path: format!("{root_key}/../outside.txt"),
                    kind: EntryKind::Created,
                    blob: None,
                }],
                snapshot: None,
                unsaved: Vec::new(),
            },
        );
        assert!(restore_step(conv, 5).is_err(), "entry.path .. must fail");

        let _ = fs::remove_dir_all(&base);
    }

    /// Only a copy from before the command holds the file as the step found it.
    #[test]
    fn an_edit_covers_a_left_out_file_only_when_it_came_before_the_command() {
        let (base, ws, _guard) = scratch("big-edit");
        let ws = ws.canonicalize().unwrap();
        let file = ws.join("big.bin");
        let big = vec![b'x'; (SNAPSHOT_MAX_FILE_BYTES + 1) as usize];
        fs::write(&file, &big).unwrap();

        begin_step("conv-after").unwrap();
        before_shell(&ws, "make");
        before_write(&file).unwrap();
        let partial = list_steps("conv-after")[0].partial.clone();
        assert!(partial.is_some_and(|gaps| gaps.contains("big.bin")));

        let step = begin_step("conv-before").unwrap();
        before_write(&file).unwrap();
        before_shell(&ws, "make");
        assert_eq!(list_steps("conv-before")[0].partial, None);
        fs::write(&file, b"cut").unwrap();
        let msg = restore_step("conv-before", step).unwrap();
        assert!(msg.starts_with("Restored step 1 (1 file(s)"), "{msg}");
        assert_eq!(fs::read(&file).unwrap(), big);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_shell_command_with_no_snapshot_makes_the_step_partial() {
        let (base, ws, _guard) = scratch("no-snap");
        let file = ws.join("a.txt");
        fs::write(&file, b"one").unwrap();
        let step = begin_step("conv-ns").unwrap();
        before_write(&file).unwrap();
        fs::write(&file, b"two").unwrap();
        // A filesystem root is never walked.
        let root = ws.ancestors().last().unwrap();
        assert_eq!(before_shell(root, "make"), 0);
        let msg = restore_step("conv-ns", step).unwrap();
        assert!(
            msg.starts_with("Partly restored step 1 (1 file(s), 0 new file(s) moved aside). It is partial, so changes to these stay: a shell command's changes"),
            "{msg}"
        );
        assert_eq!(fs::read(&file).unwrap(), b"one");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn an_unreadable_manifest_is_an_error_and_keeps_its_copies() {
        let (base, ws, _guard) = scratch("bad-manifest");
        let file = ws.join("a.txt");
        fs::write(&file, b"one").unwrap();
        let step = begin_step("conv-bm").unwrap();
        let manifest = manifest_path(&step_dir("conv-bm", step));
        fs::write(&manifest, b"{cut").unwrap();
        let err = before_write(&file).unwrap_err();
        assert!(
            err.starts_with(
                "could not save an undo copy, so nothing was changed: unreadable manifest"
            ),
            "{err}"
        );
        assert_eq!(fs::read(&manifest).unwrap(), b"{cut");
        let _ = fs::remove_dir_all(&base);
    }

    /// The file outgrew the snapshot cap, so only a copy of its own can bring
    /// the current bytes back.
    #[test]
    fn a_file_that_outgrew_the_cap_survives_a_restore_and_its_undo() {
        let (base, ws, _guard) = scratch("grown");
        let file = ws.join("data.log");
        fs::write(&file, b"short").unwrap();
        let step = begin_step("conv-gr").unwrap();
        before_shell(&ws, "make");
        let grown = vec![b'y'; (SNAPSHOT_MAX_FILE_BYTES + 1) as usize];
        fs::write(&file, &grown).unwrap();
        let msg = restore_step("conv-gr", step).unwrap();
        assert!(msg.ends_with("Undo with /rewind step 2."), "{msg}");
        assert_eq!(fs::read(&file).unwrap(), b"short");
        restore_step("conv-gr", 2).unwrap();
        assert!(fs::read(&file).unwrap() == grown, "the grown file is lost");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_file_the_command_made_stays_gone_even_when_an_edit_copied_it() {
        let (base, ws, _guard) = scratch("made");
        fs::write(ws.join("a.txt"), b"a").unwrap();
        let step = begin_step("conv-mk").unwrap();
        before_shell(&ws, "make");
        let made = ws.join("gen.txt");
        fs::write(&made, b"made").unwrap();
        before_write(&made).unwrap();
        fs::write(&made, b"edited").unwrap();
        let msg = restore_step("conv-mk", step).unwrap();
        assert!(
            msg.contains("(0 file(s), 1 new file(s) moved aside)"),
            "{msg}"
        );
        assert!(!made.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_damaged_object_stops_the_restore_before_any_change() {
        let (base, ws, _guard) = scratch("damaged");
        for name in ["a.txt", "b.txt"] {
            fs::write(ws.join(name), name).unwrap();
        }
        let step = begin_step("conv-dm").unwrap();
        before_shell(&ws, "make");
        let object = conv_dir("conv-dm").join("objects").join(sha_hex(b"b.txt"));
        fs::write(&object, b"").unwrap();
        for name in ["a.txt", "b.txt"] {
            fs::write(ws.join(name), b"now").unwrap();
        }
        assert_eq!(
            restore_step("conv-dm", step).unwrap_err(),
            "The saved copy of b.txt is damaged, so nothing was restored"
        );
        for name in ["a.txt", "b.txt"] {
            assert_eq!(fs::read(ws.join(name)).unwrap(), b"now", "{name}");
        }
        // The next snapshot of the same bytes stores them again.
        fs::write(ws.join("b.txt"), "b.txt").unwrap();
        begin_step("conv-dm").unwrap();
        before_shell(&ws, "make");
        assert_eq!(fs::read(&object).unwrap(), b"b.txt");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_step_that_saved_nothing_is_listed_and_says_why() {
        let (base, ws, _guard) = scratch("nothing");
        begin_step("conv-no").unwrap();
        before_shell(ws.ancestors().last().unwrap(), "make");
        let gap = "a shell command's changes, in a folder that can't be saved whole";
        let listed = format_steps("conv-no");
        assert!(
            listed.ends_with(&format!("step 1: (no files) (partial, not saved: {gap})")),
            "{listed}"
        );
        assert_eq!(
            restore_step("conv-no", 1).unwrap_err(),
            format!("Step 1 can't be undone. Not saved: {gap}")
        );
        let _ = fs::remove_dir_all(&base);
    }

    /// A manifest from before `unsaved` and `edits_before` still restores.
    #[test]
    fn an_older_manifest_still_loads() {
        let old = r#"{"step":3,"createdAt":1,"files":[],"snapshot":{"root":"/w","command":"make","files":[],"leftOut":["big.bin"],"complete":true}}"#;
        let m: Manifest = serde_json::from_str(old).unwrap();
        assert_eq!(m.unsaved, []);
        assert_eq!(
            m.gaps().unwrap(),
            "1 file(s) too big, private or unreadable to save: big.bin"
        );
    }

    /// A rename gives the path a new inode, an in-place write keeps it.
    #[cfg(unix)]
    #[test]
    fn a_restore_replaces_files_by_rename() {
        use std::os::unix::fs::MetadataExt;
        let (base, ws, _guard) = scratch("rename");
        let (edited, shelled) = (ws.join("e.txt"), ws.join("s.txt"));
        fs::write(&edited, b"one").unwrap();
        fs::write(&shelled, b"one").unwrap();
        let step = begin_step("conv-rn").unwrap();
        before_write(&edited).unwrap();
        fs::write(&edited, b"two").unwrap();
        before_shell(&ws, "make");
        fs::write(&shelled, b"two").unwrap();
        let ino = |p: &Path| fs::metadata(p).unwrap().ino();
        let before = (ino(&edited), ino(&shelled));
        restore_step("conv-rn", step).unwrap();
        assert_eq!(fs::read(&edited).unwrap(), b"one");
        assert_eq!(fs::read(&shelled).unwrap(), b"one");
        assert_ne!(ino(&edited), before.0);
        assert_ne!(ino(&shelled), before.1);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checkpoint_dedupes_paths_canonically_within_a_step() {
        let (base, ws, _guard) = scratch("canon-dedupe");
        fs::create_dir_all(ws.join("sub")).unwrap();
        let file = ws.join("a.txt");
        let dotted = ws.join("sub").join("..").join("a.txt");
        fs::write(&file, b"original").unwrap();

        let step = begin_step("conv-canon").unwrap();
        before_write(&file).unwrap();
        fs::write(&file, b"after-first").unwrap();
        before_write(&dotted).unwrap();
        fs::write(&file, b"after-second").unwrap();

        let manifest = load_manifest(&step_dir("conv-canon", step)).unwrap();
        assert_eq!(manifest.files.len(), 1, "{:?}", manifest.files);

        restore_step("conv-canon", step).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"original");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checkpoint_changes_diff_keep_and_undo_work_without_git() {
        let (base, ws, _guard) = scratch("nogit-changes");
        let conv = "conv-nogit";
        let existing = ws.join("src").join("app.txt");
        let created = ws.join("notes.txt");
        fs::create_dir_all(existing.parent().unwrap()).unwrap();
        fs::write(&existing, "line 1\nline 2\nline 3\n").unwrap();

        // Mark turn start before edits (simulating Chat turn start without git).
        checkpoint_mark_turn(conv).unwrap();

        let step = begin_step(conv).unwrap();
        before_write(&existing).unwrap();
        fs::write(&existing, "line 1\nline TWO\nline 3\n").unwrap();
        before_write(&created).unwrap();
        fs::write(&created, "brand new\n").unwrap();
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        let changes = checkpoint_changes(conv, &ws);
        assert_eq!(
            changes,
            vec![
                CheckpointChangedFile {
                    path: "notes.txt".into(),
                    status: "added".into(),
                    step,
                },
                CheckpointChangedFile {
                    path: "src/app.txt".into(),
                    status: "modified".into(),
                    step,
                },
            ]
        );

        let steps_map = latest_step_for_files(conv, &ws);
        assert_eq!(steps_map.get("src/app.txt"), Some(&step));
        assert_eq!(steps_map.get("notes.txt"), Some(&step));

        // Unified diff renders cleanly without git.
        let (diff, cut) = checkpoint_diff(conv, &ws, "src/app.txt").unwrap();
        assert!(!cut);
        assert!(diff.contains("--- a/src/app.txt"), "{diff}");
        assert!(diff.contains("+++ b/src/app.txt"), "{diff}");
        assert!(diff.contains("-line 2"), "{diff}");
        assert!(diff.contains("+line TWO"), "{diff}");

        // Keep hides one file while leaving the other.
        checkpoint_keep_file(conv, &ws, "notes.txt").unwrap();
        let after_keep = checkpoint_changes(conv, &ws);
        assert_eq!(after_keep.len(), 1);
        assert_eq!(after_keep[0].path, "src/app.txt");

        // Undo restores the modified file and records a reversible /rewind step.
        let undo_step = checkpoint_undo_file(conv, &ws, "src/app.txt").unwrap();
        assert!(undo_step > step);
        assert_eq!(
            fs::read_to_string(&existing).unwrap(),
            "line 1\nline 2\nline 3\n"
        );
        assert!(checkpoint_changes(conv, &ws).is_empty());

        // Re-edit both and test undo_all removes created file and restores modified file.
        checkpoint_mark_turn(conv).unwrap();
        let step2 = begin_step(conv).unwrap();
        before_write(&existing).unwrap();
        fs::write(&existing, "changed again\n").unwrap();
        let extra = ws.join("extra.txt");
        before_write(&extra).unwrap();
        fs::write(&extra, "temp\n").unwrap();
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        assert_eq!(checkpoint_changes(conv, &ws).len(), 2);
        let (left, all_undo) = checkpoint_undo_all(conv, &ws).unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert!(all_undo.is_some_and(|u| u > step2));
        assert_eq!(
            fs::read_to_string(&existing).unwrap(),
            "line 1\nline 2\nline 3\n"
        );
        assert!(!extra.exists());
        assert!(checkpoint_changes(conv, &ws).is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checkpoint_keep_saves_accepted_contents_as_new_baseline() {
        let (base, ws, _guard) = scratch("nogit-keep-baseline");
        let conv = "conv-keep-base";
        let existing = ws.join("app.txt");
        let created = ws.join("fresh.txt");
        fs::write(&existing, "A\n").unwrap();

        checkpoint_mark_turn(conv).unwrap();
        let _step = begin_step(conv).unwrap();
        before_write(&existing).unwrap();
        fs::write(&existing, "B\n").unwrap();
        before_write(&created).unwrap();
        fs::write(&created, "created-v1\n").unwrap();
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        // Keep both B and the newly created file.
        checkpoint_keep_file(conv, &ws, "app.txt").unwrap();
        checkpoint_keep_file(conv, &ws, "fresh.txt").unwrap();
        assert!(checkpoint_changes(conv, &ws).is_empty());

        // Edit both further before another turn (B -> C and created-v1 -> created-v2).
        fs::write(&existing, "C\n").unwrap();
        fs::write(&created, "created-v2\n").unwrap();

        let changes = checkpoint_changes(conv, &ws);
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert!(
            changes.iter().all(|c| c.status == "modified"),
            "{changes:?}"
        );

        // Diff for app.txt must be B -> C (not A -> C).
        let (diff, _) = checkpoint_diff(conv, &ws, "app.txt").unwrap();
        assert!(diff.contains("-B"), "{diff}");
        assert!(diff.contains("+C"), "{diff}");
        assert!(!diff.contains("-A"), "{diff}");

        // Undo must restore B (not A) and restore created-v1 (not delete fresh.txt).
        checkpoint_undo_file(conv, &ws, "app.txt").unwrap();
        checkpoint_undo_file(conv, &ws, "fresh.txt").unwrap();
        assert_eq!(fs::read_to_string(&existing).unwrap(), "B\n");
        assert_eq!(fs::read_to_string(&created).unwrap(), "created-v1\n");
        assert!(checkpoint_changes(conv, &ws).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checkpoint_changes_detects_and_undoes_files_created_after_shell_snapshot() {
        let (base, ws, _guard) = scratch("nogit-shell-created");
        let conv = "conv-shell-created";
        fs::write(ws.join("existing.txt"), "orig\n").unwrap();

        checkpoint_mark_turn(conv).unwrap();
        let step = begin_step(conv).unwrap();
        let count = before_shell(&ws, "touch generated.txt");
        assert_eq!(count, 1);
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        // Simulate shell command creating a new file without calling before_write.
        let generated = ws.join("generated.txt");
        fs::write(&generated, "made by shell\n").unwrap();

        let changes = checkpoint_changes(conv, &ws);
        assert_eq!(
            changes,
            vec![CheckpointChangedFile {
                path: "generated.txt".into(),
                status: "added".into(),
                step,
            }]
        );
        let (diff, _) = checkpoint_diff(conv, &ws, "generated.txt").unwrap();
        assert!(diff.contains("--- /dev/null"), "{diff}");
        assert!(diff.contains("+made by shell"), "{diff}");

        let (left, undo) = checkpoint_undo_all(conv, &ws).unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert!(undo.is_some());
        assert!(
            !generated.exists(),
            "undo_all must remove shell-created file"
        );
        assert!(checkpoint_changes(conv, &ws).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checkpoint_keep_is_scoped_to_its_workspace() {
        let (base, ws_a, _guard) = scratch("nogit-keep-scope");
        let ws_b = base.join("ws-b");
        fs::create_dir_all(&ws_b).unwrap();
        let conv = "conv-keep-scope";

        let file_a = ws_a.join("app.txt");
        let file_b = ws_b.join("app.txt");
        fs::write(&file_a, "A-before\n").unwrap();
        fs::write(&file_b, "B-untouched\n").unwrap();

        checkpoint_mark_turn(conv).unwrap();
        let _step = begin_step(conv).unwrap();
        before_write(&file_a).unwrap();
        fs::write(&file_a, "A-after\n").unwrap();
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        // Keep app.txt in workspace A.
        checkpoint_keep_file(conv, &ws_a, "app.txt").unwrap();
        assert!(checkpoint_changes(conv, &ws_a).is_empty());

        // Switching to workspace B must not inherit workspace A's kept baseline for app.txt.
        assert!(
            checkpoint_changes(conv, &ws_b).is_empty(),
            "workspace B must not show spurious changes from workspace A's kept file"
        );

        // Editing workspace A's app.txt still diffs against A-after (kept baseline intact).
        fs::write(&file_a, "A-later\n").unwrap();
        let (diff, _) = checkpoint_diff(conv, &ws_a, "app.txt").unwrap();
        assert!(diff.contains("-A-after"), "{diff}");
        assert!(diff.contains("+A-later"), "{diff}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn checkpoint_preserves_content_baseline_for_gitignored_files_after_snapshot() {
        let (base, ws, _guard) = scratch("nogit-ignored-after-snap");
        let conv = "conv-ignored-snap";
        fs::write(ws.join(".gitignore"), "*.log\nignored_dir/\n").unwrap();
        fs::write(ws.join("tracked.txt"), "tracked\n").unwrap();
        let root_log = ws.join("app.log");
        fs::write(&root_log, "orig-log\n").unwrap();
        let nested_dir = ws.join("ignored_dir");
        fs::create_dir_all(&nested_dir).unwrap();
        let nested_file = nested_dir.join("data.txt");
        fs::write(&nested_file, "orig-nested\n").unwrap();

        checkpoint_mark_turn(conv).unwrap();
        let _snap_step = begin_step(conv).unwrap();
        let count = before_shell(&ws, "echo hi > out.tmp");
        assert!(count >= 2);
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        // Edit both existing .gitignored files in a later step of the same turn.
        let edit_step = begin_step(conv).unwrap();
        before_write(&root_log).unwrap();
        fs::write(&root_log, "edited-log\n").unwrap();
        before_write(&nested_file).unwrap();
        fs::write(&nested_file, "edited-nested\n").unwrap();
        ACTIVE.with(|slot| *slot.borrow_mut() = None);

        let changes = checkpoint_changes(conv, &ws);
        assert_eq!(
            changes,
            vec![
                CheckpointChangedFile {
                    path: "app.log".into(),
                    status: "modified".into(),
                    step: edit_step,
                },
                CheckpointChangedFile {
                    path: "ignored_dir/data.txt".into(),
                    status: "modified".into(),
                    step: edit_step,
                },
            ]
        );

        let (diff, _) = checkpoint_diff(conv, &ws, "app.log").unwrap();
        assert!(diff.contains("--- a/app.log"), "{diff}");
        assert!(diff.contains("-orig-log"), "{diff}");
        assert!(diff.contains("+edited-log"), "{diff}");

        // checkpoint_undo_file must restore app.log (never delete it).
        checkpoint_undo_file(conv, &ws, "app.log").unwrap();
        assert_eq!(fs::read_to_string(&root_log).unwrap(), "orig-log\n");

        // checkpoint_undo_all must restore ignored_dir/data.txt (never delete it).
        let (left, undo) = checkpoint_undo_all(conv, &ws).unwrap();
        assert!(left.is_empty(), "{left:?}");
        assert!(undo.is_some());
        assert_eq!(fs::read_to_string(&nested_file).unwrap(), "orig-nested\n");
        assert!(checkpoint_changes(conv, &ws).is_empty());

        let _ = fs::remove_dir_all(&base);
    }
}
