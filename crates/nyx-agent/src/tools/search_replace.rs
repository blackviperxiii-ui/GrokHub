// Portions derived from xai-org/grok-build (Apache-2.0, © SpaceXAI), commit 2bdd1d6a; modified.

use std::borrow::Cow;
use std::path::Path;

use serde_json::{json, Value};

use super::lock::with_file_lock;
use super::patch::Site;
use super::read_file::{check_edit_size, check_edit_target, read_regular_file};
use super::{reach, str_field, ToolErrorKind, ToolOutput};

pub fn schema() -> Value {
    json!({
        "type": "function",
        "name": "search_replace",
        "description": "Replace an exact string in a workspace file. Fails when the string is missing or appears more than once, unless replace_all is set. CRLF files stay CRLF.",
        "parameters": {
            "type": "object",
            "properties": {
                "file_path": {"type": "string"},
                "old_string": {"type": "string"},
                "new_string": {"type": "string"},
                "replace_all": {"type": "boolean", "description": "Replace every match. Default false."}
            },
            "required": ["file_path", "old_string", "new_string"],
            "additionalProperties": false
        }
    })
}

/// Lines of context shown around each replacement.
const CONTEXT_LINES: usize = 3;
/// A window longer than this shows its first lines and says how many follow.
const WINDOW_LINES: usize = 30;
/// Windows shown at most; the answer says how many replacements it left out.
const MAX_WINDOWS: usize = 3;
/// Line numbers named at most when the string is found more than once.
const MAX_SITES_NAMED: usize = 10;
/// A miss looks for the closest lines only below this many comparisons.
const CLOSEST_WORK: usize = 2_000_000;

pub fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    let raw = path_arg(args);
    if raw.is_empty() {
        return ToolOutput::err("file_path is required");
    }
    let Some(old) = args.get("old_string").and_then(|v| v.as_str()) else {
        return ToolOutput::err("old_string is required");
    };
    let Some(new) = args.get("new_string").and_then(|v| v.as_str()) else {
        return ToolOutput::err("new_string is required");
    };
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let _labels = crate::local_harness::hashline::Labels::for_session(session);
    let mut swap = match Swap::new(old, new, replace_all) {
        Ok(swap) => swap,
        Err(missed) => return missed.into_output(),
    };
    let path = match reach(workspace, &raw) {
        Ok(path) => path,
        Err(err) => return ToolOutput::err(err),
    };
    if let Some(why) = super::person_only_file(&crate::perm::config_dir(), &path) {
        return ToolOutput::err(why);
    }
    let note = match swap.redact(&path) {
        Ok(true) => " (secrets redacted)",
        Ok(false) => "",
        Err(missed) => return missed.into_output(),
    };
    let replaced = with_file_lock(&path, || {
        let edited = apply(session, &path, &raw, &swap);
        if edited.is_ok() {
            crate::code_graph::mark_dirty(workspace, std::slice::from_ref(&path));
        }
        edited
    });
    match replaced {
        Ok(Replaced { text, count, sites }) => {
            crate::memory::after_model_write(workspace, &path);
            super::taint::after_write(workspace, &path, false);
            let mut out = format!("replaced {count} in {raw}{note}");
            let shown = changed_lines(&text, &sites);
            if !shown.is_empty() {
                out.push('\n');
                out.push_str(&file_lines(workspace, &path, &shown));
            }
            ToolOutput::ok(out)
        }
        Err(missed) => missed.fenced(workspace, &path).into_output(),
    }
}

/// Numbered lines of the file, fenced like `read_file` fences them when the
/// file holds stored outside text, so an edit's answer is no way around it.
pub(super) fn file_lines(workspace: &Path, path: &Path, lines: &str) -> String {
    if super::taint::is_tainted(workspace, path) {
        format!(
            "{}\n",
            super::fence::fence("search_replace:stored", lines.trim_end_matches('\n'))
        )
    } else {
        lines.to_string()
    }
}

