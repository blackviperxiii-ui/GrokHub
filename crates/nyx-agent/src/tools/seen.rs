//! What each chat last saw of a file: a hash of the bytes `read_file` showed
//! or an edit wrote. The tools that change files refuse one that changed on
//! disk since then (the person, a helper or a command edited it), so an
//! edit never lands on text the model has not seen. A file the chat never
//! read has no entry and always passes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use sha2::{Digest as ShaDigest, Sha256};

/// Past this many entries the least recently used entry is evicted. That only
/// lets a stale edit through; it never refuses a good one.
const MAX_ENTRIES: usize = 4_096;

/// Length + SHA-256 fingerprint of a file's contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileHash {
    len: u64,
    sha256: [u8; 32],
}

fn digest_bytes(bytes: &[u8]) -> FileHash {
    let sha256: [u8; 32] = Sha256::digest(bytes).into();
    FileHash {
        len: bytes.len() as u64,
        sha256,
    }
}

type Key = (String, PathBuf);

#[derive(Default)]
struct SeenMap {
    /// File fingerprint and the clock value of its last use.
    entries: HashMap<Key, (FileHash, u64)>,
    clock: u64,
}

impl SeenMap {
    fn get(&mut self, key: &Key) -> Option<FileHash> {
        let entry = self.entries.get_mut(key)?;
        self.clock += 1;
        entry.1 = self.clock;
        Some(entry.0)
    }

