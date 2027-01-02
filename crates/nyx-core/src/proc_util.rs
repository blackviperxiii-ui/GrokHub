//! Small child-process helpers: hide Windows consoles, read a SIGTERM exit,
//! run a probe or a git/registry call with a deadline, and run an automation
//! check command.

use std::io::Read;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// How long an automation `checkCommand` may run before it is treated as a skip.
pub const NIGHT_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
/// Cap on check-command stdout kept in the receipt.
const NIGHT_CHECK_STDOUT_CAP: u64 = 64 * 1024;

/// Run `cmd` the way the cabin's night gate does, and return a host receipt
/// that [`crate::skip_night_check_receipt`] can read. A non-zero exit, a
/// timeout, or a spawn failure become a failing receipt so the job is
/// skipped, keeping the exit code and what stderr said.
pub fn run_night_check_command(cmd: &str) -> String {
    let start = Instant::now();
    let mut shell = night_check_shell(cmd);
    let ran = run_raw_with(
        &mut shell,
        NIGHT_CHECK_TIMEOUT,
        NIGHT_CHECK_STDOUT_CAP,
        || false,
        None,
        false,
    );
    let ms = start.elapsed().as_millis();
    let (code, why) = match ran {
        RawOutcome::Completed(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return format!("$ {cmd}\nexit 0 · {ms}ms\n{stdout}");
        }
        RawOutcome::Completed(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let code = match out.status.code() {
                // PowerShell exits 1 for a command it can't find.
                Some(_) if cfg!(windows) && stderr.contains("CommandNotFoundException") => {
                    crate::automation_preflight::COMMAND_NOT_FOUND
                }
                Some(code) if code > 0 => code,
                _ => 1,
            };
            (code, stderr)
        }
        RawOutcome::TimedOut | RawOutcome::Cancelled => (
            1,
            format!("no answer in {} seconds", NIGHT_CHECK_TIMEOUT.as_secs()),
        ),
        RawOutcome::Failed(err) => (1, format!("the shell did not start: {err}")),
    };
    if why.is_empty() {
        format!("$ {cmd}\nexit {code} · {ms}ms\n")
    } else {
        format!("$ {cmd}\nexit {code} · {ms}ms\n[stderr]\n{why}")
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
        if let Some(path) = path_with_user_bins() {
            c.env("PATH", path);
        }
        c
    }
}

/// PATH with the usual Homebrew and user bin folders after it. An app
/// started from the desktop often lacks them, and `bash -lc` does not read
/// the zsh profile that adds them.
#[cfg(not(windows))]
fn path_with_user_bins() -> Option<std::ffi::OsString> {
    let now = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(&now).collect();
    let mut extra = vec![
        std::path::PathBuf::from("/opt/homebrew/bin"),
        "/usr/local/bin".into(),
    ];
    if let Some(home) = crate::user_home() {
        extra.push(home.join(".local/bin"));
    }
    for dir in extra {
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()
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
    no_window(cmd);
}

/// The Windows process creation flag that starts a program with no console.
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where Windows process creation flags are set.
pub(crate) trait CreationFlags {
    fn set_creation_flags(&mut self, flags: u32);
}

impl CreationFlags for Command {
    fn set_creation_flags(&mut self, flags: u32) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = flags;
    }
}

