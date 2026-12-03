//! Connectors (cross-platform recode, Phase 3e): the MCP servers in the same
//! `mcp.json` the cabin and the agent loop use. The page lists them, checks
//! them, adds one from the catalog or a pasted config, signs one in, saves
//! its key after an approval card, switches one off and on, reconnects one,
//! signs one out, and disconnects one after an OK.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

use grokhub_agent::harness::{self as hx, ParkRequest};
use grokhub_agent::mcp::{self, DoctorRow, SignIn};
use grokhub_core::mcp_catalog::{self, Catalog, CatalogAuth, CatalogEntry};
use serde::{Deserialize, Serialize};

/// One tool on a connector, for the per-tool on/off switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRow {
    pub name: String,
    /// False when the Connectors page turned it off for chat.
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub name: String,
    /// "connected", "error", "stopped", "not checked" or "disabled".
    pub status: String,
    /// How many tools chat can use (off tools are not counted).
    pub tools: usize,
    pub error: String,
    /// The command or URL the entry runs.
    pub detail: String,
    /// "Signed in to Linear as ada@example.com" when signed in.
    pub account: String,
    /// An HTTP server with no sign-in yet that signs in through the browser.
    pub needs_sign_in: bool,
    /// The GitHub MCP row: it signs in with a pasted GitHub token (Create
    /// token, paste, connect) because GitHub gives no client id to register.
    /// Defaults to false so an older payload still deserializes.
    #[serde(default)]
    pub token_sign_in: bool,
    /// False when the browser Sign in can't start (GitHub's MCP with no
    /// catalog client id), so the row offers no button that can only fail.
    /// Defaults to true so an older payload still offers Sign in.
    #[serde(default = "default_true")]
    pub browser_sign_in: bool,
    /// Set when the server takes a pasted token or key instead of a browser
    /// sign-in and none is saved yet: where to get one, for the token box.
    pub key_hint: Option<String>,
    /// Computer-use servers belong to the desktop and are not disconnected here.
    pub can_disconnect: bool,
    /// False once the switch turned it off; it is listed but never started.
    pub enabled: bool,
    /// Tools from the last Check / connect; empty until then.
    pub tool_rows: Vec<ToolRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changed {
    pub status: String,
    pub rows: Vec<Row>,
}

impl Row {
    /// Why a scheduled job or automation can't use this server, or `None`
    /// when it can.
    pub fn blocked(&self) -> Option<String> {
        let off = !self.enabled || self.status == "disabled";
        if self.key_hint.is_some() {
            Some("needs its token".into())
        } else if self.needs_sign_in {
            Some("needs sign-in".into())
        } else if !off && self.status != "error" {
            None
        } else if !self.error.is_empty() {
            Some(self.error.clone())
        } else if off {
            Some("disabled".into())
        } else {
            Some(self.status.clone())
        }
    }
}

/// The catalog entry a signed-out HTTP server came from when that entry
/// takes a key: matched by the id it was added under or by its URL.
fn key_entry<'a>(catalog: &'a Catalog, r: &DoctorRow) -> Option<&'a CatalogEntry> {
    if r.sign_in != SignIn::SignedOut {
        return None;
    }
    // A signed-out row is HTTP, so its detail is "http <url>" or "sse <url>".
    let url = r
        .detail
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    catalog.entries.iter().find(|e| {
        e.auth == CatalogAuth::Key
            && e.transport == "http"
            && (e.id == r.name || e.url.trim_end_matches('/') == url)
    })
}

/// The URL at the end of an HTTP row's detail ("http <url>" or "sse <url>").
fn detail_url(detail: &str) -> &str {
    detail.rsplit(' ').next().unwrap_or_default()
}

fn row(catalog: &Catalog, r: DoctorRow) -> Row {
    let key_hint = key_entry(catalog, &r).map(|e| e.key_hint.clone());
    let url = detail_url(&r.detail);
    let token_sign_in = mcp::is_github_server(url) && r.status != "disabled";
    let browser_sign_in = mcp::browser_sign_in_ready(url);
    Row {
        token_sign_in,
        browser_sign_in,
        can_disconnect: !mcp::is_desktop_server(&r.name),
        needs_sign_in: key_hint.is_none() && r.sign_in == SignIn::SignedOut,
        key_hint,
        enabled: r.status != "disabled",
        account: match r.sign_in {
            SignIn::SignedIn(line) => line,
            _ => String::new(),
        },
        name: r.name,
        status: r.status,
        tools: r.tool_count,
        error: r.last_error,
        detail: r.detail,
        tool_rows: r
            .tools
            .into_iter()
            .map(|tool| ToolRow {
                name: tool.name,
                enabled: tool.enabled,
            })
            .collect(),
    }
}

