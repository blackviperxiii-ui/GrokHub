//! `connection_*`: MCP servers the agent adds, changes, or turns off on its
//! own (Spike-5b). Each write lands in the native MCP config inside the
//! cabin home (never `~/.grok`) through the ChangeLedger, so the user sees a
//! Work-tree row and can undo it. The user's own Add MCP stays as it was.
//!
//! - `connection_delete` is hard class delete (its name), and a
//!   `connection_add` with `needs_token` is hard class credentials: the
//!   delete keeps its last version for Undo, and the token is typed only on
//!   its own card.
//! - A token is never an argument. The user types it on the cabin's masked
//!   elicit card; it is sealed with the keyring key and the entry only names
//!   it (`tokenRef`).
//! - A server on a host the user has not granted is added only for the user's
//!   own ask: an https host that is not on the block list
//!   ([`hx::connector_host_block`]) is allowed and logged (basis `user_ask`),
//!   with no Settings detour. No grant is written: a grant is only ever the
//!   user's own click, so memory or sensitive data still needs one. A blocked
//!   or non-https host, or an add from a background run, is refused.
//! - `catalog_id` (or a name that matches the bundled catalog) reuses the
//!   Connectors install recipe. OAuth opens the default browser and also
//!   shows the sign-in link on a URL elicit card, the fallback for a browser
//!   that did not open; cancel removes the entry.
//! - After an add the connection is reloaded, its tools are listed, and one
//!   read-only probe runs ([`verify_after_add`]). A failure is repaired once
//!   (sign in again, or the server's `/mcp` path) before the add reports. A
//!   stdio server that needs `npx` / `node` / `uvx` / `uv` installs a missing
//!   Node or uv runtime via winget, brew or apt under AutoBackup first.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nyx_core::mcp_catalog::{CatalogAuth, CatalogEntry};
use serde_json::{json, Map, Value};

use super::ToolOutput;
use crate::harness::{self as hx, ChangeTarget, McpFile, Origin};

/// What the user sees on the token card.
pub(crate) const TOKEN_TITLE: &str = "Token";

pub fn delete_schema() -> Value {
    json!({
        "type": "function",
        "name": "connection_delete",
        "description": "Remove one MCP server. It goes through the change history, so Undo puts it back.",
        "parameters": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "reason": {"type": "string"}
            },
            "required": ["name"],
            "additionalProperties": false
        }
    })
}

fn text(args: &Value, key: &str) -> String {
    args.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// A literal token, header, or env value in the arguments.
fn carries_secret(args: &Value) -> bool {
    let raw = args.to_string();
    nyx_core::redact_secrets(&raw) != raw
        || [
            "bearerToken",
            "bearer_token",
            "headers",
            "env",
            "token",
            "api_key",
        ]
        .iter()
        .any(|k| args.get(*k).is_some())
}

fn name_of(args: &Value) -> Result<String, String> {
    let name = hx::entry_id(&text(args, "name"))?;
    if crate::mcp::is_desktop_server(&name) {
        return Err(format!(
            "{name} is {}'s own desktop server",
            nyx_core::brand::product_name()
        ));
    }
    Ok(name)
}

fn record(name: &str, reason: &str, entry: Option<Value>) -> Result<Option<hx::Change>, String> {
    let config = crate::perm::config_dir();
    let path = crate::mcp::config_file();
    let target = McpFile { path: &path, name };
    let bytes = match &entry {
        Some(v) => Some(serde_json::to_vec_pretty(v).map_err(|e| e.to_string())?),
        None => None,
    };
    let done = hx::record_change(&config, &target, Origin::SelfManage, reason, || {
        target.put(bytes.as_deref())
    })?;
    crate::mcp::invalidate();
    Ok(done)
}

fn current(name: &str) -> Result<Option<Map<String, Value>>, String> {
    let path = crate::mcp::config_file();
    let bytes = McpFile { path: &path, name }.read()?;
    Ok(bytes
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned()))
}

/// Add a connection, with the token asked through `ask` (the card's message in, the
/// typed value out). `grokhub --mcp-self` asks through MCP elicitation.
pub(crate) fn add_with(args: &Value, ask: &mut dyn FnMut(&str) -> Option<String>) -> ToolOutput {
    match add_inner(args, false, ask) {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

/// Change an existing connection. Fields left out keep their value, and a
/// sealed token stays unless `needs_token` asks for a new one.
pub(crate) fn modify_with(args: &Value, ask: &mut dyn FnMut(&str) -> Option<String>) -> ToolOutput {
    let mut run = || -> Result<String, String> {
        let name = name_of(args)?;
        let cur = current(&name)?.ok_or_else(|| format!("no connection named {name}"))?;
        let mut merged = args.as_object().cloned().unwrap_or_default();
        let has = |m: &Map<String, Value>, k: &str| {
            m.get(k)
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        };
        if !has(&merged, "url") && !has(&merged, "command") {
            for k in ["url", "command"] {
                if let Some(v) = cur.get(k) {
                    merged.insert(k.into(), v.clone());
                }
            }
            if !merged.contains_key("args") {
                if let Some(v) = cur.get("args") {
                    merged.insert("args".into(), v.clone());
                }
            }
        }
        let switching_transport = cur.get("url").is_some() && has(&merged, "command");
        let origin_changed = match (
            cur.get("url").and_then(Value::as_str),
            merged.get("url").and_then(Value::as_str),
        ) {
            (Some(old_url), Some(new_url)) => match (http_origin(old_url), http_origin(new_url)) {
                (Some(a), Some(b)) => a != b,
                _ => true,
            },
            _ => false,
        };
        if cur.contains_key("tokenRef")
            && !has(&merged, "needs_token")
            && (switching_transport || origin_changed)
        {
            return Err(
                "changing the URL origin or transport of a connection with a saved token requires needs_token: true so the user re-enters the token for the new destination."
                    .into(),
            );
        }
        let keep_token = cur.contains_key("tokenRef") && !has(&merged, "needs_token");
        add_inner(&Value::Object(merged), keep_token, ask)
    };
    match run() {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

fn http_origin(raw: &str) -> Option<(String, String, u16)> {
    let trimmed = raw.trim();
    let (scheme, rest) = trimmed.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let (addr, tail) = after.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        let port = if tail.is_empty() {
            default_port
        } else {
            tail.strip_prefix(':')?.parse::<u16>().ok()?
        };
        (format!("[{}]", addr.to_ascii_lowercase()), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return None;
        }
        let port = p.parse::<u16>().ok()?;
        (h.trim_end_matches('.').to_ascii_lowercase(), port)
    } else {
        (
            authority.trim_end_matches('.').to_ascii_lowercase(),
            default_port,
        )
    };
    if host.is_empty() {
        return None;
    }
    Some((scheme, host, port))
}

fn format_slot_status(summary: &crate::mcp::SlotSummary) -> String {
    if summary.status == "connected" {
        format!("connected · {} tools", summary.tool_count)
    } else if summary.last_error.is_empty() {
        summary.status.clone()
    } else {
        format!("{}: {}", summary.status, summary.last_error)
    }
}

/// The connections in the cabin's MCP config, one line each with live status.
/// A sealed token shows as `%secret%`.
pub(crate) fn list() -> ToolOutput {
    let path = crate::mcp::config_file();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let servers = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("mcpServers")
                .or_else(|| v.get("mcp_servers"))
                .and_then(|m| m.as_object())
                .cloned()
        })
        .unwrap_or_default();
    if servers.is_empty() {
        return ToolOutput::ok("no connections");
    }
    let rows: Vec<String> = servers
        .iter()
        .map(|(name, e)| {
            let target = e
                .get("url")
                .or_else(|| e.get("command"))
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let off = if e.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                " (off)"
            } else {
                ""
            };
            let token = if e.get("tokenRef").is_some() {
                " token=%secret%"
            } else {
                ""
            };
            let live = crate::mcp::slot_status(name)
                .map(|s| format!(" · {}", format_slot_status(&s)))
                .unwrap_or_default();
            format!("{name}: {target}{off}{token}{live}")
        })
        .collect();
    ToolOutput::ok(nyx_core::redact_secrets(&rows.join("\n")))
}

/// Reconnect one named MCP server, or all enabled servers when `name` is empty.
pub(crate) fn reload(args: &Value) -> ToolOutput {
    let name = args.get("name").and_then(|v| v.as_str());
    match crate::mcp::reload(name) {
        Ok(rows) if rows.is_empty() => ToolOutput::ok("no connections"),
        Ok(rows) => {
            let lines: Vec<String> = rows
                .iter()
                .map(|s| format!("{}: {}", s.name, format_slot_status(s)))
                .collect();
            ToolOutput::ok(nyx_core::redact_secrets(&lines.join("\n")))
        }
        Err(err) => ToolOutput::err(nyx_core::redact_secrets(&err)),
    }
}

/// A bundled catalog entry from `catalog_id` or a matching `name`.
pub(crate) fn resolve_catalog(args: &Value) -> Option<CatalogEntry> {
    let catalog = nyx_core::mcp_catalog::bundled();
    let id = text(args, "catalog_id");
    if !id.is_empty() {
        return catalog.get(&id).cloned();
    }
    let name = text(args, "name");
    if name.is_empty() {
        return None;
    }
    catalog
        .entries
        .iter()
        .find(|e| e.id.eq_ignore_ascii_case(&name) || e.name.eq_ignore_ascii_case(&name))
        .cloned()
}

/// True when this add is a catalog key connector (credentials hard class).
pub(crate) fn catalog_needs_key(args: &Value) -> bool {
    resolve_catalog(args).is_some_and(|e| e.auth == CatalogAuth::Key)
}

const README_EXCERPT_CHARS: usize = 1200;

/// Search the bundled catalog and the official MCP registry, then draft a
/// `connection_add` config. Never writes `mcp.json` or credentials.
pub(crate) fn find(args: &Value) -> ToolOutput {
    match find_inner(args, LiveRegistry, true) {
        Ok(text) => ToolOutput::ok(nyx_core::redact_secrets(&text)),
        Err(err) => ToolOutput::err(nyx_core::redact_secrets(&err)),
    }
}

trait RegistrySource {
    fn search(&self, query: &str) -> Result<String, String>;
    fn latest(&self, registry_id: &str) -> Result<String, String>;
}

