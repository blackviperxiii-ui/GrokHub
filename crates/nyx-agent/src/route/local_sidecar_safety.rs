//! Ownership, port verification, cancellation and pair supervision for
//! llama-server processes started by the app.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::client::CancelToken;

pub(crate) const PORT_CONFLICT: &str = "local model server port is held by another process";
const MARKER: &str = "GROKHUB_LOCAL_SIDECAR";
const TERM_GRACE: Duration = Duration::from_millis(800);
const CANCEL_GRACE: Duration = Duration::from_millis(1200);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(any(windows, all(unix, not(target_os = "linux"))))]
fn run(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = nyx_core::proc_util::command(program);
    cmd.args(args);
    nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(5), 4 * 1024 * 1024)
}

/// Start time of a live process. Together with the PID it identifies one
/// process even after the system reuses PIDs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Process {
    Gone,
    Alive(String),
    /// The process may exist, but the system would not describe it.
    Unknown,
}

#[cfg(target_os = "linux")]
fn linux_stat(pid: u32) -> Option<(String, u32, u32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    Some((
        (*f.first()?).to_string(),
        f.get(1)?.parse().ok()?,
        f.get(2)?.parse().ok()?,
        (*f.get(19)?).to_string(),
    ))
}

#[cfg(target_os = "linux")]
fn process(pid: u32) -> Process {
    match linux_stat(pid) {
        Some((state, _, _, _)) if state == "Z" || state == "X" => Process::Gone,
        Some((_, _, _, start)) => Process::Alive(start),
        None => {
            if Path::new(&format!("/proc/{pid}")).exists() {
                Process::Unknown
            } else {
                Process::Gone
            }
        }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn ps(pid: u32, field: &str) -> Option<String> {
    let mut cmd = nyx_core::proc_util::command("/bin/ps");
    cmd.env("LC_ALL", "C")
        .args(["-ww", "-p", &pid.to_string(), "-o", field]);
    nyx_core::proc_util::output_within(&mut cmd, Duration::from_secs(5), 1024 * 1024)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "macos")]
fn process(pid: u32) -> Process {
    // SAFETY: info is a valid buffer of the size passed.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let n = libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut libc::proc_bsdinfo as *mut libc::c_void,
            size,
        );
        if n == size {
            // 5 is SZOMB.
            if info.pbi_status == 5 {
                return Process::Gone;
            }
            return Process::Alive(format!(
                "{}.{}",
                info.pbi_start_tvsec, info.pbi_start_tvusec
            ));
        }
        if libc::kill(pid as libc::pid_t, 0) != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        {
            return Process::Gone;
        }
    }
    match ps(pid, "stat=") {
        Some(state) if state.starts_with('Z') => Process::Gone,
        _ => Process::Unknown,
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn process(pid: u32) -> Process {
    // SAFETY: signal 0 only checks whether the process exists.
    let exists = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    if !exists {
        return Process::Gone;
    }
    let Some(state) = ps(pid, "stat=") else {
        return Process::Unknown;
    };
    if state.starts_with('Z') {
        return Process::Gone;
    }
    match ps(pid, "lstart=") {
        Some(start) => Process::Alive(start),
        None => Process::Unknown,
    }
}

#[cfg(windows)]
fn process(pid: u32) -> Process {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, FILETIME, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the handle is checked, used only here and closed.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return if GetLastError() == ERROR_ACCESS_DENIED {
                Process::Unknown
            } else {
                Process::Gone
            };
        }
        let mut code = 0u32;
        let exited = GetExitCodeProcess(h, &mut code) != 0 && code != STILL_ACTIVE as u32;
        let mut times: [FILETIME; 4] = std::mem::zeroed();
        let [created, ended, kernel, user] = &mut times;
        let ok = GetProcessTimes(h, created, ended, kernel, user);
        CloseHandle(h);
        if exited {
            Process::Gone
        } else if ok != 0 {
            let t = &times[0];
            Process::Alive(
                ((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)).to_string(),
            )
        } else {
            Process::Unknown
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn process(_pid: u32) -> Process {
    Process::Unknown
}

fn start_time(pid: u32) -> String {
    match process(pid) {
        Process::Alive(s) => s,
        Process::Gone | Process::Unknown => String::new(),
    }
}

fn owner_alive(pid: u32, started: &str) -> bool {
    if pid == 0 {
        return false;
    }
    match process(pid) {
        Process::Gone => false,
        Process::Unknown => true,
        Process::Alive(now) => started.is_empty() || now == started,
    }
}

#[cfg(target_os = "linux")]
fn command_line(pid: u32) -> Option<String> {
    let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        bytes
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect::<Vec<_>>()
            .join(" "),
    )
}

#[cfg(all(unix, not(target_os = "linux")))]
fn command_line(pid: u32) -> Option<String> {
    ps(pid, "command=")
}

#[cfg(windows)]
fn command_line(pid: u32) -> Option<String> {
    let script = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; (Get-CimInstance Win32_Process -Filter 'ProcessId = {pid}').CommandLine"
    );
    run(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
    )
}