fn rows(list: Vec<DoctorRow>) -> Vec<Row> {
    let catalog = current_catalog();
    list.into_iter().map(|r| row(&catalog, r)).collect()
}

/// The entries as configured, without starting any of them.
pub fn list(workspace: &Path) -> Vec<Row> {
    mcp::set_workspace(workspace);
    rows(mcp::configured())
}

/// Starts each enabled server that is not running and pings the rest.
pub fn check(workspace: &Path) -> Vec<Row> {
    mcp::set_workspace(workspace);
    rows(mcp::doctor())
}

pub fn restart(workspace: &Path, name: &str) -> Changed {
    mcp::set_workspace(workspace);
    let status = match mcp::restart(name) {
        Ok(()) => format!("Reconnected {name}"),
        Err(err) => err,
    };
    Changed {
        status,
        rows: rows(mcp::doctor()),
    }
}

pub fn sign_out(workspace: &Path, name: &str) -> Changed {
    mcp::set_workspace(workspace);
    let status = mcp::sign_out(name);
    Changed {
        status,
        rows: rows(mcp::configured()),
    }
}

/// Only after the page asked "Disconnect {name}?" and got a yes.
pub fn disconnect(workspace: &Path, name: &str) -> Result<Changed, String> {
    if mcp::is_desktop_server(name) {
        return Err(format!(
            "{name} belongs to the desktop and stays connected."
        ));
    }
    mcp::set_workspace(workspace);
    let status = mcp::disconnect(name)?;
    Ok(Changed {
        status,
        rows: rows(mcp::configured()),
    })
}

/// One catalog connector for the Add sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogRow {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub category: String,
    pub description: String,
    /// "none", "oauth", "key", "google" or "own".
    pub auth: &'static str,
    /// What the key field asks for, when `auth` is "key".
    pub key_hint: String,
    /// What Add runs or reaches.
    pub target: String,
    pub installed: bool,
    /// Manifest / docs URL for the detail view.
    pub source: String,
    /// What it can reach, in one line.
    pub permissions: String,
    /// Known tool names for the install picker (may be empty).
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    pub rows: Vec<CatalogRow>,
    /// What Refresh did, when it ran.
    pub note: Option<String>,
}

/// A key waiting on its approval card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyCard {
    pub id: String,
    pub name: String,
    /// What the card says, with no key in it.
    pub action: String,
}

fn auth_word(auth: CatalogAuth) -> &'static str {
    match auth {
        CatalogAuth::None => "none",
        CatalogAuth::Oauth => "oauth",
        CatalogAuth::Key => "key",
        CatalogAuth::Google => "google",
        CatalogAuth::Own => "own",
    }
}

/// The registry's newer names and descriptions, after Refresh.
static OVERLAY: Mutex<Option<Catalog>> = Mutex::new(None);

fn current_catalog() -> Catalog {
    OVERLAY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(mcp_catalog::bundled)
}

fn catalog_rows(catalog: &Catalog, installed: &[String]) -> Vec<CatalogRow> {
    catalog
        .entries
        .iter()
        .map(|e| CatalogRow {
            id: e.id.clone(),
            name: e.name.clone(),
            publisher: e.publisher.clone(),
            category: e.category.clone(),
            description: e.description.clone(),
            auth: auth_word(e.auth),
            key_hint: e.key_hint.clone(),
            target: e.target(),
            installed: installed.contains(&e.id),
            source: e.source.clone(),
            permissions: e.permissions.clone(),
            tools: e.tools.clone(),
        })
        .collect()
}

/// The catalog shipped in this build. `refresh` (the user's Refresh click,
/// never on its own) reads newer names and descriptions from the official
/// MCP registry through the guarded fetch; a failure keeps the list.
pub fn catalog(workspace: &Path, refresh: bool) -> CatalogView {
    let note = refresh.then(|| match mcp_catalog::refresh_from_official_registry() {
        Ok((fresh, updated)) => {
            *OVERLAY.lock().unwrap_or_else(|e| e.into_inner()) = Some(fresh);
            if updated > 0 {
                format!(
                    "Updated {updated} connector{} from the official registry.",
                    if updated == 1 { "" } else { "s" }
                )
            } else {
                "The catalog already matches the official registry.".to_string()
            }
        }
        Err(err) => format!("Couldn't refresh the catalog ({err}). Showing the built-in list."),
    });
    let installed: Vec<String> = list(workspace).into_iter().map(|r| r.name).collect();
    CatalogView {
        rows: catalog_rows(&current_catalog(), &installed),
        note,
    }
}

