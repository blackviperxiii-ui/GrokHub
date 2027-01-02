// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

//! Native MCP server file. Only `mcpServers` / `mcp_servers` definitions are kept.
//! A credential-looking file name is refused before it is opened.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::perm::config_dir;

const FILE_NAME: &str = "mcp.json";
/// How long a server may take to start, and one tool call to answer, when
/// its entry does not say.
const STARTUP_TIMEOUT_SECS: u64 = 15;
const TOOL_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDef {
    pub transport: TransportDef,
    pub enabled: bool,
    pub startup_timeout: Duration,
    pub tool_timeout: Duration,
    pub headers: BTreeMap<String, String>,
    /// A token sealed in the cabin (`tokenRef`), added as a bearer header
    /// when the server connects. The entry never holds the value.
    pub token_ref: Option<String>,
    /// A stdio server's env var that gets the sealed `tokenRef` token at
    /// start (`tokenEnv`, e.g. `BRAVE_API_KEY`). The entry never holds it.
    pub token_env: Option<String>,
    /// Raw tool names the Connectors page turned off. Chat never sees them.
    pub disabled_tools: BTreeSet<String>,
    /// When `Some`, only these raw tool names are offered to chat (minus
    /// `disabled_tools`). `None` means no allowlist. An empty set means no
    /// tools. Written by the catalog install picker.
    pub include_tools: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportDef {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<PathBuf>,
    },
    Http {
        url: String,
        sse: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub added: Vec<String>,
    pub skipped: Vec<String>,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        if self.added.is_empty() && self.skipped.is_empty() {
            return "No MCP server definitions found".into();
        }
        let mut parts = Vec::new();
        if !self.added.is_empty() {
            parts.push(format!("Imported {}", self.added.join(", ")));
        }
        if !self.skipped.is_empty() {
            parts.push(format!("Kept existing {}", self.skipped.join(", ")));
        }
        parts.join(". ")
    }
}

pub fn config_file() -> PathBuf {
    config_dir().join(FILE_NAME)
}

pub fn load_servers() -> BTreeMap<String, ServerDef> {
    let text = fs::read_to_string(config_file()).unwrap_or_default();
    servers_from_document(&text).unwrap_or_default()
}

/// User `mcp.json` entries plus enabled, trusted plugin servers. User names win.
/// Plugin documents are already prefixed and are not written back to the file.
pub fn load_servers_for(workspace: &Path) -> BTreeMap<String, ServerDef> {
    let mut out = load_servers();
    for doc in crate::plugins::mcp_documents(workspace) {
        let Ok(extra) = servers_from_document(&doc) else {
            continue;
        };
        for (name, def) in extra {
            out.entry(name).or_insert_with(|| without_saved_key(def));
        }
    }
    out
}

/// Only the user's own `mcp.json` may name a saved key. A plugin's entry
/// never has one (a key cannot be saved under a plugin's name), so the
/// variable it would go in is dropped with it.
fn without_saved_key(mut def: ServerDef) -> ServerDef {
    def.token_ref = None;
    def.token_env = None;
    def
}

/// An imported or pasted entry has no saved key until the user saves one for
/// it, so the key it names is dropped. The variable its key goes in stays,
/// for the key saved later under the entry's own name.
fn without_key_name(mut def: ServerDef) -> ServerDef {
    def.token_ref = None;
    def
}

pub fn import_documents(docs: &[String]) -> Result<ImportReport, String> {
    let mut incoming = BTreeMap::new();
    for doc in docs {
        for (name, def) in servers_from_document(doc)? {
            incoming
                .entry(name)
                .or_insert_with(|| without_key_name(def));
        }
    }
    merge_servers(incoming)
}

pub fn import_paths(paths: &[PathBuf]) -> Result<ImportReport, String> {
    let mut docs = Vec::new();
    for path in paths {
        docs.push(read_mcp_text(path)?);
    }
    import_documents(&docs)
}

pub fn servers_from_document(text: &str) -> Result<BTreeMap<String, ServerDef>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(BTreeMap::new());
    }
    let value: Value =
        serde_json::from_str(text).map_err(|err| format!("MCP config is not JSON: {err}"))?;
    let Some(root) = value.as_object() else {
        return Ok(BTreeMap::new());
    };
    let block = root
        .get("mcpServers")
        .or_else(|| root.get("mcp_servers"))
        .and_then(|item| item.as_object());
    let Some(block) = block else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (name, spec) in block {
        let name = name.trim();
        if name.is_empty() || is_desktop_server(name) {
            continue;
        }
        if let Some(def) = parse_server(spec) {
            out.insert(name.to_string(), def);
        }
    }
    Ok(out)
}

