//! What Print Lab worked out from a file, kept until the file changes.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// A file changed this recently may change again without its time moving on a
/// disk with coarse timestamps (FAT keeps two seconds), so it isn't kept yet.
const SETTLED: Duration = Duration::from_secs(2);

/// Which contents of a file a value came from.
#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    modified: SystemTime,
    len: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok().filter(|m| m.is_file())?;
        Some(Self {
            path: path.to_path_buf(),
            modified: meta.modified().ok()?,
            len: meta.len(),
        })
    }

    /// False for a time in the future too, which says nothing about age.
    fn settled(&self) -> bool {
        self.modified.elapsed().is_ok_and(|age| age >= SETTLED)
    }
}

/// The last few values read from files, least recently used first.
pub(super) struct FileCache<T> {
    entries: Mutex<VecDeque<(Stamp, Arc<T>)>>,
    room: usize,
}

impl<T> FileCache<T> {
    pub(super) const fn new(room: usize) -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            room,
        }
    }

    fn entries(&self) -> MutexGuard<'_, VecDeque<(Stamp, Arc<T>)>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The value for this file, from `load` when the file is new or changed.
    /// A failed load isn't kept, and nor is one the file changed under.
    pub(super) fn get(
        &self,
        path: &Path,
        load: impl FnOnce() -> Result<T, String>,
    ) -> Result<Arc<T>, String> {
        let before = Stamp::of(path);
        if let Some(stamp) = &before {
            let mut entries = self.entries();
            let found = entries.iter().position(|(kept, _)| kept == stamp);
            if let Some(hit) = found.and_then(|at| entries.remove(at)) {
                let value = hit.1.clone();
                entries.push_back(hit);
                return Ok(value);
            }
        }
        // Other files stay readable while this one is parsed.
        let value = Arc::new(load()?);
        if let Some(stamp) = before.filter(|s| s.settled() && Stamp::of(path).as_ref() == Some(s)) {
            let mut entries = self.entries();
            entries.retain(|(kept, _)| kept.path != stamp.path);
            while entries.len() >= self.room {
                entries.pop_front();
            }
            entries.push_back((stamp, value.clone()));
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Bench {
        dir: PathBuf,
        cache: FileCache<String>,
        loads: Cell<usize>,
    }

    impl Bench {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "print-lab-file-cache-{name}-{}-{}",
                std::process::id(),
                nyx_core::now_ms()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self {
                dir,
                cache: FileCache::new(2),
                loads: Cell::new(0),
            }
        }

        /// Write a file last changed `age` seconds ago.
        fn put(&self, name: &str, text: &str, age: u64) -> PathBuf {
            let path = self.dir.join(name);
            fs::write(&path, text).unwrap();
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age))
                .unwrap();
            path
        }

        fn read(&self, path: &Path) -> Result<String, String> {
            let load = || {
                self.loads.set(self.loads.get() + 1);
                fs::read_to_string(path).map_err(|e| e.to_string())
            };
            self.cache.get(path, load).map(|v| v.to_string())
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn an_unchanged_file_is_read_once_and_a_changed_one_again() {
        let b = Bench::new("change");
        let path = b.put("a", "one", 60);
        assert_eq!(b.read(&path).unwrap(), "one");
        assert_eq!(b.read(&path).unwrap(), "one");
        assert_eq!(b.loads.get(), 1);
        // The same length at another time, then another length.
        b.put("a", "two", 30);
        assert_eq!(b.read(&path).unwrap(), "two");
        b.put("a", "three", 30);
        assert_eq!(b.read(&path).unwrap(), "three");
        assert_eq!(b.loads.get(), 3);
    }

    #[test]
    fn a_file_still_being_written_is_not_kept() {
        let b = Bench::new("fresh");
        let path = b.put("a", "one", 0);
        b.read(&path).unwrap();
        b.read(&path).unwrap();
        assert_eq!(b.loads.get(), 2);
    }

    #[test]
    fn a_missing_file_fails_each_time_and_a_deleted_one_is_not_served() {
        let b = Bench::new("gone");
        let path = b.put("a", "one", 60);
        assert_eq!(b.read(&path).unwrap(), "one");
        fs::remove_file(&path).unwrap();
        assert!(b.read(&path).is_err());
        assert!(b.read(&path).is_err());
        assert_eq!(b.loads.get(), 3);
    }

    #[test]
    fn the_least_recently_used_file_goes_first() {
        let b = Bench::new("room");
        let [one, two, three] = ["a", "b", "c"].map(|n| b.put(n, n, 60));
        for path in [&one, &two, &one, &three] {
            b.read(path).unwrap();
        }
        assert_eq!(b.loads.get(), 3);
        b.read(&one).unwrap();
        assert_eq!(b.loads.get(), 3);
        b.read(&two).unwrap();
        assert_eq!(b.loads.get(), 4);
    }
}
