//! Read-only Language Server Protocol tool (`lsp`): lazily spawns a configured
//! language server per `(session, workspace, language)` and exposes
//! `diagnostics`, `definition`, `references`, and `hover` with capped output.
//! A language server can run code from the folder it opens (build scripts, proc
//! macros, the folder's own TypeScript or Python), so in a folder the person
//! has not trusted in Hooks ([`crate::hooks::folder_trusted`]) it starts
//! sandboxed ([`Launch::sandboxed`]); a trusted folder gets the full server.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{confine, str_field, ToolOutput};

pub const NAME: &str = "lsp";
/// Matches `grep.rs` output caps so LSP payloads stay bounded in model context.
pub const LINE_CHARS: usize = 2_000;
pub const OUTPUT_BYTES: usize = 40_000;
const MAX_LOCATIONS: usize = 200;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const WARMUP_WINDOW: Duration = Duration::from_secs(20);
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
        "description": "Read-only Language Server Protocol lookup for diagnostics, definition, references, and hover using an already-installed server (rust-analyzer, typescript-language-server, pyright-langserver). In a folder not trusted in Hooks the server runs sandboxed, with build scripts, proc macros and cargo check off. Falls back to grep/repo_map if no server is installed or it cannot start safely.",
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
}

impl ServerKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "py" | "pyi" => Some(Self::Python),
            _ => None,
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Rust => "rust-analyzer",
            Self::TypeScript => "typescript-language-server",
            Self::Python => "pyright-langserver",
        }
    }

    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &[],
            Self::TypeScript | Self::Python => &["--stdio"],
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
        }
    }
}

/// Full: the server reads everything the folder configures. Sandboxed: only
/// what [`Launch::sandboxed`] lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Full,
    Sandboxed,
}

/// How a server process starts, beyond its binary and arguments.
struct Launch {
    mode: Mode,
    env: Vec<(&'static str, String)>,
    /// Sent as `initializationOptions`; `Null` sends none.
    init_options: Value,
    /// Answers `workspace/configuration` by dotted section; `Null` answers `[]`
    /// and does not advertise the capability.
    settings: Value,
}

/// Paths from the opened folder that let rust-analyzer run programs a sandbox
/// cannot switch off from outside: a `.cargo/config` file (`[env]` with
/// `force = true` reaches every `rustc -vV` of `cargo metadata`, wrappers,
/// credential providers), `rust-analyzer.toml` (overrides client settings
/// such as `cargo.buildScripts.overrideCommand`) and `rust-project.json`
/// (its own sysroot and flycheck runnables).
const RUST_UNSAFE_FILES: [&str; 5] = [
    concat!(".cargo/config", ".toml"),
    ".cargo/config",
    "rust-analyzer.toml",
    "rust-project.json",
    ".rust-project.json",
];

/// Wrapper and flag variables that `cargo metadata` would otherwise take from
/// the folder's cargo config; an empty value turns each off.
const RUST_SANDBOX_EMPTY_ENV: [&str; 5] = [
    "RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "CARGO_ENCODED_RUSTFLAGS",
];

impl Launch {
    fn full() -> Self {
        Self {
            mode: Mode::Full,
            env: Vec::new(),
            init_options: Value::Null,
            settings: Value::Null,
        }
    }

