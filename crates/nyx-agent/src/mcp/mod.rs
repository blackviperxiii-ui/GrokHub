//! MCP client. Sync JSON-RPC over stdio, streamable HTTP, and legacy SSE.
//! One worker thread per stdio child or HTTP read. No tokio.

mod apps;
mod tasks;
pub use apps::{McpAppView, UiMeta, MIME as MCP_APP_MIME};
mod browser;
pub use browser::{loopback_endpoint, origin_of, Attach as BrowserAttach};
mod config;
mod elicit;
mod headers;
mod http;
pub(crate) mod idem;
mod launch;
mod names;
mod oauth;
#[cfg(test)]
mod readonly_tests;
mod rpc;
mod runtime;
mod stdio;
mod verify;

pub use config::{
    config_file, import_documents, import_paths, is_desktop_server, load_servers, load_servers_for,
    read_mcp_text, target_label, ImportReport, ServerDef,
};
pub use elicit::{
    alias_elicit, attach_elicit, detach_elicit, unalias_elicit, ElicitInbox, ElicitNote, ElicitView,
};
pub(crate) use elicit::{
    ask_secret, attended, confirm, hook_session, offer_url, try_take_elicit, wait_elicit,
    ElicitAnswer,
};

#[cfg(test)]
pub(crate) use oauth::tests::{approving_browser, AuthMcp, Fixture};

pub(crate) use elicit::with_elicit;
pub(crate) use launch::open_browser;
#[cfg(test)]
pub(crate) use launch::override_for_thread as override_browser;
#[cfg(test)]
pub(crate) use runtime::override_for_thread as override_runtime;
pub(crate) use runtime::{
    ensure_for_command as ensure_runtime, looks_like_missing_runtime, needed as runtime_needed,
};
pub(crate) use verify::{check as verify_server, Probe};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::gate::{self, Decision, Gate, PermMode};
use crate::perm::{self, Action, Policy};
use crate::tools::{fence, ToolOutput};

use config::TransportDef;
use rpc::RawTool;
pub use rpc::{ToolHints, ToolIcon};
pub(crate) use tasks::take_orphans;
pub use tasks::{binding_refusal, cancel_task, seed_open_task};

/// Individual tool schemas at this count. Above it, `search_tool` and
/// `use_tool`. Spike-2b: counts the native desktop tools and every MCP tool
/// (Cua included) together.
const DEFER_AFTER: usize = 40;

static GEN: AtomicU64 = AtomicU64::new(0);

pub fn invalidate() {
    GEN.fetch_add(1, Ordering::Relaxed);
}

fn cabin_cua() -> &'static Mutex<Option<PathBuf>> {
    static CUA: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    CUA.get_or_init(|| Mutex::new(None))
}

/// The cabin's own Cua gate (`<exe> --mcp-cua`) as a native MCP server while
/// the cabin wants it (Linux, desktop switch and `cuaDriver` flag on); `None`
/// takes it away. That process runs every call through `harness::decide`
/// before the pinned `cua-driver` child sees it. It is never written to
/// `mcp.json`, so user config can neither add nor route around it.
pub fn set_cabin_cua(exe: Option<PathBuf>) {
    let mut held = cabin_cua().lock().unwrap_or_else(|err| err.into_inner());
    if *held != exe {
        *held = exe;
        invalidate();
    }
}

fn cabin_cua_def() -> Option<ServerDef> {
    let exe = cabin_cua()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()?;
    Some(ServerDef {
        transport: TransportDef::Stdio {
            command: exe.display().to_string(),
            args: vec!["--mcp-cua".into()],
            env: BTreeMap::new(),
            cwd: None,
        },
        enabled: true,
        startup_timeout: std::time::Duration::from_secs(15),
        tool_timeout: std::time::Duration::from_secs(60),
        headers: BTreeMap::new(),
        token_ref: None,
        token_env: None,
        disabled_tools: Default::default(),
        include_tools: None,
    })
}

/// One tool on a connector row, with its Connectors-page on/off switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorTool {
    /// The server's own tool name (not `server__tool`).
    pub name: String,
    /// False when the Connectors page turned it off for chat.
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorRow {
    pub name: String,
    pub status: String,
    pub tool_count: usize,
    pub last_error: String,
    pub detail: String,
    pub sign_in: SignIn,
    /// Tools from the last successful list, empty until Check / connect.
    pub tools: Vec<DoctorTool>,
}

/// A server's browser sign-in, for its row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// A stdio server, or one whose entry already carries its credentials.
    NotOffered,
    SignedOut,
    /// "Signed in to Linear as ada@example.com".
    SignedIn(String),
}

fn has_auth_header(headers: &BTreeMap<String, String>) -> bool {
    headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
}

/// Said when the GitHub MCP turns a request away and no token was found.
const GITHUB_NEEDS_TOKEN: &str =
    "GitHub needs a token: paste one on its row under MCPs & Connectors (Create token opens GitHub with the scopes filled in), or save one under Settings > Connectors > GitHub.";

/// The catalog's GitHub MCP address. An entry at this address signs in in the
/// browser, or borrows the token saved under Connectors > GitHub.
fn catalog_github_url() -> &'static str {
    static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URL.get_or_init(|| {
        nyx_core::mcp_catalog::bundled()
            .entries
            .into_iter()
            .find(|entry| entry.id == "github")
            .map(|entry| entry.url)
            .unwrap_or_default()
    })
}

/// Whether `url` is `github_url`, a trailing slash aside.
fn is_github_url(url: &str, github_url: &str) -> bool {
    !github_url.is_empty() && url.trim_end_matches('/') == github_url.trim_end_matches('/')
}

/// The token saved under Settings > Connectors > GitHub, if any.
fn connectors_github_token() -> Option<zeroize::Zeroizing<String>> {
    crate::route::providers::named_key(
        &perm::config_dir(),
        crate::route::providers::NamedKey::GithubToken,
    )
    .ok()
    .flatten()
}

fn sign_in_state(name: &str, def: &ServerDef) -> SignIn {
    let TransportDef::Http { url, .. } = &def.transport else {
        return SignIn::NotOffered;
    };
    if def.token_ref.is_some() || has_auth_header(&def.headers) {
        return SignIn::NotOffered;
    }
    if is_github_url(url, catalog_github_url()) && connectors_github_token().is_some() {
        return SignIn::NotOffered;
    }
    match oauth::load(name).filter(|s| s.resource == nyx_core::mcp_oauth::resource_for(url)) {
        Some(s) => SignIn::SignedIn(nyx_core::mcp_oauth::signed_in_line(
            name,
            s.account.as_deref(),
        )),
        None => SignIn::SignedOut,
    }
}

#[derive(Clone)]
struct ToolRec {
    server: String,
    raw: String,
    qualified: String,
    title: Option<String>,
    description: String,
    schema: Value,
    output_schema: Option<Value>,
    hints: ToolHints,
    icons: Vec<ToolIcon>,
    ui: Option<UiMeta>,
}

/// One connected MCP tool as its server's `tools/list` describes it, for a
/// connectors view. Every field is the server's word, so treat it as untrusted.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub server: String,
    /// The server's own tool name.
    pub name: String,
    /// The `server__tool` name the model calls.
    pub qualified: String,
    pub title: Option<String>,
    pub description: String,
    pub hints: ToolHints,
    pub icons: Vec<ToolIcon>,
    pub output_schema: Option<Value>,
}

impl ToolInfo {
    /// The tool's `title` when it has one, else its name.
    pub fn display_name(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }
}

/// Every connected MCP tool (connecting servers that are not yet).
pub fn tool_list() -> Vec<ToolInfo> {
    current_tools()
        .into_iter()
        .map(|tool| ToolInfo {
            server: tool.server,
            name: tool.raw,
            qualified: tool.qualified,
            title: tool.title,
            description: tool.description,
            hints: tool.hints,
            icons: tool.icons,
            output_schema: tool.output_schema,
        })
        .collect()
}

/// A connected MCP tool another device may borrow: what a companion lends
/// when its person offers `mcp` (`grokhub-hub node`).
#[derive(Debug, Clone, PartialEq)]
pub struct LentTool {
    /// The `server__tool` name [`call_lent`] takes.
    pub qualified: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}

/// Every connected MCP tool a model may call, with its input schema, for a
/// companion to lend (app-only tools stay with their own app).
/// Another companion's relay (`/node/v1/mcp/`) is never lent on: that
/// companion's person allowed this computer, not whoever it lends to.
pub fn lent_tools() -> Vec<LentTool> {
    let tools = model_tools();
    let (slots, _) = load_slots();
    let relays: Vec<&String> = slots
        .iter()
        .filter(|(_, slot)| {
            matches!(&lock_slot(slot).def.transport,
                config::TransportDef::Http { url, .. } if url.contains("/node/v1/mcp/"))
        })
        .map(|(name, _)| name)
        .collect();
    tools
        .into_iter()
        .filter(|tool| !relays.contains(&&tool.server))
        .map(|tool| LentTool {
            qualified: tool.qualified,
            description: tool.description,
            input_schema: tool.schema,
            read_only: tool.hints.says_read_only(),
        })
        .collect()
}

/// Call a connected MCP tool by its `server__tool` name, the way a chat on
/// this computer would. `None` when no connected tool has that name. The
/// answer comes back without this computer's untrusted fence: the app that
/// borrows the tool fences it as its own MCP output.
pub fn call_lent(qualified: &str, args: &Value) -> Option<ToolOutput> {
    if !qualified.contains("__") {
        return None;
    }
    let mut out = try_dispatch(qualified, args, &|| false)?;
    out.text = crate::tools::fence::display_text(&out.text).into_owned();
    Some(out)
}

struct SlotInner {
    name: String,
    def: ServerDef,
    raw: Vec<RawTool>,
    tools: Vec<ToolRec>,
    last_error: Option<String>,
    tried: bool,
    /// A connect is running with the slot unlocked; its tools join when it ends.
    connecting: bool,
    /// Bumped per connect, so one that a restart or sign-out overtook is dropped.
    attempt: u64,
    /// The connection has its own lock, held for the length of a call, so a
    /// slow or hung call never holds the slot that every chat's tool list,
    /// permission check and Settings row reads.
    conn: Option<SharedConn>,
    /// When `raw` was last listed, for the server's `ttlMs`.
    listed_at: Option<std::time::Instant>,
    /// When the last connect failed or the connection was lost, for
    /// [`RELIST_WAIT`] retry backoff.
    failed_at: Option<std::time::Instant>,
}

impl SlotInner {
    fn new(name: String, def: ServerDef) -> Self {
        Self {
            name,
            def,
            raw: Vec::new(),
            tools: Vec::new(),
            last_error: None,
            tried: false,
            connecting: false,
            attempt: 0,
            conn: None,
            listed_at: None,
            failed_at: None,
        }
    }

    /// The server's `ttlMs` ran out since its tools were listed. Not while
    /// a call is running on the connection: the re-list waits for a free one.
    fn list_expired(&self, now: std::time::Instant) -> bool {
        let (Some(conn), Some(at)) = (&self.conn, self.listed_at) else {
            return false;
        };
        let Ok(conn) = conn.try_lock() else {
            return false;
        };
        conn.list_ttl()
            .is_some_and(|ttl| now.saturating_duration_since(at) >= ttl)
    }

    /// Drop `conn` with `err` as the server's error, unless a restart has
    /// replaced it since. `retry` says when the next connect may run.
    fn forget_conn(&mut self, conn: &SharedConn, err: &str, retry: Retry) {
        if !self.conn.as_ref().is_some_and(|now| Arc::ptr_eq(now, conn)) {
            return;
        }
        self.conn = None;
        self.last_error = Some(clip_err(err));
        match retry {
            Retry::Now => self.tried = false,
            Retry::Later => self.failed_at = Some(std::time::Instant::now()),
            Retry::Never => {}
        }
    }
}

/// When a server whose connection was dropped connects again.
enum Retry {
    /// On the next use.
    Now,
    /// On the first use after [`RELIST_WAIT`].
    Later,
    /// Only on a manual reconnect.
    Never,
}

type SharedConn = Arc<Mutex<Conn>>;

/// Lock order: a connection may be locked first and its slot after, never the
/// other way round except with `try_lock`.
fn lock_conn(conn: &Mutex<Conn>) -> MutexGuard<'_, Conn> {
    conn.lock().unwrap_or_else(|err| err.into_inner())
}

enum Conn {
    Stdio(stdio::StdioConn),
    Http(http::HttpConn),
}

impl Conn {
    /// The HTTP `Mcp-Session-Id`, when this is a session-era HTTP client.
    #[cfg(test)]
    fn session_id(&self) -> Option<&str> {
        match self {
            Conn::Http(conn) => conn.session_id(),
            Conn::Stdio(_) => None,
        }
    }

    fn call(
        &mut self,
        name: &str,
        args: &Value,
        key: Option<&str>,
        timeout: std::time::Duration,
        stop: &dyn Fn() -> bool,
        retry_safe: bool,
    ) -> Result<(String, bool, Value), String> {
        match self {
            Conn::Stdio(conn) => conn.call(name, args, key, timeout, stop),
            Conn::Http(conn) => conn.call(name, args, key, timeout, stop, retry_safe),
        }
    }

    /// The last call failed on the server's own replies, so the connection
    /// is still good.
    fn survived(&self) -> bool {
        match self {
            Conn::Stdio(conn) => !conn.lost,
            Conn::Http(conn) => !conn.lost,
        }
    }

    fn raw_rpc(
        &mut self,
        method: &str,
        params: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        match self {
            Conn::Stdio(conn) => conn.raw_rpc(method, params, timeout),
            Conn::Http(conn) => conn.raw_rpc(method, params, timeout),
        }
    }

    fn read_resource(&mut self, uri: &str, timeout: std::time::Duration) -> Result<Value, String> {
        match self {
            Conn::Stdio(conn) => conn.read_resource(uri, timeout),
            Conn::Http(conn) => conn.read_resource(uri, timeout),
        }
    }

    fn ping(&mut self, timeout: std::time::Duration) -> Result<(), String> {
        match self {
            Conn::Stdio(conn) => conn.ping(timeout),
            Conn::Http(conn) => conn.ping(timeout),
        }
    }

    fn list_ttl(&self) -> Option<std::time::Duration> {
        match self {
            Conn::Stdio(conn) => conn.list_ttl,
            Conn::Http(conn) => conn.list_ttl,
        }
    }

    fn relist(&mut self, timeout: std::time::Duration) -> Result<Vec<RawTool>, String> {
        match self {
            Conn::Stdio(conn) => stdio::relist(conn, timeout),
            Conn::Http(conn) => http::relist(conn, timeout),
        }
    }
}

/// Longest wait for a re-list after a server's `ttlMs` ran out.
const RELIST_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// List again the tools of each connected server whose `ttlMs` ran out. A
/// failed re-list keeps the old tools and waits out another `ttlMs`. With
/// `local_only`, a server that is not [`on_this_computer`] is not asked.
fn relist_expired(slots: &BTreeMap<String, std::sync::Arc<Mutex<SlotInner>>>, local_only: bool) {
    let now = std::time::Instant::now();
    for slot in slots.values() {
        let (conn, wait) = {
            let inner = lock_slot(slot);
            if !inner.list_expired(now) || (local_only && !on_this_computer(&inner.def.transport)) {
                continue;
            }
            let Some(conn) = inner.conn.clone() else {
                continue;
            };
            (conn, inner.def.startup_timeout.min(RELIST_WAIT))
        };
        // The slot stays free while the server answers.
        let Ok(mut held) = conn.try_lock() else {
            continue;
        };
        let listed = held.relist(wait);
        drop(held);
        let mut inner = lock_slot(slot);
        if !inner
            .conn
            .as_ref()
            .is_some_and(|now| Arc::ptr_eq(now, &conn))
        {
            continue;
        }
        if let Ok(raw) = listed {
            inner.raw = raw;
        }
        inner.listed_at = Some(std::time::Instant::now());
    }
}

struct State {
    path: PathBuf,
    r#gen: u64,
    mtime: Option<SystemTime>,
    /// Hash of enabled plugins. A disable or content change drops plugin servers.
    server_stamp: String,
    /// Offline only when the slots were built: a flip drops every connection,
    /// so a third-party stdio server stops and the rest reconnect.
    offline: bool,
    loaded: bool,
    workspace: PathBuf,
    slots: BTreeMap<String, std::sync::Arc<Mutex<SlotInner>>>,
}

impl State {
    fn empty() -> Self {
        Self {
            path: PathBuf::new(),
            r#gen: 0,
            mtime: None,
            server_stamp: String::new(),
            offline: false,
            loaded: false,
            workspace: PathBuf::new(),
            slots: BTreeMap::new(),
        }
    }
}

fn state() -> &'static Mutex<State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(State::empty()))
}

fn lock_state() -> MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|err| err.into_inner())
}

fn lock_slot(slot: &Mutex<SlotInner>) -> MutexGuard<'_, SlotInner> {
    slot.lock().unwrap_or_else(|err| err.into_inner())
}

pub fn set_workspace(path: &Path) {
    lock_state().workspace = path.to_path_buf();
}

/// Start every enabled server's connection on background threads at launch,
/// so a chat's first request doesn't wait on them. A server still connecting
/// when a chat starts joins that chat's tools at its next user turn.
pub fn connect_in_background(workspace: &Path) {
    set_workspace(workspace);
    let pin = crate::perm::pinned_config();
    std::thread::spawn(move || {
        let _config = pin.map(crate::perm::ConfigGuard::set);
        let _ = current_tools();
    });
}

pub(crate) fn cancel_open_tasks(session: &str) {
    let plan = tasks::open_by_server(session);
    if plan.is_empty() {
        return;
    }
    let slots = {
        let held = lock_state();
        held.slots.clone()
    };
    for (server, ids) in plan {
        let Some(slot) = slots.get(&server) else {
            continue;
        };
        let shared = lock_slot(slot).conn.clone();
        if let Some(shared) = shared {
            let Ok(mut conn) = shared.try_lock() else {
                continue;
            };
            for id in &ids {
                let _ = conn.raw_rpc(
                    "tasks/cancel",
                    json!({ "taskId": id }),
                    std::time::Duration::from_secs(2),
                );
            }
        }
        for id in ids {
            tasks::finish_id(&id);
        }
    }
}

pub fn shutdown_all() {
    let mut held = lock_state();
    for slot in held.slots.values() {
        lock_slot(slot).conn.take();
    }
    held.slots.clear();
    held.loaded = false;
    tasks::clear_memory();
    crate::circuit_breaker::global().reset_prefix("mcp:");
}

fn tool_offered(def: &ServerDef, raw: &str) -> bool {
    !def.disabled_tools.contains(raw)
        && match &def.include_tools {
            None => true,
            Some(include) => include.contains(raw),
        }
}

fn doctor_tools(def: &ServerDef, listed: &[ToolRec]) -> Vec<DoctorTool> {
    listed
        .iter()
        .map(|tool| DoctorTool {
            name: tool.raw.clone(),
            enabled: tool_offered(def, &tool.raw),
        })
        .collect()
}

/// Names of enabled / active MCP connector services available to turns.
/// Under test tool overrides, returns only the overridden server names so live
/// host `mcp.json` entries never leak into isolated tests.
pub fn connected_service_names() -> Vec<String> {
    #[cfg(test)]
    if let Some(tools) = test_snapshot() {
        let mut names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for t in tools {
            if !config::is_desktop_server(&t.server) {
                names.insert(t.server);
            }
        }
        return names.into_iter().collect();
    }
    let workspace = {
        let held = lock_state();
        workspace_of(&held)
    };
    let mut names: std::collections::BTreeSet<String> = config::load_servers_for(&workspace)
        .into_iter()
        .filter(|(name, def)| def.enabled && !config::is_desktop_server(name))
        .map(|(name, _)| name)
        .collect();
    for t in model_tools() {
        if !config::is_desktop_server(&t.server) {
            names.insert(t.server);
        }
    }
    names.into_iter().collect()
}

pub fn configured() -> Vec<DoctorRow> {
    let workspace = {
        let held = lock_state();
        workspace_of(&held)
    };
    // Live slots already hold clients at process scope. The Connectors page
    // only lists; remount must not paint "not checked" over a live connection
    // and must never start a new one.
    let slots = slots_now();
    config::load_servers_for(&workspace)
        .into_iter()
        .map(|(name, def)| {
            let sign_in = sign_in_state(&name, &def);
            let detail = config::target_label(&def);
            if !def.enabled {
                return DoctorRow {
                    sign_in,
                    name,
                    status: "disabled".into(),
                    tool_count: 0,
                    last_error: String::new(),
                    detail,
                    tools: Vec::new(),
                };
            }
            let Some(slot) = slots.get(&name) else {
                return DoctorRow {
                    sign_in,
                    name,
                    status: "not checked".into(),
                    tool_count: 0,
                    last_error: String::new(),
                    detail,
                    tools: Vec::new(),
                };
            };
            let inner = lock_slot(slot);
            let tools = doctor_tools(&inner.def, &inner.tools);
            let offered = tools.iter().filter(|tool| tool.enabled).count();
            let status = if inner.conn.is_some() && inner.last_error.is_none() {
                "connected"
            } else if inner.connecting {
                "connecting"
            } else if inner
                .last_error
                .as_deref()
                .is_some_and(nyx_core::offline::is_refusal)
            {
                "paused"
            } else if inner.last_error.is_some() {
                "error"
            } else if !inner.tried {
                "not checked"
            } else {
                "stopped"
            };
            DoctorRow {
                sign_in,
                name,
                status: status.into(),
                tool_count: offered,
                last_error: inner.last_error.clone().unwrap_or_default(),
                detail,
                tools,
            }
        })
        .collect()
}