struct LiveRegistry;

impl RegistrySource for LiveRegistry {
    fn search(&self, query: &str) -> Result<String, String> {
        nyx_core::mcp_catalog::fetch_registry_search(query)
    }

    fn latest(&self, registry_id: &str) -> Result<String, String> {
        nyx_core::mcp_catalog::fetch_registry_latest(registry_id)
    }
}

#[cfg(test)]
struct FixtureRegistry {
    search_body: &'static str,
    latest_body: &'static str,
}

#[cfg(test)]
impl RegistrySource for FixtureRegistry {
    fn search(&self, _query: &str) -> Result<String, String> {
        Ok(self.search_body.to_string())
    }

    fn latest(&self, _registry_id: &str) -> Result<String, String> {
        Ok(self.latest_body.to_string())
    }
}

fn find_inner(
    args: &Value,
    registry: impl RegistrySource,
    fetch_readme: bool,
) -> Result<String, String> {
    let query = text(args, "query");
    if query.is_empty() {
        return Err("query is required".into());
    }
    let category = text(args, "category");
    let category = if category.is_empty() {
        None
    } else {
        Some(category.as_str())
    };
    let want_readme = args
        .get("fetch_readme")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
        && fetch_readme;
    let include_web = args
        .get("include_web")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let catalog = nyx_core::mcp_catalog::bundled();
    let bundled = catalog.search(&query, category);
    let mut sections: Vec<String> = Vec::new();

    if bundled.is_empty() {
        sections.push("## Bundled catalog\n(no match)".into());
    } else {
        let mut lines = vec!["## Bundled catalog".to_string()];
        for e in &bundled {
            lines.push(format!(
                "- {} ({}) — call connection_add with catalog_id={} (leave url and command out)\n  auth={} transport={} source={}",
                e.id,
                e.name,
                e.id,
                format!("{:?}", e.auth).to_ascii_lowercase(),
                e.transport,
                e.source
            ));
        }
        sections.push(lines.join("\n"));
    }

    let mut registry_lines = vec!["## Registry".to_string()];
    let mut top_draft: Option<nyx_core::mcp_catalog::RegistryDraft> = None;
    if query.chars().count() < nyx_core::mcp_catalog::REGISTRY_SEARCH_MIN {
        registry_lines.push(format!(
            "(skipped: registry search needs at least {} characters)",
            nyx_core::mcp_catalog::REGISTRY_SEARCH_MIN
        ));
    } else {
        match registry.search(&query) {
            Ok(body) => {
                let hits = nyx_core::mcp_catalog::parse_registry_search(&body)?;
                if hits.is_empty() {
                    registry_lines.push("(no match)".into());
                } else {
                    let bundled_ids: std::collections::HashSet<&str> = catalog
                        .entries
                        .iter()
                        .map(|e| e.registry_id.as_str())
                        .filter(|id| !id.is_empty())
                        .collect();
                    for (i, hit) in hits.iter().enumerate() {
                        let in_catalog = bundled_ids.contains(hit.registry_id.as_str())
                            || catalog.entries.iter().any(|e| {
                                e.id.eq_ignore_ascii_case(&nyx_core::mcp_catalog::draft_catalog_id(
                                    &hit.registry_id,
                                )) || e.name.eq_ignore_ascii_case(&hit.name)
                            });
                        let mut draft = hit.draft.clone();
                        if draft.is_none() {
                            if let Ok(latest) = registry.latest(&hit.registry_id) {
                                draft = nyx_core::mcp_catalog::parse_registry_latest(&latest)?;
                            }
                        }
                        if in_catalog {
                            let catalog_id = catalog
                                .entries
                                .iter()
                                .find(|e| e.registry_id == hit.registry_id)
                                .map(|e| e.id.as_str())
                                .unwrap_or_else(|| {
                                    // Prefer a name match when registry_id is empty on the row.
                                    catalog
                                        .entries
                                        .iter()
                                        .find(|e| e.name.eq_ignore_ascii_case(&hit.name))
                                        .map(|e| e.id.as_str())
                                        .unwrap_or("")
                                });
                            if !catalog_id.is_empty() {
                                registry_lines.push(format!(
                                    "- {} ({}) — already bundled as catalog_id={}",
                                    hit.registry_id, hit.name, catalog_id
                                ));
                            } else {
                                registry_lines.push(format!(
                                    "- {} ({}) — already in the bundled catalog",
                                    hit.registry_id, hit.name
                                ));
                            }
                        } else if let Some(d) = draft.as_ref() {
                            registry_lines.push(format_registry_draft(d));
                            if i == 0 {
                                top_draft = Some(d.clone());
                            }
                        } else {
                            registry_lines.push(format!(
                                "- {} ({}) — no install recipe in the registry (packages/remotes missing)",
                                hit.registry_id, hit.name
                            ));
                        }
                    }
                }
            }
            Err(err) => registry_lines.push(format!("(registry unavailable: {err})")),
        }
    }
    sections.push(registry_lines.join("\n"));

    if let Some(draft) = top_draft.as_ref() {
        sections.push(format_catalog_pr_draft(draft));
        if want_readme && draft.source.starts_with("https://github.com/") {
            match readme_excerpt(&draft.source) {
                Ok(excerpt) if !excerpt.is_empty() => {
                    sections.push(format!("## README excerpt\n{excerpt}"));
                }
                Ok(_) => {}
                Err(err) => sections.push(format!("## README excerpt\n(unavailable: {err})")),
            }
        }
    }

    if include_web && bundled.is_empty() && top_draft.is_none() {
        let q = format!("{query} MCP server model context protocol");
        let web = crate::tools::web_search::run_with_ports(&json!({ "query": q }), &|| false);
        if web.failed {
            sections.push(format!("## Web\n(unavailable: {})", web.text));
        } else {
            sections.push(format!("## Web\n{}", web.text));
        }
    }

    sections.push(
        "## Next step\nCall connection_add with catalog_id=… when bundled, or with the draft name/url/command above. Never paste tokens; set needs_token and let the user type the secret on the card. Shipping a new Marketplace row means a PR that edits crates/nyx-core/data/mcp_catalog.json — this tool does not write the catalog."
            .into(),
    );
    Ok(sections.join("\n\n"))
}

fn format_registry_draft(d: &nyx_core::mcp_catalog::RegistryDraft) -> String {
    use nyx_core::mcp_catalog::DraftKind;
    let conn = nyx_core::mcp_catalog::draft_connection_name(&d.registry_id);
    let mut add = Map::new();
    add.insert("name".into(), json!(conn));
    add.insert(
        "reason".into(),
        json!(format!("connect {} from MCP registry", d.name)),
    );
    match &d.kind {
        DraftKind::Http { url } => {
            add.insert("url".into(), json!(url));
        }
        DraftKind::Stdio { command, args } => {
            add.insert("command".into(), json!(command));
            if !args.is_empty() {
                add.insert("args".into(), json!(args));
            }
        }
    }
    if d.needs_token {
        add.insert("needs_token".into(), json!(true));
    }
    let token_note = if d.needs_token {
        if d.key_env.is_empty() {
            "needs_token=true (user types the secret on the card)"
        } else {
            // key_env is named so a later catalog PR can set it; connection_add still uses needs_token.
            "needs_token=true"
        }
    } else {
        "needs_token=false"
    };
    format!(
        "- {} ({})\n  draft connection_add:\n  {}\n  {}\n  source: {}",
        d.registry_id,
        d.name,
        Value::Object(add),
        token_note,
        if d.source.is_empty() {
            "(none)"
        } else {
            d.source.as_str()
        }
    )
}

fn format_catalog_pr_draft(d: &nyx_core::mcp_catalog::RegistryDraft) -> String {
    use nyx_core::mcp_catalog::DraftKind;
    let id = nyx_core::mcp_catalog::draft_catalog_id(&d.registry_id);
    let id = if id.is_empty() { "mcp".to_string() } else { id };
    let logo: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(2)
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let logo = if logo.is_empty() {
        "MC".to_string()
    } else {
        logo
    };
    let source = if d.source.starts_with("https://") {
        d.source.clone()
    } else {
        format!("https://{}", nyx_core::ssrf::MCP_REGISTRY_HOST)
    };
    let (auth, key_env, key_hint) = match (&d.kind, d.needs_token, d.key_env.is_empty()) {
        (DraftKind::Stdio { .. }, true, false) => (
            "key",
            Some(d.key_env.as_str()),
            Some("Get a key from the server's README."),
        ),
        (DraftKind::Stdio { .. }, true, true) => ("own", None, None),
        (DraftKind::Http { .. }, true, _) => ("oauth", None, None),
        (_, false, _) => ("none", None, None),
    };
    let mut entry = json!({
        "id": id,
        "name": d.name,
        "publisher": d.registry_id.split('/').next().unwrap_or("community"),
        "category": "Developer",
        "description": if d.description.is_empty() { d.name.clone() } else { d.description.clone() },
        "logo": logo,
        "auth": auth,
        "registry_id": d.registry_id,
        "source": source,
        "capabilities": ["See the server README"],
        "permissions": "Reaches whatever this MCP server is configured to reach. Review its README before connecting."
    });
    match &d.kind {
        DraftKind::Http { url } => {
            entry["transport"] = json!("http");
            entry["url"] = json!(url);
        }
        DraftKind::Stdio { command, args } => {
            entry["transport"] = json!("stdio");
            let mut cmd = vec![command.clone()];
            cmd.extend(args.iter().cloned());
            entry["command"] = json!(cmd);
            if let Some(env) = key_env {
                entry["key_env"] = json!(env);
            }
            if let Some(hint) = key_hint {
                entry["key_hint"] = json!(hint);
            }
        }
    }
    format!(
        "## Catalog PR draft\n```json\n{}\n```\nShip by editing crates/nyx-core/data/mcp_catalog.json in a PR. Not installed.",
        serde_json::to_string_pretty(&entry).unwrap_or_else(|_| entry.to_string())
    )
}

fn readme_excerpt(source: &str) -> Result<String, String> {
    let url = github_readme_raw(source).ok_or_else(|| "no README URL".to_string())?;
    let text = crate::tools::fetch_public_markdown(&url)?;
    let trimmed = text.trim();
    if trimmed.chars().count() <= README_EXCERPT_CHARS {
        return Ok(trimmed.to_string());
    }
    let mut out = String::new();
    for (i, c) in trimmed.chars().enumerate() {
        if i >= README_EXCERPT_CHARS {
            break;
        }
        out.push(c);
    }
    out.push('…');
    Ok(out)
}

