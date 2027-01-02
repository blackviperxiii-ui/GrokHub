//! Coding tool profile for local models (Order 27 / local-first item 8).
//!
//! A local coding turn (project-bound Chat, or a Task / Repair Brief) starts
//! with the code tools in [`STARTING_SET`] and can load every other tool its
//! session permits through `tool_search` and `load_tool_schema`. Where tools
//! can't be loaded (deferred tools off, helpers, a scoped hybrid step) the
//! fixed [`CODING_TOOLS`] list applies. Frontier and Hangout chat-only turns
//! are unchanged.

use std::cell::Cell;
use std::path::Path;

use crate::brain::{Brief, Intent};
use crate::client::{ContentPart, InputItem};
use crate::prompt::{lean_template_body, template_body};

use super::set::ToolSet;

thread_local! {
    static FORCE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Pins [`wants`] for tests that keep a scripted (non-`local:`) client.
#[cfg(test)]
pub(crate) struct ForceGuard(Option<bool>);

#[cfg(test)]
impl ForceGuard {
    pub(crate) fn set(on: Option<bool>) -> Self {
        Self(FORCE.with(|f| f.replace(on)))
    }
}

#[cfg(test)]
impl Drop for ForceGuard {
    fn drop(&mut self) {
        FORCE.with(|f| f.set(self.0));
    }
}

/// Code tools a local coding turn starts with, most needed first. The
/// model's budget decides how many are shown; the rest wait to be loaded.
pub const STARTING_SET: &[&str] = &[
    "read_file",
    "search_replace",
    "run_terminal_command",
    "grep",
    "write",
    "todo_write",
    "multi_edit",
    "repo_map",
    "code_explore",
    "get_command_or_subagent_output",
    "list_dir",
    "apply_patch",
    "glob",
    "lsp",
];

/// How many of [`STARTING_SET`] come before tools the ask itself names.
pub const STARTING_CORE: usize = 5;

/// Whether a local coding turn in `session` on `model` reaches every tool
/// the session permits. False keeps the fixed list: nothing held back could
/// be loaded there, or the step was scoped on purpose.
pub(crate) fn opens(session: &str, model: &str) -> bool {
    !session.is_empty()
        && !crate::route::local_scale::helper_turn("", session)
        && model.trim() != crate::route::local::FLEET_GPU_ROUTE_ID
        && super::registry::settings(&crate::perm::config_dir()).enabled
        && !crate::route::hybrid::active_step_for_session(session)
            .is_some_and(|step| !step.allowed_tools.is_empty())
}

/// Tools a coding turn goes without while it must stay on this computer or
/// the network is down.
const NETWORK_TOOLS: &[&str] = &[
    "web_search",
    "web_fetch",
    "models_check",
    "image_edit",
    "video_generate",
    "video_edit",
    "video_extend",
    "mods_search",
    "mods_detail",
    "mods_prepare_install",
];

fn needs_network(name: &str) -> bool {
    NETWORK_TOOLS.contains(&name) || name == super::registry::IMAGE_GENERATE
}

/// The tools one coding turn withholds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Withheld {
    network: bool,
    /// Pictures can't be drawn here, so drawing one would go online.
    no_drawing: bool,
    /// The connector tools that still answer with the network down.
    local_mcp: Option<Vec<String>>,
}

impl Withheld {
    pub(crate) fn of(session: &str) -> Self {
        let offline = offline();
        let network = offline || stays_here(session);
        Self {
            network,
            no_drawing: network && !crate::route::local_image::can_draw_here(),
            local_mcp: offline.then(crate::mcp::local_tool_names),
        }
    }

    pub(crate) fn any(&self) -> bool {
        self.network
    }

    pub(crate) fn holds(&self, name: &str) -> bool {
        if self.network && NETWORK_TOOLS.contains(&name) {
            return true;
        }
        if self.no_drawing && name == super::registry::IMAGE_GENERATE {
            return true;
        }
        self.local_mcp.as_ref().is_some_and(|local| {
            (name == "search_tool" || name == "use_tool" || name.contains("__"))
                && !super::set::mcp_reachable_offline(name, local)
        })
    }

    pub(crate) fn drop_from(&self, tools: &mut Vec<serde_json::Value>) {
        if self.any() {
            tools.retain(|t| !t["name"].as_str().is_some_and(|n| self.holds(n)));
        }
    }
}

