use std::path::Path;

use serde_json::{json, Value};

use crate::code_graph::{self, ExploreMode, ExploreRequest};

use super::{str_field, u32_field, ToolOutput};

pub const NAME: &str = "code_explore";

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Look up a symbol in the local code graph: definition, callers, callees, and impact, with line-numbered source.",
        "parameters": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Symbol name, qualified name (Foo::bar), or keywords."
                },
                "mode": {
                    "type": "string",
                    "enum": ["auto", "symbol", "callers", "callees", "impact", "outline"],
                    "description": "auto shows definition, callers, callees, and impact. Defaults to auto."
                },
                "path": {
                    "type": "string",
                    "description": "Optional file or folder to limit the search."
                },
                "depth": {
                    "type": "integer",
                    "description": "Impact depth 1..=3. Defaults to 2."
                },
                "include_source": {
                    "type": "boolean",
                    "description": "Include a line-numbered definition snippet. Defaults to true."
                },
                "max_chars": {
                    "type": "integer",
                    "description": "Optional output cap. May lower the budget, never raise it past the ceiling."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

pub fn run(workspace: &Path, args: &Value) -> ToolOutput {
    let query = str_field(args, "query");
    if query.is_empty() {
        return ToolOutput::err("query is required");
    }
    let mode = ExploreMode::parse(&str_field(args, "mode"));
    let path = {
        let raw = str_field(args, "path");
        if raw.is_empty() {
            None
        } else {
            Some(raw)
        }
    };
    let depth = u32_field(args, "depth").unwrap_or(2).clamp(1, 3) as u8;
    let include_source = args
        .get("include_source")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let max_chars = args
        .get("max_chars")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let req = ExploreRequest {
        query,
        mode,
        path,
        depth,
        include_source,
        max_chars,
    };
    match code_graph::explore(workspace, &crate::perm::config_dir(), &req) {
        Ok(text) => ToolOutput::ok(text),
        Err(e) => ToolOutput::err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate::Gate;
    use crate::tools::registry::LegacyPromptGuard;

    fn temp_ws(
        tag: &str,
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        crate::perm::ConfigGuard,
    ) {
        let base = std::env::temp_dir().join(format!(
            "grokhub-code-explore-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ws = base.join("ws");
        let cfg = base.join("cfg");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        let guard = crate::perm::ConfigGuard::set(&cfg);
        (ws, cfg, guard)
    }

    fn schema_names(session: &str, chat_only: bool) -> Vec<String> {
        crate::code_guard::set_chat_only(session, chat_only);
        crate::tools::bind_deferred_session(session);
        let _legacy = LegacyPromptGuard::set();
        let gate = Gate {
            mode: crate::gate::PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        };
        crate::tools::schemas_for(&gate)
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect()
    }

    #[test]
    fn tool_is_code_only_and_deferred() {
        let (_ws, _cfg, _g) = temp_ws("scope");
        assert!(crate::tools::is_code_only_tool(NAME));
        let def = super::super::defs::find_def(NAME).expect("code_explore def");
        assert!(def.defer, "code_explore must be deferred");

        let chat = schema_names("code-explore-chat", true);
        let code = schema_names("code-explore-code", false);
        crate::code_guard::set_chat_only("code-explore-chat", false);
        crate::code_guard::set_chat_only("code-explore-code", false);
        assert!(
            !chat.iter().any(|n| n == NAME),
            "Chat surface must not offer code_explore: {chat:?}"
        );
        assert!(
            code.iter().any(|n| n == NAME),
            "Code session must offer code_explore: {code:?}"
        );
        assert!(
            chat.iter().any(|n| n == "read_file"),
            "Chat still offers file tools: {chat:?}"
        );
    }

    #[test]
    fn explore_helper_may_call_code_explore() {
        assert!(crate::subagent_policy::enforce_explore_readonly(NAME).is_ok());
        assert!(crate::subagent_policy::explore_tool_set().allows(NAME));
        assert!(crate::gate::is_readonly(NAME));
    }

    #[test]
    fn code_explore_tool_returns_definition() {
        let (ws, _cfg, _g) = temp_ws("smoke");
        std::fs::write(ws.join("lib.rs"), "pub fn alpha() -> i32 {\n    7\n}\n").unwrap();
        let out = run(&ws, &json!({"query": "alpha", "mode": "symbol"}));
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("Definition:"), "{}", out.text);
        assert!(out.text.contains("pub fn alpha()"), "{}", out.text);
        let missing = run(&ws, &json!({}));
        assert!(missing.failed, "{}", missing.text);
    }
}
