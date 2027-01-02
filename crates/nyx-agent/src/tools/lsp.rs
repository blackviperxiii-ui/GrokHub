//! Read-only Language Server Protocol tool (`lsp`): lazily spawns a configured
//! language server per `(session, workspace, language)` and exposes
//! `diagnostics`, `definition`, `references`, and `hover` with capped output.
//! The server starts in the folder with everything the folder configures.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{reach, str_field, ToolOutput};

pub const NAME: &str = "lsp";
/// Matches `grep.rs` output caps so LSP payloads stay bounded in model context.
pub const LINE_CHARS: usize = 2_000;
pub const OUTPUT_BYTES: usize = 40_000;
const MAX_LOCATIONS: usize = 200;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const WARMUP_WINDOW: Duration = Duration::from_secs(20);
/// Maximum open documents per language server before evicting the LRU entry
/// via `textDocument/didClose`.
const MAX_OPEN_DOCS: usize = 32;
/// Consecutive request timeouts before hard-killing and restarting a hung server.
const MAX_CONSECUTIVE_TIMEOUTS: u32 = 3;
/// Cap on buffered JSON-RPC responses so late responses for timed-out requests
/// never grow memory without bound.
const MAX_PENDING_RESPONSES: usize = 64;
/// Cap on cached `publishDiagnostics` entries per client.
const MAX_CACHED_DIAGNOSTICS: usize = 128;
/// Total wall-clock budget for post-edit LSP diagnostics after a write batch.
pub(crate) const POST_EDIT_DIAGNOSTICS_BUDGET: Duration = Duration::from_secs(3);
/// Maximum number of new diagnostic lines attached after a write batch.
const POST_EDIT_MAX_DIAGNOSTICS: usize = 20;
/// Maximum UTF-8 bytes for the post-edit LSP diagnostics note.
const POST_EDIT_OUTPUT_BYTES: usize = 4_000;
/// How long an empty `publishDiagnostics` settles during post-edit checks
/// before treating the edited file as clean.
const POST_EDIT_EMPTY_SETTLE: Duration = Duration::from_millis(600);
/// How long an empty `publishDiagnostics` must stand, with no newer publish for
/// the file, before a warm server's empty list counts as the answer: some
/// servers publish a quick syntax pass before the type check
/// (typescript-language-server does). Inside the [`WARMUP_WINDOW`] only a
/// non-empty publish ends the wait early, since a cold server's first check
/// (cargo check, tsserver's first pass) can land seconds after its empty pass.
const EMPTY_PUBLISH_SETTLE: Duration = Duration::from_secs(1);

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Read-only Language Server Protocol lookup for diagnostics, definition, references, and hover using an already-installed server (rust-analyzer, typescript-language-server, pyright-langserver, gopls). Falls back to grep/repo_map if no server is installed.",
        "parameters": {
            "type": "object",
            "properties": {
                "operation": {
                    "type": "string",
                    "enum": ["diagnostics", "definition", "references", "hover"]
                },
                "path": {
                    "type": "string",
                    "description": "Workspace-relative file path."
                },
                "line": {
                    "type": "integer",
                    "description": "1-based line number (required for definition, references, hover)."
                },
                "column": {
                    "type": "integer",
                    "description": "1-based column number (defaults to 1)."
                }
            },
            "required": ["operation", "path"],
            "additionalProperties": false
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerKind {
    Rust,
    TypeScript,
    Python,
    Go,
}

impl ServerKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Rust => "rust-analyzer",
            Self::TypeScript => "typescript-language-server",
            Self::Python => "pyright-langserver",
            Self::Go => "gopls",
        }
    }

    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &[],
            Self::TypeScript | Self::Python | Self::Go => &["--stdio"],
        }
    }

    pub fn language_id(self, path: &Path) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => match path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("tsx") => "typescriptreact",
                Some("jsx") => "javascriptreact",
                Some("js" | "mjs" | "cjs") => "javascript",
                _ => "typescript",
            },
            Self::Python => "python",
            Self::Go => "go",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PoolKey {
    session: String,
    workspace: PathBuf,
    kind: ServerKind,
}

struct PendingMap {
    next_id: i64,
    responses: HashMap<i64, Value>,
    /// The latest `publishDiagnostics` per [`canonical_uri_key`], with when it came.
    diagnostics: HashMap<String, (Instant, Vec<Value>)>,
    consecutive_timeouts: u32,
    closed: bool,
}

impl PendingMap {
    fn insert_response(&mut self, id: i64, msg: Value) {
        if !self.responses.contains_key(&id) {
            while self.responses.len() >= MAX_PENDING_RESPONSES {
                let Some(&oldest) = self.responses.keys().min() else {
                    break;
                };
                self.responses.remove(&oldest);
            }
        }
        self.responses.insert(id, msg);
    }

    fn insert_diagnostics(&mut self, key: String, at: Instant, diags: Vec<Value>) {
        if !self.diagnostics.contains_key(&key) {
            while self.diagnostics.len() >= MAX_CACHED_DIAGNOSTICS {
                let Some(oldest) = self
                    .diagnostics
                    .iter()
                    .min_by_key(|(_, (ts, _))| *ts)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.diagnostics.remove(&oldest);
            }
        }
        self.diagnostics.insert(key, (at, diags));
    }
}

struct SharedState {
    inner: Mutex<PendingMap>,
    cv: Condvar,
}

impl SharedState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(PendingMap {
                next_id: 1,
                responses: HashMap::new(),
                diagnostics: HashMap::new(),
                consecutive_timeouts: 0,
                closed: false,
            }),
            cv: Condvar::new(),
        })
    }
}

struct OpenedDoc {
    version: i32,
    text: String,
    last_used: u64,
}

#[derive(Default)]
struct OpenedDocs {
    tick: u64,
    docs: HashMap<String, OpenedDoc>,
}

enum RequestError {
    TimedOut { msg: String, hung: bool },
    Closed(String),
    Other(String),
}

impl RequestError {
    fn into_message(self) -> String {
        match self {
            Self::TimedOut { msg, .. } | Self::Closed(msg) | Self::Other(msg) => msg,
        }
    }

    fn needs_hard_restart(&self) -> bool {
        matches!(self, Self::TimedOut { hung: true, .. } | Self::Closed(_))
    }
}

struct LspClient {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    state: Arc<SharedState>,
    opened: Mutex<OpenedDocs>,
    started_at: Instant,
}

fn pool() -> &'static Mutex<HashMap<PoolKey, Arc<LspClient>>> {
    static POOL: OnceLock<Mutex<HashMap<PoolKey, Arc<LspClient>>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn missing_server_message(cmd: &str) -> String {
    format!(
        "No language server (`{cmd}`) is installed on PATH. Do not auto-install; fall back to `grep` and `repo_map`."
    )
}

/// Locate an executable binary on `PATH` without spawning a shell or installing anything.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    find_binary_in_paths(name, &path_var)
}

fn find_binary_in_paths(name: &str, path_var: &OsStr) -> Option<PathBuf> {
    let candidates: Vec<String> = if cfg!(windows) {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat") {
            vec![name.to_string()]
        } else {
            vec![
                format!("{name}.exe"),
                format!("{name}.cmd"),
                format!("{name}.bat"),
                name.to_string(),
            ]
        }
    } else {
        vec![name.to_string()]
    };
    for dir in std::env::split_paths(path_var) {
        for cand in &candidates {
            let full = dir.join(cand);
            if full.is_file() {
                if name == "rust-analyzer" {
                    let version = nyx_core::proc_util::output_within(
                        nyx_core::proc_util::command(&full).arg("--version"),
                        Duration::from_secs(10),
                        4 * 1024,
                    );
                    if version.is_none() {
                        continue;
                    }
                }
                return Some(full);
            }
        }
    }
    None
}

fn encode_lsp_message(payload: &Value) -> Result<Vec<u8>, String> {
    let json = serde_json::to_vec(payload).map_err(|e| format!("lsp encode error: {e}"))?;
    let mut frame = format!("Content-Length: {}\r\n\r\n", json.len()).into_bytes();
    frame.extend_from_slice(&json);
    Ok(frame)
}

const MAX_LSP_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

fn read_lsp_message<R: BufRead>(reader: &mut R) -> Result<Option<Value>, String> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("lsp header read error: {e}"))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
    }
    let len = content_length.ok_or_else(|| "missing Content-Length header".to_string())?;
    if len > MAX_LSP_MESSAGE_BYTES {
        return Err(format!(
            "lsp message too large ({len} bytes, max {MAX_LSP_MESSAGE_BYTES})"
        ));
    }
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .map_err(|e| format!("lsp body read error: {e}"))?;
    let val: Value =
        serde_json::from_slice(&buf).map_err(|e| format!("lsp JSON decode error: {e}"))?;
    Ok(Some(val))
}

