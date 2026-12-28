//! How the system hands out memory, as far as a local model cares: NUMA nodes
//! and Linux transparent huge pages. Read-only: nothing here changes a system
//! setting.

use std::path::Path;

/// Linux transparent huge pages, as the kernel reports them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HugePages {
    /// `always`, `madvise` or `never`.
    pub enabled: String,
    /// When the kernel stops a program to build a huge page: `always`,
    /// `defer`, `defer+madvise`, `madvise` or `never`.
    pub defrag: String,
}

impl HugePages {
    /// The kernel may stop the engine to compact memory while it loads.
    pub fn can_stall(&self) -> bool {
        self.enabled != "never" && self.defrag != "never"
    }
}

/// The choice in brackets: `always [madvise] never` is `madvise`.
fn chosen(text: &str) -> Option<String> {
    let (_, rest) = text.split_once('[')?;
    let (choice, _) = rest.split_once(']')?;
    (!choice.is_empty()).then(|| choice.to_string())
}

/// [`HugePages`] from a `transparent_hugepage` folder.
fn huge_pages_in(dir: &Path) -> Option<HugePages> {
    let read = |name: &str| chosen(&std::fs::read_to_string(dir.join(name)).ok()?);
    Some(HugePages {
        enabled: read("enabled")?,
        defrag: read("defrag")?,
    })
}

/// This machine's setting. `None` off Linux, or on a kernel without it.
pub fn huge_pages() -> Option<HugePages> {
    cfg!(target_os = "linux")
        .then(|| huge_pages_in(Path::new("/sys/kernel/mm/transparent_hugepage")))
        .flatten()
}

/// How many ids a kernel list names: `0-1,4` is 3. `None` when it isn't one.
fn list_len(text: &str) -> Option<u32> {
    text.trim().split(',').try_fold(0u32, |n, part| {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
        n.checked_add(last.checked_sub(first)?.checked_add(1)?)
    })
}

/// NUMA nodes that have CPUs, at least 1. Memory-only nodes don't count: no
/// thread can run there. Linux only, since llama.cpp's `--numa` does nothing
/// on other systems.
pub fn numa_nodes() -> u32 {
    if !cfg!(target_os = "linux") {
        return 1;
    }
    std::fs::read_to_string("/sys/devices/system/node/has_cpu")
        .ok()
        .and_then(|t| list_len(&t))
        .unwrap_or(1)
        .max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bracketed_choice_is_the_setting() {
        let dir = std::env::temp_dir().join(format!("nyx-thp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("enabled"), "[always] madvise never\n").unwrap();
        assert_eq!(huge_pages_in(&dir), None, "half a reading is no reading");
        std::fs::write(
            dir.join("defrag"),
            "always defer [defer+madvise] madvise never\n",
        )
        .unwrap();
        assert_eq!(
            huge_pages_in(&dir),
            Some(HugePages {
                enabled: "always".into(),
                defrag: "defer+madvise".into(),
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_huge_pages_that_are_on_and_defragment_can_stall() {
        let stalls = |enabled: &str, defrag: &str| {
            HugePages {
                enabled: enabled.into(),
                defrag: defrag.into(),
            }
            .can_stall()
        };
        assert!(stalls("always", "always"));
        assert!(stalls("madvise", "madvise"));
        assert!(!stalls("always", "never"));
        assert!(!stalls("never", "always"));
    }

    #[test]
    fn node_lists_count_ranges_and_single_ids() {
        assert_eq!(list_len("0\n"), Some(1));
        assert_eq!(list_len("0-1\n"), Some(2));
        assert_eq!(list_len("0-1,4,6-7\n"), Some(5));
        assert_eq!(list_len("\n"), None);
        assert_eq!(list_len("3-1"), None);
    }
}
