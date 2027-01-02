//! What counts as a change and as a check in a project chat. Checks the app
//! ran itself and a helper's passed acceptance checks count like the model's
//! own. Git bookkeeping, `chmod` and writes to log or scratch files are no
//! change to check. Source files a shell command changed go to automatic
//! verification.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use super::{command_kind, commands, program, Command, Fresh, Kind, Needs, Step};
use crate::lru_map::LruMap;

/// Helpers whose work order runs a command check once they finish.
static ORDERED: Mutex<LruMap<bool>> = Mutex::new(LruMap::new(super::BRIEFS_CAP));

/// Whether the credit rules apply in `session`: a turn that ends on
/// evidence, or a helper working for one.
pub(crate) fn applies(session: &str) -> bool {
    let mut id = session;
    loop {
        if super::code_done::on_evidence(id) {
            return true;
        }
        match id.rsplit_once('/') {
            Some((parent, _)) => id = parent,
            None => return false,
        }
    }
}

/// Marks `helper` as one whose changes an acceptance command checks after
/// its run, so its run owes no check of its own.
pub(crate) fn expect_acceptance(helper: &str, on: bool) {
    let mut set = ORDERED.lock().unwrap_or_else(|e| e.into_inner());
    if on && applies(helper) {
        set.insert(helper, true);
    } else {
        set.remove(helper);
    }
}

/// Whether an acceptance command will check `helper`'s changes.
pub(crate) fn acceptance_follows(helper: &str) -> bool {
    ORDERED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(helper)
        .copied()
        .unwrap_or(false)
}

impl Fresh {
    /// Whether this run follows the credit rules.
    pub(crate) fn credits(&self) -> bool {
        self.credits
    }

    /// A check the app or a helper's work order ran passed.
    pub(crate) fn credit_check(&mut self) {
        self.unchecked
            .retain(|(what, n)| !n.checked_by(what, &Step::Run));
    }

    /// A helper's acceptance check passed for `writes`.
    pub(crate) fn credit_writes(&mut self, writes: &[String]) {
        self.unchecked
            .retain(|(what, _)| !writes.iter().any(|w| covers(w, what)));
    }

    /// Shell command `cmd` changed the source files `paths`.
    pub(crate) fn note_shell_edits(&mut self, cmd: &str, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let what = super::short(cmd.trim());
        self.unchecked.retain(|(w, _)| *w != what);
        let steps = super::shell_steps_in(cmd.trim(), true, None);
        // `sed -i … && cargo test` checked its own edit.
        let checked = steps
            .iter()
            .rposition(|s| matches!(s, Step::Change { .. }))
            .is_some_and(|at| steps[at..].contains(&Step::Run));
        if checked {
            return;
        }
        for path in paths {
            if !self
                .unchecked
                .iter()
                .any(|(w, _)| super::same_path(w, path))
            {
                self.unchecked.push((path.clone(), Needs::Run));
            }
        }
    }
}

fn norm(path: &str) -> String {
    let p = path.trim().replace('\\', "/");
    p.strip_prefix("./").unwrap_or(&p).to_string()
}

fn covers(target: &str, path: &str) -> bool {
    let (target, path) = (norm(target), norm(path));
    let target = target.trim_end_matches('/');
    !target.is_empty()
        && (super::same_path(target, &path) || path.starts_with(&format!("{target}/")))
}

/// Commands that record or move between work already done, or only change
/// permissions.
pub(super) fn bookkeeping(cmd: &Command, text: &str) -> bool {
    match cmd.program.as_str() {
        "chmod" => !text
            .split_whitespace()
            .any(|w| super::system_path(w.trim_matches(['"', '\'']))),
        "git" => match git_sub(text).as_deref() {
            Some("add" | "commit" | "switch" | "tag" | "branch" | "fetch" | "config") => true,
            Some("checkout") => text
                .split_whitespace()
                .any(|w| matches!(w, "-b" | "-B" | "--orphan")),
            _ => false,
        },
        _ => false,
    }
}

