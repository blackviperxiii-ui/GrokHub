//! Per-job tool allowlists (`ToolSet`). Filter only; the gate still decides.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::gate::Gate;

use super::schemas_for;

/// Named refusal when a call is outside the job's [`ToolSet`].
pub const TOOL_SET_OUTSIDE: &str = "tool_set_outside";

/// Named refusal when a normal Chat session attempts a coding/repo/shell tool.
pub const CHAT_CODE_TOOL_REFUSED: &str = "chat_code_tool_refused";

/// File tools every Chat surface offers and runs under the same gate,
/// backups and Undo: Chat (`agent.rs`), voice, the desktop companion,
/// remote, Hangout and routines.
pub const CHAT_FILE_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "write",
    "search_replace",
];

/// Read-only code navigation tools offered up front to project-bound Chat
/// (including read-only sessions), while remaining refused in plain unattached
/// Chat (`code_guard::is_chat_only`).
pub const PROJECT_NAV_TOOLS: &[&str] = &["repo_map", "code_explore", "lsp"];

/// Repo and review-flow tools reserved for project-bound Chat, Code sessions,
/// and explicit workspace jobs; never offered to or runnable from plain
/// unattached Chat (`code_guard::is_chat_only`). Note: attaching a project to
/// Chat clears `chat_only` and sets `is_project_chat`, which allows read-only
/// navigation ([`PROJECT_NAV_TOOLS`]) up front.
pub const CODE_ONLY_TOOLS: &[&str] = &[
    "merge_subagent_work",
    "merge_work",
    "repo_map",
    "code_explore",
    "lsp",
    "ptc",
    "run_tool_script",
    "board_cards",
];

/// The shell and its background-task controls. Normal Chat keeps them for the
/// user's own PC (installing and uninstalling apps, settings, local actions,
/// and git commands).
pub const PC_TOOLS: &[&str] = &[
    "run_terminal_command",
    "get_command_or_subagent_output",
    "kill_command_or_subagent",
    "monitor",
];

/// True when `name` is a repo or review-flow tool excluded from plain
/// unattached Chat (`code_guard::is_chat_only`).
pub fn is_code_only_tool(name: &str) -> bool {
    CODE_ONLY_TOOLS.contains(&name.trim())
}

/// `board_cards` is Code-only, except unbound Chat with a saved Notion board
/// (one clear board, several that need one question, or a connected Notion
/// connector for Command Center search fallback).
pub fn board_cards_allowed_in_chat(workspace: &std::path::Path) -> bool {
    super::board_cards::configured_board(workspace).is_some()
        || super::board_cards::board_choice_prompt(workspace).is_some()
        || super::board_cards::notion_connected()
}

/// Refuse a Code-only tool in Chat, unless [`board_cards_allowed_in_chat`].
pub fn chat_code_tool_blocked(name: &str, workspace: &std::path::Path) -> bool {
    let name = name.trim();
    if !is_code_only_tool(name) {
        return false;
    }
    if name == super::board_cards::NAME && board_cards_allowed_in_chat(workspace) {
        return false;
    }
    true
}

/// True when `name` is a read-only project navigation tool allowed in
/// project-bound Chat (including read-only sessions).
pub fn is_project_nav_tool(name: &str) -> bool {
    PROJECT_NAV_TOOLS.contains(&name.trim())
}

/// Refusal text when a normal Chat session attempts a code-only tool.
pub fn chat_code_tool_refusal(name: &str) -> String {
    format!(
        "{CHAT_CODE_TOOL_REFUSED}: `{name}` works on a code repository and its review flow, which is a Code session's job. Chat can read, search and edit files itself (read_file, list_dir, grep, glob, write, search_replace) and run commands with the shell."
    )
}

/// Alias tokens a job brief may use for common tools (`NEED_SHELL`, `TOOLS:shell`).
const SHELL_ALIASES: &[&str] = &["shell", "run_terminal_command"];
const MCP_ALIASES: &[&str] = &["mcp", "search_tool", "use_tool"];

/// Filter applied on top of [`schemas_for`]. Removes tools only; never adds any
/// the gate would hide. [`ToolSet::Full`] leaves the list unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSet {
    /// `None` = unrestricted (full gate list). `Some` = allow those names only.
    allow: Option<BTreeSet<String>>,
    /// When filtering, which MCP discovery / qualified MCP tools stay.
    mcp: Mcp,
    /// When true, do not auto-allow `load_tool_schema` (lean coding).
    strict: bool,
}

