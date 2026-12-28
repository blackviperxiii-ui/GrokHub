//! Text edit-format fallback (`SEARCH/REPLACE` and whole-file blocks) for
//! models routed with `tool_adapter = "text"`.

use std::fs;
use std::path::Path;

use serde_json::json;

use crate::client::FunctionCall;

/// A single edit extracted from a model's text reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextEditOp {
    SearchReplace {
        file_path: String,
        search: String,
        replace: String,
    },
    WholeFile {
        file_path: String,
        content: String,
    },
}

fn clean_file_path(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches('`')
        .trim_matches('"')
        .trim_matches('\'');
    if trimmed.is_empty()
        || trimmed.starts_with("```")
        || trimmed.starts_with("<<<")
        || trimmed.starts_with("===")
        || trimmed.starts_with(">>>")
    {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("FILE:")
        .or_else(|| trimmed.strip_prefix("File:"))
        .map(str::trim)
        .unwrap_or(trimmed);
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// Extract `SEARCH/REPLACE` and whole-file blocks from a text-adapter reply.
pub fn parse_text_edits(text: &str) -> Vec<TextEditOp> {
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut ops = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();

        // Format 1: Aider-style SEARCH/REPLACE block:
        //   path/to/file.ext
        //   <<<<<<< SEARCH
        //   ...
        //   =======
        //   ...
        //   >>>>>>> REPLACE
        if trimmed == "<<<<<<< SEARCH" {
            let mut path = None;
            let mut k = i;
            while k > 0 {
                k -= 1;
                let prev = lines[k].trim();
                if prev.is_empty() || prev.starts_with("```") {
                    continue;
                }
                path = clean_file_path(prev);
                break;
            }

            let mut sep = None;
            let mut end = None;
            let mut j = i + 1;
            while j < lines.len() {
                let marker = lines[j].trim();
                if sep.is_none() && marker == "=======" {
                    sep = Some(j);
                } else if sep.is_some() && marker == ">>>>>>> REPLACE" {
                    end = Some(j);
                    break;
                }
                j += 1;
            }

            if let (Some(file_path), Some(sep_idx), Some(end_idx)) = (path, sep, end) {
                let search = lines[i + 1..sep_idx].join("\n");
                let replace = lines[sep_idx + 1..end_idx].join("\n");
                ops.push(TextEditOp::SearchReplace {
                    file_path,
                    search,
                    replace,
                });
                i = end_idx + 1;
                continue;
            }
        }

        // Format 2a: Whole-file block wrapped in <<<FILE path>>> ... <<<END_FILE>>>
        if let Some(rest) = trimmed.strip_prefix("<<<FILE ") {
            if let Some(raw_path) = rest.strip_suffix(">>>") {
                if let Some(file_path) = clean_file_path(raw_path) {
                    let mut end = None;
                    let mut j = i + 1;
                    while j < lines.len() {
                        if lines[j].trim() == "<<<END_FILE>>>" {
                            end = Some(j);
                            break;
                        }
                        j += 1;
                    }
                    if let Some(end_idx) = end {
                        let mut body_lines = &lines[i + 1..end_idx];
                        if body_lines.len() >= 2
                            && body_lines[0].trim().starts_with("```")
                            && body_lines[body_lines.len() - 1].trim() == "```"
                        {
                            body_lines = &body_lines[1..body_lines.len() - 1];
                        }
                        let mut content = body_lines.join("\n");
                        if !content.is_empty() && !content.ends_with('\n') {
                            content.push('\n');
                        }
                        ops.push(TextEditOp::WholeFile { file_path, content });
                        i = end_idx + 1;
                        continue;
                    }
                }
            }
        }

        // Format 2b: `FILE: path/to/file` or ```` ```whole:path/to/file ````
        if let Some(raw_path) = trimmed
            .strip_prefix("```whole:")
            .or_else(|| trimmed.strip_prefix("```file:"))
        {
            if let Some(file_path) = clean_file_path(raw_path) {
                let mut end = None;
                let mut j = i + 1;
                while j < lines.len() {
                    if lines[j].trim() == "```" {
                        end = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(end_idx) = end {
                    let mut content = lines[i + 1..end_idx].join("\n");
                    if !content.is_empty() && !content.ends_with('\n') {
                        content.push('\n');
                    }
                    ops.push(TextEditOp::WholeFile { file_path, content });
                    i = end_idx + 1;
                    continue;
                }
            }
        }

        i += 1;
    }

    ops
}

pub(crate) const READ_LINE_CHARS: usize = 2_000;
pub(crate) const CUT_MARKER_ERROR: &str =
    "The search text contains a read_file truncation marker, which is not part of the file. Nothing was changed.";
pub(crate) const CUT_MARKER_HINT: &str =
    "Use a shorter, exact part of the line before the marker, or match surrounding lines.";

/// Whether `needle` copied the marker read_file adds to a long line.
pub(crate) fn contains_cut_marker(needle: &str) -> bool {
    let prefix = format!("[line cut at {READ_LINE_CHARS} of ");
    needle.match_indices(&prefix).any(|(i, _)| {
        let rest = &needle[i + prefix.len()..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with(" chars]")
    })
}

/// Validate every `SEARCH/REPLACE` block matches the target file verbatim once
/// (never fuzzy). Returns a clear retry message for the model on mismatch.
pub fn validate_exact_searches(workspace: &Path, edits: &[TextEditOp]) -> Result<(), String> {
    for op in edits {
        let TextEditOp::SearchReplace {
            file_path, search, ..
        } = op
        else {
            continue;
        };
        if search.is_empty() {
            return Err(format!(
                "Text edit rejected for `{file_path}`: empty SEARCH block is not allowed; re-read `{file_path}` and provide the exact target lines."
            ));
        }
        if contains_cut_marker(search) {
            return Err(format!(
                "Text edit rejected for `{file_path}`: {CUT_MARKER_ERROR} {CUT_MARKER_HINT}"
            ));
        }
        let path = crate::tools::reach(workspace, file_path)?;
        let raw = fs::read_to_string(&path).map_err(|err| {
            format!(
                "Text edit rejected for `{file_path}`: failed to read file ({err}). Re-check the path and retry."
            )
        })?;
        let needle = search.replace("\r\n", "\n");
        let (body, needle, anchored) = match raw.strip_prefix('\u{feff}') {
            Some(body) if needle != "\u{feff}" => match needle.strip_prefix('\u{feff}') {
                Some(rest) => (body.replace("\r\n", "\n"), rest.to_string(), true),
                None => (body.replace("\r\n", "\n"), needle, false),
            },
            _ => (raw.replace("\r\n", "\n"), needle, false),
        };
        let count = if anchored {
            usize::from(body.starts_with(&needle))
        } else {
            body.matches(&needle).count()
        };
        if count == 0 {
            return Err(format!(
                "Text edit rejected for `{file_path}`: SEARCH block did not match the file verbatim (never applied fuzzily). Re-read `{file_path}` and retry with an exact SEARCH block."
            ));
        }
        if count > 1 {
            return Err(format!(
                "Text edit rejected for `{file_path}`: SEARCH block matched {count} places. Include more surrounding lines so it matches uniquely and retry."
            ));
        }
    }
    Ok(())
}

/// Convert validated text edits into standard tool calls (`search_replace` / `write`)
/// so checkpoints, `edit_verify`, and permission gates apply unchanged.
pub fn to_function_calls(edits: &[TextEditOp]) -> Vec<FunctionCall> {
    edits
        .iter()
        .enumerate()
        .map(|(idx, op)| {
            let call_id = format!("text-edit-{}", idx + 1);
            match op {
                TextEditOp::SearchReplace {
                    file_path,
                    search,
                    replace,
                } => FunctionCall {
                    call_id,
                    name: "search_replace".into(),
                    arguments: json!({
                        "file_path": file_path,
                        "old_string": search,
                        "new_string": replace,
                    })
                    .to_string(),
                },
                TextEditOp::WholeFile { file_path, content } => FunctionCall {
                    call_id,
                    name: "write".into(),
                    arguments: json!({
                        "path": file_path,
                        "content": content,
                    })
                    .to_string(),
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{dispatch, ToolCtx};

    fn temp_ws(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("grokhub-text-edit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn apply_all(ws: &Path, reply: &str) -> Result<(), String> {
        let edits = parse_text_edits(reply);
        if edits.is_empty() {
            return Err("no text edits parsed".into());
        }
        validate_exact_searches(ws, &edits)?;
        let ctx = ToolCtx {
            workspace: ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: None,
            live: None,
        };
        for call in to_function_calls(&edits) {
            let out = dispatch(&ctx, &call.name, &call.arguments);
            if out.failed {
                return Err(out.text);
            }
        }
        Ok(())
    }

    #[test]
    fn search_replace_block_parses_and_applies_via_existing_tool_path() {
        let ws = temp_ws("sr-ok");
        fs::write(ws.join("lib.rs"), "pub fn answer() -> i32 {\n    41\n}\n").unwrap();

        let reply = "lib.rs\n<<<<<<< SEARCH\n    41\n=======\n    42\n>>>>>>> REPLACE\n";
        apply_all(&ws, reply).expect("exact SEARCH/REPLACE should apply");
        assert_eq!(
            fs::read_to_string(ws.join("lib.rs")).unwrap(),
            "pub fn answer() -> i32 {\n    42\n}\n"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn non_matching_search_block_is_rejected_without_fuzzy_edit() {
        let ws = temp_ws("sr-miss");
        let original = "pub fn answer() -> i32 {\n    41\n}\n";
        fs::write(ws.join("lib.rs"), original).unwrap();

        let reply = "lib.rs\n<<<<<<< SEARCH\n    999\n=======\n    42\n>>>>>>> REPLACE\n";
        let err = apply_all(&ws, reply).expect_err("non-matching SEARCH must fail");
        assert!(
            err.contains("did not match") && err.contains("retry"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(ws.join("lib.rs")).unwrap(), original);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn whole_file_block_replaces_content() {
        let ws = temp_ws("whole");
        fs::write(ws.join("notes.txt"), "old content\n").unwrap();

        let reply = "<<<FILE notes.txt>>>\nnew line 1\nnew line 2\n<<<END_FILE>>>\n";
        apply_all(&ws, reply).expect("whole-file block should apply");
        assert_eq!(
            fs::read_to_string(ws.join("notes.txt")).unwrap(),
            "new line 1\nnew line 2\n"
        );
        let _ = fs::remove_dir_all(&ws);
    }
}
