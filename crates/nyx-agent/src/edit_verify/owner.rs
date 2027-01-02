//! Finds the project that owns each edited file in a project chat: the
//! nearest manifest for its language, with Cargo workspace members and
//! exclusions honored. Files outside the repository belong to none.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use super::{e2e, scope, EditCheck, EditVerifyState, VerifyCommand};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Lang {
    Rust,
    Node,
    Python,
    Go,
    /// Code no detector here knows.
    Other,
}

const NODE: &[&str] = &[
    "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "vue", "svelte",
];
const PYTHON_MANIFESTS: &[&str] = &["pyproject.toml", "pytest.ini", "setup.cfg"];

fn name_of(path: &str) -> String {
    path.trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase()
}

fn lang(path: &str) -> Option<Lang> {
    let name = name_of(path);
    Some(match name.as_str() {
        "cargo.toml" => Lang::Rust,
        "package.json" | "tsconfig.json" => Lang::Node,
        "pyproject.toml" => Lang::Python,
        "go.mod" => Lang::Go,
        _ => match scope::ext(path).as_str() {
            "rs" => Lang::Rust,
            "py" => Lang::Python,
            "go" => Lang::Go,
            e if NODE.contains(&e) => Lang::Node,
            _ if super::is_code_path(path) => Lang::Other,
            _ => return None,
        },
    })
}

/// [`super::is_code_path`] with the extensions project chats also check.
pub(super) fn is_code(path: &str) -> bool {
    lang(path).is_some()
}

fn slashed(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").unwrap_or(&s).to_string()
}

