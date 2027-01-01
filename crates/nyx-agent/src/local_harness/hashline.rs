//! Line-anchored edits for on-device models. `read_file` labels each line
//! `n:hh|`, and `search_replace` and `multi_edit` take one label or a range
//! of them in `old_string`, so an edit needs no exact copy of the old text.

use std::cell::Cell;
use std::ops::Range;

use serde_json::Value;

/// The two-letter tag of a line's content.
pub(crate) fn tag(line: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in line.trim_end_matches('\r').bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    const A: &[u8; 16] = b"abcdefghjkmnpqrs";
    let x = (h ^ (h >> 16)) as u8;
    format!(
        "{}{}",
        A[(x >> 4) as usize] as char,
        A[(x & 15) as usize] as char
    )
}

pub(crate) fn label(n: usize, line: &str) -> String {
    format!("{n}:{}", tag(line))
}

/// Whether `session`'s files are read and edited by anchors.
pub(crate) fn on_for(session: Option<&str>) -> bool {
    let Some(id) = session else {
        return false;
    };
    if !super::edit_tier(id).is_some_and(super::Tier::hashline) {
        return false;
    }
    if let Some(model_id) = super::session(id).and_then(|s| s.model_id) {
        if super::edit_format::prefer_search_replace(&crate::perm::app_config_dir(), &model_id) {
            return false;
        }
    }
    true
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct Labels(bool);

impl Labels {
    pub(crate) fn for_session(session: Option<&str>) -> Self {
        Self(ON.with(|c| c.replace(on_for(session))))
    }
}

impl Drop for Labels {
    fn drop(&mut self) {
        ON.with(|c| c.set(self.0));
    }
}

pub(crate) fn active() -> bool {
    ON.with(Cell::get)
}

const EDIT_HELP: &str = "Replace lines named by a read_file label like 12:ab or range 12:ab-15:cd in old_string, or exact text. new_string replaces those whole lines without labels.";

const MULTI_HELP: &str = "Make several edits in one file in one call. All of them apply or none does. Each old_string is a read_file label like 12:ab, a range 12:ab-15:cd, or exact text. Labels name the lines as read_file last showed them, so one read serves every edit; give each line to one edit only. new_string replaces those whole lines without labels.";

const OLD_HELP: &str = "Line label like 12:ab or range 12:ab-15:cd, or exact text.";

/// Tell the model about anchors on `search_replace` and `multi_edit`.
pub(crate) fn describe(tools: &mut [Value]) {
    for t in tools {
        if t["name"] == "search_replace" {
            t["description"] = Value::String(EDIT_HELP.into());
            if let Some(p) = t["parameters"]["properties"].get_mut("old_string") {
                p["description"] = Value::String(OLD_HELP.into());
            }
        } else if t["name"] == "multi_edit" {
            t["description"] = Value::String(MULTI_HELP.into());
            if let Some(p) =
                t["parameters"]["properties"]["edits"]["items"]["properties"].get_mut("old_string")
            {
                p["description"] = Value::String(OLD_HELP.into());
            }
        }
    }
}

type Anchor<'a> = (usize, &'a str);

fn anchor(s: &str) -> Option<Anchor<'_>> {
    let (n, t) = s.trim().split_once(':')?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if t.len() != 2 || !t.bytes().all(|b| b"abcdefghjkmnpqrs".contains(&b)) {
        return None;
    }
    let n: usize = n.parse().ok()?;
    (n > 0).then_some((n, t))
}

/// `old` as one label or a label range.
fn anchors(old: &str) -> Option<(Anchor<'_>, Anchor<'_>)> {
    let old = old.trim().trim_end_matches('|');
    if old.contains('\n') {
        return None;
    }
    if let Some(a) = anchor(old) {
        return Some((a, a));
    }
    for sep in ["..", "-", "–", " to "] {
        if let Some((a, b)) = old.split_once(sep)
            && let (Some(a), Some(b)) = (anchor(a), anchor(b))
        {
            return Some((a, b));
        }
    }
    None
}

/// `old` names lines by label (`12:ab`, `12:ab-15:cd`) instead of by text.
pub(crate) fn names_lines(old: &str) -> bool {
    anchors(old).is_some()
}

/// Find an anchor in `lines`; a label that moved no longer matches.
fn locate(lines: &[&str], (n, t): Anchor<'_>) -> Option<usize> {
    let i = n - 1;
    (lines.get(i).is_some_and(|l| tag(l) == t)).then_some(i)
}

/// A replacement resolved against `\n`-ended file text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) at: usize,
    pub(crate) old: String,
    pub(crate) new: String,
}

fn spans(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    for part in text.split_inclusive('\n') {
        let body = part.strip_suffix('\n').unwrap_or(part);
        out.push(at..at + body.len());
        at += part.len();
    }
    out
}

