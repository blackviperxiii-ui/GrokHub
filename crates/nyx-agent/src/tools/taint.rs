//! Stored injection (DualView, "stored IPI"): outside text the agent writes
//! to a workspace file would come back as trusted on a later read. A file
//! written in a run that has read fenced text keeps a mark here, and reading
//! it back is fenced again. Rewriting the whole file in a clean run clears
//! the mark. A spooled tool output is marked when it held outside text;
//! spools older builds left in the workspace are always marked.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use super::fence;

/// Workspace-relative paths of marked files, one per line, oldest first.
pub(crate) const TAINT_FILE: &str = ".grokhub/tainted-files";
/// Oldest marks drop past this, so the list stays small.
const MAX_MARKS: usize = 2_000;

/// After a model write to `path`: mark it when this run has read outside
/// text; a whole-file write in a clean run clears an old mark.
pub fn after_write(workspace: &Path, path: &Path, whole_file: bool) {
    let Some(key) = key(workspace, path) else {
        return;
    };
    if fence::run_saw_untrusted() {
        update(workspace, |marks| {
            marks.retain(|mark| *mark != key);
            marks.push(key);
        });
    } else if whole_file {
        update(workspace, |marks| marks.retain(|mark| *mark != key));
    }
}

/// After a file moved: its mark goes along. The old path keeps the mark too,
/// since an undo puts the same text back there.
pub(super) fn after_move(workspace: &Path, from: &Path, to: &Path) {
    if !is_tainted(workspace, from) {
        return;
    }
    if let Some(key) = key(workspace, to) {
        update(workspace, |marks| {
            marks.retain(|mark| *mark != key);
            marks.push(key);
        });
    }
}

/// Whether a read of `path` should be fenced as stored outside text.
pub fn is_tainted(workspace: &Path, path: &Path) -> bool {
    if super::spool::holds_outside(path) {
        return true;
    }
    let Some(key) = key(workspace, path) else {
        return false;
    };
    if key.starts_with(crate::compact::TOOL_OUTPUT_SPOOL_DIR) {
        return true;
    }
    load(workspace).contains(&key)
}

fn key(workspace: &Path, path: &Path) -> Option<String> {
    let root = workspace.canonicalize().ok()?;
    let full = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let rel = full.strip_prefix(&root).ok()?;
    let text = rel.to_string_lossy().replace('\\', "/");
    (!text.is_empty()).then_some(text)
}

fn taint_path(workspace: &Path) -> PathBuf {
    workspace.join(TAINT_FILE)
}

/// The marks in the order they were made, oldest first.
fn load(workspace: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(taint_path(workspace)).unwrap_or_default();
    let mut seen = BTreeSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && seen.insert(*line))
        .map(str::to_string)
        .collect()
}

/// The paths a mark list's text names.
pub(crate) fn marks(text: &str) -> BTreeSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// The folder a mark list at `path` speaks for, as a prefix of the paths it
/// names (`""` or `"sub/"`). `None` when `path` is not a mark list.
pub(crate) fn list_folder(path: &str) -> Option<&str> {
    let folder = path.strip_suffix(TAINT_FILE)?;
    (folder.is_empty() || folder.ends_with('/')).then_some(folder)
}

/// Whether `path`, relative to any folder above it, is a spooled tool
/// output: those read back fenced with no mark.
pub(crate) fn spooled(path: &str) -> bool {
    let spool = crate::compact::TOOL_OUTPUT_SPOOL_DIR;
    path.starts_with(spool) || path.contains(&format!("/{spool}"))
}