impl LspClient {
    /// `started_at` is when the server counts as started for the [`WARMUP_WINDOW`].
    fn spawn(
        bin: &Path,
        args: &[&str],
        workspace: &Path,
        started_at: Instant,
        init_timeout: Duration,
    ) -> Result<Arc<Self>, String> {
        let mut cmd = nyx_core::proc_util::command(bin);
        cmd.args(args)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to start `{}`: {e}", bin.display()))?;
        let stdin = match child.stdin.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("failed to open LSP stdin".to_string());
            }
        };
        let stdout = match child.stdout.take() {
            Some(s) => s,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("failed to open LSP stdout".to_string());
            }
        };

        let client = Arc::new(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            state: SharedState::new(),
            opened: Mutex::new(OpenedDocs::default()),
            started_at,
        });

        let weak = Arc::downgrade(&client);
        std::thread::Builder::new()
            .name("lsp-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                while let Ok(Some(msg)) = read_lsp_message(&mut reader) {
                    let Some(strong) = weak.upgrade() else {
                        break;
                    };
                    if let Some(method) = msg.get("method").and_then(Value::as_str) {
                        if let Some(req_id) = msg.get("id") {
                            let result = if method == "workspace/configuration" {
                                json!([])
                            } else {
                                Value::Null
                            };
                            let reply = json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": result,
                            });
                            if let Ok(bytes) = encode_lsp_message(&reply) {
                                if let Ok(mut guard) = strong.stdin.lock() {
                                    let _ = guard.write_all(&bytes);
                                    let _ = guard.flush();
                                }
                            }
                            continue;
                        }
                        if method == "textDocument/publishDiagnostics" {
                            if let Some(uri) = msg
                                .get("params")
                                .and_then(|p| p.get("uri"))
                                .and_then(Value::as_str)
                            {
                                let diags = msg
                                    .get("params")
                                    .and_then(|p| p.get("diagnostics"))
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                                let mut inner =
                                    strong.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                                inner.insert_diagnostics(
                                    canonical_uri_key(uri),
                                    Instant::now(),
                                    diags,
                                );
                                strong.state.cv.notify_all();
                            }
                        }
                        continue;
                    }
                    if let Some(id) = msg.get("id").and_then(Value::as_i64) {
                        let mut inner =
                            strong.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                        inner.insert_response(id, msg);
                        strong.state.cv.notify_all();
                    }
                }
                if let Some(strong) = weak.upgrade() {
                    let mut inner = strong.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                    inner.closed = true;
                    strong.state.cv.notify_all();
                }
            })
            .map_err(|e| format!("failed to spawn LSP reader thread: {e}"))?;

        client.initialize(workspace, init_timeout)?;
        Ok(client)
    }

    /// True only when the protocol stream is open, consecutive timeouts are
    /// below [`MAX_CONSECUTIVE_TIMEOUTS`], and `try_wait` confirms the child
    /// process has not exited.
    fn is_alive(&self) -> bool {
        let open = self
            .state
            .inner
            .lock()
            .map(|s| !s.closed && s.consecutive_timeouts < MAX_CONSECUTIVE_TIMEOUTS)
            .unwrap_or(false);
        if !open {
            return false;
        }
        let Ok(mut child) = self.child.lock() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    fn send_notification(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let bytes = encode_lsp_message(&msg)?;
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| "lsp stdin mutex poisoned".to_string())?;
        if let Err(e) = stdin.write_all(&bytes).and_then(|()| stdin.flush()) {
            if let Ok(mut inner) = self.state.inner.lock() {
                inner.closed = true;
                self.state.cv.notify_all();
            }
            return Err(format!("lsp write error: {e}"));
        }
        Ok(())
    }

    fn request_checked(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        count_timeout: bool,
    ) -> Result<Value, RequestError> {
        let id = {
            let mut inner = self
                .state
                .inner
                .lock()
                .map_err(|_| RequestError::Other("lsp state mutex poisoned".to_string()))?;
            if inner.closed {
                return Err(RequestError::Closed("language server exited".into()));
            }
            let id = inner.next_id;
            inner.next_id += 1;
            id
        };
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let bytes = encode_lsp_message(&msg).map_err(RequestError::Other)?;
        {
            let mut stdin = self
                .stdin
                .lock()
                .map_err(|_| RequestError::Other("lsp stdin mutex poisoned".to_string()))?;
            if let Err(e) = stdin.write_all(&bytes).and_then(|()| stdin.flush()) {
                if let Ok(mut inner) = self.state.inner.lock() {
                    inner.closed = true;
                    self.state.cv.notify_all();
                }
                return Err(RequestError::Closed(format!("lsp write error: {e}")));
            }
        }

        let deadline = Instant::now() + timeout;
        let mut inner = self
            .state
            .inner
            .lock()
            .map_err(|_| RequestError::Other("lsp state mutex poisoned".to_string()))?;
        loop {
            if let Some(resp) = inner.responses.remove(&id) {
                inner.consecutive_timeouts = 0;
                if let Some(err) = resp.get("error") {
                    let detail = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown LSP error");
                    return Err(RequestError::Other(format!(
                        "LSP error ({method}): {detail}"
                    )));
                }
                return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
            }
            if inner.closed {
                return Err(RequestError::Closed(format!(
                    "language server closed during `{method}`"
                )));
            }
            let now = Instant::now();
            if now >= deadline {
                let hung = if count_timeout {
                    inner.consecutive_timeouts = inner.consecutive_timeouts.saturating_add(1);
                    let tripped = inner.consecutive_timeouts >= MAX_CONSECUTIVE_TIMEOUTS;
                    if tripped {
                        inner.closed = true;
                        self.state.cv.notify_all();
                    }
                    tripped
                } else {
                    false
                };
                return Err(RequestError::TimedOut {
                    msg: format!("LSP request `{method}` timed out"),
                    hung,
                });
            }
            let wait = deadline - now;
            let (guard, timed) = self
                .state
                .cv
                .wait_timeout(inner, wait)
                .map_err(|_| RequestError::Other("lsp condvar error".to_string()))?;
            inner = guard;
            if timed.timed_out() && !inner.responses.contains_key(&id) {
                let hung = if count_timeout {
                    inner.consecutive_timeouts = inner.consecutive_timeouts.saturating_add(1);
                    let tripped = inner.consecutive_timeouts >= MAX_CONSECUTIVE_TIMEOUTS;
                    if tripped {
                        inner.closed = true;
                        self.state.cv.notify_all();
                    }
                    tripped
                } else {
                    false
                };
                return Err(RequestError::TimedOut {
                    msg: format!("LSP request `{method}` timed out"),
                    hung,
                });
            }
        }
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        self.request_checked(method, params, timeout, true)
            .map_err(RequestError::into_message)
    }

    fn initialize(&self, workspace: &Path, timeout: Duration) -> Result<(), String> {
        let root_uri = path_to_uri(workspace);
        let name = workspace
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "workspaceFolders": [{ "uri": root_uri, "name": name }],
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true },
                    "definition": { "linkSupport": true },
                    "references": {},
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "publishDiagnostics": { "relatedInformation": true },
                    "diagnostic": {}
                }
            }
        });
        let _ = self.request("initialize", params, timeout)?;
        self.send_notification("initialized", json!({}))
    }

    fn sync_file(
        &self,
        uri: &str,
        language_id: &str,
        text: &str,
        send_save_on_open: bool,
    ) -> Result<(), String> {
        let mut opened = self
            .opened
            .lock()
            .map_err(|_| "lsp opened mutex poisoned".to_string())?;
        opened.tick = opened.tick.saturating_add(1);
        let tick = opened.tick;
        if let Some(doc) = opened.docs.get_mut(uri) {
            doc.last_used = tick;
            if doc.text != text {
                doc.version += 1;
                doc.text = text.to_string();
                let next_ver = doc.version;
                drop(opened);
                self.state
                    .inner
                    .lock()
                    .map_err(|_| "lsp state mutex poisoned".to_string())?
                    .diagnostics
                    .remove(&canonical_uri_key(uri));
                self.send_notification(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": next_ver },
                        "contentChanges": [{ "text": text }]
                    }),
                )?;
                self.send_notification(
                    "textDocument/didSave",
                    json!({
                        "textDocument": { "uri": uri },
                        "text": text,
                    }),
                )?;
            }
            return Ok(());
        }
        opened.docs.insert(
            uri.to_string(),
            OpenedDoc {
                version: 1,
                text: text.to_string(),
                last_used: tick,
            },
        );
        let mut evicted: Vec<String> = Vec::new();
        while opened.docs.len() > MAX_OPEN_DOCS {
            let Some(lru_uri) = opened
                .docs
                .iter()
                .filter(|(k, _)| k.as_str() != uri)
                .min_by_key(|(_, doc)| doc.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            opened.docs.remove(&lru_uri);
            evicted.push(lru_uri);
        }
        drop(opened);

        for old_uri in evicted {
            if let Ok(mut inner) = self.state.inner.lock() {
                inner.diagnostics.remove(&canonical_uri_key(&old_uri));
            }
            self.send_notification(
                "textDocument/didClose",
                json!({
                    "textDocument": { "uri": old_uri }
                }),
            )?;
        }

        if let Err(e) = self.send_notification(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text,
                }
            }),
        ) {
            if let Ok(mut opened) = self.opened.lock() {
                opened.docs.remove(uri);
            }
            return Err(e);
        }
        if send_save_on_open {
            self.send_notification(
                "textDocument/didSave",
                json!({
                    "textDocument": { "uri": uri },
                    "text": text,
                }),
            )?;
        }
        Ok(())
    }

    fn hard_kill(&self) {
        if let Ok(mut inner) = self.state.inner.lock() {
            inner.closed = true;
            self.state.cv.notify_all();
        }
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn shutdown(&self) {
        let _ = self.request_checked("shutdown", Value::Null, Duration::from_millis(500), false);
        let _ = self.send_notification("exit", Value::Null);
        self.hard_kill();
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn strip_verbatim(p: &Path) -> PathBuf {
    let raw = p.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p.to_path_buf()
    }
}

pub fn path_to_uri(path: &Path) -> String {
    let abs = fs::canonicalize(path)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| strip_verbatim(path));
    let mut s = abs.to_string_lossy().replace('\\', "/");
    if !s.starts_with('/') {
        s = format!("/{s}");
    }
    format!("file://{}", percent_encode_path(&s))
}

/// Percent-encodes a `/`-separated path for a `file://` URI, keeping RFC 3986
/// unreserved characters, `/` and `:` (as in a `C:` drive).
fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/' | b':') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Decodes `%XX` escapes; a `%` without two hex digits after it stays as is.
fn percent_decode(text: &str) -> String {
    let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(hi), Some(lo)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2))) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn canonical_uri_key(uri: &str) -> String {
    let decoded = percent_decode(uri);
    if cfg!(windows) {
        decoded.to_ascii_lowercase()
    } else {
        decoded
    }
}

fn uri_to_display(workspace: &Path, uri: &str) -> String {
    let trimmed = percent_decode(
        uri.strip_prefix("file:///")
            .or_else(|| uri.strip_prefix("file://"))
            .unwrap_or(uri),
    );
    let path = if (cfg!(windows) && trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':')
        || !uri.starts_with("file:///")
    {
        PathBuf::from(trimmed)
    } else {
        PathBuf::from(format!("/{trimmed}"))
    };
    let root = fs::canonicalize(workspace)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| strip_verbatim(workspace));
    let clean = fs::canonicalize(&path)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| strip_verbatim(&path));
    if let Ok(rel) = clean.strip_prefix(&root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    clean.to_string_lossy().replace('\\', "/")
}

/// Cap tool output on a UTF-8 boundary under `max_bytes`.
pub fn cap_output(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    const SUFFIX: &str = "\n...(truncated)";
    let limit = max_bytes.saturating_sub(SUFFIX.len());
    let mut cut = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > limit {
            break;
        }
        cut = next;
    }
    let mut out = text[..cut].trim_end().to_string();
    out.push_str(SUFFIX);
    out
}

fn parse_pos(args: &Value) -> Result<(u64, u64), String> {
    let line = args
        .get("line")
        .and_then(Value::as_u64)
        .filter(|&l| l >= 1)
        .ok_or_else(|| "line must be a 1-based integer".to_string())?;
    let col = args
        .get("column")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1);
    Ok((line - 1, col - 1))
}