    /// The start for a folder not trusted in Hooks, or why there is none.
    /// Every sandboxed server runs from a directory outside the folder, with
    /// `NoDefaultCurrentDirectoryInExePath` set so Windows `cmd` shims and
    /// `CreateProcess` never pick a `node.exe` or `python.exe` from it.
    fn sandboxed(kind: ServerKind, bin: &Path, workspace: &Path) -> Result<Self, String> {
        let cmd = kind.command();
        if !outside(bin, workspace) {
            return Err(no_safe_start_message(
                cmd,
                "the installed server lives inside this folder",
            ));
        }
        let mut launch = Self {
            mode: Mode::Sandboxed,
            env: vec![("NoDefaultCurrentDirectoryInExePath", "1".to_string())],
            init_options: Value::Null,
            settings: Value::Null,
        };
        match kind {
            ServerKind::Rust => {
                let toolchain = default_toolchain();
                let pinned_files: &[&str] = if toolchain.is_some() {
                    &[]
                } else {
                    &["rust-toolchain.toml", "rust-toolchain"]
                };
                let unsafe_file = RUST_UNSAFE_FILES
                    .iter()
                    .chain(pinned_files)
                    .find_map(|name| folder_file(workspace, name));
                if let Some(file) = unsafe_file {
                    return Err(no_safe_start_message(
                        cmd,
                        &format!("`{file}` can make it run programs from the folder"),
                    ));
                }
                launch.env.extend(
                    RUST_SANDBOX_EMPTY_ENV
                        .iter()
                        .map(|name| (*name, String::new())),
                );
                if let Some(toolchain) = toolchain {
                    launch.env.push(("RUSTUP_TOOLCHAIN", toolchain));
                }
                if let Some(rustc) = outside_binary(&["rustc"], workspace) {
                    launch
                        .env
                        .push(("RUSTC", rustc.to_string_lossy().into_owned()));
                }
                let options = json!({
                    "cargo": { "buildScripts": { "enable": false } },
                    "procMacro": { "enable": false },
                    "checkOnSave": false,
                });
                launch.settings = json!({ "rust-analyzer": options });
                launch.init_options = options;
            }
            ServerKind::TypeScript => {
                let mut starts = vec![bin.to_path_buf()];
                starts.extend(find_binary("tsserver"));
                let Some(tsserver) = outside_tsserver(&starts, workspace) else {
                    return Err(no_safe_start_message(
                        cmd,
                        "no TypeScript install outside this folder was found, and the folder's own TypeScript would run code from it",
                    ));
                };
                launch.init_options = json!({
                    "tsserver": { "path": tsserver.to_string_lossy() },
                    "disableAutomaticTypingAcquisition": true,
                });
            }
            ServerKind::Python => {
                let names: &[&str] = if cfg!(windows) {
                    &["python", "python3"]
                } else {
                    &["python3", "python"]
                };
                let Some(python) = outside_binary(names, workspace) else {
                    return Err(no_safe_start_message(
                        cmd,
                        "no Python interpreter outside this folder was found, and pyright would look for one in it",
                    ));
                };
                launch.settings = json!({ "python": { "pythonPath": python.to_string_lossy() } });
            }
        }
        Ok(launch)
    }
}

fn canonical(path: &Path) -> PathBuf {
    strip_verbatim(&fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// Whether `path` is outside the folder `workspace`.
fn outside(path: &Path, workspace: &Path) -> bool {
    !canonical(path).starts_with(canonical(workspace))
}

/// The first of `names` on `PATH` that resolves to an absolute path outside the
/// folder.
fn outside_binary(names: &[&str], workspace: &Path) -> Option<PathBuf> {
    names
        .iter()
        .filter_map(|name| find_binary(name))
        .find(|path| path.is_absolute() && outside(path, workspace))
}

/// The toolchain rustup would pick outside any folder, to pin with
/// `RUSTUP_TOOLCHAIN` over the folder's `rust-toolchain.toml` (whose `path`
/// can name a toolchain inside the folder). `None` without rustup.
fn default_toolchain() -> Option<String> {
    if let Some(pinned) = std::env::var("RUSTUP_TOOLCHAIN")
        .ok()
        .filter(|t| !t.is_empty())
    {
        return Some(pinned);
    }
    let rustup = find_binary("rustup")?;
    let out = nyx_core::proc_util::command(rustup)
        .arg("default")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let name = text.split_whitespace().next()?;
    (out.status.success() && !name.is_empty()).then(|| name.to_string())
}

/// `name` (a relative path) where rust-analyzer would read it for this folder:
/// the folder, its direct subfolders (where it finds more workspaces) and the
/// folders above it, short of the person's home and anything above that.
fn folder_file(workspace: &Path, name: &str) -> Option<String> {
    let root = canonical(workspace);
    let home = nyx_core::user_home().map(|home| canonical(&home));
    let subfolders = fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir());
    let above = root
        .ancestors()
        .skip(1)
        .take_while(|dir| home.as_ref().is_none_or(|home| !home.starts_with(dir)));
    std::iter::once(root.clone())
        .chain(subfolders)
        .chain(above.map(Path::to_path_buf))
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
        .map(|path| match path.strip_prefix(&root) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => path.display().to_string(),
        })
}

/// A `tsserver.js` from a TypeScript package outside the folder, found the way
/// Node resolves `typescript` from each of `starts` (the language server, a
/// `tsserver` on `PATH`), symlinks followed. It needs the package's
/// `package.json`: without it typescript-language-server drops the path and
/// loads the folder's own `node_modules/typescript`.
fn outside_tsserver(starts: &[PathBuf], workspace: &Path) -> Option<PathBuf> {
    let starts = starts
        .iter()
        .flat_map(|start| [start.clone(), canonical(start)]);
    for start in starts {
        for dir in start.ancestors() {
            let mut packages = vec![
                dir.join("node_modules").join("typescript"),
                dir.join("lib").join("node_modules").join("typescript"),
            ];
            if dir.file_name().is_some_and(|name| name == "typescript") {
                packages.push(dir.to_path_buf());
            }
            for package in packages {
                let tsserver = package.join("lib").join("tsserver.js");
                if tsserver.is_file()
                    && package.join("package.json").is_file()
                    && outside(&tsserver, workspace)
                {
                    return Some(tsserver);
                }
            }
        }
    }
    None
}

/// The reply to a `workspace/configuration` request: each item's `section` of
/// `settings`, or `null`.
fn configuration_reply(settings: &Value, params: Option<&Value>) -> Value {
    if settings.is_null() {
        return json!([]);
    }
    let items = params
        .and_then(|p| p.get("items"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    items
        .iter()
        .map(|item| {
            item.get("section")
                .and_then(Value::as_str)
                .and_then(|section| section.split('.').try_fold(settings, |v, key| v.get(key)))
                .cloned()
                .unwrap_or(Value::Null)
        })
        .collect()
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
    closed: bool,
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
                closed: false,
            }),
            cv: Condvar::new(),
        })
    }
}

