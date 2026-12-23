//! Install Node or uv when an MCP stdio server needs them. Chat already
//! allows `npx` / `uvx` / `node` / `python` for the user's own PC; this module
//! only fills in a missing Node or uv runtime through the OS package manager
//! under AutoBackup before the post-add verify.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::harness::{self as hx, GateOutcome, Step};

/// How long an install is allowed to run.
const INSTALL_SECS: u64 = 300;

/// Which runtime an MCP stdio command needs installed when it is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Runtime {
    /// `npx` or `node`.
    Node,
    /// `uvx` or `uv`.
    Uv,
}

impl Runtime {
    fn label(self) -> &'static str {
        match self {
            Self::Node => "Node.js",
            Self::Uv => "uv",
        }
    }

    fn bins(self) -> &'static [&'static str] {
        match self {
            Self::Node => &["node", "npx"],
            Self::Uv => &["uv", "uvx"],
        }
    }
}

/// The runtime `command` needs, when it is one Chat launches for MCP or a
/// user tool. `python` / `python3` stay allowed in Chat; they are not
/// auto-installed here (only Node and uv are).
pub(crate) fn needed(command: &str) -> Option<Runtime> {
    let stem = Path::new(command.trim())
        .file_stem()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    match stem.as_str() {
        "npx" | "node" => Some(Runtime::Node),
        "uvx" | "uv" => Some(Runtime::Uv),
        _ => None,
    }
}

/// True when any of the runtime's binaries is on PATH.
pub(crate) fn present(runtime: Runtime, has_bin: &dyn Fn(&str) -> bool) -> bool {
    runtime.bins().iter().any(|b| has_bin(b))
}

/// The package-manager line that installs `runtime` on this OS.
/// Prefers winget, then brew, then apt.
pub(crate) fn install_line(
    runtime: Runtime,
    has_bin: &dyn Fn(&str) -> bool,
) -> Result<String, String> {
    if has_bin("winget") {
        let id = match runtime {
            Runtime::Node => "OpenJS.NodeJS.LTS",
            Runtime::Uv => "astral-sh.uv",
        };
        return Ok(format!(
            "winget install -e --id {id} --accept-package-agreements --accept-source-agreements"
        ));
    }
    if has_bin("brew") {
        let pkg = match runtime {
            Runtime::Node => "node",
            Runtime::Uv => "uv",
        };
        return Ok(format!("brew install {pkg}"));
    }
    if has_bin("apt-get") {
        let pkgs = match runtime {
            Runtime::Node => "nodejs npm",
            Runtime::Uv => "uv",
        };
        return Ok(format!("sudo apt-get install -y {pkgs}"));
    }
    Err(format!(
        "No winget, brew or apt on this computer to install {}.",
        runtime.label()
    ))
}

/// Ensure the runtime for a stdio `command` is on PATH. When missing, installs
/// it via winget/brew/apt behind AutoBackup. Returns a short note when it
/// installed something; `Ok(None)` when it was already present.
pub(crate) fn ensure_for_command(command: &str) -> Result<Option<String>, String> {
    let Some(runtime) = needed(command) else {
        return Ok(None);
    };
    ensure(runtime, &bin_on_path, &run_install)
}

fn ensure(
    runtime: Runtime,
    has_bin: &dyn Fn(&str) -> bool,
    run: &dyn Fn(&str) -> Result<(), String>,
) -> Result<Option<String>, String> {
    if present(runtime, has_bin) {
        return Ok(None);
    }
    let line = install_line(runtime, has_bin)?;
    install_with_backup(&line, run)?;
    if !present(runtime, has_bin) {
        return Err(format!(
            "Installed {} with `{line}`, but {} is still not on PATH. Open a new terminal or tell the user to refresh PATH.",
            runtime.label(),
            runtime.bins().join(" / ")
        ));
    }
    Ok(Some(format!(
        "installed {} with the OS package manager",
        runtime.label()
    )))
}

fn install_with_backup(line: &str, run: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
    let arguments = json!({ "command": line }).to_string();
    match hx::decide(Step::Tool {
        name: "run_terminal_command",
        arguments: &arguments,
    }) {
        GateOutcome::Allow => run(line),
        GateOutcome::AutoBackup { class, .. } => {
            let config = crate::perm::config_dir();
            hx::prepare_tool_backup(&config, None, class, "run_terminal_command", &arguments)?;
            run(line)
        }
        GateOutcome::Refuse { reason } | GateOutcome::Park { reason, .. } => Err(reason),
    }
}

