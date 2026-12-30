//! One mutex per real file, so two spellings of a path (a link, `..`, another
//! case on a case-blind disk) wait for each other. The map lock is not held
//! while the file lock is.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

type Locks = HashMap<PathBuf, Arc<Mutex<()>>>;

fn locks() -> &'static Mutex<Locks> {
    static LOCKS: OnceLock<Mutex<Locks>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Shrink the lock map once capacity exceeds this threshold and at least 3/4 of
/// slots are idle after pruning.
const SHRINK_CAPACITY_THRESHOLD: usize = 64;

/// The lock for `path`. Locks nobody holds or waits for are dropped first:
/// clones are only made under the map lock, so a count of 1 is the map's own.
fn lock_for(map: &mut Locks, key: PathBuf) -> Arc<Mutex<()>> {
    map.retain(|_, lock| Arc::strong_count(lock) > 1);
    if map.capacity() > SHRINK_CAPACITY_THRESHOLD && map.len().saturating_mul(4) < map.capacity() {
        map.shrink_to(map.len().saturating_add(16).max(32));
    }
    map.entry(key).or_default().clone()
}

pub fn with_file_lock<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    with_file_locks([path], f)
}

/// Runs `f` with every file in `paths` locked. The locks are taken in one
/// order whatever order the paths come in, so two calls never wait for each
/// other.
pub fn with_file_locks<'a, T>(
    paths: impl IntoIterator<Item = &'a Path>,
    f: impl FnOnce() -> T,
) -> T {
    // Resolved before the map is locked: a hung network folder must not hold
    // up edits elsewhere.
    let keys: BTreeSet<PathBuf> = paths.into_iter().map(super::canonical_prefix).collect();
    let mutexes: Vec<_> = {
        let mut map = locks().lock().unwrap_or_else(|err| err.into_inner());
        keys.into_iter()
            .map(|key| lock_for(&mut map, key))
            .collect()
    };
    let _guards: Vec<_> = mutexes
        .iter()
        .map(|mutex| mutex.lock().unwrap_or_else(|err| err.into_inner()))
        .collect();
    f()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed(map: &mut Locks, path: &Path) -> Arc<Mutex<()>> {
        lock_for(map, super::super::canonical_prefix(path))
    }

    #[test]
    fn spellings_of_one_file_share_a_lock_before_and_after_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let plain = dir.path().join("a.txt");
        let dotted = dir.path().join("sub").join("..").join("a.txt");
        let mut map = Locks::new();
        let first = keyed(&mut map, &plain);
        assert!(Arc::ptr_eq(&first, &keyed(&mut map, &dotted)));
        std::fs::write(&plain, "x").unwrap();
        assert!(Arc::ptr_eq(&first, &keyed(&mut map, &dotted)));
        let other = keyed(&mut map, &dir.path().join("b.txt"));
        assert!(!Arc::ptr_eq(&first, &other));
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_edits_through_a_link_lose_no_update() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let file = real.join("count.txt");
        std::fs::write(&file, "0").unwrap();
        std::thread::scope(|scope| {
            for path in [file.clone(), link.join("count.txt")] {
                scope.spawn(move || {
                    for _ in 0..50 {
                        with_file_lock(&path, || {
                            let n: u32 = std::fs::read_to_string(&path).unwrap().parse().unwrap();
                            std::thread::sleep(std::time::Duration::from_micros(100));
                            std::fs::write(&path, (n + 1).to_string()).unwrap();
                        });
                    }
                });
            }
        });
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "100");
    }

    #[test]
    fn overlapping_sets_of_files_never_deadlock() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let total = Mutex::new(0);
        std::thread::scope(|scope| {
            for set in [[&a, &b], [&b, &a], [&a, &a]] {
                let total = &total;
                scope.spawn(move || {
                    for _ in 0..200 {
                        with_file_locks(set.map(|path| path.as_path()), || {
                            *total.lock().unwrap() += 1;
                        });
                    }
                });
            }
        });
        assert_eq!(*total.lock().unwrap(), 600);
    }

    #[test]
    fn locks_nobody_holds_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut map = Locks::new();
        let held = keyed(&mut map, &dir.path().join("held"));
        for i in 0..10 {
            drop(keyed(&mut map, &dir.path().join(i.to_string())));
        }
        assert_eq!(map.len(), 2);
        assert!(Arc::ptr_eq(
            &held,
            &keyed(&mut map, &dir.path().join("held"))
        ));
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn lock_map_shrinks_capacity_after_burst_clears() {
        let dir = tempfile::tempdir().unwrap();
        let mut map = Locks::new();
        let burst: Vec<_> = (0..512)
            .map(|i| keyed(&mut map, &dir.path().join(format!("f{i}.txt"))))
            .collect();
        let peak_capacity = map.capacity();
        assert!(peak_capacity >= 512, "peak_capacity={peak_capacity}");
        drop(burst);

        let _one = keyed(&mut map, &dir.path().join("single.txt"));
        assert_eq!(map.len(), 1);
        assert!(
            map.capacity() < peak_capacity,
            "expected map capacity to shrink from {peak_capacity}, got {}",
            map.capacity()
        );
    }
}