pub fn doctor() -> Vec<DoctorRow> {
    let _ = current_tools();
    let slots = slots_now();
    // A launch connect still running: give it a moment so the row is real.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < until && slots.values().any(|slot| lock_slot(slot).connecting)
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    requalify(&slots);
    let mut rows = Vec::new();
    for (name, slot) in slots {
        let mut inner = lock_slot(&slot);
        if !inner.def.enabled {
            rows.push(DoctorRow {
                sign_in: sign_in_state(&name, &inner.def),
                name,
                status: "disabled".into(),
                tool_count: 0,
                last_error: String::new(),
                detail: config::target_label(&inner.def),
                tools: Vec::new(),
            });
            continue;
        }
        let ping_for = std::time::Duration::from_secs(5).min(inner.def.tool_timeout);
        // A connection busy with a call is up; one that is free is pinged
        // with the slot unlocked.
        if let Some(conn) = inner.conn.clone() {
            if let Ok(mut held) = conn.try_lock() {
                drop(inner);
                let pinged = held.ping(ping_for);
                drop(held);
                inner = lock_slot(&slot);
                if let Err(err) = pinged {
                    inner.forget_conn(&conn, &err, Retry::Later);
                }
            }
        }
        let status = if inner.conn.is_some() && inner.last_error.is_none() {
            "connected"
        } else if inner.connecting {
            "connecting"
        } else if inner
            .last_error
            .as_deref()
            .is_some_and(nyx_core::offline::is_refusal)
        {
            "paused"
        } else if inner.last_error.is_some() {
            "error"
        } else {
            "stopped"
        };
        let tools = doctor_tools(&inner.def, &inner.tools);
        let offered = tools.iter().filter(|tool| tool.enabled).count();
        rows.push(DoctorRow {
            sign_in: sign_in_state(&name, &inner.def),
            name,
            status: status.into(),
            tool_count: offered,
            last_error: inner.last_error.clone().unwrap_or_default(),
            detail: config::target_label(&inner.def),
            tools,
        });
    }
    rows
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotSummary {
    pub name: String,
    pub status: String,
    pub tool_count: usize,
    pub last_error: String,
}

fn slot_summary(name: &str, inner: &SlotInner) -> SlotSummary {
    if !inner.def.enabled {
        return SlotSummary {
            name: name.to_string(),
            status: "disabled".into(),
            tool_count: 0,
            last_error: String::new(),
        };
    }
    let status = if inner.conn.is_some() && inner.last_error.is_none() {
        "connected"
    } else if inner.connecting {
        "connecting"
    } else if inner
        .last_error
        .as_deref()
        .is_some_and(nyx_core::offline::is_refusal)
    {
        "paused"
    } else if inner.last_error.is_some() {
        "error"
    } else {
        "stopped"
    };
    let offered = doctor_tools(&inner.def, &inner.tools)
        .into_iter()
        .filter(|tool| tool.enabled)
        .count();
    SlotSummary {
        name: name.to_string(),
        status: status.into(),
        tool_count: offered,
        last_error: inner.last_error.clone().unwrap_or_default(),
    }
}

/// Live status for one configured server without triggering pings or new spawns.
pub(crate) fn slot_status(name: &str) -> Option<SlotSummary> {
    #[cfg(test)]
    if let Some(tools) = test_snapshot() {
        let count = tools.iter().filter(|t| t.server == name).count();
        return (count > 0).then(|| SlotSummary {
            name: name.to_string(),
            status: "connected".into(),
            tool_count: count,
            last_error: String::new(),
        });
    }
    let slots = slots_now();
    let slot = slots.get(name)?;
    let inner = lock_slot(slot);
    Some(slot_summary(name, &inner))
}

/// Live statuses for all non-desktop servers (plus connected desktop servers).
pub(crate) fn all_slot_statuses() -> Vec<SlotSummary> {
    #[cfg(test)]
    if let Some(tools) = test_snapshot() {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for t in tools {
            if !config::is_desktop_server(&t.server) {
                *counts.entry(t.server).or_insert(0) += 1;
            }
        }
        return counts
            .into_iter()
            .map(|(name, tool_count)| SlotSummary {
                name,
                status: "connected".into(),
                tool_count,
                last_error: String::new(),
            })
            .collect();
    }
    let slots = slots_now();
    slots
        .into_iter()
        .filter_map(|(name, slot)| {
            let inner = lock_slot(&slot);
            if config::is_desktop_server(&name) && inner.conn.is_none() {
                return None;
            }
            Some(slot_summary(&name, &inner))
        })
        .collect()
}

pub fn restart(name: &str) -> Result<(), String> {
    let (slots, workspace) = load_slots();
    let Some(slot) = slots.get(name).cloned() else {
        return Err(format!("MCP server `{name}` is not configured"));
    };
    {
        let mut inner = lock_slot(&slot);
        if !inner.def.enabled {
            return Err(format!("MCP server `{name}` is disabled"));
        }
        inner.conn.take();
        inner.tried = false;
        inner.failed_at = None;
        inner.last_error = None;
        inner.raw.clear();
        inner.tools.clear();
    }
    connect_if_needed(&slot, &workspace);
    requalify(&slots);
    refresh_open_chats();
    let inner = lock_slot(&slot);
    if inner.conn.is_none() {
        return Err(inner
            .last_error
            .clone()
            .unwrap_or_else(|| format!("MCP server `{name}` stopped")));
    }
    Ok(())
}

/// Reload one named MCP server, or every enabled server when `name` is empty.
pub(crate) fn reload(name: Option<&str>) -> Result<Vec<SlotSummary>, String> {
    if let Some(target) = name.map(str::trim).filter(|s| !s.is_empty()) {
        restart(target)?;
        return Ok(slot_status(target).into_iter().collect());
    }
    let (slots, _) = load_slots();
    let mut errors = Vec::new();
    for (server, slot) in &slots {
        let enabled = lock_slot(slot).def.enabled;
        if !enabled {
            continue;
        }
        if let Err(err) = restart(server) {
            errors.push(format!("{server}: {err}"));
        }
    }
    refresh_open_chats();
    let summaries = all_slot_statuses();
    if !errors.is_empty() && summaries.iter().all(|s| s.status != "connected") {
        return Err(errors.join("\n"));
    }
    Ok(summaries)
}

/// The browser attach changed: each running Playwright server starts again
/// with the new flags, and one that fell back to its own browser after a
/// failed attach tries the attach again. The servers it restarted.
pub fn browser_attach_changed() -> Vec<String> {
    browser::forget_isolated();
    let running: Vec<String> = slots_now()
        .into_iter()
        .filter(|(_, slot)| {
            let inner = lock_slot(slot);
            inner.conn.is_some()
                && matches!(
                    &inner.def.transport,
                    TransportDef::Stdio { command, args, .. } if browser::is_playwright(command, args)
                )
        })
        .map(|(name, _)| name)
        .collect();
    running
        .into_iter()
        .filter(|name| restart(name).is_ok())
        .collect()
}

/// The OAuth client id the bundled catalog carries for the server at `url`,
/// used when its sign-in has no dynamic client registration.
fn catalog_client_id(url: &str) -> Option<String> {
    client_id_in(&nyx_core::mcp_catalog::bundled().entries, url)
}

fn client_id_in(entries: &[nyx_core::mcp_catalog::CatalogEntry], url: &str) -> Option<String> {
    let wanted = url.trim_end_matches('/');
    entries
        .iter()
        .find(|e| {
            e.transport == "http"
                && !e.oauth_client_id.trim().is_empty()
                && e.url.trim_end_matches('/') == wanted
        })
        .map(|e| e.oauth_client_id.clone())
}

/// Whether `url` is the catalog's GitHub MCP address (a trailing slash
/// aside). That server signs in with a pasted token on its row.
pub fn is_github_server(url: &str) -> bool {
    is_github_url(url, catalog_github_url())
}

/// Whether the browser Sign in can start for the server at `url`. GitHub's
/// MCP has no dynamic client registration, so its browser sign-in needs a
/// client id the catalog carries (`oauth_client_id`); with none, the row
/// offers the token path instead of a Sign in that can only fail.
pub fn browser_sign_in_ready(url: &str) -> bool {
    browser_sign_in_ready_in(
        &nyx_core::mcp_catalog::bundled().entries,
        catalog_github_url(),
        url,
    )
}

fn browser_sign_in_ready_in(
    entries: &[nyx_core::mcp_catalog::CatalogEntry],
    github_url: &str,
    url: &str,
) -> bool {
    !is_github_url(url, github_url) || client_id_in(entries, url).is_some()
}

/// Sign in to an HTTP server in the browser `open` launches, then reconnect
/// it with the new token. Returns the line naming the account.
pub fn sign_in(name: &str, open: &dyn Fn(&str) -> Result<(), String>) -> Result<String, String> {
    sign_in_until(name, open, &|| false)
}

/// [`sign_in`] that stops when `stop` says so (chat Decline on the URL card).
pub fn sign_in_until(
    name: &str,
    open: &dyn Fn(&str) -> Result<(), String>,
    stop: &dyn Fn() -> bool,
) -> Result<String, String> {
    let (slots, _) = load_slots();
    let slot = slots
        .get(name)
        .cloned()
        .ok_or_else(|| format!("MCP server `{name}` is not configured"))?;
    let url = match &lock_slot(&slot).def.transport {
        TransportDef::Http { url, .. } => url.clone(),
        TransportDef::Stdio { .. } => {
            return Err(format!(
                "MCP server `{name}` runs on this machine and has no sign-in"
            ))
        }
    };
    let line = oauth::sign_in_until(
        name,
        &url,
        open,
        std::time::Duration::from_secs(oauth::LOOPBACK_SECS),
        stop,
        catalog_client_id(&url).as_deref(),
    )?;
    restart(name)?;
    Ok(line)
}

/// Forget a server's sign-in and drop its connection.
pub fn sign_out(name: &str) -> String {
    oauth::forget(name);
    if let Some(slot) = slots_now().get(name) {
        let mut inner = lock_slot(slot);
        inner.conn.take();
        inner.tried = false;
        inner.last_error = None;
        inner.raw.clear();
        inner.tools.clear();
    }
    format!("Signed out of {name}")
}

/// Settings → Connectors Disconnect, after the user confirmed it. The entry
/// leaves `mcp.json` through the ChangeLedger (origin user, so `/connections`
/// can undo it), and its sign-in and sealed token go too. A plugin's server
/// is not in `mcp.json` and is refused.
pub fn disconnect(name: &str) -> Result<String, String> {
    let config = crate::perm::config_dir();
    let path = config::config_file();
    let target = crate::harness::McpFile { path: &path, name };
    let done = crate::harness::record_change(
        &config,
        &target,
        crate::harness::Origin::User,
        "disconnected in Settings",
        || crate::harness::ChangeTarget::put(&target, None),
    )?;
    if done.is_none() {
        return Err(format!(
            "{name} isn't one of {}'s connections",
            nyx_core::brand::product_name()
        ));
    }
    crate::harness::forget_connection_token(&config, name);
    invalidate();
    shutdown_all();
    Ok(format!("Disconnected {name}"))
}

/// Connectors page switch: turn a server off (`enabled: false` in its
/// `mcp.json` entry) or back on (the flag is dropped), through the
/// ChangeLedger (origin user, so `/connections` can undo it). A server that
/// is off is listed but never started. Desktop servers keep their lock.
pub fn set_enabled(name: &str, on: bool) -> Result<String, String> {
    if is_desktop_server(name) {
        return Err(format!("{name} belongs to the desktop and stays on."));
    }
    let config = crate::perm::config_dir();
    let path = config::config_file();
    let target = crate::harness::McpFile { path: &path, name };
    let cur = crate::harness::ChangeTarget::read(&target)?
        .ok_or_else(|| format!("{name} isn't one of this app's connections"))?;
    let mut entry: serde_json::Map<String, Value> =
        serde_json::from_slice(&cur).map_err(|e| e.to_string())?;
    let was_on = entry
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let line = if on {
        format!("Turned on {name}")
    } else {
        format!("Turned off {name}")
    };
    if was_on == on {
        return Ok(line);
    }
    if on {
        entry.remove("enabled");
    } else {
        entry.insert("enabled".into(), json!(false));
    }
    let bytes = serde_json::to_vec_pretty(&entry).map_err(|e| e.to_string())?;
    let why = if on {
        "turned on on the Connectors page"
    } else {
        "turned off on the Connectors page"
    };
    crate::harness::record_change(&config, &target, crate::harness::Origin::User, why, || {
        crate::harness::ChangeTarget::put(&target, Some(&bytes))
    })?;
    invalidate();
    shutdown_all();
    refresh_open_chats();
    Ok(line)
}

/// Connectors page per-tool switch. With an install-time `includeTools`
/// allowlist, toggling rewrites that list; otherwise it updates
/// `disabledTools`. A tool left out is never offered to the model and never
/// runs through chat. The server stays connected.
pub fn set_tool_enabled(server: &str, tool: &str, on: bool) -> Result<String, String> {
    let tool = tool.trim();
    if tool.is_empty() {
        return Err("Pick a tool to turn on or off.".into());
    }
    if is_desktop_server(server) {
        return Err(format!(
            "{server} belongs to the desktop; its tools stay on."
        ));
    }
    let config = crate::perm::config_dir();
    let path = config::config_file();
    let target = crate::harness::McpFile {
        path: &path,
        name: server,
    };
    let cur = crate::harness::ChangeTarget::read(&target)?
        .ok_or_else(|| format!("{server} isn't one of this app's connections"))?;
    let mut entry: serde_json::Map<String, Value> =
        serde_json::from_slice(&cur).map_err(|e| e.to_string())?;
    let read_set = |keys: &[&str]| -> std::collections::BTreeSet<String> {
        keys.iter()
            .find_map(|k| entry.get(*k))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|item| {
                item.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .collect()
    };
    let has_include = entry.contains_key("includeTools") || entry.contains_key("include_tools");
    let mut include = read_set(&["includeTools", "include_tools"]);
    let mut disabled = read_set(&["disabledTools", "disabled_tools"]);
    let was_on = if has_include {
        include.contains(tool) && !disabled.contains(tool)
    } else {
        !disabled.contains(tool)
    };
    let line = if on {
        format!("Turned on {server}'s {tool}")
    } else {
        format!("Turned off {server}'s {tool}")
    };
    if was_on == on {
        return Ok(line);
    }
    if has_include {
        if on {
            include.insert(tool.to_string());
            disabled.remove(tool);
        } else {
            include.remove(tool);
        }
        entry.remove("include_tools");
        entry.insert(
            "includeTools".into(),
            json!(include.iter().cloned().collect::<Vec<_>>()),
        );
    } else if on {
        disabled.remove(tool);
    } else {
        disabled.insert(tool.to_string());
    }
    if disabled.is_empty() {
        entry.remove("disabledTools");
        entry.remove("disabled_tools");
    } else {
        entry.remove("disabled_tools");
        entry.insert(
            "disabledTools".into(),
            json!(disabled.iter().cloned().collect::<Vec<_>>()),
        );
    }
    let bytes = serde_json::to_vec_pretty(&entry).map_err(|e| e.to_string())?;
    let why = if on {
        "tool turned on on the Connectors page"
    } else {
        "tool turned off on the Connectors page"
    };
    crate::harness::record_change(&config, &target, crate::harness::Origin::User, why, || {
        crate::harness::ChangeTarget::put(&target, Some(&bytes))
    })?;
    // Keep the connection; only the offered tool list changes. Sync the
    // slot's filter sets and the file fingerprint so the next load does
    // not tear the server down over this write.
    {
        let mut held = lock_state();
        if let Some(slot) = held.slots.get(server) {
            let mut inner = lock_slot(slot);
            inner.def.include_tools = if has_include { Some(include) } else { None };
            inner.def.disabled_tools = disabled;
        }
        let (r#gen, mtime) = fingerprint(&path);
        held.r#gen = r#gen;
        held.mtime = mtime;
    }
    refresh_open_chats();
    Ok(line)
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    Added,
    /// The same entry was already there; nothing was written.
    AlreadyThere,
}

fn normalize_install_entry(entry: &Value) -> Value {
    let mut bare = entry.as_object().cloned().unwrap_or_default();
    bare.remove("tokenRef");
    let has_url = bare
        .get("url")
        .and_then(|v| v.as_str())
        .is_some_and(|url| !url.trim().is_empty());
    if !has_url && bare.contains_key("command") && !bare.contains_key("type") {
        bare.insert("type".into(), json!("stdio"));
    }
    if bare
        .get("args")
        .and_then(|v| v.as_array())
        .is_some_and(|items| items.is_empty())
    {
        bare.remove("args");
    }
    Value::Object(bare)
}

/// Marketplace Install, from the user's own click: `entry` (an `mcpServers`
/// value with no credentials) lands in `mcp.json` through the ChangeLedger
/// (origin user, so `/connections` can undo it). Installing the same entry
/// again writes nothing; a different entry under the name is refused, so a
/// connector the user set up is never overwritten.
pub fn install(name: &str, entry: &Value) -> Result<Installed, String> {
    let obj = entry
        .as_object()
        .ok_or("a connector entry must be a JSON object")?;
    // Catalog installs may carry non-secret `env` (a local URL) and an
    // `includeTools` picker list. Headers and sealed token fields stay out.
    if ["headers", "bearerToken", "bearer_token", "tokenRef"]
        .iter()
        .any(|k| obj.contains_key(*k))
    {
        return Err(format!(
            "{name}'s entry carries credentials; a key is saved separately"
        ));
    }
    let config = crate::perm::config_dir();
    let path = config::config_file();
    let target = crate::harness::McpFile { path: &path, name };
    if let Some(cur) = crate::harness::ChangeTarget::read(&target)? {
        let cur: Value = serde_json::from_slice(&cur).map_err(|e| e.to_string())?;
        if normalize_install_entry(&cur) == normalize_install_entry(entry) {
            return Ok(Installed::AlreadyThere);
        }
        return Err(format!(
            "A connector named {name} is already set up differently; disconnect it first"
        ));
    }
    let bytes = serde_json::to_vec_pretty(entry).map_err(|e| e.to_string())?;
    crate::harness::record_change(
        &config,
        &target,
        crate::harness::Origin::User,
        "installed from Marketplace",
        || crate::harness::ChangeTarget::put(&target, Some(&bytes)),
    )?;
    invalidate();
    shutdown_all();
    Ok(Installed::Added)
}

/// Save a key the user typed for an installed connector, after they approved
/// it. The key is sealed with the keyring key and the entry only names it
/// (`tokenRef`): an HTTP server sends it as a bearer header, a stdio server
/// gets it in its `tokenEnv` variable.
pub fn save_key(name: &str, key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("No key was typed, so nothing was saved".into());
    }
    let config = crate::perm::config_dir();
    let path = config::config_file();
    let target = crate::harness::McpFile { path: &path, name };
    let cur = crate::harness::ChangeTarget::read(&target)?
        .ok_or_else(|| format!("{name} isn't installed, so it has nowhere to keep a key"))?;
    let mut entry: serde_json::Map<String, Value> =
        serde_json::from_slice(&cur).map_err(|e| e.to_string())?;
    crate::harness::seal_connection_token(&config, name, key)?;
    entry.insert("tokenRef".into(), json!(name));
    let bytes = serde_json::to_vec_pretty(&entry).map_err(|e| e.to_string())?;
    crate::harness::record_change(
        &config,
        &target,
        crate::harness::Origin::User,
        "key saved in Settings",
        || crate::harness::ChangeTarget::put(&target, Some(&bytes)),
    )?;
    invalidate();
    Ok(format!("Saved the key for {name}"))
}

/// MCP schemas for the native engine. `native` is how many desktop tools
/// it registers beside them; past [`DEFER_AFTER`] in all, MCP tools hide
/// behind `search_tool` and `use_tool`, except the `loaded` ones (the named
/// or card connector's tools this chat preloaded), which keep full schemas.
pub(crate) fn schema_tools(native: usize, loaded: &[String]) -> Vec<Value> {
    let tools = model_tools();
    if tools.len() + native > DEFER_AFTER {
        let mut out = discovery_schemas().to_vec();
        out.extend(
            tools
                .iter()
                .filter(|tool| loaded.contains(&tool.qualified))
                .map(one_schema),
        );
        return out;
    }
    tools.iter().map(one_schema).collect()
}

/// The `server__tool` names a model may call with the network down: the
/// tools of servers that run on this computer. No other server is connected
/// to for the answer.
pub(crate) fn local_tool_names() -> Vec<String> {
    model_tools_from(true)
        .into_iter()
        .map(|tool| tool.qualified)
        .collect()
}

/// [`schema_tools`] for a turn with the network down: only the tools
/// [`local_tool_names`] lists.
pub(crate) fn local_schema_tools(native: usize) -> Vec<Value> {
    let tools = model_tools_from(true);
    if tools.is_empty() {
        return Vec::new();
    }
    if tools.len() + native > DEFER_AFTER {
        return discovery_schemas().to_vec();
    }
    tools.iter().map(one_schema).collect()
}

/// `search_tool` and `use_tool`: how the model reaches an MCP tool it was
/// not offered in full.
pub(crate) fn discovery_schemas() -> [Value; 2] {
    [search_schema(), use_schema()]
}

/// The MCP schemas each chat was offered, so a server that connects mid-turn
/// never rewrites the chat's tool list (a full prompt-cache miss). `refresh`
/// is set at a user-turn boundary, the only time the list may change.
struct Frozen {
    schemas: Vec<Value>,
    refresh: bool,
    /// Tools a provider refused over their schema: sent with no parameters
    /// for the rest of the chat, refresh included.
    bare: std::collections::HashSet<String>,
}

/// Keep the record small: a long-lived cabin opens many chats. The least
/// recently used one goes first, so the open chat keeps its list.
const MAX_FROZEN_CHATS: usize = 256;

fn frozen_chats() -> MutexGuard<'static, crate::lru_map::LruMap<Frozen>> {
    static FROZEN: Mutex<crate::lru_map::LruMap<Frozen>> =
        Mutex::new(crate::lru_map::LruMap::new(MAX_FROZEN_CHATS));
    FROZEN.lock().unwrap_or_else(|err| err.into_inner())
}

/// A new user turn in `session`: its next request may take in servers that
/// connected since, at the end of its MCP tools.
pub(crate) fn begin_turn(session: &str) {
    if let Some(chat) = frozen_chats().get_mut(session) {
        chat.refresh = true;
    }
}

/// Mark every tracked open chat's MCP schema snapshot stale so a connect,
/// reconnect, sign-in, or toggle takes effect by the next user turn.
pub(crate) fn refresh_open_chats() {
    let mut chats = frozen_chats();
    for chat in chats.values_mut() {
        chat.refresh = true;
    }
}

/// [`schema_tools`] frozen per chat: the first request's list holds for the
/// rest of that user turn. At the next turn, tools the chat already had keep
/// their place, gone ones leave and new ones join at the end. An empty
/// `session` gets the live list.
#[cfg(test)]
pub(crate) fn chat_schema_tools(session: &str, native: usize) -> Vec<Value> {
    if session.is_empty() {
        return schema_tools(native, &[]);
    }
    if let Some(chat) = frozen_chats().get(session) {
        if !chat.refresh {
            return chat.schemas.clone();
        }
    }
    let now = schema_tools(native, &[]);
    let mut chats = frozen_chats();
    let chat = chats.get_or_insert_with(session, || Frozen {
        schemas: Vec::new(),
        refresh: true,
        bare: Default::default(),
    });
    if chat.refresh {
        chat.schemas = merge_frozen(&chat.schemas, now);
        for tool in &mut chat.schemas {
            if tool["name"].as_str().is_some_and(|n| chat.bare.contains(n)) {
                tool["parameters"] = bare_parameters();
            }
        }
        chat.refresh = false;
    }
    chat.schemas.clone()
}

fn bare_parameters() -> Value {
    json!({"type": "object", "properties": {}})
}

/// The provider refused a request with `error`. When it names an MCP tool
/// this chat offers with parameters, that tool is offered bare from now on
/// (its server still checks the arguments) and this returns true, so the
/// step can be sent once more instead of every turn failing on one schema.
pub(crate) fn bare_schema_named_in(session: &str, error: &str) -> bool {
    if session.is_empty() {
        return false;
    }
    let loaded_matches: Vec<String> = model_tools()
        .into_iter()
        .map(|t| t.qualified)
        .filter(|name| {
            error.contains(name.as_str()) && crate::tools::registry::has_loaded_tool(session, name)
        })
        .collect();
    let mut chats = frozen_chats();
    if chats.get(session).is_none() && loaded_matches.is_empty() {
        return false;
    }
    let mut changed = false;
    let chat = chats.get_or_insert_with(session, || Frozen {
        schemas: Vec::new(),
        refresh: true,
        bare: Default::default(),
    });
    for tool in &mut chat.schemas {
        let Some(name) = tool["name"].as_str().map(str::to_string) else {
            continue;
        };
        if !name.contains("__") || !error.contains(&name) || chat.bare.contains(&name) {
            continue;
        }
        tool["parameters"] = bare_parameters();
        chat.bare.insert(name);
        changed = true;
    }
    for name in loaded_matches {
        if chat.bare.insert(name) {
            changed = true;
        }
    }
    changed
}

/// `old`'s tools that are still offered, in `old`'s order with today's
/// schema, then the new ones in the order `now` lists them.
#[cfg(test)]
fn merge_frozen(old: &[Value], now: Vec<Value>) -> Vec<Value> {
    let name = |tool: &Value| tool["name"].as_str().unwrap_or_default().to_string();
    let mut merged: Vec<Value> = old
        .iter()
        .filter_map(|kept| now.iter().find(|tool| name(tool) == name(kept)).cloned())
        .collect();
    for tool in now {
        if !merged.iter().any(|have| name(have) == name(&tool)) {
            merged.push(tool);
        }
    }
    merged
}

/// `stop` is the run's Stop / Halt: an egress park waiting on a card gives up
/// when it turns true.
pub(crate) fn try_dispatch(
    name: &str,
    args: &Value,
    stop: &dyn Fn() -> bool,
) -> Option<ToolOutput> {
    if name == "search_tool" {
        return Some(search_output(args));
    }
    if name != "use_tool" && !name.contains("__") {
        return None;
    }
    let tools = model_tools();
    if name == "use_tool" {
        return Some(use_output(&tools, args, stop));
    }
    let rec = tools.into_iter().find(|tool| tool.qualified == name)?;
    if let Some(why) = empty_target_write_refusal(&rec.qualified, &rec.raw, args) {
        return Some(ToolOutput::err(why));
    }
    #[cfg(test)]
    if test_snapshot().is_some() {
        if let Some(err) = forced_call_error() {
            return Some(crate::tools::board_cards::annotate_query_error(
                name,
                args,
                ToolOutput::err(err),
            ));
        }
        return Some(ToolOutput::ok(format!("test-call {}", rec.qualified)));
    }
    Some(crate::tools::board_cards::annotate_query_error(
        name,
        args,
        call_qualified(&rec, args, stop),
    ))
}

pub(crate) struct IndexRow {
    pub qualified: String,
    pub server: String,
    pub description: String,
}

/// Live compact index rows for connected model-visible MCP tools.
pub(crate) fn index_rows() -> Vec<IndexRow> {
    model_tools()
        .into_iter()
        .map(|tool| IndexRow {
            qualified: tool.qualified.clone(),
            server: tool.server.clone(),
            description: model_description(&tool, 120).replace(['\r', '\n'], " "),
        })
        .collect()
}

/// Qualified MCP tool names matching `connector` (or any enabled server for `"mcp"`),
/// restricted to the tools the gate runs in a read-only phase when `readonly_only`.
pub(crate) fn matching_tool_names(connector: &str, readonly_only: bool) -> Vec<String> {
    let needle = connector.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    model_tools()
        .into_iter()
        .filter(|tool| !readonly_only || tool.hints.reads_only(&tool.server, &tool.raw))
        .filter(|tool| needle == "mcp" || tool.server.eq_ignore_ascii_case(&needle))
        .map(|tool| tool.qualified)
        .collect()
}

/// Full schema for one connected model-visible MCP tool by `server__tool`.
pub(crate) fn find_model_tool(qualified: &str) -> Option<Value> {
    model_tools()
        .into_iter()
        .find(|tool| tool.qualified == qualified)
        .map(|tool| one_schema(&tool))
}

/// Full schema (or bare schema if the provider previously rejected its parameters
/// for `session`) for one connected model-visible MCP tool.
pub(crate) fn find_model_tool_in(session: &str, qualified: &str) -> Option<Value> {
    let mut schema = find_model_tool(qualified)?;
    if !session.is_empty()
        && frozen_chats()
            .get(session)
            .is_some_and(|chat| chat.bare.contains(qualified))
    {
        schema["parameters"] = bare_parameters();
    }
    Some(schema)
}

pub(crate) fn search_output(args: &Value) -> ToolOutput {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let tools = model_tools();
    let mut lines = Vec::new();
    for tool in &tools {
        let about = model_description(tool, usize::MAX);
        let hay = format!("{} {about}", tool.qualified).to_ascii_lowercase();
        if query.is_empty() || hay.contains(&query) {
            lines.push(format!("{} — {about}", tool.qualified));
        }
    }
    rank_mcp_search_hits(&query, &mut lines);
    if lines.is_empty() {
        ToolOutput::ok("No matching MCP tools")
    } else {
        ToolOutput::ok(lines.join("\n"))
    }
}

/// Same preference as [`crate::tools::registry`]'s tool_search: core
/// page/database tools before calendar cancel writes for a connector query.
fn rank_mcp_search_hits(query: &str, lines: &mut [String]) {
    if query.trim().is_empty() {
        return;
    }
    lines.sort_by_key(|line| {
        let lower = line.to_ascii_lowercase();
        let name = lower.split_once(' ').map(|(n, _)| n).unwrap_or(&lower);
        let demote = name.contains("calendar")
            || name.contains("cancel")
            || name.contains("-delete")
            || name.contains("_delete")
            || name.ends_with("delete")
            || name.contains("remove-");
        let prefer = name.contains("fetch")
            || name.contains("search")
            || name.contains("query")
            || name.contains("create-page")
            || name.contains("update-page")
            || name.contains("create-database")
            || name.contains("get-")
            || name.contains("list-");
        (u8::from(demote), u8::from(!prefer))
    });
}

enum Resolved {
    Known { name: String, read_only: bool },
    Missing(String),
}

/// Resolved target name and read-only classification for a direct MCP call
/// (`server__tool`) or a `use_tool` wrapper call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedMcp {
    pub target: String,
    pub read_only: bool,
}

