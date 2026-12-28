//! Priority ranking and 40-tool cap selection without hard-denying any session tool.

use std::collections::BTreeSet;

use serde_json::Value;

/// Maximum eager tool schemas offered in a single request.
pub const TOOL_CAP: usize = 40;

/// Session kind used for ranking preference (never to deny connected tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Chat,
    Code,
    Helper,
}

/// Ranking context derived from the user ask, active card, and session usage.
#[derive(Debug, Clone, Copy)]
pub struct RankCtx<'a> {
    pub session_kind: SessionKind,
    pub intent_connector: Option<&'a str>,
    pub card_connector: Option<&'a str>,
    pub recent_tools: &'a [String],
    /// Tools this chat always gets, such as the printer tools in Print Lab's chat.
    pub pinned_tools: &'a [&'static str],
    pub cap: usize,
}

impl Default for RankCtx<'_> {
    fn default() -> Self {
        Self {
            session_kind: SessionKind::Chat,
            intent_connector: None,
            card_connector: None,
            recent_tools: &[],
            pinned_tools: &[],
            cap: TOOL_CAP,
        }
    }
}

/// Outcome of ranking and capping candidate tool schemas.
#[derive(Debug, Clone, PartialEq)]
pub struct RankResult {
    pub kept: Vec<Value>,
    pub parked: Vec<String>,
}

/// Core workspace, shell, search, todo, and discovery tools that are never parked.
pub const CORE_TOOLS: &[&str] = &[
    "read_file",
    "write",
    "search_replace",
    "grep",
    "glob",
    "list_dir",
    "run_terminal_command",
    "get_command_or_subagent_output",
    "repo_map",
    "code_explore",
    "todo_write",
    "board_cards",
    "tool_search",
    "load_tool_schema",
    "search_tool",
    "use_tool",
    "ask_user_question",
    "spawn_subagent",
    "web_search",
    "web_fetch",
    "remember",
    "forget",
    "recall_memory",
    "pulse_read",
    "follow_up",
];

fn tool_name(tool: &Value) -> Option<&str> {
    tool.get("name").and_then(|v| v.as_str())
}

fn matches_connector(name: &str, connector: &str) -> bool {
    let conn = connector.trim().to_ascii_lowercase();
    if conn.is_empty() {
        return false;
    }
    let low = name.to_ascii_lowercase();
    if conn == "mcp" {
        return low.contains("__") || low == "search_tool" || low == "use_tool";
    }
    low.starts_with(&format!("{conn}__"))
        || low == conn
        || low.contains(&format!("{conn}-"))
        || low.contains(&format!("{conn}_"))
}

fn is_session_preferred(name: &str, kind: SessionKind) -> bool {
    match kind {
        SessionKind::Code | SessionKind::Helper => {
            matches!(
                name,
                "lsp"
                    | "subagent_wait"
                    | "session_search"
                    | "multi_edit"
                    | "apply_patch"
                    | "delete_file"
                    | "rename_path"
            )
        }
        SessionKind::Chat => {
            matches!(
                name,
                "image_generate"
                    | "video_generate"
                    | "show_panel"
                    | "memory_search"
                    | "diagnose"
                    | "run_terminal_command"
                    | "tool_search"
            ) || name.starts_with("connection_")
                || super::desktop::NAMES.contains(&name)
        }
    }
}