/// `path` with `.` and `..` folded away.
fn folded(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` with links resolved as far as it exists.
fn resolved(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = path;
    loop {
        if let Ok(real) = at.canonicalize() {
            return rest.iter().rev().fold(real, |p, part| p.join(part));
        }
        match (at.parent(), at.file_name()) {
            (Some(up), Some(name)) => {
                rest.push(name.to_os_string());
                at = up;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn under(root: &Path, path: &Path) -> Option<String> {
    let (root, path) = (slashed(root), slashed(path));
    let root = root.trim_end_matches('/');
    let head = path.get(..root.len())?;
    let same = if cfg!(windows) {
        head.eq_ignore_ascii_case(root)
    } else {
        head == root
    };
    let rel = path[root.len()..].strip_prefix('/')?;
    (same && !rel.is_empty()).then(|| rel.to_string())
}

/// `raw` from the workspace root, or `None` for a file outside it.
pub(super) fn inside(workspace: &Path, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let given = match raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        Some(rest) => nyx_core::user_home()?.join(rest),
        None => PathBuf::from(raw),
    };
    let root = folded(&std::path::absolute(workspace).ok()?);
    let path = folded(&root.join(given));
    under(&root, &path).or_else(|| under(&resolved(&root), &resolved(&path)))
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// `dir` and every folder above it up to the root, nearest first.
fn upward(dir: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(dir);
    std::iter::from_fn(move || {
        let d = next?;
        next = (!d.is_empty()).then(|| dir_of(d));
        Some(d)
    })
}

fn within<'a>(dir: &str, path: &'a str) -> &'a str {
    if dir.is_empty() {
        path
    } else {
        path.get(dir.len() + 1..).unwrap_or(path)
    }
}

// ── Cargo ───────────────────────────────────────────────────────────────

/// What a Cargo manifest says about workspaces.
#[derive(Default)]
struct Manifest {
    workspace: bool,
    members: Vec<String>,
    exclude: Vec<String>,
    /// `package.workspace`, naming the workspace root.
    root: Option<String>,
}

fn quoted(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['"', '\'']) {
        let q = &rest[at..=at];
        let Some(end) = rest[at + 1..].find(q) else {
            break;
        };
        out.push(rest[at + 1..at + 1 + end].to_string());
        rest = &rest[at + 2 + end..];
    }
    out
}

fn manifest(dir: &Path) -> Option<Manifest> {
    let text = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let mut m = Manifest::default();
    let mut table = String::new();
    let mut open: Option<(String, String)> = None;
    let mut take = |table: &str, key: &str, value: &str| match (table, key) {
        ("workspace", "members") | ("", "workspace.members") => m.members = quoted(value),
        ("workspace", "exclude") | ("", "workspace.exclude") => m.exclude = quoted(value),
        ("package" | "project", "workspace") => m.root = quoted(value).into_iter().next(),
        _ => {}
    };
    let mut workspace = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if let Some((key, mut value)) = open.take() {
            value.push_str(line);
            if line.contains(']') {
                take(&table, &key, &value);
            } else {
                open = Some((key, value));
            }
            continue;
        }
        if let Some(t) = line.strip_prefix('[') {
            table = t.trim_matches(['[', ']']).trim().to_string();
            workspace |= table == "workspace" || table.starts_with("workspace.");
        } else if let Some((key, value)) = line.split_once('=') {
            let (key, value) = (key.trim(), value.trim());
            workspace |= table.is_empty() && key.starts_with("workspace");
            if value.starts_with('[') && !value.contains(']') {
                open = Some((key.to_string(), value.to_string()));
            } else {
                take(&table, key, value);
            }
        }
    }
    m.workspace = workspace;
    Some(m)
}

fn listed(list: &[String], rel: &str) -> bool {
    list.iter().any(|entry| {
        let entry = entry.replace('\\', "/");
        let entry = entry.trim_start_matches("./").trim_end_matches('/');
        rel == entry
            || rel.starts_with(&format!("{entry}/"))
            || globset::GlobBuilder::new(entry)
                .literal_separator(true)
                .build()
                .is_ok_and(|g| g.compile_matcher().is_match(rel))
    })
}

/// The folder Cargo builds the crate in `dir` from.
fn cargo_root(workspace: &Path, dir: &str, own: &Manifest) -> String {
    if own.workspace {
        return dir.to_string();
    }
    if let Some(root) = &own.root {
        let at = workspace.join(dir).join(root).join("Cargo.toml");
        if let Some(rel) = inside(workspace, &at.to_string_lossy()) {
            return dir_of(&rel).to_string();
        }
    }
    for up in upward(dir).skip(1) {
        let Some(top) = manifest(&workspace.join(up)).filter(|m| m.workspace) else {
            continue;
        };
        let rel = within(up, dir);
        if listed(&top.exclude, rel) && !top.members.iter().any(|m| m == rel) {
            return dir.to_string();
        }
        // Cargo also takes in path dependencies of members.
        let member = listed(&top.members, rel)
            || scope::package_dirs(&workspace.join(up))
                .is_some_and(|all| all.iter().any(|d| d == rel));
        return if member { up } else { dir }.to_string();
    }
    dir.to_string()
}

// ── Owners ──────────────────────────────────────────────────────────────

fn owner(workspace: &Path, lang: Lang, rel: &str) -> Option<String> {
    let from = dir_of(rel);
    let at = |d: &str| workspace.join(d);
    let found = match lang {
        Lang::Rust => {
            let Some((d, m)) = upward(from).find_map(|d| Some((d, manifest(&at(d))?))) else {
                // The standalone `tests/check.rs` layout.
                return workspace
                    .join("tests")
                    .join("check.rs")
                    .is_file()
                    .then(String::new);
            };
            return Some(cargo_root(workspace, d, &m));
        }
        Lang::Go => upward(from).find(|d| at(d).join("go.mod").is_file()),
        Lang::Node => {
            let packages = || upward(from).filter(|d| at(d).join("package.json").is_file());
            packages()
                .find(|d| super::has_real_npm_test(&at(d)))
                .or_else(|| packages().find(|d| at(d).join("tsconfig.json").is_file()))
        }
        Lang::Python => upward(from)
            .find(|d| PYTHON_MANIFESTS.iter().any(|m| at(d).join(m).is_file()))
            .or_else(|| {
                if workspace.join("tests").is_dir() {
                    Some("")
                } else {
                    upward(from).find(|d| at(d).join("tests").is_dir())
                }
            }),
        Lang::Other => None,
    };
    found.map(str::to_string)
}

/// The edits one project owns, with paths from its own folder.
struct Group {
    dir: String,
    lang: Lang,
    paths: Vec<String>,
}

fn groups(workspace: &Path, paths: &[String]) -> Vec<Group> {
    let mut by: BTreeMap<(String, Lang), Vec<String>> = BTreeMap::new();
    let mut loose = Vec::new();
    let mut known: BTreeMap<(String, Lang), Option<String>> = BTreeMap::new();
    for raw in paths {
        let Some(rel) = inside(workspace, raw) else {
            continue;
        };
        let Some(lang) = lang(&rel) else {
            loose.push(rel);
            continue;
        };
        let dir = known
            .entry((dir_of(&rel).to_string(), lang))
            .or_insert_with(|| owner(workspace, lang, &rel))
            .clone();
        match dir {
            Some(dir) => {
                let inner = within(&dir, &rel).to_string();
                by.entry((dir, lang)).or_default().push(inner);
            }
            None => loose.push(rel),
        }
    }
    // Other files in a project can widen its check to the whole suite.
    for ((dir, _), inner) in &mut by {
        for rel in &loose {
            if dir.is_empty() || rel.starts_with(&format!("{dir}/")) {
                inner.push(within(dir, rel).to_string());
            }
        }
    }
    by.into_iter()
        .map(|((dir, lang), paths)| Group { dir, lang, paths })
        .collect()
}

/// A file name the root detectors know for this group's language.
fn probe(lang: Lang) -> String {
    match lang {
        Lang::Rust => "lib.rs",
        Lang::Node => "index.ts",
        Lang::Python => "main.py",
        Lang::Go | Lang::Other => "main.go",
    }
    .to_string()
}

fn quote(dir: &str) -> String {
    if dir
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
    {
        dir.to_string()
    } else if cfg!(windows) {
        format!("\"{dir}\"")
    } else {
        super::shell_single_arg(dir)
    }
}

/// `cmd` run in `dir`. [`split`] reads the folder back.
pub(super) fn in_dir(dir: &str, mut cmd: VerifyCommand) -> VerifyCommand {
    if dir.is_empty() {
        return cmd;
    }
    let prefix = format!("cd {} && ", quote(dir));
    cmd.label = if cmd.label == cmd.command {
        format!("{prefix}{}", cmd.label)
    } else {
        format!("{} ({dir})", cmd.label)
    };
    cmd.command = format!("{prefix}{}", cmd.command);
    cmd
}

/// The folder and command of a line [`in_dir`] made.
pub(super) fn split(command: &str) -> Option<(String, &str)> {
    let rest = command.strip_prefix("cd ")?;
    let (dir, cmd) = rest.split_once(" && ")?;
    let dir = if let Some(d) = dir.strip_prefix('"').and_then(|d| d.strip_suffix('"')) {
        d.to_string()
    } else if let Some(d) = dir.strip_prefix('\'').and_then(|d| d.strip_suffix('\'')) {
        d.replace("'\\''", "'")
    } else if dir.contains(char::is_whitespace) {
        return None;
    } else {
        dir.to_string()
    };
    Some((dir, cmd))
}

/// The lockfile of a nested package often sits at the workspace root.
fn with_manager(workspace: &Path, dir: &str, mut cmd: VerifyCommand) -> VerifyCommand {
    if dir.is_empty() {
        return cmd;
    }
    let manager = upward(dir).find_map(|d| {
        let at = workspace.join(d);
        [
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
            ("package-lock.json", "npm"),
        ]
        .into_iter()
        .find(|(lock, _)| at.join(lock).is_file())
        .map(|(_, m)| m)
    });
    let swapped = match (manager, cmd.command.as_str()) {
        (Some(m @ ("pnpm" | "yarn")), "npm test") => format!("{m} test"),
        (Some("pnpm"), c) if c.starts_with("npx ") => c.replacen("npx ", "pnpm exec ", 1),
        (Some("yarn"), c) if c.starts_with("npx ") => c.replacen("npx ", "yarn ", 1),
        _ => return cmd,
    };
    if cmd.label == cmd.command {
        cmd.label.clone_from(&swapped);
    }
    cmd.command = swapped;
    cmd
}

impl Group {
    fn root(&self, workspace: &Path) -> PathBuf {
        workspace.join(&self.dir)
    }

    fn place(&self, workspace: &Path, cmd: VerifyCommand) -> VerifyCommand {
        in_dir(&self.dir, with_manager(workspace, &self.dir, cmd))
    }

    fn detect(&self, workspace: &Path) -> Option<VerifyCommand> {
        let root = self.root(workspace);
        let mut paths = self.paths.clone();
        paths.push(probe(self.lang));
        super::detect_command(&root, &paths)
    }

    fn checks(&self, workspace: &Path) -> Vec<EditCheck> {
        let Some(found) = self.detect(workspace) else {
            return Vec::new();
        };
        super::checks_for(&self.root(workspace), &self.paths, found)
            .into_iter()
            .map(|c| EditCheck {
                command: self.place(workspace, c.command),
                full: c.full.map(|f| self.place(workspace, f)),
            })
            .collect()
    }

    fn lint(&self, workspace: &Path) -> Option<VerifyCommand> {
        let root = self.root(workspace);
        if self.lang == Lang::Node && !self.dir.is_empty() && !super::has_eslint_config(&root) {
            // The config may sit above a nested package.
            let up = upward(&self.dir).find(|d| super::has_eslint_config(&workspace.join(d)))?;
            let paths: Vec<String> = self
                .paths
                .iter()
                .map(|p| within(up, &format!("{}/{p}", self.dir)).to_string())
                .collect();
            let lint = super::detect_lint(&workspace.join(up), &paths)?;
            return Some(in_dir(up, lint));
        }
        let lint = super::detect_lint(&root, &self.paths)?;
        Some(self.place(workspace, lint))
    }
}

/// The check for the first project these edits touch.
pub(super) fn detect(workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
    groups(workspace, paths)
        .iter()
        .find_map(|g| Some(g.place(workspace, g.detect(workspace)?)))
}

pub(super) fn lint(workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
    groups(workspace, paths)
        .iter()
        .find_map(|g| g.lint(workspace))
}

/// Every check for these edits, project by project.
pub(super) fn plan(workspace: &Path, paths: &[String]) -> Vec<EditCheck> {
    let mut checks: Vec<EditCheck> = groups(workspace, paths)
        .iter()
        .flat_map(|g| g.checks(workspace))
        .collect();
    let inside: Vec<String> = paths.iter().filter_map(|p| inside(workspace, p)).collect();
    for (dir, cmd) in e2e::smokes(workspace, &inside) {
        checks.push(EditCheck::whole(in_dir(&dir, cmd)));
    }
    checks
}

/// The folder with a browser runner for `rel`, nearest first.
pub(super) fn browser_dir(workspace: &Path, rel: &str) -> Option<String> {
    upward(dir_of(rel))
        .find(|d| e2e::runner(&workspace.join(d)).is_some())
        .map(str::to_string)
}

/// [`super::chat_test_plan`] in a project chat.
pub(super) fn chat_plan(workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
    detect(workspace, paths).or_else(|| super::plan_project_check(workspace))
}

impl EditVerifyState {
    pub(super) fn owned(&self) -> bool {
        self.manual.strict()
    }

    /// [`super::detect_command`] for this turn's chat.
    pub(crate) fn detect(&self, workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
        if self.owned() {
            detect(workspace, paths)
        } else {
            super::detect_command(workspace, paths)
        }
    }

    pub(crate) fn plan_checks(&self, workspace: &Path, paths: &[String]) -> Vec<EditCheck> {
        if self.owned() {
            plan(workspace, paths)
        } else {
            super::plan_edit_checks(workspace, paths)
        }
    }

    pub(crate) fn plan_lint(&self, workspace: &Path, paths: &[String]) -> Option<VerifyCommand> {
        if self.owned() {
            lint(workspace, paths)
        } else {
            super::detect_lint(workspace, paths)
        }
    }

    /// Whether `path` is code this turn's checks are for.
    pub(crate) fn checks_path(&self, workspace: &Path, path: &str) -> bool {
        if self.owned() {
            is_code(path) && inside(workspace, path).is_some()
        } else {
            super::is_code_path(path)
        }
    }

    /// The banner for code edits no check was found for.
    pub(crate) fn unchecked_banner(&self, workspace: &Path, modified: &[String]) -> Option<String> {
        let is_code = |p: &String| self.checks_path(workspace, p);
        let paths = if modified.iter().any(is_code) {
            modified
        } else {
            self.edited_paths()
        };
        if !self.untested() || !paths.iter().any(is_code) || self.detect(workspace, paths).is_some()
        {
            return None;
        }
        if !self.owned() {
            return Some(super::no_detector_banner(paths));
        }
        let files: Vec<&str> = paths
            .iter()
            .filter(|p| is_code(p))
            .map(String::as_str)
            .collect();
        Some(super::banner_for(&files))
    }

    pub(super) fn wants_check(&self, workspace: &Path, path: &str) -> bool {
        let Some(rel) = inside(workspace, path) else {
            return false;
        };
        is_code(&rel) || (e2e::is_ui_asset(&rel) && browser_dir(workspace, &rel).is_some())
    }
}