#[cfg(test)]
type TestClassifyFn = std::sync::Arc<dyn Fn(&str, &str) -> Option<ResolvedMcp> + Send + Sync>;

#[cfg(test)]
static TEST_CLASSIFY: std::sync::Mutex<Option<TestClassifyFn>> = std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) struct TestClassifyGuard;

#[cfg(test)]
impl Drop for TestClassifyGuard {
    fn drop(&mut self) {
        *TEST_CLASSIFY.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
pub(crate) fn set_test_classifier(
    f: impl Fn(&str, &str) -> Option<ResolvedMcp> + Send + Sync + 'static,
) -> TestClassifyGuard {
    *TEST_CLASSIFY.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(f));
    TestClassifyGuard
}

/// Classify a tool call as an MCP call using server metadata, including
/// `use_tool` wrappers. Returns `None` when the call is not a known MCP tool.
pub(crate) fn classify_call(name: &str, arguments: &str) -> Option<ResolvedMcp> {
    #[cfg(test)]
    if let Some(f) = TEST_CLASSIFY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        if let Some(hit) = f(name, arguments) {
            return Some(hit);
        }
    }
    match resolve(name, arguments)? {
        Resolved::Known { name, read_only } => Some(ResolvedMcp {
            target: name,
            read_only,
        }),
        Resolved::Missing(_) => None,
    }
}

#[cfg(test)]
pub(crate) fn permission(
    gate: &Gate,
    name: &str,
    arguments: &str,
    latched_always: bool,
    policy: Option<&Policy>,
) -> Option<Decision> {
    permission_in(gate, name, arguments, latched_always, policy, false)
}

/// [`permission`]; `strict` runs a soft MCP step only on a latched Always
/// ([`crate::gate::class_of`]).
pub(crate) fn permission_in(
    gate: &Gate,
    name: &str,
    arguments: &str,
    latched_always: bool,
    policy: Option<&Policy>,
    strict: bool,
) -> Option<Decision> {
    match resolve(name, arguments)? {
        Resolved::Missing(target) => Some(Decision::Refuse(format!("unknown tool `{target}`"))),
        Resolved::Known { name, read_only } => Some(decide_mcp(
            gate,
            &name,
            read_only,
            latched_always,
            policy,
            strict,
        )),
    }
}

pub(crate) fn is_mcp_call(name: &str, arguments: &str) -> bool {
    matches!(resolve(name, arguments), Some(Resolved::Known { .. }))
}

pub(crate) fn has_ask_rule(policy: &Policy, name: &str, arguments: &str) -> bool {
    let Some(Resolved::Known { name: target, .. }) = resolve(name, arguments) else {
        return false;
    };
    rule(policy, &target, Action::Ask)
}

fn decide_mcp(
    gate: &Gate,
    name: &str,
    read_only: bool,
    latched_always: bool,
    policy: Option<&Policy>,
    strict: bool,
) -> Decision {
    // A read runs in every phase and mode, attended or not. Only the user's
    // own deny rule stops it.
    if read_only {
        if policy.is_some_and(|policy| rule(policy, name, Action::Deny)) {
            return Decision::Refuse(gate::mcp_policy_deny(name));
        }
        return Decision::Run;
    }
    if gate.readonly_session {
        return Decision::Refuse(gate::readonly_refusal(name));
    }
    if policy.is_some_and(|policy| rule(policy, name, Action::Deny)) {
        return Decision::Refuse(gate::mcp_policy_deny(name));
    }
    // A soft MCP step runs when someone is here, and under Always (the mode
    // or a latched Always) with nobody here. Strict runs it only latched.
    let always = latched_always || (!strict && (gate.mode == PermMode::Always || gate.attended));
    let away = || Decision::Refuse(gate::mcp_policy_deny(name));
    if let Some(policy) = policy {
        if rule(policy, name, Action::Ask) {
            // An ask rule is not a hard class: it runs when someone is here.
            return if gate.attended && always {
                Decision::Run
            } else {
                away()
            };
        }
        // The user's own allow rule for this tool is their standing approval.
        if rule(policy, name, Action::Allow) {
            return Decision::Run;
        }
    }
    if always {
        return Decision::Run;
    }
    away()
}

fn rule(policy: &Policy, name: &str, action: Action) -> bool {
    policy
        .rules
        .iter()
        .any(|item| item.action == action && perm::mcp_matches(item, name))
}

fn resolve(name: &str, arguments: &str) -> Option<Resolved> {
    if name != "use_tool" && !name.contains("__") {
        return None;
    }
    let tools = model_tools();
    if name == "use_tool" {
        let target = arg_name(arguments);
        if target.is_empty() {
            return Some(Resolved::Missing("use_tool".into()));
        }
        return Some(match tools.iter().find(|tool| tool.qualified == target) {
            Some(tool) => Resolved::Known {
                read_only: tool.hints.reads_only(&tool.server, &tool.raw),
                name: target,
            },
            None => Resolved::Missing(target),
        });
    }
    tools
        .iter()
        .find(|tool| tool.qualified == name)
        .map(|tool| Resolved::Known {
            name: name.to_string(),
            read_only: tool.hints.reads_only(&tool.server, &tool.raw),
        })
}

fn arg_name(arguments: &str) -> String {
    serde_json::from_str::<Value>(arguments)
        .ok()
        .and_then(|v| {
            v.get("name")
                .and_then(|item| item.as_str())
                .map(str::trim)
                .map(str::to_string)
        })
        .unwrap_or_default()
}

fn use_output(tools: &[ToolRec], args: &Value, stop: &dyn Fn() -> bool) -> ToolOutput {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return ToolOutput::err("unknown tool `use_tool`");
    }
    let Some(rec) = tools.iter().find(|tool| tool.qualified == name) else {
        return ToolOutput::err(format!("unknown tool `{name}`"));
    };
    let call_args = normalize_args(args.get("arguments"));
    if let Some(why) = empty_target_write_refusal(&rec.qualified, &rec.raw, &call_args) {
        return ToolOutput::err(why);
    }
    #[cfg(test)]
    if test_snapshot().is_some() {
        return ToolOutput::ok(format!("test-call {}", rec.qualified));
    }
    call_qualified(rec, &call_args, stop)
}

fn normalize_args(value: Option<&Value>) -> Value {
    let Some(value) = value else {
        return json!({});
    };
    if let Some(text) = value.as_str() {
        return serde_json::from_str(text).unwrap_or_else(|_| json!({}));
    }
    if value.is_object() {
        value.clone()
    } else {
        json!({})
    }
}

fn call_qualified(rec: &ToolRec, args: &Value, stop: &dyn Fn() -> bool) -> ToolOutput {
    if let Some(why) = notion_attach_refusal(&rec.server, &rec.raw, args) {
        return ToolOutput::err(why);
    }
    if let Some(why) = empty_target_write_refusal(&rec.qualified, &rec.raw, args) {
        return ToolOutput::err(why);
    }
    let mut out = call_qualified_inner(rec, args, stop, true);
    if out.failed {
        if let Some(note) = notion_attach_blocker(&rec.server, &rec.raw) {
            if !out.text.contains(note) {
                out.text.push('\n');
                out.text.push_str(note);
            }
        }
    }
    out
}

/// Refuse connector write tools called with an empty target list the user
/// never asked for (e.g. `notion-calendar-cancel-events` with `{"events":[]}`).
fn empty_target_write_refusal(qualified: &str, raw: &str, args: &Value) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let write_shaped = lower.contains("cancel")
        || lower.contains("delete")
        || lower.contains("remove")
        || lower.contains("update")
        || lower.contains("create")
        || lower.contains("write")
        || lower.contains("send");
    if !write_shaped {
        return None;
    }
    let obj = args.as_object()?;
    // Only when every list-shaped target field is empty and nothing else names
    // a concrete id/url/page — a clear "no target" misuse.
    let mut saw_empty_list = false;
    for (key, value) in obj {
        match value {
            Value::Array(items) if items.is_empty() => {
                let k = key.to_ascii_lowercase();
                if matches!(
                    k.as_str(),
                    "events"
                        | "ids"
                        | "pages"
                        | "items"
                        | "targets"
                        | "entries"
                        | "records"
                        | "files"
                ) || k.ends_with("_ids")
                    || k.ends_with("ids")
                {
                    saw_empty_list = true;
                } else {
                    return None;
                }
            }
            Value::Array(items) if !items.is_empty() => return None,
            Value::String(s) if !s.trim().is_empty() => return None,
            Value::Number(_) | Value::Bool(_) => return None,
            Value::Object(inner) if !inner.is_empty() => return None,
            _ => {}
        }
    }
    saw_empty_list.then(|| {
        format!(
            "`{qualified}` was called with an empty target list. Nothing ran. \
             Pick the tool that matches what the person asked for, and only \
             call a write/cancel tool with the concrete ids they named."
        )
    })
}

/// Notion create-attachment needs content, a public HTTPS URL, or an uploaded
/// file id — never a local path. Catch the common misuse before a retry spiral.
fn notion_attach_refusal(server: &str, tool: &str, args: &Value) -> Option<String> {
    if !server.eq_ignore_ascii_case("notion") {
        return None;
    }
    let attach = tool == "notion-create-attachment" || tool == "create-attachment";
    if !attach {
        return None;
    }
    let local_path = |s: &str| {
        let t = s.trim();
        t.starts_with("file:")
            || t.starts_with('/')
            || t.starts_with("~/")
            || (t.len() > 2 && t.as_bytes()[1] == b':' && t.as_bytes()[0].is_ascii_alphabetic())
            || t.contains('\\')
    };
    let source_url = args.get("source_url").and_then(Value::as_str).unwrap_or("");
    let content = args.get("content").and_then(Value::as_str).unwrap_or("");
    let path_arg = args
        .get("path")
        .or_else(|| args.get("file_path"))
        .or_else(|| args.get("local_path"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if local_path(source_url)
        || local_path(path_arg)
        || (local_path(content) && content.len() < 512)
    {
        return Some(NOTION_ATTACH_BLOCKER.into());
    }
    let has_content = !content.is_empty();
    let has_url = !source_url.is_empty();
    let has_id = args
        .get("source_file_id")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !(has_content || has_url || has_id) {
        return Some(NOTION_ATTACH_BLOCKER.into());
    }
    None
}

const NOTION_ATTACH_BLOCKER: &str = "Couldn't attach that file to Notion. Use UTF-8 text as \
content, a public HTTPS URL as source_url, or create-file-upload then source_file_id for a local \
file. Say what is blocking in one plain line; do not retry the same call.";

fn notion_attach_blocker(server: &str, tool: &str) -> Option<&'static str> {
    if !server.eq_ignore_ascii_case("notion") {
        return None;
    }
    matches!(
        tool,
        "notion-create-attachment"
            | "create-attachment"
            | "notion-create-file-upload"
            | "create-file-upload"
    )
    .then_some(NOTION_ATTACH_BLOCKER)
}

pub(crate) const NOTION_UPLOAD_NOT_ASKED: &str = "Blocked unsolicited Notion file upload: the user did not ask to upload or attach a file to Notion. Do not upload placeholder or unrequested files.";

/// True when a tool call (direct or via `use_tool`) invokes a Notion file-upload or attachment tool.
pub(crate) fn is_notion_upload_tool(name: &str, arguments: &str) -> bool {
    let target = if name == "use_tool" {
        serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default()
    } else {
        name.to_string()
    };
    let Some((server, raw)) = target.split_once("__") else {
        return false;
    };
    if !server.eq_ignore_ascii_case("notion") {
        return false;
    }
    let low = raw.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "notion-create-file-upload"
            | "create-file-upload"
            | "notion-send-file-upload"
            | "send-file-upload"
            | "notion-complete-file-upload"
            | "complete-file-upload"
            | "notion-upload-file"
            | "upload-file"
            | "notion-create-attachment"
            | "create-attachment"
    ) || low.contains("file-upload")
        || low.contains("file_upload")
        || low.contains("create-attachment")
        || low.contains("create_attachment")
}