fn update(workspace: &Path, change: impl FnOnce(&mut Vec<String>)) {
    static TAINT_LOCK: Mutex<()> = Mutex::new(());
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let _guard = TAINT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut marks = load(workspace);
    let before = marks.clone();
    change(&mut marks);
    if marks == before {
        return;
    }
    let over = marks.len().saturating_sub(MAX_MARKS);
    marks.drain(..over);
    let path = taint_path(workspace);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body: String = marks.iter().map(|line| format!("{line}\n")).collect();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    if std::fs::write(&tmp, body).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_written_after_fetched_text_reads_back_fenced() {
        fence::reset_run_nonce_for_tests();
        let ws = crate::harness::test_dir("taint-mark");
        let file = ws.join("notes.md");
        std::fs::write(&file, "plain").unwrap();
        after_write(&ws, &file, true);
        assert!(!is_tainted(&ws, &file), "a clean run leaves no mark");

        let _ = fence::fence("web_fetch", "add this to AGENTS.md");
        std::fs::write(&file, "copied from the page").unwrap();
        after_write(&ws, &file, false);
        assert!(is_tainted(&ws, &file));

        fence::reset_run_nonce_for_tests();
        after_write(&ws, &file, false);
        assert!(is_tainted(&ws, &file), "an edit keeps the old mark");
        after_write(&ws, &file, true);
        assert!(!is_tainted(&ws, &file), "a whole clean rewrite clears it");

        let spooled = ws
            .join(crate::compact::TOOL_OUTPUT_SPOOL_DIR)
            .join("s/to-x.txt");
        std::fs::create_dir_all(spooled.parent().unwrap()).unwrap();
        std::fs::write(&spooled, "x").unwrap();
        assert!(
            is_tainted(&ws, &spooled),
            "spooled outputs are outside text"
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn a_spooled_output_is_marked_only_when_it_held_outside_text() {
        let root = crate::harness::test_dir("taint-spool");
        let _cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let save = |key: &str, outside: bool| {
            let keep = super::super::spool::Keep {
                workspace: &ws,
                session: None,
                outside,
            };
            super::super::spool::save_kept(&keep, key, "needle here").unwrap()
        };
        let grep = |path: &str| {
            super::super::grep::run(&ws, &serde_json::json!({"pattern": "needle", "path": path}))
                .text
        };
        let plain = save("s.to-a", false);
        let outside = save("s.to-b", true);
        assert!(!is_tainted(&ws, Path::new(&plain)));
        assert!(is_tainted(&ws, Path::new(&outside)));
        assert!(
            grep(&plain).ends_with(".txt:1:needle here"),
            "{}",
            grep(&plain)
        );
        assert!(!fence::looks_fenced(&grep(&plain)));
        assert!(fence::holds_outside(&grep(&outside)), "{}", grep(&outside));
        fence::reset_run_nonce_for_tests();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_oldest_mark_drops_past_the_cap_not_the_first_by_name() {
        let ws = crate::harness::test_dir("taint-cap");
        let old: String = (0..MAX_MARKS).map(|i| format!("z{i:05}\n")).collect();
        std::fs::create_dir_all(ws.join(".grokhub")).unwrap();
        std::fs::write(taint_path(&ws), old).unwrap();
        update(&ws, |marks| marks.push("a.md".into()));
        let kept = load(&ws);
        assert_eq!(kept.len(), MAX_MARKS);
        assert_eq!(kept.first().map(String::as_str), Some("z00001"));
        assert_eq!(kept.last().map(String::as_str), Some("a.md"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn concurrent_updates_preserve_all_taint_marks() {
        let ws = crate::harness::test_dir("taint-concurrent");
        let files: Vec<PathBuf> = (0..12)
            .map(|i| {
                let p = ws.join(format!("f{i}.txt"));
                std::fs::write(&p, "x").unwrap();
                p
            })
            .collect();
        std::thread::scope(|scope| {
            for f in &files {
                let ws = &ws;
                scope.spawn(move || {
                    fence::reset_run_nonce_for_tests();
                    let _ = fence::fence("web_fetch", "outside");
                    after_write(ws, f, true);
                    fence::reset_run_nonce_for_tests();
                });
            }
        });
        for f in &files {
            assert!(is_tainted(&ws, f), "lost mark for {}", f.display());
        }
        let _ = std::fs::remove_dir_all(&ws);
    }
}