#[cfg(not(any(unix, windows)))]
fn command_line(_pid: u32) -> Option<String> {
    None
}

fn command_matches(line: &str, binary: &Path, port: u16) -> bool {
    let Some(name) = binary.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let words: Vec<&str> = line.split_whitespace().collect();
    let named = line.contains(name);
    let port = port.to_string();
    let on_port = words.iter().enumerate().any(|(i, w)| {
        let w = w.trim_matches('"');
        (w == "--port"
            && words
                .get(i + 1)
                .is_some_and(|p| p.trim_matches('"') == port))
            || w.strip_prefix("--port=") == Some(port.as_str())
    });
    named && on_port
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Record {
    id: String,
    pid: u32,
    started: String,
    owner: u32,
    owner_started: String,
    binary: PathBuf,
    port: u16,
}

fn records_dir() -> PathBuf {
    nyx_core::paths::config_dir().join("local-sidecars")
}

fn scope(dir: &Path) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, dir.to_string_lossy().as_bytes());
    d.as_ref()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn current_start() -> String {
    static START: OnceLock<String> = OnceLock::new();
    START.get_or_init(|| start_time(std::process::id())).clone()
}

struct Tree {
    /// The whole tree was killed; its PIDs must not be signalled again.
    cleaned: bool,
    #[cfg(windows)]
    job: isize,
}

/// One llama-server this app started.
pub(crate) struct Managed {
    record: Record,
    file: PathBuf,
    host: String,
    token: String,
    routed: AtomicBool,
    intentional: AtomicBool,
    tree: Mutex<Tree>,
    in_flight: OnceLock<Arc<AtomicUsize>>,
    calls: AtomicUsize,
}

fn registry() -> &'static Mutex<Vec<Arc<Managed>>> {
    static R: OnceLock<Mutex<Vec<Arc<Managed>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

pub(crate) fn any_alive() -> bool {
    let all = lock(registry()).clone();
    all.iter().any(|m| m.alive())
}

pub(crate) fn find(token: &str) -> Option<Arc<Managed>> {
    lock(registry()).iter().find(|m| m.token == token).cloned()
}

#[cfg(windows)]
fn create_job(child: &Child) -> std::io::Result<isize> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // SAFETY: plain Win32 calls; the job handle is closed on every failure.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(std::io::Error::last_os_error());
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
            let err = std::io::Error::last_os_error();
            CloseHandle(job);
            return Err(err);
        }
        Ok(job as isize)
    }
}

/// Start a llama-server in its own process group (Unix) or job (Windows),
/// tied to the app, and record it so a later start can remove it if orphaned.
pub(crate) fn launch(
    mut cmd: Command,
    binary: &Path,
    host: &str,
    port: u16,
    token: &str,
) -> Result<(Child, Arc<Managed>), String> {
    let _vram = nyx_core::local_governor::VRAM.enter_model(true)?;
    let dir = records_dir();
    let id = super::random_token();
    let owner = std::process::id();
    let owner_started = current_start();
    cmd.env(
        MARKER,
        format!("{}|{owner}|{owner_started}|{id}", scope(&dir)),
    );
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut child = super::super::local_tie::spawn_sidecar(cmd)
        .map_err(|e| format!("could not start local model server: {e}"))?;
    #[cfg(windows)]
    let job = match create_job(&child) {
        Ok(job) => job,
        Err(e) => {
            // A child that already exited is reported by the health check.
            if matches!(child.try_wait(), Ok(Some(_))) {
                0
            } else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("could not tie local model server to the app: {e}"));
            }
        }
    };
    let pid = child.id();
    let record = Record {
        id: id.clone(),
        pid,
        started: start_time(pid),
        owner,
        owner_started,
        binary: binary.to_path_buf(),
        port,
    };
    let file = dir.join(format!("{id}.json"));
    let saved = std::fs::create_dir_all(&dir).and_then(|()| {
        let tmp = dir.join(format!("{id}.tmp"));
        let data = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, &file)
    });
    if let Err(e) = saved {
        super::health::log("sidecar_record", Some(&e.to_string()));
    }
    let managed = Arc::new(Managed {
        record,
        file,
        host: host.to_string(),
        token: token.to_string(),
        routed: AtomicBool::new(false),
        intentional: AtomicBool::new(false),
        tree: Mutex::new(Tree {
            cleaned: false,
            #[cfg(windows)]
            job,
        }),
        in_flight: OnceLock::new(),
        calls: AtomicUsize::new(0),
    });
    lock(registry()).push(managed.clone());
    Ok((child, managed))
}

