//! Folders a project chat's worktree helper shares while it runs: links to
//! the project's ignored dependency folders, and a build cache that the
//! helpers of one project use in turn. All of them are taken out of the tree
//! before it is sealed, so none reaches a snapshot or a merge.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use super::{
    age, exclude_path, folders, live_is_free, lock_within, make_folders, open_lock_file,
    read_small, run, safe_name, session_dir, touch, trash, Locked, Store, Work, EXCLUDE_MAX,
    WORKTREE_KEEP,
};

/// At most this many folders are shared with one tree.
const SHARED_MAX: usize = 64;
/// How deep below the top a Cargo workspace's cache is looked for.
const CACHE_DEPTH: usize = 2;

/// `<session>/<key>.shared`: the paths linked into that tree, one a line.
fn list_path(root: &Path, session: &str, key: &str) -> PathBuf {
    session_dir(root, session).join(format!("{key}.shared"))
}

fn caches(root: &Path) -> PathBuf {
    root.join(".harness").join("cache")
}

fn split(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn beside(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

/// Whether the ignored folder `rel` of the project holds installed
/// dependencies.
fn holds_deps(top: &Path, rel: &str, names: &BTreeSet<String>) -> bool {
    let (parent, name) = split(rel);
    let has = |file: &str| names.contains(&beside(parent, file));
    match name {
        "node_modules" | "bower_components" | ".venv" | "site-packages" => true,
        "venv" | "env" | ".env" => top.join(rel).join("pyvenv.cfg").is_file(),
        "vendor" => has("composer.json") || has("go.mod") || has("Gemfile"),
        ".bundle" => has("Gemfile"),
        "Pods" => has("Podfile"),
        ".dart_tool" => has("pubspec.yaml"),
        _ => false,
    }
}

/// The folders of the tree that build with Cargo into a `target` of their
/// own: those with a `Cargo.toml` and none above them.
fn cargo_roots(names: &BTreeSet<String>) -> Vec<String> {
    let mut found: Vec<&str> = names
        .iter()
        .map(|name| split(name))
        .filter(|(parent, file)| *file == "Cargo.toml" && parent.split('/').count() <= CACHE_DEPTH)
        .map(|(parent, _)| parent)
        .collect();
    found.sort_by_key(|dir| dir.len());
    let mut roots: Vec<String> = Vec::new();
    for parent in found {
        let nested = roots
            .iter()
            .any(|r| r.is_empty() || parent.starts_with(&format!("{r}/")));
        if !nested {
            roots.push(parent.to_string());
        }
    }
    roots
}

/// Whether the ignore rules of `work`'s tree cover the folder `rel`.
fn is_ignored(store: &Store, exclude: &Path, tree: &Path, rel: &str) -> bool {
    let mut cmd = store.cmd();
    let mut rules = std::ffi::OsString::from("core.excludesFile=");
    rules.push(exclude);
    cmd.env("GIT_WORK_TREE", tree)
        .env_remove("GIT_CONFIG_GLOBAL")
        .current_dir(tree)
        .arg("-c")
        .arg(rules)
        .args(["check-ignore", "-q", "--no-index", "--"])
        .arg(format!("{rel}/"));
    run(cmd).is_ok_and(|out| out.code == Some(0))
}

/// Links the shared folders into a tree whose base is already taken.
/// `ignored` is what the project's listing left out. Returns the leases on
/// the build caches it linked. A folder that can't be linked is left out.
pub(super) fn share(
    root: &Path,
    store: &Store,
    session: &str,
    work: &Work,
    names: &BTreeSet<String>,
    ignored: &[String],
) -> Vec<Locked> {
    let top = &work.project;
    let exclude = exclude_path(root, session, &work.key);
    let free = |rel: &str| {
        let inside = format!("{rel}/");
        safe_name(rel)
            && !rel.contains(['\n', '\r'])
            && !names.contains(rel)
            && !names
                .range(inside.clone()..)
                .next()
                .is_some_and(|name| name.starts_with(&inside))
            && std::fs::symlink_metadata(work.tree.join(rel)).is_err()
    };
    let mut deps = Vec::new();
    for entry in ignored {
        let Some(rel) = entry.strip_suffix('/') else {
            continue;
        };
        let mut found = vec![rel.to_string()];
        // Git names the folder above when that holds only ignored files.
        if !holds_deps(top, rel, names) {
            found = folders(&top.join(rel))
                .into_iter()
                .map(|(name, _)| beside(rel, &name))
                .filter(|inner| holds_deps(top, inner, names))
                .collect();
        }
        for rel in found {
            if free(&rel) && !deps.contains(&rel) {
                deps.push(rel);
            }
        }
    }
    deps.truncate(SHARED_MAX);
    let builds: Vec<String> = if std::env::var_os("CARGO_TARGET_DIR").is_some() {
        Vec::new()
    } else {
        cargo_roots(names)
            .into_iter()
            .map(|dir| beside(&dir, "target"))
            .filter(|rel| free(rel) && is_ignored(store, &exclude, &work.tree, rel))
            .take(SHARED_MAX)
            .collect()
    };
    if deps.is_empty() && builds.is_empty() {
        return Vec::new();
    }
    // Written first, so a crash never leaves a link nobody knows of.
    let list: String = deps
        .iter()
        .chain(&builds)
        .map(|rel| format!("{rel}\n"))
        .collect();
    if std::fs::write(list_path(root, session, &work.key), list).is_err() {
        return Vec::new();
    }
    let place = |rel: &str| {
        let (parent, _) = split(rel);
        make_folders(&work.tree, Path::new(parent)).ok()?;
        Some(work.tree.join(rel))
    };
    for rel in &deps {
        if let Some(at) = place(rel) {
            let from = top.join(rel);
            let linked = if split(rel).1 == "node_modules" {
                link_modules(&from, &at, rel)
            } else {
                link_dir(&from, &at)
            };
            if linked.is_err() {
                let _ = remove(&at);
            }
        }
    }
    let mut leases = Vec::new();
    let mut used_before = false;
    for rel in &builds {
        let Some(at) = place(rel) else { continue };
        let id = format!("{}\n{rel}", top.display());
        let id = nyx_core::model_download::sha256_hex(id.as_bytes());
        let home = caches(root).join(&id[..16]);
        let Ok(lock) = open_lock_file(&home.join("lease")) else {
            continue;
        };
        // One helper at a time: another builds in its own tree.
        if lock_within(&lock, false, Duration::ZERO) != Ok(true) {
            continue;
        }
        let lease = Locked(lock);
        let _ = touch(&home.join("used"));
        let cache = home.join("target");
        if std::fs::create_dir_all(&cache).is_ok() && link_dir(&cache, &at).is_ok() {
            used_before |= std::fs::read_dir(&cache).is_ok_and(|mut all| all.next().is_some());
            leases.push(lease);
        }
    }
    if used_before {
        freshen(&work.tree, names);
    }
    leases
}

/// Cargo trusts a build that is newer than its sources. The tree's files
/// were copied before the lease was taken, so an earlier holder's build may
/// be newer than they are: they are dated now.
fn freshen(tree: &Path, names: &BTreeSet<String>) {
    let now = std::time::SystemTime::now();
    for name in names {
        let path = tree.join(name);
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_file())
            && let Ok(file) = std::fs::OpenOptions::new().write(true).open(path)
        {
            let _ = file.set_modified(now);
        }
    }
}

/// Whether `target`, the text of a link in the folder `from` (both from the
/// tree's top), leads to a place in the tree outside the folder `deps`.
fn into_tree(from: &str, target: &Path, deps: &str) -> bool {
    let mut parts: Vec<String> = from
        .split('/')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    for part in target.components() {
        match part {
            Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    let to = parts.join("/");
    to != deps && !to.starts_with(&format!("{deps}/"))
}

/// The entries of a `node_modules` folder, with the link text of each that
/// leads to a package of the same repository.
fn entries(dir: &Path, rel: &str, deps: &str) -> std::io::Result<Vec<(PathBuf, Option<PathBuf>)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = PathBuf::from(entry.file_name());
        let own = std::fs::read_link(entry.path())
            .ok()
            .filter(|target| into_tree(rel, target, deps));
        out.push((name, own));
    }
    Ok(out)
}

fn scoped(name: &Path) -> bool {
    name.to_string_lossy().starts_with('@')
}

/// Links a `node_modules` folder. When it links packages of the same
/// repository, each entry gets a link of its own, so those packages are the
/// tree's copies.
fn link_modules(from: &Path, at: &Path, rel: &str) -> std::io::Result<()> {
    if cfg!(windows) {
        return link_dir(from, at);
    }
    let top = entries(from, rel, rel)?;
    let inner = |name: &Path| {
        let sub = beside(rel, &name.to_string_lossy());
        let dir = from.join(name);
        let real = std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_dir());
        (scoped(name) && real)
            .then(|| entries(&dir, &sub, rel).ok())
            .flatten()
            .filter(|list| list.iter().any(|(_, own)| own.is_some()))
    };
    let groups: Vec<_> = top.iter().map(|(name, _)| inner(name)).collect();
    if top.iter().all(|(_, own)| own.is_none()) && groups.iter().all(Option::is_none) {
        return link_dir(from, at);
    }
    let put = |from: &Path, at: &Path, (name, own): &(PathBuf, Option<PathBuf>)| match own {
        Some(target) => link_dir(target, &at.join(name)),
        None => link_any(&from.join(name), &at.join(name)),
    };
    std::fs::create_dir(at)?;
    for (entry, group) in top.iter().zip(groups) {
        match group {
            Some(group) => {
                let (from, at) = (from.join(&entry.0), at.join(&entry.0));
                std::fs::create_dir(&at)?;
                for one in &group {
                    put(&from, &at, one)?;
                }
            }
            None => put(from, at, entry)?,
        }
    }
    Ok(())
}

