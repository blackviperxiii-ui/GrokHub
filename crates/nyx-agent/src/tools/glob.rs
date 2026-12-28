use std::path::Path;

use serde_json::{json, Value};

use super::{reach, str_field, ToolOutput};

const MAX_PATHS: usize = 500;

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": "glob",
        "description": "List workspace files matching a glob. Paths are relative and sorted. Gitignored files are skipped.",
        "parameters": {
            "type": "object",
            "properties": {
                "pattern": {"type": "string"},
                "path": {"type": "string"}
            },
            "required": ["pattern"],
            "additionalProperties": false
        }
    })
}

pub fn run(workspace: &Path, args: &Value) -> ToolOutput {
    let pattern = str_field(args, "pattern");
    if pattern.is_empty() {
        return ToolOutput::err("pattern is required");
    }
    let matcher = match globset::GlobBuilder::new(&pattern)
        .literal_separator(false)
        .build()
    {
        Ok(g) => g.compile_matcher(),
        Err(e) => return ToolOutput::err(e.to_string()),
    };
    let root = match reach(workspace, &str_field(args, "path")) {
        Ok(p) => p,
        Err(e) => return ToolOutput::err(e),
    };
    let workspace_c = match workspace.canonicalize() {
        Ok(p) => p,
        Err(e) => return ToolOutput::err(e.to_string()),
    };
    let mut paths = Vec::new();
    let filter_workspace = workspace_c.clone();
    let filter_root = root.clone();
    let in_git = move |path: &Path| {
        let rel = match path.strip_prefix(&filter_workspace) {
            Ok(rel) => rel,
            Err(_) => {
                if filter_root.file_name().is_some_and(|name| name == ".git") {
                    return true;
                }
                path.strip_prefix(&filter_root).unwrap_or(path)
            }
        };
        rel.components()
            .any(|component| component.as_os_str() == ".git")
    };
    let walker = ignore::WalkBuilder::new(&root)
        .standard_filters(false)
        .follow_links(false)
        .git_ignore(true)
        .git_exclude(true)
        .require_git(false)
        .hidden(false)
        .filter_entry(move |entry| !in_git(entry.path()))
        .build();
    for ent in walker.flatten() {
        if !ent.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = ent.path();
        let rel = path.strip_prefix(&workspace_c).unwrap_or(path);
        if matcher.is_match(rel) {
            paths.push(rel.display().to_string().replace('\\', "/"));
        }
    }
    paths.sort();
    let total = paths.len();
    paths.truncate(MAX_PATHS);
    if paths.is_empty() {
        ToolOutput::ok("(no matches)")
    } else {
        let mut out = paths.join("\n");
        if total > MAX_PATHS {
            out.push_str(&format!(
                "\n(truncated: showing the first {MAX_PATHS} of {total} matching files; narrow the pattern or path)"
            ));
        }
        ToolOutput::ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_glob_excludes_git_and_sorts_before_truncating() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path();
        std::fs::create_dir_all(ws.join(".git/objects")).unwrap();
        std::fs::create_dir_all(ws.join("sub")).unwrap();
        std::fs::write(ws.join(".git/objects/a"), "git").unwrap();
        std::fs::write(ws.join("sub/.git"), "gitdir: elsewhere").unwrap();
        std::fs::write(ws.join(".gitignore"), "").unwrap();
        std::fs::write(ws.join("sub/a.txt"), "a").unwrap();

        let out = run(ws, &json!({"pattern":"*"}));
        assert!(!out.failed, "{}", out.text);
        assert_eq!(out.text, ".gitignore\nsub/a.txt");
        let inside = run(ws, &json!({"pattern":"*", "path":".git"}));
        assert_eq!(inside.text, "(no matches)");

        let many = ws.join("many");
        std::fs::create_dir_all(many.join("z")).unwrap();
        std::fs::create_dir_all(many.join("a")).unwrap();
        for i in (0..250).rev() {
            std::fs::write(many.join(format!("z/{i:03}.txt")), "").unwrap();
            std::fs::write(many.join(format!("a/{i:03}.txt")), "").unwrap();
        }
        let exact = run(ws, &json!({"pattern":"*", "path":"many"}));
        assert_eq!(exact.text.lines().count(), 500);
        assert!(!exact.text.contains("truncated"), "{}", exact.text);

        std::fs::write(many.join("a/000-first.txt"), "").unwrap();
        let out = run(ws, &json!({"pattern":"*", "path":"many"}));
        let mut expected = vec!["many/a/000-first.txt".to_string()];
        for folder in ["a", "z"] {
            for i in 0..250 {
                expected.push(format!("many/{folder}/{i:03}.txt"));
            }
        }
        expected.truncate(500);
        let lines: Vec<&str> = out.text.lines().collect();
        assert_eq!(lines.len(), 501);
        assert_eq!(&lines[..500], expected.as_slice());
        assert_eq!(
            lines[500],
            "(truncated: showing the first 500 of 501 matching files; narrow the pattern or path)"
        );
    }
}