#[cfg(unix)]
fn peek_exited(pid: u32) -> Option<bool> {
    loop {
        // SAFETY: info is a valid siginfo_t; WNOWAIT leaves the child waitable.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let r = libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            );
            if r == 0 {
                return Some(info.si_pid() != 0);
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return None;
            }
        }
    }
}

impl Managed {
    fn pid(&self) -> u32 {
        self.record.pid
    }

    pub(crate) fn set_routed(&self, routed: bool) {
        self.routed.store(routed, Ordering::SeqCst);
    }

    pub(crate) fn set_in_flight(&self, count: Arc<AtomicUsize>) {
        let _ = self.in_flight.set(count);
    }

    /// Gone, and the exit can be collected. A killed server's main thread is
    /// a zombie, so not [`alive`](Self::alive), a moment before its other
    /// threads end; until they do, `try_wait` still calls it running.
    fn exited(&self) -> bool {
        #[cfg(unix)]
        if peek_exited(self.pid()) == Some(false) {
            return false;
        }
        !self.alive()
    }

    /// The server process itself is still running.
    pub(crate) fn alive(&self) -> bool {
        match process(self.pid()) {
            Process::Alive(now) => self.record.started.is_empty() || now == self.record.started,
            Process::Gone => false,
            Process::Unknown => !lock(&self.tree).cleaned,
        }
    }

    fn kill_tree(&self, tree: &mut Tree) {
        if tree.cleaned {
            return;
        }
        tree.cleaned = true;
        #[cfg(unix)]
        {
            // The leader has not been reaped, so its PID still names this group.
            if self.pid() > 1 && peek_exited(self.pid()).is_some() {
                // SAFETY: the group was created for this child.
                unsafe {
                    libc::kill(-(self.pid() as libc::pid_t), libc::SIGKILL);
                }
            }
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;
            if tree.job != 0 {
                // SAFETY: this object owns the job handle and closes it once.
                unsafe {
                    TerminateJobObject(tree.job as _, 1);
                    CloseHandle(tree.job as _);
                }
                tree.job = 0;
            }
        }
    }

    /// Reap an exited child after ending whatever it left behind. The tree
    /// stays locked so a supervisor cannot signal a reused PID.
    pub(crate) fn try_wait(
        &self,
        child: &mut Child,
    ) -> std::io::Result<Option<std::process::ExitStatus>> {
        #[cfg(unix)]
        {
            let mut tree = lock(&self.tree);
            if !tree.cleaned && peek_exited(self.pid()) == Some(true) {
                self.kill_tree(&mut tree);
            }
            child.try_wait()
        }
        #[cfg(not(unix))]
        {
            child.try_wait()
        }
    }

    /// Kill the server and its descendants. `intentional` marks a stop the
    /// app asked for, which does not count as a crash for the pair watchdog.
    pub(crate) fn stop(&self, child: &mut Child, intentional: bool) {
        if intentional {
            // A server that already crashed stays a crash for the watchdog.
            if self.alive() {
                self.intentional.store(true, Ordering::SeqCst);
            }
        }
        {
            let mut tree = lock(&self.tree);
            self.kill_tree(&mut tree);
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&self.file);
        lock(registry()).retain(|m| m.record.id != self.record.id);
    }

    /// Kill from a supervisor that does not own the `Child`; the owner reaps it.
    fn terminate(&self) {
        let mut tree = lock(&self.tree);
        self.kill_tree(&mut tree);
    }

    fn port_state(&self) -> PortState {
        let Some(listeners) = listeners(self.record.port) else {
            return PortState::Unknown;
        };
        if listeners.is_empty() {
            return PortState::Free;
        }
        if listeners.iter().all(|l| self.owns(l)) {
            PortState::Own
        } else {
            PortState::Foreign
        }
    }