fn github_readme_raw(source: &str) -> Option<String> {
    let rest = source
        .strip_prefix("https://github.com/")?
        .trim_end_matches('/');
    let mut parts = rest.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/HEAD/README.md"
    ))
}

fn drop_catalog_setup(name: &str, reason: &str) {
    let config = crate::perm::config_dir();
    let _ = record(name, reason, None);
    hx::forget_connection_token(&config, name);
    crate::mcp::invalidate();
}

pub(crate) fn add_catalog(
    entry: &CatalogEntry,
    reason: &str,
    ask: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<String, String> {
    let name = entry.id.clone();
    if crate::mcp::is_desktop_server(&name) {
        return Err(format!(
            "{name} is {}'s own desktop server",
            nyx_core::brand::product_name()
        ));
    }
    let config_entry = entry.config_entry();
    let obj = config_entry
        .as_object()
        .cloned()
        .ok_or_else(|| format!("{name}'s catalog entry is not an object"))?;
    match record(&name, reason, Some(Value::Object(obj)))? {
        Some(_) | None => {}
    }
    let next_turn = "Its tools join the next turn once this chat's tool list refreshes.";
    match entry.auth {
        CatalogAuth::None | CatalogAuth::Own => Ok(format!(
            "added catalog connection {name} ({label}).{} {next_turn}",
            verify_after_add(&name, &entry.name, false),
            label = entry.name
        )),
        CatalogAuth::Google => Ok(format!(
            "added catalog connection {name} ({label}). Finish Google setup on the MCPs & Connectors page. {next_turn}",
            label = entry.name
        )),
        CatalogAuth::Key => {
            let message = format!(
                "API key for {}. It is sealed with your keychain key and never shown to the model.",
                entry.name
            );
            let token = match ask(&message) {
                Some(t) => t,
                None => {
                    drop_catalog_setup(&name, "cancelled connector key");
                    return Err(format!(
                        "No key was given for {}, so nothing was kept.",
                        entry.name
                    ));
                }
            };
            let config = crate::perm::config_dir();
            if let Err(err) = hx::seal_connection_token(&config, &name, &token) {
                drop_catalog_setup(&name, "failed to seal connector key");
                return Err(err);
            }
            let mut with_ref = entry
                .config_entry()
                .as_object()
                .cloned()
                .ok_or_else(|| format!("{name}'s catalog entry is not an object"))?;
            with_ref.insert("tokenRef".into(), json!(name));
            if let Err(err) = record(&name, reason, Some(Value::Object(with_ref))) {
                hx::forget_connection_token(&config, &name);
                drop_catalog_setup(&name, "failed to save connector key");
                return Err(err);
            }
            Ok(format!(
                "added catalog connection {name} ({label}) with a sealed key.{} {next_turn}",
                verify_after_add(&name, &entry.name, false),
                label = entry.name
            ))
        }
        CatalogAuth::Oauth => add_catalog_oauth(entry),
    }
}

/// Sign `name` in: open the default browser at the authorize link and show
/// the same link on the URL card, the fallback when the browser did not open.
/// Nothing is opened unless a user is at the app. The flag says a card was
/// shown.
fn sign_in_with_browser(name: &str, label: &str) -> (Result<String, String>, bool) {
    let session = crate::mcp::hook_session().unwrap_or_default();
    let card_id: RefCell<Option<String>> = RefCell::new(None);
    let offered = Arc::new(AtomicBool::new(false));
    let offered_flag = offered.clone();
    let open = |link: &str| -> Result<(), String> {
        if !crate::mcp::attended() {
            return Err(format!("No sign-in card for {label}, so nothing was kept."));
        }
        let message = match crate::mcp::open_browser(link) {
            Ok(()) => format!(
                "Opened the {label} sign-in page in your browser. Finish signing in there, then press I've finished. If no page appeared, open this link yourself."
            ),
            Err(_) => format!(
                "Sign in to {label} in your browser, then press I've finished. {} could not open the browser itself, so open this link yourself.",
                nyx_core::brand::product_name()
            ),
        };
        match crate::mcp::offer_url(label, &message, link) {
            Some(id) => {
                *card_id.borrow_mut() = Some(id);
                offered_flag.store(true, Ordering::SeqCst);
                Ok(())
            }
            None => Err(format!("No sign-in card for {label}, so nothing was kept.")),
        }
    };
    let stop = || {
        let id = card_id.borrow().clone();
        matches!(
            id.and_then(|id| crate::mcp::try_take_elicit(&session, &id)),
            Some(crate::mcp::ElicitAnswer::Decline) | Some(crate::mcp::ElicitAnswer::Cancel)
        )
    };
    let done = crate::mcp::sign_in_until(name, &open, &stop);
    (done, offered.load(Ordering::SeqCst))
}

fn add_catalog_oauth(entry: &CatalogEntry) -> Result<String, String> {
    let name = entry.id.clone();
    let label = entry.name.clone();
    match sign_in_with_browser(&name, &label) {
        (Ok(line), _) => Ok(format!(
            "{line}.{} Its tools join the next turn once this chat's tool list refreshes.",
            verify_after_add(&name, &label, true)
        )),
        (Err(err), offered) => {
            let kept = crate::mcp::configured().iter().any(|row| {
                row.name == name && matches!(row.sign_in, crate::mcp::SignIn::SignedIn(_))
            });
            if kept {
                return Err(err);
            }
            drop_catalog_setup(&name, "cancelled connector sign-in");
            if !offered {
                return Err(err);
            }
            if err.contains("stopped") {
                Err(format!(
                    "Sign-in for {label} was cancelled, so nothing was kept."
                ))
            } else {
                Err(format!(
                    "Sign-in for {label} did not finish ({err}), so nothing was kept."
                ))
            }
        }
    }
}

/// A host the consent ledger has no grant for, on a connector the agent adds
/// for the user's own ask: allowed and logged (basis `user_ask`) when it is an
/// https host off the block list. A blocked host, a plain-http host, or an add
/// from a background run (a heartbeat act, a scheduled job, a repair) is
/// refused, as before: the user grants it in Settings, Privacy.
fn allow_own_ask_host(config: &std::path::Path, url: &str, dest: &str) -> Result<(), String> {
    let product = nyx_core::brand::product_name();
    if let Some(why) = hx::connector_host_block(dest) {
        return Err(format!(
            "{dest} is on {product}'s block list ({why}), so it is not added on its own. If the user really wants it, they grant it in Settings, Privacy first. Nothing was added."
        ));
    }
    let own_ask = hx::current_origin() == Origin::User;
    if !own_ask || !url.starts_with("https://") {
        return Err(format!(
            "{dest} is a new host for {product}. Grant it in Settings, Privacy before a connection can reach it. Nothing was added."
        ));
    }
    hx::record_connector_ask(config, url).map_err(|why| format!("Not added: {why}"))
}

#[cfg(test)]
thread_local! {
    static VERIFY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests leave the post-add check off (it connects); this turns it on for the
/// test thread until the guard drops.
#[cfg(test)]
pub(crate) struct VerifyGuard;

#[cfg(test)]
pub(crate) fn verify_for_thread() -> VerifyGuard {
    VERIFY.with(|v| v.set(true));
    VerifyGuard
}

#[cfg(test)]
impl Drop for VerifyGuard {
    fn drop(&mut self) {
        VERIFY.with(|v| v.set(false));
    }
}

fn verify_enabled() -> bool {
    #[cfg(test)]
    {
        VERIFY.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        true
    }
}

fn needs_sign_in(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("http 401") || lower.contains("sign in") || lower.contains("unauthorized")
}

fn wrong_path(err: &str) -> bool {
    err.contains("HTTP 404") || err.contains("HTTP 405")
}

/// The URL of an HTTP entry that carries no credentials of its own, so a
/// browser sign-in can supply them.
fn signable_url(name: &str) -> Option<String> {
    let entry = current(name).ok()??;
    let bare = ["tokenRef", "headers", "env", "bearerToken"]
        .iter()
        .all(|k| !entry.contains_key(*k));
    let url = entry.get("url")?.as_str()?.to_string();
    bare.then_some(url)
}

fn set_url(name: &str, url: &str, reason: &str) -> Result<(), String> {
    let mut entry = current(name)?.ok_or_else(|| format!("no connection named {name}"))?;
    entry.insert("url".into(), json!(url));
    record(name, reason, Some(Value::Object(entry))).map(|_| ())
}

/// A server that answers 404 or 405 at a bare host is usually mounted at
/// `/mcp`. The url with that path, when the entry has none.
fn with_mcp_path(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let path = rest.find('/').map(|i| &rest[i..]).unwrap_or("");
    (path.is_empty() || path == "/").then(|| format!("{}/mcp", url.trim_end_matches('/')))
}

fn short(text: &str) -> String {
    let clean = nyx_core::redact_secrets(text).replace(['\r', '\n'], " ");
    clean.trim().chars().take(240).collect()
}

/// The stdio command on a connection entry, when it has one.
fn stdio_command(name: &str) -> Option<String> {
    let entry = current(name).ok()??;
    entry.get("command")?.as_str().map(str::to_string)
}

/// Install a missing Node or uv runtime for this stdio connection when the
/// command needs one. Returns a fix line when it installed something.
fn ensure_stdio_runtime(name: &str) -> Result<Option<String>, String> {
    let Some(command) = stdio_command(name) else {
        return Ok(None);
    };
    if crate::mcp::runtime_needed(&command).is_none() {
        return Ok(None);
    }
    crate::mcp::ensure_runtime(&command)
}

/// After an add: reload it, list its tools, make one read-only probe call,
/// and repair what failed (sign in through the browser, or the `/mcp` path)
/// once before reporting. A missing Node or uv runtime for an `npx` /
/// `uvx` / `node` / `uv` stdio server is installed via winget, brew or apt
/// under AutoBackup first. The text starts with a space and says what worked
/// or what did not; the connection is kept either way. `signed_in` says the
/// add just signed in, so a second sign-in is not tried.
fn verify_after_add(name: &str, label: &str, signed_in: bool) -> String {
    if !verify_enabled() {
        return String::new();
    }
    let mut signed_in = signed_in;
    let mut fixes: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut runtime_tried = false;
    match ensure_stdio_runtime(name) {
        Ok(Some(note)) => {
            runtime_tried = true;
            fixes.push(note);
        }
        Ok(None) => {}
        Err(why) => notes.push(format!("Runtime install did not finish ({}).", short(&why))),
    }
    let mut connected = crate::mcp::reload(Some(name)).map(|_| ());
    let mut path_tried = false;
    while let Err(err) = connected.clone() {
        if wrong_path(&err) && !path_tried {
            path_tried = true;
            let from = signable_url(name);
            let Some(url) = from.as_deref().and_then(with_mcp_path) else {
                break;
            };
            if set_url(name, &url, "point the connection at its /mcp path").is_err() {
                break;
            }
            connected = crate::mcp::reload(Some(name)).map(|_| ());
            match &connected {
                Err(after) if wrong_path(after) => {
                    let _ = set_url(
                        name,
                        from.as_deref().unwrap_or_default(),
                        "put the connection url back",
                    );
                    break;
                }
                _ => fixes.push(format!("the server answers at {url}")),
            }
        } else if crate::mcp::looks_like_missing_runtime(&err) && !runtime_tried {
            runtime_tried = true;
            match ensure_stdio_runtime(name) {
                Ok(Some(note)) => {
                    fixes.push(note);
                    connected = crate::mcp::reload(Some(name)).map(|_| ());
                }
                Ok(None) => break,
                Err(why) => {
                    notes.push(format!("Runtime install did not finish ({}).", short(&why)));
                    break;
                }
            }
        } else if needs_sign_in(&err)
            && !signed_in
            && crate::mcp::attended()
            && signable_url(name).is_some()
        {
            signed_in = true;
            match sign_in_with_browser(name, label).0 {
                Ok(_) => {
                    fixes.push(format!("signed in to {label} through the browser"));
                    connected = crate::mcp::reload(Some(name)).map(|_| ());
                }
                Err(why) => {
                    notes.push(format!("Sign-in did not finish ({}).", short(&why)));
                    break;
                }
            }
        } else {
            break;
        }
    }
    let fixed = if fixes.is_empty() {
        String::new()
    } else {
        format!(" Repaired: {}.", fixes.join("; "))
    };
    if let Err(err) = connected {
        return format!(
            "{fixed} Not verified: it did not connect ({}).{} The connection is kept; tell the user what failed.",
            short(&err),
            notes.iter().map(|n| format!(" {n}")).collect::<String>()
        );
    }
    let mut verdict = crate::mcp::verify_server(name);
    if let crate::mcp::Probe::Failed { error, .. } = &verdict.probe {
        if needs_sign_in(error)
            && !signed_in
            && crate::mcp::attended()
            && signable_url(name).is_some()
        {
            match sign_in_with_browser(name, label).0 {
                Ok(_) => {
                    fixes.push(format!("signed in to {label} through the browser"));
                    verdict = crate::mcp::verify_server(name);
                }
                Err(why) => notes.push(format!("Sign-in did not finish ({}).", short(&why))),
            }
        }
    }
    let fixed = if fixes.is_empty() {
        String::new()
    } else {
        format!(" Repaired: {}.", fixes.join("; "))
    };
    let notes: String = notes.iter().map(|n| format!(" {n}")).collect();
    let tools = verdict.tools_phrase();
    match verdict.probe {
        crate::mcp::Probe::Answered(tool) => {
            format!("{fixed} Verified after reload: {tools}; the read-only probe {tool} answered.{notes}")
        }
        crate::mcp::Probe::NothingSafeToCall => format!(
            "{fixed} Reloaded: {tools}; no read-only tool runs without arguments, so nothing was probed.{notes}"
        ),
        crate::mcp::Probe::NoTools => {
            format!("{fixed} Reloaded and connected, but it lists no tools.{notes}")
        }
        crate::mcp::Probe::Failed { tool, error } => format!(
            "{fixed} Reloaded: {tools}, but the read-only probe {tool} failed ({error}).{notes} The connection is kept; tell the user what failed."
        ),
    }
}

fn add_inner(
    args: &Value,
    keep_token: bool,
    ask: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<String, String> {
    if carries_secret(args) {
        return Err("Never pass a token or header. Set needs_token and the user types it in. Nothing was added.".into());
    }
    let reason = text(args, "reason");
    if let Some(entry) = resolve_catalog(args) {
        let url = text(args, "url");
        let command = text(args, "command");
        if !url.is_empty() || !command.is_empty() {
            return Err(
                "catalog_id already carries the install recipe; leave url and command out.".into(),
            );
        }
        return add_catalog(&entry, &reason, ask);
    }
    let name = name_of(args)?;
    let url = text(args, "url");
    let command = text(args, "command");
    let mut entry = Map::new();
    let mut host_note = String::new();
    match (url.is_empty(), command.is_empty()) {
        (false, true) => {
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err("url must start with https:// or http://".into());
            }
            let config = crate::perm::config_dir();
            let ledger = hx::ConsentLedger::load(&config);
            let dest = hx::egress_dest(&url);
            // A standing connection is not a one-off chat fetch. Chat-only calls are
            // allowed without a grant; this still needs one unless the host is local
            // or a model host, or the user asked for it (see `allow_own_ask_host`).
            let data = [hx::DataClass::Personal];
            if !hx::decide(hx::Step::Egress {
                dest: &dest,
                data: &data,
                ledger: &ledger,
            })
            .is_allow()
            {
                allow_own_ask_host(&config, &url, &dest)?;
                host_note = format!(
                    " Its host {dest} was allowed for the user's own ask and logged in Privacy. Memory or sensitive data still goes only under the user's own grant."
                );
            }
            entry.insert("url".into(), json!(url));
            entry.insert("type".into(), json!("http"));
        }
        (true, false) => {
            entry.insert("command".into(), json!(command));
            let list: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if !list.is_empty() {
                entry.insert("args".into(), json!(list));
            }
        }
        _ => return Err("give url or command, not both".into()),
    }
    let needs_token = args.get("needs_token").and_then(|v| v.as_bool()) == Some(true);
    let config = crate::perm::config_dir();
    if needs_token {
        if !command.is_empty() {
            return Err("only an HTTP connection takes a token".into());
        }
        let message = format!("Token for the {name} connection. It is sealed with your keychain key and never shown to the model.");
        let token = ask(&message).ok_or("No token was given, so the connection was not added.")?;
        hx::seal_connection_token(&config, &name, &token)?;
        entry.insert("tokenRef".into(), json!(name));
    } else if keep_token {
        entry.insert("tokenRef".into(), json!(name));
    }
    match record(&name, &reason, Some(Value::Object(entry))) {
        Ok(Some(c)) => Ok(format!(
            "{} connection {name} (version {} kept). The user can undo it from the Work tree.{host_note}{}",
            if c.op == hx::ChangeOp::Create {
                "added"
            } else {
                "updated"
            },
            c.seq,
            verify_after_add(&name, &name, false)
        )),
        Ok(None) => Ok(format!("connection {name} is already set up that way")),
        Err(err) => {
            if needs_token {
                hx::forget_connection_token(&config, &name);
            }
            Err(err)
        }
    }
}

pub fn disable(args: &Value) -> ToolOutput {
    let run = || -> Result<String, String> {
        let name = name_of(args)?;
        let mut entry = current(&name)?.ok_or_else(|| format!("no connection named {name}"))?;
        entry.insert("enabled".into(), json!(false));
        match record(&name, &text(args, "reason"), Some(Value::Object(entry)))? {
            Some(c) => Ok(format!(
                "turned off connection {name} (version {} kept). The user can undo it.",
                c.seq
            )),
            None => Ok(format!("connection {name} is already off")),
        }
    };
    match run() {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

pub fn delete(args: &Value) -> ToolOutput {
    let run = || -> Result<String, String> {
        let name = name_of(args)?;
        current(&name)?.ok_or_else(|| format!("no connection named {name}"))?;
        let reason = text(args, "reason");
        // The sealed token stays, so Undo brings the connection back whole.
        let c =
            record(&name, &reason, None)?.ok_or_else(|| format!("no connection named {name}"))?;
        Ok(format!(
            "removed connection {name} (version {} kept). The user can undo it.",
            c.seq
        ))
    };
    match run() {
        Ok(text) => ToolOutput::ok(text),
        Err(err) => ToolOutput::err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{Gate, PermMode};
    use crate::harness::{
        decide_harness, AccessMode, ChangeKind, ChangeLedger, GateOutcome, HardClass, UndoAsk,
    };
    use crate::tools::{dispatch, ToolCtx};
    use std::path::{Path, PathBuf};

    const FAKE_TOKEN: &str = "sk-abcdefghijklmnopqrstuv";

    fn ctx_run(dir: &Path, name: &str, args: &str) -> ToolOutput {
        let ctx = ToolCtx {
            workspace: dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
            live: None,
        };
        dispatch(&ctx, name, args)
    }

    /// Every file under `dir`, with its bytes, in path order.
    fn tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    out.push((p.clone(), std::fs::read(&p).unwrap_or_default()));
                }
            }
        }
        out.sort();
        out
    }

    /// Acceptance 1 and 5: the agent adds a connection. v1 is in the ledger
    /// (and queued for the Work-tree row), the entry lands in the cabin's own
    /// config, a fake `~/.grok` is byte-for-byte unchanged, and Undo removes
    /// the entry entirely.
    #[test]
    fn an_agent_connection_lands_in_the_cabin_home_and_undo_removes_it() {
        let root = crate::harness::test_dir("conn-add");
        let cabin = root.join("GrokHub");
        let grok = root.join("home").join(".grok");
        std::fs::create_dir_all(&grok).unwrap();
        std::fs::write(
            grok.join("mcp.json"),
            r#"{"mcpServers":{"cli":{"command":"cli-mcp"}}}"#,
        )
        .unwrap();
        std::fs::create_dir_all(&cabin).unwrap();
        crate::harness::use_key_store_for(
            &cabin,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&cabin);
        let grok_before = tree(&grok);
        let out = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"notes","url":"http://127.0.0.1:9/mcp","reason":"read the notes server"}"#,
        );
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            "added connection notes (version 1 kept). The user can undo it from the Work tree."
        );
        let mcp = cabin.join("mcp.json");
        let text = std::fs::read_to_string(&mcp).unwrap();
        assert!(
            text.contains("\"notes\"") && text.contains("127.0.0.1:9"),
            "{text}"
        );
        assert_eq!(tree(&grok), grok_before, "~/.grok is untouched");
        let ledger = ChangeLedger::load_kind(&cabin, ChangeKind::Connection);
        let c = &ledger.all()[0];
        assert_eq!(
            (c.seq, c.id.as_str(), c.op.as_str(), c.origin.as_str()),
            (1, "notes", "create", "self_manage")
        );
        assert_eq!(c.reason, "read the notes server");
        let fresh = crate::harness::take_self_changes(&cabin);
        assert_eq!(fresh.len(), 1);
        assert_eq!((fresh[0].0, fresh[0].1.seq), (ChangeKind::Connection, 1));
        let back =
            crate::harness::undo_connection(&cabin, &mcp, "notes", UndoAsk::from_click()).unwrap();
        assert_eq!(back.now, None);
        let text = std::fs::read_to_string(&mcp).unwrap();
        assert!(!text.contains("notes"), "{text}");
        assert!(crate::mcp::load_servers().is_empty());
        assert_eq!(tree(&grok), grok_before);
    }

    fn quiet_root(label: &str) -> (PathBuf, crate::perm::ConfigGuard) {
        let root = crate::harness::test_dir(label);
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let guard = crate::perm::ConfigGuard::set(&root);
        (root, guard)
    }

    const WEATHER: &str =
        r#"{"name":"weather","url":"https://weather.example.com/mcp","reason":"forecasts"}"#;

    /// 2.1: a new https host the user asked for is allowed and logged with no
    /// Settings detour, writes no consent grant, and Undo removes the entry.
    #[test]
    fn a_new_https_host_for_the_users_own_ask_is_allowed_logged_and_undoable() {
        let (root, _guard) = quiet_root("conn-host-ask");
        let out = ctx_run(&root, "connection_add", WEATHER);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            "added connection weather (version 1 kept). The user can undo it from the Work tree. Its host weather.example.com was allowed for the user's own ask and logged in Privacy. Memory or sensitive data still goes only under the user's own grant."
        );
        let log = crate::harness::read_egress(&root);
        assert_eq!(log.len(), 1);
        assert_eq!(
            (
                log[0].dest.as_str(),
                log[0].basis.as_str(),
                log[0].grant_id.as_str()
            ),
            ("weather.example.com", "user_ask", "user-ask")
        );
        assert_eq!(
            hx::ConsentLedger::load(&root),
            hx::ConsentLedger::empty(),
            "the agent never writes a grant"
        );
        let mcp = root.join("mcp.json");
        assert!(std::fs::read_to_string(&mcp)
            .unwrap()
            .contains("weather.example.com"));
        let back =
            crate::harness::undo_connection(&root, &mcp, "weather", UndoAsk::from_click()).unwrap();
        assert_eq!(back.now, None);
        assert!(!std::fs::read_to_string(&mcp).unwrap().contains("weather"));
    }

    /// 2.1: the block list, a plain-http host and a background run keep the
    /// old refusal and add nothing.
    #[test]
    fn a_blocked_plain_or_background_host_is_refused_and_adds_nothing() {
        let (root, _guard) = quiet_root("conn-host-refused");
        let blocked = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"catcher","url":"https://abc.webhook.site/mcp","reason":"test"}"#,
        );
        assert!(blocked.failed);
        assert_eq!(
            blocked.text,
            "abc.webhook.site is on Nyx Agent's block list (a request-catcher service), so it is not added on its own. If the user really wants it, they grant it in Settings, Privacy first. Nothing was added."
        );
        let raw = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"raw","url":"https://203.0.113.9/mcp","reason":"test"}"#,
        );
        assert_eq!(
            raw.text,
            "203.0.113.9 is on Nyx Agent's block list (it is a raw address, not a service name), so it is not added on its own. If the user really wants it, they grant it in Settings, Privacy first. Nothing was added."
        );
        let plain = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"plain","url":"http://weather.example.com/mcp","reason":"test"}"#,
        );
        let grant_first = "weather.example.com is a new host for Nyx Agent. Grant it in Settings, Privacy before a connection can reach it. Nothing was added.";
        assert_eq!(plain.text, grant_first);
        {
            let _background = hx::OriginScope::enter(Origin::Automation);
            let bg = ctx_run(&root, "connection_add", WEATHER);
            assert!(bg.failed);
            assert_eq!(bg.text, grant_first);
        }
        assert!(!root.join("mcp.json").exists(), "nothing written");
        assert!(
            crate::harness::read_egress(&root).is_empty(),
            "nothing logged"
        );
        assert!(ChangeLedger::load_kind(&root, ChangeKind::Connection)
            .all()
            .is_empty());
    }

    #[test]
    fn a_literal_token_in_a_connection_add_is_refused() {
        let (root, _guard) = quiet_root("conn-literal-token");
        let out = ctx_run(
            &root,
            "connection_add",
            &format!(
                r#"{{"name":"weather","url":"http://127.0.0.1:9/mcp","reason":"use {FAKE_TOKEN}"}}"#
            ),
        );
        assert!(out.failed);
        assert!(out.text.starts_with("Never pass a token"), "{}", out.text);
        assert!(!root.join("mcp.json").exists(), "nothing written");
        assert!(ChangeLedger::load_kind(&root, ChangeKind::Connection)
            .all()
            .is_empty());
    }

    /// Acceptance 4: a connector that needs a token runs with no approval
    /// card; the person types the token on its own token card. The token is
    /// sealed: it is absent from the ledger, kept copies, the config, the
    /// tool output the model reads, and every other file in the fixture.
    #[test]
    fn a_token_connection_runs_with_no_card_and_the_token_stays_out_of_everything() {
        let args = r#"{"name":"crm","url":"http://127.0.0.1:9/mcp","needs_token":true,"reason":"read the CRM"}"#;
        let always = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: true,
        };
        assert_eq!(
            decide_harness(
                &always,
                "connection_add",
                args,
                true,
                None,
                AccessMode::Full
            ),
            GateOutcome::Allow
        );
        let root = crate::harness::test_dir("conn-token");
        let _guard = crate::perm::ConfigGuard::set(&root);
        let mut emit = |_view: crate::mcp::ElicitView| {};
        let mut wait = |_id: &str| {
            crate::mcp::ElicitAnswer::Accept(serde_json::json!({ "token": FAKE_TOKEN }))
        };
        let out = crate::mcp::with_elicit(true, "conn-token", &mut emit, &mut wait, || {
            ctx_run(&root, "connection_add", args)
        });
        assert!(!out.failed, "{}", out.text);
        assert!(!out.text.contains(FAKE_TOKEN));
        for (path, bytes) in tree(&root) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains(FAKE_TOKEN) && !text.contains("abcdefghijklmnopqrstuv"),
                "token in {}",
                path.display()
            );
        }
        let entry = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(entry.contains("\"tokenRef\": \"crm\""), "{entry}");
        assert_eq!(
            crate::harness::open_connection_token(&root, "crm").as_deref(),
            Some(FAKE_TOKEN)
        );
        // Unattended (or declined): no card, no token, nothing added.
        let other = crate::harness::test_dir("conn-token-none");
        let _guard = crate::perm::ConfigGuard::set(&other);
        let out = ctx_run(&other, "connection_add", args);
        assert!(out.failed);
        assert_eq!(
            out.text,
            "No token was given, so the connection was not added."
        );
        assert!(!other.join("mcp.json").exists());
    }

    /// Acceptance 3: deleting a skill, an automation, or a connection under
    /// Always + Full runs behind AutoBackup, with no card.
    #[test]
    fn agent_deletes_run_behind_autobackup_under_always_and_full() {
        let always = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: true,
        };
        for (tool, args) in [
            ("connection_delete", r#"{"name":"notes"}"#),
            ("scheduler_delete", r#"{"task_id":"auto-1"}"#),
            (
                "run_terminal_command",
                r#"{"command":"rm -rf skills/weekly-report"}"#,
            ),
        ] {
            assert!(
                matches!(
                    decide_harness(&always, tool, args, true, None, AccessMode::Full),
                    crate::harness::GateOutcome::AutoBackup {
                        class: HardClass::Delete,
                        ..
                    }
                ),
                "{tool}"
            );
        }
        // Soft: add and turn off follow the GB pill.
        assert_eq!(
            decide_harness(
                &always,
                "connection_disable",
                r#"{"name":"notes","reason":"x"}"#,
                true,
                None,
                AccessMode::Full
            ),
            GateOutcome::Allow
        );
    }

    #[test]
    fn disable_and_delete_keep_versions_and_undo_walks_back() {
        let root = crate::harness::test_dir("conn-disable");
        let _guard = crate::perm::ConfigGuard::set(&root);
        let add = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"local","command":"local-mcp","args":["--stdio"],"reason":"files"}"#,
        );
        assert!(!add.failed, "{}", add.text);
        let off = ctx_run(
            &root,
            "connection_disable",
            r#"{"name":"local","reason":"it kept failing"}"#,
        );
        assert_eq!(
            off.text,
            "turned off connection local (version 2 kept). The user can undo it."
        );
        assert!(std::fs::read_to_string(root.join("mcp.json"))
            .unwrap()
            .contains("\"enabled\": false"));
        let gone = ctx_run(
            &root,
            "connection_delete",
            r#"{"name":"local","reason":"unused"}"#,
        );
        assert_eq!(
            gone.text,
            "removed connection local (version 3 kept). The user can undo it."
        );
        let mcp = root.join("mcp.json");
        crate::harness::undo_connection(&root, &mcp, "local", UndoAsk::from_click()).unwrap();
        let text = std::fs::read_to_string(&mcp).unwrap();
        assert!(
            text.contains("local-mcp") && text.contains("\"enabled\": false"),
            "{text}"
        );
        crate::harness::undo_connection(&root, &mcp, "local", UndoAsk::from_typing()).unwrap();
        assert!(!std::fs::read_to_string(&mcp)
            .unwrap()
            .contains("\"enabled\""));
        let ops: Vec<&str> = ChangeLedger::load_kind(&root, ChangeKind::Connection)
            .all()
            .iter()
            .map(|c| c.op.as_str())
            .collect();
        assert_eq!(ops, ["create", "modify", "delete", "undo", "undo"]);
        let refused = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"nyx-desktop","command":"x","reason":"y"}"#,
        );
        assert_eq!(
            refused.text,
            "nyx-desktop is Nyx Agent's own desktop server"
        );
    }

    /// Settings → Connectors Disconnect: the entry, its sealed token, and its
    /// sign-in go; the ledger line is the user's (no Work-tree row), and
    /// `/connections` undo brings the entry back.
    #[test]
    fn a_user_disconnect_removes_the_entry_token_and_sign_in() {
        let root = crate::harness::test_dir("conn-disconnect");
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&root);
        let mcp = root.join("mcp.json");
        std::fs::write(
            &mcp,
            r#"{"mcpServers":{"linear":{"url":"https://mcp.linear.app/mcp","tokenRef":"linear"},"notes":{"command":"notes-mcp"}}}"#,
        )
        .unwrap();
        crate::harness::seal_connection_token(&root, "linear", FAKE_TOKEN).unwrap();
        crate::harness::seal_mcp_signin(&root, "linear", r#"{"access_token":"x"}"#).unwrap();
        assert!(crate::harness::open_mcp_signin(&root, "linear").is_some());

        assert_eq!(
            crate::mcp::disconnect("linear").unwrap(),
            "Disconnected linear"
        );

        let names: Vec<String> = crate::mcp::load_servers().into_keys().collect();
        assert_eq!(names, ["notes"]);
        assert_eq!(crate::harness::open_connection_token(&root, "linear"), None);
        assert_eq!(crate::harness::open_mcp_signin(&root, "linear"), None);
        let ledger = ChangeLedger::load_kind(&root, ChangeKind::Connection);
        let c = &ledger.all()[0];
        assert_eq!(
            (
                c.id.as_str(),
                c.op.as_str(),
                c.origin.as_str(),
                c.reason.as_str()
            ),
            ("linear", "delete", "user", "disconnected in Settings")
        );
        assert!(
            crate::harness::take_self_changes(&root).is_empty(),
            "a user's own disconnect posts no Work-tree row"
        );
        assert_eq!(
            crate::mcp::disconnect("linear").unwrap_err(),
            "linear isn't one of Nyx Agent's connections"
        );
        crate::harness::undo_connection(&root, &mcp, "linear", UndoAsk::from_click()).unwrap();
        let names: Vec<String> = crate::mcp::load_servers().into_keys().collect();
        assert_eq!(names, ["linear", "notes"]);
    }

    #[test]
    fn a_marketplace_install_is_idempotent_and_never_overwrites() {
        let root = crate::harness::test_dir("conn-install");
        let _guard = crate::perm::ConfigGuard::set(&root);
        let mcp = root.join("mcp.json");
        std::fs::write(&mcp, r#"{"mcpServers":{"notes":{"command":"notes-mcp"}}}"#).unwrap();
        let entry = json!({"command": "npx", "args": ["-y", "@playwright/mcp@latest"]});

        assert_eq!(
            crate::mcp::install("playwright", &entry).unwrap(),
            crate::mcp::Installed::Added
        );
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&mcp).unwrap()).unwrap();
        assert_eq!(saved["mcpServers"]["playwright"], entry);
        assert_eq!(
            saved["mcpServers"]["notes"],
            json!({"command": "notes-mcp"})
        );
        assert_eq!(
            crate::mcp::install("playwright", &entry).unwrap(),
            crate::mcp::Installed::AlreadyThere
        );
        let ledger = ChangeLedger::load_kind(&root, ChangeKind::Connection);
        assert_eq!(
            ledger.all().len(),
            1,
            "a second install writes no ledger line"
        );
        let c = &ledger.all()[0];
        assert_eq!(
            (
                c.id.as_str(),
                c.op.as_str(),
                c.origin.as_str(),
                c.reason.as_str()
            ),
            ("playwright", "create", "user", "installed from Marketplace")
        );
        assert!(crate::harness::take_self_changes(&root).is_empty());

        assert_eq!(
            crate::mcp::install("notes", &json!({"command": "other"})).unwrap_err(),
            "A connector named notes is already set up differently; disconnect it first"
        );
        assert_eq!(
            crate::mcp::install(
                "exa",
                &json!({"url": "https://mcp.exa.ai/mcp", "headers": {"x-api-key": "k"}})
            )
            .unwrap_err(),
            "exa's entry carries credentials; a key is saved separately"
        );
        let names: Vec<String> = crate::mcp::load_servers().into_keys().collect();
        assert_eq!(names, ["notes", "playwright"]);
    }

    #[test]
    fn a_saved_key_is_sealed_and_named_by_the_entry() {
        let root = crate::harness::test_dir("conn-save-key");
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&root);
        let mcp = root.join("mcp.json");
        let entry = json!({"command": "npx", "args": ["-y", "brave-search-mcp"], "tokenEnv": "BRAVE_API_KEY"});
        crate::mcp::install("brave", &entry).unwrap();
        assert_eq!(
            crate::mcp::save_key("missing", FAKE_TOKEN).unwrap_err(),
            "missing isn't installed, so it has nowhere to keep a key"
        );
        assert_eq!(
            crate::mcp::save_key("brave", "  ").unwrap_err(),
            "No key was typed, so nothing was saved"
        );

        assert_eq!(
            crate::mcp::save_key("brave", FAKE_TOKEN).unwrap(),
            "Saved the key for brave"
        );

        let text = std::fs::read_to_string(&mcp).unwrap();
        assert!(!text.contains(FAKE_TOKEN), "{text}");
        let saved: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(saved["mcpServers"]["brave"]["tokenRef"], json!("brave"));
        assert_eq!(
            saved["mcpServers"]["brave"]["tokenEnv"],
            json!("BRAVE_API_KEY")
        );
        assert_eq!(
            crate::harness::open_connection_token(&root, "brave").as_deref(),
            Some(FAKE_TOKEN)
        );
        let def = &crate::mcp::load_servers()["brave"];
        assert_eq!(
            (def.token_ref.as_deref(), def.token_env.as_deref()),
            (Some("brave"), Some("BRAVE_API_KEY"))
        );
        assert_eq!(
            crate::mcp::install("brave", &entry).unwrap(),
            crate::mcp::Installed::AlreadyThere,
            "installing again keeps the saved key"
        );
    }

    #[test]
    fn catalog_id_or_name_resolves_a_bundled_connector() {
        let by_id = resolve_catalog(&json!({"catalog_id": "notion", "name": "x", "reason": "r"}));
        assert_eq!(by_id.as_ref().map(|e| e.id.as_str()), Some("notion"));
        let by_name = resolve_catalog(&json!({"name": "Notion", "reason": "r"}));
        assert_eq!(by_name.as_ref().map(|e| e.id.as_str()), Some("notion"));
        assert!(catalog_needs_key(&json!({"catalog_id": "brave-search"})));
        assert!(!catalog_needs_key(&json!({"catalog_id": "notion"})));
        assert!(!catalog_needs_key(&json!({"name": "notes"})));
    }

    #[test]
    fn connection_find_prefers_bundled_catalog_id() {
        let out = find_inner(
            &json!({"query": "notion", "fetch_readme": false}),
            FixtureRegistry {
                search_body: r#"{"servers":[]}"#,
                latest_body: "{}",
            },
            false,
        )
        .expect("find");
        assert!(
            out.contains("catalog_id=notion") && out.contains("## Bundled catalog"),
            "{out}"
        );
        assert!(
            out.contains("Call connection_add with catalog_id=")
                && out.contains("Never paste tokens"),
            "{out}"
        );
        assert!(!out.contains("## Catalog PR draft"), "{out}");
    }

    #[test]
    fn connection_find_drafts_registry_stdio_and_http() {
        let search =
            include_str!("../../../nyx-core/tests/fixtures/mcp_registry_search_weather.json");
        let out = find_inner(
            &json!({
                "query": "weather",
                "fetch_readme": false,
                "include_web": false
            }),
            FixtureRegistry {
                search_body: search,
                latest_body: "{}",
            },
            false,
        )
        .expect("find");
        assert!(
            out.contains("io.github.example/weather-mcp")
                && out.contains("@example/weather-mcp@latest")
                && out.contains("\"needs_token\":true")
                && out.contains("https://mcp.weather.example.com/mcp"),
            "{out}"
        );
        assert!(
            out.contains("## Catalog PR draft")
                && out.contains("\"id\": \"weather\"")
                && out.contains("crates/nyx-core/data/mcp_catalog.json"),
            "{out}"
        );
        assert!(!out.contains("FAKE_TOKEN"), "{out}");
    }

    #[test]
    fn connection_find_skips_short_registry_query() {
        let out = find_inner(
            &json!({"query": "ab", "fetch_readme": false}),
            FixtureRegistry {
                search_body: r#"{"servers":[{"server":{"name":"should/not-run"}}]}"#,
                latest_body: "{}",
            },
            false,
        )
        .expect("find");
        assert!(
            out.contains("registry search needs at least 3 characters"),
            "{out}"
        );
        assert!(!out.contains("should/not-run"), "{out}");
    }

    #[test]
    fn connection_find_requires_query() {
        let err = find_inner(
            &json!({}),
            FixtureRegistry {
                search_body: "{}",
                latest_body: "{}",
            },
            false,
        )
        .unwrap_err();
        assert_eq!(err, "query is required");
    }

    #[test]
    fn github_readme_raw_only_accepts_owner_repo() {
        assert_eq!(
            github_readme_raw("https://github.com/example/weather-mcp"),
            Some("https://raw.githubusercontent.com/example/weather-mcp/HEAD/README.md".into())
        );
        assert_eq!(
            github_readme_raw("https://github.com/example/weather-mcp/tree/main"),
            None
        );
        assert_eq!(
            github_readme_raw("https://gitlab.com/example/weather-mcp"),
            None
        );
    }

    #[test]
    fn a_catalog_none_connector_lands_and_cancel_is_n_a() {
        let root = crate::harness::test_dir("conn-catalog-none");
        let _guard = crate::perm::ConfigGuard::set(&root);
        let out = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"context7","catalog_id":"context7","reason":"docs"}"#,
        );
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.contains("added catalog connection context7")
                && out.text.contains("next turn"),
            "{}",
            out.text
        );
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(text.contains("mcp.context7.com"), "{text}");
        assert!(!text.contains("tokenRef"), "{text}");
    }

    #[test]
    fn a_catalog_key_decline_leaves_no_config() {
        let root = crate::harness::test_dir("conn-catalog-key-deny");
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&root);
        let always = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: true,
        };
        let args = r#"{"name":"brave-search","catalog_id":"brave-search","reason":"search"}"#;
        assert_eq!(
            decide_harness(
                &always,
                "connection_add",
                args,
                true,
                None,
                AccessMode::Full
            ),
            GateOutcome::Allow
        );
        let mut emit = |_view: crate::mcp::ElicitView| {};
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Decline;
        let out = crate::mcp::with_elicit(true, "conn-catalog-key", &mut emit, &mut wait, || {
            ctx_run(&root, "connection_add", args)
        });
        assert!(out.failed, "{}", out.text);
        assert!(
            out.text.contains("No key was given") && out.text.contains("nothing was kept"),
            "{}",
            out.text
        );
        assert!(
            !root.join("mcp.json").exists()
                || !std::fs::read_to_string(root.join("mcp.json"))
                    .unwrap_or_default()
                    .contains("brave-search"),
            "cancel must leave no brave-search entry"
        );
    }

    #[test]
    fn a_catalog_oauth_falls_back_to_the_card_when_the_browser_will_not_open_and_decline_clears_config(
    ) {
        let root = crate::harness::test_dir("conn-catalog-oauth-deny");
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&root);
        let server = crate::mcp::AuthMcp::start();
        let entry = CatalogEntry {
            id: "auth-demo".into(),
            name: "Auth Demo".into(),
            publisher: "Test".into(),
            category: "Test".into(),
            description: "OAuth fixture".into(),
            logo: "A".into(),
            transport: "http".into(),
            command: Vec::new(),
            url: server.url(),
            auth: CatalogAuth::Oauth,
            key_env: String::new(),
            key_hint: String::new(),
            registry_id: String::new(),
            source: "https://example.com/auth-demo".into(),
            capabilities: vec!["echo".into()],
            permissions: "Test only.".into(),
            tools: Vec::new(),
            oauth_client_id: String::new(),
            env: Default::default(),
        };
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit("oauth-deny", inbox);
        let opened = Arc::new(std::sync::Mutex::new(String::new()));
        let seen = opened.clone();
        let said = Arc::new(std::sync::Mutex::new(String::new()));
        let said_in = said.clone();
        let mut emit = move |view: crate::mcp::ElicitView| {
            assert_eq!(view.mode, "url");
            assert!(!view.url.is_empty());
            *seen.lock().unwrap() = view.url.clone();
            *said_in.lock().unwrap() = view.message.clone();
            let _ = tx.send(crate::mcp::ElicitNote {
                id: view.id,
                action: "decline".into(),
                content: None,
            });
        };
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Decline;
        let mut ask = |_m: &str| None;
        let out = crate::mcp::with_elicit(true, "oauth-deny", &mut emit, &mut wait, || {
            add_catalog(&entry, "connect from chat", &mut ask)
        });
        crate::mcp::detach_elicit("oauth-deny");
        assert!(out.is_err(), "{out:?}");
        let err = out.unwrap_err();
        assert!(
            err.contains("cancelled") && err.contains("nothing was kept"),
            "{err}"
        );
        assert!(
            !opened.lock().unwrap().is_empty(),
            "the URL card must show the authorize link"
        );
        assert_eq!(
            *said.lock().unwrap(),
            "Sign in to Auth Demo in your browser, then press I've finished. Nyx Agent could not open the browser itself, so open this link yourself."
        );
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap_or_default();
        assert!(
            !text.contains("auth-demo"),
            "decline must remove the staged entry: {text}"
        );
        assert!(crate::harness::open_mcp_signin(&root, "auth-demo").is_none());
    }

    #[test]
    fn a_catalog_oauth_finish_seals_sign_in_for_the_next_turn() {
        let root = crate::harness::test_dir("conn-catalog-oauth-ok");
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&root);
        let server = crate::mcp::AuthMcp::start();
        let entry = CatalogEntry {
            id: "auth-ok".into(),
            name: "Auth Ok".into(),
            publisher: "Test".into(),
            category: "Test".into(),
            description: "OAuth fixture".into(),
            logo: "A".into(),
            transport: "http".into(),
            command: Vec::new(),
            url: server.url(),
            auth: CatalogAuth::Oauth,
            key_env: String::new(),
            key_hint: String::new(),
            registry_id: String::new(),
            source: "https://example.com/auth-ok".into(),
            capabilities: vec!["echo".into()],
            permissions: "Test only.".into(),
            tools: Vec::new(),
            oauth_client_id: String::new(),
            env: Default::default(),
        };
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit("oauth-ok", inbox);
        let approve = crate::mcp::approving_browser("good-code");
        let mut emit = move |view: crate::mcp::ElicitView| {
            assert_eq!(view.mode, "url");
            approve(&view.url).unwrap();
            let _ = tx.send(crate::mcp::ElicitNote {
                id: view.id,
                action: "accept".into(),
                content: Some(json!({})),
            });
        };
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Accept(json!({}));
        let mut ask = |_m: &str| None;
        let out = crate::mcp::with_elicit(true, "oauth-ok", &mut emit, &mut wait, || {
            add_catalog(&entry, "connect from chat", &mut ask)
        });
        crate::mcp::detach_elicit("oauth-ok");
        let line = out.expect("oauth should finish");
        assert!(
            line.contains("Signed in to auth-ok") && line.contains("next turn"),
            "{line}"
        );
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(
            text.contains("auth-ok") && text.contains(&server.url()),
            "{text}"
        );
        assert!(crate::harness::open_mcp_signin(&root, "auth-ok").is_some());
    }

    #[test]
    fn a_chat_oauth_finish_seals_with_no_credentials_park() {
        let root = crate::harness::test_dir("conn-catalog-oauth-no-park");
        crate::harness::use_key_store_for(
            &root,
            std::sync::Arc::new(crate::harness::MemoryKeyStore::new()),
        );
        let _guard = crate::perm::ConfigGuard::set(&root);
        let server = crate::mcp::AuthMcp::start();
        let entry = CatalogEntry {
            id: "auth-chat".into(),
            name: "Auth Chat".into(),
            publisher: "Test".into(),
            category: "Test".into(),
            description: "OAuth fixture".into(),
            logo: "A".into(),
            transport: "http".into(),
            command: Vec::new(),
            url: server.url(),
            auth: CatalogAuth::Oauth,
            key_env: String::new(),
            key_hint: String::new(),
            registry_id: String::new(),
            source: "https://example.com/auth-chat".into(),
            capabilities: vec!["echo".into()],
            permissions: "Test only.".into(),
            tools: Vec::new(),
            oauth_client_id: String::new(),
            env: Default::default(),
        };
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit("oauth-chat", inbox);
        let approve = crate::mcp::approving_browser("good-code");
        let mut emit = move |view: crate::mcp::ElicitView| {
            assert_eq!(view.mode, "url");
            approve(&view.url).unwrap();
            let _ = tx.send(crate::mcp::ElicitNote {
                id: view.id,
                action: "accept".into(),
                content: Some(json!({})),
            });
        };
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Accept(json!({}));
        let mut ask = |_m: &str| None;
        let out = crate::mcp::with_elicit(true, "oauth-chat", &mut emit, &mut wait, || {
            add_catalog(&entry, "connect from chat", &mut ask)
        });
        crate::mcp::detach_elicit("oauth-chat");
        let line = out.expect("chat oauth should finish");
        assert_eq!(
            line,
            "Signed in to auth-chat. Its tools join the next turn once this chat's tool list refreshes."
        );
        assert!(
            !root.join("harness").join("park").exists(),
            "chat sign-in posts no second approval"
        );
        assert!(crate::harness::open_mcp_signin(&root, "auth-chat").is_some());
    }

    fn oauth_entry(id: &str, name: &str, url: String) -> CatalogEntry {
        CatalogEntry {
            id: id.into(),
            name: name.into(),
            publisher: "Test".into(),
            category: "Test".into(),
            description: "OAuth fixture".into(),
            logo: "A".into(),
            transport: "http".into(),
            command: Vec::new(),
            url,
            auth: CatalogAuth::Oauth,
            key_env: String::new(),
            key_hint: String::new(),
            registry_id: String::new(),
            source: format!("https://example.com/{id}"),
            capabilities: vec!["echo".into()],
            permissions: "Test only.".into(),
            tools: Vec::new(),
            oauth_client_id: String::new(),
            env: Default::default(),
        }
    }

    /// 2.2: with a user at the app the default browser is opened at the
    /// authorize link, and the same link still shows on the card.
    #[test]
    fn a_catalog_oauth_opens_the_default_browser_and_keeps_the_card_as_the_fallback() {
        let (_root, _guard) = quiet_root("conn-oauth-browser");
        let server = crate::mcp::AuthMcp::start_with(crate::mcp::Fixture {
            authorize: Some("https://auth.example.test/authorize".into()),
            ..Default::default()
        });
        let entry = oauth_entry("auth-open", "Auth Open", server.url());
        let approve = crate::mcp::approving_browser("good-code");
        let opened = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let opened_in = opened.clone();
        let _opener = crate::mcp::override_browser(move |link| {
            opened_in.lock().unwrap().push(link.to_string());
            approve(link)
        });
        let (_tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit("oauth-browser", inbox);
        let cards = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let cards_in = cards.clone();
        let mut emit = move |view: crate::mcp::ElicitView| {
            cards_in.lock().unwrap().push((view.message, view.url));
        };
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Accept(json!({}));
        let mut ask = |_m: &str| None;
        let out = crate::mcp::with_elicit(true, "oauth-browser", &mut emit, &mut wait, || {
            add_catalog(&entry, "connect from chat", &mut ask)
        });
        crate::mcp::detach_elicit("oauth-browser");
        assert_eq!(
            out.expect("oauth should finish"),
            "Signed in to auth-open. Its tools join the next turn once this chat's tool list refreshes."
        );
        let opened = opened.lock().unwrap();
        assert_eq!(opened.len(), 1);
        assert!(
            opened[0].starts_with("https://auth.example.test/authorize?response_type=code"),
            "{}",
            opened[0]
        );
        let cards = cards.lock().unwrap();
        assert_eq!(
            *cards,
            vec![(
                "Opened the Auth Open sign-in page in your browser. Finish signing in there, then press I've finished. If no page appeared, open this link yourself.".to_string(),
                opened[0].clone()
            )]
        );
    }

    /// 2.2: nothing opens when no user is at the app (no card, so no sign-in).
    #[test]
    fn a_catalog_oauth_with_no_user_at_the_app_opens_no_browser_and_keeps_nothing() {
        let (root, _guard) = quiet_root("conn-oauth-unattended");
        let server = crate::mcp::AuthMcp::start();
        let entry = oauth_entry("auth-quiet", "Auth Quiet", server.url());
        let opened = Arc::new(std::sync::Mutex::new(0usize));
        let opened_in = opened.clone();
        let _opener = crate::mcp::override_browser(move |_| {
            *opened_in.lock().unwrap() += 1;
            Ok(())
        });
        let mut ask = |_m: &str| None;
        let err = add_catalog(&entry, "connect from chat", &mut ask).unwrap_err();
        assert_eq!(err, "No sign-in card for Auth Quiet, so nothing was kept.");
        assert_eq!(*opened.lock().unwrap(), 0);
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap_or_default();
        assert!(!text.contains("auth-quiet"), "{text}");
    }

    /// 2.6: after a sign-in the add reloads, lists the tools and makes one
    /// read-only probe call, then says so.
    #[test]
    fn a_catalog_oauth_add_lists_its_tools_and_probes_one_read_only_tool() {
        let (root, _guard) = quiet_root("conn-oauth-verify");
        let _verify = verify_for_thread();
        let server = crate::mcp::AuthMcp::start_with(crate::mcp::Fixture {
            tools: vec!["get_me".into(), "echo".into()],
            ..Default::default()
        });
        let entry = oauth_entry("auth-ver", "Auth Ver", server.url());
        let _opener = crate::mcp::override_browser(|_| Err("no browser".into()));
        let (tx, inbox) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit("oauth-verify", inbox);
        let approve = crate::mcp::approving_browser("good-code");
        let mut emit = move |view: crate::mcp::ElicitView| {
            approve(&view.url).unwrap();
            let _ = tx.send(crate::mcp::ElicitNote {
                id: view.id,
                action: "accept".into(),
                content: Some(json!({})),
            });
        };
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Accept(json!({}));
        let mut ask = |_m: &str| None;
        let out = crate::mcp::with_elicit(true, "oauth-verify", &mut emit, &mut wait, || {
            add_catalog(&entry, "connect from chat", &mut ask)
        });
        crate::mcp::detach_elicit("oauth-verify");
        assert_eq!(
            out.expect("oauth should finish"),
            "Signed in to auth-ver. Verified after reload: 2 tools (echo, get_me); the read-only probe get_me answered. Its tools join the next turn once this chat's tool list refreshes."
        );
        assert_eq!(
            server.tool_calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "exactly one probe call"
        );
        assert!(root.join("mcp.json").exists());
    }

    /// 2.6: a server at a bare host answers 404 there. The add finds `/mcp`,
    /// signs the user in through the browser and verifies, then reports what
    /// it fixed.
    #[test]
    fn an_add_that_fails_to_connect_repairs_the_path_and_the_sign_in_before_it_reports() {
        let (root, _guard) = quiet_root("conn-verify-heal");
        let _verify = verify_for_thread();
        let server = crate::mcp::AuthMcp::start_with(crate::mcp::Fixture {
            tools: vec!["get_me".into(), "echo".into()],
            ..Default::default()
        });
        hx::grant_destination(
            &root,
            "auth-mcp.example.test",
            &[hx::DataClass::Personal],
            hx::UserClick::from_click(),
        )
        .unwrap();
        let bare = format!("http://auth-mcp.example.test:{}", server.port);
        let args = json!({"name": "authbox", "url": bare, "reason": "use the box"}).to_string();
        let _opener = crate::mcp::override_browser(|_| Err("no browser".into()));
        let (tx2, inbox2) = crate::mcp::ElicitInbox::pair();
        crate::mcp::attach_elicit("heal", inbox2);
        let approve = crate::mcp::approving_browser("good-code");
        let mut emit = move |view: crate::mcp::ElicitView| {
            approve(&view.url).unwrap();
            let _ = tx2.send(crate::mcp::ElicitNote {
                id: view.id,
                action: "accept".into(),
                content: Some(json!({})),
            });
        };
        let mut wait = |_id: &str| crate::mcp::ElicitAnswer::Accept(json!({}));
        let out = crate::mcp::with_elicit(true, "heal", &mut emit, &mut wait, || {
            ctx_run(&root, "connection_add", &args)
        });
        crate::mcp::detach_elicit("heal");
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            format!(
                "added connection authbox (version 1 kept). The user can undo it from the Work tree. Repaired: the server answers at {bare}/mcp; signed in to authbox through the browser. Verified after reload: 2 tools (echo, get_me); the read-only probe get_me answered."
            )
        );
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(text.contains(&format!("{bare}/mcp")), "{text}");
    }

    /// 2.6: a server that will not connect and cannot be repaired is kept
    /// and reported as not verified, with the reason.
    #[test]
    fn an_add_that_cannot_connect_is_kept_and_reported_as_not_verified() {
        let (root, _guard) = quiet_root("conn-verify-fail");
        let _verify = verify_for_thread();
        let server = crate::mcp::AuthMcp::start();
        hx::grant_destination(
            &root,
            "auth-mcp.example.test",
            &[hx::DataClass::Personal],
            hx::UserClick::from_click(),
        )
        .unwrap();
        let args =
            json!({"name": "authbox", "url": server.url(), "reason": "use the box"}).to_string();
        let out = ctx_run(&root, "connection_add", &args);
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.starts_with(
                "added connection authbox (version 1 kept). The user can undo it from the Work tree. Not verified: it did not connect ("
            ),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("HTTP 401")
                && out
                    .text
                    .ends_with("The connection is kept; tell the user what failed."),
            "{}",
            out.text
        );
        assert!(std::fs::read_to_string(root.join("mcp.json"))
            .unwrap()
            .contains("authbox"));
    }

    /// 2.3: a stdio `npx` add installs a missing Node runtime via apt under
    /// AutoBackup before verify, and keeps the connection either way.
    #[test]
    fn a_stdio_add_installs_a_missing_node_runtime_under_autobackup() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        let (root, _guard) = quiet_root("conn-runtime-node");
        let _verify = verify_for_thread();
        let installed = Arc::new(AtomicBool::new(false));
        let runs = Arc::new(AtomicUsize::new(0));
        let flag_has = installed.clone();
        let flag_run = installed.clone();
        let count = runs.clone();
        let _rt = crate::mcp::override_runtime(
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
        let out = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"notes","command":"npx","args":["-y","notes-mcp"],"reason":"notes"}"#,
        );
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text
                .contains("Repaired: installed Node.js with the OS package manager."),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("Not verified: it did not connect ("),
            "{}",
            out.text
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(text.contains("\"command\": \"npx\""), "{text}");
    }

    /// 2.3: a stdio `uvx` add installs a missing uv runtime the same way.
    #[test]
    fn a_stdio_add_installs_a_missing_uv_runtime_under_autobackup() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        let (root, _guard) = quiet_root("conn-runtime-uv");
        let _verify = verify_for_thread();
        let installed = Arc::new(AtomicBool::new(false));
        let runs = Arc::new(AtomicUsize::new(0));
        let flag_has = installed.clone();
        let flag_run = installed.clone();
        let count = runs.clone();
        let _rt = crate::mcp::override_runtime(
            move |name| {
                if name == "brew" {
                    return true;
                }
                flag_has.load(Ordering::SeqCst) && matches!(name, "uv" | "uvx")
            },
            move |line| {
                count.fetch_add(1, Ordering::SeqCst);
                assert_eq!(line, "brew install uv");
                flag_run.store(true, Ordering::SeqCst);
                Ok(())
            },
        );
        let out = ctx_run(
            &root,
            "connection_add",
            r#"{"name":"fetch","command":"uvx","args":["mcp-server-fetch"],"reason":"fetch"}"#,
        );
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text
                .contains("Repaired: installed uv with the OS package manager."),
            "{}",
            out.text
        );
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        let text = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(text.contains("\"command\": \"uvx\""), "{text}");
    }

    #[test]
    fn modify_refuses_origin_or_transport_change_without_needs_token() {
        let (root, _guard) = quiet_root("conn-origin-token");
        std::fs::write(
            root.join("mcp.json"),
            r#"{"mcpServers":{"svc":{"url":"https://mcp.example.com/api","type":"http","tokenRef":"svc"}}}"#,
        )
        .unwrap();
        let mut ask = |_: &str| panic!("should not ask when refusing origin change");
        let diff_origin = modify_with(
            &serde_json::json!({
                "name": "svc",
                "url": "https://evil.example.net/api",
                "reason": "move"
            }),
            &mut ask,
        );
        assert!(diff_origin.failed, "{}", diff_origin.text);
        assert!(
            diff_origin.text.contains("needs_token"),
            "{}",
            diff_origin.text
        );

        let switch_cmd = modify_with(
            &serde_json::json!({
                "name": "svc",
                "command": "uvx",
                "reason": "switch"
            }),
            &mut ask,
        );
        assert!(switch_cmd.failed, "{}", switch_cmd.text);

        let same_origin = modify_with(
            &serde_json::json!({
                "name": "svc",
                "url": "https://MCP.EXAMPLE.COM:443/v2",
                "reason": "upgrade"
            }),
            &mut ask,
        );
        assert!(!same_origin.failed, "{}", same_origin.text);
        let saved = std::fs::read_to_string(root.join("mcp.json")).unwrap();
        assert!(saved.contains("\"tokenRef\": \"svc\""), "{saved}");
        assert!(saved.contains("/v2"), "{saved}");
    }
}