fn catalog_entry(id: &str) -> Result<CatalogEntry, String> {
    current_catalog()
        .get(id)
        .cloned()
        .ok_or_else(|| format!("{id} isn't in the catalog"))
}

/// Add from the catalog. It is written enabled and starts on Check or first
/// use; a key or a sign-in comes after. `include_tools` is the install
/// picker's selection; a full selection (or none) leaves no allowlist.
pub fn add_catalog(
    workspace: &Path,
    id: &str,
    include_tools: Option<Vec<String>>,
) -> Result<Changed, String> {
    let entry = catalog_entry(id)?;
    mcp::set_workspace(workspace);
    let picked = include_tools.as_deref();
    let status = match mcp::install(&entry.id, &entry.config_entry_with_include(picked))? {
        mcp::Installed::Added => match entry.auth {
            CatalogAuth::Key => format!("Added {}. Paste its key to finish", entry.name),
            CatalogAuth::Oauth => format!("Added {}. Sign in to finish", entry.name),
            _ => format!("Added {}", entry.name),
        },
        mcp::Installed::AlreadyThere => format!("{} was already added", entry.name),
    };
    Ok(Changed {
        status,
        rows: rows(mcp::configured()),
    })
}

/// Add every server in a pasted `mcpServers` config. Names already set up
/// are kept as they are.
pub fn add_config(workspace: &Path, text: &str) -> Result<Changed, String> {
    if text.trim().is_empty() {
        return Err("Paste an mcpServers config first.".into());
    }
    mcp::set_workspace(workspace);
    let report = mcp::import_documents(&[text.to_string()])?;
    mcp::invalidate();
    mcp::shutdown_all();
    Ok(Changed {
        status: report.summary(),
        rows: rows(mcp::configured()),
    })
}

/// Turn a server off or back on.
pub fn set_enabled(workspace: &Path, name: &str, on: bool) -> Result<Changed, String> {
    mcp::set_workspace(workspace);
    let status = mcp::set_enabled(name, on)?;
    Ok(Changed {
        status,
        rows: rows(mcp::configured()),
    })
}

/// Turn one tool of a server off or back on for chat.
pub fn set_tool_enabled(
    workspace: &Path,
    name: &str,
    tool: &str,
    on: bool,
) -> Result<Changed, String> {
    mcp::set_workspace(workspace);
    let status = mcp::set_tool_enabled(name, tool, on)?;
    Ok(Changed {
        status,
        rows: rows(mcp::doctor()),
    })
}

/// Only an https sign-in page goes to the browser.
pub fn https_only(url: &str, open: &dyn Fn(&str) -> Result<(), String>) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("That sign-in page isn't https, so it wasn't opened.".into());
    }
    open(url)
}

/// Sign in to an HTTP server in the browser `open` launches, then reconnect.
pub fn sign_in(
    workspace: &Path,
    name: &str,
    open: &dyn Fn(&str) -> Result<(), String>,
) -> Result<Changed, String> {
    mcp::set_workspace(workspace);
    let status = mcp::sign_in(name, &|url| https_only(url, open))?;
    Ok(Changed {
        status,
        rows: rows(mcp::doctor()),
    })
}

/// MCPs & Connectors, GitHub row: save the pasted GitHub token in the
/// keyring, then reconnect the row, which borrows it. When GitHub turns the
/// token down (HTTP 401 or 403) it is removed again, so the row asks for a
/// new one instead of holding a dead token. The token is never returned or
/// logged.
pub fn connect_github(workspace: &Path, name: &str, token: &str) -> Result<Changed, String> {
    if token.trim().is_empty() {
        return Err("Paste a GitHub token first.".into());
    }
    if !list(workspace)
        .iter()
        .any(|r| r.name == name && r.token_sign_in)
    {
        return Err(format!("{name} isn't the GitHub connector."));
    }
    let config = grokhub_agent::perm::config_dir();
    crate::github::save_token(&config, token)?;
    match mcp::restart(name) {
        Ok(()) => Ok(Changed {
            status: format!("Saved the token and connected {name}"),
            rows: rows(mcp::doctor()),
        }),
        Err(err) if err.contains("HTTP 401") || err.contains("HTTP 403") => {
            let _ = crate::github::save_token(&config, "");
            Err("GitHub turned that token down. Check that it hasn't expired and was made with the repo scope, then paste it again.".into())
        }
        Err(err) => Err(err),
    }
}