pub(crate) fn no_window(cmd: &mut impl CreationFlags) {
    cmd.set_creation_flags(CREATE_NO_WINDOW);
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

#[cfg(unix)]
pub(crate) fn isolate_process_tree(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and runs only in the forked child.
    // The new session leader's process group ID equals the child PID.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
pub(crate) fn isolate_process_tree(_cmd: &mut Command) {}

#[cfg(unix)]
pub(crate) struct TreeGuard {
    pgid: i32,
    armed: bool,
}

#[cfg(unix)]
impl TreeGuard {
    pub(crate) fn attach(child: &std::process::Child) -> Self {
        let pgid = i32::try_from(child.id()).unwrap_or(0);
        Self {
            pgid,
            armed: pgid > 1,
        }
    }

    pub(crate) fn kill_now(&mut self) {
        if self.armed {
            self.armed = false;
            unsafe {
                libc::killpg(self.pgid, libc::SIGKILL);
            }
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for TreeGuard {
    fn drop(&mut self) {
        self.kill_now();
    }
}

#[cfg(windows)]
pub(crate) struct TreeGuard {
    job: windows_sys::Win32::Foundation::HANDLE,
    armed: bool,
}

#[cfg(windows)]
impl TreeGuard {
    pub(crate) fn attach(child: &std::process::Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Self {
                    job: std::ptr::null_mut(),
                    armed: false,
                };
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const _,
                u32::try_from(std::mem::size_of_val(&limits)).unwrap_or(u32::MAX),
            );
            if set == 0 || AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
                CloseHandle(job);
                return Self {
                    job: std::ptr::null_mut(),
                    armed: false,
                };
            }
            Self { job, armed: true }
        }
    }

    pub(crate) fn kill_now(&mut self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if self.armed && !self.job.is_null() {
            self.armed = false;
            unsafe {
                TerminateJobObject(self.job, 1);
            }
        }
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(windows)]
impl Drop for TreeGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        self.kill_now();
        if !self.job.is_null() {
            unsafe {
                CloseHandle(self.job);
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) struct TreeGuard;

#[cfg(not(any(unix, windows)))]
impl TreeGuard {
    pub(crate) fn attach(_child: &std::process::Child) -> Self {
        Self
    }

    pub(crate) fn kill_now(&mut self) {}

    pub(crate) fn disarm(&mut self) {}
}

/// Run `cmd` and return its stdout if it exits successfully and its stdout
/// closes within `timeout`; otherwise kill its process tree and return `None`.
/// Keeps at most `cap` bytes. stdout is drained on a side thread so a full pipe
/// can't stall the child; on timeout or pipe-drain timeout the process group
/// (Unix) or Job Object (Windows) is killed so grandchildren and drain threads exit.
pub fn output_within(cmd: &mut Command, timeout: Duration, cap: u64) -> Option<String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_windows_console(cmd);
    isolate_process_tree(cmd);
    let mut child = cmd.spawn().ok()?;
    let mut tree = TreeGuard::attach(&child);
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
                stop(child, &mut tree);
                return None;
            }
        }
    };
    let Ok(buf) = rx.recv_timeout(timeout.saturating_sub(start.elapsed())) else {
        tree.kill_now();
        return None;
    };
    tree.disarm();
    status
        .success()
        .then(|| String::from_utf8_lossy(&buf).into_owned())
}

