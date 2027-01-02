//! Programmatic Tool Calling (PTC) script runner (`run_tool_script`).
//!
//! Runs a short deterministic Python 3 script with a stdio JSON-RPC bridge
//! limited to allowlisted read-only workspace tools. The gate treats the
//! script itself like a shell command.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{ToolCtx, ToolOutput};

pub const NAME: &str = "run_tool_script";
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const MAX_TIMEOUT_MS: u64 = 60_000;
pub const MAX_SCRIPT_BYTES: usize = 32 * 1024;
pub const MAX_TOOL_CALLS: usize = 32;
pub const MAX_OUTPUT_CHARS: usize = 16_000;
const MAX_STDOUT_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_STDERR_BYTES: u64 = 256 * 1024;
const MEMORY_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(20);

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let n = reader
        .by_ref()
        .take((limit + 1) as u64)
        .read_line(&mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > limit {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("PTC output line exceeded {limit} bytes"),
        ));
    }
    Ok(Some(line))
}

fn read_bounded_stderr<R: Read>(reader: R, limit: u64) -> String {
    let mut buf = String::new();
    let _ = reader.take(limit).read_to_string(&mut buf);
    buf
}

/// Strict allowlist of read-only tools reachable over the PTC RPC bridge.
/// Mutating, shell, desktop, and network tools are intentionally excluded.
pub const ALLOWED_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "skill",
    "diagnose",
    "scheduler_list",
    "local_ai_status",
];

pub fn is_allowed_tool(name: &str) -> bool {
    ALLOWED_TOOLS.contains(&name)
}

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Run a short Python 3 script to chain multiple read/search/compute tool calls in one turn (helpers: call_tool(name, args), read_file(path), list_dir(path), grep(pattern, path), glob(pattern, path)). Only read-only allowlisted tools are available; print the compact final result.",
        "parameters": {
            "type": "object",
            "properties": {
                "script": {
                    "type": "string",
                    "description": "Python 3 script body (max 32 KB). Use print(...) to emit the compact result."
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Optional timeout in milliseconds (default 30000, max 60000)."
                }
            },
            "required": ["script"],
            "additionalProperties": false
        }
    })
}

const PYTHON_HARNESS: &str = r#"
import io, json, os, sys, traceback

_rpc_in = sys.stdin
_rpc_out = sys.stdout

try:
    import resource
    _limit = int(
        os.environ.get("NYX_PTC_MEM_BYTES")
        or os.environ.get("LOADOUT_PTC_MEM_BYTES")
        or "536870912"
    )
    _soft, _hard = resource.getrlimit(resource.RLIMIT_AS)
    if _hard == resource.RLIM_INFINITY or _hard >= _limit:
        resource.setrlimit(resource.RLIMIT_AS, (_limit, _hard))
except Exception:
    pass

def call_tool(name, args=None):
    payload = {"op": "call", "name": str(name), "args": args if isinstance(args, dict) else {}}
    _rpc_out.write(json.dumps(payload) + "\n")
    _rpc_out.flush()
    line = _rpc_in.readline()
    if not line:
        raise RuntimeError("PTC RPC bridge closed")
    resp = json.loads(line)
    if not resp.get("ok"):
        raise RuntimeError(resp.get("error") or resp.get("text") or "tool call failed")
    return resp.get("text", "")

def read_file(path, offset=None, limit=None):
    a = {"target_file": path}
    if offset is not None:
        a["offset"] = offset
    if limit is not None:
        a["limit"] = limit
    return call_tool("read_file", a)

def list_dir(path="."):
    return call_tool("list_dir", {"path": path})

def grep(pattern, path="."):
    return call_tool("grep", {"pattern": pattern, "path": path})

def glob(pattern, path="."):
    return call_tool("glob", {"pattern": pattern, "path": path})

_init_line = _rpc_in.readline()
_init = json.loads(_init_line) if _init_line else {}
_code = _init.get("script", "")