/// Keys waiting on their card: the waiter thread holds the key, never this map.
type Waiter = (std::path::PathBuf, JoinHandle<Result<String, String>>);
static KEY_WAITERS: Mutex<Option<HashMap<String, Waiter>>> = Mutex::new(None);

/// How long a key card waits before it counts as Deny.
pub const KEY_CARD_WAIT: Duration = hx::APPROVAL_TTL;

/// Post the credentials card for `name`'s key and wait for its answer on a
/// background thread. Approve seals the key and names it in `mcp.json`;
/// Deny, a timeout or a closed app saves nothing. The key is never logged
/// or returned.
pub fn start_key(workspace: &Path, name: &str, key: String) -> Result<KeyCard, String> {
    if key.trim().is_empty() {
        return Err(format!("Type the {name} key first."));
    }
    mcp::set_workspace(workspace);
    if !list(workspace).iter().any(|r| r.name == name) {
        return Err(format!(
            "{name} isn't added yet, so it has nowhere to keep a key."
        ));
    }
    let config = grokhub_agent::perm::config_dir();
    let id = format!("mcp-key-{name}-{}", grokhub_core::pkce::oauth_nonce());
    let action = format!("Save its API key ({name})");
    hx::post_park(
        &config,
        &ParkRequest {
            id: id.clone(),
            path: "E".into(),
            tool: "mcp_connector".into(),
            action: action.clone(),
            class: "credentials".into(),
            ts_ms: grokhub_core::now_ms(),
        },
    )?;
    let waiter = std::thread::spawn({
        let (id, name, config) = (id.clone(), name.to_string(), config.clone());
        move || {
            // The same config folder as the card, on this thread too.
            let _pin = grokhub_agent::perm::ConfigGuard::set(config.clone());
            let ok = hx::wait_park(
                &config,
                &id,
                KEY_CARD_WAIT,
                Duration::from_millis(100),
                &mut || false,
            );
            if !ok {
                return Err(format!("Nothing saved. {name}'s key was denied."));
            }
            mcp::save_key(&name, &key)
        }
    });
    KEY_WAITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(id.clone(), (config, waiter));
    Ok(KeyCard {
        id,
        name: name.to_string(),
        action,
    })
}

