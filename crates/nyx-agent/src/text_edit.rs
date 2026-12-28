//! Text edit-format fallback (`SEARCH/REPLACE` and whole-file blocks) for
//! models routed with `tool_adapter = "text"`.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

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
        || trimmed.starts_with('#')
    {
        return None;
    }
    let stripped = trimmed
        .strip_prefix("FILE:")
        .or_else(|| trimmed.strip_prefix("File:"))
        .map(str::trim)
        .unwrap_or(trimmed);
    if stripped.is_empty()
        || stripped.ends_with(':')
        || stripped.ends_with('.')
        || stripped.ends_with('?')
        || stripped.ends_with('!')
        || stripped.contains('\0')
    {
        return None;
    }
    // Reject obvious prose sentences (e.g. "Here is the fix for foo:") while
    // still allowing paths that contain spaces when they have a path separator
    // or file extension and no sentence punctuation.
    let words: Vec<&str> = stripped.split_whitespace().collect();
    if words.len() > 1 {
        let has_path_shape = stripped.contains('/')
            || stripped.contains('\\')
            || stripped.rsplit_once('.').is_some_and(|(_, ext)| {
                !ext.is_empty() && ext.len() <= 16 && ext.chars().all(|c| c.is_ascii_alphanumeric())
            });
        if !has_path_shape || words.len() > 6 {
            return None;
        }
    }
    Some(stripped.to_string())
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
        // Markers must appear on their own unindented lines; a nested
        // `<<<<<<< SEARCH` before `>>>>>>> REPLACE` aborts the malformed block
        // and lets parsing resume at the inner marker.
        if lines[i].trim_end() == "<<<<<<< SEARCH" {
            let mut path = None;
            let mut k = i;
            let mut skipped_blank = 0usize;
            while k > 0 {
                k -= 1;
                let prev = lines[k].trim();
                if prev.is_empty() {
                    skipped_blank += 1;
                    if skipped_blank > 1 {
                        break;
                    }
                    continue;
                }
                if prev.starts_with("```") {
                    continue;
                }
                path = clean_file_path(prev);
                break;
            }

            let mut sep = None;
            let mut end = None;
            let mut malformed_at = None;
            let mut j = i + 1;
            while j < lines.len() {
                let marker = lines[j].trim_end();
                if marker == "<<<<<<< SEARCH" {
                    malformed_at = Some(j);
                    break;
                }
                if sep.is_none() && marker == "=======" {
                    sep = Some(j);
                } else if sep.is_some() && marker == ">>>>>>> REPLACE" {
                    end = Some(j);
                    break;
                } else if sep.is_none() && marker == ">>>>>>> REPLACE" {
                    // Closing marker without separator: malformed block.
                    malformed_at = Some(j + 1);
                    break;
                }
                j += 1;
            }

            if let Some(restart) = malformed_at {
                i = restart;
                continue;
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

/// Preserve the existing file's trailing-newline convention for `WholeFile`
/// text edits: if the target file already exists without a trailing newline,
/// drop the synthetic `\n` appended by `parse_text_edits`.
pub fn preserve_trailing_newline(existing: Option<&str>, content: &str) -> String {
    match existing {
        Some(orig) if !orig.is_empty() && !orig.ends_with('\n') => {
            content.strip_suffix('\n').unwrap_or(content).to_string()
        }
        _ => content.to_string(),
    }
}

fn resolve_target_paths(workspace: &Path, edits: &[TextEditOp]) -> Result<Vec<PathBuf>, String> {
    let mut set = BTreeSet::new();
    for op in edits {
        let raw = match op {
            TextEditOp::SearchReplace { file_path, .. }
            | TextEditOp::WholeFile { file_path, .. } => file_path.as_str(),
        };
        set.insert(crate::tools::reach(workspace, raw)?);
    }
    Ok(set.into_iter().collect())
}

fn validate_in_memory(
    workspace: &Path,
    edits: &[TextEditOp],
) -> Result<HashMap<PathBuf, (Option<String>, String)>, String> {
    let mut files: HashMap<PathBuf, (Option<String>, String)> = HashMap::new();
    for op in edits {
        match op {
            TextEditOp::SearchReplace {
                file_path,
                search,
                replace,
            } => {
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
                let entry = match files.entry(path.clone()) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        let raw = fs::read_to_string(&path).map_err(|err| {
                            format!(
                                "Text edit rejected for `{file_path}`: failed to read file ({err}). Re-check the path and retry."
                            )
                        })?;
                        v.insert((Some(raw.clone()), raw))
                    }
                };
                let raw = &entry.1;
                let needle = search.replace("\r\n", "\n");
                let (bom, body, needle, anchored) = match raw.strip_prefix('\u{feff}') {
                    Some(body) if needle != "\u{feff}" => match needle.strip_prefix('\u{feff}') {
                        Some(rest) => (
                            "\u{feff}",
                            body.replace("\r\n", "\n"),
                            rest.to_string(),
                            true,
                        ),
                        None => ("\u{feff}", body.replace("\r\n", "\n"), needle, false),
                    },
                    _ => ("", raw.replace("\r\n", "\n"), needle, false),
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
                let has_crlf = raw.contains("\r\n");
                let repl = replace.replace("\r\n", "\n");
                let repl = if anchored {
                    repl.strip_prefix('\u{feff}').unwrap_or(&repl)
                } else {
                    repl.as_str()
                };
                let updated_body = if anchored {
                    format!("{repl}{}", &body[needle.len()..])
                } else {
                    body.replacen(&needle, repl, 1)
                };
                let restored = if has_crlf {
                    updated_body.replace('\n', "\r\n")
                } else {
                    updated_body
                };
                entry.1 = format!("{bom}{restored}");
            }
            TextEditOp::WholeFile { file_path, content } => {
                let path = crate::tools::reach(workspace, file_path)?;
                let entry = match files.entry(path.clone()) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        let existing = fs::read_to_string(&path).ok();
                        let cur = existing.clone().unwrap_or_default();
                        v.insert((existing, cur))
                    }
                };
                let preserved = preserve_trailing_newline(entry.0.as_deref(), content);
                entry.1 = preserved;
            }
        }
    }
    Ok(files)
}