/// Offline only, Local only, Always Local, Keep Local or an 18+ voice.
fn stays_here(session: &str) -> bool {
    use crate::route::route_mode::{self, RouteMode, TurnOverride};
    let dir = crate::perm::app_config_dir();
    nyx_core::offline::enabled()
        || crate::code_panel::call_code_local_only(session, "")
        || crate::code_panel::app_wide_local_only(&dir)
        || route_mode::load(&dir) == RouteMode::AlwaysLocal
        || route_mode::last_steer(session).override_kind == Some(TurnOverride::KeepLocal)
        || crate::route::local_live::must_stay_here(session)
}

/// Why a coding turn that must stay on this computer refuses `name`.
pub(crate) fn refusal(session: &str, name: &str) -> Option<String> {
    let network = needs_network(name);
    let connector = name == "search_tool" || name == "use_tool" || name.contains("__");
    if !(network || (connector && offline())) {
        return None;
    }
    let root = session.split('/').next().unwrap_or(session);
    if !crate::local_harness::disclosure::open_coding(root) {
        return None;
    }
    Withheld::of(root).holds(name).then(|| {
        format!("`{name}` needs the network, and this turn stays on this computer. Continue without it.")
    })
}

/// Drop the index lines of tools `session`'s coding turn withholds.
pub(crate) fn drop_withheld_lines(session: &str, lines: &mut Vec<String>) {
    if !crate::local_harness::disclosure::open_coding(session) {
        return;
    }
    let withheld = Withheld::of(session);
    if withheld.any() {
        lines.retain(|l| !withheld.holds(l.split(" — ").next().unwrap_or("").trim()));
    }
}

/// The connector tools an ask in a coding turn wants shown up front.
pub(crate) fn connector_tools(ask: &str, readonly: bool) -> Vec<String> {
    let services = crate::mcp::connected_service_names();
    if services.is_empty()
        || !(asks_notion_board(ask) || crate::route::is_connector_ask(ask, &services))
    {
        return Vec::new();
    }
    let intent = crate::route::read_intent(
        ask,
        &crate::route::IntentCtx {
            connected_services: &services,
            board_connector: None,
        },
    );
    let conn = intent
        .named_connector()
        .or_else(|| asks_notion_board(ask).then_some("notion"));
    conn.map(|c| crate::mcp::matching_tool_names(c, readonly))
        .unwrap_or_default()
}

/// Code tools a local coding turn offers where tools can't be loaded, in
/// stable-prefix order.
///
/// Canvas item 8: read, grep, glob, edit, shell, tests, repo_map.
/// `list_dir` stays with the read/find set; `get_command_or_subagent_output`
/// covers reading test command output; edit is `write` + `search_replace`.
/// `todo_write` is offered so a local Code turn can run the checklist the
/// lean prompt asks for. `multi_edit` makes several hunks in one file in one
/// call, so a local model spends one round trip on them, not one each.
/// `apply_patch` applies a multi-file patch atomically in unified-diff or
/// Codex patch format.
pub const CODING_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "get_command_or_subagent_output",
    "repo_map",
    "code_explore",
    "lsp",
    "write",
    "search_replace",
    "multi_edit",
    "apply_patch",
    "run_terminal_command",
    "todo_write",
    "board_cards",
];

/// How many of [`CODING_TOOLS`] are registered today.
#[cfg(test)]
pub(crate) const CODING_TOOLS_LIVE: usize = CODING_TOOLS.len();

/// Allowlist for a local coding turn.
pub fn tool_set() -> ToolSet {
    ToolSet::only_strict(CODING_TOOLS.iter().copied())
}

/// Local turns in project-bound Chat: coding tools plus MCP connectors (Notion and the
/// rest) so Command Center cards are reachable. With the network down only
/// the connectors that run on this computer stay: a remote server's schemas
/// would take a local model's window for tools that can't answer.
pub fn tool_set_for_session(session: &str) -> ToolSet {
    let set = tool_set();
    if !crate::code_guard::is_set(session) {
        set
    } else if offline() {
        set.with_local_mcp()
    } else {
        set.with_mcp()
    }
}

/// The router's cached network state says the network is down. Never a probe.
pub(crate) fn offline() -> bool {
    crate::route::connectivity::state() == crate::route::connectivity::NetState::Offline
}

/// With the network down, drop the connector tools that can't answer from a
/// coding turn's list (see [`tool_set_for_session`]).
pub fn drop_unreachable_mcp(tools: &mut Vec<serde_json::Value>) {
    let local = crate::mcp::local_tool_names();
    tools.retain(|t| {
        t["name"].as_str().is_some_and(|n| {
            let connector = n == "search_tool" || n == "use_tool" || n.contains("__");
            !connector || super::set::mcp_reachable_offline(n, &local)
        })
    });
}

