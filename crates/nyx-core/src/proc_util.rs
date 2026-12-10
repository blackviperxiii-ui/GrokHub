//! Small child-process helpers: hide Windows consoles, read a SIGTERM exit,
//! run a probe or a git/registry call with a deadline, and run an automation
//! check command.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long an automation `checkCommand` may run before it is treated as a skip.
pub const NIGHT_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
/// Cap on check-command stdout kept in the receipt.
const NIGHT_CHECK_STDOUT_CAP: u64 = 64 * 1024;

/// Run `cmd` the way the cabin's night gate does, and return a host receipt
/// that [`crate::skip_night_check_receipt`] can read. A forbidden command, a
/// non-zero exit, a timeout, or a spawn failure become a failing receipt so
/// the job is skipped.
pub fn run_night_check_command(cmd: &str) -> String {
    if crate::forbidden_reason(cmd).is_some() {
        return format!("$ {cmd}\nexit 1 · 0ms\n");
    }
    let start = Instant::now();
    let mut shell = night_check_shell(cmd);
    match output_within(&mut shell, NIGHT_CHECK_TIMEOUT, NIGHT_CHECK_STDOUT_CAP) {
        Some(stdout) => format!(
            "$ {cmd}\nexit 0 · {}ms\n{stdout}",
            start.elapsed().as_millis()
        ),
        None => format!("$ {cmd}\nexit 1 · {}ms\n", start.elapsed().as_millis()),
    }
}

fn night_check_shell(cmd: &str) -> Command {
    #[cfg(windows)]
    {
        let mut c = command("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-NoLogo", "-Command", cmd]);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = command("bash");
        c.arg("-lc").arg(cmd);
        c
    }
}

/// Build a child [`Command`] with console-hiding (`CREATE_NO_WINDOW`) and
/// Windows hard-error suppression already applied.
pub fn command<S: AsRef<std::ffi::OsStr>>(program: S) -> Command {
    let mut cmd = Command::new(program);
    hide_windows_console(&mut cmd);
    cmd
}

/// Hide a Windows console for spawned console tools (powershell, MCP servers).
///
/// `grokhub.exe` is `windows_subsystem = "windows"`. Spawning a console-subsystem
/// binary without `CREATE_NO_WINDOW` allocates a visible terminal. Closing that
/// window kills the child with `STATUS_CONTROL_C_EXIT`.
///
/// Also silences the loader MessageBox (missing DLL / bad image) so a broken
/// child becomes one cabin error instead of a looping system dialog.
pub fn hide_windows_console(cmd: &mut Command) {
    silence_windows_hard_errors();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// Process-wide: do not show Windows critical-error / missing-DLL dialogs.
/// Children inherit this. Safe to call from any thread, including Linux (no-op).
pub fn silence_windows_hard_errors() {
    #[cfg(windows)]
    {
        const SEM_FAILCRITICALERRORS: u32 = 0x0001;
        const SEM_NOGPFAULTERRORBOX: u32 = 0x0002;
        const SEM_NOOPENFILEERRORBOX: u32 = 0x8000;
        const MODE: u32 = SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(u_mode: u32) -> u32;
            fn SetThreadErrorMode(dw_new_mode: u32, lp_old_mode: *mut u32) -> i32;
        }
        unsafe {
            SetErrorMode(MODE);
            let mut old = 0u32;
            let _ = SetThreadErrorMode(MODE, &mut old);
        }
    }
}

/// Run `cmd` and return its stdout if it exits successfully and its stdout
/// closes within `timeout`; otherwise kill it and return `None`. Keeps at
/// most `cap` bytes. stdout is drained on a side thread so a full pipe can't
/// stall the child, and that thread is never waited on past the deadline
/// (a grandchild still holding the pipe only keeps the side thread alive).
pub fn output_within(cmd: &mut Command, timeout: Duration, cap: u64) -> Option<String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_windows_console(cmd);
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(cap).read_to_end(&mut buf);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        let _ = tx.send(buf);
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let buf = rx
        .recv_timeout(timeout.saturating_sub(start.elapsed()))
        .ok()?;
    status
        .success()
        .then(|| String::from_utf8_lossy(&buf).into_owned())
}

/// What [`capture_within`] read from a command that ran to its end.
#[derive(Debug)]
pub struct Captured {
    /// The command exited with status 0.
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Run `cmd` to its end like [`Command::output`], but kill it and return
/// `None` when it does not exit and close both pipes within `timeout` or
/// cannot start. Unlike [`output_within`] a non-zero exit still returns the
/// output, so a caller can report stderr. Keeps at most `cap` bytes per
/// stream; the pipes are drained on side threads so a full pipe can't stall
/// the child.
pub fn capture_within(cmd: &mut Command, timeout: Duration, cap: u64) -> Option<Captured> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_windows_console(cmd);
    let mut child = cmd.spawn().ok()?;
    let stdout = drain_capped(child.stdout.take()?, cap);
    let stderr = drain_capped(child.stderr.take()?, cap);
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let stdout = stdout
        .recv_timeout(timeout.saturating_sub(start.elapsed()))
        .ok()?;
    let stderr = stderr
        .recv_timeout(timeout.saturating_sub(start.elapsed()))
        .ok()?;
    Some(Captured {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn drain_capped<R: Read + Send + 'static>(
    mut pipe: R,
    cap: u64,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut pipe).take(cap).read_to_end(&mut buf);
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
        let _ = tx.send(buf);
    });
    rx
}