    fn insert(&mut self, key: Key, hash: FileHash) {
        if self.entries.len() >= MAX_ENTRIES && !self.entries.contains_key(&key) {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.clock += 1;
        self.entries.insert(key, (hash, self.clock));
    }
}

static SEEN: LazyLock<Mutex<SeenMap>> = LazyLock::new(Mutex::default);
static MISSING_SESSION_DIAGNOSTICS: AtomicU64 = AtomicU64::new(0);

/// Number of missing/empty-session diagnostics recorded (tests & debug checks).
#[cfg(test)]
pub(crate) fn missing_session_diagnostics() -> u64 {
    MISSING_SESSION_DIAGNOSTICS.load(Ordering::Relaxed)
}

/// The key for `path` in `session`'s chat. No session, or an empty one (a
/// bare loop, most tests), records and refuses nothing, and logs a debug error
/// so accidental missing-session wiring is caught during development. The path
/// is the real one, so `README.md` and `readme.md` on a case-blind disk, or a
/// path through a link, are one file.
fn key(session: Option<&str>, path: &Path) -> Option<Key> {
    let Some(chat) = session.filter(|s| !s.is_empty()) else {
        MISSING_SESSION_DIAGNOSTICS.fetch_add(1, Ordering::Relaxed);
        #[cfg(debug_assertions)]
        eprintln!(
            "debug error: tools::seen called without a session for {}; stale-file tracking skipped",
            path.display()
        );
        return None;
    };
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    Some((chat.to_string(), real))
}

fn seen(key: &Key) -> Option<FileHash> {
    let mut map = SEEN.lock().unwrap_or_else(|err| err.into_inner());
    map.get(key)
}

/// Record that `session`'s chat now knows `path` as `bytes`.
pub(crate) fn note(session: Option<&str>, path: &Path, bytes: &[u8]) {
    let Some(key) = key(session, path) else {
        return;
    };
    let mut map = SEEN.lock().unwrap_or_else(|err| err.into_inner());
    map.insert(key, digest_bytes(bytes));
}

/// Forget what `session`'s chat saw at `path`: the file is gone, and one made
/// there later is not the one it read.
pub(crate) fn forget(session: Option<&str>, path: &Path) {
    let Some(key) = key(session, path) else {
        return;
    };
    let mut map = SEEN.lock().unwrap_or_else(|err| err.into_inner());
    map.entries.remove(&key);
}

/// True when the chat saw `path` and it now holds other bytes than `bytes`.
pub(crate) fn changed(session: Option<&str>, path: &Path, bytes: &[u8]) -> bool {
    key(session, path)
        .and_then(|key| seen(&key))
        .is_some_and(|hash| hash != digest_bytes(bytes))
}

/// [`changed`] for what is on disk now. The file is read only when the chat
/// saw it; one that is gone has nothing to overwrite.
pub(crate) fn changed_on_disk(session: Option<&str>, path: &Path) -> bool {
    let Some(hash) = key(session, path).and_then(|key| seen(&key)) else {
        return false;
    };
    std::fs::read(path).is_ok_and(|bytes| digest_bytes(&bytes) != hash)
}

/// What follows the path in [`refusal`].
const STALE: &str = " changed since you last read it (the person, a helper or a command edited it). Nothing was changed: read it again with read_file, then edit what is there now.";

/// The answer to an edit of a file that changed since the chat saw it.
pub(crate) fn refusal(raw: &str) -> String {
    format!("{raw}{STALE}")
}

/// Whether an edit's answer is [`refusal`]: the file changed on disk, so the
/// chat's next read of it is new work, not a repeat.
pub(crate) fn is_refusal(text: &str) -> bool {
    super::without_error_line(text)
        .lines()
        .next()
        .is_some_and(|line| line.ends_with(STALE))
}

/// After a PostToolUse hook ran on a file change: a formatter may have
/// rewritten the files, so what is on disk now is what the chat's next edit
/// starts from.
pub(crate) fn after_hook(session: &str, workspace: &Path, name: &str, arguments: &str) {
    for raw in super::file_ops::changed_paths_in(name, arguments) {
        let Ok(path) = super::reach(workspace, &raw) else {
            continue;
        };
        if let Ok(bytes) = std::fs::read(&path) {
            note(Some(session), &path, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_hash(n: u64) -> FileHash {
        digest_bytes(&n.to_le_bytes())
    }

    #[test]
    fn encoding_seen_evicts_only_the_least_recently_used_entry() {
        let mut map = SeenMap::default();
        let k = |i: usize| -> Key { ("chat".into(), PathBuf::from(format!("/home/user/{i}.txt"))) };
        for i in 0..4096 {
            map.insert(k(i), test_hash(i as u64));
        }
        assert_eq!(map.get(&k(0)), Some(test_hash(0)));
        map.insert(k(1), test_hash(100));
        assert_eq!(map.entries.len(), 4096);

        map.insert(k(4096), test_hash(4096));
        assert_eq!(map.entries.len(), 4096);
        assert_eq!(map.get(&k(2)), None);
        assert_eq!(map.get(&k(0)), Some(test_hash(0)));
        assert_eq!(map.get(&k(1)), Some(test_hash(100)));
        assert_eq!(map.get(&k(3)), Some(test_hash(3)));
        assert_eq!(map.get(&k(4095)), Some(test_hash(4095)));
        assert_eq!(map.get(&k(4096)), Some(test_hash(4096)));

        map.insert(k(4097), test_hash(4097));
        assert_eq!(map.entries.len(), 4096);
        assert_eq!(map.get(&k(4)), None);
        assert_eq!(map.get(&k(3)), Some(test_hash(3)));
    }

    #[test]
    fn stale_hash_uses_length_and_sha256_and_missing_session_records_debug_diagnostic() {
        let a = digest_bytes(b"hello world");
        let b = digest_bytes(b"hello worle");
        assert_eq!(a.len, 11);
        assert_eq!(b.len, 11);
        assert_ne!(a.sha256, b.sha256);
        assert_ne!(a, b);
        assert_ne!(digest_bytes(b"").len, digest_bytes(b"x").len);

        let before = missing_session_diagnostics();
        let path = Path::new("/home/user/seen-debug-check/a.txt");
        note(None, path, b"abc");
        assert!(!changed(Some(""), path, b"def"));
        assert!(missing_session_diagnostics() >= before + 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_reached_through_a_link_is_one_file() {
        let root = crate::harness::test_dir("seen-link");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let file = root.join("real").join("a.txt");
        std::fs::write(&file, "one\n").unwrap();
        note(
            Some("seen-link"),
            &root.join("link").join("a.txt"),
            b"one\n",
        );
        assert!(changed(Some("seen-link"), &file, b"two\n"));
        assert!(!changed(Some("seen-link"), &file, b"one\n"));
        std::fs::write(&file, "two\n").unwrap();
        assert!(changed_on_disk(
            Some("seen-link"),
            &root.join("link").join("a.txt")
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_a_chat_that_saw_other_bytes_counts_a_change() {
        let path = Path::new("/home/user/seen-unit/a.txt");
        note(Some("seen-unit"), path, b"one\n");
        assert!(!changed(Some("seen-unit"), path, b"one\n"));
        assert!(changed(Some("seen-unit"), path, b"two\n"));
        assert!(!changed(Some("seen-unit-other"), path, b"two\n"));
        assert!(!changed(None, path, b"two\n"));
        note(Some(""), path, b"x");
        assert!(!changed(Some(""), path, b"two\n"));
        assert_eq!(
            refusal("a.txt"),
            "a.txt changed since you last read it (the person, a helper or a command edited it). Nothing was changed: read it again with read_file, then edit what is there now."
        );
        assert!(is_refusal(&format!("{}\nhook note", refusal("a.txt"))));
        assert!(!is_refusal(
            "The string to replace was not found in the file"
        ));
    }
}