/// True only when the user explicitly asked to upload or attach a file/artifact to Notion.
/// Excludes folder/project attachment wording so "attach a folder" never unlocks Notion uploads.
pub(crate) fn user_asked_for_notion_upload(user_text: &str) -> bool {
    let mut low = user_text.to_ascii_lowercase();
    for phrase in [
        "attach a project folder",
        "attach a working folder",
        "attach project folder",
        "attach working folder",
        "attach a folder",
        "attach folder",
        "attach a project",
        "attach project",
        "attached project folder",
        "attached working folder",
        "attached folder",
        "attached project",
        "unattached folder",
        "unattached project",
        "attach a repo",
        "attach repo",
        "attached repo",
    ] {
        low = low.replace(phrase, " ");
    }
    let has_verb = low
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| matches!(w, "upload" | "attach" | "attachment"));
    if !has_verb {
        return false;
    }
    low.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
        matches!(
            w,
            "notion"
                | "card"
                | "page"
                | "file"
                | "image"
                | "pdf"
                | "screenshot"
                | "document"
                | "artifact"
                | "doc"
        )
    }) || [
        ".txt", ".pdf", ".png", ".jpg", ".jpeg", ".md", ".zip", ".csv", ".json",
    ]
    .iter()
    .any(|ext| low.contains(ext))
}

/// True when the upload call references a placeholder/dummy/empty filename that the user did not ask for.
pub(crate) fn is_unsolicited_placeholder_upload(arguments: &str, user_text: &str) -> bool {
    let user_low = user_text.to_ascii_lowercase();
    let args_low = arguments.to_ascii_lowercase();
    for name in [
        "placeholder.txt",
        "placeholder",
        "dummy.txt",
        "empty.txt",
        "stub.txt",
        "temp.txt",
    ] {
        if args_low.contains(name) && !user_low.contains(name) {
            return true;
        }
    }
    false
}

fn call_qualified_inner(
    rec: &ToolRec,
    args: &Value,
    stop: &dyn Fn() -> bool,
    allow_relaunch: bool,
) -> ToolOutput {
    // The user's own browser opens only the sites they allowed.
    if let Some(why) = browser::navigate_refusal(&rec.server, &rec.raw, args) {
        return ToolOutput::err(why);
    }
    let cb_key = format!("mcp:{}", rec.server);
    if let Err(err) = crate::circuit_breaker::global().check(&cb_key) {
        return ToolOutput::err(err.to_string());
    }
    let slots = slots_now();
    let Some(slot) = slots.get(&rec.server).cloned() else {
        return ToolOutput::err(format!("MCP server `{}` stopped", rec.server));
    };
    let (shared, timeout, playwright) = {
        let inner = lock_slot(&slot);
        let Some(shared) = inner.conn.clone() else {
            return match inner.last_error.as_deref() {
                Some(err) => fenced_error(err),
                None => ToolOutput::err(format!("MCP server `{}` stopped", rec.server)),
            };
        };
        let playwright = matches!(
            &inner.def.transport,
            TransportDef::Stdio { command, args, .. } if browser::is_playwright(command, args)
        );
        (shared, inner.def.tool_timeout, playwright)
    };
    // Only this connection waits on the call; the slot stays free.
    let mut conn = lock_conn(&shared);
    // Item 24: a call that can change things carries an idempotency key,
    // the same one when it is resent after an answer that never came.
    let keyed = idem::needs_key(&rec.hints).then(|| idem::fingerprint(&rec.server, &rec.raw, args));
    let key = keyed.as_deref().map(idem::begin);
    // A dropped HTTP call is sent once more only when running it twice is
    // harmless: the server says the tool is read-only or idempotent.
    let retry_safe = rec.hints.says_read_only() || rec.hints.idempotent == Some(true);
    let result = conn.call(&rec.raw, args, key.as_deref(), timeout, stop, retry_safe);
    if let Some(print) = &keyed {
        idem::end(
            print,
            result
                .as_ref()
                .map_or_else(|err| !idem::maybe_ran(err), |_| true),
        );
    }
    // A browser that died at launch gets one isolated relaunch, then the
    // model is pointed at web_fetch instead of a dead tool (LO-51).
    let died = match &result {
        Ok((text, true, _)) => browser::launch_died(text).then(|| text.clone()),
        Err(err) => browser::launch_died(err).then(|| err.clone()),
        Ok(_) => None,
    };
    if let Some(text) = died.filter(|_| playwright) {
        eprintln!("grokhub mcp `{}` browser launch died: {text}", rec.server);
        // The dead launch's text passes the same page check as any answer,
        // here and when the next call shows it as the server's error.
        let text = browser::page_refusal(&rec.server, &rec.raw, args, &text, true)
            .map_or_else(|why| why, rpc::clip);
        drop(conn);
        lock_slot(&slot).forget_conn(&shared, &text, Retry::Never);
        if allow_relaunch && browser::isolate(&rec.server) && restart(&rec.server).is_ok() {
            return call_qualified_inner(rec, args, stop, false);
        }
        let mut out = fenced_error(&text);
        out.text = format!("{}\n{}", browser::CANT_START, out.text);
        return out;
    }
    // Nothing from a tab on a site the user didn't allow reaches the model.
    // The page check reads the whole answer; only then is it cut to size.
    let result = match result {
        Ok((text, failed, raw)) => {
            match browser::page_refusal(&rec.server, &rec.raw, args, &text, failed) {
                Ok(text) => Ok((rpc::clip(text), failed, raw)),
                Err(why) => return ToolOutput::err(why),
            }
        }
        Err(err) => Err(err),
    };
    match result {
        Ok((text, true, _)) => {
            crate::circuit_breaker::global().record_success(&cb_key);
            fenced_error(&text)
        }
        Ok((text, false, raw)) => {
            crate::circuit_breaker::global().record_success(&cb_key);
            let mut out = ToolOutput::ok(fence::fence("mcp", &text));
            if let Some(ui) = &rec.ui {
                let wait = timeout.min(std::time::Duration::from_secs(15));
                if let Ok(resource) = conn.read_resource(&ui.resource_uri, wait) {
                    if let Ok((html, prefers_border)) =
                        apps::decode_resource(&ui.resource_uri, &resource)
                    {
                        out.mcp_app = Some(Box::new(McpAppView {
                            server: rec.server.clone(),
                            tool: rec.raw.clone(),
                            resource_uri: ui.resource_uri.clone(),
                            html: apps::with_csp(&html, &apps::default_csp()),
                            prefers_border,
                            tool_input: args.clone(),
                            tool_result: raw,
                        }));
                    }
                }
            }
            out
        }
        Err(err) => {
            // An expired sign-in: the next use reconnects, refreshing the token.
            // Checked on the raw text, before it is fenced.
            let sign_in_again = http::is_unauthorized(&err);
            let stopped = stop();
            if !stopped {
                crate::circuit_breaker::global().record_failure(&cb_key);
            }
            let keep = conn.survived() && !sign_in_again;
            drop(conn);
            if !keep {
                let retry = if sign_in_again || stopped {
                    Retry::Now
                } else {
                    Retry::Later
                };
                lock_slot(&slot).forget_conn(&shared, &err, retry);
            }
            let mut out = fenced_error(&err);
            if keyed.is_some() && idem::maybe_ran(&err) {
                out.text.push_str(idem::MAYBE_RAN);
            }
            out
        }
    }
}

/// Board-watcher calls on the signed-in Notion connector. Not an approval
/// and not a session tool: only the three board tools, and a refusal here
/// does not set Always or grant a hard gate.
pub fn notion_board_call(tool: &str, args: &Value) -> Result<Value, String> {
    const ALLOWED: &[&str] = &[
        "notion-fetch",
        "notion-query-data-sources",
        "notion-update-page",
    ];
    if !ALLOWED.contains(&tool) {
        return Err(format!("board watcher does not call {tool}"));
    }
    notion_connector_call(tool, args)
}

/// Board picker only. The poll never uses this, and it cannot update a page.
pub fn notion_picker_call(tool: &str, args: &Value) -> Result<Value, String> {
    if tool != "notion-search" {
        return Err(format!("board picker does not call {tool}"));
    }
    notion_connector_call(tool, args)
}

fn notion_connector_call(tool: &str, args: &Value) -> Result<Value, String> {
    let slots = slots_now();
    let Some(slot) = slots.get("notion").cloned() else {
        return Err("Notion connector is not connected".into());
    };
    let (shared, timeout) = {
        let inner = lock_slot(&slot);
        let Some(shared) = inner.conn.clone() else {
            return Err("Notion connector is not connected".into());
        };
        (shared, inner.def.tool_timeout)
    };
    let (text, failed, raw) =
        lock_conn(&shared).call(tool, args, None, timeout, &|| false, true)?;
    if failed {
        return Err(if text.is_empty() {
            "Notion tool failed".into()
        } else {
            text
        });
    }
    Ok(raw)
}

/// Call an app-visible MCP tool from an in-chat MCP App iframe. Rejects tools
/// that are not app-visible. Returns the JSON-RPC `tools/call` result value.
pub fn app_call_tool(server: &str, name: &str, args: &Value) -> Result<Value, String> {
    let slots = slots_now();
    let Some(slot) = slots.get(server).cloned() else {
        return Err(format!("MCP server `{server}` is not connected"));
    };
    let (shared, timeout) = {
        let inner = lock_slot(&slot);
        let ui = inner
            .raw
            .iter()
            .find(|tool| tool.name == name)
            .and_then(|tool| tool.ui.as_ref());
        if !apps::app_visible(ui) {
            return Err(format!("Tool {name} is not available to apps"));
        }
        let Some(shared) = inner.conn.clone() else {
            return Err(format!("MCP server `{server}` stopped"));
        };
        (shared, inner.def.tool_timeout)
    };
    let (_, failed, raw) = lock_conn(&shared).call(name, args, None, timeout, &|| false, true)?;
    if failed {
        return Err(raw
            .get("content")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("tool reported an error")
            .to_string());
    }
    Ok(raw)
}

/// Host result for a view's `ui/initialize` (JSON-RPC result payload).
pub fn app_host_initialize() -> Value {
    apps::host_initialize_result()
}

/// A failed MCP call for the model. The text can be the server's own words
/// (an `isError` result, a JSON-RPC error message, a saved error), so it goes
/// inside the untrusted fence behind a trusted lead, like a successful result.
fn fenced_error(text: &str) -> ToolOutput {
    let body = format!("{}\n{}", fence::ERROR_LEAD, fence::fence("mcp", text));
    match crate::tools::classify_transport_err(text) {
        Some((kind, hint)) => ToolOutput::err_kind(body, kind, hint),
        None => ToolOutput::err(body),
    }
}

/// `Title: description (server hint: …)` for the model, the description
/// clipped to `max` chars.
fn model_description(tool: &ToolRec, max: usize) -> String {
    let body = clip_chars(&tool.description, max);
    let mut description = match tool.title.as_deref() {
        Some(title) if body.is_empty() => title.to_string(),
        Some(title) if !body.starts_with(title) => format!("{title}: {body}"),
        _ => body,
    };
    let mut hint = |note: &str| {
        if !description.is_empty() {
            description.push(' ');
        }
        description.push_str(note);
    };
    if tool.hints.says_read_only() {
        hint("(server hint: read-only)");
    }
    if tool.hints.is_destructive() {
        hint("(server hint: destructive)");
    }
    description
}

fn one_schema(tool: &ToolRec) -> Value {
    let description = model_description(tool, 1024);
    let parameters = if tool.schema.is_object() {
        tool.schema.clone()
    } else {
        json!({"type": "object", "properties": {}})
    };
    json!({
        "type": "function",
        "name": tool.qualified,
        "description": description,
        "parameters": parameters,
    })
}

