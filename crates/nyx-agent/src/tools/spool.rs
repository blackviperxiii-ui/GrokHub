//! Whole shell output, kept when the answer has to cut its middle: one file
//! per cut output under `{config}/tool-output/<workspace hash>/`, the newest
//! [`SPOOL_KEEP`] kept across all workspaces. The marker in the answer names
//! the file, and `read_file` reads it back, but only from its own
//! workspace's folder ([`find`]). Nothing is written in the workspace, so a
//! helper's sealed work and the project's git status never see these files.
//! The full text behind a summarized or aged-out tool result is kept in the
//! same folder ([`save_kept`]), with a larger pool of its own.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use nyx_core::autotune::device::fnv1a;

const SPOOL_DIR: &str = "tool-output";
/// Saved outputs kept, newest first, across every workspace's folder. Each
/// file holds the whole output of its command.
pub(crate) const SPOOL_KEEP: usize = 20;
/// Full texts of summarized and aged-out results kept, newest first. One trim
/// pass can save dozens, so they have a pool apart from [`SPOOL_KEEP`].
pub(crate) const KEPT_KEEP: usize = 500;
const PREFIX: &str = "shell-";
const KEPT_PREFIX: &str = "kept-";
const SUFFIX: &str = ".txt";
/// Tags the output of a command that fetched from outside: it reads back fenced.
const FETCHED: &str = "-fetched";

static SEQ: AtomicU32 = AtomicU32::new(0);

/// One stream's full output while its command runs. The file is private and
/// removed when dropped; only the redacted copy made by [`save`] is kept.
pub(crate) struct Capture {
    file: Option<File>,
    path: PathBuf,
}

impl Capture {
    pub(crate) fn create() -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "grokhub-shell-output-{}-{}-{n}.tmp",
                std::process::id(),
                nyx_core::now_ms()
            ));
            match opts.open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        file: Some(file),
                        path,
                    })
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
    }

    pub(crate) fn write(&mut self, data: &[u8]) -> io::Result<()> {
        match self.file.as_mut() {
            Some(file) => file.write_all(data),
            None => Err(io::ErrorKind::NotFound.into()),
        }
    }

    pub(crate) fn read(mut self) -> io::Result<Vec<u8>> {
        let file = self.file.as_mut().ok_or(io::ErrorKind::NotFound)?;
        file.seek(SeekFrom::Start(0))?;
        let mut out = Vec::new();
        file.read_to_end(&mut out)?;
        Ok(out)
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(crate) fn make_read_only_for_test(&mut self) {
        self.file = Some(File::open(&self.path).unwrap());
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What to keep a long output for.
pub(crate) struct Keep<'a> {
    /// The command's workspace: its folder is the only place this output
    /// reads back from.
    pub workspace: &'a Path,
    /// The chat, whose held secrets are taken out of the saved copy.
    pub session: Option<&'a str>,
    /// The output may hold fetched outside text.
    pub outside: bool,
}

fn root() -> PathBuf {
    crate::perm::config_dir().join(SPOOL_DIR)
}

fn spool_dir(workspace: &Path) -> PathBuf {
    let key = crate::perm::project_key(workspace);
    root().join(format!("{:016x}", fnv1a(key.as_bytes())))
}

fn is_spool_name(name: &str) -> bool {
    name.starts_with(PREFIX) && name.ends_with(SUFFIX)
}

fn is_kept_name(name: &str) -> bool {
    name.starts_with(KEPT_PREFIX) && name.ends_with(SUFFIX)
}

/// Whether [`save_kept`] wrote the saved output at `path`.
pub(crate) fn is_kept(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_kept_name)
}

fn is_saved_name(name: &str) -> bool {
    is_spool_name(name) || is_kept_name(name)
}

fn is_fetched_name(name: &str) -> bool {
    name.ends_with(&format!("{FETCHED}{SUFFIX}"))
}

fn strip_verbatim(raw: &str) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix("//?/UNC/"))
    {
        return std::borrow::Cow::Owned(format!(r"\\{rest}"));
    }
    if let Some(rest) = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
    {
        return std::borrow::Cow::Borrowed(rest);
    }
    std::borrow::Cow::Borrowed(raw)
}

/// Save `text` whole, secrets taken out the way text that leaves the
/// computer has them taken out (line for line, so the numbers a marker
/// names still hold), owner-only on unix. The path, with `/`
/// separators, or `None` when it could not be written.
pub(crate) fn save(keep: &Keep<'_>, text: &str) -> Option<String> {
    let path = write(keep, PREFIX, "", text)?;
    prune(&root());
    Some(path)
}