/// The card's Save or Deny.
pub fn answer_key(id: &str, approve: bool) -> Result<Changed, String> {
    let (config, waiter) = KEY_WAITERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .remove(id)
        .ok_or("That key card is closed. Type the key again.")?;
    hx::answer_park(&config, id, approve)?;
    let status = match waiter.join() {
        Ok(Ok(line)) => line,
        Ok(Err(err)) => err,
        Err(_) => "Nothing saved.".to_string(),
    };
    Ok(Changed {
        status,
        rows: rows(mcp::configured()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dirs {
        workspace: PathBuf,
        config: PathBuf,
        _guard: grokhub_agent::perm::ConfigGuard,
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            mcp::shutdown_all();
            mcp::invalidate();
        }
    }

    fn dirs(name: &str, servers: serde_json::Value) -> Dirs {
        let root = std::env::temp_dir().join(format!(
            "grokhub-shell-mcp-{name}-{}-{}",
            std::process::id(),
            grokhub_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (config, workspace) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&config).expect("cfg");
        std::fs::create_dir_all(&workspace).expect("ws");
        let guard = grokhub_agent::perm::ConfigGuard::set(&config);
        std::fs::write(
            mcp::config_file(),
            serde_json::json!({ "mcpServers": servers }).to_string(),
        )
        .expect("mcp.json");
        mcp::shutdown_all();
        mcp::invalidate();
        Dirs {
            workspace,
            config,
            _guard: guard,
        }
    }

    fn fake_server() -> serde_json::Value {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/e2e/fake-mcp.mjs");
        serde_json::json!({
            "command": "node",
            "args": [script.to_string_lossy()],
            "startup_timeout_sec": 15,
        })
    }

    #[test]
    fn a_working_server_checks_as_connected_with_its_tool() {
        let d = dirs("ok", serde_json::json!({ "box": fake_server() }));
        let listed = list(&d.workspace);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "box");
        assert_eq!(listed[0].status, "not checked");
        assert!(listed[0].detail.contains("fake-mcp.mjs"), "{:?}", listed[0]);

        let checked = check(&d.workspace);
        assert_eq!(checked[0].status, "connected", "{:?}", checked[0]);
        assert_eq!(checked[0].tools, 1);
        assert_eq!(checked[0].tool_rows.len(), 1);
        assert!(checked[0].tool_rows[0].enabled);
        assert_eq!(checked[0].error, "");
        assert!(!checked[0].needs_sign_in);
        assert!(checked[0].can_disconnect);

        let tool = checked[0].tool_rows[0].name.clone();
        let off = set_tool_enabled(&d.workspace, "box", &tool, false).expect("tool off");
        assert_eq!(off.status, format!("Turned off box's {tool}"));
        assert_eq!(off.rows[0].tools, 0);
        assert!(!off.rows[0].tool_rows[0].enabled);

        let again = restart(&d.workspace, "box");
        assert_eq!(again.status, "Reconnected box");
        assert_eq!(again.rows[0].status, "connected");
        assert_eq!(again.rows[0].tools, 0);
        assert!(!again.rows[0].tool_rows[0].enabled);
    }

    #[test]
    fn a_missing_command_shows_its_error_and_disconnect_removes_it() {
        let d = dirs(
            "bad",
            serde_json::json!({
                "gone": { "command": "/no/such/grokhub-shell-mcp-binary" },
                "box": fake_server(),
            }),
        );
        let checked = check(&d.workspace);
        let gone = checked.iter().find(|r| r.name == "gone").expect("gone");
        assert_eq!(gone.status, "error");
        assert!(!gone.error.is_empty());
        assert_eq!(gone.tools, 0);

        let changed = disconnect(&d.workspace, "gone").expect("disconnect");
        assert_eq!(changed.status, "Disconnected gone");
        assert_eq!(
            changed
                .rows
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["box"]
        );
        let saved = std::fs::read_to_string(d.config.join("mcp.json")).expect("read");
        assert!(!saved.contains("grokhub-shell-mcp-binary"), "{saved}");
        assert!(saved.contains("fake-mcp.mjs"), "{saved}");

        assert_eq!(
            disconnect(&d.workspace, "gone"),
            Err(format!(
                "gone isn't one of {}'s connections",
                grokhub_core::brand::product_name()
            ))
        );
    }

    #[test]
    fn a_disabled_server_is_not_started() {
        let mut entry = fake_server();
        entry["enabled"] = serde_json::json!(false);
        let d = dirs("off", serde_json::json!({ "box": entry }));
        let checked = check(&d.workspace);
        assert_eq!(checked[0].status, "disabled");
        assert_eq!(checked[0].tools, 0);
        let again = restart(&d.workspace, "box");
        assert_eq!(again.status, "MCP server `box` is disabled");
    }

    #[test]
    fn add_from_the_catalog_writes_the_entry_once() {
        let d = dirs("add", serde_json::json!({}));
        let view = catalog(&d.workspace, false);
        assert!(view.note.is_none());
        let brave = view
            .rows
            .iter()
            .find(|r| r.id == "brave-search")
            .expect("brave");
        assert_eq!(brave.auth, "key");
        assert!(!brave.installed);
        let added = add_catalog(&d.workspace, "brave-search", None).expect("add");
        assert_eq!(added.status, "Added Brave Search. Paste its key to finish");
        assert_eq!(added.rows[0].name, "brave-search");
        assert!(added.rows[0].enabled);
        let saved = std::fs::read_to_string(d.config.join("mcp.json")).expect("read");
        assert!(saved.contains("brave-search"), "{saved}");
        assert!(catalog(&d.workspace, false)
            .rows
            .iter()
            .any(|r| r.id == "brave-search" && r.installed));
        assert_eq!(
            add_catalog(&d.workspace, "brave-search", None).map(|c| c.status),
            Ok("Brave Search was already added".to_string())
        );
        assert_eq!(
            add_catalog(&d.workspace, "no-such-connector", None).map(|c| c.status),
            Err("no-such-connector isn't in the catalog".to_string())
        );
    }

    #[test]
    fn add_from_the_catalog_writes_include_tools_from_the_picker() {
        let d = dirs("include", serde_json::json!({}));
        let deep = catalog(&d.workspace, false)
            .rows
            .into_iter()
            .find(|r| r.id == "deepwiki")
            .expect("deepwiki");
        assert!(deep.tools.len() >= 2, "{:?}", deep.tools);
        assert!(!deep.source.is_empty());
        assert!(!deep.permissions.is_empty());
        let picked = vec![deep.tools[0].clone()];
        let added = add_catalog(&d.workspace, "deepwiki", Some(picked.clone())).expect("add");
        assert_eq!(added.status, "Added DeepWiki");
        let saved = std::fs::read_to_string(d.config.join("mcp.json")).expect("read");
        assert!(saved.contains("includeTools"), "{saved}");
        assert!(saved.contains(&picked[0]), "{saved}");
        let all = deep.tools.clone();
        let d2 = dirs("include-all", serde_json::json!({}));
        add_catalog(&d2.workspace, "deepwiki", Some(all)).expect("add all");
        let saved_all = std::fs::read_to_string(d2.config.join("mcp.json")).expect("read");
        assert!(
            !saved_all.contains("includeTools"),
            "full pick leaves no allowlist: {saved_all}"
        );
    }

    #[test]
    fn a_pasted_config_adds_both_servers() {
        let d = dirs("paste", serde_json::json!({}));
        let text = r#"{"mcpServers":{"one":{"command":"echo"},"two":{"url":"https://mcp.example.com/mcp"}}}"#;
        let changed = add_config(&d.workspace, text).expect("paste");
        assert_eq!(changed.status, "Imported one, two");
        let names: Vec<_> = changed.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["one", "two"]);
        assert!(changed.rows[1].needs_sign_in);
        assert_eq!(
            add_config(&d.workspace, "  "),
            Err("Paste an mcpServers config first.".to_string())
        );
    }

    #[test]
    fn a_token_server_offers_its_token_box_instead_of_sign_in() {
        let exa = current_catalog().get("exa").cloned().expect("exa entry");
        assert_eq!(exa.auth, CatalogAuth::Key);
        let d = dirs(
            "token",
            serde_json::json!({
                "ex": { "url": format!("{}/", exa.url.trim_end_matches('/')) },
                "ex-saved": { "url": exa.url, "tokenRef": "mcp-ex-saved" },
                "other": { "url": "https://mcp.example.com/mcp" },
            }),
        );
        let added = add_catalog(&d.workspace, "exa", None).expect("add");
        assert_eq!(added.status, "Added Exa. Paste its key to finish");
        let rows = list(&d.workspace);
        let by = |name: &str| rows.iter().find(|r| r.name == name).expect(name);
        for name in ["exa", "ex"] {
            let row = by(name);
            assert_eq!(
                row.key_hint.as_deref(),
                Some(exa.key_hint.as_str()),
                "{row:?}"
            );
            assert!(!row.needs_sign_in, "{row:?}");
            assert_eq!(row.blocked().as_deref(), Some("needs its token"));
        }
        let saved = by("ex-saved");
        assert_eq!((saved.key_hint.clone(), saved.needs_sign_in), (None, false));
        assert_eq!(saved.blocked(), None);
        let other = by("other");
        assert_eq!((other.key_hint.clone(), other.needs_sign_in), (None, true));
        assert_eq!(other.blocked().as_deref(), Some("needs sign-in"));
        assert_eq!(
            (other.token_sign_in, other.browser_sign_in),
            (false, true),
            "a server that registers itself keeps the browser Sign in"
        );
    }

    #[test]
    fn the_github_row_takes_a_pasted_token_and_hides_the_sign_in_that_cannot_start() {
        let github = current_catalog()
            .get("github")
            .cloned()
            .expect("github entry");
        let d = dirs(
            "gh-token-row",
            serde_json::json!({
                "github": { "url": github.url },
                "other": { "url": "https://mcp.example.com/mcp" },
            }),
        );
        let rows = list(&d.workspace);
        let by = |name: &str| rows.iter().find(|r| r.name == name).expect(name);
        let gh = by("github");
        assert_eq!(
            (gh.needs_sign_in, gh.token_sign_in, gh.browser_sign_in),
            (true, true, false),
            "{gh:?}"
        );
        let other = by("other");
        assert_eq!(
            (other.token_sign_in, other.browser_sign_in),
            (false, true),
            "{other:?}"
        );
    }

    #[test]
    fn connect_github_refuses_an_empty_token_and_a_row_that_is_not_github() {
        let github = current_catalog()
            .get("github")
            .cloned()
            .expect("github entry");
        let d = dirs(
            "gh-connect-refuse",
            serde_json::json!({
                "github": { "url": github.url },
                "other": { "url": "https://mcp.example.com/mcp" },
            }),
        );
        assert_eq!(
            connect_github(&d.workspace, "github", "   ").unwrap_err(),
            "Paste a GitHub token first."
        );
        assert_eq!(
            connect_github(&d.workspace, "other", "ghp_FAKE0000000000000000000000000000")
                .unwrap_err(),
            "other isn't the GitHub connector."
        );
    }

    #[test]
    fn an_unsigned_github_row_offers_sign_in_not_only_a_token() {
        let github = current_catalog()
            .get("github")
            .cloned()
            .expect("github entry");
        assert_eq!(github.url, "https://api.githubcopilot.com/mcp/");
        assert_eq!(github.auth, CatalogAuth::Oauth);
        let d = dirs(
            "gh-sign-in",
            serde_json::json!({
                "gh": { "url": format!("{}/", github.url.trim_end_matches('/')) },
            }),
        );
        let added = add_catalog(&d.workspace, "github", None).expect("add");
        assert_eq!(added.status, "Added GitHub. Sign in to finish");
        let rows = list(&d.workspace);
        for name in ["github", "gh"] {
            let row = rows.iter().find(|r| r.name == name).expect(name);
            assert_eq!(
                (row.needs_sign_in, row.key_hint.clone()),
                (true, None),
                "{row:?}"
            );
            assert_eq!(row.blocked().as_deref(), Some("needs sign-in"));
        }
    }

    #[test]
    fn every_oauth_and_google_catalog_entry_offers_sign_in_when_unsigned() {
        let entries: Vec<CatalogEntry> = current_catalog()
            .entries
            .into_iter()
            .filter(|e| matches!(e.auth, CatalogAuth::Oauth | CatalogAuth::Google))
            .collect();
        assert!(
            entries.len() >= 30,
            "{} oauth/google entries",
            entries.len()
        );
        for id in [
            "github",
            "notion",
            "slack",
            "linear",
            "gmail",
            "google-drive",
        ] {
            assert!(
                entries.iter().any(|e| e.id == id),
                "{id} is oauth or google"
            );
        }
        let servers: serde_json::Map<String, serde_json::Value> = entries
            .iter()
            .map(|e| (e.id.clone(), serde_json::json!({ "url": e.url })))
            .collect();
        let d = dirs("every-oauth", serde_json::Value::Object(servers));
        let rows = list(&d.workspace);
        assert_eq!(rows.len(), entries.len());
        for row in &rows {
            assert!(row.needs_sign_in && row.key_hint.is_none(), "{row:?}");
        }
    }

    #[test]
    fn a_saved_connectors_token_finishes_the_github_row() {
        use grokhub_agent::route::providers::{
            set_named_key, use_vault_for, MemoryVault, NamedKey,
        };
        let github = current_catalog()
            .get("github")
            .cloned()
            .expect("github entry");
        let d = dirs(
            "gh-connectors-token",
            serde_json::json!({ "github": { "url": github.url } }),
        );
        use_vault_for(&d.config, std::sync::Arc::new(MemoryVault::default()));
        set_named_key(
            &d.config,
            NamedKey::GithubToken,
            "ghp_FAKE0000000000000000000000000000",
        )
        .expect("save");
        let rows = list(&d.workspace);
        let row = rows.iter().find(|r| r.name == "github").expect("github");
        assert_eq!(
            (row.key_hint.clone(), row.needs_sign_in),
            (None, false),
            "{row:?}"
        );
        assert_ne!(row.blocked().as_deref(), Some("needs its token"));
    }

    #[test]
    fn the_switch_turns_a_server_off_and_on() {
        let d = dirs("switch", serde_json::json!({ "box": fake_server() }));
        let off = set_enabled(&d.workspace, "box", false).expect("off");
        assert_eq!(off.status, "Turned off box");
        assert!(!off.rows[0].enabled);
        assert_eq!(check(&d.workspace)[0].status, "disabled");
        let on = set_enabled(&d.workspace, "box", true).expect("on");
        assert_eq!(on.status, "Turned on box");
        assert!(on.rows[0].enabled);
        assert_eq!(on.rows[0].status, "not checked");
    }

    #[test]
    fn sign_in_refuses_a_stdio_server_and_a_non_https_page() {
        let d = dirs("sign-in", serde_json::json!({ "box": fake_server() }));
        let opened = std::cell::RefCell::new(Vec::<String>::new());
        let open = |url: &str| {
            opened.borrow_mut().push(url.to_string());
            Ok(())
        };
        assert_eq!(
            sign_in(&d.workspace, "box", &open).map(|c| c.status),
            Err("MCP server `box` runs on this machine and has no sign-in".to_string())
        );
        assert!(https_only("http://evil.example/login", &open).is_err());
        assert!(https_only("https://mcp.example.com/authorize", &open).is_ok());
        assert_eq!(*opened.borrow(), vec!["https://mcp.example.com/authorize"]);
    }

    #[test]
    fn only_an_https_page_reaches_the_browser_opener() {
        let opened = std::cell::RefCell::new(Vec::<String>::new());
        let open = |url: &str| -> Result<(), String> {
            opened.borrow_mut().push(url.to_string());
            Ok(())
        };
        let refusal = "That sign-in page isn't https, so it wasn't opened.";
        for url in [
            "http://github.com/login/oauth/authorize",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/login",
            "HTTPS://example.com/login",
            "",
        ] {
            assert_eq!(https_only(url, &open), Err(refusal.to_string()), "{url}");
        }
        assert!(opened.borrow().is_empty());
        let fails = |_: &str| -> Result<(), String> { Err("no browser found".into()) };
        assert_eq!(
            https_only("https://github.com/login/oauth/authorize", &fails),
            Err("no browser found".to_string())
        );
        assert_eq!(
            https_only("https://api.notion.com/v1/oauth/authorize?state=abc", &open),
            Ok(())
        );
        assert_eq!(
            *opened.borrow(),
            vec!["https://api.notion.com/v1/oauth/authorize?state=abc"]
        );
    }

    fn card_seen(config: PathBuf) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            for _ in 0..400 {
                if let Some(req) = hx::pending_parks(&config).pop() {
                    assert_eq!(req.class, "credentials");
                    assert!(!req.action.contains("abcdefghijklmnopqrstuv"));
                    return req.id;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("no credentials card");
        })
    }

    #[test]
    fn a_key_waits_for_its_card_and_deny_saves_nothing() {
        let d = dirs("key", serde_json::json!({}));
        add_catalog(&d.workspace, "brave-search", None).expect("add");
        assert_eq!(
            start_key(&d.workspace, "brave-search", "  ".into()),
            Err("Type the brave-search key first.".to_string())
        );
        let seen = card_seen(d.config.clone());
        let card = start_key(
            &d.workspace,
            "brave-search",
            "sk-abcdefghijklmnopqrstuv".into(),
        )
        .expect("card");
        assert_eq!(seen.join().expect("park"), card.id);
        assert_eq!(card.action, "Save its API key (brave-search)");
        let denied = answer_key(&card.id, false).expect("deny");
        assert_eq!(
            denied.status,
            "Nothing saved. brave-search's key was denied."
        );
        assert!(hx::open_connection_token(&d.config, "brave-search").is_none());
        let saved = std::fs::read_to_string(d.config.join("mcp.json")).expect("read");
        assert!(!saved.contains("tokenRef"), "{saved}");
        assert!(answer_key(&card.id, true).is_err());

        let card = start_key(
            &d.workspace,
            "brave-search",
            "sk-abcdefghijklmnopqrstuv".into(),
        )
        .expect("card");
        let approved = answer_key(&card.id, true).expect("approve");
        let saved = std::fs::read_to_string(d.config.join("mcp.json")).expect("read");
        assert!(!saved.contains("abcdefghijklmnopqrstuv"), "{saved}");
        if approved.status == "Saved the key for brave-search" {
            assert_eq!(
                hx::open_connection_token(&d.config, "brave-search").as_deref(),
                Some("sk-abcdefghijklmnopqrstuv")
            );
            assert!(saved.contains("tokenRef"), "{saved}");
        } else {
            // A machine whose OS store is locked or missing seals nothing,
            // and the status names that OS's store (macOS CI: the Keychain).
            assert!(
                approved
                    .status
                    .contains(hx::keyring_name_for(hx::KeyringOs::current())),
                "{}",
                approved.status
            );
            assert!(!saved.contains("tokenRef"), "{saved}");
        }
    }
}