_buf = io.StringIO()
sys.stdout = _buf
_err = None
try:
    _ns = {
        "__name__": "__main__",
        "call_tool": call_tool,
        "read_file": read_file,
        "list_dir": list_dir,
        "grep": grep,
        "glob": glob,
    }
    exec(compile(_code, "<ptc>", "exec"), _ns, _ns)
except BaseException as _e:
    if isinstance(_e, SystemExit) and (_e.code is None or _e.code == 0):
        pass
    else:
        _err = "".join(traceback.format_exception(type(_e), _e, _e.__traceback__))
finally:
    sys.stdout = _rpc_out

_rpc_out.write(json.dumps({"op": "done", "stdout": _buf.getvalue(), "error": _err}) + "\n")
_rpc_out.flush()
"#;

fn python_program() -> &'static str {
    #[cfg(windows)]
    {
        "python"
    }
    #[cfg(not(windows))]
    {
        "python3"
    }
}

fn timeout_from(args: &Value) -> Duration {
    let ms = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .min(MAX_TIMEOUT_MS);
    Duration::from_millis(ms)
}

fn clip_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!(
        "{kept}\n\n... (PTC output truncated: {} chars omitted) ...",
        count - max
    )
}

struct PtcProcess {
    child: Child,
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
    fn attach(child: &Child) -> Option<Self> {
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

impl PtcProcess {
    fn new(child: Child) -> Self {
        #[cfg(unix)]
        let pgid = i32::try_from(child.id()).unwrap_or(0);
        #[cfg(windows)]
        let job = WinJob::attach(&child);
        Self {
            child,
            #[cfg(unix)]
            pgid,
            #[cfg(windows)]
            job,
            killed: false,
        }
    }

    fn kill_tree(&mut self) {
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
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for PtcProcess {
    fn drop(&mut self) {
        self.kill_tree();
    }
}

fn spawn_python(cwd: &Path) -> Result<PtcProcess, String> {
    let py = python_program();
    let mut cmd = nyx_core::proc_util::command(py);
    cmd.args(["-I", "-B", "-u", "-c", PYTHON_HARNESS])
        .current_dir(cwd)
        .env("NYX_PTC_MEM_BYTES", MEMORY_LIMIT_BYTES.to_string())
        .env("LOADOUT_PTC_MEM_BYTES", MEMORY_LIMIT_BYTES.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
        .map(PtcProcess::new)
        .map_err(|e| format!("could not start {py} for PTC script: {e}"))
}

pub fn run(ctx: &ToolCtx<'_>, args: &Value) -> ToolOutput {
    run_with_clock(ctx, args, &Instant::now)
}

/// [`run`], timing the script against `clock`.
fn run_with_clock(ctx: &ToolCtx<'_>, args: &Value, clock: &dyn Fn() -> Instant) -> ToolOutput {
    let script = args
        .get("script")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if script.is_empty() {
        return ToolOutput::err("script is required");
    }
    if script.len() > MAX_SCRIPT_BYTES {
        return ToolOutput::err(format!(
            "PTC script is {} bytes, over the {} byte limit",
            script.len(),
            MAX_SCRIPT_BYTES
        ));
    }
    let cwd = match ctx.workspace.canonicalize() {
        Ok(p) => p,
        Err(e) => return ToolOutput::err(super::workspace_unavailable_error(ctx.workspace, &e)),
    };
    let timeout = timeout_from(args);
    // The script can write anywhere, so `/rewind step` gets the workspace as
    // it was before it, as for a shell command.
    crate::file_checkpoint::before_shell(&cwd, "python3 -");
    let mut proc = match spawn_python(&cwd) {
        Ok(p) => p,
        Err(e) => return ToolOutput::err(e),
    };

    let mut stdin = match proc.child.stdin.take() {
        Some(s) => s,
        None => {
            proc.kill_tree();
            return ToolOutput::err("PTC stdin pipe unavailable");
        }
    };
    let stdout = match proc.child.stdout.take() {
        Some(s) => s,
        None => {
            proc.kill_tree();
            return ToolOutput::err("PTC stdout pipe unavailable");
        }
    };
    let stderr = proc.child.stderr.take();

    // Send the script payload over stdin so we never hit OS argv length limits.
    let init_line = format!("{}\n", json!({ "script": script }));
    if let Err(e) = stdin
        .write_all(init_line.as_bytes())
        .and_then(|_| stdin.flush())
    {
        proc.kill_tree();
        return ToolOutput::err(format!("failed to send PTC script: {e}"));
    }

    let (line_tx, line_rx) = mpsc::channel::<Result<String, String>>();
    let reader_handle = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_bounded_line(&mut reader, MAX_STDOUT_LINE_BYTES) {
                Ok(None) => break,
                Ok(Some(line)) => {
                    if line_tx.send(Ok(line)).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = line_tx.send(Err(e.to_string()));
                    break;
                }
            }
        }
    });

    let stderr_handle = thread::spawn(move || {
        stderr
            .map(|se| read_bounded_stderr(se, MAX_STDERR_BYTES))
            .unwrap_or_default()
    });

    let deadline = clock() + timeout;
    let mut call_count = 0usize;
    let mut final_out: Option<ToolOutput> = None;

    loop {
        if (ctx.stop)() {
            proc.kill_tree();
            drop(stdin);
            drop(line_rx);
            return ToolOutput::err(crate::gate::user_cancelled(NAME));
        }
        let now = clock();
        if now >= deadline {
            proc.kill_tree();
            drop(stdin);
            drop(line_rx);
            return ToolOutput::err(format!(
                "PTC script timed out after {} ms",
                timeout.as_millis()
            ));
        }
        let wait = deadline.saturating_duration_since(now).min(POLL);
        match line_rx.recv_timeout(wait) {
            Ok(Ok(line)) => {
                let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
                    continue;
                };
                match msg.get("op").and_then(Value::as_str) {
                    Some("call") => {
                        let tool_name =
                            msg.get("name").and_then(Value::as_str).unwrap_or("").trim();
                        let tool_args = msg.get("args").cloned().unwrap_or_else(|| json!({}));
                        let resp = if !is_allowed_tool(tool_name) {
                            json!({
                                "ok": false,
                                "error": format!(
                                    "tool `{tool_name}` is not allowed in {NAME} (read-only allowlist)"
                                )
                            })
                        } else if call_count >= MAX_TOOL_CALLS {
                            json!({
                                "ok": false,
                                "error": format!("PTC tool-call limit ({MAX_TOOL_CALLS}) reached")
                            })
                        } else {
                            call_count += 1;
                            let out = super::dispatch_readonly(ctx, tool_name, &tool_args);
                            json!({
                                "ok": !out.failed,
                                "text": out.text,
                                "error": if out.failed { Value::String(out.text) } else { Value::Null }
                            })
                        };
                        let reply = format!("{resp}\n");
                        if stdin
                            .write_all(reply.as_bytes())
                            .and_then(|_| stdin.flush())
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some("done") => {
                        let out_text = msg.get("stdout").and_then(Value::as_str).unwrap_or("");
                        let err_text = msg.get("error").and_then(Value::as_str);
                        if let Some(err) = err_text.filter(|s| !s.trim().is_empty()) {
                            let combined = if out_text.trim().is_empty() {
                                err.to_string()
                            } else {
                                format!("{out_text}\n{err}")
                            };
                            final_out =
                                Some(ToolOutput::err(clip_chars(&combined, MAX_OUTPUT_CHARS)));
                        } else {
                            final_out =
                                Some(ToolOutput::ok(clip_chars(out_text, MAX_OUTPUT_CHARS)));
                        }
                        break;
                    }
                    _ => {}
                }
            }
            Ok(Err(e)) => {
                final_out = Some(ToolOutput::err(format!("PTC read error: {e}")));
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    let wait_deadline = Instant::now() + Duration::from_millis(250);
    let mut status = None;
    while Instant::now() < wait_deadline {
        match proc.child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) => thread::sleep(POLL),
            Err(_) => break,
        }
    }
    proc.kill_tree();
    if let Some(out) = final_out {
        return out;
    }
    let _ = reader_handle.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();
    let code = status.and_then(|s| s.code()).unwrap_or(1);
    let detail = if stderr_text.trim().is_empty() {
        format!("PTC script exited with status {code} without a result")
    } else {
        format!(
            "PTC script exited with status {code}:\n{}",
            clip_chars(stderr_text.trim(), MAX_OUTPUT_CHARS)
        )
    };
    ToolOutput::err(detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-ptc-{tag}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn ctx_for<'a>(ws: &'a Path, stop: &'a dyn Fn() -> bool) -> ToolCtx<'a> {
        ToolCtx {
            workspace: ws,
            desktop: None,
            stop,
            tasks: None,
            owner: None,
            session: Some("ptc-test"),
            live: None,
        }
    }

    #[test]
    fn ptc_chains_glob_and_read_file_in_one_turn() {
        let ws = temp_ws("chain");
        fs::write(ws.join("a.txt"), "alpha=10\n").unwrap();
        fs::write(ws.join("b.txt"), "beta=25\n").unwrap();
        let stop = || false;
        let ctx = ctx_for(&ws, &stop);

        let script = r#"
import json
files = [l.strip() for l in glob("*.txt").splitlines() if l.strip()]
total = 0
for f in sorted(files):
    text = read_file(f)
    for line in text.splitlines():
        if "=" in line:
            total += int(line.split("=", 1)[1].strip())
print(json.dumps({"count": len(files), "total": total}))
"#;
        let out = run(&ctx, &json!({ "script": script }));
        assert!(!out.failed, "PTC failed: {}", out.text);
        let parsed: Value = serde_json::from_str(out.text.trim()).expect("valid json output");
        assert_eq!(parsed["count"], 2);
        assert_eq!(parsed["total"], 35);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn ptc_refuses_mutating_and_shell_tools() {
        let ws = temp_ws("refuse");
        let stop = || false;
        let ctx = ctx_for(&ws, &stop);

        let script = r#"
for bad in ["write", "search_replace", "run_terminal_command", "click"]:
    try:
        call_tool(bad, {})
        print("UNEXPECTED", bad)
    except RuntimeError as e:
        assert "not allowed" in str(e), str(e)
print("ALL_REFUSED")
"#;
        let out = run(&ctx, &json!({ "script": script }));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(out.text.trim(), "ALL_REFUSED");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn ptc_enforces_tool_call_cap_and_script_size_cap() {
        let ws = temp_ws("caps");
        fs::write(ws.join("x.txt"), "hi\n").unwrap();
        let stop = || false;
        let ctx = ctx_for(&ws, &stop);

        let big = "a".repeat(MAX_SCRIPT_BYTES + 1);
        let out_big = run(&ctx, &json!({ "script": big }));
        assert!(out_big.failed);
        assert!(out_big.text.contains("byte limit"));

        let script = r#"
hit = False
for i in range(40):
    try:
        list_dir(".")
    except RuntimeError as e:
        if "tool-call limit" in str(e):
            hit = True
            break
print("HIT_CAP" if hit else "NO_CAP")
"#;
        let out = run(&ctx, &json!({ "script": script }));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(out.text.trim(), "HIT_CAP");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn ptc_enforces_timeout() {
        let ws = temp_ws("timeout");
        let stop = || false;
        let ctx = ctx_for(&ws, &stop);
        let out = run(
            &ctx,
            &json!({
                "script": "import time\ntime.sleep(5)\n",
                "timeout_ms": 200
            }),
        );
        assert!(out.failed);
        assert!(out.text.contains("timed out"), "{}", out.text);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn read_bounded_line_reads_valid_lines_until_eof_and_rejects_oversized() {
        let mut ok = BufReader::new(b"abcd\nefgh\n".as_slice());
        assert_eq!(
            read_bounded_line(&mut ok, 5).unwrap().as_deref(),
            Some("abcd\n")
        );
        assert_eq!(
            read_bounded_line(&mut ok, 5).unwrap().as_deref(),
            Some("efgh\n")
        );
        assert_eq!(read_bounded_line(&mut ok, 5).unwrap(), None);

        let mut too_big = BufReader::new(b"abcdef\n".as_slice());
        let err = read_bounded_line(&mut too_big, 5).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn read_bounded_stderr_caps_oversized_output() {
        let long = "x".repeat(64);
        assert_eq!(read_bounded_stderr(long.as_bytes(), 16).len(), 16);
    }

    #[test]
    fn python_harness_accepts_both_nyx_and_loadout_mem_env() {
        assert!(PYTHON_HARNESS.contains("NYX_PTC_MEM_BYTES"));
        assert!(PYTHON_HARNESS.contains("LOADOUT_PTC_MEM_BYTES"));
    }

    /// A killed grandchild stays a zombie until init collects it, which a
    /// container's init may never do.
    #[cfg(unix)]
    fn is_zombie(pid: i32) -> bool {
        fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| Some(stat.rsplit_once(')')?.1.trim_start().starts_with('Z')))
            .unwrap_or(false)
    }

    #[cfg(unix)]
    fn wait_pid_gone(pid: i32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            if is_zombie(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Starts a grandchild that outlives any wait in these tests, then
    /// publishes its pid in one rename so the file is never seen half written.
    #[cfg(unix)]
    const TREE_SCRIPT: &str = r#"
import os, subprocess, time
p = subprocess.Popen(['sleep', '600'])
with open('grandchild.tmp', 'w') as f:
    f.write(str(p.pid))
os.replace('grandchild.tmp', 'grandchild.pid')
time.sleep(600)
"#;

    #[cfg(unix)]
    #[test]
    fn ptc_timeout_kills_grandchild_process_tree() {
        let ws = temp_ws("tree-timeout");
        let pid_file = ws.join("grandchild.pid");
        let give_up = Instant::now() + Duration::from_secs(60);
        let stop = || Instant::now() >= give_up;
        let ctx = ctx_for(&ws, &stop);
        // The timeout clock stands still until the grandchild runs, however
        // long Python takes to start.
        let start = Instant::now();
        let clock = || {
            if pid_file.exists() {
                start + Duration::from_secs(1)
            } else {
                start
            }
        };
        let out = run_with_clock(
            &ctx,
            &json!({
                "script": TREE_SCRIPT,
                "timeout_ms": 400
            }),
            &clock,
        );
        assert!(out.failed, "expected timeout failure: {}", out.text);
        assert_eq!(out.text, "PTC script timed out after 400 ms");
        let pid: i32 = fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(
            wait_pid_gone(pid),
            "grandchild pid {pid} survived PTC timeout"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[cfg(unix)]
    #[test]
    fn ptc_cancel_kills_grandchild_process_tree() {
        let ws = temp_ws("tree-cancel");
        let pid_file = ws.join("grandchild.pid");
        let stop_path = pid_file.clone();
        let stop = move || stop_path.exists();
        let ctx = ctx_for(&ws, &stop);
        let out = run(
            &ctx,
            &json!({
                "script": TREE_SCRIPT,
                "timeout_ms": MAX_TIMEOUT_MS
            }),
        );
        assert!(out.failed, "expected cancel failure: {}", out.text);
        assert_eq!(out.text, crate::gate::user_cancelled(NAME));
        let pid: i32 = fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(
            wait_pid_gone(pid),
            "grandchild pid {pid} survived PTC cancellation"
        );
        let _ = fs::remove_dir_all(&ws);
    }
}