#[cfg(unix)]
fn link_dir(target: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(unix)]
fn link_any(target: &Path, at: &Path) -> std::io::Result<()> {
    link_dir(target, at)
}

/// A junction, which needs no privilege on Windows.
#[cfg(windows)]
fn link_dir(target: &Path, at: &Path) -> std::io::Result<()> {
    let plain = |path: &Path| {
        let text = path.to_string_lossy().replace('/', "\\");
        match text.strip_prefix("\\\\?\\") {
            Some(rest) if !rest.starts_with("UNC") => rest.to_string(),
            _ => text,
        }
    };
    let (target, at) = (plain(target), plain(at));
    if [&target, &at].iter().any(|p| p.contains(['%', '"', '!'])) {
        return std::os::windows::fs::symlink_dir(&target, &at);
    }
    use std::os::windows::process::CommandExt;
    let mut cmd = nyx_core::proc_util::command("cmd");
    cmd.raw_arg(format!("/S /C \"mklink /J \"{at}\" \"{target}\"\""));
    match run(cmd) {
        Ok(out) if out.code == Some(0) => Ok(()),
        _ => std::os::windows::fs::symlink_dir(&target, &at),
    }
}

#[cfg(windows)]
fn link_any(target: &Path, at: &Path) -> std::io::Result<()> {
    link_dir(target, at)
}

