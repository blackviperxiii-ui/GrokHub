//! Stdio MCP session. The child sits in its own process group (Unix) or job
//! (Windows) so shutdown kills the tree. A crashed child is an error string.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::rpc::{self, Era, RawTool};

/// How long the probe waits on `server/discover` before `initialize` goes out
/// anyway (a quiet server is session era). A later discover answer still wins.
const PROBE_WAIT: Duration = Duration::from_secs(2);

enum IoMsg {
    Msg(Value),
    Eof(String),
}

pub(crate) struct StdioConn {
    server: String,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Receiver<IoMsg>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    /// The stateless revision sent in every request's `_meta`; `None` after `initialize`.
    stateless: Option<&'static str>,
    /// How long the last `tools/list` may be reused (`ttlMs`); `None` keeps it.
    pub(crate) list_ttl: Option<Duration>,
    #[cfg(unix)]
    pgid: i32,
    #[cfg(windows)]
    job: usize,
    killed: bool,
    /// A request of the current call got no usable reply.
    pub(crate) lost: bool,
}

pub(crate) fn connect(
    server: &str,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
    timeout: Duration,
) -> Result<(StdioConn, Vec<RawTool>), String> {
    let mut conn = spawn(server, command, args, env, cwd)?;
    if let Era::Stateless(version) = open_era(&mut conn, timeout)? {
        conn.stateless = Some(version);
    }
    let tools = list_tools(&mut conn, timeout)?;
    Ok((conn, tools))
}

/// Probe with `server/discover` first, then fall back to `initialize` (stdio
/// "Backward Compatibility", MCP 2026-07-28). A server quiet past
/// [`PROBE_WAIT`] gets `initialize`; if its discover answer still arrives
/// first, that answer decides. The session handshake closes with
/// `notifications/initialized`.
fn open_era(conn: &mut StdioConn, timeout: Duration) -> Result<Era, String> {
    let deadline = Instant::now() + timeout;
    let discover = rpc::with_meta(serde_json::json!({}), rpc::STATELESS);
    let probe = conn.send("server/discover", discover)?;
    let first = conn.wait_for(&[probe], PROBE_WAIT.min(timeout), false)?;
    let mut probe_open = first.is_none();
    if let Some(reply) = first {
        if let era @ Era::Stateless(_) = rpc::pick_era(&conn.server, Some(&reply))? {
            return Ok(era);
        }
    }
    let init = conn.send("initialize", rpc::initialize_params())?;
    loop {
        let waiting = [init, probe];
        let ids = if probe_open {
            &waiting[..]
        } else {
            &waiting[..1]
        };
        let left = deadline.saturating_duration_since(Instant::now());
        let msg = conn.wait_for(ids, left, true)?.unwrap_or_default();
        if rpc::id_matches(&msg, probe) {
            probe_open = false;
            if let era @ Era::Stateless(_) = rpc::pick_era(&conn.server, Some(&msg))? {
                return Ok(era);
            }
            continue;
        }
        if let Some(err) = rpc::rpc_error(&msg) {
            return Err(err);
        }
        // Stdio has no version header; an unknown answer still ends the session.
        rpc::negotiate(&conn.server, msg.get("result").unwrap_or(&Value::Null))?;
        conn.write_value(&rpc::notification(
            "notifications/initialized",
            serde_json::json!({}),
        ))?;
        return Ok(Era::Session);
    }
}

