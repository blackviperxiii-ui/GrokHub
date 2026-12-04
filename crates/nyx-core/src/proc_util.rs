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
        let mut c = Command::new("powershell.exe");
        c.args(["-NoProfile", "-NonInteractive", "-NoLogo", "-Command", cmd]);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("bash");
        c.arg("-lc").arg(cmd);
        c
    }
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
}
