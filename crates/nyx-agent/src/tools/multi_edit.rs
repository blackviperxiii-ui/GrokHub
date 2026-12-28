//! `multi_edit`: several exact replacements in one file, made in order and
//! written once. When one doesn't fit, the file stays as it was.

use std::path::Path;

use serde_json::{json, Value};

use super::file_ops::{self, Change, MULTI_EDIT};
use super::lock::with_file_lock;
use super::patch::{carry, Site};
use super::search_replace::{changed_lines, file_lines, load, replace, utf8, Missed, Swap};
use super::ToolOutput;

pub(super) fn schema() -> Value {
    json!({
        "type": "function",
        "name": MULTI_EDIT,
        "description": "Make several exact string replacements in one file, in order, each on the text the one before it left. All of them apply or none does. Each old_string follows the rules of search_replace.",
        "parameters": {
            "type": "object",
            "properties": {
                "file_path": {"type": "string"},
                "edits": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_string": {"type": "string"},
                            "new_string": {"type": "string"},
                            "replace_all": {"type": "boolean", "description": "Replace every match. Default false."}
                        },
                        "required": ["old_string", "new_string"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["file_path", "edits"],
            "additionalProperties": false
        }
    })
}

pub(super) fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    let Some(raw) = file_ops::changed_paths(MULTI_EDIT, args).pop() else {
        return ToolOutput::err("file_path is required");
    };
    let edits = args.get("edits").and_then(Value::as_array);
    let Some(edits) = edits.filter(|edits| !edits.is_empty()) else {
        return ToolOutput::err("edits must list at least one replacement");
    };
    match edit(workspace, session, &raw, edits) {
        Ok(text) => ToolOutput::ok(text),
        Err(missed) => missed.into_output(),
    }
}

fn edit(
    workspace: &Path,
    session: Option<&str>,
    raw: &str,
    edits: &[Value],
) -> Result<String, Missed> {
    let which = |i: usize, missed: Missed| {
        missed.because(&format!(
            "edit {} of {}, so nothing was changed: ",
            i + 1,
            edits.len()
        ))
    };
    let mut swaps = Vec::with_capacity(edits.len());
    for (i, edit) in edits.iter().enumerate() {
        swaps.push(swap(edit).map_err(|missed| which(i, missed))?);
    }
    let path = file_ops::target(workspace, raw)?;
    let mut redacted = false;
    for (i, swap) in swaps.iter_mut().enumerate() {
        redacted |= swap.redact(&path).map_err(|missed| which(i, missed))?;
    }
    let (change, count, sites) = with_file_lock(&path, || {
        let old = load(session, &path, raw)?;
        let mut text = utf8(old.clone())?;
        let mut count = 0;
        // Where every replacement so far sits in `text`.
        let mut sites: Vec<Site> = Vec::new();
        for (i, swap) in swaps.iter().enumerate() {
            let done =
                replace(&text, swap).map_err(|missed| which(i, missed.fenced(workspace, &path)))?;
            for site in &mut sites {
                let last = site.new.end.saturating_sub(1);
                site.new =
                    carry(site.new.start, &done.sites)..carry(last, &done.sites).saturating_add(1);
            }
            sites.extend(done.sites);
            text = done.text;
            count += done.count;
        }
        let change = [Change::Write {
            path: path.clone(),
            old: Some(old),
            new: text.into_bytes(),
        }];
        file_ops::commit(workspace, session, &change)?;
        Ok::<_, Missed>((change, count, sites))
    })?;
    file_ops::after_commit(workspace, &change);
    let note = if redacted { " (secrets redacted)" } else { "" };
    let mut out = format!(
        "made {} edits ({count} replacements) in {raw}{note}",
        edits.len()
    );
    let [Change::Write { new, .. }] = &change else {
        return Ok(out);
    };
    let shown = shown_lines(&String::from_utf8_lossy(new), sites);
    if !shown.is_empty() {
        out.push('\n');
        out.push_str(&file_lines(workspace, &path, &shown));
    }
    Ok(out)
}

fn shown_lines(text: &str, mut sites: Vec<Site>) -> String {
    sites.sort_by_key(|site| site.new.start);
    changed_lines(text, &sites)
}

fn swap(edit: &Value) -> Result<Swap, Missed> {
    let text = |key: &str| {
        edit.get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| Missed::from(format!("{key} is required")))
    };
    let all = edit
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Swap::new(text("old_string")?, text("new_string")?, all)
}
