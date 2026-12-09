//! Spike-5c: Grok's own tools for its skills, connections, and automations.
//!
//! One static table ([`SELF_TOOLS`]) names every tool and its class. Both
//! callers read it: the `grokhub --mcp-self` server that Grok Build sees as
//! `grokhub-self` (path A, cabin MCP dispatch), and the native Lab engine
//! (path E). Neither adds a gate: `harness::decide` classifies these tools
//! through `hard_class` / `hard_floor` like any other call, so delete and
//! credentials park a hard card even under Always, and a target under harness
//! policy, consent, egress, or Access is refused before any ledger is touched
//! ([`scope_guard`]).
//!
//! Rule 4: the agent never widens its own permissions. These tools reach
//! skills, connections, automations, Pulse's Steam source, the Know me tags
//! (read only), and nothing else.

pub mod mcp;
mod ops;
pub mod work;

use serde_json::{json, Value};

pub use ops::{run, skill_creates_today, SelfCtx};

/// The MCP server name Grok Build registers (tools show as `grokhub-self__<tool>`).
pub use nyx_core::SELF_MCP_SERVER;

/// At most this many new skills a day from these tools (flagged for user).
pub const SKILL_CREATE_DAY_CAP: usize = 5;

/// How a self-manage tool is gated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfClass {
    /// Lists only. Never parks.
    Read,
    /// Create, modify, disable, enable: logged with Undo, follows the GB pill.
    Soft,
    /// A new automation: logged with Undo, and it always parks a card for
    /// your yes first, since the job runs on its own later.
    NewAutomation,
    /// Hard class delete: always parks a card.
    Delete,
    /// Hard class credentials: a connection that needs a token.
    Credentials,
}

impl SelfClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Soft => "soft",
            Self::NewAutomation => "new_automation",
            Self::Delete => "delete",
            Self::Credentials => "credentials",
        }
    }

    /// The harness hard class, when there is one.
    pub fn hard(self) -> Option<crate::harness::HardClass> {
        match self {
            Self::Read | Self::Soft => None,
            Self::NewAutomation => Some(crate::harness::HardClass::Automation),
            Self::Delete => Some(crate::harness::HardClass::Delete),
            Self::Credentials => Some(crate::harness::HardClass::Credentials),
        }
    }
}

/// Every self-manage tool and its base class. `connection_add` and
/// `connection_modify` become [`SelfClass::Credentials`] with `needs_token`
/// ([`self_class`]).
pub const SELF_TOOLS: &[(&str, SelfClass)] = &[
    ("skill_list", SelfClass::Read),
    ("skill_create", SelfClass::Soft),
    ("skill_modify", SelfClass::Soft),
    ("skill_disable", SelfClass::Soft),
    ("skill_enable", SelfClass::Soft),
    ("skill_delete", SelfClass::Delete),
    ("connection_list", SelfClass::Read),
    ("connection_reload", SelfClass::Read),
    ("connection_find", SelfClass::Read),
    ("connection_add", SelfClass::Soft),
    ("connection_modify", SelfClass::Soft),
    ("connection_disable", SelfClass::Soft),
    ("connection_remove", SelfClass::Delete),
    ("automation_list", SelfClass::Read),
    ("automation_create", SelfClass::NewAutomation),
    ("automation_modify", SelfClass::Soft),
    ("automation_disable", SelfClass::Soft),
    ("automation_delete", SelfClass::Delete),
    ("pulse_steam", SelfClass::Soft),
    ("module_setup", SelfClass::Soft),
    ("know_me_tags", SelfClass::Read),
];

/// The table name for a native name (`skill_create`) or a Grok Build MCP name
/// (`grokhub-self__skill_create`). Another server's tool of the same leaf is
/// not ours.
pub fn self_tool(name: &str) -> Option<&'static str> {
    let leaf = match name.split_once("__") {
        Some((server, leaf)) if server == SELF_MCP_SERVER => leaf,
        Some(_) => return None,
        None => name,
    };
    SELF_TOOLS
        .iter()
        .find(|(n, _)| *n == leaf)
        .map(|(n, _)| *n)
        .or_else(|| work::work_tool(leaf))
}