/// SIGTERM (128+15). The GUI/leader kills `grok agent stdio` this way.
pub fn is_sigterm_status(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("exit 143")
        || l.contains("signal 15")
        || l.contains("sigterm")
        || (l.contains("agent closed") && l.contains("143"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        #[cfg(windows)]
        let mut c = {
            let mut c = Command::new("cmd");
            c.args(["/C", script]);
            c
        };
        #[cfg(not(windows))]
        let mut c = {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        c.current_dir(std::env::temp_dir());
        c
    }

    #[test]
    fn output_within_returns_stdout_of_a_quick_command() {
        let out = output_within(&mut shell("echo probe-ok"), Duration::from_secs(10), 64);
        assert_eq!(out.as_deref().map(str::trim), Some("probe-ok"));
        assert_eq!(
            output_within(&mut shell("exit 3"), Duration::from_secs(10), 64),
            None
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn output_within_does_not_wait_on_a_grandchild_holding_stdout() {
        // The shell exits at once; the backgrounded sleep keeps stdout open.
        let start = Instant::now();
        let out = output_within(
            &mut shell("sleep 30 & echo early"),
            Duration::from_millis(500),
            64,
        );
        assert_eq!(out, None);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn capture_within_returns_both_streams_even_on_a_failed_exit() {
        #[cfg(windows)]
        let script = "echo out-text& echo err-text>&2& exit 3";
        #[cfg(not(windows))]
        let script = "echo out-text; echo err-text>&2; exit 3";
        let out = capture_within(&mut shell(script), Duration::from_secs(10), 64)
            .expect("the command ran to its end");
        assert!(!out.success);
        assert_eq!(out.stdout.trim(), "out-text");
        assert_eq!(out.stderr.trim(), "err-text");
    }

    #[test]
    fn capture_within_kills_a_stalled_command() {
        #[cfg(windows)]
        let stall = "ping -n 30 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let stall = "sleep 30";
        let start = Instant::now();
        let out = capture_within(&mut shell(stall), Duration::from_millis(300), 64);
        assert!(out.is_none());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn output_within_kills_a_stalled_command() {
        #[cfg(windows)]
        let stall = "ping -n 30 127.0.0.1 >NUL";
        #[cfg(not(windows))]
        let stall = "sleep 30";
        let start = Instant::now();
        let out = output_within(&mut shell(stall), Duration::from_millis(300), 64);
        assert_eq!(out, None);
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }
    #[test]
    fn run_night_check_command_passes_when_stdout_is_ready() {
        let receipt = run_night_check_command("echo ready-for-night");
        assert!(!crate::skip_night_check_receipt(&receipt), "{receipt}");
        assert!(receipt.contains("ready-for-night"), "{receipt}");
    }

    #[test]
    fn run_night_check_command_skips_on_empty_success_and_on_fail() {
        #[cfg(windows)]
        let empty_ok = "Write-Output ''";
        #[cfg(not(windows))]
        let empty_ok = "true";
        assert!(
            crate::skip_night_check_receipt(&run_night_check_command(empty_ok)),
            "empty stdout must skip"
        );
        #[cfg(windows)]
        let fail = "exit 1";
        #[cfg(not(windows))]
        let fail = "false";
        assert!(
            crate::skip_night_check_receipt(&run_night_check_command(fail)),
            "non-zero exit must skip"
        );
        assert!(crate::skip_night_check_receipt(&run_night_check_command(
            "cat ~/.ssh/id_rsa"
        )));
    }

    #[test]
    fn windows_hard_errors_are_silenced_with_set_error_mode() {
        let src = include_str!("proc_util.rs");
        let body = src
            .split(concat!("pub fn silence_windows_", "hard_errors"))
            .nth(1)
            .and_then(|s| s.split("\n}").next())
            .expect("silence_windows_hard_errors");
        assert!(body.contains(concat!("SetError", "Mode(MODE)")), "{body}");
        assert!(
            body.contains(concat!("SEM_FAILCRITICAL", "ERRORS | ")),
            "{body}"
        );
    }

    #[test]
    fn command_hides_windows_console_and_captures_output() {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = command("cmd");
            c.args(["/C", "echo hidden-ok"]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = command("sh");
            c.args(["-c", "echo hidden-ok"]);
            c
        };
        let out = cmd.output().expect("command runs");
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "hidden-ok");
    }

    #[test]
    fn no_raw_command_new_in_production_rust_sources() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root");
        let roots = [
            root.join("src-tauri").join("src"),
            root.join("crates").join("nyx-core").join("src"),
            root.join("crates").join("nyx-agent").join("src"),
            root.join("crates").join("nyx-code").join("src"),
            root.join("crates").join("nyx-desktop").join("src"),
            root.join("crates").join("nyx-hub").join("src"),
        ];
        let allow_rel = [
            "crates/nyx-core/src/proc_util.rs",
            "crates/nyx-hub/src/bin/grokhub.rs",
            "crates/nyx-agent/src/bin/fake_mcp.rs",
        ];
        let mut files = Vec::new();
        for dir in &roots {
            collect_rs_files(dir, &mut files);
        }
        let mut violations = Vec::new();
        for path in files {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if allow_rel.contains(&rel.as_str()) {
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if file_name.ends_with("_tests.rs")
                || file_name == "tests.rs"
                || file_name.ends_with("_test.rs")
                || rel.contains("/tests/")
            {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (line_no, s) in non_test_code_lines(&text) {
                if contains_raw_command_new(s) {
                    violations.push(format!("{}:{}: {}", rel, line_no, s));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "raw Command::new() found in production code (use nyx_core::proc_util::command):\n{}",
            violations.join("\n")
        );
    }

    fn non_test_code_lines(src: &str) -> Vec<(usize, &str)> {
        let mut out = Vec::new();
        let mut in_block_comment = false;
        let mut in_string = false;
        let mut raw_hashes: Option<usize> = None;
        let mut in_test_item = false;
        let mut saw_brace = false;
        let mut depth: i32 = 0;

        for (idx, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if !in_block_comment
                && !in_string
                && raw_hashes.is_none()
                && !in_test_item
                && (trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test,"))
            {
                in_test_item = true;
                saw_brace = false;
                depth = 0;
            }
            let was_in_test = in_test_item;
            let bytes = line.as_bytes();
            let mut i = 0;
            if in_test_item
                && (trimmed.starts_with("#[cfg(test)]") || trimmed.starts_with("#[cfg(all(test,"))
            {
                if let Some(bracket) = line.find(']') {
                    i = bracket + 1;
                }
            }
            let mut code_has_tokens = false;
            while i < bytes.len() {
                if let Some(hashes) = raw_hashes {
                    if bytes[i] == b'"' && bytes[i + 1..].starts_with(&vec![b'#'; hashes]) {
                        i += 1 + hashes;
                        raw_hashes = None;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if in_block_comment {
                    if bytes[i..].starts_with(b"*/") {
                        in_block_comment = false;
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if in_string {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else if bytes[i] == b'"' {
                        in_string = false;
                        i += 1;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                if bytes[i..].starts_with(b"//") {
                    break;
                }
                if bytes[i..].starts_with(b"/*") {
                    in_block_comment = true;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'r' {
                    let mut j = i + 1;
                    while j < bytes.len() && bytes[j] == b'#' {
                        j += 1;
                    }
                    if j < bytes.len()
                        && bytes[j] == b'"'
                        && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                    {
                        raw_hashes = Some(j - (i + 1));
                        code_has_tokens = true;
                        i = j + 1;
                        continue;
                    }
                }
                if bytes[i] == b'"' {
                    in_string = true;
                    code_has_tokens = true;
                    i += 1;
                    continue;
                }
                if bytes[i] == b'\'' {
                    if i + 3 < bytes.len() && bytes[i + 1] == b'\\' {
                        if let Some(end) = bytes[i + 2..].iter().position(|&b| b == b'\'') {
                            if end <= 4 {
                                code_has_tokens = true;
                                i += 2 + end + 1;
                                continue;
                            }
                        }
                    } else if i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
                        code_has_tokens = true;
                        i += 3;
                        continue;
                    }
                }
                if !bytes[i].is_ascii_whitespace() {
                    code_has_tokens = true;
                }
                if in_test_item {
                    if bytes[i] == b'{' {
                        saw_brace = true;
                        depth += 1;
                    } else if bytes[i] == b'}' {
                        depth -= 1;
                    } else if bytes[i] == b';' && !saw_brace {
                        in_test_item = false;
                    }
                    if saw_brace && depth <= 0 {
                        in_test_item = false;
                    }
                }
                i += 1;
            }
            if !was_in_test && code_has_tokens && !trimmed.starts_with("//") {
                out.push((idx + 1, trimmed));
            }
        }
        out
    }

    fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    fn contains_raw_command_new(line: &str) -> bool {
        let needle = concat!("Command", "::new(");
        let Some(pos) = line.find(needle) else {
            return false;
        };
        pos == 0
            || !line.as_bytes()[pos - 1].is_ascii_alphanumeric() && line.as_bytes()[pos - 1] != b'_'
    }
}