/// Replace whole lines `first..=last`.
fn whole(text: &str, s: &[Range<usize>], first: usize, last: usize, new: &str) -> Resolved {
    let start = s[first].start;
    let end = s[last].end;
    let new = new.strip_suffix('\n').unwrap_or(new);
    if new.is_empty() {
        // Deleting lines takes one line break with them.
        let range = if end < text.len() {
            start..end + 1
        } else if start > 0 {
            start - 1..end
        } else {
            start..end
        };
        return Resolved {
            at: range.start,
            old: text[range].to_string(),
            new: String::new(),
        };
    }
    Resolved {
        at: start,
        old: text[start..end].to_string(),
        new: new.to_string(),
    }
}

fn strip_labels(text: &str) -> Option<(String, Option<usize>)> {
    let mut out = Vec::new();
    let mut first = None;
    let mut any = false;
    for (i, line) in text.split('\n').enumerate() {
        if line.is_empty() && i > 0 {
            out.push(line);
            continue;
        }
        let (head, rest) = line.split_once('|')?;
        if let Some((n, _)) = anchor(head) {
            if i == 0 {
                first = Some(n);
            }
        } else if !head.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        any = true;
        out.push(rest);
    }
    any.then(|| (out.join("\n"), first))
}

fn strip_new(new: &str) -> String {
    let mut lines = Vec::new();
    for line in new.split('\n') {
        match line.split_once('|') {
            Some((head, rest)) if anchor(head).is_some() => lines.push(rest),
            _ => lines.push(line),
        }
    }
    lines.join("\n")
}

/// Unique run of lines equal to `old` ignoring outer spacing.
fn loose(lines: &[&str], old: &str) -> Option<(usize, usize)> {
    let want: Vec<&str> = old.lines().map(str::trim).collect();
    if want.is_empty() || want.iter().all(|w| w.is_empty()) || want.len() > lines.len() {
        return None;
    }
    if lines.len().saturating_mul(want.len()) > 2_000_000 {
        return None;
    }
    let mut found = None;
    for i in 0..=lines.len() - want.len() {
        if want.iter().zip(&lines[i..]).all(|(w, l)| *w == l.trim()) {
            if found.is_some() {
                return None;
            }
            found = Some((i, i + want.len() - 1));
        }
    }
    found
}

/// Keep the file's indentation when the model dropped or changed it.
fn reindent(file_first: &str, old: &str, new: &str) -> String {
    let lead = |s: &str| s[..s.len() - s.trim_start().len()].to_string();
    let have = lead(file_first);
    let given = lead(old.lines().next().unwrap_or(""));
    if have == given {
        return new.to_string();
    }
    new.split('\n')
        .map(|l| {
            if l.trim().is_empty() {
                return l.to_string();
            }
            match l.strip_prefix(given.as_str()) {
                Some(rest) => format!("{have}{rest}"),
                None => l.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Resolve an on-device edit. `None` leaves it to the exact matcher.
pub(crate) fn resolve(text: &str, old: &str, new: &str) -> Result<Option<Resolved>, String> {
    let s = spans(text);
    let lines: Vec<&str> = s.iter().map(|r| &text[r.clone()]).collect();
    let exact = text.match_indices(old).take(2).count();

    if let Some((a, b)) = anchors(old)
        && (exact == 0 || locate(&lines, a).is_some())
    {
        let (Some(i), Some(j)) = (locate(&lines, a), locate(&lines, b)) else {
            return Err(format!(
                "Line label {} does not match the file now. Read the file again with read_file and use the labels it shows.",
                if locate(&lines, a).is_none() {
                    format!("{}:{}", a.0, a.1)
                } else {
                    format!("{}:{}", b.0, b.1)
                }
            ));
        };
        if j < i {
            return Err("The label range ends before it starts.".into());
        }
        let new = strip_new(new);
        let r = whole(text, &s, i, j, &new);
        if r.old.is_empty() {
            return Err("That label names an empty last line; include a line before it.".into());
        }
        return Ok(Some(r));
    }
    if exact == 1 {
        return Ok(None);
    }
    if let Some((plain, first)) = strip_labels(old)
        && !plain.is_empty()
        && (first.is_some() || exact == 0)
    {
        let new = if first.is_some() {
            strip_new(new)
        } else {
            strip_labels(new)
                .filter(|_| new.contains('|'))
                .map_or_else(|| new.to_string(), |(n, _)| n)
        };
        if let Some(n) = first
            && let Some(r) = s.get(n - 1)
            && text[r.start..].starts_with(&plain)
        {
            return Ok(Some(Resolved {
                at: r.start,
                old: plain,
                new,
            }));
        }
        let mut hits = text.match_indices(plain.as_str());
        if let (Some((at, _)), None) = (hits.next(), hits.next()) {
            return Ok(Some(Resolved {
                at,
                old: plain,
                new,
            }));
        }
        if let Some((i, j)) = loose(&lines, &plain) {
            let new = reindent(lines[i], &plain, &new);
            return Ok(Some(whole(text, &s, i, j, &new)));
        }
    }
    if exact == 0
        && let Some((i, j)) = loose(&lines, old)
    {
        // Only whole lines: a partial-line search would lose the rest.
        let new = reindent(lines[i], old, new);
        return Ok(Some(whole(text, &s, i, j, &new)));
    }
    Ok(None)
}