    #[cfg(target_os = "linux")]
    fn owns(&self, listener: &Listener) -> bool {
        if lock(&self.tree).cleaned {
            return false;
        }
        let target = format!("socket:[{}]", listener.inode);
        let holds = |pid: u32| {
            std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
                fds.flatten().any(|fd| {
                    std::fs::read_link(fd.path())
                        .is_ok_and(|p| p.as_os_str() == std::ffi::OsStr::new(&target))
                })
            })
        };
        if self.alive() && holds(self.pid()) {
            return true;
        }
        // A wrapper may leave the listening socket to a child in its group.
        self.alive()
            && linux_group(self.pid())
                .into_iter()
                .any(|pid| pid != self.pid() && holds(pid))
    }

    #[cfg(not(target_os = "linux"))]
    fn owns(&self, listener: &Listener) -> bool {
        if !self.alive() {
            return false;
        }
        if listener.pid == self.pid() {
            return true;
        }
        #[cfg(unix)]
        {
            // SAFETY: getpgid only reads the process group.
            let group = unsafe { libc::getpgid(listener.pid as libc::pid_t) };
            group > 1 && group as u32 == self.pid()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Health of this server only: the bearer token is sent after the OS
    /// confirms that this child listens on the port.
    pub(crate) fn healthy(&self, timeout: Duration) -> bool {
        self.alive()
            && self.port_state() == PortState::Own
            && super::health_ok(&self.host, self.record.port, &self.token, timeout)
            && self.alive()
    }

    /// Check while starting, preserving structured `/health` loading progress.
    pub(crate) fn check_start_probe(&self) -> Result<super::HealthProbe, String> {
        match self.port_state() {
            PortState::Foreign => Err(PORT_CONFLICT.into()),
            PortState::Own => {
                if !self.alive() {
                    return Err(super::DIED.into());
                }
                let probe = super::probe_health(
                    &self.host,
                    self.record.port,
                    &self.token,
                    Duration::from_millis(400),
                );
                match self.port_state() {
                    PortState::Foreign => Err(PORT_CONFLICT.into()),
                    PortState::Own => {
                        if !self.alive() {
                            return Err(super::DIED.into());
                        }
                        Ok(probe)
                    }
                    PortState::Free | PortState::Unknown => {
                        Ok(super::HealthProbe::Loading { progress_pct: None })
                    }
                }
            }
            PortState::Free | PortState::Unknown => {
                if !self.alive() {
                    if !port_available(&self.host, self.record.port) {
                        return Err(PORT_CONFLICT.into());
                    }
                    return Err(super::DIED.into());
                }
                Ok(super::HealthProbe::Loading { progress_pct: None })
            }
        }
    }

    /// Check while starting. `Ok(true)` when this server is healthy and ready.
    pub(crate) fn check_start(&self) -> Result<bool, String> {
        Ok(matches!(
            self.check_start_probe()?,
            super::HealthProbe::Ready
        ))
    }
}

impl Drop for Managed {
    fn drop(&mut self) {
        let mut tree = lock(&self.tree);
        self.kill_tree(&mut tree);
    }
}

#[cfg(target_os = "linux")]
fn linux_pids() -> Vec<u32> {
    std::fs::read_dir("/proc")
        .map(|d| {
            d.flatten()
                .filter_map(|e| e.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn linux_group(group: u32) -> Vec<u32> {
    linux_pids()
        .into_iter()
        .filter(|pid| {
            linux_stat(*pid)
                .is_some_and(|(state, _, pgid, _)| pgid == group && state != "Z" && state != "X")
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PortState {
    Free,
    Own,
    Foreign,
    Unknown,
}

#[derive(Debug, Clone)]
struct Listener {
    #[cfg(target_os = "linux")]
    inode: String,
    #[cfg(not(target_os = "linux"))]
    pid: u32,
}

#[cfg(target_os = "linux")]
fn listeners(port: u16) -> Option<Vec<Listener>> {
    let mut out = Vec::new();
    for (i, file) in ["/proc/net/tcp", "/proc/net/tcp6"].iter().enumerate() {
        let text = match std::fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) if i == 1 && e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for line in text.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || f[3] != "0A" {
                continue;
            }
            let local = f[1]
                .rsplit(':')
                .next()
                .and_then(|p| u16::from_str_radix(p, 16).ok());
            if local == Some(port) {
                out.push(Listener {
                    inode: f[9].to_string(),
                });
            }
        }
    }
    Some(out)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn listeners(port: u16) -> Option<Vec<Listener>> {
    let mut cmd = nyx_core::proc_util::command("/usr/sbin/lsof");
    cmd.args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fp"]);
    let out = nyx_core::proc_util::capture_within(&mut cmd, Duration::from_secs(5), 1024 * 1024)?;
    if !out.success && !(out.stdout.trim().is_empty() && out.stderr.trim().is_empty()) {
        return None;
    }
    Some(
        out.stdout
            .lines()
            .filter_map(|l| l.strip_prefix('p')?.parse().ok())
            .map(|pid| Listener { pid })
            .collect(),
    )
}

#[cfg(windows)]
fn listeners(port: u16) -> Option<Vec<Listener>> {
    let text = run("netstat", &["-ano"])?;
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        // The state column is translated; a listener's remote port is 0.
        if f.len() >= 5
            && f[0].eq_ignore_ascii_case("TCP")
            && f[2].ends_with(":0")
            && f[1].rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) == Some(port)
        {
            if let Ok(pid) = f[f.len() - 1].parse() {
                out.push(Listener { pid });
            }
        }
    }
    Some(out)
}

#[cfg(not(any(unix, windows)))]
fn listeners(_port: u16) -> Option<Vec<Listener>> {
    None
}

fn port_available(host: &str, port: u16) -> bool {
    listeners(port).is_some_and(|l| l.is_empty()) && TcpListener::bind((host, port)).is_ok()
}

#[cfg(target_os = "linux")]
fn marker(pid: u32) -> Option<String> {
    let env = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let prefix = format!("{MARKER}=");
    env.split(|b| *b == 0).find_map(|e| {
        e.strip_prefix(prefix.as_bytes())
            .map(|v| String::from_utf8_lossy(v).into_owned())
    })
}

/// Processes left in the group of a recorded server whose leader is gone.
#[cfg(target_os = "linux")]
fn leftover_members(dir: &Path, r: &Record) -> Vec<u32> {
    // A new process with the leader's PID means the group is not ours.
    if Path::new(&format!("/proc/{}", r.pid)).exists() {
        let same = linux_stat(r.pid).is_some_and(|(_, _, _, s)| s == r.started);
        if !same {
            return Vec::new();
        }
    }
    let want = format!("{}|{}|{}|{}", scope(dir), r.owner, r.owner_started, r.id);
    linux_group(r.pid)
        .into_iter()
        .filter(|pid| marker(*pid).as_deref() == Some(want.as_str()))
        .collect()
}

fn same_process(r: &Record) -> bool {
    !r.started.is_empty() && process(r.pid) == Process::Alive(r.started.clone())
}

fn signal(pid: u32, group: bool, force: bool) {
    if pid <= 1 || pid == std::process::id() {
        return;
    }
    #[cfg(unix)]
    {
        let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: the caller verified the process identity.
        unsafe {
            if group {
                libc::kill(-(pid as libc::pid_t), sig);
            } else {
                libc::kill(pid as libc::pid_t, sig);
            }
        }
    }
    #[cfg(windows)]
    {
        let _ = group;
        let id = pid.to_string();
        let mut cmd = nyx_core::proc_util::command("taskkill");
        cmd.args(["/PID", &id, "/T"]);
        if force {
            cmd.arg("/F");
        }
        let _ = nyx_core::proc_util::capture_within(&mut cmd, Duration::from_secs(5), 64 * 1024);
    }
}

fn leads_group(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: getpgid only reads the process group.
        unsafe { libc::getpgid(pid as libc::pid_t) == pid as libc::pid_t }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn reap(pid: u32) {
    #[cfg(unix)]
    {
        // Only succeeds if the orphan happens to be this process's child.
        let mut status = 0;
        // SAFETY: status is valid; WNOHANG never blocks.
        unsafe {
            libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Stop one orphan: ask first, then force. Returns true once it is gone.
fn end_orphan(dir: &Path, r: &Record) -> bool {
    let group = leads_group(r.pid);
    signal(r.pid, group, false);
    let remaining = || {
        reap(r.pid);
        let mut alive = same_process(r);
        #[cfg(target_os = "linux")]
        {
            alive |= !leftover_members(dir, r).is_empty();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = dir;
        alive
    };
    let until = Instant::now() + TERM_GRACE;
    while Instant::now() < until {
        if !remaining() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if same_process(r) {
        signal(r.pid, group, true);
    }
    #[cfg(target_os = "linux")]
    for pid in leftover_members(dir, r) {
        signal(pid, false, true);
    }
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if !remaining() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

/// On Linux, find servers whose app died before it could write their record.
#[cfg(target_os = "linux")]
fn marked_orphans(dir: &Path, known: &[Record]) -> Vec<Record> {
    let prefix = format!("{}|", scope(dir));
    let mut out = Vec::new();
    for pid in linux_pids() {
        if known.iter().any(|r| r.pid == pid) {
            continue;
        }
        let Some(line) = command_line(pid) else {
            continue;
        };
        if !line.contains("llama-server") || !line.contains("--port") {
            continue;
        }
        let Some(m) = marker(pid) else {
            continue;
        };
        let Some(rest) = m.strip_prefix(&prefix) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() != 3 {
            continue;
        }
        let Ok(owner) = parts[0].parse::<u32>() else {
            continue;
        };
        if owner_alive(owner, parts[1]) || !leads_group(pid) {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let port = words
            .windows(2)
            .find(|w| w[0] == "--port")
            .and_then(|w| w[1].parse().ok());
        let Some(port) = port else {
            continue;
        };
        out.push(Record {
            id: parts[2].to_string(),
            pid,
            started: start_time(pid),
            owner,
            owner_started: parts[1].to_string(),
            binary: PathBuf::from("llama-server"),
            port,
        });
    }
    out
}

/// End llama-server processes left by an app that is gone. Servers of this
/// app and of other running instances are kept. Returns how many were ended.
pub(crate) fn cleanup_orphans() -> usize {
    cleanup_in(&records_dir())
}

fn cleanup_in(dir: &Path) -> usize {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE);
    let mut records: Vec<(Record, Option<PathBuf>)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Some(r) = std::fs::read(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Record>(&b).ok())
            {
                records.push((r, Some(path)));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        let known: Vec<Record> = records.iter().map(|(r, _)| r.clone()).collect();
        for r in marked_orphans(dir, &known) {
            records.push((r, None));
        }
    }
    let mut ended = 0;
    for (r, file) in records {
        if owner_alive(r.owner, &r.owner_started) {
            continue;
        }
        let mut done = true;
        if same_process(&r) {
            let matches =
                command_line(r.pid).is_some_and(|line| command_matches(&line, &r.binary, r.port));
            if matches {
                done = end_orphan(dir, &r);
                if done {
                    ended += 1;
                    super::health::log(
                        "orphan_stopped",
                        Some(&format!("pid {} port {}", r.pid, r.port)),
                    );
                }
            }
        } else {
            #[cfg(target_os = "linux")]
            {
                let members = leftover_members(dir, &r);
                if !members.is_empty() {
                    for pid in &members {
                        signal(*pid, false, false);
                    }
                    let until = Instant::now() + TERM_GRACE;
                    while Instant::now() < until && !leftover_members(dir, &r).is_empty() {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    for pid in leftover_members(dir, &r) {
                        signal(pid, false, true);
                    }
                    ended += 1;
                }
            }
        }
        if done && let Some(file) = file {
            let _ = std::fs::remove_file(file);
        }
    }
    ended
}

#[cfg(test)]
thread_local! {
    /// Ports a test wants the next starts on this thread to try first.
    pub(crate) static TEST_PORTS: RefCell<std::collections::VecDeque<u16>> =
        const { RefCell::new(std::collections::VecDeque::new()) };
}

/// A free loopback port for a new server, avoiding ports that just conflicted.
pub(crate) fn choose_port(host: &str, avoid: &[u16]) -> Result<u16, String> {
    #[cfg(test)]
    if let Some(port) = TEST_PORTS.with(|p| p.borrow_mut().pop_front()) {
        // Tests use this to reach the check made after the child starts.
        return Ok(port);
    }
    for _ in 0..20 {
        let port = super::free_loopback_port()?;
        if avoid.contains(&port) {
            continue;
        }
        if port_available(host, port) {
            return Ok(port);
        }
        cleanup_orphans();
    }
    Err("no free loopback port for the local model server".into())
}

pub(crate) fn log_says_port_taken(log: &str) -> bool {
    let l = log.to_ascii_lowercase();
    l.contains("address already in use")
        || l.contains("couldn't bind http server socket")
        || l.contains("failed to bind")
        || l.contains("only one usage of each socket address")
}

// ---- Pairs ----------------------------------------------------------------

struct Pair {
    main: Arc<Managed>,
    worker: Arc<Managed>,
}

fn pairs() -> &'static Mutex<Vec<Pair>> {
    static P: OnceLock<Mutex<Vec<Pair>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Check every pair once. Returns nothing; dead pairs lose both servers.
fn check_pairs() {
    let mut list = lock(pairs());
    list.retain(|p| {
        let main_alive = p.main.alive();
        let worker_alive = p.worker.alive();
        if main_alive && worker_alive {
            return true;
        }
        let intentional = (!main_alive && p.main.intentional.load(Ordering::SeqCst))
            || (!worker_alive && p.worker.intentional.load(Ordering::SeqCst));
        if intentional {
            // The app stopped one on purpose; existing callers decide what
            // happens to the other.
            return false;
        }
        super::health::log(
            "pair_stopped",
            Some("one of the paired local model servers stopped"),
        );
        p.main.terminate();
        p.worker.terminate();
        false
    });
}

/// Watch two servers; when either one dies unexpectedly, stop both.
pub(crate) fn watch_pair(main: Arc<Managed>, worker: Arc<Managed>) {
    lock(pairs()).push(Pair { main, worker });
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("local-pair-watchdog".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_millis(200));
                check_pairs();
            });
    });
}

/// A warm relaunch replaced `old` with `new`; its workers follow the new one.
pub(crate) fn transfer(old: &Arc<Managed>, new: &Arc<Managed>) {
    for p in lock(pairs()).iter_mut() {
        if Arc::ptr_eq(&p.main, old) {
            p.main = new.clone();
        }
    }
}

/// Attach a worker to the main server that is current now, in case a warm
/// relaunch switched servers while the worker was loading.
pub(crate) fn attach_worker(captured: Arc<Managed>, worker: Arc<Managed>) {
    let slot = lock(super::global_slot());
    let main = slot
        .as_ref()
        .and_then(|s| s.managed.clone())
        .unwrap_or(captured);
    watch_pair(main, worker);
}

pub(crate) fn current_main() -> Option<Arc<Managed>> {
    let slot = lock(super::global_slot());
    slot.as_ref().and_then(|s| s.managed.clone())
}

// ---- Cancellation ---------------------------------------------------------

thread_local! {
    static LAST_BUSY: RefCell<Option<Weak<Managed>>> = const { RefCell::new(None) };
}

pub(crate) fn remember(m: Option<&Arc<Managed>>) {
    LAST_BUSY.with(|l| *l.borrow_mut() = m.map(Arc::downgrade));
}

pub(crate) fn take_remembered() -> Option<Arc<Managed>> {
    LAST_BUSY
        .with(|l| l.borrow_mut().take())
        .and_then(|w| w.upgrade())
}

pub(crate) fn forget(token: &str) {
    let _ = LAST_BUSY.try_with(|l| {
        let mut l = l.borrow_mut();
        if l.as_ref()
            .and_then(Weak::upgrade)
            .is_some_and(|m| m.token == token)
        {
            *l = None;
        }
    });
}

#[derive(Debug, PartialEq, Eq)]
enum Slots {
    Processing(usize),
    Unsupported,
    Unknown,
}

fn decode_chunked(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = body.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&body[..end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        body = &body[end + 2..];
        if size == 0 {
            return Some(out);
        }
        if body.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

fn parse_slots(response: &[u8]) -> Slots {
    let Some(end) = response.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Slots::Unknown;
    };
    let head = String::from_utf8_lossy(&response[..end]).to_ascii_lowercase();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(200) => {}
        Some(404 | 405 | 501) => return Slots::Unsupported,
        _ => return Slots::Unknown,
    }
    let body = &response[end + 4..];
    let decoded;
    let body = if head
        .lines()
        .any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked"))
    {
        let Some(d) = decode_chunked(body) else {
            return Slots::Unknown;
        };
        decoded = d;
        decoded.as_slice()
    } else {
        body
    };
    let Ok(serde_json::Value::Array(slots)) = serde_json::from_slice(body) else {
        return Slots::Unknown;
    };
    let mut busy = 0;
    for s in slots {
        match s.get("is_processing").and_then(serde_json::Value::as_bool) {
            Some(true) => busy += 1,
            Some(false) => {}
            None => return Slots::Unknown,
        }
    }
    Slots::Processing(busy)
}

impl Managed {
    fn slots(&self) -> Slots {
        if self.port_state() != PortState::Own {
            return Slots::Unknown;
        }
        let host = if self.host == "localhost" {
            "127.0.0.1"
        } else {
            self.host.as_str()
        };
        let Ok(ip) = host.parse::<std::net::IpAddr>() else {
            return Slots::Unknown;
        };
        let addr = SocketAddr::new(ip, self.record.port);
        let timeout = Duration::from_millis(500);
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
            return Slots::Unknown;
        };
        let _ = stream.set_write_timeout(Some(timeout));
        let path = if self.routed.load(Ordering::SeqCst) {
            "/slots?model=chat&autoload=false"
        } else {
            "/slots"
        };
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            self.token
        );
        if stream.write_all(request.as_bytes()).is_err() {
            return Slots::Unknown;
        }
        let until = Instant::now() + timeout;
        let mut data = Vec::new();
        let mut buf = [0u8; 8192];
        while Instant::now() < until && data.len() < 1024 * 1024 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let _ = stream.set_read_timeout(Some(left));
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    data.extend_from_slice(&buf[..n]);
                    // Stop early once a complete JSON reply is present.
                    if parse_slots(&data) != Slots::Unknown {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = stream.shutdown(Shutdown::Both);
        parse_slots(&data)
    }

    /// Wait until the server reports that the cancelled work ended. If it
    /// keeps generating, stop the server itself.
    fn confirm_cancelled(&self) -> bool {
        let until = Instant::now() + CANCEL_GRACE;
        loop {
            if self.exited() {
                return true;
            }
            let others = self.calls.load(Ordering::SeqCst).saturating_sub(1);
            let inflight = self
                .in_flight
                .get()
                .map_or(0, |n| n.load(Ordering::SeqCst).saturating_sub(1));
            let allowed = others.max(inflight);
            match self.slots() {
                Slots::Processing(0) => return true,
                Slots::Unsupported => {
                    // Older engines and disabled slot monitoring: closing the
                    // connection is the only signal they take.
                    super::health::log(
                        "cancel_unverified",
                        Some("the local model server does not report its slots"),
                    );
                    return false;
                }
                Slots::Processing(n) if n <= allowed && Instant::now() >= until => {
                    // Other requests still run on this server; keep it for them.
                    return false;
                }
                Slots::Processing(_) | Slots::Unknown => {}
            }
            if Instant::now() >= until {
                if allowed > 0 {
                    return false;
                }
                super::health::log(
                    "cancel_forced",
                    Some("the local model server kept generating after Stop"),
                );
                self.terminate();
                let gone = Instant::now() + Duration::from_secs(1);
                while !self.exited() && Instant::now() < gone {
                    std::thread::sleep(Duration::from_millis(20));
                }
                return self.exited();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Run a model call and, when the caller cancels it, make sure the server
/// stopped generating before returning.
pub(crate) fn with_cancel<T>(
    server: Option<&Arc<Managed>>,
    cancel: &CancelToken,
    call: impl FnOnce() -> T,
) -> T {
    let Some(server) = server else {
        return call();
    };
    server.calls.fetch_add(1, Ordering::SeqCst);
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let seen = Arc::new(AtomicBool::new(false));
    let monitor = {
        let done = done.clone();
        let seen = seen.clone();
        let server = server.clone();
        let cancel = cancel.clone();
        std::thread::Builder::new()
            .name("local-cancel-watch".into())
            .spawn(move || {
                let mut cancelled_at: Option<Instant> = None;
                let mut forced = false;
                loop {
                    let finished = lock(&done.0);
                    if *finished {
                        break;
                    }
                    let (finished, _) = done
                        .1
                        .wait_timeout(finished, Duration::from_millis(50))
                        .unwrap_or_else(|e| e.into_inner());
                    if *finished {
                        break;
                    }
                    drop(finished);
                    if cancel.is_cancelled() && cancelled_at.is_none() {
                        seen.store(true, Ordering::SeqCst);
                        cancelled_at = Some(Instant::now());
                    }
                    // The request itself hangs up on cancel. If it never
                    // returns, end the server so generation stops anyway.
                    if !forced && cancelled_at.is_some_and(|t| t.elapsed() >= CANCEL_GRACE * 2) {
                        forced = true;
                        if server.calls.load(Ordering::SeqCst) <= 1 {
                            server.terminate();
                        }
                    }
                }
            })
            .ok()
    };

    struct Finish<'a> {
        server: &'a Managed,
        done: Arc<(Mutex<bool>, Condvar)>,
    }
    impl Drop for Finish<'_> {
        fn drop(&mut self) {
            *lock(&self.done.0) = true;
            self.done.1.notify_all();
            self.server.calls.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let finish = Finish {
        server,
        done: done.clone(),
    };
    let result = call();
    *lock(&done.0) = true;
    done.1.notify_all();
    if let Some(m) = monitor {
        let _ = m.join();
    }
    if seen.load(Ordering::SeqCst) || cancel.is_cancelled() {
        server.confirm_cancelled();
    }
    drop(finish);
    result
}

#[cfg(test)]
#[path = "local_sidecar_safety_tests.rs"]
mod tests;