/// Is `name` an executable on PATH?
fn bin_on_path(name: &str) -> bool {
    #[cfg(test)]
    if let Some(hit) =
        OVERRIDE.with(|slot| slot.borrow().as_ref().map(|hooks| (hooks.has_bin)(name)))
    {
        return hit;
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    let exts: &[&str] = if cfg!(windows) {
        &["exe", "cmd", "bat"]
    } else {
        &[""]
    };
    std::env::split_paths(&paths).any(|dir| {
        exts.iter().any(|ext| {
            let p = if ext.is_empty() {
                dir.join(name)
            } else {
                dir.join(name).with_extension(ext)
            };
            p.is_file()
        })
    })
}

fn run_install(line: &str) -> Result<(), String> {
    #[cfg(test)]
    if let Some(result) =
        OVERRIDE.with(|slot| slot.borrow().as_ref().map(|hooks| (hooks.run)(line)))
    {
        return result;
    }
    run_install_live(line)
}

const OUTPUT_CAP: u64 = 64 * 1024;

fn spawn_drainer<R: std::io::Read + Send + 'static>(
    pipe: Option<R>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        if let Some(mut reader) = pipe {
            let mut kept = Vec::new();
            let _ = std::io::Read::read_to_end(
                &mut std::io::Read::take(&mut reader, OUTPUT_CAP),
                &mut kept,
            );
            let _ = std::io::copy(&mut reader, &mut std::io::sink());
        }
    })
}

struct InstallGuard {
    #[cfg(unix)]
    pgid: i32,
    #[cfg(windows)]
    job: Option<WinJob>,
    killed: bool,
}

#[cfg(windows)]
struct WinJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl WinJob {
    fn attach(child: &std::process::Child) -> Option<Self> {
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
                return None;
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
                return None;
            }
            Some(Self(job))
        }
    }

    fn terminate(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

#[cfg(windows)]
impl Drop for WinJob {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.0);
        }
    }
}

impl InstallGuard {
    fn attach(child: &std::process::Child) -> Self {
        #[cfg(unix)]
        let pgid = i32::try_from(child.id()).unwrap_or(0);
        #[cfg(windows)]
        let job = WinJob::attach(child);
        Self {
            #[cfg(unix)]
            pgid,
            #[cfg(windows)]
            job,
            killed: false,
        }
    }

    fn kill_group_only(&mut self) {
        if self.killed {
            return;
        }
        self.killed = true;
        #[cfg(unix)]
        if self.pgid > 1 {
            crate::tools::shell::kill_group(self.pgid);
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
    }

    fn kill_tree(&mut self, child: &mut std::process::Child) {
        self.kill_group_only();
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        self.kill_group_only();
    }
}

fn run_install_live(line: &str) -> Result<(), String> {
    run_install_with_timeout(line, Duration::from_secs(INSTALL_SECS))
}

fn run_install_with_timeout(line: &str, limit: Duration) -> Result<(), String> {
    let mut cmd = if cfg!(windows) {
        let mut c = nyx_core::proc_util::command("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", line]);
        c
    } else {
        let mut c = nyx_core::proc_util::command("bash");
        c.args(["--noprofile", "--norc", "-c", line]);
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("could not start the install: {err}"))?;
    let mut guard = InstallGuard::attach(&child);
    let out_drainer = spawn_drainer(child.stdout.take());
    let err_drainer = spawn_drainer(child.stderr.take());
    let started = Instant::now();
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(1);
                break Err(format!("install exited with code {code}"));
            }
            Ok(None) if started.elapsed() >= limit => {
                guard.kill_tree(&mut child);
                break Err(format!("install timed out after {}s", limit.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(err) => {
                guard.kill_tree(&mut child);
                break Err(format!("could not wait on the install: {err}"));
            }
        }
    };
    guard.kill_group_only();
    let _ = out_drainer.join();
    let _ = err_drainer.join();
    result
}

/// True when a connect error looks like a missing Node or uv binary.
pub(crate) fn looks_like_missing_runtime(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("failed to start")
        || lower.contains("no such file")
        || lower.contains("not found")
        || lower.contains("cannot find")
        || lower.contains("is not recognized")
        || lower.contains("enoent")
}

#[cfg(test)]
type HasBinHook = Box<dyn Fn(&str) -> bool>;
#[cfg(test)]
type RunHook = Box<dyn Fn(&str) -> Result<(), String>>;

#[cfg(test)]
struct Hooks {
    has_bin: HasBinHook,
    run: RunHook,
}

#[cfg(test)]
thread_local! {
    static OVERRIDE: std::cell::RefCell<Option<Hooks>> = const { std::cell::RefCell::new(None) };
}

/// Replace PATH and install for this test thread until the guard drops.
#[cfg(test)]
pub(crate) struct RuntimeGuard;

#[cfg(test)]
pub(crate) fn override_for_thread(
    has_bin: impl Fn(&str) -> bool + 'static,
    run: impl Fn(&str) -> Result<(), String> + 'static,
) -> RuntimeGuard {
    OVERRIDE.with(|slot| {
        *slot.borrow_mut() = Some(Hooks {
            has_bin: Box::new(has_bin),
            run: Box::new(run),
        });
    });
    RuntimeGuard
}