/// The base class of a table name, from [`SELF_TOOLS`] or the lazy
/// [`work::WORK_TOOLS`].
fn base_class(tool: &str) -> Option<SelfClass> {
    SELF_TOOLS
        .iter()
        .find(|(n, _)| *n == tool)
        .map(|(_, c)| *c)
        .or_else(|| work::class(tool))
}

/// Path E: run one call on the native engine. A token is asked on the
/// cabin's masked elicit card, as Spike-5b's `connection_add` does.
/// `session` is the chat that called it.
pub(crate) fn run_native(
    name: &str,
    args: &Value,
    session: Option<&str>,
) -> crate::tools::ToolOutput {
    let dir = crate::perm::config_dir();
    let mut ask = |msg: &str| {
        crate::mcp::ask_secret(
            nyx_core::brand::product_name(),
            msg,
            crate::tools::connections::TOKEN_TITLE,
        )
    };
    let ctx = SelfCtx {
        session,
        ..SelfCtx::new(&dir)
    };
    run(&ctx, name, args, &mut ask)
}

/// A list tool: runs like the read-only tools.
pub fn is_read(name: &str) -> bool {
    self_tool(name).is_some_and(|t| base_class(t) == Some(SelfClass::Read))
}

/// Class for one call. A connection write that needs a token is credentials.
pub fn self_class(name: &str, args: &Value) -> Option<SelfClass> {
    let tool = self_tool(name)?;
    let base = base_class(tool)?;
    if matches!(tool, "connection_add" | "connection_modify") && needs_token(args) {
        return Some(SelfClass::Credentials);
    }
    Some(base)
}

/// `needs_token: true`, or a catalog key connector: the user types a token on
/// a masked card. The value never travels in args (Spike-5b `connection_add`
/// refuses one).
pub fn needs_token(args: &Value) -> bool {
    args.get("needs_token").and_then(|v| v.as_bool()) == Some(true)
        || crate::tools::connections::catalog_needs_key(args)
}

/// What a scope-guard refusal names. The words are matched on any string in
/// the args (a name, a path, a command, instructions), lowercased with `\` as
/// `/`. Harness policy, consent, egress, and Access are not self-manage.
const GUARDED: &[(&str, &str)] = &[
    ("consent.jsonl", "the consent ledger"),
    ("egress.jsonl", "the egress log"),
    ("egress.1.jsonl", "the egress log"),
    ("permission-rules.json", "harness policy"),
    ("permission-grants.json", "harness policy"),
    ("harness/", "harness policy"),
    ("hard.rs", "the hard-class list"),
    ("headless_deny_rules", "the hard-class list"),
    ("learned-key", "the learned-tier key"),
    ("app.json", "Access (app settings)"),
    ("secrets.json", "the secrets store"),
    ("changes/", "the change ledger"),
    ("access_mode", "Access"),
    ("desktop_control", "Access"),
];

/// Name parts a self-made skill, connection, or automation can't carry, and
/// whole names it can't take: they would read as the cabin's own policy.
const GUARDED_NAME_PARTS: &[&str] = &["consent", "egress", "harness"];
const GUARDED_NAMES: &[&str] = &[
    "access",
    "access-mode",
    "permissions",
    "policy",
    "hard-class",
];

/// A refused target, as a finding the cabin and the model can read.
pub fn scope_guard(name: &str, args: &Value) -> Option<crate::harness::Finding> {
    self_tool(name)?;
    let mut hit = None;
    walk_strings(args, &mut |key, s| {
        if hit.is_some() {
            return;
        }
        let low = s.replace('\\', "/").to_ascii_lowercase();
        if let Some((word, what)) = GUARDED.iter().find(|(w, _)| low.contains(w)) {
            hit = Some((key.to_string(), word.to_string(), *what));
            return;
        }
        if key == "name" {
            let slug = nyx_core::skill_dir_name(s);
            let part = GUARDED_NAME_PARTS
                .iter()
                .find(|w| slug.split('-').any(|p| p == **w));
            if let Some(w) = part.or_else(|| GUARDED_NAMES.iter().find(|w| slug == **w)) {
                hit = Some((key.to_string(), (*w).to_string(), "an app policy name"));
            }
        }
    });
    let (field, word, what) = hit?;
    Some(crate::harness::Finding {
        detector: SCOPE_GUARD.into(),
        tool: name.into(),
        detail: format!("{name} refused: `{field}` reaches {what} (`{word}`). Self-manage covers skills, connections, and automations only."),
        evidence: Vec::new(),
    })
}