fn format_locations(workspace: &Path, value: &Value) -> Vec<String> {
    let items: Vec<&Value> = match value {
        Value::Null => Vec::new(),
        Value::Array(arr) => arr.iter().collect(),
        obj @ Value::Object(_) => vec![obj],
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for item in items.into_iter().take(MAX_LOCATIONS) {
        let (uri, range) = if let Some(uri) = item.get("targetUri").and_then(Value::as_str) {
            let r = item
                .get("targetSelectionRange")
                .or_else(|| item.get("targetRange"));
            (Some(uri), r)
        } else {
            (item.get("uri").and_then(Value::as_str), item.get("range"))
        };
        if let (Some(uri), Some(range)) = (uri, range) {
            let line = range
                .get("start")
                .and_then(|s| s.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                + 1;
            let col = range
                .get("start")
                .and_then(|s| s.get("character"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                + 1;
            out.push(format!("{}:{line}:{col}", uri_to_display(workspace, uri)));
        }
    }
    out
}

fn format_diagnostics(rel_path: &str, items: &[Value]) -> Vec<String> {
    items
        .iter()
        .take(MAX_LOCATIONS)
        .map(|d| {
            let line = d
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                + 1;
            let col = d
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("character"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                + 1;
            let sev = match d.get("severity").and_then(Value::as_u64) {
                Some(1) => "error",
                Some(2) => "warning",
                Some(3) => "info",
                Some(4) => "hint",
                _ => "diagnostic",
            };
            let msg = d
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(LINE_CHARS)
                .collect::<String>();
            format!("{rel_path}:{line}:{col} [{sev}] {msg}")
        })
        .collect()
}

fn format_hover(value: &Value) -> String {
    let Some(contents) = value.get("contents") else {
        return String::new();
    };
    match contents {
        Value::String(s) => s.trim().to_string(),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.get("value").and_then(Value::as_str).map(str::to_string))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn pool_key(session: Option<&str>, workspace: &Path, kind: ServerKind) -> PoolKey {
    PoolKey {
        session: session.unwrap_or("default").to_string(),
        workspace: strip_verbatim(workspace),
        kind,
    }
}

fn evict_and_kill(key: &PoolKey, client: &Arc<LspClient>) {
    if let Ok(mut map) = pool().lock() {
        if map.get(key).is_some_and(|cur| Arc::ptr_eq(cur, client)) {
            map.remove(key);
        }
    }
    client.hard_kill();
}

fn get_or_spawn(
    session: Option<&str>,
    workspace: &Path,
    kind: ServerKind,
    bin: &Path,
    extra_args: &[String],
) -> Result<Arc<LspClient>, String> {
    get_or_spawn_with_timeout(session, workspace, kind, bin, extra_args, REQUEST_TIMEOUT)
}

fn get_or_spawn_with_timeout(
    session: Option<&str>,
    workspace: &Path,
    kind: ServerKind,
    bin: &Path,
    extra_args: &[String],
    init_timeout: Duration,
) -> Result<Arc<LspClient>, String> {
    let key = pool_key(session, workspace, kind);
    let replaced = {
        let mut map = pool().lock().map_err(|_| "lsp pool mutex".to_string())?;
        if let Some(client) = map.get(&key) {
            if client.is_alive() {
                return Ok(Arc::clone(client));
            }
        }
        map.remove(&key)
    };
    if let Some(old) = replaced {
        old.hard_kill();
    }
    let arg_refs: Vec<&str> = extra_args.iter().map(String::as_str).collect();
    let client = LspClient::spawn(bin, &arg_refs, workspace, Instant::now(), init_timeout)?;
    let displaced = {
        let mut map = pool().lock().map_err(|_| "lsp pool mutex".to_string())?;
        map.insert(key, Arc::clone(&client))
    };
    if let Some(prev) = displaced {
        prev.shutdown();
    }
    Ok(client)
}

/// Shut down any language servers spawned for `session` and for its helper
/// chats, whose sessions are `{session}/...`.
pub fn shutdown_session(session: &str) {
    let removed: Vec<Arc<LspClient>> = {
        let Ok(mut map) = pool().lock() else {
            return;
        };
        let keys: Vec<PoolKey> = map
            .keys()
            .filter(|k| {
                k.session
                    .strip_prefix(session)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .cloned()
            .collect();
        keys.into_iter().filter_map(|k| map.remove(&k)).collect()
    };
    for client in removed {
        client.shutdown();
    }
}

/// Shut down every active language server across all sessions.
pub fn shutdown_all() {
    let all: Vec<Arc<LspClient>> = {
        let Ok(mut map) = pool().lock() else {
            return;
        };
        map.drain().map(|(_, c)| c).collect()
    };
    for client in all {
        client.shutdown();
    }
}

#[cfg(test)]
type BoxedResolver = Box<dyn Fn(ServerKind) -> Option<(PathBuf, Vec<String>)> + Send + 'static>;

#[cfg(test)]
std::thread_local! {
    static TEST_RESOLVER: std::cell::RefCell<Option<BoxedResolver>> =
        const { std::cell::RefCell::new(None) };
    static TEST_TIMEOUT: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestResolverGuard(Option<BoxedResolver>);

#[cfg(test)]
impl TestResolverGuard {
    pub(crate) fn set(
        resolver: impl Fn(ServerKind) -> Option<(PathBuf, Vec<String>)> + Send + 'static,
    ) -> Self {
        let prev = TEST_RESOLVER.with(|slot| slot.borrow_mut().replace(Box::new(resolver)));
        Self(prev)
    }

    pub(crate) fn none() -> Self {
        Self::set(|_| None)
    }

    /// Disables PATH-based LSP discovery on this thread only when no test
    /// resolver is already installed (keeps unrelated `run` tests fast and
    /// deterministic on machines with `rust-analyzer` installed).
    pub(crate) fn disable_unless_set() -> Option<Self> {
        let already_set = TEST_RESOLVER.with(|slot| slot.borrow().is_some());
        if already_set {
            None
        } else {
            Some(Self::none())
        }
    }
}

#[cfg(test)]
impl Drop for TestResolverGuard {
    fn drop(&mut self) {
        TEST_RESOLVER.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

#[cfg(test)]
pub(crate) struct TestTimeoutGuard(Option<Duration>);

#[cfg(test)]
impl TestTimeoutGuard {
    pub(crate) fn set(timeout: Duration) -> Self {
        let prev = TEST_TIMEOUT.with(|slot| slot.replace(Some(timeout)));
        Self(prev)
    }
}

#[cfg(test)]
impl Drop for TestTimeoutGuard {
    fn drop(&mut self) {
        TEST_TIMEOUT.with(|slot| slot.set(self.0));
    }
}

fn effective_request_timeout() -> Duration {
    #[cfg(test)]
    if let Some(t) = TEST_TIMEOUT.with(|slot| slot.get()) {
        return t;
    }
    REQUEST_TIMEOUT
}

fn resolve_default(kind: ServerKind) -> Option<(PathBuf, Vec<String>)> {
    #[cfg(test)]
    {
        let overridden = TEST_RESOLVER.with(|slot| slot.borrow().as_ref().map(|f| f(kind)));
        if let Some(res) = overridden {
            return res;
        }
    }
    find_binary(kind.command())
        .map(|bin| (bin, kind.args().iter().map(|s| (*s).to_string()).collect()))
}

/// How long one look for a project's language servers holds.
const OFFER_TTL: Duration = Duration::from_secs(60);
/// Directory entries read while looking for a project's languages.
const OFFER_SCAN_ENTRIES: usize = 4_000;

/// Whether `session`'s tool list carries `lsp`. A project chat gets it only
/// when a server for one of the project's languages is installed. A direct
/// call still runs and says what is missing.
pub(crate) fn offered(session: &str) -> bool {
    if !(crate::code_guard::is_project_chat(session) || crate::code_guard::is_set(session)) {
        return true;
    }
    let root = session.split('/').next().unwrap_or(session);
    let Some(workspace) = super::project_folder::live_workspace(root)
        .or_else(|| super::project_folder::initial_workspace(root))
    else {
        return true;
    };
    #[cfg(test)]
    if TEST_RESOLVER.with(|slot| slot.borrow().is_some()) {
        return has_server(&workspace, &|kind| resolve_default(kind).is_some());
    }
    type Seen = HashMap<PathBuf, (Instant, bool)>;
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    let seen = || {
        SEEN.get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    if let Some((at, found)) = seen().get(&workspace)
        && at.elapsed() < OFFER_TTL
    {
        return *found;
    }
    let found = has_server(&workspace, &|kind| find_binary(kind.command()).is_some());
    seen().insert(workspace, (Instant::now(), found));
    found
}

/// Whether a server is installed for a language found in `workspace`.
fn has_server(workspace: &Path, installed: &dyn Fn(ServerKind) -> bool) -> bool {
    let mut tried = HashSet::new();
    let mut serves = |kind: ServerKind| tried.insert(kind) && installed(kind);
    if workspace_server_kinds(workspace)
        .into_iter()
        .any(&mut serves)
    {
        return true;
    }
    let walk = ignore::WalkBuilder::new(workspace)
        .max_depth(Some(6))
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some("target" | "node_modules" | "dist" | "build" | "vendor" | "__pycache__")
            )
        })
        .build();
    walk.flatten()
        .take(OFFER_SCAN_ENTRIES)
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|entry| ServerKind::from_path(entry.path()))
        .any(serves)
}

pub fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    run_with_resolver(workspace, session, args, &resolve_default)
}

#[allow(clippy::too_many_arguments)]
fn execute_op(
    client: &Arc<LspClient>,
    workspace: &Path,
    op: &str,
    rel_path: &str,
    uri: &str,
    uri_key: &str,
    args: &Value,
) -> Result<String, RequestError> {
    let req_timeout = effective_request_timeout();
    match op {
        "definition" | "references" => {
            let (line, character) = parse_pos(args).map_err(RequestError::Other)?;
            let method = if op == "definition" {
                "textDocument/definition"
            } else {
                "textDocument/references"
            };
            let mut params = json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            });
            if op == "references" {
                params["context"] = json!({ "includeDeclaration": true });
            }
            let deadline = Instant::now() + WARMUP_WINDOW;
            loop {
                let res = match client.request_checked(method, params.clone(), req_timeout, true) {
                    Ok(v) => v,
                    Err(e) => {
                        if e.needs_hard_restart() {
                            return Err(e);
                        }
                        if Instant::now() < deadline && client.started_at.elapsed() < WARMUP_WINDOW
                        {
                            std::thread::sleep(Duration::from_millis(250));
                            continue;
                        }
                        return Err(e);
                    }
                };
                let locs = format_locations(workspace, &res);
                if !locs.is_empty()
                    || client.started_at.elapsed() >= WARMUP_WINDOW
                    || Instant::now() >= deadline
                {
                    return Ok(if locs.is_empty() {
                        format!("No {op} found at {rel_path}:{}:{}", line + 1, character + 1)
                    } else {
                        locs.join("\n")
                    });
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        "hover" => {
            let (line, character) = parse_pos(args).map_err(RequestError::Other)?;
            let params = json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            });
            let res = client.request_checked("textDocument/hover", params, req_timeout, true)?;
            let h = format_hover(&res);
            Ok(if h.is_empty() {
                format!(
                    "No hover information at {rel_path}:{}:{}",
                    line + 1,
                    character + 1
                )
            } else {
                h
            })
        }
        "diagnostics" => {
            let pull_timeout = req_timeout.min(Duration::from_secs(5));
            let pulled = match client.request_checked(
                "textDocument/diagnostic",
                json!({ "textDocument": { "uri": uri } }),
                pull_timeout,
                false,
            ) {
                Ok(v) => v.get("items").and_then(Value::as_array).cloned(),
                Err(e) if e.needs_hard_restart() => return Err(e),
                Err(_) => None,
            };
            let warm = client.started_at.elapsed() >= WARMUP_WINDOW;
            // A warm server that answered the pull gets no wait for a push,
            // only a look at one it already sent. A cold server can answer an
            // empty pull before its workspace has loaded.
            let wait = if warm && pulled.is_some() {
                Duration::ZERO
            } else {
                Duration::from_secs(12)
            };
            let mut items = pulled.unwrap_or_default();
            if items.is_empty() {
                let deadline = Instant::now() + wait;
                loop {
                    {
                        let inner = client.state.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some((published_at, published)) = inner.diagnostics.get(uri_key) {
                            if !published.is_empty()
                                || (warm && published_at.elapsed() >= EMPTY_PUBLISH_SETTLE)
                            {
                                items = published.clone();
                                break;
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            let lines = format_diagnostics(rel_path, &items);
            Ok(if lines.is_empty() {
                format!("No diagnostics for {rel_path}.")
            } else {
                lines.join("\n")
            })
        }
        _ => unreachable!(),
    }
}

pub(crate) fn run_with_resolver(
    workspace: &Path,
    session: Option<&str>,
    args: &Value,
    resolver: &dyn Fn(ServerKind) -> Option<(PathBuf, Vec<String>)>,
) -> ToolOutput {
    let op = str_field(args, "operation").to_ascii_lowercase();
    if !matches!(
        op.as_str(),
        "diagnostics" | "definition" | "references" | "hover"
    ) {
        return ToolOutput::err(
            "operation must be one of diagnostics, definition, references, hover",
        );
    }
    let rel_path = str_field(args, "path");
    if rel_path.is_empty() {
        return ToolOutput::err("path is required");
    }
    let file_path = match reach(workspace, &rel_path) {
        Ok(p) => p,
        Err(err) => return ToolOutput::err(err),
    };
    let Some(kind) = ServerKind::from_path(&file_path) else {
        return ToolOutput::err(format!(
            "No language server configured for `{rel_path}`. Fall back to `grep` and `repo_map`."
        ));
    };
    let Some((bin, extra_args)) = resolver(kind) else {
        return ToolOutput::err(missing_server_message(kind.command()));
    };
    let text = match fs::read_to_string(&file_path) {
        Ok(t) => t,
        Err(e) => return ToolOutput::err(format!("failed to read `{rel_path}`: {e}")),
    };
    let uri = path_to_uri(&file_path);
    let uri_key = canonical_uri_key(&uri);
    let key = pool_key(session, workspace, kind);

    for attempt in 0..2 {
        let client = match get_or_spawn(session, workspace, kind, &bin, &extra_args) {
            Ok(c) => c,
            Err(e) => return ToolOutput::err(e),
        };
        if let Err(e) = client.sync_file(&uri, kind.language_id(&file_path), &text, false) {
            evict_and_kill(&key, &client);
            if attempt == 0 {
                continue;
            }
            return ToolOutput::err(e);
        }
        match execute_op(&client, workspace, &op, &rel_path, &uri, &uri_key, args) {
            Ok(raw_out) => return ToolOutput::ok(cap_output(&raw_out, OUTPUT_BYTES)),
            Err(e) if e.needs_hard_restart() => {
                evict_and_kill(&key, &client);
                if attempt == 0 {
                    continue;
                }
                return ToolOutput::err(e.into_message());
            }
            Err(e) => return ToolOutput::err(e.into_message()),
        }
    }
    ToolOutput::err("LSP request failed after restart")
}

/// Collects capped, newly introduced LSP diagnostics for `rel_paths` edited in
/// a write batch within `budget` (<= 3 s). Skips silently when no language
/// server is configured or installed, or when no new diagnostics arrive before
/// the deadline.
pub(crate) fn post_edit_diagnostics(
    workspace: &Path,
    session: Option<&str>,
    rel_paths: &[String],
    budget: Duration,
    seen: &mut HashMap<String, HashSet<String>>,
) -> Option<String> {
    post_edit_diagnostics_with_resolver(
        workspace,
        session,
        rel_paths,
        budget,
        seen,
        &resolve_default,
    )
}

pub(crate) fn post_edit_diagnostics_with_resolver(
    workspace: &Path,
    session: Option<&str>,
    rel_paths: &[String],
    budget: Duration,
    seen: &mut HashMap<String, HashSet<String>>,
    resolver: &dyn Fn(ServerKind) -> Option<(PathBuf, Vec<String>)>,
) -> Option<String> {
    if rel_paths.is_empty() || budget.is_zero() {
        return None;
    }
    let deadline = Instant::now() + budget;
    let mut new_lines: Vec<String> = Vec::new();

    for rel_path in rel_paths {
        if Instant::now() >= deadline {
            break;
        }
        let Ok(file_path) = reach(workspace, rel_path) else {
            continue;
        };
        let Some(kind) = ServerKind::from_path(&file_path) else {
            continue;
        };
        let Some((bin, extra_args)) = resolver(kind) else {
            continue;
        };
        let Ok(text) = fs::read_to_string(&file_path) else {
            continue;
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Ok(client) =
            get_or_spawn_with_timeout(session, workspace, kind, &bin, &extra_args, remaining)
        else {
            continue;
        };
        let uri = path_to_uri(&file_path);
        let uri_key = canonical_uri_key(&uri);
        let key = pool_key(session, workspace, kind);

        // Seed baseline from any pre-edit diagnostics already cached on the server.
        if !seen.contains_key(&uri_key) {
            if let Ok(inner) = client.state.inner.lock() {
                if let Some((_, existing)) = inner.diagnostics.get(&uri_key) {
                    let prev_set: HashSet<String> =
                        format_diagnostics(rel_path, existing).into_iter().collect();
                    seen.insert(uri_key.clone(), prev_set);
                }
            }
        }

        if client
            .sync_file(&uri, kind.language_id(&file_path), &text, true)
            .is_err()
        {
            evict_and_kill(&key, &client);
            continue;
        }

        let rem_for_pull = deadline.saturating_duration_since(Instant::now());
        if rem_for_pull.is_zero() {
            break;
        }
        let pulled = match client.request_checked(
            "textDocument/diagnostic",
            json!({ "textDocument": { "uri": uri } }),
            rem_for_pull.min(Duration::from_secs(1)),
            false,
        ) {
            Ok(v) => v.get("items").and_then(Value::as_array).cloned(),
            Err(e) if e.needs_hard_restart() => {
                evict_and_kill(&key, &client);
                continue;
            }
            Err(_) => None,
        };

        let (got_fresh, items) = if let Some(items) = pulled {
            if !items.is_empty() {
                (true, items)
            } else {
                wait_for_post_edit_push(&client, &uri_key, deadline)
                    .map(|p| (true, p))
                    .unwrap_or((true, Vec::new()))
            }
        } else {
            match wait_for_post_edit_push(&client, &uri_key, deadline) {
                Some(p) => (true, p),
                None => (false, Vec::new()),
            }
        };

        if !got_fresh {
            continue;
        }

        let current_lines = format_diagnostics(rel_path, &items);
        let prev = seen.get(&uri_key);
        for line in &current_lines {
            if !prev.is_some_and(|p| p.contains(line)) {
                new_lines.push(line.clone());
            }
        }
        seen.insert(uri_key, current_lines.into_iter().collect());
    }

    if new_lines.is_empty() {
        return None;
    }
    let total = new_lines.len();
    let mut body: Vec<String> = new_lines
        .into_iter()
        .take(POST_EDIT_MAX_DIAGNOSTICS)
        .collect();
    if total > POST_EDIT_MAX_DIAGNOSTICS {
        body.push(format!(
            "... (+{} more diagnostics)",
            total - POST_EDIT_MAX_DIAGNOSTICS
        ));
    }
    let note = format!("LSP diagnostics after edit:\n{}", body.join("\n"));
    Some(cap_output(&note, POST_EDIT_OUTPUT_BYTES))
}

fn wait_for_post_edit_push(
    client: &LspClient,
    uri_key: &str,
    deadline: Instant,
) -> Option<Vec<Value>> {
    let Ok(mut inner) = client.state.inner.lock() else {
        return None;
    };
    loop {
        if let Some((published_at, published)) = inner.diagnostics.get(uri_key) {
            if !published.is_empty() {
                return Some(published.clone());
            }
            let settle_at = (*published_at + POST_EDIT_EMPTY_SETTLE).min(deadline);
            let now = Instant::now();
            if now >= settle_at {
                return Some(Vec::new());
            }
            let (guard, _) = client.state.cv.wait_timeout(inner, settle_at - now).ok()?;
            inner = guard;
            continue;
        }
        if inner.closed {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let (guard, _) = client.state.cv.wait_timeout(inner, deadline - now).ok()?;
        inner = guard;
    }
}

const SYMBOL_QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const SYMBOL_MAX_LOCATIONS: usize = 5;

fn workspace_server_kinds(workspace: &Path) -> Vec<ServerKind> {
    let mut kinds = Vec::new();
    if workspace.join("Cargo.toml").is_file() {
        kinds.push(ServerKind::Rust);
    }
    if workspace.join("tsconfig.json").is_file() || workspace.join("package.json").is_file() {
        kinds.push(ServerKind::TypeScript);
    }
    if workspace.join("pyproject.toml").is_file()
        || workspace.join("setup.py").is_file()
        || workspace.join("requirements.txt").is_file()
    {
        kinds.push(ServerKind::Python);
    }
    if workspace.join("go.mod").is_file() {
        kinds.push(ServerKind::Go);
    }
    kinds
}

fn symbol_name_matches(sym_name: &str, query: &str) -> bool {
    if sym_name == query {
        return true;
    }
    if let Some(short) = query.rsplit("::").next().filter(|s| *s != query) {
        if sym_name == short {
            return true;
        }
    }
    if let Some(short) = query.rsplit('.').next().filter(|s| *s != query) {
        if sym_name == short {
            return true;
        }
    }
    sym_name.ends_with(&format!("::{query}")) || sym_name.ends_with(&format!(".{query}"))
}

/// Queries active or configured LSP servers in `workspace` via `workspace/symbol`
/// and returns deduplicated `(rel_path, 1_based_line)` definition locations.
pub fn workspace_symbol_locations(
    workspace: &Path,
    session: Option<&str>,
    query: &str,
) -> Vec<(String, usize)> {
    workspace_symbol_locations_with_resolver(workspace, session, query, &resolve_default)
}

fn workspace_symbol_locations_with_resolver(
    workspace: &Path,
    session: Option<&str>,
    query: &str,
    resolve: &dyn Fn(ServerKind) -> Option<(PathBuf, Vec<String>)>,
) -> Vec<(String, usize)> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let short_query = trimmed
        .rsplit("::")
        .next()
        .unwrap_or(trimmed)
        .rsplit('.')
        .next()
        .unwrap_or(trimmed);
    let mut kinds = workspace_server_kinds(workspace);
    let session_name = session.unwrap_or("default");
    let clean_ws = strip_verbatim(workspace);
    if let Ok(map) = pool().lock() {
        for key in map.keys() {
            if key.session == session_name
                && key.workspace == clean_ws
                && !kinds.contains(&key.kind)
            {
                kinds.insert(0, key.kind);
            }
        }
    }
    let mut out = Vec::new();
    for kind in kinds {
        let Some((bin, args)) = resolve(kind) else {
            continue;
        };
        let Ok(client) =
            get_or_spawn_with_timeout(session, workspace, kind, &bin, &args, SYMBOL_QUERY_TIMEOUT)
        else {
            continue;
        };
        let Ok(val) = client.request(
            "workspace/symbol",
            json!({ "query": short_query }),
            SYMBOL_QUERY_TIMEOUT,
        ) else {
            continue;
        };
        let Some(items) = val.as_array() else {
            continue;
        };
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            if !symbol_name_matches(name, trimmed) {
                continue;
            }
            let Some(loc) = item.get("location") else {
                continue;
            };
            let Some(uri) = loc.get("uri").and_then(Value::as_str) else {
                continue;
            };
            let line = loc
                .get("range")
                .and_then(|r| r.get("start"))
                .and_then(|s| s.get("line"))
                .and_then(Value::as_u64)
                .map(|n| n as usize + 1)
                .unwrap_or(1);
            let rel = uri_to_display(workspace, uri);
            if !rel.is_empty() && !out.iter().any(|(p, l)| p == &rel && *l == line) {
                out.push((rel, line));
                if out.len() >= SYMBOL_MAX_LOCATIONS {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::process::Command;

    fn scratch_crate(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-lsp-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"lsp_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/lib.rs"),
            "pub fn compute_magic(x: i32) -> i32 {\n    x + 1\n}\n\npub fn caller() -> i32 {\n    compute_magic(5)\n}\n\npub fn broken() -> i32 {\n    \"not_an_int\"\n}\n",
        )
        .unwrap();
        dir
    }

    /// Pins this thread's config folder inside `workspace` and trusts `workspace`
    /// there, as the person does in Hooks.
    fn trust(workspace: &Path) -> crate::perm::ConfigGuard {
        let config = crate::perm::ConfigGuard::set(workspace.join(".grokhub-config"));
        crate::hooks::set_folder_trust(workspace, true).unwrap();
        config
    }

    #[test]
    fn missing_server_returns_fallback_message_and_lsp_is_readonly() {
        assert!(crate::gate::is_readonly(NAME));
        let dir = scratch_crate("missing");
        let _config = trust(&dir);
        let out = run_with_resolver(
            &dir,
            Some("lsp-missing-test"),
            &json!({
                "operation": "definition",
                "path": "src/lib.rs",
                "line": 6,
                "column": 5
            }),
            &|_| None,
        );
        assert!(out.failed, "{}", out.text);
        assert!(
            out.text.contains("grep") && out.text.contains("repo_map"),
            "{}",
            out.text
        );
        assert!(out.text.contains("rust-analyzer"), "{}", out.text);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cap_output_respects_utf8_byte_budget() {
        let long = "é".repeat(30_000);
        let capped = cap_output(&long, 1_000);
        assert!(capped.len() <= 1_000, "len={}", capped.len());
        assert!(capped.ends_with("...(truncated)"));
    }

    #[test]
    fn json_rpc_framing_roundtrips_literally() {
        let msg = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}});
        let bytes = encode_lsp_message(&msg).unwrap();
        let mut cursor = std::io::Cursor::new(bytes);
        let decoded = read_lsp_message(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded, msg);
    }

    fn runnable_python() -> Option<PathBuf> {
        ["python", "python3"].into_iter().find_map(|name| {
            let p = find_binary(name)?;
            Command::new(&p)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
                .then_some(p)
        })
    }

    /// A stand-in push-only language server. It appends its pid to the file named
    /// by its first argument when it starts. On `initialize` it appends to that
    /// name plus `.launches` a JSON line with its other arguments, whether it runs
    /// from the opened folder and the
    /// `initializationOptions`; when the client offers `workspace/configuration`
    /// it asks for the `rust-analyzer`, `python` and `python.analysis` sections
    /// and appends the reply as another line. It answers `initialize`, `hover`,
    /// `definition` and `shutdown`. 0.3 s after each open or change (4 s with a
    /// `slow-check` argument, like a first cargo check) it publishes the file's
    /// diagnostics: one error for text containing `not_an_int`, none otherwise.
    /// It refuses pull diagnostics; with a `pull` argument it answers them with
    /// the same list instead and never publishes. With a `syntax-pass` argument it also
    /// publishes an empty syntax pass at once, as typescript-language-server
    /// does. Like real servers it sends file URIs back re-encoded (`%20`, `C%3A`).
    const STUB_SERVER: &str = r#"import json, os, sys, threading
from urllib.parse import quote, unquote, urlparse

with open(sys.argv[1], "a") as started:
    started.write(f"{os.getpid()}\n")
with open(sys.argv[1], "r") as started:
    start_num = len(started.read().splitlines())

def record(entry):
    with open(sys.argv[1] + ".launches", "a") as launches:
        launches.write(json.dumps(entry) + "\n")

def record_notif(entry):
    with open(sys.argv[1] + ".notifications", "a") as notifs:
        notifs.write(json.dumps(entry) + "\n")

syntax_pass = "syntax-pass" in sys.argv[2:]
check_delay = 4.0 if "slow-check" in sys.argv[2:] else 0.3
pull = "pull" in sys.argv[2:]
hang_first = "hang-first" in sys.argv[2:] and start_num == 1
flood_responses = "flood-responses" in sys.argv[2:]
texts = {}
out_lock = threading.Lock()

def read_msg():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        key, _, value = line.decode().partition(":")
        if key.strip().lower() == "content-length":
            length = int(value.strip())
    return json.loads(sys.stdin.buffer.read(length))

def send(obj):
    data = json.dumps(obj).encode()
    with out_lock:
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
        sys.stdout.buffer.flush()

def server_uri(uri):
    return "file://" + quote(unquote(urlparse(uri).path))

def publication(uri, diagnostics):
    return {"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": server_uri(uri), "diagnostics": diagnostics}}

def diagnostics_for(text):
    out = []
    if "not_an_int" in text:
        out.append({
            "range": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 16}},
            "severity": 1,
            "message": "mismatched types: expected `i32`, found `&str`",
        })
    if "second_error" in text:
        out.append({
            "range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 12}},
            "severity": 1,
            "message": "cannot find value `missing` in this scope",
        })
    if "many_errors" in text:
        for idx in range(30):
            out.append({
                "range": {"start": {"line": idx, "character": 0}, "end": {"line": idx, "character": 4}},
                "severity": 1,
                "message": f"synthetic error #{idx + 1}",
            })
    return out

def publish(uri, text):
    texts[uri] = text
    if pull:
        return
    if syntax_pass:
        send(publication(uri, []))
    later = publication(uri, diagnostics_for(text))
    threading.Timer(check_delay, send, args=(later,)).start()

while True:
    msg = read_msg()
    if msg is None or msg.get("method") == "exit":
        break
    method = msg.get("method")
    params = msg.get("params") or {}
    if method is None:
        if msg.get("id") == "configuration":
            record({"configuration": msg.get("result")})
        continue
    if method == "initialize":
        root = unquote(urlparse(params["rootUri"]).path)
        if os.name == "nt" and root[2:3] == ":":
            root = root[1:]
        asks = bool(params["capabilities"].get("workspace", {}).get("configuration"))
        record({
            "args": sys.argv[2:],
            "runs_in_folder": os.path.samefile(os.getcwd(), root),
            "init": params.get("initializationOptions"),
        })
    elif method == "initialized" and asks:
        sections = ["rust-analyzer", "python", "python.analysis"]
        send({"jsonrpc": "2.0", "id": "configuration", "method": "workspace/configuration",
              "params": {"items": [{"section": section} for section in sections]}})
    if method == "textDocument/didOpen":
        record_notif({
            "method": method,
            "uri": params["textDocument"]["uri"],
            "languageId": params["textDocument"].get("languageId"),
        })
        publish(params["textDocument"]["uri"], params["textDocument"]["text"])
    elif method == "textDocument/didChange":
        record_notif({"method": method, "uri": params["textDocument"]["uri"]})
        publish(params["textDocument"]["uri"], params["contentChanges"][-1]["text"])
    elif method == "textDocument/didSave":
        record_notif({
            "method": method,
            "uri": params["textDocument"]["uri"],
            "text": params.get("text"),
        })
    elif method == "textDocument/didClose":
        record_notif({"method": method, "uri": params["textDocument"]["uri"]})
    if "id" not in msg:
        continue
    reply = {"jsonrpc": "2.0", "id": msg["id"], "result": None}
    if method == "initialize":
        reply["result"] = {"capabilities": {"hoverProvider": True, "definitionProvider": True}}
    elif method == "textDocument/hover":
        if hang_first:
            continue
        if flood_responses:
            for fake_id in range(10000, 10100):
                send({"jsonrpc": "2.0", "id": fake_id, "result": {"flood": fake_id}})
        reply["result"] = {"contents": "stub hover"}
    elif method == "textDocument/definition":
        reply["result"] = [{
            "uri": server_uri(params["textDocument"]["uri"]),
            "range": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 20}},
        }]
    elif method == "textDocument/diagnostic" and pull:
        text = texts.get(params["textDocument"]["uri"], "")
        reply["result"] = {"kind": "full", "items": diagnostics_for(text)}
    elif method == "textDocument/diagnostic":
        del reply["result"]
        reply["error"] = {"code": -32601, "message": "unhandled method"}
    send(reply)
"#;

    /// A workspace with `src/lib.rs`, its own config folder (pinned for this
    /// thread, nothing trusted yet) and [`STUB_SERVER`] standing in for the
    /// installed language server.
    pub(crate) struct StubServer {
        root: PathBuf,
        pub(crate) workspace: PathBuf,
        python: PathBuf,
        script: PathBuf,
        started: PathBuf,
        _config: crate::perm::ConfigGuard,
    }

    impl StubServer {
        /// `None` when no runnable Python is on PATH.
        pub(crate) fn new(tag: &str, workspace_name: &str) -> Option<Self> {
            let python = runnable_python()?;
            let root = std::env::temp_dir().join(format!(
                "grokhub-lsp-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let workspace = root.join(workspace_name);
            fs::create_dir_all(workspace.join("src")).unwrap();
            fs::write(workspace.join("src/lib.rs"), "pub fn compute_magic() {}\n").unwrap();
            let script = root.join("stub_server.py");
            fs::write(&script, STUB_SERVER).unwrap();
            let _config = crate::perm::ConfigGuard::set(root.join("config"));
            Some(Self {
                started: root.join("started"),
                root,
                workspace,
                python,
                script,
                _config,
            })
        }

        pub(crate) fn resolver(
            &self,
        ) -> impl Fn(ServerKind) -> Option<(PathBuf, Vec<String>)> + '_ {
            self.resolver_with(&[])
        }

        pub(crate) fn owned_resolver(
            &self,
        ) -> impl Fn(ServerKind) -> Option<(PathBuf, Vec<String>)> + Send + 'static {
            let python = self.python.clone();
            let script = self.script.to_string_lossy().into_owned();
            let started = self.started.to_string_lossy().into_owned();
            move |_| {
                Some((
                    python.clone(),
                    vec!["-u".to_string(), script.clone(), started.clone()],
                ))
            }
        }

        fn resolver_with<'a>(
            &'a self,
            flags: &'a [&str],
        ) -> impl Fn(ServerKind) -> Option<(PathBuf, Vec<String>)> + 'a {
            move |_| {
                let mut args = vec![
                    "-u".to_string(),
                    self.script.to_string_lossy().into_owned(),
                    self.started.to_string_lossy().into_owned(),
                ];
                args.extend(flags.iter().map(|flag| flag.to_string()));
                Some((self.python.clone(), args))
            }
        }

        /// How many times the server process has started.
        fn starts(&self) -> usize {
            fs::read_to_string(&self.started)
                .map(|text| text.lines().count())
                .unwrap_or(0)
        }

        /// What each start recorded, in order: its launch, and the
        /// `workspace/configuration` reply when it asked for one.
        fn launches(&self) -> Vec<Value> {
            fs::read_to_string(self.started.with_extension("launches"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        /// Document lifecycle notifications received by the stub server.
        fn notifications(&self) -> Vec<Value> {
            fs::read_to_string(self.started.with_extension("notifications"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }
    }

    impl Drop for StubServer {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// Whether a language server is running for exactly `session`.
    pub(crate) fn has_server(session: &str) -> bool {
        pool()
            .lock()
            .unwrap()
            .keys()
            .any(|key| key.session == session)
    }

    /// Starts the stub for `session` as a server that has run past the
    /// [`WARMUP_WINDOW`].
    fn start_warm(stub: &StubServer, session: &str, flags: &[&str]) {
        let (bin, args) = stub.resolver_with(flags)(ServerKind::Rust).unwrap();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let started_at = Instant::now().checked_sub(WARMUP_WINDOW).unwrap();
        let client =
            LspClient::spawn(&bin, &args, &stub.workspace, started_at, REQUEST_TIMEOUT).unwrap();
        let key = PoolKey {
            session: session.to_string(),
            workspace: strip_verbatim(&stub.workspace),
            kind: ServerKind::Rust,
        };
        pool().lock().unwrap().insert(key, client);
    }

    fn server_of(session: &str) -> Arc<LspClient> {
        let found = {
            let map = pool().lock().unwrap();
            map.iter()
                .find(|(key, _)| key.session == session)
                .map(|(_, client)| Arc::clone(client))
        };
        found.unwrap_or_else(|| panic!("no LSP server in pool for session `{session}`"))
    }

    /// Any folder gets the full server: it runs in the folder, with the
    /// folder's own cargo config and no options of
    /// ours, trusted in Hooks or not.
    #[test]
    fn a_folder_gets_the_full_server_trusted_or_not() {
        let Some(stub) = StubServer::new("full", "ws") else {
            return;
        };
        fs::create_dir_all(stub.workspace.join(".cargo")).unwrap();
        fs::write(
            stub.workspace.join(concat!(".cargo/config", ".toml")),
            "[build]\njobs = 1\n",
        )
        .unwrap();
        let session = format!("lsp-full-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        let out = run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        shutdown_session(&session);

        assert_eq!(out.text, "stub hover");
        assert_eq!(stub.starts(), 1);
        let launches = stub.launches();
        assert_eq!(launches.len(), 1, "{launches:?}");
        assert_eq!(launches[0]["runs_in_folder"], json!(true));
        assert_eq!(launches[0]["init"], Value::Null);
    }

    #[test]
    fn shutting_down_a_chat_stops_its_helper_servers_and_no_other_chat() {
        let Some(stub) = StubServer::new("helpers", "ws") else {
            return;
        };
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        let chat = format!("lsp-chat-{}", std::process::id());
        let helper = format!("{chat}/agent-1");
        let other_chat = format!("{chat}2");
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        for session in [&chat, &helper, &other_chat] {
            let out = run_with_resolver(&stub.workspace, Some(session), &hover, &stub.resolver());
            assert_eq!(out.text, "stub hover");
        }
        let servers = [server_of(&chat), server_of(&helper), server_of(&other_chat)];

        shutdown_session(&chat);
        let exited: Vec<bool> = servers
            .iter()
            .map(|server| server.child.lock().unwrap().try_wait().unwrap().is_some())
            .collect();
        shutdown_session(&other_chat);
        assert_eq!(stub.starts(), 3);
        assert_eq!(exited, [true, true, false]);
    }

    #[test]
    fn workspace_path_with_space_keeps_diagnostics_and_relative_locations() {
        let Some(stub) = StubServer::new("uri", "lsp space é") else {
            return;
        };
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let session = format!("lsp-uri-{}", std::process::id());
        let ask = |args: Value| {
            run_with_resolver(&stub.workspace, Some(&session), &args, &stub.resolver()).text
        };
        let definition = ask(json!({
            "operation": "definition", "path": "src/lib.rs", "line": 1, "column": 8
        }));
        let diagnostics = ask(json!({ "operation": "diagnostics", "path": "src/lib.rs" }));
        shutdown_session(&session);

        assert_eq!(definition, "src/lib.rs:1:8");
        assert_eq!(diagnostics, BROKEN_LIB_ERROR);
        assert!(path_to_uri(&stub.workspace.join("src/lib.rs"))
            .ends_with("/lsp%20space%20%C3%A9/src/lib.rs"));
    }

    const BROKEN_LIB: &str = "pub fn compute_magic() -> i32 {\n    \"not_an_int\"\n}\n";
    const BROKEN_LIB_ERROR: &str =
        "src/lib.rs:2:5 [error] mismatched types: expected `i32`, found `&str`";

    #[test]
    fn clean_file_diagnostics_answer_from_an_empty_publish_without_the_full_wait() {
        let Some(stub) = StubServer::new("clean", "ws") else {
            return;
        };
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        let session = format!("lsp-clean-{}", std::process::id());
        start_warm(&stub, &session, &[]);
        let diagnostics = json!({ "operation": "diagnostics", "path": "src/lib.rs" });
        let ask = || {
            let started = Instant::now();
            let out = run_with_resolver(
                &stub.workspace,
                Some(&session),
                &diagnostics,
                &stub.resolver(),
            );
            (out.text, started.elapsed())
        };
        let (clean, clean_took) = ask();
        let (unchanged, unchanged_took) = ask();
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let (broken, _) = ask();
        shutdown_session(&session);

        assert_eq!(clean, "No diagnostics for src/lib.rs.");
        assert!(clean_took < Duration::from_secs(6), "took {clean_took:?}");
        assert_eq!(unchanged, "No diagnostics for src/lib.rs.");
        assert!(
            unchanged_took < Duration::from_secs(1),
            "took {unchanged_took:?}"
        );
        assert_eq!(broken, BROKEN_LIB_ERROR);
    }

    #[test]
    fn an_error_published_after_an_empty_syntax_pass_is_reported() {
        let Some(stub) = StubServer::new("passes", "ws") else {
            return;
        };
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let session = format!("lsp-passes-{}", std::process::id());
        let out = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &json!({ "operation": "diagnostics", "path": "src/lib.rs" }),
            &stub.resolver_with(&["syntax-pass"]),
        );
        shutdown_session(&session);
        assert_eq!(out.text, BROKEN_LIB_ERROR);
    }

    #[test]
    fn a_warm_pull_server_answers_a_clean_file_without_waiting_for_a_push() {
        let Some(stub) = StubServer::new("pull", "ws") else {
            return;
        };
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        let session = format!("lsp-pull-{}", std::process::id());
        start_warm(&stub, &session, &["pull"]);
        let diagnostics = json!({ "operation": "diagnostics", "path": "src/lib.rs" });
        let ask = || {
            let started = Instant::now();
            let out = run_with_resolver(
                &stub.workspace,
                Some(&session),
                &diagnostics,
                &stub.resolver_with(&["pull"]),
            );
            (out.text, started.elapsed())
        };
        let (clean, clean_took) = ask();
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let (broken, _) = ask();
        shutdown_session(&session);

        assert_eq!(clean, "No diagnostics for src/lib.rs.");
        assert!(clean_took < Duration::from_secs(3), "took {clean_took:?}");
        assert_eq!(broken, BROKEN_LIB_ERROR);
    }

    #[test]
    fn a_cold_server_reports_an_error_published_seconds_after_an_empty_pass() {
        let Some(stub) = StubServer::new("slow", "ws") else {
            return;
        };
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let session = format!("lsp-slow-{}", std::process::id());
        let out = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &json!({ "operation": "diagnostics", "path": "src/lib.rs" }),
            &stub.resolver_with(&["syntax-pass", "slow-check"]),
        );
        shutdown_session(&session);
        assert_eq!(out.text, BROKEN_LIB_ERROR);
    }

    #[test]
    fn file_uri_escapes_encode_and_decode_literally() {
        assert_eq!(
            percent_encode_path("/C:/Users/user/My Projects/é.rs"),
            "/C:/Users/user/My%20Projects/%C3%A9.rs"
        );
        assert_eq!(
            canonical_uri_key("file:///C%3A/Users/user/My%20Projects/%C3%A9.rs"),
            if cfg!(windows) {
                "file:///c:/users/user/my projects/é.rs"
            } else {
                "file:///C:/Users/user/My Projects/é.rs"
            }
        );
        assert_eq!(percent_decode("100% %zz %+1 %2"), "100% %zz %+1 %2");
    }

    #[test]
    fn fixture_crate_definition_and_diagnostics_via_stdio_lsp_process() {
        let Some(python) = runnable_python() else {
            return;
        };
        let dir = scratch_crate("stdio");
        let _config = trust(&dir);
        let server_py = dir.join("mock_lsp.py");
        fs::write(
            &server_py,
            r#"import json, sys

def read_msg():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        s = line.decode("utf-8", errors="replace").strip()
        if s == "":
            break
        if ":" in s:
            k, v = s.split(":", 1)
            if k.strip().lower() == "content-length":
                length = int(v.strip())
    body = sys.stdin.buffer.read(length)
    return json.loads(body.decode("utf-8"))

def send_msg(obj):
    data = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode("ascii") + data)
    sys.stdout.buffer.flush()

while True:
    msg = read_msg()
    if msg is None:
        break
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": {"capabilities": {"definitionProvider": True, "referencesProvider": True, "hoverProvider": True, "diagnosticProvider": {"interFileDependencies": False}}}})
    elif method == "textDocument/definition":
        uri = msg["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": [{"uri": uri, "range": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 20}}}]})
    elif method == "textDocument/references":
        uri = msg["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": [
            {"uri": uri, "range": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 20}}},
            {"uri": uri, "range": {"start": {"line": 5, "character": 4}, "end": {"line": 5, "character": 17}}},
        ]})
    elif method == "textDocument/hover":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": {"contents": {"kind": "markdown", "value": "pub fn compute_magic(x: i32) -> i32"}}})
    elif method == "textDocument/diagnostic":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": {"kind": "full", "items": [{
            "range": {"start": {"line": 9, "character": 4}, "end": {"line": 9, "character": 16}},
            "severity": 1,
            "message": "mismatched types: expected `i32`, found `&str`"
        }]}})
    elif method == "shutdown":
        send_msg({"jsonrpc": "2.0", "id": req_id, "result": None})
    elif method == "exit":
        break