impl StdioConn {
    pub(crate) fn call(
        &mut self,
        name: &str,
        args: &Value,
        key: Option<&str>,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<(String, bool, Value), String> {
        self.lost = false;
        // The cabin's own Cua gate decides in another process, so it is told
        // what the person asked for. No other server is.
        let ask = (self.server == nyx_core::CUA_MCP_SERVER)
            .then(crate::harness::provenance::ask_to_send)
            .flatten();
        let dress = |params: Value| {
            rpc::with_meta_field(
                rpc::with_key(params, key),
                crate::harness::provenance::ASK_META,
                ask.as_deref(),
            )
        };
        if self.stateless.is_some() {
            let server = self.server.clone();
            let session = super::elicit::hook_session().unwrap_or_default();
            let (text, failed, raw) = rpc::call_tool_raw(
                &server,
                &session,
                name,
                args,
                stop,
                &mut |method, params| {
                    let params = if method == "tools/call" {
                        dress(params)
                    } else {
                        params
                    };
                    let (timeout, stop) = rpc::wait_of(method, timeout, stop);
                    self.roundtrip_until(method, params, timeout, stop)
                },
            )?;
            return Ok((text, failed, raw));
        }
        let result = self.roundtrip_until(
            "tools/call",
            dress(serde_json::json!({"name": name, "arguments": args})),
            timeout,
            stop,
        )?;
        if result.get("resultType").and_then(Value::as_str) == Some("task") {
            return Err(format!(
                "MCP server `{}` returned a task on a connection that is not 2026-07-28",
                self.server
            ));
        }
        let (text, failed) = rpc::tool_output(&result);
        Ok((text, failed, result))
    }

    pub(crate) fn raw_rpc(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.roundtrip(method, params, timeout)
    }

    /// `resources/read` for one URI (MCP Apps `ui://` HTML, and other resources).
    pub(crate) fn read_resource(&mut self, uri: &str, timeout: Duration) -> Result<Value, String> {
        self.roundtrip("resources/read", serde_json::json!({ "uri": uri }), timeout)
    }

    /// `ping` in the session era; the stateless era dropped it, so `server/discover`.
    pub(crate) fn ping(&mut self, timeout: Duration) -> Result<(), String> {
        let method = if self.stateless.is_some() {
            "server/discover"
        } else {
            "ping"
        };
        self.roundtrip(method, serde_json::json!({}), timeout)
            .map(|_| ())
    }

    pub(crate) fn shutdown(&mut self) {
        self.kill_tree();
        self.stdin.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }

    fn roundtrip(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.roundtrip_until(method, params, timeout, &|| false)
    }

    fn roundtrip_until(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Value, String> {
        let reply = self
            .send(method, params)
            .and_then(|id| self.wait_for_until(&[id], timeout, true, stop));
        self.lost |= reply.is_err();
        rpc::take_result(&reply?.unwrap_or_default(), &mut self.lost)
    }

    /// Write one request (with `_meta` in the stateless era) and return its id.
    fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        let params = match self.stateless {
            Some(version) => rpc::with_meta(params, version),
            None => params,
        };
        self.write_value(&rpc::request(id, method, params))?;
        Ok(id)
    }

    /// The first reply to any of `ids`. At the deadline: kill the tree and
    /// fail when `kill`, else `None` and the child keeps running.
    fn wait_for(
        &mut self,
        ids: &[u64],
        timeout: Duration,
        kill: bool,
    ) -> Result<Option<Value>, String> {
        self.wait_for_until(ids, timeout, kill, &|| false)
    }

    fn handle_stdio_msg(&mut self, ids: &[u64], msg: IoMsg) -> Result<Option<Value>, String> {
        match msg {
            IoMsg::Msg(msg) => {
                if ids.iter().any(|id| rpc::id_matches(&msg, *id)) {
                    return Ok(Some(msg));
                }
                if let Some(reply) = super::elicit::answer_elicitation(&self.server, &msg) {
                    self.write_value(&reply)?;
                } else if msg.get("method").is_some() && msg.get("id").is_some() {
                    let rid = msg.get("id").cloned().unwrap_or(Value::Null);
                    self.write_value(&serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": rid,
                        "error": {"code": -32601, "message": "method not supported"}
                    }))?;
                }
                Ok(None)
            }
            IoMsg::Eof(err) => Err(if err.is_empty() {
                format!("MCP server `{}` stopped", self.server)
            } else {
                format!("MCP server `{}` stopped: {err}", self.server)
            }),
        }
    }

    fn wait_for_until(
        &mut self,
        ids: &[u64],
        timeout: Duration,
        kill: bool,
        stop: &dyn Fn() -> bool,
    ) -> Result<Option<Value>, String> {
        let deadline = Instant::now() + timeout;
        loop {
            // Drain any already-buffered messages first so a server that replies
            // and exits immediately cannot race ahead of `child_exited()`.
            while let Ok(msg) = self.rx.try_recv() {
                if let Some(found) = self.handle_stdio_msg(ids, msg)? {
                    return Ok(Some(found));
                }
            }
            if stop() {
                if kill {
                    self.kill_tree();
                }
                return Err(format!("MCP server `{0}` stopped", self.server));
            }
            let exited = self.child_exited();
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if !kill {
                    return Ok(None);
                }
                self.kill_tree();
                return Err(format!("MCP server `{0}` timed out", self.server));
            }
            let slice = if exited {
                left.min(Duration::from_millis(25))
            } else {
                left.min(Duration::from_millis(200))
            };
            match self.rx.recv_timeout(slice) {
                Ok(msg) => {
                    if let Some(found) = self.handle_stdio_msg(ids, msg)? {
                        return Ok(Some(found));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if exited {
                        return Err(format!("MCP server `{0}` stopped", self.server));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("MCP server `{}` stopped", self.server));
                }
            }
        }
    }

    fn write_value(&mut self, value: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(value).map_err(|err| err.to_string())?;
        line.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| format!("MCP server `{}` stopped", self.server))?;
        stdin
            .write_all(line.as_bytes())
            .map_err(|err| format!("MCP server `{}` stopped: {err}", self.server))?;
        stdin
            .flush()
            .map_err(|err| format!("MCP server `{}` stopped: {err}", self.server))?;
        Ok(())
    }

    fn child_exited(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        match child.try_wait() {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(_) => true,
        }
    }

    fn kill_tree(&mut self) {
        if self.killed {
            return;
        }
        self.killed = true;
        #[cfg(unix)]
        kill_group(self.pgid);
        #[cfg(windows)]
        terminate_job(self.job);
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
    }
}

