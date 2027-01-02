use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::repo_map::{self, RepoMapConfig};

use super::{full_path, reach, str_field, u32_field, ToolOutput};

pub const NAME: &str = "repo_map";

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": NAME,
        "description": "Return a ranked tree-sitter map of symbols in the workspace within a token budget. Supports Rust, TS/TSX, JS/JSX, Python, Go, Java, C, C++, C#, Ruby, PHP, and Bash. Unsupported languages (use grep/read_file): Kotlin, Swift, Dart, Scala, Elixir, Haskell, Lua, Zig, SQL, HTML/CSS.",
        "parameters": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Optional directory relative to the workspace. Empty means the workspace root."
                },
                "focus_files": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Optional workspace-relative file paths to boost in ranking."
                },
                "query": {
                    "type": "string",
                    "description": "Optional symbol or task keywords to boost matching files and symbols."
                },
                "token_budget": {
                    "type": "integer",
                    "description": "Approximate token budget (64..=8192). Defaults to 1024."
                }
            },
            "additionalProperties": false
        }
    })
}

pub fn run(workspace: &Path, args: &Value) -> ToolOutput {
    let raw_path = str_field(args, "path");
    let root = match reach(workspace, if raw_path.is_empty() { "." } else { &raw_path }) {
        Ok(p) => p,
        Err(e) => return ToolOutput::err(e),
    };
    let root = from_own_name(workspace, &raw_path, root);
    if !root.is_dir() {
        return ToolOutput::err(format!("path is not a directory: {}", root.display()));
    }

    let focus_files = args
        .get("focus_files")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let query = str_field(args, "query");
    let (hint_files, query_terms) = repo_map::query_hints(&query);
    let mut combined_focus = focus_files;
    for f in hint_files {
        if !combined_focus.contains(&f) {
            combined_focus.push(f);
        }
    }

    let token_budget = u32_field(args, "token_budget")
        .map(|n| n as usize)
        .unwrap_or(repo_map::DEFAULT_TOKEN_BUDGET);

    let map = repo_map::build(
        &root,
        &RepoMapConfig {
            token_budget,
            focus_files: combined_focus,
            query_terms,
            ..Default::default()
        },
    );

    if map.rendered.is_empty() {
        return ToolOutput::ok("(no supported source symbols found)");
    }

    ToolOutput::ok(map.rendered)
}

/// Reads `my-app` or `my-app/src` as a path from the workspace's parent when
/// `my-app` is the workspace's own name and no such entry exists inside it.
fn from_own_name(workspace: &Path, raw: &str, root: PathBuf) -> PathBuf {
    if root.exists() || full_path(raw).is_some() {
        return root;
    }
    let Ok(base) = reach(workspace, ".") else {
        return root;
    };
    let Ok(inside) = root.strip_prefix(&base) else {
        return root;
    };
    let mut parts = inside.components();
    match (parts.next(), base.file_name()) {
        (Some(first), Some(own)) if first.as_os_str() == own && !base.join(own).exists() => {
            let rest = parts.as_path();
            let moved = if rest.as_os_str().is_empty() {
                base
            } else {
                base.join(rest)
            };
            if moved.is_dir() {
                moved
            } else {
                root
            }
        }
        _ => root,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_map_tool_renders_a_folder_anywhere() {
        let dir = std::env::temp_dir().join(format!("grokhub-repomap-tool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn alpha_entry() -> i32 { 42 }\n",
        )
        .unwrap();

        let ok = run(&dir, &json!({"query": "alpha_entry", "token_budget": 512}));
        assert!(!ok.failed, "{}", ok.text);
        assert!(ok.text.contains("alpha_entry"), "{}", ok.text);

        let src = run(
            &dir,
            &json!({"path": dir.join("src"), "query": "alpha_entry"}),
        );
        assert!(!src.failed, "{}", src.text);
        assert!(src.text.contains("alpha_entry"), "{}", src.text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repo_map_blurb_and_schema_list_unsupported_languages() {
        let def = super::super::defs::find_def(NAME).expect("repo_map def");
        assert!(
            def.blurb.to_ascii_lowercase().contains("not ")
                || def.blurb.to_ascii_lowercase().contains("unsupported"),
            "repo_map blurb must list unsupported languages: {}",
            def.blurb
        );
        let s = schema();
        let desc = s["description"].as_str().unwrap_or("");
        assert!(
            desc.to_ascii_lowercase().contains("unsupported"),
            "repo_map schema description must list unsupported languages: {desc}"
        );
    }
}

#[cfg(test)]
#[path = "repo_map_rank_tests.rs"]
mod rank_tests;