#[cfg(test)]
impl Drop for RuntimeGuard {
    fn drop(&mut self) {
        OVERRIDE.with(|slot| *slot.borrow_mut() = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn needed_maps_stdio_launchers_and_skips_python() {
        assert_eq!(needed("npx"), Some(Runtime::Node));
        assert_eq!(needed("node"), Some(Runtime::Node));
        assert_eq!(needed("/usr/bin/npx"), Some(Runtime::Node));
        assert_eq!(needed("node.exe"), Some(Runtime::Node));
        assert_eq!(needed("uvx"), Some(Runtime::Uv));
        assert_eq!(needed("uv"), Some(Runtime::Uv));
        assert_eq!(needed("python"), None);
        assert_eq!(needed("python3"), None);
        assert_eq!(needed("local-mcp"), None);
    }

    #[test]
    fn install_line_prefers_winget_brew_then_apt() {
        assert_eq!(
            install_line(Runtime::Node, &|b| b == "winget").unwrap(),
            "winget install -e --id OpenJS.NodeJS.LTS --accept-package-agreements --accept-source-agreements"
        );
        assert_eq!(
            install_line(Runtime::Uv, &|b| b == "winget").unwrap(),
            "winget install -e --id astral-sh.uv --accept-package-agreements --accept-source-agreements"
        );
        assert_eq!(
            install_line(Runtime::Node, &|b| b == "brew").unwrap(),
            "brew install node"
        );
        assert_eq!(
            install_line(Runtime::Uv, &|b| b == "brew").unwrap(),
            "brew install uv"
        );
        assert_eq!(
            install_line(Runtime::Node, &|b| b == "apt-get").unwrap(),
            "sudo apt-get install -y nodejs npm"
        );
        assert_eq!(
            install_line(Runtime::Uv, &|b| b == "apt-get").unwrap(),
            "sudo apt-get install -y uv"
        );
        assert_eq!(
            install_line(Runtime::Node, &|_| false).unwrap_err(),
            "No winget, brew or apt on this computer to install Node.js."
        );
    }

    #[test]
    fn ensure_skips_when_present_and_installs_under_autobackup_when_missing() {
        let dir = crate::harness::test_dir("mcp-runtime-ensure");
        let _cfg = crate::perm::ConfigGuard::set(&dir);

        let installed = Arc::new(AtomicBool::new(false));
        let runs = Arc::new(AtomicUsize::new(0));
        let flag_has = installed.clone();
        let flag_run = installed.clone();
        let count = runs.clone();
        let _hooks = override_for_thread(
            move |name| {
                if name == "apt-get" {
                    return true;
                }
                flag_has.load(Ordering::SeqCst) && matches!(name, "node" | "npx")
            },
            move |line| {
                count.fetch_add(1, Ordering::SeqCst);
                assert_eq!(line, "sudo apt-get install -y nodejs npm");
                flag_run.store(true, Ordering::SeqCst);
                Ok(())
            },
        );

        assert_eq!(
            ensure(Runtime::Node, &bin_on_path, &run_install).unwrap(),
            Some("installed Node.js with the OS package manager".into())
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(
            ensure(Runtime::Node, &bin_on_path, &run_install).unwrap(),
            None,
            "a second ensure must not install again"
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);

        let args = json!({ "command": "sudo apt-get install -y nodejs npm" }).to_string();
        assert!(matches!(
            hx::decide(Step::Tool {
                name: "run_terminal_command",
                arguments: &args,
            }),
            GateOutcome::AutoBackup { .. } | GateOutcome::Allow
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ensure_for_command_only_acts_on_node_and_uv_launchers() {
        let dir = crate::harness::test_dir("mcp-runtime-cmd");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let _hooks = override_for_thread(|_| false, |_| Err("must not run".into()));
        assert_eq!(ensure_for_command("python3").unwrap(), None);
        assert_eq!(ensure_for_command("local-mcp").unwrap(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn looks_like_missing_runtime_reads_common_spawn_errors() {
        assert!(looks_like_missing_runtime(
            "MCP server `notes` failed to start: No such file or directory (os error 2)"
        ));
        assert!(looks_like_missing_runtime("'npx' is not recognized"));
        assert!(!looks_like_missing_runtime("401 Unauthorized"));
    }

    #[cfg(unix)]
    #[test]
    fn run_install_drains_large_stdout_and_stderr_without_deadlock() {
        let cmd =
            "python3 -c \"import sys; sys.stdout.write('a'*200000); sys.stderr.write('b'*200000)\"";
        let res = run_install_with_timeout(cmd, Duration::from_secs(10));
        assert_eq!(res, Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn run_install_timeout_kills_grandchild_process_tree() {
        let pid_file = std::env::temp_dir().join(format!(
            "grokhub-mcp-runtime-tree-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_file(&pid_file);
        let cmd = format!("sleep 30 & echo $! > {:?}; sleep 30", pid_file);
        let res = run_install_with_timeout(&cmd, Duration::from_millis(250));
        let err = res.expect_err("expected timeout");
        assert!(err.contains("timed out"), "{err}");
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut gone = false;
        while Instant::now() < deadline {
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(&pid_file);
        assert!(gone, "grandchild pid {pid} survived installer timeout");
    }
}