impl Drop for StdioConn {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// List the server's tools again, after its `ttlMs` ran out.
pub(crate) fn relist(conn: &mut StdioConn, timeout: Duration) -> Result<Vec<RawTool>, String> {
    list_tools(conn, timeout)
}

fn list_tools(conn: &mut StdioConn, timeout: Duration) -> Result<Vec<RawTool>, String> {
    let mut all = list_pages(conn, timeout)?;
    rpc::sort_tools(&mut all);
    Ok(all)
}

fn list_pages(conn: &mut StdioConn, timeout: Duration) -> Result<Vec<RawTool>, String> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    conn.list_ttl = None;
    for _ in 0..100 {
        let mut params = serde_json::json!({});
        if let Some(token) = &cursor {
            params["cursor"] = serde_json::json!(token);
        }
        let mut result = conn.roundtrip("tools/list", params, timeout)?;
        if conn.stateless.is_some() {
            result = rpc::complete(&conn.server, result)?;
        }
        if cursor.is_none() {
            conn.list_ttl = rpc::list_ttl(&result);
        }
        let (page, next) = rpc::parse_tools(&result);
        all.extend(page);
        match next {
            Some(token) => cursor = Some(token),
            None => return Ok(all),
        }
    }
    Ok(all)
}

fn spawn(
    server: &str,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<StdioConn, String> {
    if command.trim().is_empty() {
        return Err(format!("MCP server `{server}` has no command"));
    }
    let args = super::browser::launch_args(server, command, args, env, cwd)?;
    let mut cmd = nyx_core::proc_util::command(command);
    cmd.args(&args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Round 3 item 38: `npx` and `uvx` servers skip brand-new releases.
        // The server's own env below wins.
        .envs(crate::package_age::env());
    for (key, value) in env {
        cmd.env(key, value);
    }
    // The cabin's window runs on X11; its children get Wayland back.
    let wayland = nyx_core::browser::wayland_for_child(
        |key| std::env::var(key).ok(),
        |name| env.contains_key(name) || std::env::var_os(name).is_some(),
    );
    for (name, value) in wayland {
        cmd.env(name, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("MCP server `{server}` failed to start: {err}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("MCP server `{server}` has no stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("MCP server `{server}` has no stdout"))?;
    let stderr = child.stderr.take();
    #[cfg(unix)]
    let pgid = child.id() as i32;
    #[cfg(windows)]
    let job = assign_job(child.id()).unwrap_or(0);
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || read_stdout(stdout, tx));
    if let Some(stderr) = stderr {
        std::thread::spawn(move || drain_stderr(stderr));
    }
    Ok(StdioConn {
        server: server.to_string(),
        child: Some(child),
        stdin: Some(stdin),
        rx,
        reader: Some(reader),
        next_id: 0,
        stateless: None,
        list_ttl: None,
        #[cfg(unix)]
        pgid,
        #[cfg(windows)]
        job,
        killed: false,
        lost: false,
    })
}

fn read_stdout(stdout: std::process::ChildStdout, tx: mpsc::Sender<IoMsg>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_message(&mut reader) {
            Ok(Some(msg)) => {
                if tx.send(IoMsg::Msg(msg)).is_err() {
                    break;
                }
            }
            Ok(None) => {
                let _ = tx.send(IoMsg::Eof(String::new()));
                break;
            }
            Err(err) => {
                let _ = tx.send(IoMsg::Eof(err));
                break;
            }
        }
    }
}

/// The largest message a server may send: one line, or one framed body.
pub(super) const MESSAGE_CAP: usize = 8 * 1024 * 1024;

/// Read one line, never holding more than `cap` bytes of it: a server that
/// streams without a newline fails here instead of growing memory without end.
pub(super) fn read_line_capped(
    reader: &mut impl BufRead,
    line: &mut String,
    cap: usize,
) -> Result<usize, String> {
    use std::io::Read;
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let n = reader
        .by_ref()
        .take(limit)
        .read_line(line)
        .map_err(|err| err.to_string())?;
    if line.len() > cap {
        return Err("message too large".into());
    }
    Ok(n)
}

fn read_message(reader: &mut impl BufRead) -> Result<Option<Value>, String> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = read_line_capped(reader, &mut line, MESSAGE_CAP)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((_, rest)) = trimmed
            .split_once(':')
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        {
            let len: usize = rest.trim().parse().map_err(|_| "bad framing".to_string())?;
            if len > MESSAGE_CAP {
                return Err("message too large".into());
            }
            loop {
                line.clear();
                let n = read_line_capped(reader, &mut line, MESSAGE_CAP)?;
                if n == 0 {
                    return Ok(None);
                }
                if line.trim().is_empty() {
                    break;
                }
            }
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf).map_err(|err| err.to_string())?;
            let text = String::from_utf8_lossy(&buf);
            return serde_json::from_str(&text)
                .map(Some)
                .map_err(|err| err.to_string());
        }
        if trimmed.starts_with('{') {
            return serde_json::from_str(trimmed)
                .map(Some)
                .map_err(|err| err.to_string());
        }
    }
}