fn path_arg(args: &Value) -> String {
    for key in ["file_path", "path", "target_file"] {
        let value = str_field(args, key);
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

/// One exact replacement, with `\n` line endings.
pub(super) struct Swap {
    old: String,
    new: String,
    all: bool,
}

impl Swap {
    pub(super) fn new(old: &str, new: &str, all: bool) -> Result<Self, Missed> {
        if old.is_empty() {
            return Err(Missed::from("old_string must not be empty".to_string()));
        }
        if crate::text_edit::contains_cut_marker(old) {
            return Err(Missed::kind(
                crate::text_edit::CUT_MARKER_ERROR,
                ToolErrorKind::BadArguments,
                crate::text_edit::CUT_MARKER_HINT,
            ));
        }
        let old = old.replace("\r\n", "\n");
        let new = new.replace("\r\n", "\n");
        if old == new {
            return Err(Missed::from(
                "Old string and new string are the same".to_string(),
            ));
        }
        Ok(Self { old, new, all })
    }

    /// Take secrets out of new text bound for a `MEMORY.md`. True when it
    /// held some. Fails if redaction leaves `new` identical to `old`.
    pub(super) fn redact(&mut self, path: &Path) -> Result<bool, Missed> {
        let redacted = crate::memory::redact_model_text(path, &self.new);
        let held = redacted != self.new;
        self.new = redacted;
        if self.old == self.new {
            return Err(Missed::from(
                "Old string and new string are the same after secrets redaction".to_string(),
            ));
        }
        Ok(held)
    }
}

/// A file's text with a [`Swap`] made.
pub(super) struct Replaced {
    pub(super) text: String,
    pub(super) count: usize,
    /// Where each replacement sits, in order.
    pub(super) sites: Vec<Site>,
}

/// Why a file tool changed nothing, and numbered lines of the file that help
/// (empty when there are none).
pub(super) struct Missed {
    pub(super) why: String,
    pub(super) near: String,
    kind: Option<(ToolErrorKind, String)>,
}

impl From<String> for Missed {
    fn from(why: String) -> Self {
        Self {
            why,
            near: String::new(),
            kind: None,
        }
    }
}

impl Missed {
    pub(super) fn kind(
        why: impl Into<String>,
        kind: ToolErrorKind,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            kind: Some((kind, hint.into())),
            ..Self::from(why.into())
        }
    }

    /// The file's own lines joined to the reason, fenced when `path` holds
    /// stored outside text.
    pub(super) fn fenced(mut self, workspace: &Path, path: &Path) -> Self {
        if !self.near.is_empty() {
            let near = std::mem::take(&mut self.near);
            self.why.push_str(&file_lines(workspace, path, &near));
        }
        self
    }

    /// The same refusal with `start` in front of its reason.
    pub(super) fn because(mut self, start: &str) -> Self {
        self.why.insert_str(0, start);
        self
    }

    pub(super) fn into_output(self) -> ToolOutput {
        match self.kind {
            Some((kind, hint)) => ToolOutput::err_kind(self.why, kind, hint),
            None => ToolOutput::err(self.why),
        }
    }
}

/// The bytes of a file about to change. Refuses a folder, a file over the
/// cap, one that is gone and one that changed since the chat saw it. Call it
/// under the file's lock.
pub(super) fn load(session: Option<&str>, path: &Path, raw: &str) -> Result<Vec<u8>, Missed> {
    if path.is_dir() {
        return Err(Missed::from("path is a directory".to_string()));
    }
    check_edit_target(path)?;
    let bytes = match read_regular_file(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(Missed::kind(
                "file not found",
                ToolErrorKind::NotFound,
                "Check the path or create the file, then edit.",
            ));
        }
        Err(err) => return Err(Missed::from(format!("could not read file: {err}"))),
    };
    if super::seen::changed(session, path, &bytes) {
        return Err(Missed::kind(
            super::seen::refusal(raw),
            ToolErrorKind::StaleOrConflict,
            "Read the file again with read_file, then edit what is there now.",
        ));
    }
    Ok(bytes)
}

pub(super) fn utf8(bytes: Vec<u8>) -> Result<String, Missed> {
    String::from_utf8(bytes).map_err(|_| Missed::from("file is not utf-8".to_string()))
}

fn apply(session: Option<&str>, path: &Path, raw: &str, swap: &Swap) -> Result<Replaced, Missed> {
    let text = utf8(load(session, path, raw)?)?;
    let replaced = if crate::local_harness::hashline::active() {
        replace_anchored(&text, swap)?
    } else {
        replace(&text, swap)?
    };
    crate::checkpoint::before_write(path)?;
    crate::atomic_write::atomic_write(path, replaced.text.as_bytes())
        .map_err(|err| format!("could not write file: {err}"))?;
    // The chat's own edit is what it knows of the file now: its next edit
    // needs no read first.
    super::seen::note(session, path, replaced.text.as_bytes());
    Ok(replaced)
}

/// A swap that names lines by their `read_file` labels, placed in `text`:
/// where those lines start and end (in the text's `\n` form, as
/// [`replace_at`] takes it) and the exact swap that replaces them.
pub(super) struct Placed {
    pub(super) at: usize,
    pub(super) end: usize,
    pub(super) swap: Swap,
}

/// Place `swap` in `text` when it names lines by label; `None` for a swap by
/// text. A label that no longer matches its line is refused.
pub(super) fn place_labeled(text: &str, swap: &Swap) -> Result<Option<Placed>, Missed> {
    if swap.all || !crate::local_harness::hashline::names_lines(&swap.old) {
        return Ok(None);
    }
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let plain = body.replace("\r\n", "\n");
    match crate::local_harness::hashline::resolve(&plain, &swap.old, &swap.new)? {
        Some(r) if r.old == r.new => Err(Missed::from(
            "Old string and new string are the same".to_string(),
        )),
        Some(r) => Ok(Some(Placed {
            at: r.at,
            end: r.at + r.old.len(),
            swap: Swap {
                old: r.old,
                new: r.new,
                all: false,
            },
        })),
        None => Ok(None),
    }
}

/// [`replace`] that also reads line labels and forgives copied labels or
/// changed spacing. A swap of every match goes by exact text.
pub(super) fn replace_anchored(text: &str, swap: &Swap) -> Result<Replaced, Missed> {
    if swap.all {
        return replace(text, swap);
    }
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let plain = body.replace("\r\n", "\n");
    match crate::local_harness::hashline::resolve(&plain, &swap.old, &swap.new)? {
        Some(r) if r.old == r.new => Err(Missed::from(
            "Old string and new string are the same".to_string(),
        )),
        Some(r) => {
            let swap = Swap {
                old: r.old,
                new: r.new,
                all: false,
            };
            replace_at(text, &swap, Some(r.at))
        }
        None => replace(text, swap),
    }
}

/// `text` with `swap` made. Its BOM and line endings stay.
pub(super) fn replace(text: &str, swap: &Swap) -> Result<Replaced, Missed> {
    replace_at(text, swap, None)
}