/// Save `text` as [`save`] does, under `key` (a chat and a handle, with no
/// path separators) so [`kept_path`] finds it again. A second save under the
/// same key replaces the first.
pub(crate) fn save_kept(keep: &Keep<'_>, key: &str, text: &str) -> Option<String> {
    let old = kept_path(keep.workspace, key);
    let path = write(keep, KEPT_PREFIX, &format!(".{key}."), text)?;
    if let Some(old) = old {
        if remove_file_with_retry(&old).is_err() {
            enqueue_pending_delete(old);
        }
    }
    prune_pool(&root(), is_kept_name, KEPT_KEEP);
    Some(path)
}

/// The file [`save_kept`] wrote under `key` for `workspace`.
pub(crate) fn kept_path(workspace: &Path, key: &str) -> Option<PathBuf> {
    let marker = format!(".{key}.");
    std::fs::read_dir(spool_dir(workspace))
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            is_kept_name(&name) && name.contains(&marker)
        })
        .map(|entry| entry.path())
        .max()
}

/// Whether `path` has the shape of a saved output that holds outside text.
/// Read from the path alone, so it holds on any thread and for any workspace.
pub(crate) fn holds_outside(path: &Path) -> bool {
    let name = |p: Option<&Path>| {
        p.and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string()
    };
    let file = name(Some(path));
    if !is_saved_name(&file) || !is_fetched_name(&file) {
        return false;
    }
    let folder = name(path.parent());
    folder.len() == 16
        && folder.bytes().all(|b| b.is_ascii_hexdigit())
        && name(path.parent().and_then(Path::parent)) == SPOOL_DIR
}

fn write(keep: &Keep<'_>, prefix: &str, key: &str, text: &str) -> Option<String> {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) % 10_000;
    let tag = if keep.outside { FETCHED } else { "" };
    let name = format!(
        "{prefix}{:013}-{}-{seq:04}{key}{tag}{SUFFIX}",
        nyx_core::now_ms(),
        std::process::id()
    );
    let path = spool_dir(keep.workspace).join(name);
    let mut body = nyx_core::redact_for_share(text);
    if let Some(session) = keep.session.filter(|s| !s.is_empty()) {
        body = crate::held::redact(session, &body);
    }
    crate::harness::private_write(&path, body.as_bytes()).ok()?;
    let display = path.to_string_lossy();
    let clean = strip_verbatim(&display);
    Some(clean.replace('\\', "/"))
}

use std::sync::Mutex;
use std::time::Duration;

const REMOVE_RETRIES: usize = 3;
const PENDING_DELETE_CAP: usize = 128;

static PENDING_DELETE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn is_retryable_remove_err(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::WouldBlock
    ) || matches!(err.raw_os_error(), Some(32 | 33))
}