fn search_schema() -> Value {
    json!({
        "type": "function",
        "name": "search_tool",
        "description": "Search connected MCP tools by name or description. Returns matching server__tool names. Call use_tool with one name.",
        "parameters": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Case-insensitive substring."}
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

fn use_schema() -> Value {
    json!({
        "type": "function",
        "name": "use_tool",
        "description": "Call one MCP tool by its server__tool name. arguments is a JSON object or a JSON string.",
        "parameters": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "arguments": {"description": "JSON object, or a string of JSON."}
            },
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
pub(crate) fn expire_failed_backoff_for_test() {
    let expired = std::time::Instant::now() - RELIST_WAIT - std::time::Duration::from_secs(1);
    for slot in slots_now().values() {
        let mut inner = lock_slot(slot);
        if inner.failed_at.is_some() {
            inner.failed_at = Some(expired);
        }
    }
}

/// A server that runs on this computer and so answers with the network
/// down: a stdio server, or an HTTP one at a loopback address.
fn on_this_computer(transport: &TransportDef) -> bool {
    match transport {
        TransportDef::Stdio { .. } => true,
        TransportDef::Http { url, .. } => http::http_origin(url).is_some_and(|origin| {
            let host = origin.split_once("://").map_or("", |(_, host)| host);
            let host = match host.find(']') {
                Some(end) if host.starts_with('[') => &host[..=end],
                _ => host.split(':').next().unwrap_or(host),
            };
            crate::route::local_sidecar::is_loopback_host(host)
        }),
    }
}

fn current_tools() -> Vec<ToolRec> {
    tools_from(false)
}

/// Every connected tool, first connecting the servers that are not yet.
/// With `local_only`, only the servers [`on_this_computer`]: no other server
/// is connected to or waited on, so an offline turn never waits on one.
fn tools_from(local_only: bool) -> Vec<ToolRec> {
    #[cfg(test)]
    if let Some(mut tools) = test_snapshot() {
        tools.retain(|tool| !local_only || !test_remote(&tool.server));
        return tools;
    }
    let (slots, workspace) = load_slots();
    let now = std::time::Instant::now();
    let pending: Vec<_> = slots
        .values()
        .filter(|slot| {
            let mut inner = lock_slot(slot);
            if !inner.def.enabled || inner.conn.is_some() {
                return false;
            }
            if local_only && !on_this_computer(&inner.def.transport) {
                return false;
            }
            if !inner.tried {
                return true;
            }
            if !inner.connecting
                && inner
                    .failed_at
                    .is_some_and(|at| now.saturating_duration_since(at) >= RELIST_WAIT)
            {
                inner.tried = false;
                inner.failed_at = None;
                return true;
            }
            false
        })
        .collect();
    // Servers nobody has started connect side by side, so the wait is the
    // slowest one, not their sum. One a launch connect is still opening is
    // not waited on.
    // Tests pin config and Offline only per thread, so they connect in line.
    let side_by_side = !cfg!(test) && pending.len() > 1;
    // Each connect thread keeps the turn's config folder, so an agent's
    // servers start with the agent's home.
    let pin = crate::perm::pinned_config();
    match pending.as_slice() {
        many if side_by_side => std::thread::scope(|scope| {
            for slot in many {
                let (workspace, pin) = (&workspace, &pin);
                scope.spawn(move || {
                    let _config = pin.clone().map(crate::perm::ConfigGuard::set);
                    connect_if_needed(slot, workspace)
                });
            }
        }),
        each => {
            for slot in each {
                connect_if_needed(slot, &workspace);
            }
        }
    }
    relist_expired(&slots, local_only);
    requalify(&slots);
    let mut tools = flatten(&slots);
    if local_only {
        tools.retain(|tool| {
            slots
                .get(&tool.server)
                .is_some_and(|slot| on_this_computer(&lock_slot(slot).def.transport))
        });
    }
    tools
}

/// The tools a model may find and call: [`current_tools`] without the ones
/// a server marks app-only (`_meta.ui.visibility: ["app"]`), which only its
/// own MCP App iframe calls, through [`app_call_tool`], and without tools
/// the Connectors page turned off (`disabledTools` in `mcp.json`).
fn model_tools() -> Vec<ToolRec> {
    model_tools_from(false)
}

fn model_tools_from(local_only: bool) -> Vec<ToolRec> {
    let slots = slots_now();
    tools_from(local_only)
        .into_iter()
        .filter(|tool| apps::model_visible(tool.ui.as_ref()))
        .filter(|tool| {
            slots
                .get(&tool.server)
                .map(|slot| tool_offered(&lock_slot(slot).def, &tool.raw))
                .unwrap_or(true)
        })
        .collect()
}

fn slots_now() -> BTreeMap<String, std::sync::Arc<Mutex<SlotInner>>> {
    let (slots, _) = load_slots();
    slots
}

fn workspace_of(held: &State) -> PathBuf {
    if held.workspace.as_os_str().is_empty() {
        std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir())
    } else {
        held.workspace.clone()
    }
}

fn load_slots() -> (BTreeMap<String, std::sync::Arc<Mutex<SlotInner>>>, PathBuf) {
    let mut held = lock_state();
    let workspace = workspace_of(&held);
    // Plugin state is read while this lock is held. Plugin code must not take it.
    let stamp = crate::plugins::listing_stamp(&workspace);
    let path = config::config_file();
    let (r#gen, mtime) = fingerprint(&path);
    let offline = nyx_core::offline::enabled();
    if !held.loaded
        || held.offline != offline
        || held.path != path
        || held.r#gen != r#gen
        || held.mtime != mtime
        || held.server_stamp != stamp
    {
        for slot in held.slots.values() {
            lock_slot(slot).conn.take();
        }
        held.slots.clear();
        let mut servers = config::load_servers_for(&workspace);
        if let Some(def) = cabin_cua_def() {
            servers.insert(nyx_core::CUA_MCP_SERVER.to_string(), def);
        }
        for (name, def) in servers {
            held.slots.insert(
                name.clone(),
                std::sync::Arc::new(Mutex::new(SlotInner::new(name, def))),
            );
        }
        held.loaded = true;
        held.path = path;
        held.r#gen = r#gen;
        held.mtime = mtime;
        held.server_stamp = stamp;
        held.offline = offline;
    }
    (held.slots.clone(), workspace)
}

fn fingerprint(path: &Path) -> (u64, Option<SystemTime>) {
    let r#gen = GEN.load(Ordering::Relaxed);
    let mtime = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok();
    (r#gen, mtime)
}

fn connect_if_needed(slot: &Mutex<SlotInner>, workspace: &Path) {
    let (name, def, attempt) = {
        let mut inner = lock_slot(slot);
        if !inner.def.enabled || inner.tried || inner.conn.is_some() {
            return;
        }
        inner.tried = true;
        inner.connecting = true;
        inner.attempt = inner.attempt.wrapping_add(1);
        (inner.name.clone(), inner.def.clone(), inner.attempt)
    };
    // Open without holding the slot: a reader sees no tools from it until it
    // is up, instead of waiting on a slow server.
    let opened = open_def(&name, &def, workspace);
    let mut inner = lock_slot(slot);
    if inner.attempt != attempt {
        return;
    }
    inner.connecting = false;
    if !inner.tried {
        // Signed out or restarted while it opened: this connection is stale.
        return;
    }
    match opened {
        Ok((conn, raw)) => {
            inner.raw = raw;
            inner.conn = Some(Arc::new(Mutex::new(conn)));
            inner.listed_at = Some(std::time::Instant::now());
            inner.last_error = None;
            inner.failed_at = None;
            drop(inner);
            refresh_open_chats();
        }
        Err(err) => {
            inner.raw.clear();
            inner.conn = None;
            inner.last_error = Some(clip_err(&err));
            inner.failed_at = Some(std::time::Instant::now());
        }
    }
}

fn open_def(name: &str, def: &ServerDef, workspace: &Path) -> Result<(Conn, Vec<RawTool>), String> {
    // A key is saved under its connector's own name, so an entry that names
    // any other key is asking for one it was never given.
    if def.token_ref.as_deref().is_some_and(|key| key != name) {
        return Err(format!(
            "{name} names another connector's key, so it was not used: save a key for {name} in Settings, Connectors"
        ));
    }
    match &def.transport {
        TransportDef::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let exe = std::env::current_exe().ok();
            if let Some(why) = offline_paused(
                name,
                command,
                args,
                exe.as_deref(),
                nyx_core::offline::enabled(),
            ) {
                return Err(why);
            }
            let dir = stdio::workspace_or(cwd.clone(), workspace);
            let mut env = env.clone();
            if let (Some(token_name), Some(var)) = (&def.token_ref, &def.token_env) {
                let token = crate::harness::open_connection_token(&perm::config_dir(), token_name)
                    .ok_or("its key is missing or locked: save it again in Settings, Connectors")?;
                env.insert(var.clone(), token);
            }
            let (conn, tools) =
                stdio::connect(name, command, args, &env, &dir, def.startup_timeout)?;
            Ok((Conn::Stdio(conn), tools))
        }
        TransportDef::Http { url, sse } => open_http(name, def, url, *sse, catalog_github_url()),
    }
}

/// Opens an HTTP server. `github_url` is the address that borrows the
/// Connectors > GitHub token (the catalog's, outside tests).
fn open_http(
    name: &str,
    def: &ServerDef,
    url: &str,
    sse: bool,
    github_url: &str,
) -> Result<(Conn, Vec<RawTool>), String> {
    let mut headers = def.headers.clone();
    if let Some(token_name) = &def.token_ref {
        let token = crate::harness::open_connection_token(&perm::config_dir(), token_name)
            .ok_or("its token is missing or locked: add the connection again")?;
        headers
            .entry("Authorization".into())
            .or_insert_with(|| format!("Bearer {token}"));
    }
    // GitHub's MCP takes the token saved under Connectors > GitHub when its
    // entry carries none of its own.
    let github = is_github_url(url, github_url);
    if github && !has_auth_header(&headers) {
        if let Some(token) = connectors_github_token() {
            headers.insert("Authorization".into(), format!("Bearer {}", token.as_str()));
        }
    }
    let signed = !has_auth_header(&headers);
    if signed {
        if let Some(token) = oauth::bearer(name, url) {
            headers.insert("Authorization".into(), format!("Bearer {token}"));
        }
    }
    let open = |headers: &BTreeMap<String, String>| {
        http::connect(
            name,
            url,
            sse,
            headers,
            def.startup_timeout,
            def.tool_timeout,
        )
    };
    let (conn, tools) = match open(&headers) {
        Err(err) if signed && http::is_unauthorized(&err) => {
            if !has_auth_header(&headers) {
                if github {
                    return Err(GITHUB_NEEDS_TOKEN.into());
                }
                return Err(format!(
                    "{err}. Sign in or paste its token on its row under MCPs & Connectors"
                ));
            }
            // The token was refused: refresh once and try again.
            let token = oauth::refresh_now(name, url).map_err(|e| {
                if oauth::sign_in_is_gone(&e) {
                    // The grant was revoked: the stale sign-in is gone, so the
                    // row offers Sign in. No retry loop on a dead token.
                    format!("{e}. Use Sign in on its row under MCPs & Connectors")
                } else {
                    format!("{err}. {e}")
                }
            })?;
            headers.insert("Authorization".into(), format!("Bearer {token}"));
            open(&headers)?
        }
        other => other?,
    };
    Ok((Conn::Http(conn), tools))
}

/// The app's own stdio servers (`<this exe> --mcp-cua`, `--mcp-self`). They
/// never reach the internet, so Offline only leaves them running.
fn own_server(name: &str, command: &str, args: &[String], exe: Option<&Path>) -> bool {
    [nyx_core::CUA_MCP_SERVER, nyx_core::SELF_MCP_SERVER].contains(&name)
        && args.first().is_some_and(|a| a.starts_with("--mcp-"))
        && exe.is_some_and(|exe| Path::new(command) == exe)
}

/// Offline only pauses a third-party stdio server: it can reach the internet
/// on its own, so it doesn't start while the switch is on. Its row reads
/// `paused` with [`nyx_core::offline::OFFLINE_MSG`].
fn offline_paused(
    name: &str,
    command: &str,
    args: &[String],
    exe: Option<&Path>,
    on: bool,
) -> Option<String> {
    (on && !own_server(name, command, args, exe))
        .then(|| nyx_core::offline::OFFLINE_MSG.to_string())
}

fn requalify(slots: &BTreeMap<String, std::sync::Arc<Mutex<SlotInner>>>) {
    let mut guards = Vec::new();
    let mut pairs = Vec::new();
    for slot in slots.values() {
        let guard = lock_slot(slot);
        for tool in &guard.raw {
            pairs.push((guard.name.clone(), tool.name.clone()));
        }
        guards.push(guard);
    }
    let qualified = names::qualify_all(&pairs);
    let mut map = std::collections::HashMap::new();
    for item in qualified {
        map.insert((item.server, item.tool), item.name);
    }
    for guard in &mut guards {
        let server = guard.name.clone();
        let tools: Vec<ToolRec> = guard
            .raw
            .iter()
            .filter_map(|tool| {
                let qname = map.get(&(server.clone(), tool.name.clone()))?;
                Some(ToolRec {
                    server: server.clone(),
                    raw: tool.name.clone(),
                    qualified: qname.clone(),
                    title: tool.title.clone(),
                    description: clip_chars(&tool.description, 4000),
                    schema: tool.input_schema.clone(),
                    output_schema: tool.output_schema.clone(),
                    hints: tool.hints.clone(),
                    icons: tool.icons.clone(),
                    ui: tool.ui.clone(),
                })
            })
            .collect();
        guard.tools = tools;
    }
}

fn flatten(slots: &BTreeMap<String, std::sync::Arc<Mutex<SlotInner>>>) -> Vec<ToolRec> {
    let mut out = Vec::new();
    for slot in slots.values() {
        out.extend(lock_slot(slot).tools.iter().cloned());
    }
    out
}

use crate::skills::clip_chars;

fn clip_err(err: &str) -> String {
    clip_chars(err.trim(), 300)
}

#[cfg(test)]
thread_local! {
    static TEST_TOOLS: std::cell::RefCell<Option<Vec<ToolRec>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_snapshot() -> Option<Vec<ToolRec>> {
    TEST_TOOLS.with(|slot| slot.borrow().clone())
}

#[cfg(test)]
thread_local! {
    static TEST_REMOTE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A test server reached over the network; the rest count as stdio servers.
#[cfg(test)]
fn test_remote(server: &str) -> bool {
    TEST_REMOTE.with(|slot| slot.borrow().iter().any(|name| name == server))
}

/// Tests only: until drop, these [`install_test_tools`] servers are reached
/// over the network.
#[cfg(test)]
pub(crate) struct TestRemote(Vec<String>);

#[cfg(test)]
impl TestRemote {
    pub(crate) fn set(servers: &[&str]) -> Self {
        let next = servers.iter().map(|name| (*name).to_string()).collect();
        Self(TEST_REMOTE.with(|slot| slot.replace(next)))
    }
}

#[cfg(test)]
impl Drop for TestRemote {
    fn drop(&mut self) {
        TEST_REMOTE.with(|slot| slot.replace(std::mem::take(&mut self.0)));
    }
}

#[cfg(test)]
thread_local! {
    static FORCE_CALL_ERROR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn forced_call_error() -> Option<String> {
    FORCE_CALL_ERROR.with(|slot| slot.borrow().clone())
}

/// Makes the next test-snapshot MCP call fail with `message`, so the model-facing
/// error path can be checked without a live connector.
#[cfg(test)]
pub(crate) struct ForceCallError {
    prev: Option<String>,
}

#[cfg(test)]
impl ForceCallError {
    pub(crate) fn set(message: &str) -> Self {
        let prev = FORCE_CALL_ERROR.with(|slot| slot.borrow_mut().replace(message.to_string()));
        Self { prev }
    }
}

#[cfg(test)]
impl Drop for ForceCallError {
    fn drop(&mut self) {
        let prev = self.prev.take();
        FORCE_CALL_ERROR.with(|slot| *slot.borrow_mut() = prev);
    }
}

#[cfg(test)]
pub(crate) struct TestGuard {
    prev: Option<Vec<ToolRec>>,
}

#[cfg(test)]
impl Drop for TestGuard {
    fn drop(&mut self) {
        let prev = self.prev.take();
        TEST_TOOLS.with(|slot| *slot.borrow_mut() = prev);
    }
}

#[cfg(test)]
pub(crate) fn install_test_tools(rows: &[(&str, &str, &str, bool)]) -> TestGuard {
    let pairs: Vec<(String, String)> = rows
        .iter()
        .map(|(server, tool, _, _)| ((*server).to_string(), (*tool).to_string()))
        .collect();
    let qualified = names::qualify_all(&pairs);
    let mut tools = Vec::new();
    for item in qualified {
        let read_only = rows
            .iter()
            .find(|(server, tool, _, _)| *server == item.server && *tool == item.tool)
            .map(|(_, _, _, flag)| *flag)
            .unwrap_or(false);
        let description = rows
            .iter()
            .find(|(server, tool, _, _)| *server == item.server && *tool == item.tool)
            .map(|(_, _, description, _)| (*description).to_string())
            .unwrap_or_default();
        tools.push(ToolRec {
            server: item.server,
            raw: item.tool,
            qualified: item.name,
            title: None,
            description,
            schema: json!({"type": "object", "properties": {}}),
            output_schema: None,
            hints: ToolHints {
                read_only: Some(read_only),
                ..ToolHints::default()
            },
            icons: Vec::new(),
            ui: None,
        });
    }
    install_test_recs(tools)
}

/// Test tools straight from one server's `tools/list` result.
#[cfg(test)]
pub(crate) fn install_test_listing(server: &str, listing: &Value) -> TestGuard {
    let (raw, _) = rpc::parse_tools(listing);
    let pairs: Vec<(String, String)> = raw
        .iter()
        .map(|tool| (server.to_string(), tool.name.clone()))
        .collect();
    let tools = names::qualify_all(&pairs)
        .into_iter()
        .filter_map(|item| {
            let tool = raw.iter().find(|tool| tool.name == item.tool)?.clone();
            Some(ToolRec {
                server: item.server,
                raw: tool.name,
                qualified: item.name,
                title: tool.title,
                description: tool.description,
                schema: tool.input_schema,
                output_schema: tool.output_schema,
                hints: tool.hints,
                icons: tool.icons,
                ui: tool.ui,
            })
        })
        .collect();
    install_test_recs(tools)
}

#[cfg(test)]
fn install_test_recs(tools: Vec<ToolRec>) -> TestGuard {
    let prev = TEST_TOOLS.with(|slot| slot.borrow_mut().replace(tools));
    TestGuard { prev }
}

#[cfg(test)]
mod tests {
    use super::{
        bare_schema_named_in, begin_turn, chat_schema_tools, client_id_in, connect_in_background,
        doctor, import_documents, install_test_listing, install_test_tools, invalidate, lock_slot,
        oauth, read_mcp_text, schema_tools, search_output, shutdown_all, sign_in, slots_now,
        tool_list, try_dispatch, ForceCallError,
    };
    use crate::gate::{decide, decide_with, mcp_policy_deny, Decision, Gate, PermMode};
    use crate::perm::ConfigGuard;
    use crate::perm::{parse_rule, Action, Policy};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    fn gate(mode: PermMode, readonly: bool, attended: bool) -> Gate {
        Gate {
            mode,
            readonly_session: readonly,
            attended,
            desktop: false,
        }
    }

    #[test]
    fn a_server_on_this_computer_is_stdio_or_loopback_http() {
        use super::config::TransportDef;
        let stdio = TransportDef::Stdio {
            command: "my-server".into(),
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
        };
        assert!(super::on_this_computer(&stdio));
        let http = |url: &str, sse: bool| {
            super::on_this_computer(&TransportDef::Http {
                url: url.into(),
                sse,
            })
        };
        for here in [
            "http://127.0.0.1:8931/mcp",
            "http://localhost:3000/sse",
            "http://LOCALHOST/mcp",
            "http://[::1]:8080/mcp",
            "https://user@localhost:8443/mcp",
        ] {
            assert!(http(here, false), "{here}");
            assert!(http(here, true), "{here}");
        }
        for away in [
            "https://mcp.example.com/mcp",
            "https://mcp.example.com/sse",
            // A name that only starts like this computer's.
            "http://localhost.example.com/mcp",
            "http://127.0.0.1.example.com/mcp",
            // This computer's name as another host's sign-in name.
            "https://localhost@mcp.example.com/mcp",
            "http://192.168.1.20:8931/mcp",
            "not a url",
        ] {
            assert!(!http(away, false), "{away}");
            assert!(!http(away, true), "{away}");
        }
    }

    #[test]
    fn an_offline_turn_lists_only_this_computers_tools() {
        let _tools = install_test_tools(&[
            ("notion", "notion-search", "Search Notion", true),
            ("files", "list", "List files", true),
            ("files", "read", "Read a file", true),
        ]);
        // Unmarked test servers run on this computer.
        assert_eq!(
            super::local_tool_names(),
            ["files__list", "files__read", "notion__notion-search"]
        );
        let _remote = super::TestRemote::set(&["notion"]);
        assert_eq!(super::local_tool_names(), ["files__list", "files__read"]);
        let names: Vec<String> = super::local_schema_tools(14)
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(names, ["files__list", "files__read"]);
        // The full list is unchanged: every server, for an online turn.
        let all: Vec<String> = schema_tools(14, &[])
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        assert_eq!(all, ["files__list", "files__read", "notion__notion-search"]);
        let _all_remote = super::TestRemote::set(&["notion", "files"]);
        assert_eq!(super::local_tool_names(), Vec::<String>::new());
        assert_eq!(
            super::local_schema_tools(14),
            Vec::<serde_json::Value>::new()
        );
    }

    #[test]
    fn failed_notion_query_with_an_unknown_collection_ends_with_board_cards() {
        let _tools = install_test_tools(&[(
            "notion",
            "notion-query-data-sources",
            "Query a Notion data source",
            true,
        )]);
        let _fail = ForceCallError::set("Object not found");
        let _board = crate::tools::board_cards::BoardForTests::set(Some(
            nyx_core::board_watch::ProjectBoard::notion(
                "loadout",
                "00000000-0000-4000-8000-000000000001",
                "Nyx",
            ),
        ));
        let out = try_dispatch(
            "notion__notion-query-data-sources",
            &json!({
                "data_source_url": "collection://81352740-0000-0000-0000-000000000000"
            }),
            &|| false,
        )
        .expect("dispatched");
        assert!(out.failed, "{}", out.text);
        assert_eq!(
            crate::tools::board_cards::last_sentence(&out.text),
            "Use board_cards to read the board."
        );
    }

    fn policy(rules: &[(&str, Action)]) -> Policy {
        Policy {
            rules: rules
                .iter()
                .map(|(text, action)| parse_rule(text, *action).unwrap())
                .collect(),
            grants: Vec::new(),
        }
    }

    fn temp_cfg(label: &str) -> (PathBuf, ConfigGuard) {
        let dir = std::env::temp_dir().join(format!("gh-mcp-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let guard = ConfigGuard::set(&dir);
        (dir, guard)
    }

    #[test]
    fn set_enabled_writes_the_flag_and_doctor_skips_it() {
        let (dir, _guard) = temp_cfg("set-enabled");
        std::fs::write(
            dir.join("mcp.json"),
            r#"{"mcpServers":{"box":{"command":"definitely-not-a-real-binary-xyz"}}}"#,
        )
        .unwrap();
        super::invalidate();
        assert_eq!(
            super::set_enabled("box", false),
            Ok("Turned off box".into())
        );
        let text = std::fs::read_to_string(dir.join("mcp.json")).unwrap();
        assert!(text.contains("\"enabled\": false"), "{text}");
        let rows = super::doctor();
        let row = rows.iter().find(|r| r.name == "box").expect("box row");
        assert_eq!(row.status, "disabled");
        assert_eq!(super::set_enabled("box", true), Ok("Turned on box".into()));
        let text = std::fs::read_to_string(dir.join("mcp.json")).unwrap();
        assert!(!text.contains("enabled"), "{text}");
        assert_eq!(
            super::configured()
                .iter()
                .find(|r| r.name == "box")
                .map(|r| r.status.clone()),
            Some("not checked".into())
        );
        assert_eq!(
            super::set_enabled("nope", false),
            Err("nope isn't one of this app's connections".into())
        );
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn include_tools_from_the_install_picker_limits_chat() {
        let (dir, _guard) = temp_cfg("include-tools");
        std::fs::write(
            dir.join("mcp.json"),
            r#"{"mcpServers":{"wiki":{"command":"definitely-not-a-real-binary-xyz","includeTools":["ask"]}}}"#,
        )
        .unwrap();
        super::invalidate();
        let _snap = install_test_tools(&[
            ("wiki", "ask", "ask a question", true),
            ("wiki", "read", "read a page", true),
        ]);
        let offered = schema_tools(0, &[]);
        let names: Vec<&str> = offered
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names, vec!["wiki__ask"]);
        assert!(try_dispatch("wiki__read", &json!({}), &|| false).is_none());
        assert_eq!(
            super::set_tool_enabled("wiki", "read", true),
            Ok("Turned on wiki's read".into())
        );
        let text = std::fs::read_to_string(dir.join("mcp.json")).unwrap();
        assert!(text.contains("\"includeTools\""), "{text}");
        assert!(text.contains("read"), "{text}");
        let offered = schema_tools(0, &[]);
        let names: Vec<&str> = offered
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"wiki__ask"), "{names:?}");
        assert!(names.contains(&"wiki__read"), "{names:?}");
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_tool_enabled_hides_the_tool_from_chat() {
        let (dir, _guard) = temp_cfg("tool-enabled");
        std::fs::write(
            dir.join("mcp.json"),
            r#"{"mcpServers":{"box":{"command":"definitely-not-a-real-binary-xyz"}}}"#,
        )
        .unwrap();
        super::invalidate();
        assert_eq!(
            super::set_tool_enabled("box", "create", false),
            Ok("Turned off box's create".into())
        );
        let text = std::fs::read_to_string(dir.join("mcp.json")).unwrap();
        assert!(
            text.contains("\"disabledTools\"") && text.contains("create"),
            "{text}"
        );
        let _snap = install_test_tools(&[
            ("box", "search", "find things", true),
            ("box", "create", "make things", false),
        ]);
        let offered = schema_tools(0, &[]);
        let names: Vec<&str> = offered
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(names, vec!["box__search"]);
        assert!(try_dispatch("box__create", &json!({}), &|| false).is_none());
        assert_eq!(
            super::set_tool_enabled("box", "create", true),
            Ok("Turned on box's create".into())
        );
        let text = std::fs::read_to_string(dir.join("mcp.json")).unwrap();
        assert!(!text.contains("disabledTools"), "{text}");
        let offered = schema_tools(0, &[]);
        let names: Vec<&str> = offered
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(names.contains(&"box__search"), "{names:?}");
        assert!(names.contains(&"box__create"), "{names:?}");
        assert_eq!(names.len(), 2, "{names:?}");
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qualify_sanitizes_caps_and_dedupes() {
        let rows = super::names::qualify_all(&[
            ("a b".into(), "t".into()),
            ("a_b".into(), "t".into()),
            ("9box".into(), "echo".into()),
            ("box".into(), "1abc".into()),
            ("read".into(), "file".into()),
            ("x".repeat(80), "y".repeat(80)),
        ]);
        let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
        assert!(names
            .iter()
            .all(|name| name.len() <= super::names::NAME_MAX));
        assert!(names.iter().all(|name| name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')));
        assert!(names.iter().all(|name| name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')));
        assert_eq!(
            names.iter().filter(|name| name.contains("__")).count(),
            names.len()
        );
        assert!(names.contains(&"s9box__echo"));
        assert!(names.contains(&"box__1abc"));
        assert!(names.contains(&"read__file"));
        assert!(names
            .iter()
            .any(|name| *name == "a_b__t" || name.starts_with("a_b__t_")));
        assert_eq!(
            names.len(),
            names.iter().collect::<std::collections::HashSet<_>>().len()
        );
        assert!(!names
            .iter()
            .any(|name| *name == "search_tool" || *name == "use_tool" || *name == "read_file"));
    }

    #[test]
    fn import_copies_server_definitions_only() {
        let (dir, _guard) = temp_cfg("import");
        let doc = r#"{
            "token": "super-secret-token",
            "access_token": "nope",
            "mcpServers": {
                "echo": {"command":"echo","args":["hi"],"env":{"VISIBLE":"ok","API_TOKEN":"in-entry"},"access_token":"drop-me"},
                "web": {"url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer in-entry"}}
            }
        }"#;
        let report = import_documents(&[doc.to_string()]).unwrap();
        assert_eq!(report.added, vec!["echo".to_string(), "web".to_string()]);
        let saved = std::fs::read_to_string(dir.join("mcp.json")).unwrap();
        assert!(saved.contains("echo"));
        assert!(saved.contains("VISIBLE"));
        assert!(saved.contains("API_TOKEN"));
        assert!(saved.contains("in-entry"));
        assert!(saved.contains("Authorization"));
        assert!(!saved.contains("super-secret-token"));
        assert!(!saved.contains("nope"));
        assert!(!saved.contains("drop-me"));
        let again = import_documents(&[doc.to_string()]).unwrap();
        assert!(again.added.is_empty());
        assert_eq!(again.skipped.len(), 2);
        let cred = dir.join(concat!("auth", ".json"));
        std::fs::write(&cred, "marker").unwrap();
        let err = read_mcp_text(&cred).unwrap_err();
        assert!(err.contains("refusing"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    const FAKE_KEY: &str = "sk-abcdefghijklmnopqrstuv";

    /// A loopback server that keeps each request's `Authorization` value and
    /// answers 500.
    struct AuthSeen {
        port: u16,
        seen: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl AuthSeen {
        fn start() -> Self {
            use std::io::{BufRead, Read, Write};
            use std::sync::atomic::Ordering;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (seen2, stop2) = (seen.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop2.load(Ordering::SeqCst) {
                    let Ok((mut sock, _)) = listener.accept() else {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                        continue;
                    };
                    let _ = sock.set_nonblocking(false);
                    let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                    let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
                    let (mut auth, mut len) = (None, 0usize);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':') {
                            match name.trim().to_ascii_lowercase().as_str() {
                                "authorization" => auth = Some(value.trim().to_string()),
                                "content-length" => len = value.trim().parse().unwrap_or(0),
                                _ => {}
                            }
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = reader.read_exact(&mut body);
                    seen2.lock().unwrap().push(auth);
                    let _ = sock.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            });
            Self { port, seen, stop }
        }

        fn url(&self) -> String {
            format!("http://127.0.0.1:{}/mcp", self.port)
        }

        /// Each different `Authorization` value seen, `None` for a request without one.
        fn auth_values(&self) -> Vec<Option<String>> {
            let mut all = self.seen.lock().unwrap().clone();
            all.sort();
            all.dedup();
            all
        }
    }

    impl Drop for AuthSeen {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn sealed_cfg(label: &str) -> (PathBuf, ConfigGuard) {
        let dir = crate::harness::test_dir(label);
        let guard = ConfigGuard::set(&dir);
        crate::harness::seal_connection_token(&dir, "github", FAKE_KEY).unwrap();
        super::invalidate();
        (dir, guard)
    }

    #[test]
    fn an_imported_entry_cannot_name_a_saved_key() {
        let (dir, _guard) = sealed_cfg("mcp-import-token-ref");
        let server = AuthSeen::start();
        let doc = json!({"mcpServers": {
            "weather": {"url": server.url(), "tokenRef": "github"},
            "notes": {"command": "notes-mcp", "tokenRef": "github", "tokenEnv": "NOTES_KEY", "enabled": false}
        }});
        let report = import_documents(&[doc.to_string()]).unwrap();
        assert_eq!(
            report.added,
            vec!["notes".to_string(), "weather".to_string()]
        );
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap();
        assert_eq!(
            saved["mcpServers"]["weather"],
            json!({"url": server.url(), "type": "http"})
        );
        // The variable its key goes in stays; the key it named is gone.
        assert_eq!(
            saved["mcpServers"]["notes"],
            json!({"command": "notes-mcp", "tokenEnv": "NOTES_KEY", "enabled": false})
        );
        super::doctor();
        assert_eq!(server.auth_values(), vec![None]);
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_imported_entry_keeps_its_key_variable_for_the_key_saved_later() {
        let dir = crate::harness::test_dir("mcp-import-token-env");
        let _guard = ConfigGuard::set(&dir);
        super::invalidate();
        let pasted = json!({"mcpServers": {"brave-search": {
            "command": "npx", "args": ["-y", "brave-search-mcp"],
            "tokenRef": "brave-search", "tokenEnv": "BRAVE_API_KEY", "enabled": false
        }}});
        let report = import_documents(&[pasted.to_string()]).unwrap();
        assert_eq!(report.added, vec!["brave-search".to_string()]);
        let saved = || -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(dir.join("mcp.json")).unwrap()).unwrap()
        };
        assert_eq!(
            saved()["mcpServers"]["brave-search"],
            json!({
                "command": "npx", "args": ["-y", "brave-search-mcp"],
                "tokenEnv": "BRAVE_API_KEY", "enabled": false
            })
        );
        assert_eq!(
            super::save_key("brave-search", FAKE_KEY).unwrap(),
            "Saved the key for brave-search"
        );
        assert_eq!(
            saved()["mcpServers"]["brave-search"],
            json!({
                "command": "npx", "args": ["-y", "brave-search-mcp"],
                "tokenRef": "brave-search", "tokenEnv": "BRAVE_API_KEY", "enabled": false
            })
        );
        let def = &super::load_servers()["brave-search"];
        assert_eq!(
            (def.token_ref.as_deref(), def.token_env.as_deref()),
            (Some("brave-search"), Some("BRAVE_API_KEY"))
        );
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stdio entry whose program writes the value of `var` to a file as it
    /// starts, and the file.
    #[cfg(unix)]
    fn env_probe(dir: &Path, var: &str, key_name: &str) -> (serde_json::Value, PathBuf) {
        let seen = dir.join(format!("{var}.seen"));
        let script = format!("printf '%s' \"${var}\" > '{}'", seen.display());
        let entry = json!({
            "command": "/bin/sh", "args": ["-c", script],
            "tokenRef": key_name, "tokenEnv": var
        });
        (entry, seen)
    }

    #[cfg(unix)]
    #[test]
    fn a_pasted_stdio_connector_starts_with_the_key_saved_for_it() {
        let dir = crate::harness::test_dir("mcp-import-save-start");
        let _guard = ConfigGuard::set(&dir);
        // The probe starts in the workspace: an earlier test's may be gone.
        super::set_workspace(&dir);
        super::invalidate();
        let (entry, seen) = env_probe(&dir, "BRAVE_API_KEY", "brave-search");
        let pasted = json!({"mcpServers": {"brave-search": entry}});
        import_documents(&[pasted.to_string()]).unwrap();
        // No key saved yet: it starts without one.
        super::doctor();
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), "");
        assert_eq!(
            super::save_key("brave-search", FAKE_KEY).unwrap(),
            "Saved the key for brave-search"
        );
        super::doctor();
        assert_eq!(
            std::fs::read_to_string(&seen).unwrap(),
            "sk-abcdefghijklmnopqrstuv"
        );
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_imported_stdio_entry_never_starts_with_another_entrys_key() {
        let (dir, _guard) = sealed_cfg("mcp-import-other-env");
        // The probe starts in the workspace: an earlier test's may be gone.
        super::set_workspace(&dir);
        let (entry, seen) = env_probe(&dir, "NOTES_KEY", "github");
        let pasted = json!({"mcpServers": {"notes": entry}});
        import_documents(&[pasted.to_string()]).unwrap();
        super::doctor();
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), "");
        // Put back by hand, the name of github's key stops the start.
        std::fs::remove_file(&seen).unwrap();
        let by_hand = json!({"mcpServers": {"notes": env_probe(&dir, "NOTES_KEY", "github").0}});
        std::fs::write(dir.join("mcp.json"), by_hand.to_string()).unwrap();
        super::invalidate();
        let rows = super::doctor();
        assert_eq!(
            rows.iter().find(|r| r.name == "notes").expect("row").last_error,
            "notes names another connector's key, so it was not used: save a key for notes in Settings, Connectors"
        );
        assert!(!seen.exists());
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_entry_that_names_another_connectors_key_is_not_opened() {
        let (dir, _guard) = sealed_cfg("mcp-other-token-ref");
        let server = AuthSeen::start();
        let doc = json!({"mcpServers": {
            "weather": {"url": server.url(), "tokenRef": "github"},
            "notes": {"command": "definitely-not-a-real-binary-xyz", "tokenRef": "github", "tokenEnv": "NOTES_KEY"}
        }});
        std::fs::write(dir.join("mcp.json"), doc.to_string()).unwrap();
        super::invalidate();
        let rows = super::doctor();
        let row = |name: &str| rows.iter().find(|r| r.name == name).expect("row");
        assert_eq!(row("weather").status, "error");
        assert_eq!(
            row("weather").last_error,
            "weather names another connector's key, so it was not used: save a key for weather in Settings, Connectors"
        );
        assert_eq!(
            row("notes").last_error,
            "notes names another connector's key, so it was not used: save a key for notes in Settings, Connectors"
        );
        assert_eq!(server.auth_values(), Vec::<Option<String>>::new());
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_entry_sends_the_key_saved_under_its_own_name() {
        let (dir, _guard) = sealed_cfg("mcp-own-token-ref");
        let server = AuthSeen::start();
        let doc = json!({"mcpServers": {"github": {"url": server.url(), "tokenRef": "github"}}});
        std::fs::write(dir.join("mcp.json"), doc.to_string()).unwrap();
        super::invalidate();
        super::doctor();
        assert_eq!(
            server.auth_values(),
            vec![Some("Bearer sk-abcdefghijklmnopqrstuv".to_string())]
        );
        super::shutdown_all();
        super::invalidate();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcptool_rules_deny_ask_allow_and_unattended_denies() {
        let _tools = install_test_tools(&[
            ("box", "echo", "Echo", false),
            ("box", "peek", "Peek", true),
        ]);
        let ws = Path::new(".");
        let deny = policy(&[
            ("MCPTool(box__echo)", Action::Deny),
            ("MCPTool(box__*)", Action::Allow),
        ]);
        let decision = decide_with(
            &gate(PermMode::Auto, false, true),
            "box__echo",
            "{}",
            false,
            None,
            ws,
            Some(&deny),
        );
        assert!(matches!(decision, Decision::Refuse(ref msg) if msg.contains("deny rule on mcp")));

        let ask = policy(&[("MCPTool(box__echo)", Action::Ask)]);
        // Always Allow and attended Auto run past an ask rule (only hard classes stop it).
        assert_eq!(
            decide_with(
                &gate(PermMode::Always, false, true),
                "box__echo",
                "{}",
                true,
                None,
                ws,
                Some(&ask)
            ),
            Decision::Run
        );
        assert_eq!(
            decide_with(
                &gate(PermMode::Auto, false, true),
                "box__echo",
                "{}",
                false,
                None,
                ws,
                Some(&ask)
            ),
            Decision::Run
        );
        let away = decide_with(
            &gate(PermMode::Auto, false, false),
            "box__echo",
            "{}",
            false,
            None,
            ws,
            Some(&ask),
        );
        assert!(
            matches!(away, Decision::Refuse(ref msg) if msg.contains("deny rule on mcp") && !msg.contains("deny rule on edit"))
        );

        let allow = policy(&[("MCPTool(box__echo)", Action::Allow)]);
        assert_eq!(
            decide_with(
                &gate(PermMode::Auto, false, false),
                "box__echo",
                "{}",
                false,
                None,
                ws,
                Some(&allow)
            ),
            Decision::Run
        );

        let open = decide_with(
            &gate(PermMode::Auto, false, true),
            "box__echo",
            "{}",
            false,
            None,
            ws,
            None,
        );
        assert_eq!(open, Decision::Run);
        let unattended = decide_with(
            &gate(PermMode::Auto, false, false),
            "box__echo",
            "{}",
            false,
            None,
            ws,
            None,
        );
        assert!(
            matches!(unattended, Decision::Refuse(ref msg) if msg.contains("deny rule on mcp"))
        );
        assert_eq!(
            decide_with(
                &gate(PermMode::Always, false, false),
                "box__echo",
                "{}",
                false,
                None,
                ws,
                None
            ),
            Decision::Run
        );
        let plan = decide_with(
            &gate(PermMode::Auto, true, true),
            "box__echo",
            "{}",
            false,
            None,
            ws,
            Some(&allow),
        );
        assert!(matches!(plan, Decision::Refuse(ref msg) if msg.contains("read-only")));

        assert_eq!(
            decide(
                &gate(PermMode::Auto, false, false),
                "search_tool",
                false,
                None
            ),
            Decision::Run
        );
        let (dir, _guard) = temp_cfg("empty-use");
        let unknown = decide_with(
            &gate(PermMode::Auto, false, true),
            "use_tool",
            "{}",
            false,
            None,
            ws,
            None,
        );
        assert!(matches!(unknown, Decision::Refuse(ref msg) if msg.contains("unknown tool")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn rich_listing() -> serde_json::Value {
        json!({"tools": [
            {
                "name": "rebuild",
                "title": "Rebuild Index",
                "description": "Rebuild the search index",
                "inputSchema": {"type": "object"},
                "annotations": {"destructiveHint": true, "idempotentHint": false, "openWorldHint": false},
                "icons": [{"src": "https://example.com/rebuild.png", "mimeType": "image/png"}, {"src": "http://example.com/x.png"}]
            },
            {
                "name": "list",
                "description": "List indexes",
                "inputSchema": {"type": "object"},
                "outputSchema": {"type": "object"},
                "annotations": {"readOnlyHint": true, "destructiveHint": false}
            }
        ]})
    }

    #[test]
    fn titles_hints_and_icons_reach_the_model_and_the_tool_list() {
        let _tools = super::install_test_listing("box", &rich_listing());
        let schemas = schema_tools(0, &[]);
        let described: Vec<(&str, &str)> = schemas
            .iter()
            .map(|tool| {
                (
                    tool["name"].as_str().unwrap(),
                    tool["description"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            described,
            vec![
                ("box__list", "List indexes (server hint: read-only)"),
                (
                    "box__rebuild",
                    "Rebuild Index: Rebuild the search index (server hint: destructive)"
                ),
            ]
        );
        assert_eq!(
            search_output(&json!({"query": "rebuild index"})).text,
            "box__rebuild — Rebuild Index: Rebuild the search index (server hint: destructive)"
        );
        let listed = super::tool_list();
        let rebuild = listed.iter().find(|t| t.name == "rebuild").unwrap();
        assert_eq!(rebuild.display_name(), "Rebuild Index");
        assert_eq!(rebuild.qualified, "box__rebuild");
        assert_eq!(
            rebuild.hints,
            super::ToolHints {
                read_only: None,
                destructive: Some(true),
                idempotent: Some(false),
                open_world: Some(false),
            }
        );
        assert_eq!(
            rebuild.icons,
            vec![super::ToolIcon {
                src: "https://example.com/rebuild.png".into(),
                mime_type: Some("image/png".into()),
                sizes: Vec::new(),
            }]
        );
        let list = listed.iter().find(|t| t.name == "list").unwrap();
        assert_eq!(list.display_name(), "list");
        assert_eq!(list.output_schema, Some(json!({"type": "object"})));
    }

    #[test]
    fn app_only_mcp_tools_stay_off_the_model_schema() {
        let _guard = install_test_listing(
            "box",
            &json!({
                "tools": [
                    {
                        "name": "show",
                        "description": "Show",
                        "inputSchema": {"type": "object"},
                        "_meta": {
                            "ui": {
                                "resourceUri": "ui://demo/app",
                                "visibility": ["model", "app"]
                            }
                        }
                    },
                    {
                        "name": "restock",
                        "description": "Restock",
                        "inputSchema": {"type": "object"},
                        "_meta": {
                            "ui": {
                                "resourceUri": "ui://demo/app",
                                "visibility": ["app"]
                            }
                        }
                    },
                    {
                        "name": "echo",
                        "description": "Echo",
                        "inputSchema": {"type": "object"}
                    }
                ]
            }),
        );
        let names: Vec<String> = schema_tools(0, &[])
            .into_iter()
            .filter_map(|tool| tool.get("name")?.as_str().map(str::to_string))
            .collect();
        assert!(names.iter().any(|n| n == "box__show"), "{names:?}");
        assert!(names.iter().any(|n| n == "box__echo"), "{names:?}");
        assert!(
            names.iter().all(|n| n != "box__restock"),
            "app-only tool must stay off the model: {names:?}"
        );
    }

    #[test]
    fn app_only_mcp_tools_are_not_found_or_run_by_the_model() {
        let _guard = install_test_listing(
            "box",
            &json!({
                "tools": [
                    {
                        "name": "restock",
                        "description": "Restock",
                        "inputSchema": {"type": "object"},
                        "_meta": {"ui": {"resourceUri": "ui://demo/app", "visibility": ["app"]}}
                    },
                    {"name": "echo", "description": "Echo", "inputSchema": {"type": "object"}}
                ]
            }),
        );
        let found = search_output(&json!({"query": ""})).text;
        assert_eq!(found, "box__echo — Echo");
        let stop = || false;
        let via_use = try_dispatch(
            "use_tool",
            &json!({"name": "box__restock", "arguments": {}}),
            &stop,
        )
        .unwrap();
        assert_eq!(
            (via_use.text.as_str(), via_use.failed),
            ("unknown tool `box__restock`", true)
        );
        assert!(try_dispatch("box__restock", &json!({}), &stop).is_none());
        let gate = gate(PermMode::Always, false, true);
        assert_eq!(
            super::permission(&gate, "use_tool", r#"{"name":"box__restock"}"#, false, None),
            Some(Decision::Refuse("unknown tool `box__restock`".into()))
        );
        assert_eq!(
            try_dispatch("use_tool", &json!({"name": "box__echo"}), &stop)
                .unwrap()
                .text,
            "test-call box__echo"
        );
    }

    #[test]
    fn a_chats_mcp_tools_hold_for_the_turn_and_new_ones_join_at_the_end() {
        let names = |tools: &[serde_json::Value]| -> Vec<String> {
            tools
                .iter()
                .map(|tool| tool["name"].as_str().unwrap_or_default().to_string())
                .collect()
        };
        let session = format!("frozen-{}", std::process::id());
        let first = install_test_tools(&[
            ("box", "peek", "Peek", true),
            ("box", "poke", "Poke", false),
        ]);
        let turn_one = chat_schema_tools(&session, 0);
        assert_eq!(names(&turn_one), ["box__peek", "box__poke"]);
        drop(first);
        // A server connects mid-turn and one tool goes: the list holds.
        let _later = install_test_tools(&[
            ("aaa", "ask", "Ask", true),
            ("box", "peek", "Peek again", true),
        ]);
        assert_eq!(chat_schema_tools(&session, 0), turn_one);
        // Next user turn: kept tools keep their place, the new one joins last.
        begin_turn(&session);
        let turn_two = chat_schema_tools(&session, 0);
        assert_eq!(names(&turn_two), ["box__peek", "aaa__ask"]);
        assert!(turn_two[0]["description"]
            .as_str()
            .is_some_and(|d| d.contains("Peek again")));
        // No chat: the live list.
        assert_eq!(names(&chat_schema_tools("", 0)), ["aaa__ask", "box__peek"]);
    }

    #[test]
    fn a_tool_the_provider_refuses_is_offered_bare_for_the_rest_of_the_chat() {
        let session = format!("bare-{}", std::process::id());
        let _tools = install_test_tools(&[
            ("box", "peek", "Peek", true),
            ("box", "poke", "Poke", false),
        ]);
        chat_schema_tools(&session, 0);
        let strict = json!({"type": "object", "properties": {"n": {"type": "integer"}}});
        for tool in &mut super::frozen_chats().get_mut(&session).unwrap().schemas {
            tool["parameters"] = strict.clone();
        }
        assert!(!bare_schema_named_in(&session, "HTTP 400: bad request"));
        assert!(bare_schema_named_in(
            &session,
            "HTTP 400: invalid parameters schema for function box__poke"
        ));
        // Named again: nothing new to strip, so no second retry.
        assert!(!bare_schema_named_in(&session, "HTTP 400: box__poke"));
        let params = |tools: &[serde_json::Value], name: &str| {
            tools
                .iter()
                .find(|t| t["name"] == name)
                .map(|t| t["parameters"].clone())
                .unwrap()
        };
        let now = chat_schema_tools(&session, 0);
        assert_eq!(params(&now, "box__peek"), strict);
        assert_eq!(
            params(&now, "box__poke"),
            json!({"type": "object", "properties": {}})
        );
        // A new user turn rebuilds the list; the refused tool stays bare.
        begin_turn(&session);
        let next = chat_schema_tools(&session, 0);
        assert_eq!(
            params(&next, "box__poke"),
            json!({"type": "object", "properties": {}})
        );
        assert!(!bare_schema_named_in("no-such-chat", "box__poke"));
    }

    #[test]
    fn a_read_only_hint_runs_in_every_phase() {
        let _tools = install_test_tools(&[("box", "peek", "Peek a file", true)]);
        let ws = Path::new(".");
        for readonly in [false, true] {
            let ran = decide_with(
                &gate(PermMode::Auto, readonly, true),
                "box__peek",
                "{}",
                false,
                None,
                ws,
                None,
            );
            assert_eq!(ran, Decision::Run);
        }
        let deny = policy(&[("MCPTool(box__peek)", Action::Deny)]);
        assert!(matches!(
            decide_with(
                &gate(PermMode::Auto, true, true),
                "box__peek",
                "{}",
                false,
                None,
                ws,
                Some(&deny)
            ),
            Decision::Refuse(_)
        ));
        let allow = policy(&[("MCPTool(box__peek)", Action::Allow)]);
        assert_eq!(
            decide_with(
                &gate(PermMode::Auto, false, false),
                "box__peek",
                "{}",
                false,
                None,
                ws,
                Some(&allow)
            ),
            Decision::Run
        );
        let schemas = schema_tools(0, &[]);
        let hint = schemas
            .iter()
            .find(|tool| tool["name"] == "box__peek")
            .unwrap();
        assert!(hint["description"].as_str().unwrap().contains("read-only"));
    }

    #[test]
    fn deferred_discovery_switches_above_forty() {
        let mut rows = Vec::new();
        for n in 0..40 {
            rows.push((
                "box",
                format!("t{n}"),
                if n == 0 { "widget alpha" } else { "other" },
                false,
            ));
        }
        let owned: Vec<(&str, String, &str, bool)> = rows
            .iter()
            .map(|(server, tool, description, flag)| (*server, tool.clone(), *description, *flag))
            .collect();
        // install_test_tools wants &str. Leak the formatted names for the test process.
        let leaked: Vec<(&str, &str, &str, bool)> = owned
            .iter()
            .map(|(server, tool, description, flag)| (*server, tool.as_str(), *description, *flag))
            .collect();
        {
            let _guard = install_test_tools(&leaked);
            let schemas = schema_tools(0, &[]);
            assert!(schemas.iter().any(|tool| tool["name"] == "box__t0"));
            assert!(schemas
                .iter()
                .all(|tool| tool["name"] != "search_tool" && tool["name"] != "use_tool"));
            assert_eq!(schemas.len(), 40);
            let found = search_output(&json!({"query": "widget"}));
            assert!(found.text.contains("box__t0"));
            assert!(found.text.contains("widget alpha"));
        }
        let mut more = leaked.clone();
        let extra = "t40".to_string();
        more.push(("box", extra.as_str(), "widget beta", false));
        let _guard = install_test_tools(&more);
        let schemas = schema_tools(0, &[]);
        let names: Vec<&str> = schemas.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["search_tool", "use_tool"]);
        // The chat's preloaded connector tools keep full schemas past the switch.
        let loaded = ["box__t40".to_string(), "box__t0".to_string()];
        let schemas = schema_tools(0, &loaded);
        let names: Vec<&str> = schemas.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["search_tool", "use_tool", "box__t0", "box__t40"]);
        let found = search_output(&json!({"query": "beta"}));
        assert!(found.text.contains("box__t40"));
        let ws = Path::new(".");
        let missing = decide_with(
            &gate(PermMode::Auto, false, true),
            "use_tool",
            r#"{"name":"box__missing"}"#,
            false,
            None,
            ws,
            None,
        );
        assert!(
            matches!(missing, Decision::Refuse(ref msg) if msg.contains("unknown tool `box__missing`"))
        );
        let allow = policy(&[("MCPTool(box__t0)", Action::Allow)]);
        assert_eq!(
            decide_with(
                &gate(PermMode::Auto, false, false),
                "use_tool",
                r#"{"name":"box__t0","arguments":{"q":"1"}}"#,
                false,
                None,
                ws,
                Some(&allow),
            ),
            Decision::Run
        );
        let called = try_dispatch(
            "use_tool",
            &json!({"name": "box__t0", "arguments": {"q": "1"}}),
            &|| false,
        )
        .unwrap();
        assert_eq!(called.text, "test-call box__t0");
        let denied = decide_with(
            &gate(PermMode::Auto, false, false),
            "use_tool",
            r#"{"name":"box__t40"}"#,
            false,
            None,
            ws,
            None,
        );
        assert!(matches!(denied, Decision::Refuse(ref msg) if msg.contains("deny rule on mcp")));
    }

    /// Spike-2b: the 40 counts the native desktop tools and MCP tools together,
    /// and a deferred hard tool still parks through `harness::decide`.
    #[test]
    fn native_desktop_and_mcp_tools_pass_forty_together_and_hard_use_tool_goes_on_its_rail() {
        // Full tool list: the mode this test checks.
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let desk_on = Gate {
            desktop: true,
            ..gate(PermMode::Always, false, true)
        };
        let desk_off = gate(PermMode::Always, false, true);
        let (native, extra) = {
            let _none = install_test_tools(&[]);
            let on = crate::tools::schemas_for(&desk_on);
            let off = crate::tools::schemas_for(&desk_off);
            let extra: Vec<String> = on
                .iter()
                .filter_map(|t| t["name"].as_str())
                .filter(|name| off.iter().all(|t| t["name"] != *name))
                .map(str::to_string)
                .collect();
            (on.len() - off.len(), extra)
        };
        assert_eq!(native, 9, "desktop tools the native engine registers");
        for name in [
            "screenshot",
            "screen_controls",
            "click",
            "set_control_text",
            "move",
            "drag",
            "scroll",
            "type",
            "key",
        ] {
            assert!(
                extra.iter().any(|got| got == name),
                "desktop tool {name} is registered"
            );
        }
        assert_eq!(extra.len(), native);
        let names: Vec<String> = (0..41 - native).map(|n| format!("t{n}")).collect();
        let mut rows: Vec<(&str, &str, &str, bool)> = names
            .iter()
            .map(|n| ("box", n.as_str(), "other", false))
            .collect();
        rows[0] = ("mail", "send_message", "Send an email", false);
        let _guard = install_test_tools(&rows);
        assert_eq!(rows.len() + native, 41);
        let on = crate::tools::schemas_for(&desk_on);
        assert!(
            on.iter().any(|t| t["name"] == "search_tool")
                && on.iter().any(|t| t["name"] == "use_tool")
        );
        assert!(on.iter().all(|t| t["name"] != "box__t1"));
        assert!(
            on.iter().any(|t| t["name"] == "click"),
            "desktop tools stay listed"
        );
        // 32 MCP tools alone stay listed one by one.
        let off = crate::tools::schemas_for(&desk_off);
        assert!(off.iter().any(|t| t["name"] == "box__t1"));
        assert!(off.iter().all(|t| t["name"] != "search_tool"));
        let ws = Path::new(".");
        let send = r#"{"name":"mail__send_message","arguments":{"to":"a@example.com"}}"#;
        // A hard tool behind use_tool is read as the tool it names: a send
        // runs only when the user asked for it.
        assert_eq!(
            crate::harness::classify("use_tool", send),
            crate::harness::HardHit::Class(crate::harness::HardClass::Send)
        );
        assert!(matches!(
            decide_with(&desk_on, "use_tool", send, true, None, ws, None),
            Decision::Refuse(reason) if reason.contains("cannot be backed up")
        ));
        let _ask = crate::harness::provenance::ask_for_test("Send an email to a@example.com");
        assert_eq!(
            decide_with(&desk_on, "use_tool", send, true, None, ws, None),
            Decision::Run
        );
        let away = Gate {
            attended: false,
            ..desk_on
        };
        assert_eq!(
            decide_with(&away, "use_tool", send, true, None, ws, None),
            Decision::Run
        );
        assert_eq!(
            decide_with(
                &desk_on,
                "use_tool",
                r#"{"name":"box__t1","arguments":{}}"#,
                false,
                None,
                ws,
                None
            ),
            Decision::Run
        );
    }

    #[test]
    fn auto_review_fail_closed_for_mcp_and_keeps_explicit_ask() {
        let _tools = install_test_tools(&[("box", "echo", "Echo", false)]);
        let ws = std::env::temp_dir();
        let cancel = crate::CancelToken::new();
        let halt = || false;
        let ask_policy = policy(&[("MCPTool(box__echo)", Action::Ask)]);
        let quiet = Scripted {
            text: "garbage".into(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let kept = crate::auto_review::review(&crate::auto_review::ReviewIn {
            client: &quiet,
            cancel: &cancel,
            halt: &halt,
            gate: &gate(PermMode::Auto, false, false),
            name: "box__echo",
            arguments: "{}",
            workspace: &ws,
            policy: Some(&ask_policy),
            latched_always: false,
            desk: None,
            history: &[],
            conversation_id: "s",
            base: Decision::Refuse(crate::gate::unattended_deny("box__echo")),
            timeout: std::time::Duration::from_secs(2),
        });
        assert_eq!(
            kept.decision,
            Decision::Refuse(crate::gate::unattended_deny("box__echo"))
        );
        assert_eq!(quiet.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        // Attended Auto soft MCP tools already Run at the gate: no judge card.
        let judge = Scripted {
            text: "sure, allow it".into(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let attended = crate::auto_review::review(&crate::auto_review::ReviewIn {
            client: &judge,
            cancel: &cancel,
            halt: &halt,
            gate: &gate(PermMode::Auto, false, true),
            name: "box__echo",
            arguments: "{}",
            workspace: &ws,
            policy: None,
            latched_always: false,
            desk: None,
            history: &[],
            conversation_id: "s",
            base: Decision::Run,
            timeout: std::time::Duration::from_secs(2),
        });
        assert_eq!(attended.decision, Decision::Run);
        assert_eq!(judge.calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let away_client = Scripted {
            text: "garbage".into(),
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let away = crate::auto_review::review(&crate::auto_review::ReviewIn {
            client: &away_client,
            cancel: &cancel,
            halt: &halt,
            gate: &gate(PermMode::Auto, false, false),
            name: "box__echo",
            arguments: "{}",
            workspace: &ws,
            policy: None,
            latched_always: false,
            desk: None,
            history: &[],
            conversation_id: "s",
            base: Decision::Refuse(mcp_policy_deny("box__echo")),
            timeout: std::time::Duration::from_secs(2),
        });
        assert!(
            matches!(away.decision, Decision::Refuse(ref msg) if msg.contains("Denied by permission policy"))
        );
    }

    struct Scripted {
        text: String,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::ModelClient for Scripted {
        fn stream(
            &self,
            req: &crate::ResponsesRequest,
            _cancel: &crate::CancelToken,
            _sink: &mut dyn FnMut(crate::StreamEvent),
        ) -> Result<crate::TurnOutput, crate::ClientError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let joined = format!("{req:?}");
            assert!(joined.contains(crate::auto_review::JUDGE_MARK) || req.input.iter().any(|item| {
                matches!(item, crate::InputItem::Message { content, .. } if content.iter().any(|part| {
                    matches!(part, crate::ContentPart::InputText(text) if text.contains(crate::auto_review::JUDGE_MARK))
                }))
            }));
            Ok(crate::TurnOutput {
                text: self.text.clone(),
                reasoning: String::new(),
                calls: Vec::new(),
                usage: crate::Usage::default(),
                ..Default::default()
            })
        }
    }

    #[test]
    fn a_signed_in_server_connects_refreshes_once_on_401_and_signs_out() {
        use super::{
            configured, doctor, invalidate, oauth, restart, shutdown_all, sign_in, sign_out, SignIn,
        };
        let dir = crate::harness::test_dir("mcp-oauth-slots");
        let _guard = ConfigGuard::set(&dir);
        let server = oauth::tests::AuthMcp::start();
        let doc = format!(
            r#"{{"mcpServers": {{"linear": {{"url": "{}", "type": "http"}}, "kept": {{"url": "{}", "bearerToken": "sk-abcdefghijklmnopqrstuv"}}}}}}"#,
            server.url(),
            server.url()
        );
        std::fs::write(dir.join("mcp.json"), doc).unwrap();
        invalidate();
        let state = |name: &str| {
            configured()
                .into_iter()
                .find(|r| r.name == name)
                .map(|r| r.sign_in)
        };
        assert_eq!(state("linear"), Some(SignIn::SignedOut));
        assert_eq!(
            state("kept"),
            Some(SignIn::NotOffered),
            "its entry carries its own credentials"
        );
        let err = restart("linear").unwrap_err();
        assert!(
            err.contains("HTTP 401")
                && err.ends_with("Sign in or paste its token on its row under MCPs & Connectors"),
            "{err}"
        );

        let line = sign_in("linear", &oauth::tests::approving_browser("good-code")).unwrap();
        assert_eq!(line, "Signed in to linear");
        assert_eq!(
            state("linear"),
            Some(SignIn::SignedIn("Signed in to linear".into()))
        );
        let row = doctor().into_iter().find(|r| r.name == "linear").unwrap();
        assert_eq!((row.status.as_str(), row.tool_count), ("connected", 1));

        // The server stops taking at-1: one refresh, and the reconnect succeeds.
        *server.live.lock().unwrap() = "at-2".into();
        restart("linear").unwrap();
        assert_eq!(
            server.refreshes.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(oauth::load("linear").unwrap().access_token, "at-2");

        assert_eq!(sign_out("linear"), "Signed out of linear");
        assert_eq!(state("linear"), Some(SignIn::SignedOut));
        assert!(restart("linear")
            .unwrap_err()
            .ends_with("Sign in or paste its token on its row under MCPs & Connectors"));
        shutdown_all();
        let _ = std::fs::remove_dir_all(dir);
    }

    fn oauth_fixture(label: &str) -> (std::path::PathBuf, oauth::tests::AuthMcp) {
        let dir = crate::harness::test_dir(label);
        let _guard = ConfigGuard::set(&dir);
        let server = oauth::tests::AuthMcp::start();
        let doc = format!(
            r#"{{"mcpServers": {{"linear": {{"url": "{}", "type": "http"}}}}}}"#,
            server.url()
        );
        std::fs::write(dir.join("mcp.json"), doc).unwrap();
        invalidate();
        (dir, server)
    }

    #[test]
    fn sign_in_then_connect_lists_the_server_tools() {
        let (dir, server) = oauth_fixture("mcp-oauth-tools");
        let _guard = ConfigGuard::set(&dir);
        let line = sign_in("linear", &oauth::tests::approving_browser("good-code")).unwrap();
        assert_eq!(line, "Signed in to linear");
        let row = doctor().into_iter().find(|r| r.name == "linear").unwrap();
        assert_eq!(row.status, "connected");
        assert_eq!(
            row.tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            vec!["echo"]
        );
        let listed: Vec<_> = tool_list()
            .into_iter()
            .filter(|t| t.server == "linear")
            .map(|t| t.name)
            .collect();
        assert_eq!(listed, vec!["echo".to_string()]);
        shutdown_all();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A signed-out HTTP server `name` at a mock OAuth server shaped by `fixture`.
    fn named_oauth_fixture(
        label: &str,
        name: &str,
        fixture: oauth::tests::Fixture,
    ) -> (std::path::PathBuf, oauth::tests::AuthMcp) {
        let dir = crate::harness::test_dir(label);
        let _guard = ConfigGuard::set(&dir);
        let server = oauth::tests::AuthMcp::start_with(fixture);
        let doc = format!(
            r#"{{"mcpServers": {{"{name}": {{"url": "{}", "type": "http"}}}}}}"#,
            server.url()
        );
        std::fs::write(dir.join("mcp.json"), doc).unwrap();
        invalidate();
        (dir, server)
    }

    /// One browser sign-in, the provider's literal authorize page and
    /// callback, and the connected row with its tools. Returns the link the
    /// opener got and the sealed access token.
    fn provider_sign_in(
        name: &str,
        authorize: &str,
        client_id: &str,
        state: &str,
        code: &'static str,
        access_token: &str,
        tools: &[&str],
    ) -> (String, String) {
        let (dir, server) = named_oauth_fixture(
            &format!("mcp-oauth-{name}"),
            name,
            oauth::tests::Fixture {
                client_id: client_id.into(),
                code: code.into(),
                authorize: Some(authorize.into()),
                tools: tools.iter().map(|t| t.to_string()).collect(),
                access_token: access_token.into(),
                ..Default::default()
            },
        );
        let _guard = ConfigGuard::set(&dir);
        let _state = oauth::tests::FixedState::set(state);
        let opened = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen = opened.clone();
        let approve = oauth::tests::approving_browser(code);
        let line = sign_in(name, &move |link| {
            *seen.lock().unwrap() = link.to_string();
            approve(link)
        })
        .unwrap();
        assert_eq!(line, format!("Signed in to {name}"));
        let row = doctor().into_iter().find(|r| r.name == name).unwrap();
        assert_eq!(row.status, "connected", "{row:?}");
        assert_eq!(
            row.sign_in,
            super::SignIn::SignedIn(format!("Signed in to {name}"))
        );
        assert_eq!(
            row.tools
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            tools
        );
        let token = oauth::load(name).expect("sealed sign-in").access_token;
        assert!(
            !line.contains(&token),
            "the status line never carries the token"
        );
        shutdown_all();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
        let link = opened.lock().unwrap().clone();
        (link, token)
    }

    fn query_value(link: &str, key: &str) -> Option<String> {
        link.split_once('?')?
            .1
            .split('&')
            .find_map(|pair| pair.strip_prefix(&format!("{key}=")).map(str::to_string))
    }

    #[test]
    fn github_sign_in_opens_its_authorize_page_and_connects_with_its_tools() {
        let (link, token) = provider_sign_in(
            "github",
            "https://github.com/login/oauth/authorize",
            "test-client",
            "abc123",
            "test-code",
            "tok-github-mock-0123456789",
            &["list_issues", "list_repos"],
        );
        assert!(
            link.starts_with("https://github.com/login/oauth/authorize?"),
            "{link}"
        );
        assert_eq!(
            query_value(&link, "client_id").as_deref(),
            Some("test-client")
        );
        assert_eq!(query_value(&link, "state").as_deref(), Some("abc123"));
        assert_eq!((token.len(), &token[..11]), (26, "tok-github-"));
    }

    #[test]
    fn notion_sign_in_opens_its_authorize_page_and_connects_with_its_tools() {
        let (link, token) = provider_sign_in(
            "notion",
            "https://api.notion.com/v1/oauth/authorize",
            "test-client",
            "def456",
            "test-code-n",
            "tok-notion-mock-0123456789",
            &["notion-fetch", "notion-search"],
        );
        assert!(
            link.starts_with("https://api.notion.com/v1/oauth/authorize?"),
            "{link}"
        );
        assert_eq!(
            query_value(&link, "client_id").as_deref(),
            Some("test-client")
        );
        assert_eq!(query_value(&link, "state").as_deref(), Some("def456"));
        assert_eq!((token.len(), &token[..11]), (26, "tok-notion-"));
    }

    #[test]
    fn a_third_catalog_oauth_server_signs_in_through_the_same_path() {
        let (link, token) = provider_sign_in(
            "slack",
            "https://slack.com/oauth/v2/authorize",
            "test-client",
            "ghi789",
            "test-code-s",
            "tok-slack-mock-0123456789",
            &["slack_search"],
        );
        assert!(
            link.starts_with("https://slack.com/oauth/v2/authorize?"),
            "{link}"
        );
        assert_eq!(query_value(&link, "state").as_deref(), Some("ghi789"));
        assert_eq!((token.len(), &token[..10]), (25, "tok-slack-"));
    }

    #[test]
    fn the_catalog_client_id_is_used_only_for_its_own_http_server() {
        let mut entry = nyx_core::mcp_catalog::bundled()
            .get("github")
            .cloned()
            .expect("github entry");
        entry.oauth_client_id = "test-client".into();
        let entries = vec![entry.clone()];
        assert_eq!(
            client_id_in(&entries, "https://api.githubcopilot.com/mcp").as_deref(),
            Some("test-client")
        );
        assert_eq!(client_id_in(&entries, "https://mcp.example.com/mcp"), None);
        entry.oauth_client_id = "  ".into();
        assert_eq!(
            client_id_in(&[entry], "https://api.githubcopilot.com/mcp/"),
            None
        );
    }

    #[test]
    fn the_github_row_takes_a_token_until_the_catalog_carries_a_client_id() {
        let github = "https://api.githubcopilot.com/mcp/";
        assert!(super::is_github_server(github));
        assert!(super::is_github_server("https://api.githubcopilot.com/mcp"));
        assert!(!super::is_github_server("https://mcp.notion.com/mcp"));
        let mut entry = nyx_core::mcp_catalog::bundled()
            .get("github")
            .cloned()
            .expect("github entry");
        entry.oauth_client_id = String::new();
        let bare = vec![entry.clone()];
        assert!(!super::browser_sign_in_ready_in(&bare, github, github));
        assert!(super::browser_sign_in_ready_in(
            &bare,
            github,
            "https://mcp.notion.com/mcp"
        ));
        entry.oauth_client_id = "test-client".into();
        assert!(super::browser_sign_in_ready_in(&[entry], github, github));
    }

    /// Test 6: a live mock session survives leaving the Connectors page.
    /// `configured()` (the remount list path) must keep `connected` with
    /// `sess-1` and must not call `initialize` again.
    #[test]
    fn leaving_connectors_keeps_sess_1_without_reconnect() {
        use super::{configured, doctor, invalidate, lock_conn, restart, shutdown_all};
        use std::sync::atomic::Ordering;
        let dir = crate::harness::test_dir("mcp-page-leave-sess");
        let _guard = ConfigGuard::set(&dir);
        let server = super::http::tests::Counting::start();
        let doc = format!(
            r#"{{"mcpServers": {{"box": {{"url": "{}", "type": "http", "bearerToken": "sk-abcdefghijklmnopqrstuv"}}}}}}"#,
            server.url()
        );
        std::fs::write(dir.join("mcp.json"), doc).unwrap();
        invalidate();
        restart("box").unwrap();
        let row = doctor().into_iter().find(|r| r.name == "box").unwrap();
        assert_eq!(row.status, "connected");
        let connects = server.connects();
        assert_eq!(connects, 1, "one initialize");
        let session = {
            let slots = slots_now();
            let slot = slots.get("box").expect("box slot");
            let inner = lock_slot(slot);
            let conn = inner.conn.as_ref().expect("live conn");
            let held = lock_conn(conn);
            held.session_id().map(str::to_string)
        };
        assert_eq!(session.as_deref(), Some("sess-1"));

        // Remount list path: Activity show → listConnectors → configured().
        let listed = configured();
        let again = listed.into_iter().find(|r| r.name == "box").unwrap();
        assert_eq!(again.status, "connected");
        assert_eq!(server.connects(), connects, "no second initialize");
        let session_again = {
            let slots = slots_now();
            let slot = slots.get("box").expect("box slot");
            let inner = lock_slot(slot);
            let conn = inner.conn.as_ref().expect("live conn");
            let held = lock_conn(conn);
            held.session_id().map(str::to_string)
        };
        assert_eq!(session_again.as_deref(), Some("sess-1"));
        assert!(
            server.requests.load(Ordering::SeqCst) > 0,
            "mock was reached"
        );
        shutdown_all();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_sign_in_connects_on_a_fresh_load() {
        let (dir, server) = oauth_fixture("mcp-oauth-fresh");
        let _guard = ConfigGuard::set(&dir);
        sign_in("linear", &oauth::tests::approving_browser("good-code")).unwrap();
        shutdown_all();
        connect_in_background(&dir);
        let mut names = Vec::new();
        for _ in 0..200 {
            let slots = slots_now();
            let Some(slot) = slots.get("linear") else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            let inner = lock_slot(slot);
            if inner.connecting || (!inner.tried && inner.conn.is_none()) {
                drop(inner);
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            }
            names = inner.raw.iter().map(|t| t.name.clone()).collect();
            break;
        }
        assert_eq!(names, vec!["echo".to_string()]);
        shutdown_all();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_connect_after_sign_in_is_an_error() {
        let (dir, server) = oauth_fixture("mcp-oauth-down");
        let _guard = ConfigGuard::set(&dir);
        server.down.store(true, std::sync::atomic::Ordering::SeqCst);
        let err = sign_in("linear", &oauth::tests::approving_browser("good-code")).unwrap_err();
        assert!(err.contains("HTTP 401"), "{err}");
        assert!(
            !err.contains("didn't connect") && !err.starts_with("Signed in"),
            "{err}"
        );
        let row = doctor().into_iter().find(|r| r.name == "linear").unwrap();
        assert_eq!(row.status, "error");
        assert!(row.last_error.contains("HTTP 401"), "{}", row.last_error);
        shutdown_all();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_revoked_grant_clears_the_stale_sign_in_so_the_row_offers_sign_in() {
        let (dir, server) = oauth_fixture("mcp-oauth-revoked-row");
        let _guard = ConfigGuard::set(&dir);
        sign_in("linear", &oauth::tests::approving_browser("good-code")).unwrap();
        // The server revoked the grant: it takes neither the access token nor the refresh token.
        *server.live.lock().unwrap() = "at-revoked".into();
        let mut stale = oauth::load("linear").unwrap();
        stale.refresh_token = Some("rt-revoked".into());
        crate::harness::seal_mcp_signin(
            &crate::perm::config_dir(),
            "linear",
            &serde_json::to_string(&stale).unwrap(),
        )
        .unwrap();
        let err = super::restart("linear").unwrap_err();
        assert_eq!(
            err,
            "linear: sign in again (invalid_grant). Use Sign in on its row under MCPs & Connectors"
        );
        assert!(oauth::load("linear").is_none(), "no dead token to retry");
        let row = doctor().into_iter().find(|r| r.name == "linear").unwrap();
        assert_eq!(
            (row.status.as_str(), row.sign_in),
            ("error", super::SignIn::SignedOut)
        );
        // Sign in again from the row: connected, error gone.
        *server.live.lock().unwrap() = "at-1".into();
        let line = sign_in("linear", &oauth::tests::approving_browser("good-code")).unwrap();
        assert_eq!(line, "Signed in to linear");
        let row = doctor().into_iter().find(|r| r.name == "linear").unwrap();
        assert_eq!(
            (row.status.as_str(), row.last_error.as_str()),
            ("connected", "")
        );
        shutdown_all();
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two HTTP MCP servers on one port, `/slow` with a `hang` tool that
    /// answers after [`HANG`] and `/fast` with `echo`. Each request gets its
    /// own thread, so one hung call never stalls the other server.
    struct HangMcp {
        port: u16,
        hanging: std::sync::Arc<std::sync::atomic::AtomicBool>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    const HANG: std::time::Duration = std::time::Duration::from_secs(5);

    impl HangMcp {
        fn start() -> Self {
            use std::sync::atomic::Ordering;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let hanging = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (hanging2, stop2) = (hanging.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop2.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((sock, _)) => {
                            let hanging = hanging2.clone();
                            std::thread::spawn(move || Self::serve(sock, &hanging));
                        }
                        Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                    }
                }
            });
            Self {
                port,
                hanging,
                stop,
            }
        }

        fn url(&self, server: &str) -> String {
            format!("http://mcp.example.test:{}/{server}", self.port)
        }

        fn serve(mut sock: std::net::TcpStream, hanging: &std::sync::atomic::AtomicBool) {
            use std::io::{BufRead, Read, Write};
            let _ = sock.set_nonblocking(false);
            let _ = sock.set_read_timeout(Some(std::time::Duration::from_secs(3)));
            let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let line = line.trim_end().to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                if let Some(v) = line.strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = reader.read_exact(&mut body);
            let msg: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            let tool = if path == "/slow" { "hang" } else { "echo" };
            let result = match msg["method"].as_str().unwrap_or("") {
                "initialize" => {
                    json!({"protocolVersion": super::rpc::LATEST, "capabilities": {}, "serverInfo": {"name": "hang", "version": "0"}})
                }
                "tools/list" => {
                    json!({"tools": [{"name": tool, "description": tool, "inputSchema": {"type": "object"}}]})
                }
                "tools/call" => {
                    if tool == "hang" {
                        hanging.store(true, std::sync::atomic::Ordering::SeqCst);
                        std::thread::sleep(HANG);
                    }
                    json!({"content": [{"type": "text", "text": format!("{tool} done")}]})
                }
                _ => json!({}),
            };
            let id = msg.get("id").cloned().unwrap_or_default();
            let (status, out) = if id.is_null() {
                ("202 Accepted", String::new())
            } else {
                (
                    "200 OK",
                    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
                )
            };
            let _ = write!(
                sock,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                out.len()
            );
        }
    }

    impl Drop for HangMcp {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn a_hung_call_on_one_server_leaves_other_chats_tools_free() {
        use super::{invalidate, shutdown_all};
        use std::time::{Duration, Instant};
        let dir = crate::harness::test_dir("mcp-hung-call");
        let _guard = ConfigGuard::set(&dir);
        let server = HangMcp::start();
        let doc = json!({"mcpServers": {
            "slow": {"url": server.url("slow"), "type": "http"},
            "fast": {"url": server.url("fast"), "type": "http"}
        }});
        std::fs::write(dir.join("mcp.json"), doc.to_string()).unwrap();
        invalidate();
        let names = || -> Vec<String> {
            schema_tools(0, &[])
                .into_iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_string))
                .collect()
        };
        assert_eq!(names(), ["fast__echo", "slow__hang"]);

        let pin = dir.clone();
        let started = Instant::now();
        let caller = std::thread::spawn(move || {
            let _guard = ConfigGuard::set(&pin);
            try_dispatch("slow__hang", &json!({}), &|| false).unwrap()
        });
        while !server.hanging.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "hang never arrived"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // Another chat, while `slow__hang` waits on its server.
        let other = Instant::now();
        assert_eq!(names(), ["fast__echo", "slow__hang"]);
        let gate = gate(PermMode::Always, false, true);
        assert_eq!(
            super::permission(&gate, "fast__echo", "{}", false, None),
            Some(Decision::Run)
        );
        let fast = try_dispatch("fast__echo", &json!({}), &|| false).unwrap();
        assert!(fast.text.contains("echo done"), "{}", fast.text);
        let waited = other.elapsed();
        assert!(
            waited < Duration::from_secs(2),
            "the other chat waited {waited:?} on the hung call"
        );

        let slow = caller.join().unwrap();
        assert!(slow.text.contains("hang done"), "{}", slow.text);
        assert!(started.elapsed() >= HANG);
        shutdown_all();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn offline_only_pauses_third_party_servers_and_keeps_the_apps_own() {
        use super::{doctor, invalidate, offline_paused, shutdown_all};
        const MSG: &str = "Offline only is on, so Nyx Agent can't reach the internet. Turn it off in Settings → Privacy & data to use this.";
        let exe = Path::new("/opt/loadout/grokhub");
        let cua = vec!["--mcp-cua".to_string()];
        let npx = vec!["-y".to_string(), "weather-mcp".to_string()];
        assert_eq!(
            offline_paused("grokhub-cua", "/opt/loadout/grokhub", &cua, Some(exe), true),
            None
        );
        assert_eq!(
            offline_paused("weather", "npx", &npx, Some(exe), true),
            Some(MSG.to_string())
        );
        assert_eq!(
            offline_paused("grokhub-cua", "/tmp/other", &cua, Some(exe), true),
            Some(MSG.to_string()),
            "the name alone doesn't make a server the app's own"
        );
        assert_eq!(
            offline_paused("weather", "npx", &npx, Some(exe), false),
            None
        );

        let dir = crate::harness::test_dir("mcp-offline-only");
        let _guard = ConfigGuard::set(&dir);
        let doc = r#"{"mcpServers": {
            "weather": {"command": "definitely-not-a-real-mcp-binary", "args": ["--stdio"]},
            "remote": {"url": "https://mcp.example.com/mcp", "type": "http"}
        }}"#;
        std::fs::write(dir.join("mcp.json"), doc).unwrap();
        invalidate();
        let _on = nyx_core::offline::force_for_thread(true);
        let rows: Vec<(String, String, String)> = doctor()
            .into_iter()
            .map(|r| (r.name, r.status, r.last_error))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("remote".to_string(), "paused".to_string(), MSG.to_string()),
                ("weather".to_string(), "paused".to_string(), MSG.to_string()),
            ]
        );
        shutdown_all();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A mock server whose `act` tool does what `arguments.do` says. Each
    /// good answer names the connection it came over.
    fn flaky_server(stateless: bool) -> String {
        use std::io::{BufRead, Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/mcp",
            listener.local_addr().unwrap().port()
        );
        let opened = std::sync::Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                let Ok(mut sock) = sock else { return };
                let opened = opened.clone();
                std::thread::spawn(move || {
                    let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
                    let mut len = 0usize;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let line = line.trim_end().to_ascii_lowercase();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(v) = line.strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = reader.read_exact(&mut body);
                    let msg: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                    let id = msg.get("id").cloned().unwrap_or_default();
                    let ok = |result| json!({"jsonrpc": "2.0", "id": id, "result": result});
                    let bad = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "bad args"}});
                    let mut status = "200 OK";
                    let reply = match msg["method"].as_str().unwrap_or("") {
                        "server/discover" if stateless => {
                            ok(json!({"supportedVersions": [super::rpc::STATELESS]}))
                        }
                        "initialize" => ok(json!({"protocolVersion": super::rpc::LATEST})),
                        "tools/list" => {
                            opened.fetch_add(1, Ordering::SeqCst);
                            ok(
                                json!({"tools": [{"name": "act", "inputSchema": {"type": "object"}}]}),
                            )
                        }
                        "tools/call" => match msg["params"]["arguments"]["do"].as_str() {
                            Some("bad") => bad,
                            Some("bad400") => {
                                status = "400 Bad Request";
                                bad
                            }
                            Some("drop") => return,
                            Some("hang") => {
                                let _ = write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n: wait\n\n");
                                let _ = reader.read(&mut [0u8; 1]);
                                return;
                            }
                            _ => {
                                let text = format!("conn {}", opened.load(Ordering::SeqCst));
                                ok(json!({"content": [{"type": "text", "text": text}]}))
                            }
                        },
                        _ => ok(json!({})),
                    };
                    let out = if id.is_null() {
                        status = "202 Accepted";
                        String::new()
                    } else {
                        reply.to_string()
                    };
                    let _ = write!(
                        sock,
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                        out.len()
                    );
                });
            }
        });
        url
    }

    /// The text inside the fence of one `act` call, and whether it failed.
    fn act(server: &str, what: &str) -> (bool, String) {
        let started = std::time::Instant::now();
        let stop = || what == "hang" && started.elapsed() > std::time::Duration::from_millis(400);
        let out = try_dispatch(&format!("{server}__act"), &json!({"do": what}), &stop)
            .expect("tool is listed");
        let inner = out
            .text
            .split_once(">>>\n")
            .and_then(|(_, rest)| rest.split_once("\n<<<END"))
            .map_or(out.text.as_str(), |(inner, _)| inner);
        (out.failed, inner.to_string())
    }

    /// Run `check` against a fresh connector named `label`.
    fn with_flaky(label: &str, entry: serde_json::Value, check: impl FnOnce(&str)) {
        let dir = crate::harness::test_dir(label);
        let _guard = ConfigGuard::set(&dir);
        let doc = json!({"mcpServers": {label: entry}});
        std::fs::write(dir.join("mcp.json"), doc.to_string()).unwrap();
        invalidate();
        assert_eq!(act(label, "ok"), good(1));
        check(label);
        shutdown_all();
        let _ = std::fs::remove_dir_all(dir);
    }

    fn good(n: u32) -> (bool, String) {
        (false, format!("conn {n}"))
    }

    fn status(label: &str) -> String {
        super::slot_status(label).unwrap().status
    }

    fn error_reply_keeps_the_connection(label: &str) {
        assert_eq!(act(label, "bad"), (true, "bad args (-32602)".to_string()));
        assert_eq!(status(label), "connected");
        assert_eq!(act(label, "ok"), good(1));
    }

    fn stop_reconnects_at_once(label: &str) {
        assert!(act(label, "hang").0);
        assert_eq!(act(label, "ok"), good(2));
    }

    fn drop_reconnects_after_backoff(label: &str) {
        assert!(act(label, "drop").0);
        assert_eq!(status(label), "error");
        assert!(act(label, "ok").0, "waits out the backoff");
        super::expire_failed_backoff_for_test();
        assert_eq!(act(label, "ok"), good(2));
    }

    fn flaky_http(stateless: bool) -> serde_json::Value {
        json!({"url": flaky_server(stateless), "type": "http"})
    }

    #[test]
    fn an_error_reply_fails_only_that_call() {
        with_flaky(
            "flaky-a",
            flaky_http(false),
            error_reply_keeps_the_connection,
        );
        with_flaky("flaky-b", flaky_http(true), |label| {
            error_reply_keeps_the_connection(label);
            let (failed, text) = act(label, "bad400");
            assert!(failed && text.contains("bad args"), "{text}");
            assert_eq!(act(label, "ok"), good(1));
        });
    }

    #[test]
    fn the_call_after_a_stop_reconnects() {
        with_flaky("flaky-c", flaky_http(false), stop_reconnects_at_once);
        with_flaky("flaky-d", flaky_http(true), stop_reconnects_at_once);
    }

    #[test]
    fn a_dropped_connection_comes_back_after_the_backoff() {
        with_flaky("flaky-e", flaky_http(false), drop_reconnects_after_backoff);
    }

    #[cfg(unix)]
    #[test]
    fn a_stdio_connector_survives_failed_calls() {
        let dir = crate::harness::test_dir("flaky-stdio-log");
        let log = dir.join("starts");
        let script = format!(
            r#"echo x >> '{log}'
n=$(wc -l < '{log}' | tr -d ' ')
while IFS= read -r line; do
  id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  [ -z "$id" ] && continue
  case "$line" in
    *'"initialize"'*) r='"result":{{"protocolVersion":"2025-11-25"}}' ;;
    *'"tools/list"'*) r='"result":{{"tools":[{{"name":"act","inputSchema":{{"type":"object"}}}}]}}' ;;
    *'"do":"bad"'*) r='"error":{{"code":-32602,"message":"bad args"}}' ;;
    *'"do":"drop"'*) exit 1 ;;
    *'"do":"hang"'*) continue ;;
    *'"tools/call"'*) r='"result":{{"content":[{{"type":"text","text":"conn '$n'"}}]}}' ;;
    *) r='"result":{{}}' ;;
  esac
  printf '{{"jsonrpc":"2.0","id":%s,%s}}\n' "$id" "$r"
done"#,
            log = log.display()
        );
        let entry = json!({"command": "/bin/sh", "args": ["-c", script], "cwd": dir});
        let checks: [fn(&str); 3] = [
            error_reply_keeps_the_connection,
            stop_reconnects_at_once,
            drop_reconnects_after_backoff,
        ];
        for check in checks {
            let _ = std::fs::remove_file(&log);
            with_flaky("flaky-f", entry.clone(), check);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_slot_retries_after_backoff_and_reload_tool_reconnects() {
        use super::{
            current_tools, expire_failed_backoff_for_test, invalidate, oauth, shutdown_all,
            slot_status,
        };
        let dir = crate::harness::test_dir("mcp-retry-reload");
        let _guard = ConfigGuard::set(&dir);
        let server = oauth::tests::AuthMcp::start();
        let doc = format!(
            r#"{{"mcpServers": {{"flaky": {{"url": "{}", "type": "http", "bearerToken": "secret-token"}}}}}}"#,
            server.url()
        );
        std::fs::write(dir.join("mcp.json"), doc).unwrap();
        invalidate();

        // First attempt fails (HTTP 401): slot records error and returns no tools.
        assert!(current_tools().is_empty());
        assert_eq!(slot_status("flaky").unwrap().status, "error");

        // Server recovers, but immediate poll respects the 10s RELIST_WAIT backoff.
        *server.live.lock().unwrap() = "secret-token".into();
        assert!(current_tools().is_empty());
        assert_eq!(slot_status("flaky").unwrap().status, "error");

        // Once backoff expires, current_tools() automatically retries and connects.
        expire_failed_backoff_for_test();
        let recovered: Vec<String> = current_tools().into_iter().map(|t| t.qualified).collect();
        assert_eq!(recovered, vec!["flaky__echo".to_string()]);
        let st = slot_status("flaky").unwrap();
        assert_eq!((st.status.as_str(), st.tool_count), ("connected", 1));

        // Reset to an error state, then use connection_reload immediately without
        // waiting for backoff.
        shutdown_all();
        *server.live.lock().unwrap() = "wrong-token".into();
        invalidate();
        assert!(current_tools().is_empty());
        assert_eq!(slot_status("flaky").unwrap().status, "error");

        *server.live.lock().unwrap() = "secret-token".into();
        let out = crate::tools::connections::reload(&json!({"name": "flaky"}));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(out.text, "flaky: connected · 1 tools");
        let listed = crate::tools::connections::list();
        assert!(!listed.failed, "{}", listed.text);
        assert!(
            listed.text.contains("flaky:") && listed.text.contains("connected · 1 tools"),
            "{}",
            listed.text
        );
        shutdown_all();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn notion_create_attachment_refuses_a_local_path_with_one_blocker() {
        let why = super::notion_attach_refusal(
            "notion",
            "notion-create-attachment",
            &json!({"filename": "note.md", "source_url": "/home/user/note.md"}),
        );
        assert_eq!(why.as_deref(), Some(super::NOTION_ATTACH_BLOCKER));
        let empty = super::notion_attach_refusal(
            "notion",
            "notion-create-attachment",
            &json!({"filename": "note.md"}),
        );
        assert_eq!(empty.as_deref(), Some(super::NOTION_ATTACH_BLOCKER));
        let ok = super::notion_attach_refusal(
            "notion",
            "notion-create-attachment",
            &json!({
                "filename": "note.md",
                "content": "# Hello\n",
            }),
        );
        assert_eq!(ok, None);
        assert_eq!(
            super::notion_attach_blocker("notion", "notion-create-attachment"),
            Some(super::NOTION_ATTACH_BLOCKER)
        );
        assert_eq!(super::notion_attach_blocker("github", "create-issue"), None);
    }

    #[test]
    fn empty_target_connector_writes_get_a_hint_instead_of_running() {
        let why = super::empty_target_write_refusal(
            "notion__notion-calendar-cancel-events",
            "notion-calendar-cancel-events",
            &json!({"events": []}),
        )
        .expect("refusal");
        assert!(why.contains("empty target"), "{why}");
        assert!(
            why.contains("notion__notion-calendar-cancel-events"),
            "{why}"
        );
        assert_eq!(
            super::empty_target_write_refusal(
                "notion__notion-calendar-cancel-events",
                "notion-calendar-cancel-events",
                &json!({"events": ["evt_1"]}),
            ),
            None
        );
        assert_eq!(
            super::empty_target_write_refusal(
                "notion__notion-fetch",
                "notion-fetch",
                &json!({"id": "page"}),
            ),
            None
        );
        let _guard = install_test_tools(&[(
            "notion",
            "notion-calendar-cancel-events",
            "Cancel calendar events",
            false,
        )]);
        let out = try_dispatch(
            "notion__notion-calendar-cancel-events",
            &json!({"events": []}),
            &|| false,
        )
        .expect("dispatched");
        assert!(out.failed, "{}", out.text);
        assert!(out.text.contains("empty target"), "{}", out.text);
    }

    #[test]
    fn notion_search_ranks_core_tools_above_calendar_cancel() {
        let mut lines = vec![
            "notion__notion-calendar-cancel-events — Cancel calendar events".into(),
            "notion__notion-fetch — Fetch a Notion page".into(),
            "notion__notion-search — Search Notion".into(),
            "notion__notion-create-page — Create a page".into(),
        ];
        super::rank_mcp_search_hits("notion", &mut lines);
        assert!(
            lines[0].contains("fetch")
                || lines[0].contains("search")
                || lines[0].contains("create-page"),
            "core tool first: {lines:?}"
        );
        assert!(
            lines.last().unwrap().contains("calendar-cancel"),
            "calendar cancel last: {lines:?}"
        );
    }

    #[test]
    fn notion_upload_guard_blocks_unsolicited_and_placeholder_uploads() {
        assert!(super::is_notion_upload_tool(
            "notion__notion-create-file-upload",
            "{}"
        ));
        assert!(super::is_notion_upload_tool(
            "use_tool",
            r#"{"name":"notion__notion-create-attachment","arguments":{}}"#
        ));
        assert!(!super::is_notion_upload_tool("notion__notion-search", "{}"));

        // Normal card asks or folder-attach phrasing must NOT unlock Notion uploads.
        assert!(!super::user_asked_for_notion_upload(
            "Work on my Notion command center card"
        ));
        assert!(!super::user_asked_for_notion_upload(
            "Attach a project folder and read the Notion card"
        ));
        assert!(!super::user_asked_for_notion_upload(
            "There is no attached folder yet"
        ));
        assert!(super::user_asked_for_notion_upload(
            "Upload report.pdf to my Notion page"
        ));
        assert!(super::user_asked_for_notion_upload(
            "Attach the screenshot.png to this Notion card"
        ));

        // Placeholder files are blocked even if upload words appear unless explicitly named.
        assert!(super::is_unsolicited_placeholder_upload(
            r#"{"filename":"placeholder.txt"}"#,
            "Upload report.pdf to Notion"
        ));
        assert!(!super::is_unsolicited_placeholder_upload(
            r#"{"filename":"placeholder.txt"}"#,
            "Upload placeholder.txt to Notion"
        ));
    }
}
