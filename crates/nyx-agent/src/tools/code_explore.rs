use std::path::Path;

use serde_json::{json, Value};

use crate::code_graph::{self, ExploreMode, ExploreRequest};

use super::{str_field, u32_field, ToolOutput};

pub const NAME: &str = "code_explore";

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Look up a symbol in the local code graph: definition, callers, callees, impact, ranked concept search, or file outline, with line-numbered source. Supports Rust, TS/TSX, JS/JSX, Python, Go, Java, C, C++, C#, Ruby, PHP, and Bash. Unsupported languages (use grep/read_file): Kotlin, Swift, Dart, Scala, Elixir, Haskell, Lua, Zig, SQL, HTML/CSS.",
        "parameters": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Symbol name, qualified name (Foo::bar), or keywords. For mode=search, a few words about what the code does. Required for all modes except outline."
                },
                "mode": {
                    "type": "string",
                    "enum": ["auto", "symbol", "callers", "callees", "impact", "search", "outline"],
                    "description": "auto (default) shows definition, callers, callees, and impact; search ranks symbols by words in their names, doc comments, bodies and paths; outline lists symbols in path (requires path; query optional)."
                },
                "path": {
                    "type": "string",
                    "description": "File or folder relative to the workspace. Required for mode=outline; optional filter for other modes."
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
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
pub fn run(workspace: &Path, args: &Value) -> ToolOutput {
    run_until(workspace, args, &|| false)
}

/// Answer the query; stops waiting for the index when `stop` says so.
pub fn run_until(workspace: &Path, args: &Value, stop: &dyn Fn() -> bool) -> ToolOutput {
    let mode = ExploreMode::parse(&str_field(args, "mode"));
    let query = str_field(args, "query");
    let path = {
        let raw = str_field(args, "path");
        if raw.is_empty() {
            None
        } else {
            Some(raw)
        }
    };
    if mode == ExploreMode::Outline {
        if path.is_none() {
            return ToolOutput::err("path is required when mode is outline");
        }
    } else if query.is_empty() {
        return ToolOutput::err("query is required");
    }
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
    match code_graph::explore_until(workspace, &crate::perm::config_dir(), &req, stop) {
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

    #[test]
    fn outline_mode_requires_path_and_schema_describes_it() {
        let (ws, _cfg, _g) = temp_ws("outline-tool");
        std::fs::write(ws.join("lib.rs"), "pub fn alpha() -> i32 { 7 }\n").unwrap();

        let no_path = run(&ws, &json!({"mode": "outline", "query": "lib.rs"}));
        assert!(
            no_path.failed,
            "outline without path must fail: {}",
            no_path.text
        );
        assert!(
            no_path.text.to_ascii_lowercase().contains("path"),
            "{}",
            no_path.text
        );

        let ok = run(&ws, &json!({"mode": "outline", "path": "lib.rs"}));
        assert!(
            !ok.failed,
            "outline with path and no query must succeed: {}",
            ok.text
        );
        assert!(ok.text.contains("alpha"), "{}", ok.text);

        let s = schema();
        assert!(
            crate::tools::schema_check::schema_miss(
                std::slice::from_ref(&s),
                NAME,
                r#"{"mode":"outline","path":"lib.rs"}"#
            )
            .is_none(),
            "schema_check must allow outline with path and no query"
        );
        let path_desc = s["parameters"]["properties"]["path"]["description"]
            .as_str()
            .unwrap_or("");
        assert!(
            path_desc.to_ascii_lowercase().contains("outline"),
            "path description must mention outline requirement: {path_desc}"
        );
        let desc = s["description"].as_str().unwrap_or("");
        assert!(
            desc.to_ascii_lowercase().contains("unsupported")
                || desc.to_ascii_lowercase().contains("not "),
            "schema description must list unsupported languages: {desc}"
        );
        let def = super::super::defs::find_def(NAME).expect("code_explore def");
        assert!(
            def.blurb.to_ascii_lowercase().contains("not ")
                || def.blurb.to_ascii_lowercase().contains("unsupported"),
            "tool blurb must list unsupported languages: {}",
            def.blurb
        );
    }
}

#[cfg(test)]
#[path = "code_explore_index_tests.rs"]
mod index_tests;

#[cfg(test)]
#[path = "code_explore_search_tests.rs"]
mod search_tests;