/// [`replace`], or with `at` the one swap at that offset of `text`'s `\n`
/// form without its BOM.
pub(super) fn replace_at(text: &str, swap: &Swap, at: Option<usize>) -> Result<Replaced, Missed> {
    // An explicit search for the BOM alone still addresses the BOM itself.
    let (bom, original) = match text.strip_prefix('\u{feff}') {
        Some(body) if swap.old != "\u{feff}" => ("\u{feff}", body),
        _ => ("", text),
    };
    let explicit_bom = !bom.is_empty() && swap.old.starts_with('\u{feff}');
    let (needle, replacement) = if explicit_bom {
        (
            &swap.old['\u{feff}'.len_utf8()..],
            swap.new.strip_prefix('\u{feff}').unwrap_or(&swap.new),
        )
    } else {
        (swap.old.as_str(), swap.new.as_str())
    };
    let has_crlf = original.contains("\r\n");
    let match_text = if has_crlf {
        Cow::Owned(original.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(original)
    };
    let positions: Vec<usize> = if let Some(at) = at {
        vec![at]
    } else if explicit_bom {
        if match_text.starts_with(needle) {
            vec![0]
        } else {
            Vec::new()
        }
    } else {
        match_text
            .match_indices(needle)
            .map(|(index, _)| index)
            .collect()
    };
    if positions.is_empty() {
        let lines: Vec<&str> = match_text.lines().collect();
        let (head, near) = closest(&lines, needle).unwrap_or_default();
        return Err(Missed {
            why: format!(
                "The string to replace was not found in the file, use the read_file tool to see the correct string.{head}"
            ),
            near,
            kind: None,
        });
    }
    if positions.len() > 1 && !swap.all {
        return Err(Missed::from(format!(
            "The string to replace was found multiple times in the file ({}). Use replace_all to replace all occurrences, or include more context to only edit one occurrence.",
            line_list(&match_text, &positions)
        )));
    }
    let used = if swap.all {
        positions.as_slice()
    } else {
        &positions[..1]
    };
    // Before the text is built: a short needle can match millions of times.
    let grown = used
        .len()
        .saturating_mul(replacement.len())
        .saturating_add(match_text.len() - used.len() * needle.len());
    check_edit_size(grown as u64)?;
    let (new_text, starts) = replace_using_positions(&match_text, used, needle, replacement);
    let (crlf, lf) = super::write::line_ending_counts(original.as_bytes());
    let mut write_text = if crlf > 0 && lf > 0 {
        Cow::Owned(replace_mixed(
            original,
            &match_text,
            used,
            needle,
            replacement,
        ))
    } else if has_crlf {
        Cow::Owned(new_text.replace("\r\n", "\n").replace('\n', "\r\n"))
    } else {
        Cow::Borrowed(new_text.as_str())
    };
    if !bom.is_empty() {
        write_text.to_mut().insert_str(0, bom);
    }
    check_edit_size(write_text.len() as u64)?;
    let (cut, put) = (newlines(needle), newlines(replacement));
    // Unless both end their last line, the line after it changes too.
    let whole = needle.ends_with('\n') && replacement.ends_with('\n');
    let open = usize::from(!whole);
    let mut sites = Vec::with_capacity(starts.len());
    let mut line = 0usize;
    let mut from = 0usize;
    for (i, start) in starts.into_iter().enumerate() {
        line += newlines(&new_text[from..start]);
        from = start;
        let old = line + i * cut - i * put;
        sites.push(Site {
            old: old..old + cut + open,
            new: line..line + put + open,
        });
    }
    Ok(Replaced {
        count: used.len(),
        text: write_text.into_owned(),
        sites,
    })
}

fn newlines(text: &str) -> usize {
    text.matches('\n').count()
}

/// "lines 1, 3": the 1-based lines that `positions` start on, at most
/// [`MAX_SITES_NAMED`] of them.
fn line_list(text: &str, positions: &[usize]) -> String {
    let mut names = Vec::new();
    let mut line = 1usize;
    let mut from = 0usize;
    for pos in positions.iter().take(MAX_SITES_NAMED) {
        line += text[from..*pos].matches('\n').count();
        from = *pos;
        names.push(line.to_string());
    }
    let more = if positions.len() > MAX_SITES_NAMED {
        ", …"
    } else {
        ""
    };
    format!("lines {}{more}", names.join(", "))
}

/// `new_text`'s lines around each replacement, numbered like `read_file`.
/// `sites` are the replacements, in order. Windows that touch merge; past [`MAX_WINDOWS`] the rest are
/// counted, and a window past [`WINDOW_LINES`] shows its start.
pub(super) fn changed_lines(new_text: &str, sites: &[Site]) -> String {
    let sparse = crate::diet::current().sparse_line_numbers;
    let new_text = new_text.strip_prefix('\u{feff}').unwrap_or(new_text);
    let lines: Vec<&str> = new_text.lines().collect();
    let Some(last_line) = lines.len().checked_sub(1) else {
        return String::new();
    };
    // (first line, last line, replacements inside) of each window.
    let mut windows: Vec<(usize, usize, usize)> = Vec::new();
    for Site { new, .. } in sites {
        let last = new.end.saturating_sub(1);
        let first = new.start.min(last_line);
        let from = first.saturating_sub(CONTEXT_LINES);
        let to = last.saturating_add(CONTEXT_LINES).min(last_line).max(first);
        match windows.last_mut() {
            Some(open) if from <= open.1 + 1 => {
                open.1 = open.1.max(to);
                open.2 += 1;
            }
            _ => windows.push((from, to, 1)),
        }
    }
    let mut parts = Vec::new();
    for &(from, to, _) in windows.iter().take(MAX_WINDOWS) {
        let len = to - from + 1;
        let shown = len.min(WINDOW_LINES);
        let mut part = super::read_file::numbered_lines(&lines, from, from + shown, sparse);
        if len > shown {
            part.push_str(&format!(
                "(… {} more lines; read_file to see them)\n",
                len - shown
            ));
        }
        parts.push(part);
    }
    let mut out = parts.join("…\n");
    let left: usize = windows.iter().skip(MAX_WINDOWS).map(|w| w.2).sum();
    match left {
        0 => {}
        1 => out.push_str("(and 1 more replacement)\n"),
        _ => out.push_str(&format!("(and {left} more replacements)\n")),
    }
    out
}

/// On a miss: the lines that best match `needle` line by line, ignoring
/// spacing at either end. The heading says whether every line, blank ones
/// too, matched; the rows are numbered. `None` when no start matches at least
/// half the needle's non-blank lines, so nothing is guessed.
pub(super) fn closest(lines: &[&str], needle: &str) -> Option<(String, String)> {
    let sparse = crate::diet::current().sparse_line_numbers;
    let wanted: Vec<&str> = needle.lines().map(str::trim).collect();
    let k = wanted.len();
    let nonblank = wanted.iter().filter(|line| !line.is_empty()).count();
    if nonblank == 0 || lines.is_empty() {
        return None;
    }
    if lines.len().saturating_mul(k) > CLOSEST_WORK {
        return Some((
            format!(
                "\n(closest-line scan skipped: file has {} lines and search has {k} lines, exceeding the scan limit)",
                lines.len()
            ),
            String::new(),
        ));
    }
    let need = nonblank.div_ceil(2).max(1);
    let mut best: Option<(usize, usize)> = None;
    for i in 0..lines.len() {
        let score = wanted
            .iter()
            .zip(&lines[i..])
            .filter(|(want, have)| !want.is_empty() && **want == have.trim())
            .count();
        if score >= need && best.is_none_or(|(_, top)| score > top) {
            best = Some((i, score));
        }
    }
    let (i, _) = best?;
    let end = (i + k).min(lines.len());
    // Spacing is the only difference only when every needle line, blank
    // ones too, matches a file line.
    let matched = wanted
        .iter()
        .zip(&lines[i..])
        .filter(|(want, have)| **want == have.trim())
        .count();
    let spacing_only = i + k <= lines.len() && matched == k;
    let (a, b) = (i + 1, end);
    let head = match (spacing_only, a == b) {
        (true, true) => format!("\nLine {a} matches it except for spacing:\n"),
        (true, false) => format!("\nLines {a}-{b} match it except for spacing:\n"),
        (false, _) => format!("\nThe closest lines, {a}-{b} ({matched} of {k} lines match):\n"),
    };
    Some((
        head,
        super::read_file::numbered_lines(lines, i, end, sparse),
    ))
}

/// Replace in a file with mixed line endings, copying every untouched byte.
/// Newlines in a replacement reuse the matched text's endings in order; any
/// additional newline takes the ending of the line being edited.
fn replace_mixed(
    original: &str,
    normalized: &str,
    positions: &[usize],
    old: &str,
    new: &str,
) -> String {
    let mut crlf = Vec::new();
    for (i, _) in original.match_indices("\r\n") {
        crlf.push(i - crlf.len());
    }
    let to_original = |p: usize| p + crlf.partition_point(|&x| x < p);
    let ending_at = |p: usize| {
        if crlf.binary_search(&p).is_ok() {
            "\r\n"
        } else {
            "\n"
        }
    };
    let newlines: Vec<usize> = if new.contains('\n') {
        normalized.match_indices('\n').map(|(i, _)| i).collect()
    } else {
        Vec::new()
    };

    let mut out = String::with_capacity(original.len() + new.len());
    let mut last = 0;
    for &pos in positions {
        let end = pos + old.len();
        let orig_start = to_original(pos);
        let orig_end = to_original(end);
        out.push_str(&original[last..orig_start]);
        if new.contains('\n') {
            let first = newlines.partition_point(|&p| p < pos);
            let after = newlines.partition_point(|&p| p < end);
            let matched = &newlines[first..after];
            let local = if let Some(&p) = matched.last() {
                ending_at(p)
            } else if let Some(&p) = newlines.get(first) {
                ending_at(p)
            } else if let Some(&p) = newlines.last() {
                ending_at(p)
            } else {
                "\n"
            };
            let mut matched = matched.iter();
            for piece in new.split_inclusive('\n') {
                if let Some(content) = piece.strip_suffix('\n') {
                    out.push_str(content);
                    out.push_str(matched.next().map_or(local, |&p| ending_at(p)));
                } else {
                    out.push_str(piece);
                }
            }
        } else {
            out.push_str(new);
        }
        last = orig_end;
    }
    out.push_str(&original[last..]);
    out
}

/// `text` with `old` at each of `positions` replaced by `new`, and where each
/// replacement starts in the result.
fn replace_using_positions(
    text: &str,
    positions: &[usize],
    old: &str,
    new: &str,
) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len().saturating_add(new.len()));
    let mut starts = Vec::with_capacity(positions.len());
    let mut last = 0usize;
    for pos in positions {
        out.push_str(&text[last..*pos]);
        starts.push(out.len());
        out.push_str(new);
        last = pos.saturating_add(old.len());
    }
    out.push_str(&text[last..]);
    (out, starts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolErrorKind;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gh-edit-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn edit(
        dir: &std::path::Path,
        file: &str,
        old: &str,
        new: &str,
        replace_all: bool,
    ) -> ToolOutput {
        let args = serde_json::json!({
            "file_path": file,
            "old_string": old,
            "new_string": new,
            "replace_all": replace_all,
        });
        run(dir, None, &args)
    }

    #[test]
    fn no_match_multiple_replace_all_and_crlf() {
        let dir = scratch("fix");
        let path = dir.join("note.txt");
        std::fs::write(&path, "one\ntwo\none\n").unwrap();

        let missing = edit(&dir, "note.txt", "gone", "x", false);
        assert!(missing.failed);
        assert!(missing.text.contains("not found"), "{}", missing.text);
        assert_eq!(std::fs::read(&path).unwrap(), b"one\ntwo\none\n");

        let many = edit(&dir, "note.txt", "one", "ONE", false);
        assert!(many.failed, "{}", many.text);
        assert!(many.text.contains("multiple"), "{}", many.text);
        assert_eq!(std::fs::read(&path).unwrap(), b"one\ntwo\none\n");

        let all = edit(&dir, "note.txt", "one", "ONE", true);
        assert!(!all.failed, "{}", all.text);
        assert_eq!(std::fs::read(&path).unwrap(), b"ONE\ntwo\nONE\n");

        let lf = dir.join("lf.txt");
        std::fs::write(&lf, b"alpha\nbeta\n").unwrap();
        let kept = edit(&dir, "lf.txt", "alpha", "ALPHA", false);
        assert!(!kept.failed, "{}", kept.text);
        assert_eq!(std::fs::read(&lf).unwrap(), b"ALPHA\nbeta\n");

        let crlf = dir.join("crlf.txt");
        std::fs::write(&crlf, b"line1\r\nline2\r\nline3\r\n").unwrap();
        let once = edit(&dir, "crlf.txt", "line2", "LINE2", false);
        assert!(!once.failed, "{}", once.text);
        assert_eq!(
            std::fs::read(&crlf).unwrap(),
            b"line1\r\nLINE2\r\nline3\r\n"
        );

        let crlf_needle = dir.join("needle.txt");
        std::fs::write(&crlf_needle, b"a\r\nb\r\n").unwrap();
        let from_cr = edit(&dir, "needle.txt", "a\r\n", "A\r\n", false);
        assert!(!from_cr.failed, "{}", from_cr.text);
        assert_eq!(std::fs::read(&crlf_needle).unwrap(), b"A\r\nb\r\n");

        let mixed = dir.join("mixed.txt");
        std::fs::write(&mixed, b"line1\r\nline2\nline3\r\nline4\n").unwrap();
        let mid = edit(&dir, "mixed.txt", "line2\nline3", "REPLACED", false);
        assert!(!mid.failed, "{}", mid.text);
        assert_eq!(
            std::fs::read(&mixed).unwrap(),
            b"line1\r\nREPLACED\r\nline4\n"
        );

        let all_crlf = dir.join("all.txt");
        std::fs::write(&all_crlf, b"x\r\nx\r\n").unwrap();
        let both = edit(&dir, "all.txt", "x", "y", true);
        assert!(!both.failed, "{}", both.text);
        assert_eq!(std::fs::read(&all_crlf).unwrap(), b"y\r\ny\r\n");

        let same = edit(&dir, "note.txt", "ONE", "ONE", false);
        assert!(same.failed);
        assert!(same.text.contains("same"), "{}", same.text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A workspace and a config folder side by side, the config pinned for
    /// this thread so a chat's tool calls write nothing in the real one.
    fn pinned(tag: &str) -> (std::path::PathBuf, crate::perm::ConfigGuard) {
        let root = scratch(tag);
        let ws = root.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = crate::perm::ConfigGuard::set(root.join("cfg"));
        (ws, cfg)
    }

    /// One tool call through the real dispatch, as chat `session`.
    fn call(ws: &std::path::Path, session: Option<&str>, name: &str, args: Value) -> ToolOutput {
        let ctx = crate::tools::ToolCtx {
            workspace: ws,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session,
            live: None,
        };
        crate::tools::dispatch(&ctx, name, &args.to_string())
    }

    fn replace(
        ws: &std::path::Path,
        session: Option<&str>,
        file: &str,
        old: &str,
        new: &str,
    ) -> ToolOutput {
        call(
            ws,
            session,
            "search_replace",
            serde_json::json!({"file_path": file, "old_string": old, "new_string": new}),
        )
    }

    #[test]
    fn an_edit_answers_with_the_changed_lines_numbered() {
        let (ws, _cfg) = pinned("window");
        std::fs::write(ws.join("note.txt"), "a\nb\nc\nd\ne\nf\ng\nh\ni\n").unwrap();
        let one = replace(&ws, None, "note.txt", "e", "E");
        assert!(!one.failed, "{}", one.text);
        assert_eq!(
            one.text,
            "replaced 1 in note.txt\n2|b\n3|c\n4|d\n5|E\n6|f\n7|g\n8|h\n"
        );
        let grown = replace(&ws, None, "note.txt", "d\nE", "D\nE\nX");
        assert_eq!(
            grown.text,
            "replaced 1 in note.txt\n1|a\n2|b\n3|c\n4|D\n5|E\n6|X\n7|f\n8|g\n9|h\n"
        );

        std::fs::write(ws.join("crlf.txt"), "l1\r\nl2\r\nl3\r\n").unwrap();
        let crlf = replace(&ws, None, "crlf.txt", "l2", "L2");
        assert_eq!(crlf.text, "replaced 1 in crlf.txt\n1|l1\n2|L2\n3|l3\n");
        assert_eq!(
            std::fs::read(ws.join("crlf.txt")).unwrap(),
            b"l1\r\nL2\r\nl3\r\n"
        );

        std::fs::write(ws.join("long.txt"), "x\n").unwrap();
        let forty: Vec<String> = (1..=40).map(|n| format!("n{n}")).collect();
        let long = replace(&ws, None, "long.txt", "x", &forty.join("\n"));
        let rows: String = (1..=30).map(|n| format!("{n}|n{n}\n")).collect();
        assert_eq!(
            long.text,
            format!("replaced 1 in long.txt\n{rows}(… 10 more lines; read_file to see them)\n")
        );

        // Replacements far apart get a window each; the fourth is counted.
        let body: String = (1..=40)
            .map(|n| {
                if n % 10 == 0 {
                    "hit\n".to_string()
                } else {
                    format!("{n}\n")
                }
            })
            .collect();
        std::fs::write(ws.join("many.txt"), body).unwrap();
        let all = call(
            &ws,
            None,
            "search_replace",
            serde_json::json!({"file_path": "many.txt", "old_string": "hit", "new_string": "HIT", "replace_all": true}),
        );
        assert_eq!(
            all.text,
            "replaced 4 in many.txt\n7|7\n8|8\n9|9\n10|HIT\n11|11\n12|12\n13|13\n…\n17|17\n18|18\n19|19\n20|HIT\n21|21\n22|22\n23|23\n…\n27|27\n28|28\n29|29\n30|HIT\n31|31\n32|32\n33|33\n(and 1 more replacement)\n"
        );
    }

    #[test]
    fn a_miss_shows_the_closest_lines_and_many_matches_name_their_lines() {
        let (ws, _cfg) = pinned("miss");
        std::fs::write(ws.join("main.rs"), "fn main() {\n    let x = 1;\n}\n").unwrap();
        let spaced = replace(
            &ws,
            None,
            "main.rs",
            "fn main() {\n  let x = 1;",
            "fn main() {\n  let x = 2;",
        );
        assert!(spaced.failed, "{}", spaced.text);
        assert_eq!(
            spaced.text,
            "The string to replace was not found in the file, use the read_file tool to see the correct string.\nLines 1-2 match it except for spacing:\n1|fn main() {\n2|    let x = 1;\n"
        );
        let near = replace(&ws, None, "main.rs", "fn main() {\nlet y = 1;\n}", "x");
        assert_eq!(
            near.text,
            "The string to replace was not found in the file, use the read_file tool to see the correct string.\nThe closest lines, 1-3 (2 of 3 lines match):\n1|fn main() {\n2|    let x = 1;\n3|}\n"
        );
        // A blank needle line facing a real line is more than spacing.
        std::fs::write(ws.join("a.rs"), "fn a() {\n    // keep\n    body();\n}\n").unwrap();
        let blank = replace(&ws, None, "a.rs", "fn a() {\n\n    body();\n}", "fn a() {}");
        assert_eq!(
            blank.text,
            "The string to replace was not found in the file, use the read_file tool to see the correct string.\nThe closest lines, 1-4 (3 of 4 lines match):\n1|fn a() {\n2|    // keep\n3|    body();\n4|}\n"
        );
        let gone = replace(&ws, None, "main.rs", "let y = 2;", "let y = 3;");
        assert!(gone.failed);
        assert_eq!(
            gone.text,
            "The string to replace was not found in the file, use the read_file tool to see the correct string."
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("main.rs")).unwrap(),
            "fn main() {\n    let x = 1;\n}\n"
        );

        std::fs::write(ws.join("twice.txt"), "one\ntwo\none\n").unwrap();
        let many = replace(&ws, None, "twice.txt", "one", "ONE");
        assert!(many.failed);
        assert_eq!(
            many.text,
            "The string to replace was found multiple times in the file (lines 1, 3). Use replace_all to replace all occurrences, or include more context to only edit one occurrence."
        );
        std::fs::write(ws.join("dozen.txt"), "z\n".repeat(12)).unwrap();
        let dozen = replace(&ws, None, "dozen.txt", "z", "Z");
        assert!(
            dozen
                .text
                .contains("(lines 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, …)"),
            "{}",
            dozen.text
        );
    }

    #[test]
    fn an_edit_refuses_a_file_changed_since_the_chat_read_it() {
        let (ws, _cfg) = pinned("stale");
        let note = ws.join("note.txt");
        std::fs::write(&note, "one\n").unwrap();
        let read = call(
            &ws,
            Some("chat-a"),
            "read_file",
            serde_json::json!({"target_file": "note.txt"}),
        );
        assert_eq!(read.text, "1|one\n");
        std::fs::write(&note, "one\nadded by the user\n").unwrap();
        let refusal = "note.txt changed since you last read it (the person, a helper or a command edited it). Nothing was changed: read it again with read_file, then edit what is there now.";
        let stale_text = format!(
            "[stale_or_conflict] Read the file again with read_file, then edit what is there now.\n{refusal}"
        );

        let stale = replace(&ws, Some("chat-a"), "note.txt", "one", "ONE");
        assert!(stale.failed, "{}", stale.text);
        assert_eq!(stale.error_kind, Some(ToolErrorKind::StaleOrConflict));
        assert_eq!(stale.text, stale_text);
        assert_eq!(
            std::fs::read_to_string(&note).unwrap(),
            "one\nadded by the user\n"
        );
        let blind = call(
            &ws,
            Some("chat-a"),
            "write",
            serde_json::json!({"path": "note.txt", "content": "x"}),
        );
        assert!(blind.failed, "{}", blind.text);
        assert_eq!(blind.error_kind, Some(ToolErrorKind::StaleOrConflict));
        assert_eq!(blind.text, stale_text);
        assert_eq!(
            std::fs::read_to_string(&note).unwrap(),
            "one\nadded by the user\n"
        );

        // Another chat never read it, and a call with no chat (or an empty
        // one) is never refused.
        let other = replace(&ws, Some("chat-b"), "note.txt", "added", "ADDED");
        assert!(!other.failed, "{}", other.text);
        let bare = replace(&ws, None, "note.txt", "user", "person");
        assert!(!bare.failed, "{}", bare.text);
        let empty = replace(&ws, Some(""), "note.txt", "person", "user");
        assert!(!empty.failed, "{}", empty.text);

        // A fresh read lets the edit through, and the chat's own edit needs no re-read.
        let again = call(
            &ws,
            Some("chat-a"),
            "read_file",
            serde_json::json!({"target_file": "note.txt"}),
        );
        assert_eq!(again.text, "1|one\n2|ADDED by the user\n");
        let first = replace(&ws, Some("chat-a"), "note.txt", "one", "ONE");
        assert!(!first.failed, "{}", first.text);
        let second = replace(&ws, Some("chat-a"), "note.txt", "ONE", "Two");
        assert!(!second.failed, "{}", second.text);
        let whole = call(
            &ws,
            Some("chat-a"),
            "write",
            serde_json::json!({"path": "note.txt", "content": "Two\nADDED by the user\n"}),
        );
        assert!(!whole.failed, "{}", whole.text);
        assert_eq!(
            std::fs::read_to_string(&note).unwrap(),
            "Two\nADDED by the user\n"
        );

        let fresh = call(
            &ws,
            Some("chat-a"),
            "write",
            serde_json::json!({"path": "new.txt", "content": "hi"}),
        );
        assert!(!fresh.failed, "{}", fresh.text);
        assert_eq!(std::fs::read_to_string(ws.join("new.txt")).unwrap(), "hi");
    }

    #[test]
    fn a_formatter_hook_after_an_edit_costs_no_refusal() {
        let (ws, _cfg) = pinned("hook");
        let session = format!("hook-{}", std::process::id());
        let note = ws.join("note.txt");
        std::fs::write(&note, "one\n").unwrap();
        let abs = note.display().to_string();
        let append = if cfg!(windows) {
            format!("[IO.File]::AppendAllText('{abs}', \"formatted`n\")")
        } else {
            format!("printf 'formatted\\n' >> '{abs}'")
        };
        let _hooks = crate::hooks::install_test_hooks(
            &session,
            vec![crate::hooks::TestHook {
                event: "PostToolUse".into(),
                matcher: "search_replace".into(),
                command: append,
                timeout: std::time::Duration::from_secs(10),
                source_dir: ws.clone(),
            }],
        );
        let chat = Some(session.as_str());
        call(
            &ws,
            chat,
            "read_file",
            serde_json::json!({"target_file": "note.txt"}),
        );
        let args =
            serde_json::json!({"file_path": "note.txt", "old_string": "one", "new_string": "ONE"});
        let out = call(&ws, chat, "search_replace", args.clone());
        assert!(!out.failed, "{}", out.text);
        // The loop runs PostToolUse hooks right after the tool.
        crate::hooks::after_tool(
            &session,
            &ws,
            "search_replace",
            &args.to_string(),
            "t1",
            false,
            "",
        );
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "ONE\nformatted\n");
        let next = replace(&ws, chat, "note.txt", "ONE", "Two");
        assert!(!next.failed, "{}", next.text);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "Two\nformatted\n");
        // A change the hook did not make still costs a re-read.
        std::fs::write(&note, "Two\nby hand\n").unwrap();
        let stale = replace(&ws, chat, "note.txt", "Two", "Three");
        assert!(stale.failed, "{}", stale.text);
        assert!(
            super::super::without_error_line(&stale.text)
                .starts_with("note.txt changed since you last read it"),
            "{}",
            stale.text
        );
    }

    #[test]
    fn a_window_of_a_marked_file_stays_fenced() {
        let (ws, _cfg) = pinned("fenced");
        crate::tools::fence::reset_run_nonce_for_tests();
        let _ = crate::tools::fence::fence("web_fetch", "a page");
        let path = ws.join("notes.md");
        std::fs::write(&path, "from the page\nmore\n").unwrap();
        crate::tools::taint::after_write(&ws, &path, false);
        let out = replace(&ws, None, "notes.md", "more", "MORE");
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.starts_with("replaced 1 in notes.md\n"),
            "{}",
            out.text
        );
        assert!(crate::tools::fence::looks_fenced(&out.text), "{}", out.text);
        assert!(out.text.contains("search_replace:stored"), "{}", out.text);
        assert!(out.text.contains("2|MORE"), "{}", out.text);
        crate::tools::fence::reset_run_nonce_for_tests();
    }

    #[test]
    fn encoding_bom_is_hidden_and_preserved_by_reads_and_edits() {
        let (ws, _cfg) = pinned("encoding-bom");
        let path = ws.join("bom.txt");
        std::fs::write(&path, "\u{feff}alpha\r\nbeta\u{feff}\r\n").unwrap();
        let read = call(
            &ws,
            Some("bom"),
            "read_file",
            serde_json::json!({"target_file":"bom.txt"}),
        );
        assert_eq!(read.text, "1|alpha\n2|beta\u{feff}\n");

        let out = replace(&ws, Some("bom"), "bom.txt", "alpha", "gamma");
        assert!(!out.failed, "{}", out.text);
        assert!(!out.text.contains("1|\u{feff}"), "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\u{feff}gamma\r\nbeta\u{feff}\r\n"
        );

        let explicit = replace(
            &ws,
            Some("bom"),
            "bom.txt",
            "\u{feff}gamma",
            "\u{feff}delta",
        );
        assert!(!explicit.failed, "{}", explicit.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\u{feff}delta\r\nbeta\u{feff}\r\n"
        );

        let edits = crate::text_edit::parse_text_edits(
            "bom.txt\n<<<<<<< SEARCH\n\u{feff}delta\n=======\nepsilon\n>>>>>>> REPLACE\n",
        );
        crate::text_edit::validate_exact_searches(&ws, &edits).unwrap();
        let out = replace(&ws, Some("bom"), "bom.txt", "\u{feff}delta", "epsilon");
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\u{feff}epsilon\r\nbeta\u{feff}\r\n"
        );
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }

    #[test]
    fn encoding_mixed_endings_keep_each_untouched_line() {
        let (ws, _cfg) = pinned("encoding-mixed");
        let path = ws.join("mixed.txt");
        let original = "é一\r\ntwo\nthree\r\nfour\nfive";
        std::fs::write(&path, original).unwrap();

        let out = replace(&ws, None, "mixed.txt", "two", "TWO");
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "é一\r\nTWO\nthree\r\nfour\nfive"
        );

        let out = replace(
            &ws,
            None,
            "mixed.txt",
            "TWO\nthree\n",
            "second\nthird\nextra\n",
        );
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "é一\r\nsecond\nthird\r\nextra\r\nfour\nfive"
        );

        let out = edit(&ws, "mixed.txt", "i", "I", true);
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "é一\r\nsecond\nthIrd\r\nextra\r\nfour\nfIve"
        );

        let out = replace(&ws, None, "mixed.txt", "fIve", "last\nline");
        assert!(!out.failed, "{}", out.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "é一\r\nsecond\nthIrd\r\nextra\r\nfour\nlast\nline"
        );
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }

    #[test]
    fn encoding_cut_marker_in_needle_is_rejected_with_hint() {
        let (ws, _cfg) = pinned("encoding-cut");
        let path = ws.join("long.txt");
        let original = format!("{}\n", "a".repeat(2100));
        std::fs::write(&path, &original).unwrap();
        let read = call(
            &ws,
            None,
            "read_file",
            serde_json::json!({"target_file":"long.txt"}),
        );
        let displayed = read.text.strip_prefix("1|").unwrap().trim_end_matches('\n');
        assert!(displayed.ends_with("…[line cut at 2000 of 2100 chars]"));

        let out = replace(&ws, None, "long.txt", displayed, "short");
        assert!(out.failed, "{}", out.text);
        assert!(out.text.contains("truncation marker"), "{}", out.text);
        assert!(out.text.contains("shorter"), "{}", out.text);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        let edits = vec![crate::text_edit::TextEditOp::SearchReplace {
            file_path: "long.txt".into(),
            search: displayed.into(),
            replace: "short".into(),
        }];
        let err = crate::text_edit::validate_exact_searches(&ws, &edits).unwrap_err();
        assert!(err.contains("truncation marker"), "{err}");

        let out = replace(&ws, None, "long.txt", "aaa\n", "end\n");
        assert!(!out.failed, "{}", out.text);
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }

    #[test]
    fn closest_notes_when_scan_is_skipped_past_work_limit() {
        let lines: Vec<&str> = vec!["alpha"; 20_001];
        let needle = "beta\n".repeat(101);
        let (head, near) = closest(&lines, &needle).expect("skipped note should be returned");
        assert!(head.contains("closest-line scan skipped"), "{head}");
        assert!(near.is_empty());
    }

    #[test]
    fn search_replace_rejects_noop_after_secrets_redaction() {
        let (ws, _cfg) = pinned("redact-noop");
        let path = ws.join("MEMORY.md");
        std::fs::write(&path, "token: [redacted]\n").unwrap();
        let secret = "sk-abcdefghijklmnopqrstuv";
        let out = replace(
            &ws,
            Some("redact-noop"),
            "MEMORY.md",
            "token: [redacted]",
            &format!("token: {secret}"),
        );
        assert!(out.failed, "{}", out.text);
        assert!(
            out.text.contains("same after secrets redaction"),
            "{}",
            out.text
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "token: [redacted]\n"
        );
        let _ = std::fs::remove_dir_all(ws.parent().unwrap());
    }
}