/// Validate every `SEARCH/REPLACE` block matches the target file verbatim once
/// (never fuzzy) under the target files' locks so concurrent edits cannot race.
/// Returns a clear retry message for the model on mismatch.
pub fn validate_exact_searches(workspace: &Path, edits: &[TextEditOp]) -> Result<(), String> {
    let paths = resolve_target_paths(workspace, edits)?;
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    crate::tools::lock::with_file_locks(refs, || validate_in_memory(workspace, edits).map(|_| ()))
}

/// Validate and apply every text edit atomically under a single sorted file-lock
/// acquisition (eliminating the validate-then-apply TOCTOU race), preserving
/// trailing-newline conventions, BOM/CRLF, checkpoints, `seen`, and `mark_dirty`.
pub fn validate_and_apply(
    workspace: &Path,
    session: Option<&str>,
    edits: &[TextEditOp],
) -> Result<Vec<PathBuf>, String> {
    if edits.is_empty() {
        return Ok(Vec::new());
    }
    let paths = resolve_target_paths(workspace, edits)?;
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let applied = crate::tools::lock::with_file_locks(refs, || {
        let planned = validate_in_memory(workspace, edits)?;
        let config_dir = crate::perm::config_dir();
        let mut written = Vec::with_capacity(planned.len());
        for (path, (existing, new_text)) in planned {
            if let Some(why) = crate::tools::person_only_file(&config_dir, &path) {
                return Err(why);
            }
            if crate::tools::seen::changed_on_disk(session, &path) {
                return Err(crate::tools::seen::refusal(&path.display().to_string()));
            }
            let redacted = crate::memory::redact_model_text(&path, &new_text);
            let final_text = if let Some(orig) = existing.as_deref() {
                if orig.starts_with('\u{feff}') && !redacted.starts_with('\u{feff}') {
                    format!("\u{feff}{redacted}")
                } else {
                    redacted
                }
            } else {
                redacted
            };
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|e| format!("create parent: {e}"))?;
                }
            }
            crate::checkpoint::before_write(&path)?;
            crate::atomic_write::atomic_write(&path, final_text.as_bytes())
                .map_err(|e| format!("could not write {}: {e}", path.display()))?;
            crate::tools::seen::note(session, &path, final_text.as_bytes());
            written.push(path);
        }
        crate::code_graph::mark_dirty(workspace, &written);
        Ok::<Vec<PathBuf>, String>(written)
    })?;
    for path in &applied {
        crate::memory::after_model_write(workspace, path);
    }
    Ok(applied)
}

