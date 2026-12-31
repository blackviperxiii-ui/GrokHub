//! `multi_edit`: several exact replacements in one file, made in order and
//! written once. When one doesn't fit, the file stays as it was.
//!
//! An on-device chat reads files with line labels, and an edit may name its
//! lines by them (`12:ab`, `12:ab-15:cd`). Labels name the lines of the file
//! as it was read, so every labeled edit is placed in that text before any
//! is made, and they are made from the bottom up: one read serves several
//! hunks, whatever each does to the line count. Edits by text follow, in
//! order.

use std::path::Path;

use serde_json::{json, Value};

use super::file_ops::{self, Change, MULTI_EDIT};
use super::lock::with_file_lock;
use super::patch::{carry, Site};
use super::search_replace::{
    changed_lines, file_lines, load, place_labeled, replace, replace_anchored, replace_at, utf8,
    Missed, Placed, Replaced, Swap,
};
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
    let _labels = crate::local_harness::hashline::Labels::for_session(session);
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
    let labels = crate::local_harness::hashline::active();
    let (change, count, sites) = with_file_lock(&path, || {
        let old = load(session, &path, raw)?;
        let mut made = Made {
            text: utf8(old.clone())?,
            count: 0,
            sites: Vec::new(),
        };
        let near = |i: usize, missed: Missed| which(i, missed.fenced(workspace, &path));
        let mut placed: Vec<(usize, Placed)> = Vec::new();
        if labels {
            for (i, swap) in swaps.iter().enumerate() {
                if let Some(at) = place_labeled(&made.text, swap).map_err(|m| near(i, m))? {
                    placed.push((i, at));
                }
            }
            placed.sort_by_key(|(_, at)| at.at);
            if let Some(pair) = placed.windows(2).find(|pair| pair[1].1.at < pair[0].1.end) {
                let (earlier, later) = (pair[0].0.min(pair[1].0), pair[0].0.max(pair[1].0));
                return Err(which(
                    later,
                    Missed::from(format!(
                        "it names lines edit {} also names. Give each line to one edit.",
                        earlier + 1
                    )),
                ));
            }
            // From the bottom up, so no edit moves the lines of another.
            for (i, at) in placed.iter().rev() {
                made.take(replace_at(&made.text, &at.swap, Some(at.at)).map_err(|m| near(*i, m))?);
            }
        }
        for (i, swap) in swaps.iter().enumerate() {
            if placed.iter().any(|(by_label, _)| *by_label == i) {
                continue;
            }
            let done = if labels {
                replace_anchored(&made.text, swap)
            } else {
                replace(&made.text, swap)
            };
            made.take(done.map_err(|m| near(i, m))?);
        }
        let change = [Change::Write {
            path: path.clone(),
            old: Some(old),
            new: made.text.into_bytes(),
        }];
        file_ops::commit(workspace, session, &change)?;
        Ok::<_, Missed>((change, made.count, made.sites))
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

/// The file's text with the edits made so far.
struct Made {
    text: String,
    count: usize,
    /// Where every replacement so far sits in `text`.
    sites: Vec<Site>,
}

impl Made {
    fn take(&mut self, done: Replaced) {
        for site in &mut self.sites {
            let last = site.new.end.saturating_sub(1);
            site.new =
                carry(site.new.start, &done.sites)..carry(last, &done.sites).saturating_add(1);
        }
        self.sites.extend(done.sites);
        self.text = done.text;
        self.count += done.count;
    }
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

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use crate::local_harness::hashline::{label, tag};
    use crate::local_harness::window::Window;
    use crate::local_harness::{with_session, Tier};
    use crate::tools::{dispatch, ToolCtx, ToolOutput};

    const FILE: &str = "use std::fmt;\n\
                        \n\
                        fn one() -> u8 {\n\
                        \x20   1\n\
                        }\n\
                        \n\
                        fn two() -> u8 {\n\
                        \x20   2\n\
                        }\n";

    /// A workspace holding `a.rs`, and a chat on a `tier` device there.
    fn desk(id: &str, tier: Tier) -> std::path::PathBuf {
        let ws = crate::harness::test_dir(id);
        std::fs::write(ws.join("a.rs"), FILE).unwrap();
        with_session(id, |s| s.window = Some(Window::new(tier, 32_768, 0)));
        ws
    }

    fn call(ws: &std::path::Path, id: &str, tool: &str, args: Value) -> ToolOutput {
        let ctx = ToolCtx {
            workspace: ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(id),
            live: None,
        };
        dispatch(&ctx, tool, &args.to_string())
    }

    /// `from:hh-to:hh` for lines `from..=to` (counted from 1) of `text`.
    fn range(text: &str, from: usize, to: usize) -> String {
        let lines: Vec<&str> = text.lines().collect();
        format!(
            "{}-{}",
            label(from, lines[from - 1]),
            label(to, lines[to - 1])
        )
    }

    #[test]
    fn three_line_anchored_hunks_apply_in_one_call_on_the_largest_tier() {
        let id = "multi-edit-labels-t3";
        let ws = desk(id, Tier::T3);
        // The largest tier reads with labels too.
        let read = call(&ws, id, "read_file", json!({"target_file": "a.rs"}));
        assert_eq!(
            read.text,
            "1:sj|use std::fmt;\n2:qk|\n3:bs|fn one() -> u8 {\n4:sn|    1\n5:me|}\n\
             6:qk|\n7:aj|fn two() -> u8 {\n8:nc|    2\n9:me|}\n"
        );
        assert_eq!(range(FILE, 3, 5), "3:bs-5:me");
        // Three hunks named by the labels of that one read, given out of
        // order: the first drops a line, the second adds two, the third
        // keeps its count.
        let done = call(
            &ws,
            id,
            "multi_edit",
            json!({"file_path": "a.rs", "edits": [
                {"old_string": "7:aj-9:me", "new_string": "fn two() -> u8 {\n    let n = 2;\n    debug(n);\n    n\n}"},
                {"old_string": "1:sj-2:qk", "new_string": "use std::fmt::Debug;"},
                {"old_string": "3:bs-5:me", "new_string": "fn one() -> u16 {\n    11\n}"},
            ]}),
        );
        assert!(!done.failed, "{}", done.text);
        assert_eq!(
            std::fs::read_to_string(ws.join("a.rs")).unwrap(),
            "use std::fmt::Debug;\n\
             fn one() -> u16 {\n\
             \x20   11\n\
             }\n\
             \n\
             fn two() -> u8 {\n\
             \x20   let n = 2;\n\
             \x20   debug(n);\n\
             \x20   n\n\
             }\n"
        );
        // The reply shows the changed lines under their new labels.
        assert_eq!(
            done.text.lines().next(),
            Some("made 3 edits (3 replacements) in a.rs")
        );
        assert!(
            done.text.contains(&format!(
                "1:{}|use std::fmt::Debug;",
                tag("use std::fmt::Debug;")
            )),
            "{}",
            done.text
        );
        assert!(
            done.text
                .contains(&format!("8:{}|    debug(n);", tag("    debug(n);"))),
            "{}",
            done.text
        );
    }

    #[test]
    fn one_stale_anchor_rolls_the_whole_call_back() {
        let id = "multi-edit-labels-stale";
        let ws = desk(id, Tier::T3);
        call(&ws, id, "read_file", json!({"target_file": "a.rs"}));
        // Line 8 is `    2` (8:nc); `8:ab` is the label of other text there.
        assert_eq!(label(8, "    2"), "8:nc");
        for stale in ["7:aj-8:ab", "8:ab-9:me", "9:me-12:me"] {
            let out = call(
                &ws,
                id,
                "multi_edit",
                json!({"file_path": "a.rs", "edits": [
                    {"old_string": "1:sj-2:qk", "new_string": "use std::fmt::Debug;"},
                    {"old_string": "3:bs-5:me", "new_string": "fn one() -> u16 {\n    11\n}"},
                    {"old_string": stale, "new_string": "fn two() {}"},
                ]}),
            );
            assert!(out.failed, "{stale}: {}", out.text);
            assert!(
                out.text.contains("edit 3 of 3, so nothing was changed"),
                "{stale}: {}",
                out.text
            );
            assert_eq!(
                std::fs::read_to_string(ws.join("a.rs")).unwrap(),
                FILE,
                "{stale}"
            );
        }
    }

    #[test]
    fn two_hunks_may_not_name_the_same_line() {
        let id = "multi-edit-labels-overlap";
        let ws = desk(id, Tier::T3);
        call(&ws, id, "read_file", json!({"target_file": "a.rs"}));
        let out = call(
            &ws,
            id,
            "multi_edit",
            json!({"file_path": "a.rs", "edits": [
                {"old_string": "3:bs-5:me", "new_string": "fn one() {}"},
                {"old_string": "7:aj-9:me", "new_string": "fn two() {}"},
                {"old_string": "5:me-6:qk", "new_string": "}"},
            ]}),
        );
        assert!(out.failed, "{}", out.text);
        assert!(
            out.text.contains(
                "edit 3 of 3, so nothing was changed: it names lines edit 1 also names. \
                 Give each line to one edit."
            ),
            "{}",
            out.text
        );
        assert_eq!(std::fs::read_to_string(ws.join("a.rs")).unwrap(), FILE);
    }

    #[test]
    fn labeled_hunks_and_a_text_edit_share_one_call() {
        let id = "multi-edit-labels-mixed";
        let ws = desk(id, Tier::T0);
        call(&ws, id, "read_file", json!({"target_file": "a.rs"}));
        // The text edit comes first in the list and still finds its text:
        // the labeled hunks are placed in the file as read, then it runs.
        let done = call(
            &ws,
            id,
            "multi_edit",
            json!({"file_path": "a.rs", "edits": [
                {"old_string": "fn two() -> u8 {", "new_string": "fn two() -> u32 {"},
                {"old_string": "4:sn", "new_string": "    100"},
                {"old_string": "1:sj-2:qk", "new_string": ""},
            ]}),
        );
        assert!(!done.failed, "{}", done.text);
        assert_eq!(
            std::fs::read_to_string(ws.join("a.rs")).unwrap(),
            "fn one() -> u8 {\n\x20   100\n}\n\nfn two() -> u32 {\n\x20   2\n}\n"
        );
    }

    #[test]
    fn a_chat_that_is_not_on_device_edits_by_text_only() {
        let id = "multi-edit-labels-off";
        let ws = crate::harness::test_dir(id);
        std::fs::write(ws.join("a.rs"), FILE).unwrap();
        // No device window: `3:bs-5:me` is plain text the file does not hold.
        let out = call(
            &ws,
            id,
            "multi_edit",
            json!({"file_path": "a.rs", "edits": [
                {"old_string": "3:bs-5:me", "new_string": "fn one() {}"},
            ]}),
        );
        assert!(out.failed, "{}", out.text);
        assert!(out.text.contains("not found"), "{}", out.text);
        assert_eq!(std::fs::read_to_string(ws.join("a.rs")).unwrap(), FILE);
    }
}