fn drain_stderr(pipe: std::process::ChildStderr) {
    use std::io::Read;
    // Read and drop: a fixed buffer, whatever the server prints.
    let mut reader = pipe;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

#[cfg(unix)]
fn kill_group(pgid: i32) {
    if pgid > 1 {
        let own = unsafe { libc::getpgrp() };
        if pgid != own {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(windows)]
fn assign_job(pid: u32) -> Result<usize, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        if job.is_null() {
            return Err("job".into());
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION as *const _,
            u32::try_from(std::mem::size_of_val(&limits)).unwrap_or(u32::MAX),
        );
        if set == 0 {
            CloseHandle(job);
            return Err("job limits".into());
        }
        let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if process.is_null() {
            CloseHandle(job);
            return Err("process".into());
        }
        let assigned = AssignProcessToJobObject(job, process);
        CloseHandle(process);
        if assigned == 0 {
            CloseHandle(job);
            return Err("assign".into());
        }
        Ok(job as usize)
    }
}

#[cfg(windows)]
fn terminate_job(job: usize) {
    if job == 0 {
        return;
    }
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    unsafe {
        let handle = job as *mut _;
        TerminateJobObject(handle, 1);
        CloseHandle(handle);
    }
}

pub(crate) fn workspace_or(cwd: Option<PathBuf>, fallback: &Path) -> PathBuf {
    cwd.filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| fallback.to_path_buf())
}

#[cfg(test)]
mod capped_read_tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn a_line_with_no_end_fails_once_it_passes_the_cap() {
        let endless = std::io::repeat(b'x').take(64 * 1024);
        let mut reader = std::io::BufReader::new(endless);
        let mut line = String::new();
        let got = read_line_capped(&mut reader, &mut line, 1024);
        assert_eq!(got, Err("message too large".to_string()));
        assert!(line.len() <= 1025, "held {} bytes", line.len());
    }

    #[test]
    fn messages_under_the_cap_still_read() {
        let text = b"\n{\"jsonrpc\":\"2.0\",\"id\":1}\n";
        let mut reader = std::io::BufReader::new(&text[..]);
        let value = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(value["id"], 1);
        assert_eq!(read_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn lowercase_content_length_frame_reads() {
        let body = br#"{"jsonrpc":"2.0","id":7}"#;
        let framed = format!(
            "content-length: {}\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap()
        );
        let mut reader = std::io::BufReader::new(framed.as_bytes());
        let value = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(value["id"], 7);
    }
}