/// Domains that are never lean-coding turns, even in a project-bound chat.
fn non_coding_domain(domain: &str) -> bool {
    matches!(
        domain,
        "gaming" | "game-help" | "loadout" | "library" | "planning" | "media" | "web"
    )
}

/// True when the current turn's Brief is a coding/repo (or project-bound change)
/// Task/Repair — never solely because a folder is bound or Intent::Task alone.
fn coding_turn(session: &str, brief: &Brief) -> bool {
    if !matches!(brief.intent, Intent::Task | Intent::Repair) {
        return false;
    }
    if non_coding_domain(&brief.domain) {
        return false;
    }
    matches!(brief.domain.as_str(), "code" | "files") || crate::code_guard::is_set(session)
}

/// True when this turn should use the lean coding profile: a local model on
/// a coding/repo Task or Repair (or an explicit continuation of one in a
/// project-bound chat). A bound project folder alone is not enough.
pub fn wants(session: &str, model: &str, brief: Option<&Brief>) -> bool {
    if crate::code_guard::is_chat_only(session) {
        return false;
    }
    if let Some(on) = FORCE.with(Cell::get) {
        return on;
    }
    if !crate::route::local::is_local(model) && !crate::route::live::step_on_device() {
        return false;
    }
    brief.is_some_and(|b| coding_turn(session, b))
}

/// Drop every tool outside [`CODING_TOOLS`] (Order 27 local path).
/// When `keep_mcp` is set (project-bound Chat), keep MCP discovery and `server__tool`
/// names so connectors such as Notion stay available.
pub fn filter_tools_keeping_mcp(tools: &mut Vec<serde_json::Value>, keep_mcp: bool) {
    tools.retain(|t| {
        t["name"].as_str().is_some_and(|n| {
            CODING_TOOLS.contains(&n)
                || (keep_mcp && (n == "search_tool" || n == "use_tool" || n.contains("__")))
        })
    });
}

/// True when the ask is about the Notion Command Center / a board card.
pub fn asks_notion_board(ask: &str) -> bool {
    let low = ask.to_ascii_lowercase();
    (low.contains("notion") && (low.contains("command center") || low.contains("card")))
        || (low.contains("command center") && low.contains("card"))
}

fn is_notion_mcp_tool(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with("notion__")
        || low.contains("notion-search")
        || low.contains("notion-query")
        || low.contains("notion_search")
        || low.contains("notion_query")
}

/// Prioritize MCP tools matching the ask's connector intent or active board connector ahead
/// of generic file tools so connector asks call the connector first.
pub fn prefer_connector_mcp_first(
    tools: &mut Vec<serde_json::Value>,
    ask: &str,
    card_connector: Option<&str>,
) {
    if tools.is_empty() {
        return;
    }
    let services = crate::mcp::connected_service_names();
    let intent = crate::route::read_intent(
        ask,
        &crate::route::IntentCtx {
            connected_services: &services,
            board_connector: card_connector,
        },
    );
    let target_conn = intent
        .named_connector()
        .map(str::to_string)
        .or_else(|| card_connector.map(|s| s.trim().to_ascii_lowercase()))
        .or_else(|| asks_notion_board(ask).then(|| "notion".to_string()));
    let Some(conn) = target_conn else {
        return;
    };

    let matches_target = |name: &str| -> bool {
        let low = name.to_ascii_lowercase();
        if conn == "mcp" {
            low.contains("__")
        } else if conn == "notion" {
            is_notion_mcp_tool(name)
        } else {
            low.starts_with(&format!("{conn}__")) || low.contains(&format!("{conn}-"))
        }
    };

    let mut preferred = Vec::new();
    let mut search = Vec::new();
    let mut rest = Vec::new();
    for tool in tools.drain(..) {
        match tool["name"].as_str() {
            Some(n) if matches_target(n) => preferred.push(tool),
            Some("search_tool") | Some("use_tool") | Some("tool_search") => search.push(tool),
            _ => rest.push(tool),
        }
    }
    tools.extend(preferred);
    tools.extend(search);
    tools.extend(rest);
}