/// Removes what is at `at`, never what a link there leads to.
fn remove(at: &Path) -> std::io::Result<()> {
    let meta = match std::fs::symlink_metadata(at) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_dir() {
        std::fs::remove_dir_all(at)
    } else if cfg!(windows) && meta.file_type().is_symlink() {
        std::fs::remove_dir(at).or_else(|_| std::fs::remove_file(at))
    } else {
        std::fs::remove_file(at)
    }
}

/// Takes the shared folders out of a tree before it is sealed. What a
/// helper put in their place goes too: those paths were never part of the
/// work.
pub(super) fn unshare(root: &Path, session: &str, work: &Work) -> Result<(), String> {
    let Some(list) = read_small(&list_path(root, session, &work.key), EXCLUDE_MAX) else {
        return Ok(());
    };
    let real = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir());
    if !real(&work.tree) {
        return Ok(());
    }
    'paths: for rel in String::from_utf8_lossy(&list).lines() {
        if !safe_name(rel) {
            continue;
        }
        let mut at = work.tree.clone();
        let (parent, name) = split(rel);
        for part in parent.split('/').filter(|p| !p.is_empty()) {
            at.push(part);
            if !real(&at) {
                continue 'paths;
            }
        }
        at.push(name);
        remove(&at).map_err(|err| format!("{rel}: {err}"))?;
    }
    forget(root, session, &work.key);
    Ok(())
}

pub(super) fn forget(root: &Path, session: &str, key: &str) {
    let _ = std::fs::remove_file(list_path(root, session, key));
}

/// Removes build caches nobody used for a while.
pub(super) fn tidy(root: &Path) {
    for (name, home) in folders(&caches(root)) {
        let idle = age(&home.join("used")).or_else(|| age(&home));
        let stale = idle.is_some_and(|age| age > WORKTREE_KEEP);
        if stale && live_is_free(&home.join("lease")) == Some(true) {
            let _ = trash(root, &home, &name);
        }
    }
}