/// Deduplicate candidates by name and select up to `ctx.cap` tools ordered by tier:
/// 1. Core tools (never parked)
/// 2. Tools pinned to this chat
/// 3. Intent-named connector tools
/// 4. Card connector tools
/// 5. Session-kind preferred tools
/// 6. Recently used tools in this session
/// 7. Other MCP (`server__tool`) tools
/// 8. Remaining candidates
///
/// A parked MCP tool stays reachable: when no discovery tool is kept,
/// `search_tool` and `use_tool` join the list past the cap, like core tools.
pub fn rank_and_cap(candidates: Vec<Value>, ctx: &RankCtx<'_>) -> RankResult {
    let mut seen = BTreeSet::new();
    let mut unique = Vec::with_capacity(candidates.len());
    for tool in candidates {
        let Some(name) = tool_name(&tool).map(str::to_string) else {
            continue;
        };
        if seen.insert(name) {
            unique.push(tool);
        }
    }

    let mut tier_core = Vec::new();
    let mut tier_pinned = Vec::new();
    let mut tier_intent = Vec::new();
    let mut tier_card = Vec::new();
    let mut tier_session = Vec::new();
    let mut tier_recent = Vec::new();
    let mut tier_mcp = Vec::new();
    let mut tier_rest = Vec::new();

    for tool in unique {
        let name = tool_name(&tool).unwrap_or_default();
        if CORE_TOOLS.contains(&name) {
            tier_core.push(tool);
        } else if ctx.pinned_tools.contains(&name) {
            tier_pinned.push(tool);
        } else if ctx
            .intent_connector
            .is_some_and(|conn| matches_connector(name, conn))
        {
            tier_intent.push(tool);
        } else if ctx
            .card_connector
            .is_some_and(|conn| matches_connector(name, conn))
        {
            tier_card.push(tool);
        } else if is_session_preferred(name, ctx.session_kind) {
            tier_session.push(tool);
        } else if ctx.recent_tools.iter().any(|r| r == name) {
            tier_recent.push(tool);
        } else if name.contains("__") {
            tier_mcp.push(tool);
        } else {
            tier_rest.push(tool);
        }
    }

    let ordered: Vec<Value> = tier_core
        .into_iter()
        .chain(tier_pinned)
        .chain(tier_intent)
        .chain(tier_card)
        .chain(tier_session)
        .chain(tier_recent)
        .chain(tier_mcp)
        .chain(tier_rest)
        .collect();

    let cap = ctx.cap;
    let mut kept = Vec::with_capacity(ordered.len().min(cap));
    let mut parked = Vec::new();
    for tool in ordered {
        let name = tool_name(&tool).unwrap_or_default().to_string();
        if kept.len() < cap || CORE_TOOLS.contains(&name.as_str()) {
            kept.push(tool);
        } else {
            parked.push(name);
        }
    }

    let discoverable = kept
        .iter()
        .any(|t| matches!(tool_name(t), Some("search_tool" | "tool_search")));
    if !discoverable && parked.iter().any(|name| name.contains("__")) {
        kept.extend(crate::mcp::discovery_schemas());
    }

    RankResult { kept, parked }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema(name: &str) -> Value {
        json!({ "type": "function", "name": name })
    }

    #[test]
    fn ranker_with_60_tools_keeps_40_including_intent_notion_and_core_tools() {
        let mut candidates = Vec::new();
        for core in [
            "read_file",
            "write",
            "search_replace",
            "grep",
            "glob",
            "run_terminal_command",
            "todo_write",
            "tool_search",
            "load_tool_schema",
        ] {
            candidates.push(schema(core));
        }
        for i in 0..45 {
            candidates.push(schema(&format!("extra__tool_{i:02}")));
        }
        for notion in [
            "notion__notion-search",
            "notion__notion-fetch",
            "notion__notion-update-page",
        ] {
            candidates.push(schema(notion));
        }
        for i in 0..3 {
            candidates.push(schema(&format!("recent__tool_{i}")));
        }
        assert_eq!(candidates.len(), 60);

        let res = rank_and_cap(
            candidates,
            &RankCtx {
                session_kind: SessionKind::Code,
                intent_connector: Some("notion"),
                card_connector: None,
                recent_tools: &[],
                pinned_tools: &[],
                cap: TOOL_CAP,
            },
        );
        let kept_names: Vec<&str> = res.kept.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(kept_names.len(), 40);
        assert_eq!(res.parked.len(), 20);
        assert!(kept_names.contains(&"read_file"));
        assert!(kept_names.contains(&"todo_write"));
        assert!(kept_names.contains(&"notion__notion-search"));
        assert!(kept_names.contains(&"notion__notion-fetch"));
        assert!(kept_names.contains(&"notion__notion-update-page"));
    }

    #[test]
    fn pinned_tools_survive_the_cap_ahead_of_desktop_and_connector_tools() {
        let mut candidates: Vec<Value> = CORE_TOOLS.iter().map(|name| schema(name)).collect();
        candidates.extend(super::super::desktop::NAMES.iter().map(|name| schema(name)));
        candidates.extend((0..30).map(|i| schema(&format!("extra__tool_{i:02}"))));
        candidates.push(schema("print3d_start"));
        candidates.push(schema("cad_compile"));

        let kept = |pinned_tools: &[&'static str]| -> Vec<String> {
            rank_and_cap(
                candidates.clone(),
                &RankCtx {
                    pinned_tools,
                    ..Default::default()
                },
            )
            .kept
            .iter()
            .filter_map(|tool| tool_name(tool).map(str::to_string))
            .collect()
        };
        let plain = kept(&[]);
        assert!(
            !plain.iter().any(|name| name == "print3d_start"),
            "{plain:?}"
        );
        let pinned = kept(&["print3d_start", "cad_compile"]);
        assert_eq!(pinned.len(), 40);
        for name in ["read_file", "print3d_start", "cad_compile"] {
            assert!(pinned.iter().any(|kept| kept == name), "{name}: {pinned:?}");
        }
    }

    #[test]
    fn ranker_orders_core_intent_card_recent_then_rest() {
        let candidates = vec![
            schema("misc__z"),
            schema("used__recently"),
            schema("jira__get_issue"),
            schema("notion__search"),
            schema("read_file"),
        ];
        let recent = vec!["used__recently".to_string()];
        let res = rank_and_cap(
            candidates,
            &RankCtx {
                session_kind: SessionKind::Chat,
                intent_connector: Some("notion"),
                card_connector: Some("jira"),
                recent_tools: &recent,
                pinned_tools: &[],
                cap: 40,
            },
        );
        let names: Vec<&str> = res.kept.iter().filter_map(|v| v["name"].as_str()).collect();
        assert_eq!(
            names,
            vec![
                "read_file",
                "notion__search",
                "jira__get_issue",
                "used__recently",
                "misc__z"
            ]
        );
    }

    #[test]
    fn mcp_tools_outrank_generic_natives_and_parked_ones_stay_reachable() {
        let mut candidates = vec![schema("read_file")];
        for i in 0..30 {
            candidates.push(schema(&format!("native_{i:02}")));
        }
        for i in 0..30 {
            candidates.push(schema(&format!("box__t{i:02}")));
        }
        let res = rank_and_cap(candidates, &RankCtx::default());
        let names: Vec<&str> = res.kept.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names.len(), 40);
        assert_eq!(&names[..2], ["read_file", "box__t00"]);
        assert_eq!(names[30], "box__t29");
        assert!(!names.contains(&"search_tool"));
        assert_eq!(res.parked.len(), 21);
        assert!(res.parked.iter().all(|n| n.starts_with("native_")));

        let mut over = vec![schema("read_file")];
        for i in 0..45 {
            over.push(schema(&format!("box__t{i:02}")));
        }
        let res = rank_and_cap(over, &RankCtx::default());
        let names: Vec<&str> = res.kept.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names.len(), 42);
        assert_eq!(&names[40..], ["search_tool", "use_tool"]);
        assert_eq!(res.parked.len(), 6);
    }

    #[test]
    fn chat_prefers_repair_desktop_terminal_connection_and_discovery_tools() {
        let preferred = [
            "diagnose",
            "screenshot",
            "click",
            "move",
            "drag",
            "scroll",
            "type",
            "key",
            "run_terminal_command",
            "connection_add",
            "connection_disable",
            "connection_delete",
            "tool_search",
        ];
        for name in preferred {
            assert!(is_session_preferred(name, SessionKind::Chat), "{name}");
        }
        for name in [
            "connections",
            "connection",
            "diagnose_all",
            "lsp",
            "apply_patch",
        ] {
            assert!(!is_session_preferred(name, SessionKind::Chat), "{name}");
        }
        assert!(!is_session_preferred("diagnose", SessionKind::Code));
        assert!(!is_session_preferred("screenshot", SessionKind::Helper));
    }

    #[test]
    fn chat_ranker_keeps_repair_tools_ahead_of_other_natives() {
        let mut candidates = Vec::new();
        for i in 0..45 {
            candidates.push(schema(&format!("native_{i:02}")));
        }
        for name in ["connection_add", "diagnose", "screenshot"] {
            candidates.push(schema(name));
        }
        let res = rank_and_cap(candidates, &RankCtx::default());
        let names: Vec<&str> = res.kept.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names.len(), 40);
        assert_eq!(&names[..3], ["connection_add", "diagnose", "screenshot"]);
        assert_eq!(names[3], "native_00");
        assert_eq!(res.parked.len(), 8);
    }
    #[test]
    fn coding_ranker_prefers_the_file_change_tools_that_exist() {
        for kind in [SessionKind::Code, SessionKind::Helper] {
            let candidates = [
                "patch",
                "other",
                "apply_patch",
                "multi_edit",
                "delete_file",
                "rename_path",
                "lsp",
                "subagent_wait",
                "session_search",
            ]
            .into_iter()
            .map(schema)
            .collect();
            let res = rank_and_cap(
                candidates,
                &RankCtx {
                    session_kind: kind,
                    cap: 7,
                    ..Default::default()
                },
            );
            let kept: Vec<_> = res.kept.iter().filter_map(tool_name).collect();
            assert_eq!(
                kept,
                [
                    "apply_patch",
                    "multi_edit",
                    "delete_file",
                    "rename_path",
                    "lsp",
                    "subagent_wait",
                    "session_search"
                ]
            );
            assert_eq!(res.parked, ["patch", "other"]);
        }
        // Every name preferred for coding is a tool the app ships.
        for name in ["apply_patch", "multi_edit", "delete_file", "rename_path"] {
            assert!(super::super::native_schema(name).is_some(), "{name}");
        }
    }
}