fn merge_servers(incoming: BTreeMap<String, ServerDef>) -> Result<ImportReport, String> {
    let path = config_file();
    let mut existing = load_file_map(&path)?;
    let mut added = Vec::new();
    let mut skipped = Vec::new();
    for (name, def) in incoming {
        if existing.contains_key(&name) {
            skipped.push(name);
            continue;
        }
        if let Some(spec) = server_to_json(&def) {
            existing.insert(name.clone(), spec);
            added.push(name);
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let body = json!({ "mcpServers": existing });
    let text = serde_json::to_string_pretty(&body).map_err(|err| err.to_string())?;
    crate::atomic_write::atomic_write(&path, text.as_bytes()).map_err(|err| err.to_string())?;
    crate::mcp::invalidate();
    Ok(ImportReport { added, skipped })
}

/// The saved servers. A file that can't be read or understood is an error,
/// so a merge never replaces what it holds.
fn load_file_map(path: &Path) -> Result<Map<String, Value>, String> {
    let refuse = |why: String| format!("{FILE_NAME} {why}. Fix the file, then try again.");
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(err) => return Err(refuse(format!("can't be read ({err})"))),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let value: Value =
        serde_json::from_str(&text).map_err(|err| refuse(format!("isn't valid JSON ({err})")))?;
    let Value::Object(mut root) = value else {
        return Err(refuse("doesn't hold a JSON object".into()));
    };
    let key = if root.contains_key("mcpServers") {
        "mcpServers"
    } else {
        "mcp_servers"
    };
    match root.remove(key) {
        Some(Value::Object(servers)) => Ok(servers),
        None | Some(Value::Null) => Ok(Map::new()),
        Some(_) => Err(refuse(format!("has a `{key}` that isn't an object"))),
    }
}

fn server_to_json(def: &ServerDef) -> Option<Value> {
    let mut spec = Map::new();
    match &def.transport {
        TransportDef::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            spec.insert("command".into(), json!(command));
            if !args.is_empty() {
                spec.insert("args".into(), json!(args));
            }
            if !env.is_empty() {
                spec.insert("env".into(), json!(env));
            }
            if let Some(cwd) = cwd {
                spec.insert("cwd".into(), json!(cwd.display().to_string()));
            }
        }
        TransportDef::Http { url, sse } => {
            spec.insert("url".into(), json!(url));
            spec.insert("type".into(), json!(if *sse { "sse" } else { "http" }));
            if !def.headers.is_empty() {
                spec.insert("headers".into(), json!(def.headers));
            }
        }
    }
    if let Some(name) = &def.token_ref {
        spec.insert("tokenRef".into(), json!(name));
    }
    if let Some(var) = &def.token_env {
        spec.insert("tokenEnv".into(), json!(var));
    }
    if !def.enabled {
        spec.insert("enabled".into(), json!(false));
    }
    if !def.disabled_tools.is_empty() {
        spec.insert(
            "disabledTools".into(),
            json!(def.disabled_tools.iter().cloned().collect::<Vec<_>>()),
        );
    }
    if let Some(include) = &def.include_tools {
        spec.insert(
            "includeTools".into(),
            json!(include.iter().cloned().collect::<Vec<_>>()),
        );
    }
    // A timeout the entry set is kept; the default is left out.
    for (key, value, default) in [
        (
            "startup_timeout_sec",
            def.startup_timeout,
            STARTUP_TIMEOUT_SECS,
        ),
        ("tool_timeout_sec", def.tool_timeout, TOOL_TIMEOUT_SECS),
    ] {
        if value.as_secs() != default {
            spec.insert(key.into(), json!(value.as_secs()));
        }
    }
    Some(Value::Object(spec))
}

fn parse_server(spec: &Value) -> Option<ServerDef> {
    let spec = spec.as_object()?;
    let kept = keep_server_fields(spec);
    let enabled = kept
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let startup_timeout = secs_field(
        &kept,
        "startup_timeout_sec",
        "startupTimeoutSec",
        STARTUP_TIMEOUT_SECS,
    );
    let tool_timeout = secs_field(
        &kept,
        "tool_timeout_sec",
        "toolTimeoutSec",
        TOOL_TIMEOUT_SECS,
    );
    let mut headers = string_map(kept.get("headers"));
    if let Some(token) = kept
        .get("bearerToken")
        .or_else(|| kept.get("bearer_token"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        headers
            .entry("Authorization".into())
            .or_insert_with(|| format!("Bearer {token}"));
    }
    let kind = kept
        .get("type")
        .or_else(|| kept.get("transport"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let url = kept
        .get("url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let stdio_command = parse_stdio_command(&kept);
    let sse = matches!(kind.as_str(), "sse" | "sse-legacy" | "legacy-sse");
    let http = sse
        || matches!(
            kind.as_str(),
            "http" | "streamable-http" | "streamable_http"
        );
    let transport = if let Some(url) = url {
        if kind == "stdio" || (!http && !kind.is_empty() && stdio_command.is_some()) {
            return None;
        }
        TransportDef::Http { url, sse }
    } else {
        let (command, args) = stdio_command?;
        TransportDef::Stdio {
            command,
            args,
            env: string_map(kept.get("env")),
            cwd: kept
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        }
    };
    let text_field = |key: &str| {
        kept.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let token_ref = text_field("tokenRef");
    let token_env = text_field("tokenEnv");
    let disabled_tools = string_set(
        kept.get("disabledTools")
            .or_else(|| kept.get("disabled_tools")),
    );
    let include_tools = kept
        .get("includeTools")
        .or_else(|| kept.get("include_tools"))
        .map(|v| string_set(Some(v)));
    Some(ServerDef {
        transport,
        enabled,
        startup_timeout,
        tool_timeout,
        headers,
        token_ref,
        token_env,
        disabled_tools,
        include_tools,
    })
}

fn string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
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
}

fn keep_server_fields(spec: &Map<String, Value>) -> Map<String, Value> {
    const KEYS: &[&str] = &[
        "command",
        "args",
        "env",
        "cwd",
        "url",
        "type",
        "transport",
        "headers",
        "enabled",
        "startup_timeout_sec",
        "startupTimeoutSec",
        "tool_timeout_sec",
        "toolTimeoutSec",
        "bearerToken",
        "bearer_token",
        "tokenRef",
        "tokenEnv",
        "disabledTools",
        "disabled_tools",
        "includeTools",
        "include_tools",
    ];
    let mut out = Map::new();
    for key in KEYS {
        if let Some(value) = spec.get(*key) {
            out.insert((*key).to_string(), value.clone());
        }
    }
    out
}

fn secs_field(spec: &Map<String, Value>, a: &str, b: &str, default: u64) -> Duration {
    let secs = spec
        .get(a)
        .or_else(|| spec.get(b))
        .and_then(|v| v.as_u64())
        .filter(|n| *n > 0)
        .unwrap_or(default);
    Duration::from_secs(secs.min(600))
}

/// `command` as a string plus optional `args`, or a single argv array.
fn parse_stdio_command(spec: &Map<String, Value>) -> Option<(String, Vec<String>)> {
    let extra = string_list(spec.get("args"));
    match spec.get("command")? {
        Value::String(cmd) => {
            let cmd = cmd.trim();
            if cmd.is_empty() {
                return None;
            }
            Some((cmd.to_string(), extra))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .filter_map(|item| {
                    item.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .collect();
            if parts.is_empty() {
                return None;
            }
            let command = parts[0].clone();
            let mut args = parts[1..].to_vec();
            args.extend(extra);
            Some((command, args))
        }
        _ => None,
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn string_map(value: Option<&Value>) -> BTreeMap<String, String> {
    let Some(obj) = value.and_then(|v| v.as_object()) else {
        return BTreeMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| v.as_str().map(|text| (k.clone(), text.to_string())))
        .collect()
}

/// The cabin's own computer-use MCP servers (`nyx-desktop`, Spike-2a `grokhub-cua`). Native chats drive the desktop in-process,
/// behind the desktop switch, Ask, Halt and the lock screen, so this server is never
/// imported or started as an MCP server (that would route around those gates).
pub fn is_desktop_server(name: &str) -> bool {
    let normalized = name.trim().to_ascii_lowercase().replace('_', "-");
    normalized == "grokhub-desktop" || nyx_core::CABIN_CU_SERVERS.contains(&normalized.as_str())
}

pub fn read_mcp_text(path: &Path) -> Result<String, String> {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if forbidden_file_name(name) {
        return Err(format!("refusing to read credential file {name}"));
    }
    fs::read_to_string(path).map_err(|err| err.to_string())
}

fn forbidden_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == concat!("auth", ".json")
        || lower == concat!("secrets", ".json")
        || lower.contains("credential")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
}

pub fn target_label(def: &ServerDef) -> String {
    match &def.transport {
        TransportDef::Stdio { command, args, .. } => {
            if args.is_empty() {
                command.clone()
            } else {
                format!("{command} {}", args.join(" "))
            }
        }
        TransportDef::Http { url, sse } => {
            if *sse {
                format!("sse {url}")
            } else {
                format!("http {url}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_command_accepts_a_string_or_argv_array() {
        let doc = r#"{"mcpServers":{
            "a":{"command":"one","args":["two"]},
            "b":{"command":["three","four","five"]}
        }}"#;
        let servers = servers_from_document(doc).unwrap();
        let a = servers.get("a").unwrap();
        let b = servers.get("b").unwrap();
        match &a.transport {
            TransportDef::Stdio { command, args, .. } => {
                assert_eq!(command, "one");
                assert_eq!(args, &["two".to_string()]);
            }
            _ => panic!("stdio"),
        }
        match &b.transport {
            TransportDef::Stdio { command, args, .. } => {
                assert_eq!(command, "three");
                assert_eq!(args, &["four".to_string(), "five".to_string()]);
            }
            _ => panic!("stdio"),
        }
    }

    #[test]
    fn the_cabin_desktop_server_is_never_loaded_or_imported() {
        let doc = r#"{"mcpServers":{
            "nyx-desktop":{"command":"grokhub","args":["--mcp-desktop"]},
            "GrokHub_Desktop":{"command":"grokhub","args":["--mcp-desktop"]},
            "files":{"command":"files-mcp"}
        }}"#;
        let servers = servers_from_document(doc).unwrap();
        assert_eq!(servers.keys().collect::<Vec<_>>(), vec!["files"]);
        assert!(is_desktop_server("nyx-desktop"));
        assert!(is_desktop_server(" GROKHUB_DESKTOP "));
        assert!(!is_desktop_server("nyx-desktop-extra"));
    }

    #[test]
    fn disabled_tools_round_trip_in_mcp_json() {
        let dir = crate::harness::test_dir("mcp-disabled-tools");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let doc = r#"{"mcpServers":{
            "box":{"command":"box-mcp","disabledTools":["create","delete"]}
        }}"#;
        import_documents(&[doc.to_string()]).unwrap();
        let saved = load_servers();
        let def = saved.get("box").expect("box");
        assert_eq!(
            def.disabled_tools.iter().cloned().collect::<Vec<_>>(),
            vec!["create".to_string(), "delete".to_string()]
        );
        let text = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            file["mcpServers"]["box"]["disabledTools"],
            json!(["create", "delete"])
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn include_tools_round_trip_in_mcp_json() {
        let dir = crate::harness::test_dir("mcp-include-tools");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let doc = r#"{"mcpServers":{
            "wiki":{"url":"https://mcp.example.com/mcp","type":"http","includeTools":["ask","read"]}
        }}"#;
        import_documents(&[doc.to_string()]).unwrap();
        let saved = load_servers();
        let def = saved.get("wiki").expect("wiki");
        assert_eq!(
            def.include_tools
                .as_ref()
                .map(|s| s.iter().cloned().collect::<Vec<_>>()),
            Some(vec!["ask".to_string(), "read".to_string()])
        );
        let text = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            file["mcpServers"]["wiki"]["includeTools"],
            json!(["ask", "read"])
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_import_leaves_an_unreadable_mcp_json_alone() {
        let dir = crate::harness::test_dir("mcp-import-unreadable");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let path = dir.join(FILE_NAME);
        let doc = [r#"{"mcpServers":{"new":{"command":"new-mcp"}}}"#.to_string()];
        let broken: [&[u8]; 4] = [
            br#"{"mcpServers":{"old":{"command":"old-mcp"},}}"#,
            br#"[{"old":{"command":"old-mcp"}}]"#,
            br#"{"mcpServers":["old"]}"#,
            b"{\xff}",
        ];
        for bytes in broken {
            fs::write(&path, bytes).unwrap();
            let err = import_documents(&doc).unwrap_err();
            assert!(err.contains("mcp.json"), "{err}");
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        for blank in ["", " \n", "{}", r#"{"mcpServers":null}"#] {
            fs::write(&path, blank).unwrap();
            assert_eq!(import_documents(&doc).unwrap().added, ["new"]);
            assert_eq!(load_servers().keys().collect::<Vec<_>>(), ["new"]);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_imported_entry_keeps_its_timeouts() {
        let dir = crate::harness::test_dir("mcp-import-timeouts");
        let _guard = crate::perm::ConfigGuard::set(&dir);
        let doc = r#"{"mcpServers":{
            "slow":{"command":"slow-mcp","tool_timeout_sec":3,"startupTimeoutSec":20},
            "web":{"url":"http://127.0.0.1:9/mcp","toolTimeoutSec":90},
            "plain":{"command":"plain-mcp"}
        }}"#;
        import_documents(&[doc.to_string()]).unwrap();
        let saved = load_servers();
        let timeouts = |name: &str| {
            let def = &saved[name];
            (def.startup_timeout.as_secs(), def.tool_timeout.as_secs())
        };
        assert_eq!(timeouts("slow"), (20, 3));
        assert_eq!(timeouts("web"), (15, 90));
        assert_eq!(timeouts("plain"), (15, 60));
        let text = fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let file: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file["mcpServers"]["plain"], json!({"command": "plain-mcp"}));
        let _ = fs::remove_dir_all(dir);
    }
}