/// For a Notion / Command Center ask, put Notion MCP tools (then search_tool)
/// ahead of repo file tools so the model's first call is a board lookup.
pub fn prefer_notion_mcp_first(tools: &mut Vec<serde_json::Value>, ask: &str) {
    if !asks_notion_board(ask) {
        return;
    }
    prefer_connector_mcp_first(tools, ask, Some("notion"));
}

/// True when this on-device request is a coding turn (current-turn coding Brief).
pub fn wants_on_device(session: &str) -> bool {
    if crate::code_guard::is_chat_only(session) {
        return false;
    }
    crate::checkpoint::turn_brief(session).is_some_and(|b| coding_turn(session, &b))
}

/// Replace the full fixed template in the first system message with the lean
/// one, keeping cabin rules, AGENTS.md and the rest of the compose tail.
pub fn apply_lean_prompt(input: &mut [InputItem]) {
    let full = template_body();
    let lean = lean_template_body();
    let full_trim = full.trim();
    let lean_trim = lean.trim();
    for item in input {
        let InputItem::Message { role, content } = item else {
            continue;
        };
        if role != "system" {
            continue;
        }
        for part in content.iter_mut() {
            let ContentPart::InputText(text) = part else {
                continue;
            };
            if text.starts_with(lean_trim) {
                return;
            }
            if let Some(rest) = text.strip_prefix(full_trim) {
                *text = format!("{lean_trim}{rest}");
                return;
            }
        }
        return;
    }
}