/// The subcommand of a git call, past `-C dir` and `-c key=value`.
fn git_sub(text: &str) -> Option<String> {
    let mut words = text
        .split_whitespace()
        .skip_while(|w| program(w) != "git")
        .skip(1);
    while let Some(w) = words.next() {
        if matches!(w, "-C" | "-c") {
            words.next();
        } else if !w.starts_with('-') {
            return Some(w.to_ascii_lowercase());
        }
    }
    None
}

/// A log or scratch file. `workspace` keeps a project that itself sits in
/// the temp folder from counting as scratch.
pub(super) fn scratch(path: &str, workspace: Option<&Path>) -> bool {
    let p = norm(path.trim_matches(['"', '\''])).to_lowercase();
    let name = p.rsplit('/').next().unwrap_or("");
    if [".log", ".tmp", ".temp", ".swp"]
        .iter()
        .any(|e| name.ends_with(e))
        || name.ends_with('~')
    {
        return true;
    }
    if [
        "$tmpdir/",
        "${tmpdir}/",
        "$temp/",
        "$env:temp/",
        "$env:tmp/",
        "%temp%/",
        "%tmp%/",
    ]
    .iter()
    .any(|v| p.starts_with(v))
    {
        return true;
    }
    let absolute = p.starts_with('/') || p.as_bytes().get(1) == Some(&b':');
    if !absolute {
        return p
            .split('/')
            .rev()
            .skip(1)
            .any(|d| matches!(d, "tmp" | ".tmp" | "temp" | ".temp"));
    }
    let Some(ws) = workspace else {
        return false;
    };
    let ws = norm(&ws.to_string_lossy()).to_lowercase();
    let under = |dir: &str| {
        let dir = dir.trim_end_matches('/');
        !dir.is_empty() && p.starts_with(&format!("{dir}/"))
    };
    if under(&ws) {
        return false;
    }
    let temp = norm(&std::env::temp_dir().to_string_lossy()).to_lowercase();
    [
        "/tmp",
        "/var/tmp",
        "/private/tmp",
        "/private/var/folders",
        &temp,
    ]
    .iter()
    .any(|d| under(d))
        || p.contains("/appdata/local/temp/")
}

/// Whether every file a writing command names is scratch.
pub(super) fn writes_scratch(cmd: &Command, text: &str, workspace: Option<&Path>) -> bool {
    let args: Vec<&str> = text
        .split_whitespace()
        .skip_while(|w| program(w) != cmd.program)
        .skip(1)
        .filter(|w| !w.starts_with('-'))
        .collect();
    match cmd.program.as_str() {
        "tee" | "touch" | "rm" | "out-file" | "remove-item" | "set-content" | "add-content" => {
            !args.is_empty() && args.iter().all(|a| scratch(a, workspace))
        }
        "cp" | "mv" | "copy-item" | "move-item" => {
            args.len() >= 2 && args.last().is_some_and(|a| scratch(a, workspace))
        }
        "mkdir" | "new-item" => {
            !args.is_empty()
                && args
                    .iter()
                    .all(|a| scratch(&format!("{}/x", a.trim_end_matches('/')), workspace))
        }
        _ => false,
    }
}

/// Workspaces of chats that follow these rules, for [`scratch`].
static ROOTS: Mutex<LruMap<PathBuf>> = Mutex::new(LruMap::new(super::BRIEFS_CAP));

pub(super) fn root_of(session: &str) -> Option<PathBuf> {
    ROOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session)
        .cloned()
}