/// Which connector tools an allowlist lets through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mcp {
    None,
    /// Only tools of servers that run on this computer: the rest can't
    /// answer with the network down.
    Local,
    All,
}

impl ToolSet {
    /// No filter — same payload as [`schemas_for`].
    pub const FULL: Self = Self {
        allow: None,
        mcp: Mcp::All,
        strict: false,
    };

    /// Whether this set leaves schemas and dispatch unrestricted.
    pub fn is_full(&self) -> bool {
        self.allow.is_none()
    }

    /// Explicit allowlist. MCP tools are excluded unless [`ToolSet::with_mcp`].
    pub fn only(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut allow = BTreeSet::new();
        for name in names {
            insert_alias(&mut allow, name.into());
        }
        Self {
            allow: Some(allow),
            mcp: Mcp::None,
            strict: false,
        }
    }

    /// Allowlist of exact tool names: no shell/MCP aliases, and no
    /// `load_tool_schema` bypass (lean coding).
    pub fn only_strict(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let mut allow = BTreeSet::new();
        for name in names {
            let name = name.into();
            let name = name.trim();
            if !name.is_empty() {
                allow.insert(name.to_string());
            }
        }
        Self {
            allow: Some(allow),
            mcp: Mcp::None,
            strict: true,
        }
    }

    /// Background / unattended default: workspace read/write, shell, fetch,
    /// control, session helpers, and self-manage. No desktop, Imagine, or MCP.
    pub fn background() -> Self {
        Self::only(BACKGROUND_TOOLS.iter().copied())
    }

    /// Scheduled / headless default: same lean set as [`ToolSet::background`].
    pub fn unattended() -> Self {
        Self::background()
    }

    /// Local coding turns: read / find / edit / shell / test output / repo_map.
    pub fn coding() -> Self {
        super::coding::tool_set()
    }

    /// Allow MCP `search_tool` / `use_tool` / `server__tool` names through the filter.
    pub fn with_mcp(mut self) -> Self {
        self.mcp = Mcp::All;
        if let Some(allow) = self.allow.as_mut() {
            allow.insert("search_tool".into());
            allow.insert("use_tool".into());
        }
        self
    }

    /// [`ToolSet::with_mcp`] for a turn with the network down: only the
    /// tools of servers that run on this computer, and the discovery pair
    /// only when there is one to reach. A server reached over the network
    /// can't answer, so its schemas would only take room.
    pub fn with_local_mcp(mut self) -> Self {
        self.mcp = Mcp::Local;
        self
    }

    /// Add one tool (or alias such as `shell`) to an allowlist set.
    pub fn with_tool(mut self, name: &str) -> Self {
        let name = name.trim();
        if name.is_empty() {
            return self;
        }
        match self.allow.as_mut() {
            Some(allow) => insert_alias(allow, name.to_string()),
            None => {
                // Full stays full — declaring a tool on Full is a no-op.
            }
        }
        if MCP_ALIASES.iter().any(|a| a.eq_ignore_ascii_case(name)) {
            self.mcp = Mcp::All;
        }
        self
    }

    /// True when `name` may be offered and dispatched under this set.
    pub fn allows(&self, name: &str) -> bool {
        let Some(allow) = self.allow.as_ref() else {
            return true;
        };
        if allow.contains(name) {
            return true;
        }
        if !self.strict && name == super::registry::LOAD_TOOL_SCHEMA {
            return true;
        }
        match self.mcp {
            Mcp::None => false,
            Mcp::Local => {
                is_mcp_name(name) && mcp_reachable_offline(name, &crate::mcp::local_tool_names())
            }
            Mcp::All => is_mcp_name(name),
        }
    }

    /// Snapshot of allowlisted names for tests. `None` means unrestricted.
    pub fn names(&self) -> Option<&BTreeSet<String>> {
        self.allow.as_ref()
    }
}

/// Background job kinds used by snapshots and SP2 callers.
pub fn tool_set_for_kind(kind: &str) -> ToolSet {
    match kind.trim().to_ascii_lowercase().as_str() {
        "background" | "user" | "agent" | "detached" => ToolSet::background(),
        "unattended" | "scheduled" => ToolSet::unattended(),
        "chat" | "review" | "" => ToolSet::FULL,
        other => ToolSet::only(std::iter::once(other.to_string())),
    }
}