/// Append a ranked tree-sitter repository map to the system message on local
/// coding turns so the model starts with the workspace structure within budget.
pub fn apply_repo_map(
    input: &mut [InputItem],
    workspace: &Path,
    user_text: &str,
    token_budget: usize,
) {
    let (focus_files, query_terms) = crate::repo_map::extract_prompt_hints(user_text);
    let map = crate::repo_map::build(
        workspace,
        &crate::repo_map::RepoMapConfig {
            token_budget,
            focus_files,
            query_terms,
            ..Default::default()
        },
    );
    if map.rendered.is_empty() {
        return;
    }
    for item in input {
        let InputItem::Message { role, content } = item else {
            continue;
        };
        if role != "system" {
            continue;
        }
        for part in content.iter_mut() {
            let ContentPart::InputText(text) = part else {
                continue;
            };
            if text.contains("<repo_map ") {
                return;
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&map.rendered);
            return;
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::Brief;
    use crate::client::{ContentPart, InputItem};
    use serde_json::{json, Value};

    fn brief(intent: Intent) -> Brief {
        Brief {
            intent,
            confidence: 100,
            ..Default::default()
        }
    }

    #[test]
    fn coding_tools_are_the_literal_canvas_set() {
        assert_eq!(
            CODING_TOOLS,
            &[
                "read_file",
                "list_dir",
                "grep",
                "glob",
                "get_command_or_subagent_output",
                "repo_map",
                "code_explore",
                "lsp",
                "write",
                "search_replace",
                "multi_edit",
                "apply_patch",
                "run_terminal_command",
                "todo_write",
                "board_cards",
            ]
        );
        assert_eq!(CODING_TOOLS_LIVE, 15);
        assert!(CODING_TOOLS.contains(&"repo_map"));
        assert!(CODING_TOOLS.contains(&"code_explore"));
        assert!(CODING_TOOLS.contains(&"apply_patch"));
    }

    fn brief_domain(intent: Intent, domain: &str) -> Brief {
        Brief {
            intent,
            domain: domain.into(),
            confidence: 100,
            ..Default::default()
        }
    }

    #[test]
    fn local_coding_turns_want_lean_project_alone_or_chat_does_not() {
        // Generic Task/Repair without a code/files domain: not lean coding.
        assert!(!wants("s", "local:qwen", Some(&brief(Intent::Task))));
        assert!(!wants("s", "local:qwen", Some(&brief(Intent::Repair))));
        assert!(wants(
            "s",
            "local:qwen",
            Some(&brief_domain(Intent::Task, "code"))
        ));
        assert!(wants(
            "s",
            "local:qwen",
            Some(&brief_domain(Intent::Repair, "code"))
        ));
        assert!(!wants("s", "local:qwen", Some(&brief(Intent::Chat))));
        assert!(!wants("s", "local:qwen", Some(&brief(Intent::Research))));
        assert!(!wants(
            "s",
            "local:qwen",
            Some(&brief_domain(Intent::Task, "gaming"))
        ));
        assert!(!wants(
            "s",
            "grok-4.7",
            Some(&brief_domain(Intent::Task, "code"))
        ));
        assert!(!wants("s", "local:qwen", None));
        crate::code_guard::set("code-lean", Some(std::sync::Arc::new(|_, _, _| None)));
        // Project-bound alone is not enough; need a coding/change Brief.
        assert!(!wants("code-lean", "local:devstral", None));
        assert!(!wants(
            "code-lean",
            "local:devstral",
            Some(&brief(Intent::Chat))
        ));
        assert!(wants(
            "code-lean",
            "local:devstral",
            Some(&brief(Intent::Task))
        ));
        assert!(!wants("code-lean", "grok-4.7", Some(&brief(Intent::Task))));
        crate::code_guard::set("code-lean", None);
    }

    #[test]
    fn lean_prompt_replaces_the_full_template_and_keeps_the_tail() {
        let full = template_body();
        let lean = lean_template_body();
        assert!(lean.len() < full.len());
        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText(format!(
                "{}\n\nCabin rule.\n\n<agents>\nrules\n</agents>",
                full.trim()
            ))],
        }];
        apply_lean_prompt(&mut input);
        let text = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        assert!(text.starts_with(lean.trim()), "{text}");
        assert!(text.contains("Cabin rule."));
        assert!(text.contains("<agents>\nrules\n</agents>"));
        apply_lean_prompt(&mut input);
        let again = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        assert_eq!(again, text);
    }

    #[test]
    fn apply_repo_map_appends_once_and_respects_budget() {
        let dir = std::env::temp_dir().join(format!("grokhub-coding-rm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn target_worker() -> i32 { 7 }\n",
        )
        .unwrap();

        let mut input = vec![InputItem::Message {
            role: "system".into(),
            content: vec![ContentPart::InputText("System intro.".into())],
        }];
        apply_repo_map(&mut input, &dir, "fix target_worker in src/lib.rs", 256);
        let text = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        assert!(text.contains("<repo_map "), "{text}");
        assert!(text.contains("target_worker"), "{text}");

        // Idempotent across turns in the same wire build.
        apply_repo_map(&mut input, &dir, "fix target_worker in src/lib.rs", 256);
        let again = match &input[0] {
            InputItem::Message { content, .. } => match &content[0] {
                ContentPart::InputText(t) => t.clone(),
                _ => panic!("text"),
            },
            _ => panic!("system"),
        };
        assert_eq!(again, text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn coding_set_allows_only_code_tools() {
        let set = tool_set();
        for name in CODING_TOOLS {
            assert!(set.allows(name), "{name}");
        }
        assert!(!set.allows("web_search"));
        assert!(!set.allows("image_generate"));
        assert!(set.allows("todo_write"));
        assert!(!set.allows("skill"));
        assert!(!set.allows("tool_search"));
        assert!(!set.allows("search_tool"));
        assert!(!set.allows("notion__notion-search"));
    }

    #[test]
    fn project_chat_coding_set_keeps_mcp_connectors() {
        crate::code_guard::set("code-mcp", Some(std::sync::Arc::new(|_, _, _| None)));
        let set = tool_set_for_session("code-mcp");
        for name in CODING_TOOLS {
            assert!(set.allows(name), "{name}");
        }
        assert!(set.allows("search_tool"));
        assert!(set.allows("use_tool"));
        assert!(set.allows("notion__notion-search"));
        assert!(!set.allows("web_search"));
        crate::code_guard::set("code-mcp", None);
        let plain = tool_set_for_session("not-code");
        assert!(!plain.allows("search_tool"));
        assert!(!plain.allows("notion__notion-fetch"));
    }

    #[test]
    fn an_offline_project_chat_keeps_this_computers_connectors_only() {
        // Two connectors: `notion` is reached over the network, `files`
        // is a stdio server on this computer.
        let _tools = crate::mcp::install_test_tools(&[
            ("notion", "notion-search", "Search Notion", true),
            ("files", "list", "List files", true),
        ]);
        let _remote = crate::mcp::TestRemote::set(&["notion"]);
        let id = "code-mcp-offline";
        crate::code_guard::set(id, Some(std::sync::Arc::new(|_, _, _| None)));
        let gate = crate::gate::Gate {
            mode: crate::gate::PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let offered = |set: &ToolSet| -> Vec<String> {
            crate::tools::schemas_for_job(&gate, set)
                .iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .filter(|n| !CODING_TOOLS.contains(&n.as_str()))
                .collect()
        };

        // Online: both connectors, found and loaded by name.
        assert!(!offline());
        let online = tool_set_for_session(id);
        assert!(online.allows("notion__notion-search"));
        assert!(online.allows("files__list"));
        assert_eq!(
            offered(&online),
            [
                "connection_list",
                "connection_reload",
                "connection_find",
                "tool_search",
                "load_tool_schema"
            ]
        );

        let _off = crate::route::connectivity::ForceOffline::on();
        assert!(offline());
        let set = tool_set_for_session(id);
        assert!(!set.allows("notion__notion-search"));
        assert!(set.allows("files__list"));
        assert!(set.allows("search_tool"));
        assert!(set.allows("use_tool"));
        assert!(!set.allows("web_search"));
        assert!(!set.allows("web_fetch"));
        // The one connector that can answer is offered in full, so nothing
        // is left to look up: no index that would list the remote ones.
        assert!(!set.allows("tool_search"));
        assert_eq!(offered(&set), ["files__list"]);
        // Every coding tool is still offered, with its schema.
        let names: Vec<String> = crate::tools::schemas_for_job(&gate, &set)
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        for name in CODING_TOOLS {
            assert!(set.allows(name), "{name}");
            assert!(names.iter().any(|n| n == name), "{name}: {names:?}");
        }

        // And they run: a read, a three-hunk edit and a command, through the
        // same set the offline turn is bound to.
        let ws = crate::harness::test_dir(id);
        std::fs::write(ws.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let call = |tool: &str, args: Value| {
            let ctx = crate::tools::ToolCtx {
                workspace: &ws,
                desktop: None,
                stop: &|| false,
                tasks: None,
                owner: None,
                session: Some(id),
                live: None,
            };
            crate::tools::dispatch_for_job(&ctx, tool, &args.to_string(), Some(&set))
        };
        let read = call("read_file", json!({"target_file": "a.txt"}));
        assert_eq!(read.text, "1|one\n2|two\n3|three\n");
        let edit = call(
            "multi_edit",
            json!({"file_path": "a.txt", "edits": [
                {"old_string": "one", "new_string": "1"},
                {"old_string": "two", "new_string": "2"},
                {"old_string": "three", "new_string": "3"},
            ]}),
        );
        assert!(!edit.failed, "{}", edit.text);
        assert_eq!(
            std::fs::read_to_string(ws.join("a.txt")).unwrap(),
            "1\n2\n3\n"
        );
        let found = call("grep", json!({"pattern": "2", "path": "."}));
        assert!(
            !found.failed && found.text.contains("a.txt"),
            "{}",
            found.text
        );
        // A remote connector's tool and the web are refused by the set, not
        // sent to wait on a network that is down.
        for gone in ["notion__notion-search", "web_search"] {
            let out = call(gone, json!({"query": "x"}));
            assert!(out.failed, "{gone}");
            assert_eq!(out.text, crate::tools::tool_set_refusal(gone), "{gone}");
        }
        crate::code_guard::set(id, None);
    }

    #[test]
    fn an_offline_coding_turn_drops_the_connector_tools_that_cant_answer() {
        let _tools = crate::mcp::install_test_tools(&[
            ("notion", "notion-search", "Search Notion", true),
            ("files", "list", "List files", true),
        ]);
        let _remote = crate::mcp::TestRemote::set(&["notion"]);
        let list = || {
            vec![
                json!({"name": "read_file"}),
                json!({"name": "search_tool"}),
                json!({"name": "use_tool"}),
                json!({"name": "notion__notion-search"}),
                json!({"name": "files__list"}),
            ]
        };
        let names = |tools: &[Value]| -> Vec<String> {
            tools
                .iter()
                .filter_map(|t| t["name"].as_str().map(str::to_string))
                .collect()
        };
        let mut tools = list();
        drop_unreachable_mcp(&mut tools);
        assert_eq!(
            names(&tools),
            ["read_file", "search_tool", "use_tool", "files__list"]
        );
        // With no connector on this computer the discovery pair goes too:
        // it would only find tools that can't answer.
        let _all_remote = crate::mcp::TestRemote::set(&["notion", "files"]);
        let mut tools = list();
        drop_unreachable_mcp(&mut tools);
        assert_eq!(names(&tools), ["read_file"]);
    }

    #[test]
    fn filter_tools_keeps_mcp_when_asked() {
        let mut tools = vec![
            json!({"name": "read_file"}),
            json!({"name": "search_tool"}),
            json!({"name": "notion__notion-search"}),
            json!({"name": "web_search"}),
        ];
        filter_tools_keeping_mcp(&mut tools, true);
        let names: Vec<_> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names,
            vec!["read_file", "search_tool", "notion__notion-search"]
        );
        filter_tools_keeping_mcp(&mut tools, false);
        let names: Vec<_> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, vec!["read_file"]);
    }

    /// Order 0.109: "you have a card to work in the notion command center"
    /// → first tool is a Notion search/query, not a repo file read.
    #[test]
    fn notion_command_center_ask_puts_notion_search_before_repo_reads() {
        let ask = "you have a card to work in the notion command center";
        assert!(asks_notion_board(ask));
        let mut tools = vec![
            json!({"name": "read_file"}),
            json!({"name": "list_dir"}),
            json!({"name": "grep"}),
            json!({"name": "search_tool"}),
            json!({"name": "notion__notion-search"}),
            json!({"name": "notion__notion-query-data-sources"}),
        ];
        filter_tools_keeping_mcp(&mut tools, true);
        prefer_notion_mcp_first(&mut tools, ask);
        let names: Vec<_> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(
            names.first().copied(),
            Some("notion__notion-search"),
            "{names:?}"
        );
        assert!(
            !names
                .first()
                .is_some_and(|n| { matches!(*n, "read_file" | "list_dir" | "grep" | "glob") }),
            "first tool must not be a repo read: {names:?}"
        );
    }

    #[test]
    fn coding_schemas_are_the_live_code_tools_and_smaller_than_full() {
        use crate::gate::{Gate, PermMode};
        use crate::tools::{schemas_for, schemas_for_job};
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let gate = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let full = schemas_for(&gate);
        let coding = schemas_for_job(&gate, &tool_set());
        let names: Vec<&str> = coding
            .iter()
            .filter_map(|t: &Value| t["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "read_file",
                "list_dir",
                "grep",
                "glob",
                "get_command_or_subagent_output",
                "repo_map",
                "code_explore",
                "lsp",
                "write",
                "search_replace",
                "multi_edit",
                "apply_patch",
                "run_terminal_command",
                "board_cards",
                "todo_write",
            ]
        );
        assert_eq!(names.len(), CODING_TOOLS_LIVE);
        let board = coding
            .iter()
            .find(|tool| tool["name"] == "board_cards")
            .expect("board_cards");
        let mut keys: Vec<&str> = board["parameters"]["properties"]
            .as_object()
            .expect("properties")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["assigned", "order", "status", "with_body"]);
        let raw = board.to_string();
        assert!(!raw.contains("database_id"));
        assert!(!raw.contains("data_source_id"));
        let full_bytes = serde_json::to_vec(&full).unwrap().len();
        let coding_bytes = serde_json::to_vec(&coding).unwrap().len();
        assert!(
            coding_bytes * 2 < full_bytes,
            "coding payload should be less than half of full: full={full_bytes} coding={coding_bytes}"
        );
    }

    #[test]
    fn local_only_code_session_with_notion_connected_has_notion_tools_in_schema() {
        use crate::gate::{Gate, PermMode};
        use crate::tools::schemas_for_job;

        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let _mcp = crate::mcp::install_test_tools(&[
            (
                "notion",
                "notion-search",
                "Search Notion pages and databases",
                false,
            ),
            ("notion", "notion-fetch", "Fetch a Notion page", false),
        ]);
        crate::code_guard::set(
            "code-notion-schema",
            Some(std::sync::Arc::new(|_, _, _| None)),
        );
        let gate = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let mut schemas = schemas_for_job(&gate, &tool_set_for_session("code-notion-schema"));
        filter_tools_keeping_mcp(&mut schemas, true);
        crate::code_guard::set("code-notion-schema", None);

        let names: Vec<&str> = schemas.iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(
            names.contains(&"notion__notion-search") && names.contains(&"notion__notion-fetch"),
            "expected Notion MCP tools in local-only project-bound Chat schema list: {names:?}"
        );
    }

    #[test]
    fn local_coding_tool_set_and_filter_include_apply_patch() {
        use crate::gate::{Gate, PermMode};
        use crate::tools::schemas_for_job;

        let set = tool_set();
        assert!(set.allows("apply_patch"));

        let write_gate = Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        let offered: Vec<String> = schemas_for_job(&write_gate, &set)
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        assert!(
            offered.iter().any(|n| n == "apply_patch"),
            "apply_patch missing from local coding schemas: {offered:?}"
        );

        let sample = vec![
            json!({"name": "read_file"}),
            json!({"name": "apply_patch"}),
            json!({"name": "web_search"}),
            json!({"name": "notion__notion-search"}),
        ];
        for keep_mcp in [false, true] {
            let mut filtered = sample.clone();
            filter_tools_keeping_mcp(&mut filtered, keep_mcp);
            let names: Vec<&str> = filtered.iter().filter_map(|t| t["name"].as_str()).collect();
            assert!(
                names.contains(&"apply_patch"),
                "keep_mcp={keep_mcp}: {names:?}"
            );
            assert!(
                !names.contains(&"web_search"),
                "keep_mcp={keep_mcp}: {names:?}"
            );
        }

        let readonly_gate = Gate {
            mode: PermMode::Always,
            readonly_session: true,
            attended: true,
            desktop: false,
        };
        let readonly_names: Vec<String> = schemas_for_job(&readonly_gate, &set)
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        for edit in ["write", "search_replace", "multi_edit", "apply_patch"] {
            assert!(
                !readonly_names.iter().any(|n| n == edit),
                "{edit} offered in read-only gate: {readonly_names:?}"
            );
        }
    }

    #[test]
    fn local_coding_session_apply_patch_is_atomic_across_files() {
        let id = "code-apply-patch-atomic";
        crate::code_guard::set(id, Some(std::sync::Arc::new(|_, _, _| None)));
        let set = tool_set_for_session(id);
        let ws = crate::harness::test_dir(id);
        let a = ws.join("a.rs");
        let b = ws.join("b.rs");
        let c = ws.join("c.rs");
        std::fs::write(&a, "fn a() -> i32 { 1 }\n").unwrap();
        std::fs::write(
            &b,
            "fn b_header() {}\nfn b() -> i32 { 2 }\nfn b_footer() {}\n",
        )
        .unwrap();

        let call = |args: Value| {
            let ctx = crate::tools::ToolCtx {
                workspace: &ws,
                desktop: None,
                stop: &|| false,
                tasks: None,
                owner: None,
                session: Some(id),
                live: None,
            };
            crate::tools::dispatch_for_job(&ctx, "apply_patch", &args.to_string(), Some(&set))
        };

        let ok_patch = concat!(
            "*** Begin Patch\n",
            "*** Update File: a.rs\n",
            "@@\n",
            "-fn a() -> i32 { 1 }\n",
            "+fn a() -> i32 { 10 }\n",
            "*** Update File: b.rs\n",
            "@@\n",
            " fn b_header() {}\n",
            "-fn b() -> i32 { 2 }\n",
            "+fn b() -> i32 { 20 }\n",
            " fn b_footer() {}\n",
            "*** Add File: c.rs\n",
            "+fn c() -> i32 { 30 }\n",
            "*** End Patch\n",
        );
        let out = call(json!({"patch": ok_patch}));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&a).unwrap(),
            "fn a() -> i32 { 10 }\n"
        );
        assert_eq!(
            std::fs::read_to_string(&b).unwrap(),
            "fn b_header() {}\nfn b() -> i32 { 20 }\nfn b_footer() {}\n"
        );
        assert_eq!(
            std::fs::read_to_string(&c).unwrap(),
            "fn c() -> i32 { 30 }\n"
        );

        let bad_patch = concat!(
            "*** Begin Patch\n",
            "*** Update File: a.rs\n",
            "@@\n",
            "-fn a() -> i32 { 10 }\n",
            "+fn a() -> i32 { 100 }\n",
            "*** Update File: b.rs\n",
            "@@\n",
            " fn b_header() {}\n",
            "-fn b() -> i32 { 999 }\n",
            "+fn b() -> i32 { 200 }\n",
            " fn b_footer() {}\n",
            "*** End Patch\n",
        );
        let fail = call(json!({"patch": bad_patch}));
        assert!(fail.failed, "expected atomic failure: {}", fail.text);
        assert!(fail.text.contains("b.rs"), "{}", fail.text);
        assert!(fail.text.contains("fn b() -> i32 { 20 }"), "{}", fail.text);
        assert_eq!(
            std::fs::read_to_string(&a).unwrap(),
            "fn a() -> i32 { 10 }\n"
        );
        assert_eq!(
            std::fs::read_to_string(&b).unwrap(),
            "fn b_header() {}\nfn b() -> i32 { 20 }\nfn b_footer() {}\n"
        );

        crate::code_guard::set(id, None);
        let _ = std::fs::remove_dir_all(&ws);
    }
}