/// The command of a shell call that may edit source files.
fn may_edit(args: &str) -> Option<String> {
    let v: Value = serde_json::from_str(args).ok()?;
    let cmd = v.get("command")?.as_str()?.trim().to_string();
    let code = crate::shell_redirect::code(&cmd);
    let redirects = crate::shell_redirect::redirects(&cmd)
        .into_iter()
        .filter_map(|r| r.file)
        .any(|f| crate::edit_verify::is_code_path(&f) || f.contains('$'));
    let edits = commands(&code).into_iter().any(|(at, _)| {
        let text = &cmd[at.clone()];
        let c = command_kind(text, &code[at]);
        match c.kind {
            Kind::Change => {
                !bookkeeping(&c, text)
                    && !matches!(c.program.as_str(), "mkdir" | "touch" | "kill" | "pkill")
                    && (c.program != "git"
                        || matches!(
                            git_sub(text).as_deref(),
                            Some("apply" | "restore" | "rm" | "mv")
                        ))
            }
            Kind::Exec => {
                !matches!(c.program.as_str(), "go" | "cargo" | "npm" | "node" | "git")
                    || c.sub.as_deref() == Some("generate")
                    || c.program == "node"
            }
            _ => {
                c.program == "git"
                    && matches!(
                        git_sub(text).as_deref(),
                        Some("apply" | "restore" | "checkout")
                    )
                    && !bookkeeping(&c, text)
            }
        }
    });
    (redirects || edits).then_some(cmd)
}

const MAX_FILES: usize = 20_000;
const MAX_EDITS: usize = 50;

type Stamp = (u64, Option<SystemTime>);

/// The source files of a workspace before a shell command.
pub(crate) struct Tree {
    root: PathBuf,
    pub(crate) cmd: String,
    files: BTreeMap<String, Stamp>,
    head: Option<String>,
}

impl Tree {
    /// Looks at `root` before call `name` runs, when that call may edit it.
    pub(crate) fn before(fresh: &Fresh, root: &Path, name: &str, args: &str) -> Option<Self> {
        if !fresh.credits {
            return None;
        }
        ROOTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(&fresh.conversation, root.to_path_buf());
        if name != "run_terminal_command" {
            return None;
        }
        let cmd = may_edit(args)?;
        Some(Self {
            root: root.to_path_buf(),
            files: walk(root)?,
            head: moves_head(&cmd).then(|| head(root)).flatten(),
            cmd,
        })
    }

    /// The source files changed since, relative to the workspace.
    pub(crate) fn changed(&self) -> Vec<String> {
        let Some(now) = walk(&self.root) else {
            return Vec::new();
        };
        let mut out: Vec<String> = now
            .iter()
            .filter(|(p, s)| self.files.get(*p) != Some(*s))
            .map(|(p, _)| p.clone())
            .collect();
        out.extend(self.files.keys().filter(|p| !now.contains_key(*p)).cloned());
        // A checkout or pull in the same line moved the whole tree.
        if !out.is_empty() && self.head.is_some() && head(&self.root) != self.head {
            return Vec::new();
        }
        out.truncate(MAX_EDITS);
        out
    }
}

fn moves_head(cmd: &str) -> bool {
    let code = crate::shell_redirect::code(cmd);
    commands(&code).into_iter().any(|(at, _)| {
        matches!(
            git_sub(&cmd[at]).as_deref(),
            Some("checkout" | "switch" | "pull" | "merge" | "rebase" | "reset" | "cherry-pick")
        )
    })
}

fn head(root: &Path) -> Option<String> {
    let mut cmd = nyx_core::git_cmd::git();
    cmd.arg("-C").arg(root).args(["rev-parse", "HEAD"]);
    nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(5), 256)
}

fn walk(root: &Path) -> Option<BTreeMap<String, Stamp>> {
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .require_git(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(
                    "node_modules"
                        | "target"
                        | "dist"
                        | "build"
                        | "vendor"
                        | "__pycache__"
                        | "venv"
                        | "tmp"
                        | "temp"
                )
            )
        })
        .build();
    let mut files = BTreeMap::new();
    for (seen, entry) in walker.flatten().enumerate() {
        if seen > MAX_FILES * 3 || files.len() >= MAX_FILES {
            return None;
        }
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel = norm(&rel.to_string_lossy());
        if !crate::edit_verify::is_code_path(&rel) || scratch(&rel, None) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            files.insert(rel, (meta.len(), meta.modified().ok()));
        }
    }
    Some(files)
}
