//! Shell and temp helpers that stay one line on sh and PowerShell.
//!
//! PowerShell's `echo` (Write-Output) prints each bare argument on its own
//! line, which broke Windows CI when tests expected a single phrase
//! (`echo 2 tests failed` → three lines). Quote through these helpers
//! instead of pasting raw shell into the test.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SERIAL: AtomicU64 = AtomicU64::new(0);

fn next_serial() -> u64 {
    SERIAL.fetch_add(1, Ordering::Relaxed)
}

/// `echo '<text>'` — one line on both `sh -c` and `powershell -Command`.
///
/// `text` must not contain a single quote: POSIX and PowerShell escape that
/// character differently, so a shared string cannot quote both.
pub fn echo_line(text: &str) -> String {
    assert!(
        !text.contains('\''),
        "echo_line text must not contain a single quote; got {text:?}"
    );
    format!("echo '{text}'")
}

/// Echo `text` on one line, then exit with `code` (for a failing command gate).
pub fn fail_with(text: &str, code: i32) -> String {
    format!("{}; exit {code}", echo_line(text))
}

/// A fresh empty directory under the OS temp dir (never hardcoded `/tmp`).
pub fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "grokhub-test-{tag}-{}-{}",
        std::process::id(),
        next_serial()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        panic!("tmp_dir create {dir:?}: {e}");
    }
    dir
}

/// `name` under a fresh [`tmp_dir`]. Uses [`PathBuf::join`] (platform separator).
pub fn tmp_path(tag: &str, name: &str) -> PathBuf {
    tmp_dir(tag).join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_line_quotes_the_whole_phrase() {
        assert_eq!(echo_line("2 tests failed"), "echo '2 tests failed'");
        assert_eq!(echo_line("score 4180"), "echo 'score 4180'");
        assert_eq!(echo_line("IMAGINE: out.png"), "echo 'IMAGINE: out.png'");
    }

    #[test]
    fn fail_with_echoes_then_exits() {
        assert_eq!(
            fail_with("2 tests failed", 3),
            "echo '2 tests failed'; exit 3"
        );
    }

    #[test]
    #[should_panic(expected = "single quote")]
    fn echo_line_rejects_a_single_quote() {
        let _ = echo_line("it's");
    }

    #[test]
    fn tmp_path_joins_with_the_platform_separator() {
        let p = tmp_path("shell-helper", "out.png");
        assert!(p.ends_with("out.png"));
        assert!(p
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("grokhub-test-shell-helper-"));
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