/// Filter [`schemas_for`] by `set`. Order is preserved (stable prefix stays stable).
pub fn schemas_for_job(gate: &Gate, set: &ToolSet) -> Vec<Value> {
    if set.strict {
        let mut tools: Vec<Value> = super::defs::all_defs()
            .filter(|def| (def.visible)(gate) && set.allows(def.name))
            .map(|def| (def.schema)())
            .collect();
        for tool in crate::session_tools::schemas() {
            let name = tool["name"].as_str().unwrap_or("");
            if set.allows(name) && !tools.iter().any(|t| t["name"].as_str() == Some(name)) {
                tools.push(tool);
            }
        }
        // Strict coding sets omit MCP from `all_defs`; when `with_mcp` is on
        // (project chat), append connector tools from the full schema list.
        // Offline, only this computer's servers are asked: the full list
        // would wait on the ones it can't reach.
        let connectors = match set.mcp {
            Mcp::None => Vec::new(),
            Mcp::Local => crate::mcp::local_schema_tools(tools.len()),
            Mcp::All => schemas_for(gate),
        };
        for tool in connectors {
            let name = tool["name"].as_str().unwrap_or("");
            if set.allows(name) && !tools.iter().any(|t| t["name"].as_str() == Some(name)) {
                tools.push(tool);
            }
        }
        return tools;
    }
    let all = schemas_for(gate);
    if set.is_full() {
        return all;
    }
    all.into_iter()
        .filter(|tool| {
            let name = tool["name"].as_str().unwrap_or("");
            set.allows(name)
        })
        .collect()
}

/// Refusal text when dispatch blocks a name outside the job set.
pub fn tool_set_refusal(name: &str) -> String {
    format!("{TOOL_SET_OUTSIDE}: `{name}` is not in this job's tool set.")
}

/// Whether connector tool `name` can answer with the network down, given
/// the `local` tools ([`crate::mcp::local_tool_names`]): a tool of a server
/// on this computer, or the discovery pair while there is one to reach.
pub(super) fn mcp_reachable_offline(name: &str, local: &[String]) -> bool {
    if name.contains("__") {
        return local.iter().any(|tool| tool == name);
    }
    (name == "search_tool" || name == "use_tool") && !local.is_empty()
}

fn is_mcp_name(name: &str) -> bool {
    name == "search_tool"
        || name == "use_tool"
        || name == super::registry::TOOL_SEARCH
        || name == super::registry::LOAD_TOOL_SCHEMA
        || name == "connection_list"
        || name == "connection_reload"
        || name == "connection_find"
        || name.contains("__")
}

fn insert_alias(allow: &mut BTreeSet<String>, raw: String) {
    let name = raw.trim();
    if name.is_empty() {
        return;
    }
    if SHELL_ALIASES.iter().any(|a| a.eq_ignore_ascii_case(name)) {
        allow.insert("run_terminal_command".into());
        allow.insert("monitor".into());
        allow.insert("kill_command_or_subagent".into());
        allow.insert("get_command_or_subagent_output".into());
        return;
    }
    if MCP_ALIASES.iter().any(|a| a.eq_ignore_ascii_case(name)) {
        allow.insert("search_tool".into());
        allow.insert("use_tool".into());
        allow.insert(super::registry::TOOL_SEARCH.into());
        allow.insert(super::registry::LOAD_TOOL_SCHEMA.into());
        return;
    }
    allow.insert(name.to_string());
}