/// What [`capture_within`] read from a command that ran to its end.
#[derive(Debug)]
pub struct Captured {
    /// The command exited with status 0.
    pub success: bool,
    /// The exit code; `None` when a signal ended the command (Unix).
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Run `cmd` to its end like [`Command::output`], but kill its process tree and
/// return `None` when it does not exit and close both pipes within `timeout` or
/// cannot start. Unlike [`output_within`] a non-zero exit still returns the
/// output, so a caller can report stderr. Keeps at most `cap` bytes per
/// stream; the pipes are drained on side threads so a full pipe can't stall
/// the child.
pub fn capture_within(cmd: &mut Command, timeout: Duration, cap: u64) -> Option<Captured> {
    match capture_cancellable(cmd, timeout, cap, || false) {
        CaptureOutcome::Completed(captured) => Some(captured),
        _ => None,
    }
}

/// [`Command::output`] with a deadline and a size limit: the raw bytes, for a
/// caller that parses or stores them. Fails with `TimedOut` past `timeout`, and
/// when stdout is over `cap` bytes, so a cut-off output never passes for a
/// whole one. stderr is cut at `cap`.
pub fn output_whole(cmd: &mut Command, timeout: Duration, cap: u64) -> std::io::Result<Output> {
    use std::io::{Error, ErrorKind};
    let limit = usize::try_from(cap).unwrap_or(usize::MAX);
    match run_raw(cmd, timeout, cap.saturating_add(1), || false, None) {
        RawOutcome::Completed(out) if out.stdout.len() > limit => {
            Err(Error::other(format!("more than {cap} bytes of output")))
        }
        RawOutcome::Completed(out) => Ok(out),
        RawOutcome::Failed(err) => Err(err),
        RawOutcome::TimedOut | RawOutcome::Cancelled => Err(Error::new(
            ErrorKind::TimedOut,
            format!("no answer in {} seconds", timeout.as_secs()),
        )),
    }
}

/// Outcome of [`capture_cancellable`].
#[derive(Debug)]
pub enum CaptureOutcome {
    Completed(Captured),
    Cancelled,
    TimedOut,
    SpawnFailed(String),
}

/// Run `cmd` like [`capture_within`], polling `cancelled` while waiting and
/// killing the entire process tree immediately on cancellation or timeout.
pub fn capture_cancellable(
    cmd: &mut Command,
    timeout: Duration,
    cap: u64,
    cancelled: impl Fn() -> bool,
) -> CaptureOutcome {
    capture_tapped(cmd, timeout, cap, cancelled, None)
}

/// [`capture_cancellable`] that also sends every chunk of stdout and stderr to
/// `tap` as it arrives. `cancelled` runs often enough to read the other end.
pub fn capture_tapped(
    cmd: &mut Command,
    timeout: Duration,
    cap: u64,
    cancelled: impl Fn() -> bool,
    tap: Option<Sender<Vec<u8>>>,
) -> CaptureOutcome {
    match run_raw(cmd, timeout, cap, cancelled, tap) {
        RawOutcome::Completed(out) => CaptureOutcome::Completed(Captured {
            success: out.status.success(),
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
        RawOutcome::Cancelled => CaptureOutcome::Cancelled,
        RawOutcome::TimedOut => CaptureOutcome::TimedOut,
        RawOutcome::Failed(err) => CaptureOutcome::SpawnFailed(err.to_string()),
    }
}

enum RawOutcome {
    Completed(Output),
    Cancelled,
    TimedOut,
    Failed(std::io::Error),
}

/// Kills the child and its tree, then reaps it. A child running as root
/// (pkexec) can't be killed from here, so that one is reaped on a side thread:
/// waiting for it would outlast the deadline.
fn stop(mut child: Child, tree: &mut TreeGuard) {
    tree.kill_now();
    if child.kill().is_ok() {
        let _ = child.wait();
    } else {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn run_raw(
    cmd: &mut Command,
    timeout: Duration,
    cap: u64,
    cancelled: impl Fn() -> bool,
    tap: Option<Sender<Vec<u8>>>,
) -> RawOutcome {
    run_raw_with(cmd, timeout, cap, cancelled, tap, true)
}

/// [`run_raw`]. Without `wait_stderr`, a process left behind holding only
/// stderr neither delays nor fails the command.
fn run_raw_with(
    cmd: &mut Command,
    timeout: Duration,
    cap: u64,
    cancelled: impl Fn() -> bool,
    tap: Option<Sender<Vec<u8>>>,
    wait_stderr: bool,
) -> RawOutcome {
    if cancelled() {
        return RawOutcome::Cancelled;
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide_windows_console(cmd);
    isolate_process_tree(cmd);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return RawOutcome::Failed(err),
    };
    let mut tree = TreeGuard::attach(&child);
    let Some(stdout_pipe) = child.stdout.take() else {
        stop(child, &mut tree);
        return RawOutcome::Failed(std::io::Error::other("child stdout unavailable"));
    };
    let Some(stderr_pipe) = child.stderr.take() else {
        stop(child, &mut tree);
        return RawOutcome::Failed(std::io::Error::other("child stderr unavailable"));
    };
    let stdout = drain_tapped(stdout_pipe, cap, tap.clone());
    let stderr = drain_tapped(stderr_pipe, cap, tap);
    let start = Instant::now();
    let status = loop {
        if cancelled() {
            stop(child, &mut tree);
            return RawOutcome::Cancelled;
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(15));
            }
            Ok(None) => {
                stop(child, &mut tree);
                return RawOutcome::TimedOut;
            }
            Err(err) => {
                stop(child, &mut tree);
                return RawOutcome::Failed(err);
            }
        }
    };
    let Ok(stdout) = stdout.recv_timeout(timeout.saturating_sub(start.elapsed())) else {
        tree.kill_now();
        return RawOutcome::TimedOut;
    };
    let left = timeout.saturating_sub(start.elapsed());
    let stderr = if wait_stderr {
        let Ok(stderr) = stderr.recv_timeout(left) else {
            tree.kill_now();
            return RawOutcome::TimedOut;
        };
        stderr
    } else if status.success() {
        Vec::new()
    } else {
        stderr
            .recv_timeout(left.min(Duration::from_millis(500)))
            .unwrap_or_default()
    };
    tree.disarm();
    RawOutcome::Completed(Output {
        status,
        stdout,
        stderr,
    })
}

fn drain_tapped<R: Read + Send + 'static>(
    mut pipe: R,
    cap: u64,
    tap: Option<Sender<Vec<u8>>>,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let room = usize::try_from(cap).unwrap_or(usize::MAX) - kept.len();
            kept.extend_from_slice(&chunk[..n.min(room)]);
            if let Some(tap) = &tap {
                let _ = tap.send(chunk[..n].to_vec());
            }
        }
        let _ = tx.send(kept);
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

    #[cfg(unix)]
    #[test]
    fn output_within_does_not_wait_on_a_grandchild_holding_stdout() {
        // The shell exits at once; the backgrounded sleep keeps stdout open.
        let pid_file = std::env::temp_dir().join(format!(
            "grokhub-proc-util-hold-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > {:?}; echo early", pid_file);
        let start = Instant::now();
        let out = output_within(&mut shell(&script), Duration::from_millis(500), 64);
        assert_eq!(out, None);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(
            wait_pid_gone(pid),
            "grandchild pid {pid} survived output_within pipe-drain timeout"
        );
        let _ = std::fs::remove_file(&pid_file);
    }

    #[cfg(unix)]
    fn wait_pid_gone(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[cfg(unix)]
    #[test]
    fn output_within_kills_grandchild_process_tree_on_timeout() {
        let pid_file = std::env::temp_dir().join(format!(
            "grokhub-proc-util-out-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > {:?}; sleep 30", pid_file);
        let out = output_within(&mut shell(&script), Duration::from_millis(300), 64);
        assert_eq!(out, None);
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(
            wait_pid_gone(pid),
            "grandchild pid {pid} survived output_within timeout"
        );
        let _ = std::fs::remove_file(&pid_file);
    }

    #[cfg(unix)]
    #[test]
    fn capture_within_kills_grandchild_process_tree_on_timeout() {
        let pid_file = std::env::temp_dir().join(format!(
            "grokhub-proc-util-cap-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let script = format!("sleep 30 & echo $! > {:?}; sleep 30", pid_file);
        let out = capture_within(&mut shell(&script), Duration::from_millis(300), 64);
        assert!(out.is_none());
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(
            wait_pid_gone(pid),
            "grandchild pid {pid} survived capture_within timeout"
        );
        let _ = std::fs::remove_file(&pid_file);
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
    fn output_whole_keeps_raw_bytes_and_the_exit_code() {
        #[cfg(unix)]
        {
            let out = output_whole(
                &mut shell("printf 'a\\377b'; echo why >&2; exit 3"),
                Duration::from_secs(10),
                3,
            )
            .expect("exactly the cap is whole");
            assert_eq!(out.stdout, b"a\xffb");
            assert_eq!(out.stderr, b"why\n");
            assert_eq!(out.status.code(), Some(3));
        }
        let missing = output_whole(
            &mut Command::new("nyx-no-such-program"),
            Duration::from_secs(10),
            64,
        );
        assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn output_whole_refuses_output_over_the_cap() {
        let err = output_whole(&mut shell("echo abcdef"), Duration::from_secs(10), 4).unwrap_err();
        assert_eq!(err.to_string(), "more than 4 bytes of output");
    }

    #[test]
    fn output_whole_times_out_a_stalled_command() {
        #[cfg(windows)]
        let mut cmd = shell("ping -n 30 127.0.0.1 >NUL");
        #[cfg(not(windows))]
        let mut cmd = shell("sleep 30");
        let start = Instant::now();
        let err = output_whole(&mut cmd, Duration::from_secs(1), 64).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(err.to_string(), "no answer in 1 seconds");
        assert!(start.elapsed() < Duration::from_secs(10));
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

    #[test]
    fn capture_cancellable_stops_running_subprocess_promptly() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let cancel = Arc::new(AtomicBool::new(false));
        let trigger = cancel.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            trigger.store(true, Ordering::SeqCst);
        });
        #[cfg(windows)]
        let mut cmd = shell("ping -n 30 127.0.0.1 >nul");
        #[cfg(not(windows))]
        let mut cmd = shell("sleep 30");
        let start = Instant::now();
        let out = capture_cancellable(&mut cmd, Duration::from_secs(30), 4096, || {
            cancel.load(Ordering::SeqCst)
        });
        let elapsed = start.elapsed();
        stopper.join().unwrap();
        assert!(matches!(out, CaptureOutcome::Cancelled), "{out:?}");
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    }
}