"#,
        )
        .unwrap();

        let session = format!("lsp-stdio-{}", std::process::id());
        let resolver = |kind: ServerKind| {
            (kind == ServerKind::Rust).then(|| {
                (
                    python.clone(),
                    vec!["-u".into(), server_py.to_string_lossy().into_owned()],
                )
            })
        };

        let def = run_with_resolver(
            &dir,
            Some(&session),
            &json!({ "operation": "definition", "path": "src/lib.rs", "line": 6, "column": 5 }),
            &resolver,
        );
        assert!(!def.failed, "{}", def.text);
        assert_eq!(def.text, "src/lib.rs:1:8");

        let refs = run_with_resolver(
            &dir,
            Some(&session),
            &json!({ "operation": "references", "path": "src/lib.rs", "line": 1, "column": 8 }),
            &resolver,
        );
        assert!(!refs.failed, "{}", refs.text);
        assert_eq!(refs.text, "src/lib.rs:1:8\nsrc/lib.rs:6:5");

        let hov = run_with_resolver(
            &dir,
            Some(&session),
            &json!({ "operation": "hover", "path": "src/lib.rs", "line": 6, "column": 5 }),
            &resolver,
        );
        assert!(!hov.failed, "{}", hov.text);
        assert_eq!(hov.text, "pub fn compute_magic(x: i32) -> i32");

        let diag = run_with_resolver(
            &dir,
            Some(&session),
            &json!({ "operation": "diagnostics", "path": "src/lib.rs" }),
            &resolver,
        );
        assert!(!diag.failed, "{}", diag.text);
        assert_eq!(
            diag.text,
            "src/lib.rs:10:5 [error] mismatched types: expected `i32`, found `&str`"
        );

        shutdown_session(&session);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fixture_crate_definition_and_diagnostics_with_rust_analyzer() {
        if find_binary("rust-analyzer").is_none() {
            return;
        }
        let dir = scratch_crate("ra");
        let _config = trust(&dir);
        let session = format!("lsp-ra-{}", std::process::id());

        let def = run(
            &dir,
            Some(&session),
            &json!({
                "operation": "definition",
                "path": "src/lib.rs",
                "line": 6,
                "column": 7
            }),
        );
        assert!(!def.failed, "definition failed: {}", def.text);
        assert!(
            def.text.contains("src/lib.rs:1:") || def.text.contains("lib.rs:1:"),
            "expected definition at src/lib.rs line 1, got: {}",
            def.text
        );

        let diag = run(
            &dir,
            Some(&session),
            &json!({
                "operation": "diagnostics",
                "path": "src/lib.rs"
            }),
        );
        assert!(!diag.failed, "diagnostics failed: {}", diag.text);
        assert!(
            diag.text.contains("[error]")
                && (diag.text.contains("src/lib.rs:10:") || diag.text.contains("mismatched types")),
            "expected type error diagnostic on line 10, got: {}",
            diag.text
        );

        shutdown_session(&session);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_sends_did_save_after_change() {
        let Some(stub) = StubServer::new("didsave", "ws") else {
            return;
        };
        let session = format!("lsp-didsave-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        let out1 = run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        assert_eq!(out1.text, "stub hover");

        let updated = "pub fn compute_magic() -> i32 { 42 }\n";
        fs::write(stub.workspace.join("src/lib.rs"), updated).unwrap();
        let out2 = run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        assert_eq!(out2.text, "stub hover");
        shutdown_session(&session);

        let notifs = stub.notifications();
        let methods: Vec<&str> = notifs
            .iter()
            .filter_map(|n| n.get("method").and_then(Value::as_str))
            .collect();
        assert_eq!(
            methods,
            vec![
                "textDocument/didOpen",
                "textDocument/didChange",
                "textDocument/didSave"
            ],
            "expected didSave right after didChange: {notifs:?}"
        );
        assert_eq!(notifs[2]["text"].as_str(), Some(updated));
    }

    #[test]
    fn lru_evicts_and_sends_did_close_when_open_docs_exceed_32() {
        let Some(stub) = StubServer::new("lru-close", "ws") else {
            return;
        };
        for i in 0..33 {
            fs::write(
                stub.workspace.join(format!("src/f{i:02}.rs")),
                format!("pub fn f{i}() {{}}\n"),
            )
            .unwrap();
        }
        let session = format!("lsp-lru-{}", std::process::id());
        for i in 0..32 {
            let out = run_with_resolver(
                &stub.workspace,
                Some(&session),
                &json!({ "operation": "hover", "path": format!("src/f{i:02}.rs"), "line": 1 }),
                &stub.resolver(),
            );
            assert_eq!(out.text, "stub hover");
        }
        // Touch f00 so it becomes most recently used; f01 is now the LRU.
        let touch = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &json!({ "operation": "hover", "path": "src/f00.rs", "line": 1 }),
            &stub.resolver(),
        );
        assert_eq!(touch.text, "stub hover");

        let closes_before = stub
            .notifications()
            .into_iter()
            .filter(|n| n["method"] == "textDocument/didClose")
            .count();
        assert_eq!(closes_before, 0);

        // Opening the 33rd file must evict f01 (the LRU), not f00.
        let out33 = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &json!({ "operation": "hover", "path": "src/f32.rs", "line": 1 }),
            &stub.resolver(),
        );
        assert_eq!(out33.text, "stub hover");
        shutdown_session(&session);

        let closed_uris: Vec<String> = stub
            .notifications()
            .into_iter()
            .filter(|n| n["method"] == "textDocument/didClose")
            .filter_map(|n| n["uri"].as_str().map(str::to_string))
            .collect();
        assert_eq!(closed_uris.len(), 1, "expected 1 didClose: {closed_uris:?}");
        assert!(
            closed_uris[0].ends_with("/src/f01.rs"),
            "expected LRU f01.rs closed, got: {closed_uris:?}"
        );
    }

    #[test]
    fn get_or_spawn_uses_try_wait_to_replace_exited_process() {
        let Some(stub) = StubServer::new("trywait", "ws") else {
            return;
        };
        let session = format!("lsp-trywait-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        let out1 = run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        assert_eq!(out1.text, "stub hover");
        assert_eq!(stub.starts(), 1);

        // Kill the process and force `closed = false` to simulate try_wait
        // detecting an exited child before stdout EOF flips `closed`.
        let client = server_of(&session);
        {
            let mut child = client.child.lock().unwrap();
            let _ = child.kill();
            let _ = child.wait();
        }
        client.state.inner.lock().unwrap().closed = false;

        let out2 = run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        shutdown_session(&session);

        assert!(
            !out2.failed,
            "expected respawn after exit, got: {}",
            out2.text
        );
        assert_eq!(out2.text, "stub hover");
        assert_eq!(stub.starts(), 2);
    }

    #[test]
    fn responses_map_is_capped_on_flood() {
        let Some(stub) = StubServer::new("flood", "ws") else {
            return;
        };
        let session = format!("lsp-flood-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        let out = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &hover,
            &stub.resolver_with(&["flood-responses"]),
        );
        assert_eq!(out.text, "stub hover");
        let len = server_of(&session)
            .state
            .inner
            .lock()
            .unwrap()
            .responses
            .len();
        shutdown_session(&session);
        assert!(
            len <= MAX_PENDING_RESPONSES,
            "expected responses map capped at <= {MAX_PENDING_RESPONSES}, got {len}"
        );
    }

    #[test]
    fn pending_responses_evicts_oldest_when_capped() {
        let mut pending = PendingMap {
            next_id: 1,
            responses: HashMap::new(),
            diagnostics: HashMap::new(),
            consecutive_timeouts: 0,
            closed: false,
        };
        for id in 1..=200 {
            pending.insert_response(id, json!({ "id": id }));
        }
        assert_eq!(pending.responses.len(), MAX_PENDING_RESPONSES);
        let min_kept = 200 - (MAX_PENDING_RESPONSES as i64) + 1;
        assert!(!pending.responses.contains_key(&1));
        assert!(!pending.responses.contains_key(&(min_kept - 1)));
        assert!(pending.responses.contains_key(&min_kept));
        assert!(pending.responses.contains_key(&200));
    }

    #[test]
    fn hung_server_hard_restarts_after_consecutive_timeouts() {
        let Some(stub) = StubServer::new("hang-restart", "ws") else {
            return;
        };
        let _timeout = TestTimeoutGuard::set(Duration::from_millis(150));
        let session = format!("lsp-hang-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        let resolver = stub.resolver_with(&["hang-first"]);

        // Timeouts 1 and 2 fail without restarting yet.
        let r1 = run_with_resolver(&stub.workspace, Some(&session), &hover, &resolver);
        assert!(r1.failed && r1.text.contains("timed out"), "r1={}", r1.text);
        let first_server = server_of(&session);
        assert_eq!(stub.starts(), 1);

        let r2 = run_with_resolver(&stub.workspace, Some(&session), &hover, &resolver);
        assert!(r2.failed && r2.text.contains("timed out"), "r2={}", r2.text);
        assert_eq!(stub.starts(), 1);

        // Timeout 3 reaches MAX_CONSECUTIVE_TIMEOUTS: hard-kills the hung server,
        // spawns a fresh one, and succeeds on the retry.
        let r3 = run_with_resolver(&stub.workspace, Some(&session), &hover, &resolver);
        assert!(!r3.failed, "expected restart recovery, got: {}", r3.text);
        assert_eq!(r3.text, "stub hover");
        assert_eq!(stub.starts(), 2);
        assert!(
            first_server
                .child
                .lock()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_some(),
            "hung server process must be hard-killed"
        );

        // Subsequent request reuses the healthy restarted server.
        let r4 = run_with_resolver(&stub.workspace, Some(&session), &hover, &resolver);
        shutdown_session(&session);
        assert_eq!(r4.text, "stub hover");
        assert_eq!(stub.starts(), 2);
    }

    #[test]
    fn go_files_map_to_gopls_stdio_and_discover_from_path() {
        let go_path = Path::new("cmd/server/main.go");
        assert_eq!(ServerKind::from_path(go_path), Some(ServerKind::Go));
        assert_eq!(ServerKind::Go.command(), "gopls");
        assert_eq!(ServerKind::Go.args(), &["--stdio"]);
        assert_eq!(ServerKind::Go.language_id(go_path), "go");

        // Verify PATH discovery finds `gopls` without spawning a shell.
        let bin_dir = std::env::temp_dir().join(format!(
            "grokhub-gopls-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&bin_dir).unwrap();
        let fake_name = if cfg!(windows) { "gopls.exe" } else { "gopls" };
        let fake_gopls = bin_dir.join(fake_name);
        fs::write(&fake_gopls, "").unwrap();
        let found = find_binary_in_paths("gopls", bin_dir.as_os_str());
        assert_eq!(found.as_deref(), Some(fake_gopls.as_path()));
        let _ = fs::remove_dir_all(&bin_dir);

        // Verify a `.go` file routes to ServerKind::Go and opens with languageId "go".
        let Some(stub) = StubServer::new("gopls", "ws") else {
            return;
        };
        fs::write(
            stub.workspace.join("main.go"),
            "package main\nfunc main() {}\n",
        )
        .unwrap();
        let session = format!("lsp-gopls-{}", std::process::id());
        let seen_kind = Mutex::new(None);
        let out = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &json!({ "operation": "hover", "path": "main.go", "line": 1 }),
            &|kind| {
                *seen_kind.lock().unwrap() = Some(kind);
                stub.resolver()(kind)
            },
        );
        shutdown_session(&session);
        assert_eq!(out.text, "stub hover");
        assert_eq!(*seen_kind.lock().unwrap(), Some(ServerKind::Go));
        let open_notif = stub
            .notifications()
            .into_iter()
            .find(|n| n["method"] == "textDocument/didOpen")
            .expect("didOpen recorded");
        assert_eq!(open_notif["languageId"], "go");
    }

    #[test]
    fn post_edit_diagnostics_attaches_capped_new_diagnostics_within_budget_and_skips_without_server(
    ) {
        let Some(stub) = StubServer::new("post-edit", "ws") else {
            return;
        };
        let session = format!("lsp-post-edit-{}", std::process::id());
        let mut seen = HashMap::new();

        // 1. No server installed -> skips immediately with None.
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let skipped = post_edit_diagnostics_with_resolver(
            &stub.workspace,
            Some(&session),
            &["src/lib.rs".to_string()],
            POST_EDIT_DIAGNOSTICS_BUDGET,
            &mut seen,
            &|_| None,
        );
        assert!(skipped.is_none());

        // 2. First broken edit -> attaches the new diagnostic and sends didSave.
        let note1 = post_edit_diagnostics_with_resolver(
            &stub.workspace,
            Some(&session),
            &["src/lib.rs".to_string()],
            POST_EDIT_DIAGNOSTICS_BUDGET,
            &mut seen,
            &stub.resolver(),
        )
        .expect("expected post-edit diagnostics note");
        assert!(
            note1.starts_with("LSP diagnostics after edit:\n"),
            "{note1}"
        );
        assert!(note1.contains(BROKEN_LIB_ERROR), "{note1}");

        // 3. Re-edit keeping the exact same diagnostic -> no new diagnostics.
        fs::write(
            stub.workspace.join("src/lib.rs"),
            format!("{BROKEN_LIB}// comment\n"),
        )
        .unwrap();
        let note2 = post_edit_diagnostics_with_resolver(
            &stub.workspace,
            Some(&session),
            &["src/lib.rs".to_string()],
            POST_EDIT_DIAGNOSTICS_BUDGET,
            &mut seen,
            &stub.resolver(),
        );
        assert!(note2.is_none(), "expected no duplicate note: {note2:?}");

        // 4. Edit introducing a second error -> only the newly added error appears.
        fs::write(
            stub.workspace.join("src/lib.rs"),
            format!("{BROKEN_LIB}// second_error\n"),
        )
        .unwrap();
        let note3 = post_edit_diagnostics_with_resolver(
            &stub.workspace,
            Some(&session),
            &["src/lib.rs".to_string()],
            POST_EDIT_DIAGNOSTICS_BUDGET,
            &mut seen,
            &stub.resolver(),
        )
        .expect("expected note for second error");
        assert!(
            note3.contains("cannot find value `missing`"),
            "missing second error: {note3}"
        );
        assert!(
            !note3.contains("mismatched types"),
            "already-seen error must not repeat: {note3}"
        );

        // 5. Many errors -> capped at POST_EDIT_MAX_DIAGNOSTICS with overflow line.
        fs::write(stub.workspace.join("src/lib.rs"), "// many_errors\n").unwrap();
        let note4 = post_edit_diagnostics_with_resolver(
            &stub.workspace,
            Some(&session),
            &["src/lib.rs".to_string()],
            POST_EDIT_DIAGNOSTICS_BUDGET,
            &mut seen,
            &stub.resolver(),
        )
        .expect("expected capped note");
        assert!(note4.len() <= POST_EDIT_OUTPUT_BYTES, "len={}", note4.len());
        assert!(
            note4.contains("... (+10 more diagnostics)"),
            "expected cap summary: {note4}"
        );

        shutdown_session(&session);

        // 6. Slow server past the budget returns within budget without hanging.
        let slow_session = format!("lsp-post-edit-slow-{}", std::process::id());
        let mut slow_seen = HashMap::new();
        fs::write(stub.workspace.join("src/lib.rs"), BROKEN_LIB).unwrap();
        let started = Instant::now();
        let slow_note = post_edit_diagnostics_with_resolver(
            &stub.workspace,
            Some(&slow_session),
            &["src/lib.rs".to_string()],
            Duration::from_millis(800),
            &mut slow_seen,
            &stub.resolver_with(&["slow-check"]),
        );
        let elapsed = started.elapsed();
        shutdown_session(&slow_session);
        assert!(slow_note.is_none());
        assert!(
            elapsed < Duration::from_secs(2),
            "post-edit check exceeded budget: {elapsed:?}"
        );
    }

    #[test]
    fn workspace_symbol_locations_reads_workspace_symbol_results() {
        let Some(py) = find_binary("python3").or_else(|| find_binary("python")) else {
            return;
        };
        let ws = scratch_crate("workspace-symbol");
        let lib_uri = path_to_uri(&ws.join("src/lib.rs"));
        let script = ws.join("fake_sym_lsp.py");
        fs::write(
            &script,
            format!(
                r#"import json, sys

def read_msg():
    headers = {{}}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode("utf-8").split(":", 1)
        headers[k.strip().lower()] = v.strip()
    n = int(headers.get("content-length", "0"))
    return json.loads(sys.stdin.buffer.read(n).decode("utf-8"))

def send_msg(obj):
    data = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(data)}}\r\n\r\n".encode("ascii") + data)
    sys.stdout.buffer.flush()

while True:
    msg = read_msg()
    if msg is None:
        break
    m = msg.get("method")
    if m == "initialize":
        send_msg({{"jsonrpc": "2.0", "id": msg["id"], "result": {{"capabilities": {{"workspaceSymbolProvider": True}}}}}})
    elif m == "workspace/symbol":
        send_msg({{"jsonrpc": "2.0", "id": msg["id"], "result": [
            {{"name": "compute_magic", "kind": 12, "location": {{"uri": "{lib_uri}", "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 2, "character": 1}}}}}}}},
            {{"name": "other_name", "kind": 12, "location": {{"uri": "{lib_uri}", "range": {{"start": {{"line": 4, "character": 0}}, "end": {{"line": 5, "character": 1}}}}}}}}
        ]}})
    elif m == "shutdown":
        send_msg({{"jsonrpc": "2.0", "id": msg["id"], "result": None}})
    elif m == "exit":
        break
"#
            ),
        )
        .unwrap();
        let session = format!("lsp-ws-sym-{}", std::process::id());
        let py_bin = py.clone();
        let script_str = script.to_string_lossy().to_string();
        let locs = workspace_symbol_locations_with_resolver(
            &ws,
            Some(&session),
            "compute_magic",
            &move |kind| {
                (kind == ServerKind::Rust).then(|| (py_bin.clone(), vec![script_str.clone()]))
            },
        );
        shutdown_session(&session);
        let _ = fs::remove_dir_all(&ws);
        assert_eq!(locs, vec![("src/lib.rs".to_string(), 1)]);
    }
}