/// Convert validated text edits into standard tool calls (`search_replace` / `write`)
/// so checkpoints, `edit_verify`, and permission gates apply unchanged.
pub fn to_function_calls(edits: &[TextEditOp]) -> Vec<FunctionCall> {
    to_function_calls_in(None, edits)
}

/// Like [`to_function_calls`], preserving each existing file's trailing-newline
/// convention for `WholeFile` blocks when `workspace` is provided.
pub fn to_function_calls_in(workspace: Option<&Path>, edits: &[TextEditOp]) -> Vec<FunctionCall> {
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
                TextEditOp::WholeFile { file_path, content } => {
                    let existing = workspace
                        .and_then(|ws| crate::tools::reach(ws, file_path).ok())
                        .and_then(|p| fs::read_to_string(p).ok());
                    let content = preserve_trailing_newline(existing.as_deref(), content);
                    FunctionCall {
                        call_id,
                        name: "write".into(),
                        arguments: json!({
                            "path": file_path,
                            "content": content,
                        })
                        .to_string(),
                    }
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
        validate_and_apply(ws, None, &edits).map(|_| ())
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

    #[test]
    fn whole_file_edit_preserves_missing_trailing_newline() {
        let ws = temp_ws("no-trailing-nl");
        fs::write(ws.join("notes.txt"), "old content").unwrap();

        let reply = "<<<FILE notes.txt>>>\nnew line 1\nnew line 2\n<<<END_FILE>>>\n";
        let edits = parse_text_edits(reply);
        let calls = to_function_calls_in(Some(&ws), &edits);
        let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
        assert_eq!(args["content"], "new line 1\nnew line 2");

        apply_all(&ws, reply).expect("whole-file block should apply");
        assert_eq!(
            fs::read_to_string(ws.join("notes.txt")).unwrap(),
            "new line 1\nnew line 2"
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn stricter_parser_rejects_prose_headers_and_nested_unclosed_blocks() {
        let prose_header =
            "Here is the update:\n<<<<<<< SEARCH\nold\n=======\nnew\n>>>>>>> REPLACE\n";
        assert!(parse_text_edits(prose_header).is_empty());

        let nested = "a.rs\n\
             <<<<<<< SEARCH\n\
             unclosed\n\
             b.rs\n\
             <<<<<<< SEARCH\n\
             real_old\n\
             =======\n\
             real_new\n\
             >>>>>>> REPLACE\n";
        let ops = parse_text_edits(nested);
        assert_eq!(
            ops,
            vec![TextEditOp::SearchReplace {
                file_path: "b.rs".into(),
                search: "real_old".into(),
                replace: "real_new".into(),
            }]
        );
    }

    #[test]
    fn validate_and_apply_handles_chained_edits_to_same_file_under_one_lock() {
        let ws = temp_ws("chained-lock");
        fs::write(ws.join("lib.rs"), "let a = 1;\nlet b = 2;\n").unwrap();
        let reply = "lib.rs\n\
             <<<<<<< SEARCH\n\
             let a = 1;\n\
             =======\n\
             let a = 10;\n\
             >>>>>>> REPLACE\n\
             lib.rs\n\
             <<<<<<< SEARCH\n\
             let a = 10;\n\
             let b = 2;\n\
             =======\n\
             let a = 10;\n\
             let b = 20;\n\
             >>>>>>> REPLACE\n";
        apply_all(&ws, reply).expect("chained edits should validate and apply under one lock");
        assert_eq!(
            fs::read_to_string(ws.join("lib.rs")).unwrap(),
            "let a = 10;\nlet b = 20;\n"
        );
        let _ = fs::remove_dir_all(&ws);
    }
}