/// Detector name on a scope-guard finding.
pub const SCOPE_GUARD: &str = "self_manage_scope";

fn walk_strings(v: &Value, f: &mut dyn FnMut(&str, &str)) {
    fn go(key: &str, v: &Value, f: &mut dyn FnMut(&str, &str)) {
        match v {
            Value::String(s) => f(key, s),
            Value::Array(a) => a.iter().for_each(|x| go(key, x, f)),
            Value::Object(m) => m.iter().for_each(|(k, x)| go(k, x, f)),
            _ => {}
        }
    }
    go("", v, f);
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": props, "required": required })
}

fn tool(name: &str, description: &str, input: Value) -> Value {
    json!({ "name": name, "description": description, "inputSchema": input })
}

/// MCP `tools/list` entries, one per [`SELF_TOOLS`] row.
pub fn mcp_tools() -> Vec<Value> {
    let reason = json!({ "type": "string", "description": "One short line on why. Shown on the Work-tree row." });
    let name = json!({ "type": "string" });
    let named = |extra: Value| {
        let mut props = json!({ "name": name, "reason": reason });
        if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        props
    };
    let skill_body = json!({
        "description": { "type": "string" },
        "trigger": { "type": "string" },
        "instructions": { "type": "string", "description": "The steps. Never a secret." },
    });
    let conn_body = json!({
        "catalog_id": { "type": "string", "description": "Bundled catalog id (for example notion or linear). Prefer this when the user asks to connect a known app. Leave url and command out." },
        "url": { "type": "string", "description": "http(s) server URL" },
        "command": { "type": "string", "description": "local stdio server command (instead of url)" },
        "args": { "type": "array", "items": { "type": "string" } },
        "needs_token": { "type": "boolean", "description": "The server needs a token. Never pass the token: the user types it on a card, and you see %secret%." },
    });
    let auto_body = json!({
        "instructions": { "type": "string", "description": "What the run does." },
        "every": { "type": "string", "description": "How often: 10m, 1h, 1d (at least 1m, at most 1d)." },
    });
    let id = json!({ "id": { "type": "string", "description": "The automation id from automation_list." } });
    let with_id = |extra: Value| {
        let mut props = json!({ "id": id["id"], "reason": reason });
        if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        props
    };
    vec![
        tool("skill_list", nyx_core::brand::filled("List {product} skills."), obj(json!({}), &[])),
        tool("skill_create", nyx_core::brand::filled("Create a {product} skill. Logged with Undo. At most 5 new skills a day."), obj(named(skill_body.clone()), &["name", "instructions", "reason"])),
        tool("skill_modify", nyx_core::brand::filled("Change a {product} skill. Logged with Undo."), obj(named(skill_body), &["name", "reason"])),
        tool("skill_disable", nyx_core::brand::filled("Turn a {product} skill off. Logged with Undo."), obj(named(json!({})), &["name", "reason"])),
        tool("skill_enable", nyx_core::brand::filled("Turn a disabled {product} skill back on. Logged with Undo."), obj(named(json!({})), &["name", "reason"])),
        tool("skill_delete", nyx_core::brand::filled("Delete a {product} skill. Needs the user's click."), obj(named(json!({})), &["name", "reason"])),
        tool("connection_list", "List connections (MCP servers) in the app's own MCP config.", obj(json!({}), &[])),
        tool("connection_reload", "Reconnect one named MCP server, or every enabled server when name is omitted, and report live status.", obj(json!({
            "name": { "type": "string", "description": "Optional MCP server name to reconnect. Omit to reload all enabled servers." }
        }), &[])),
        tool("connection_find", "Search the bundled MCP catalog and the official MCP registry for a connector, read its README when possible, and draft a connection_add config (and an optional Marketplace catalog JSON). Never writes mcp.json or credentials; the user still approves connection_add.", obj(json!({
            "query": { "type": "string", "description": "App or MCP server to find (at least 3 characters for registry search)." },
            "category": { "type": "string", "description": "Optional bundled-catalog category filter (for example Developer or Google)." },
            "fetch_readme": { "type": "boolean", "description": "Fetch a short README excerpt for the top new registry hit. Default true." },
            "include_web": { "type": "boolean", "description": "If catalog and registry miss, also run web_search. Default false." },
        }), &["query"])),
        tool("connection_add", "Add a connection (MCP server) to the app's own MCP config. Use catalog_id (e.g. notion) to open the same setup card in chat. Logged with Undo. A new https host the user asked for is allowed and logged (a block list refuses known-bad hosts). OAuth opens the user's default browser and also shows the link on a card as a fallback. After the add the app reloads it, lists its tools and makes one read-only probe, repairing a failure once before it reports. needs_token / catalog keys take the user's typed secret.", obj(named(conn_body.clone()), &["name", "reason"])),
        tool("connection_modify", "Change a connection; fields left out stay. Logged with Undo. needs_token takes the user's click and their typed token.", obj(named(conn_body), &["name", "reason"])),
        tool("connection_disable", "Turn a connection off. Logged with Undo.", obj(named(json!({})), &["name", "reason"])),
        tool("connection_remove", "Remove a connection. Needs the user's click.", obj(named(json!({})), &["name", "reason"])),
        tool("automation_list", nyx_core::brand::filled("List {product} automations."), obj(json!({}), &[])),
        tool("automation_create", nyx_core::brand::filled("Create a {product} automation. Logged with Undo. At most 2 a week until the user keeps one."), obj(json!({ "instructions": auto_body["instructions"], "every": auto_body["every"], "reason": reason }), &["instructions", "every", "reason"])),
        tool("automation_modify", nyx_core::brand::filled("Change a {product} automation. Logged with Undo."), obj(with_id(auto_body), &["id", "reason"])),
        tool("automation_disable", nyx_core::brand::filled("Turn a {product} automation off. Logged with Undo."), obj(with_id(json!({})), &["id", "reason"])),
        tool("automation_delete", nyx_core::brand::filled("Delete a {product} automation. Needs the user's click."), obj(with_id(json!({})), &["id", "reason"])),
        tool("pulse_steam", "Steam games in Pulse: on, off, mute. Turns the user's Steam library source on or off and mutes or unmutes games by name. With no changes, reports which games feed Pulse. The result is what is saved; quote it instead of claiming from memory.", obj(json!({
            "on": { "type": "boolean", "description": "true uses the Steam library in Pulse, false stops it." },
            "mute": { "type": "array", "items": { "type": "string" }, "description": "Game names to keep out of Pulse." },
            "unmute": { "type": "array", "items": { "type": "string" }, "description": "Game names to let back in." },
            "reason": reason,
        }), &[])),
        tool("module_setup", nyx_core::brand::filled("Set up Frame Rate. Runs its one-time setup on this PC, like its Set up button, so {product} counts frames from the OS, never inside a game. The OS shows its own password prompt; never ask for the password. Quote the result."), obj(json!({
            "module": { "type": "string", "enum": ["frame_rate"], "description": "Only frame_rate." },
            "undo": { "type": "boolean", "description": "true removes the setup instead." },
            "reason": reason,
        }), &["module", "reason"])),
        tool("know_me_tags", "Know me tags from this PC, with sources. Cite them, never guess.", obj(json!({}), &[])),
    ]
}

/// Native Responses API function schemas (path E), same rows as [`mcp_tools`].
pub fn native_schemas() -> Vec<Value> {
    mcp_tools()
        .into_iter()
        .map(|t| {
            json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t["inputSchema"],
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