/// Lean native set for background and unattended jobs (no desktop / Imagine / MCP /
/// plan-mode / mutate-scheduler / full self-manage write surface). Jobs opt back in
/// with `TOOLS:` / `NEED_SHELL` / `NEED_MCP` via [`crate::prompt::tool_set_from_job`].
const BACKGROUND_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "glob",
    "get_command_or_subagent_output",
    "scheduler_list",
    "skill",
    "diagnose",
    "run_tool_script",
    "todo_write",
    "report_findings",
    "spawn_subagent",
    "write",
    "search_replace",
    "multi_edit",
    "apply_patch",
    "delete_file",
    "rename_path",
    "run_terminal_command",
    "web_fetch",
    "web_search",
    "kill_command_or_subagent",
    "monitor",
    // Self-manage reads only; writes stay behind TOOLS: declarations.
    "skill_list",
    "connection_list",
    "connection_reload",
    "connection_find",
    "automation_list",
    "know_me_tags",
    // A 3D printer's status and CFS. Nothing that acts on one is ever here.
    "print3d_printers",
    "print3d_status",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::{Gate, PermMode};
    use crate::tools::{dispatch_for_job, ToolCtx, ToolOutput};
    use serde_json::json;

    fn chat_gate() -> Gate {
        Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        }
    }

    fn names(tools: &[Value]) -> Vec<&str> {
        tools.iter().filter_map(|t| t["name"].as_str()).collect()
    }

    /// Slice 3.7: the shared Chat file gate and Code-only list are fixed
    /// literal names, so a rename or drop fails this test before a surface
    /// drifts.
    #[test]
    fn chat_file_and_code_only_tool_lists_are_the_literal_names() {
        assert_eq!(
            CHAT_FILE_TOOLS,
            [
                "read_file",
                "list_dir",
                "grep",
                "glob",
                "write",
                "search_replace",
            ]
        );
        assert_eq!(
            CODE_ONLY_TOOLS,
            [
                "merge_subagent_work",
                "merge_work",
                "repo_map",
                "code_explore",
                "lsp",
                "ptc",
                "run_tool_script",
                "board_cards",
            ]
        );
        for name in CHAT_FILE_TOOLS {
            assert!(!is_code_only_tool(name), "{name}");
        }
        for name in CODE_ONLY_TOOLS {
            assert!(is_code_only_tool(name), "{name}");
        }
    }

    #[test]
    fn full_matches_schemas_for() {
        let gate = chat_gate();
        let full = schemas_for(&gate);
        let via = schemas_for_job(&gate, &ToolSet::FULL);
        assert_eq!(names(&full), names(&via));
    }

    #[test]
    fn background_is_subset_of_chat_and_at_least_30_percent_smaller() {
        // Full tool list: the mode this test checks.
        let _legacy = crate::tools::registry::LegacyPromptGuard::set();
        let gate = chat_gate();
        let chat = schemas_for_job(&gate, &ToolSet::FULL);
        let bg = schemas_for_job(&gate, &ToolSet::background());
        let chat_names: BTreeSet<_> = names(&chat).into_iter().collect();
        for name in names(&bg) {
            assert!(
                chat_names.contains(name),
                "background tool `{name}` missing from chat"
            );
        }
        let chat_bytes = serde_json::to_vec(&chat).unwrap().len();
        let bg_bytes = serde_json::to_vec(&bg).unwrap().len();
        assert!(
            bg_bytes * 10 <= chat_bytes * 7,
            "background payload should be ≥30% smaller: chat={chat_bytes} bg={bg_bytes}"
        );
        assert!(
            !names(&bg).contains(&"image_generate"),
            "Imagine stays out of the background set"
        );
        assert!(
            !names(&bg).iter().any(|n| n.contains("__")),
            "MCP qualified tools stay out unless declared"
        );
    }

    #[test]
    fn with_lazy_tools_background_stays_a_smaller_subset_of_chat() {
        crate::tools::registry::set_enabled_for_tests(Some(true));
        let gate = chat_gate();
        let chat = schemas_for_job(&gate, &ToolSet::FULL);
        let bg = schemas_for_job(&gate, &ToolSet::background());
        crate::tools::registry::set_enabled_for_tests(None);
        let chat_names: BTreeSet<_> = names(&chat).into_iter().collect();
        for name in names(&bg) {
            assert!(
                chat_names.contains(name),
                "background `{name}` missing from chat"
            );
        }
        let chat_bytes = serde_json::to_vec(&chat).unwrap().len();
        let bg_bytes = serde_json::to_vec(&bg).unwrap().len();
        assert!(bg_bytes < chat_bytes, "chat={chat_bytes} bg={bg_bytes}");
    }

    #[test]
    fn unattended_kind_matches_background_subset() {
        let gate = chat_gate();
        let chat = schemas_for_job(&gate, &ToolSet::FULL);
        for kind in ["background", "user", "agent", "unattended", "scheduled"] {
            let set = tool_set_for_kind(kind);
            let job = schemas_for_job(&gate, &set);
            let chat_names: BTreeSet<_> = names(&chat).into_iter().collect();
            for name in names(&job) {
                assert!(chat_names.contains(name), "{kind}: `{name}` not in chat");
            }
            assert!(
                names(&job).contains(&"run_terminal_command"),
                "{kind} keeps shell"
            );
        }
    }

    #[test]
    fn job_declaring_shell_keeps_it_and_outside_is_refused() {
        let gate = chat_gate();
        let set = ToolSet::only(["read_file"]).with_tool("shell");
        let tools = schemas_for_job(&gate, &set);
        let n = names(&tools);
        assert!(n.contains(&"run_terminal_command"), "{n:?}");
        assert!(n.contains(&"read_file"), "{n:?}");
        assert!(!n.contains(&"write"), "{n:?}");
        assert!(!set.allows("write"));
        assert!(set.allows("run_terminal_command"));
        assert_eq!(
            tool_set_refusal("write"),
            format!("{TOOL_SET_OUTSIDE}: `write` is not in this job's tool set.")
        );
    }

    #[test]
    fn undeclared_job_gets_full_list() {
        let gate = chat_gate();
        let set = crate::prompt::tool_set_from_job("plain weekly report");
        assert!(set.is_full());
        assert_eq!(
            names(&schemas_for_job(&gate, &set)),
            names(&schemas_for(&gate))
        );
    }

    #[test]
    fn dispatch_refuses_outside_set_with_named_error() {
        let dir = crate::harness::test_dir("tool-set-dispatch");
        let stop = || false;
        let set = ToolSet::only(["read_file"]);
        let ctx = ToolCtx {
            workspace: &dir,
            desktop: None,
            stop: &stop,
            tasks: None,
            owner: None,
            session: None,
            live: None,
        };
        let out = dispatch_for_job(
            &ctx,
            "write",
            r#"{"path":"x.txt","content":"no"}"#,
            Some(&set),
        );
        assert!(out.failed);
        assert!(out.text.contains(TOOL_SET_OUTSIDE), "{}", out.text);
        let ok = dispatch_for_job(
            &ctx,
            "read_file",
            r#"{"target_file":"missing.txt"}"#,
            Some(&set),
        );
        // May fail on missing file, but must not be tool_set_outside.
        assert!(!ok.text.contains(TOOL_SET_OUTSIDE), "{}", ok.text);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = ok;
    }

    #[test]
    fn tool_set_outside_constant_is_stable() {
        let _: ToolOutput = ToolOutput::err(tool_set_refusal("x"));
        assert_eq!(TOOL_SET_OUTSIDE, "tool_set_outside");
        let _ = json!({"ok": true});
    }

    #[test]
    fn a_background_job_has_no_merge_tool() {
        assert!(!BACKGROUND_TOOLS.contains(&"merge_subagent_work"));
        assert!(!ToolSet::background().allows("merge_subagent_work"));
        assert!(ToolSet::FULL.allows("merge_subagent_work"));
    }

    #[test]
    fn project_chat_allows_readonly_nav_tools_while_plain_chat_refuses_them() {
        let project_session = "nav-017-project-chat";
        let plain_session = "nav-017-plain-chat";
        crate::code_guard::set_project_chat(project_session, true);
        crate::code_guard::set_chat_only(project_session, false);
        crate::code_guard::set_project_chat(plain_session, false);
        crate::code_guard::set_chat_only(plain_session, true);

        let readonly_gate = Gate {
            mode: PermMode::Always,
            readonly_session: true,
            attended: true,
            desktop: false,
        };

        crate::tools::registry::begin_turn(project_session);
        let project_schemas = schemas_for(&readonly_gate);
        let project_names = names(&project_schemas);
        for nav in PROJECT_NAV_TOOLS {
            assert!(is_project_nav_tool(nav));
            assert!(
                project_names.contains(nav),
                "project Chat (readonly) should offer `{nav}`: {project_names:?}"
            );
        }

        crate::tools::registry::begin_turn(plain_session);
        let plain_schemas = schemas_for(&readonly_gate);
        let plain_names = names(&plain_schemas);
        for nav in PROJECT_NAV_TOOLS {
            assert!(
                !plain_names.contains(nav),
                "plain Chat must not offer `{nav}`: {plain_names:?}"
            );
        }

        crate::code_guard::set_project_chat(project_session, false);
        crate::code_guard::set_chat_only(plain_session, false);
    }
}