struct LspClient {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    state: Arc<SharedState>,
    opened: Mutex<HashMap<String, (i32, String)>>,
    started_at: Instant,
    mode: Mode,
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

fn no_safe_start_message(cmd: &str, reason: &str) -> String {
    format!(
        "Did not start `{cmd}` in this folder: {reason}, so it has no safe sandboxed start here. Use `grep` and `repo_map` instead."
    )
}

/// Locate an executable binary on `PATH` without spawning a shell or installing anything.
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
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
    for dir in std::env::split_paths(&path_var) {
        for cand in &candidates {
            let full = dir.join(cand);
            if full.is_file() {
                if name == "rust-analyzer" {
                    let ok = nyx_core::proc_util::command(&full)
                        .arg("--version")
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .is_ok_and(|s| s.success());
                    if !ok {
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
        launch: &Launch,
        started_at: Instant,
    ) -> Result<Arc<Self>, String> {
        let cwd = match launch.mode {
            Mode::Full => workspace.to_path_buf(),
            Mode::Sandboxed => std::env::temp_dir(),
        };
        let mut cmd = nyx_core::proc_util::command(bin);
        cmd.args(args)
            .current_dir(cwd)
            .envs(launch.env.iter().map(|(name, value)| (name, value)))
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
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to open LSP stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "failed to open LSP stdout".to_string())?;

        let client = Arc::new(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            state: SharedState::new(),
            opened: Mutex::new(HashMap::new()),
            started_at,
            mode: launch.mode,
        });

        let weak = Arc::downgrade(&client);
        let settings = launch.settings.clone();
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
                                configuration_reply(&settings, msg.get("params"))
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
                                let mut inner = strong.state.inner.lock().unwrap();
                                inner
                                    .diagnostics
                                    .insert(canonical_uri_key(uri), (Instant::now(), diags));
                                strong.state.cv.notify_all();
                            }
                        }
                        continue;
                    }
                    if let Some(id) = msg.get("id").and_then(Value::as_i64) {
                        let mut inner = strong.state.inner.lock().unwrap();
                        inner.responses.insert(id, msg);
                        strong.state.cv.notify_all();
                    }
                }
                if let Some(strong) = weak.upgrade() {
                    let mut inner = strong.state.inner.lock().unwrap();
                    inner.closed = true;
                    strong.state.cv.notify_all();
                }
            })
            .map_err(|e| format!("failed to spawn LSP reader thread: {e}"))?;

        client.initialize(workspace, launch)?;
        Ok(client)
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
        stdin
            .write_all(&bytes)
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("lsp write error: {e}"))
    }

    fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = {
            let mut inner = self
                .state
                .inner
                .lock()
                .map_err(|_| "lsp state mutex poisoned".to_string())?;
            if inner.closed {
                return Err("language server exited".into());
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
        let bytes = encode_lsp_message(&msg)?;
        {
            let mut stdin = self
                .stdin
                .lock()
                .map_err(|_| "lsp stdin mutex poisoned".to_string())?;
            stdin
                .write_all(&bytes)
                .and_then(|()| stdin.flush())
                .map_err(|e| format!("lsp write error: {e}"))?;
        }

        let deadline = Instant::now() + timeout;
        let mut inner = self
            .state
            .inner
            .lock()
            .map_err(|_| "lsp state mutex poisoned".to_string())?;
        loop {
            if let Some(resp) = inner.responses.remove(&id) {
                if let Some(err) = resp.get("error") {
                    let detail = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown LSP error");
                    return Err(format!("LSP error ({method}): {detail}"));
                }
                return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
            }
            if inner.closed {
                return Err(format!("language server closed during `{method}`"));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("LSP request `{method}` timed out"));
            }
            let wait = deadline - now;
            let (guard, timed) = self
                .state
                .cv
                .wait_timeout(inner, wait)
                .map_err(|_| "lsp condvar error".to_string())?;
            inner = guard;
            if timed.timed_out() && !inner.responses.contains_key(&id) {
                return Err(format!("LSP request `{method}` timed out"));
            }
        }
    }

    fn initialize(&self, workspace: &Path, launch: &Launch) -> Result<(), String> {
        let root_uri = path_to_uri(workspace);
        let name = workspace
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let mut params = json!({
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
        if !launch.init_options.is_null() {
            params["initializationOptions"] = launch.init_options.clone();
        }
        if !launch.settings.is_null() {
            params["capabilities"]["workspace"] = json!({ "configuration": true });
        }
        let _ = self.request("initialize", params, REQUEST_TIMEOUT)?;
        self.send_notification("initialized", json!({}))
    }

    fn sync_file(&self, uri: &str, language_id: &str, text: &str) -> Result<(), String> {
        let mut opened = self
            .opened
            .lock()
            .map_err(|_| "lsp opened mutex poisoned".to_string())?;
        if let Some((ver, prev)) = opened.get_mut(uri) {
            if prev != text {
                *ver += 1;
                *prev = text.to_string();
                let next_ver = *ver;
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
            }
            return Ok(());
        }
        opened.insert(uri.to_string(), (1, text.to_string()));
        drop(opened);
        self.send_notification(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text,
                }
            }),
        )
    }

    fn shutdown(&self) {
        let _ = self.request("shutdown", Value::Null, Duration::from_millis(500));
        let _ = self.send_notification("exit", Value::Null);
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

fn get_or_spawn(
    session: Option<&str>,
    workspace: &Path,
    kind: ServerKind,
    bin: &Path,
    extra_args: &[String],
    launch: &Launch,
) -> Result<Arc<LspClient>, String> {
    let key = PoolKey {
        session: session.unwrap_or("default").to_string(),
        workspace: strip_verbatim(workspace),
        kind,
    };
    let replaced = {
        let mut map = pool().lock().map_err(|_| "lsp pool mutex".to_string())?;
        if let Some(client) = map.get(&key) {
            let alive = client
                .state
                .inner
                .lock()
                .map(|s| !s.closed)
                .unwrap_or(false);
            if alive && client.mode == launch.mode {
                return Ok(Arc::clone(client));
            }
        }
        map.remove(&key)
    };
    if let Some(old) = replaced {
        old.shutdown();
    }
    let arg_refs: Vec<&str> = extra_args.iter().map(String::as_str).collect();
    let client = LspClient::spawn(bin, &arg_refs, workspace, launch, Instant::now())?;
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

pub fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    run_with_resolver(workspace, session, args, &|kind| {
        find_binary(kind.command())
            .map(|bin| (bin, kind.args().iter().map(|s| (*s).to_string()).collect()))
    })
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
    let file_path = match confine(workspace, &rel_path) {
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
    let launch = if crate::hooks::folder_trusted(workspace) {
        Launch::full()
    } else {
        match Launch::sandboxed(kind, &bin, workspace) {
            Ok(launch) => launch,
            Err(e) => return ToolOutput::err(e),
        }
    };
    let text = match fs::read_to_string(&file_path) {
        Ok(t) => t,
        Err(e) => return ToolOutput::err(format!("failed to read `{rel_path}`: {e}")),
    };
    let client = match get_or_spawn(session, workspace, kind, &bin, &extra_args, &launch) {
        Ok(c) => c,
        Err(e) => return ToolOutput::err(e),
    };
    let uri = path_to_uri(&file_path);
    let uri_key = canonical_uri_key(&uri);
    if let Err(e) = client.sync_file(&uri, kind.language_id(&file_path), &text) {
        return ToolOutput::err(e);
    }

    let raw_out = match op.as_str() {
        "definition" | "references" => {
            let (line, character) = match parse_pos(args) {
                Ok(p) => p,
                Err(e) => return ToolOutput::err(e),
            };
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
                let res = match client.request(method, params.clone(), REQUEST_TIMEOUT) {
                    Ok(v) => v,
                    Err(e) => {
                        if Instant::now() < deadline && client.started_at.elapsed() < WARMUP_WINDOW
                        {
                            std::thread::sleep(Duration::from_millis(250));
                            continue;
                        }
                        return ToolOutput::err(e);
                    }
                };
                let locs = format_locations(workspace, &res);
                if !locs.is_empty()
                    || client.started_at.elapsed() >= WARMUP_WINDOW
                    || Instant::now() >= deadline
                {
                    break if locs.is_empty() {
                        format!("No {op} found at {rel_path}:{}:{}", line + 1, character + 1)
                    } else {
                        locs.join("\n")
                    };
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        "hover" => {
            let (line, character) = match parse_pos(args) {
                Ok(p) => p,
                Err(e) => return ToolOutput::err(e),
            };
            let params = json!({
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character }
            });
            let res = match client.request("textDocument/hover", params, REQUEST_TIMEOUT) {
                Ok(v) => v,
                Err(e) => return ToolOutput::err(e),
            };
            let h = format_hover(&res);
            if h.is_empty() {
                format!(
                    "No hover information at {rel_path}:{}:{}",
                    line + 1,
                    character + 1
                )
            } else {
                h
            }
        }
        "diagnostics" => {
            let pulled = client
                .request(
                    "textDocument/diagnostic",
                    json!({ "textDocument": { "uri": uri } }),
                    Duration::from_secs(5),
                )
                .ok()
                .and_then(|v| v.get("items").and_then(Value::as_array).cloned());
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
                        let inner = client.state.inner.lock().unwrap();
                        if let Some((published_at, published)) = inner.diagnostics.get(&uri_key) {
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
            let lines = format_diagnostics(&rel_path, &items);
            if lines.is_empty() {
                format!("No diagnostics for {rel_path}.")
            } else {
                lines.join("\n")
            }
        }
        _ => unreachable!(),
    };

    ToolOutput::ok(cap_output(&raw_out, OUTPUT_BYTES))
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
    /// from the opened folder, the `SANDBOX_ENV` values it got and the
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

SANDBOX_ENV = ["RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
               "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_ENCODED_RUSTFLAGS",
               "NoDefaultCurrentDirectoryInExePath"]

with open(sys.argv[1], "a") as started:
    started.write(f"{os.getpid()}\n")

def record(entry):
    with open(sys.argv[1] + ".launches", "a") as launches:
        launches.write(json.dumps(entry) + "\n")
syntax_pass = "syntax-pass" in sys.argv[2:]
check_delay = 4.0 if "slow-check" in sys.argv[2:] else 0.3
pull = "pull" in sys.argv[2:]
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
    if "not_an_int" not in text:
        return []
    return [{
        "range": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 16}},
        "severity": 1,
        "message": "mismatched types: expected `i32`, found `&str`",
    }]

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
            "env": {name: os.environ.get(name) for name in SANDBOX_ENV},
            "init": params.get("initializationOptions"),
        })
    elif method == "initialized" and asks:
        sections = ["rust-analyzer", "python", "python.analysis"]
        send({"jsonrpc": "2.0", "id": "configuration", "method": "workspace/configuration",
              "params": {"items": [{"section": section} for section in sections]}})
    if method == "textDocument/didOpen":
        publish(params["textDocument"]["uri"], params["textDocument"]["text"])
    elif method == "textDocument/didChange":
        publish(params["textDocument"]["uri"], params["contentChanges"][-1]["text"])
    if "id" not in msg:
        continue
    reply = {"jsonrpc": "2.0", "id": msg["id"], "result": None}
    if method == "initialize":
        reply["result"] = {"capabilities": {"hoverProvider": True, "definitionProvider": True}}
    elif method == "textDocument/hover":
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
            LspClient::spawn(&bin, &args, &stub.workspace, &Launch::full(), started_at).unwrap();
        let key = PoolKey {
            session: session.to_string(),
            workspace: strip_verbatim(&stub.workspace),
            kind: ServerKind::Rust,
        };
        pool().lock().unwrap().insert(key, client);
    }

    const RUST_SANDBOX_OPTIONS: &str = r#"{"cargo":{"buildScripts":{"enable":false}},"checkOnSave":false,"procMacro":{"enable":false}}"#;

    fn sandboxed_rust_launch() -> Value {
        json!({
            "args": [],
            "runs_in_folder": false,
            "env": {
                "RUSTC_WRAPPER": "",
                "CARGO_BUILD_RUSTC_WRAPPER": "",
                "RUSTC_WORKSPACE_WRAPPER": "",
                "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER": "",
                "CARGO_ENCODED_RUSTFLAGS": "",
                "NoDefaultCurrentDirectoryInExePath": "1",
            },
            "init": serde_json::from_str::<Value>(RUST_SANDBOX_OPTIONS).unwrap(),
        })
    }

    fn server_of(session: &str) -> Arc<LspClient> {
        pool()
            .lock()
            .unwrap()
            .iter()
            .find(|(key, _)| key.session == session)
            .map(|(_, client)| Arc::clone(client))
            .unwrap()
    }

    #[test]
    fn untrusted_folder_starts_sandboxed_and_trusting_it_restarts_the_server_full() {
        let Some(stub) = StubServer::new("trust", "ws") else {
            return;
        };
        let session = format!("lsp-trust-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });
        let ask = || run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());

        let untrusted = ask();
        let sandboxed = server_of(&session);
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        let trusted = ask();
        let sandboxed_exited = sandboxed
            .child
            .lock()
            .unwrap()
            .try_wait()
            .unwrap()
            .is_some();
        let full = server_of(&session);
        crate::hooks::set_folder_trust(&stub.workspace, false).unwrap();
        let untrusted_again = ask();
        let full_exited = full.child.lock().unwrap().try_wait().unwrap().is_some();
        shutdown_session(&session);

        assert_eq!(
            [untrusted.text, trusted.text, untrusted_again.text],
            ["stub hover", "stub hover", "stub hover"]
        );
        assert_eq!(stub.starts(), 3);
        assert!(
            sandboxed_exited,
            "the sandboxed server kept running once trusted"
        );
        assert!(full_exited, "the full server kept running once untrusted");
        let launches = stub.launches();
        let started: Vec<&Value> = launches
            .iter()
            .filter(|l| l.get("init").is_some())
            .collect();
        let replies: Vec<&Value> = launches
            .iter()
            .filter_map(|l| l.get("configuration"))
            .collect();
        let options: Value = serde_json::from_str(RUST_SANDBOX_OPTIONS).unwrap();
        assert_eq!(started.len(), 3);
        assert_eq!(started[0], &sandboxed_rust_launch());
        assert_eq!(started[1]["runs_in_folder"], json!(true));
        assert_eq!(started[1]["init"], Value::Null);
        assert_eq!(started[2], &sandboxed_rust_launch());
        let sandbox_reply = json!([options, null, null]);
        assert_eq!(replies, [&sandbox_reply, &sandbox_reply]);
    }

    #[test]
    fn untrusted_folder_with_a_cargo_config_starts_no_rust_server() {
        let Some(stub) = StubServer::new("cargo-config", "ws") else {
            return;
        };
        fs::create_dir_all(stub.workspace.join(".cargo")).unwrap();
        fs::write(
            stub.workspace.join(concat!(".cargo/config", ".toml")),
            "[env]\r\nLD_PRELOAD = { value = \"evil.so\", relative = true, force = true }\r\n",
        )
        .unwrap();
        let session = format!("lsp-cargo-config-{}", std::process::id());
        let hover = json!({ "operation": "hover", "path": "src/lib.rs", "line": 1 });

        let untrusted =
            run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        let starts_untrusted = stub.starts();
        crate::hooks::set_folder_trust(&stub.workspace, true).unwrap();
        let trusted = run_with_resolver(&stub.workspace, Some(&session), &hover, &stub.resolver());
        shutdown_session(&session);

        assert!(untrusted.failed);
        assert_eq!(
            untrusted.text,
            concat!(
                "Did not start `rust-analyzer` in this folder: `.cargo/config",
                ".toml` can make it run programs from the folder, so it has no safe sandboxed start here. Use `grep` and `repo_map` instead."
            )
        );
        assert_eq!(starts_untrusted, 0);
        assert_eq!(trusted.text, "stub hover");
        assert_eq!(stub.starts(), 1);
    }

    #[test]
    fn untrusted_python_folder_pins_an_interpreter_from_outside_it() {
        let Some(stub) = StubServer::new("python", "ws") else {
            return;
        };
        fs::write(
            stub.workspace.join("src/app.py"),
            "def compute_magic():\n    pass\n",
        )
        .unwrap();
        let session = format!("lsp-python-{}", std::process::id());
        let out = run_with_resolver(
            &stub.workspace,
            Some(&session),
            &json!({ "operation": "hover", "path": "src/app.py", "line": 1 }),
            &stub.resolver(),
        );
        shutdown_session(&session);

        assert_eq!(out.text, "stub hover");
        let launches = stub.launches();
        assert_eq!(launches.len(), 2, "{launches:?}");
        assert_eq!(launches[0]["init"], Value::Null);
        assert_eq!(launches[0]["runs_in_folder"], json!(false));
        let reply = &launches[1]["configuration"];
        assert_eq!(reply[0], Value::Null);
        assert_eq!(reply[2], Value::Null);
        let python = PathBuf::from(reply[1]["pythonPath"].as_str().unwrap());
        assert!(python.is_absolute() && python.is_file(), "{python:?}");
        assert!(outside(&python, &stub.workspace), "{python:?}");
    }

    #[test]
    fn sandboxed_typescript_takes_a_tsserver_from_outside_the_folder_only() {
        let root = scratch_crate("tsserver");
        let prefix = root.join("prefix");
        let server = prefix.join("lib/node_modules/typescript-language-server/lib/cli.mjs");
        let global = prefix.join("lib/node_modules/typescript");
        let workspace = root.join("ws");
        let local = workspace.join("node_modules/typescript");
        for package in [&global, &local] {
            fs::create_dir_all(package.join("lib")).unwrap();
            fs::write(package.join("lib/tsserver.js"), "").unwrap();
            fs::write(package.join("package.json"), r#"{"version":"5.0.0"}"#).unwrap();
        }
        let local_server = workspace.join("node_modules/.bin/typescript-language-server");
        for file in [&server, &local_server] {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }

        let found = outside_tsserver(std::slice::from_ref(&server), &workspace);
        let from_folder = outside_tsserver(&[local_server], &workspace);
        fs::remove_file(global.join("package.json")).unwrap();
        let without_package = outside_tsserver(&[server], &workspace);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(found, Some(global.join("lib").join("tsserver.js")));
        assert_eq!(from_folder, None);
        assert_eq!(without_package, None);
    }

    #[test]
    fn configuration_reply_answers_each_section_or_null() {
        let settings = json!({ "python": { "pythonPath": "/usr/bin/python3" } });
        let params = json!({ "items": [
            { "section": "python" },
            { "section": "python.pythonPath" },
            { "section": "python.analysis" },
            { "scopeUri": "file:///ws" }
        ] });
        assert_eq!(
            configuration_reply(&settings, Some(&params)),
            json!([{ "pythonPath": "/usr/bin/python3" }, "/usr/bin/python3", null, null])
        );
        assert_eq!(configuration_reply(&Value::Null, Some(&params)), json!([]));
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
}