fn remove_file_with_retry_using<F>(mut try_remove: F) -> io::Result<()>
where
    F: FnMut() -> io::Result<()>,
{
    for attempt in 0..=REMOVE_RETRIES {
        match try_remove() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) if attempt < REMOVE_RETRIES && is_retryable_remove_err(&err) => {
                std::thread::sleep(Duration::from_millis(5 * (1u64 << attempt)));
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn remove_file_with_retry(path: &Path) -> io::Result<()> {
    remove_file_with_retry_using(|| std::fs::remove_file(path))
}

fn enqueue_pending_delete(path: PathBuf) {
    let mut queue = PENDING_DELETE.lock().unwrap_or_else(|e| e.into_inner());
    if queue.iter().any(|existing| existing == &path) {
        return;
    }
    if queue.len() >= PENDING_DELETE_CAP {
        queue.remove(0);
    }
    queue.push(path);
}

/// Garbage-collect spool files whose earlier deletion failed (e.g. Windows
/// sharing locks while a file was still open). Returns how many were removed.
pub(crate) fn gc_pending() -> usize {
    let queued = {
        let mut queue = PENDING_DELETE.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *queue)
    };
    if queued.is_empty() {
        return 0;
    }
    let mut still_locked = Vec::new();
    let mut removed = 0;
    for path in queued {
        if remove_file_with_retry(&path).is_ok() {
            removed += 1;
            if let Some(folder) = path.parent() {
                let _ = std::fs::remove_dir(folder);
            }
        } else {
            still_locked.push(path);
        }
    }
    if !still_locked.is_empty() {
        let mut queue = PENDING_DELETE.lock().unwrap_or_else(|e| e.into_inner());
        for path in still_locked {
            if !queue.iter().any(|existing| existing == &path) && queue.len() < PENDING_DELETE_CAP {
                queue.push(path);
            }
        }
    }
    removed
}

/// Keep the newest [`SPOOL_KEEP`] files across every workspace's folder; the
/// zero-padded time in each name makes name order time order. Transient lock
/// errors (such as Windows sharing violations) retry briefly and fall back to
/// a deferred GC queue retried on subsequent prunes.
fn prune(root: &Path) {
    prune_pool(root, is_spool_name, SPOOL_KEEP);
}

fn prune_pool(root: &Path, in_pool: fn(&str) -> bool, keep: usize) {
    gc_pending();
    let Ok(folders) = std::fs::read_dir(root) else {
        return;
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for folder in folders.flatten() {
        let folder_path = folder.path();
        let Ok(entries) = std::fs::read_dir(&folder_path) else {
            continue;
        };
        let mut folder_count = 0usize;
        for entry in entries.flatten() {
            folder_count += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            if in_pool(&name) {
                files.push((name, entry.path()));
            }
        }
        if folder_count == 0 {
            let _ = std::fs::remove_dir(&folder_path);
        }
    }
    if files.len() <= keep {
        return;
    }
    files.sort();
    let old = files.len() - keep;
    for (_, path) in files.into_iter().take(old) {
        if remove_file_with_retry(&path).is_err() {
            enqueue_pending_delete(path);
            continue;
        }
        if let Some(folder) = path.parent() {
            // Only an empty folder goes.
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// The saved output `raw` names, when it is one of `workspace`'s: the real
/// path, and whether it was fetched from outside. `raw` must be absolute and
/// name a `shell-*.txt` or `kept-*.txt` file whose real parent is this workspace's folder,
/// so a link out of the folder, another project's outputs and every other
/// config file stay out of reach.
pub(crate) fn find(workspace: &Path, raw: &str) -> Option<(PathBuf, bool)> {
    let cleaned = strip_verbatim(raw.trim());
    let path = Path::new(cleaned.as_ref());
    if !path.is_absolute() || !is_saved_name(path.file_name()?.to_str()?) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    let folder = spool_dir(workspace).canonicalize().ok()?;
    if real.parent()? != folder {
        return None;
    }
    let name = real.file_name()?.to_str()?;
    if !is_saved_name(name) {
        return None;
    }
    let fetched = is_fetched_name(name);
    Some((real, fetched))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keep(workspace: &Path, outside: bool) -> Keep<'_> {
        Keep {
            workspace,
            session: None,
            outside,
        }
    }

    fn saved_files(cfg: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for folder in std::fs::read_dir(cfg.join(SPOOL_DIR)).unwrap().flatten() {
            for entry in std::fs::read_dir(folder.path()).unwrap().flatten() {
                out.push(entry.path());
            }
        }
        out
    }

    #[test]
    fn the_newest_outputs_are_kept_across_workspaces() {
        let root = crate::harness::test_dir("spool-keep");
        let cfg = root.join("cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let (one, two) = (root.join("one"), root.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let mut paths = Vec::new();
        for i in 0..21 {
            let ws = if i % 2 == 0 { &one } else { &two };
            paths.push(save(&keep(ws, false), &format!("output {i}")).expect("saved"));
        }
        let files = saved_files(&cfg);
        assert_eq!(files.len(), SPOOL_KEEP, "{files:?}");
        assert!(!Path::new(&paths[0]).exists(), "{}", paths[0]);
        assert!(Path::new(&paths[1]).exists(), "{}", paths[1]);
        assert_eq!(std::fs::read_to_string(&paths[20]).unwrap(), "output 20");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_fetched_output_reads_back_fenced_and_secrets_never_reach_the_file() {
        let root = crate::harness::test_dir("spool-fetched");
        let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let fetched = save(&keep(&ws, true), "x").expect("saved");
        assert!(fetched.ends_with("-fetched.txt"), "{fetched}");
        let (real, outside) = find(&ws, &fetched).expect("found");
        assert!(outside);
        assert_eq!(real, Path::new(&fetched).canonicalize().unwrap());
        crate::tools::fence::reset_run_nonce_for_tests();
        let read = crate::tools::execute(
            &ws,
            "s",
            "read_file",
            &serde_json::json!({"target_file": fetched}).to_string(),
        );
        assert!(!read.failed, "{}", read.text);
        assert!(
            crate::tools::fence::looks_fenced(&read.text),
            "{}",
            read.text
        );
        assert!(read.text.contains("read_file:shell"), "{}", read.text);
        assert!(read.text.contains("1|x"), "{}", read.text);
        crate::tools::fence::reset_run_nonce_for_tests();

        let session = format!("spool-held-{}", std::process::id());
        crate::held::hold_secret(&session, "held-value-4321");
        let held = Keep {
            workspace: &ws,
            session: Some(&session),
            outside: false,
        };
        let plain = save(
            &held,
            "line one\nOPENAI_KEY sk-abcdefghijklmnopqrstuv\ntyped held-value-4321\nAWS_SECRET_ACCESS_KEY=fakeFAKEfake0123456789fakeFAKEfake0123456\nlast",
        )
        .expect("saved");
        let lines: Vec<String> = std::fs::read_to_string(&plain)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        // Line for line, so a marker's line numbers still hold.
        assert_eq!(
            lines,
            [
                "line one",
                "OPENAI_KEY [redacted]",
                "typed [redacted]",
                "AWS_SECRET_ACCESS_KEY=[redacted]",
                "last"
            ]
        );
        assert_eq!(find(&ws, &plain).map(|(_, outside)| outside), Some(false));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&plain).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Not absolute, not a saved output's name, or another workspace's.
        let name = Path::new(&plain).file_name().unwrap().to_str().unwrap();
        assert_eq!(find(&ws, name), None);
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(find(&other, &plain), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn kept_texts_have_their_own_pool_and_replace_by_key() {
        let root = crate::harness::test_dir("spool-kept");
        let cfg = root.join("cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let shell = save(&keep(&ws, false), "shell").expect("saved");
        let first = save_kept(&keep(&ws, false), "s.to-c1", "one").expect("saved");
        let second = save_kept(&keep(&ws, true), "s.to-c1", "two").expect("saved");
        for i in 0..30 {
            save_kept(&keep(&ws, false), &format!("s.to-x{i}"), "x").expect("saved");
        }
        assert!(!Path::new(&first).exists());
        assert!(Path::new(&shell).exists());
        assert_eq!(saved_files(&cfg).len(), 32);
        let found = kept_path(&ws, "s.to-c1").expect("kept");
        assert_eq!(std::fs::read_to_string(&found).unwrap(), "two");
        assert_eq!(find(&ws, &second).map(|(_, outside)| outside), Some(true));
        assert!(holds_outside(&found));
        assert!(!holds_outside(Path::new(&shell)));
        assert!(!holds_outside(&ws.join("kept-1-fetched.txt")));

        prune_pool(&cfg.join(SPOOL_DIR), is_kept_name, 10);
        assert_eq!(saved_files(&cfg).len(), 11);
        assert_eq!(kept_path(&ws, "s.to-c1"), None);
        assert!(kept_path(&ws, "s.to-x29").is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_not_found() {
        let root = crate::harness::test_dir("spool-link");
        let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let saved = save(&keep(&ws, false), "x").expect("saved");
        let outside = root.join("secret.txt");
        std::fs::write(&outside, "not an output").unwrap();
        let link = Path::new(&saved).with_file_name("shell-1-1-0001.txt");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert_eq!(find(&ws, &link.display().to_string()), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_retries_and_gcs_deferred_paths_and_empty_folders() {
        // 1. Retry helper succeeds after transient sharing/permission errors.
        let mut attempts = 0usize;
        let res = remove_file_with_retry_using(|| {
            attempts += 1;
            if attempts < 3 {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        });
        assert!(res.is_ok(), "expected retry to succeed: {res:?}");
        assert_eq!(attempts, 3);

        // 2. Deferred GC queue removes files and cleans up empty workspace folders on prune.
        let root = crate::harness::test_dir("spool-gc");
        let cfg = root.join("cfg");
        let _cfg = crate::perm::ConfigGuard::set(&cfg);
        let stale_dir = cfg.join(SPOOL_DIR).join("stale-ws");
        let empty_dir = cfg.join(SPOOL_DIR).join("already-empty");
        std::fs::create_dir_all(&stale_dir).unwrap();
        std::fs::create_dir_all(&empty_dir).unwrap();
        let locked_file = stale_dir.join("shell-0000000000001-1-0001.txt");
        std::fs::write(&locked_file, "stale output").unwrap();

        enqueue_pending_delete(locked_file.clone());
        prune(&cfg.join(SPOOL_DIR));
        assert!(
            !locked_file.exists(),
            "pending delete should be GC'd on prune"
        );
        assert!(
            !stale_dir.exists(),
            "now-empty workspace spool dir should be removed"
        );
        assert!(
            !empty_dir.exists(),
            "pre-existing empty spool dir should be swept"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn strip_verbatim_and_find_preserve_isolation() {
        assert_eq!(strip_verbatim(r"\\?\C:\work\out.txt"), r"C:\work\out.txt");
        assert_eq!(strip_verbatim("//?/C:/work/out.txt"), "C:/work/out.txt");
        assert_eq!(
            strip_verbatim(r"\\?\UNC\server\share\out.txt"),
            r"\\server\share\out.txt"
        );

        let root = crate::harness::test_dir("spool-verbatim");
        let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
        let ws = root.join("ws");
        let other = root.join("other");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let saved = save(&keep(&ws, false), "hello").expect("saved");
        let prefixed = format!("//?/{saved}");
        let found =
            find(&ws, &prefixed).expect("verbatim path should resolve inside same workspace");
        assert_eq!(found.0, Path::new(&saved).canonicalize().unwrap());
        assert_eq!(find(&other, &prefixed), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
