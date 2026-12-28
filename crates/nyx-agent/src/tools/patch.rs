//! Patch text for `apply_patch`: reads the two formats models write (the
//! `*** Begin Patch` one and a unified diff) into [`Section`]s, and works out
//! a file's new text from its [`Hunk`]s. Nothing here touches the disk.
//!
//! A hunk lands only where its lines match exactly and in one place, or in
//! the first place below its `@@` line when it names one. Fuzz is
//! never tried on its own: the caller passes how many outer context lines may
//! differ, and the answer says which hunks used it.

use std::collections::VecDeque;
use std::ops::Range;

/// What a patch does to one file. Paths are as the patch writes them.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Section {
    Add {
        path: String,
        text: String,
    },
    /// `hunks` is what a unified diff says the file holds; empty for a
    /// delete that names only the file.
    Delete {
        path: String,
        hunks: Vec<Hunk>,
    },
    Update {
        path: String,
        to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Keep,
    Remove,
    Add,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Hunk {
    /// 0-based line the header says the old lines start at.
    start: Option<usize>,
    /// Lines named after `@@`, each found below the one before it.
    anchors: Vec<String>,
    lines: Vec<(Op, String)>,
    /// The old lines are the file's last ones.
    at_end: bool,
    /// The patch says the file has no newline at its end now.
    old_unended: bool,
    /// Whether the new file ends in a newline, when the patch says.
    newline_at_end: Option<bool>,
}

impl Hunk {
    /// The lines the file must hold, in order.
    fn old(&self) -> impl Iterator<Item = &str> {
        self.lines
            .iter()
            .filter(|(op, _)| *op != Op::Add)
            .map(|(_, text)| text.as_str())
    }

    fn changes(&self) -> bool {
        self.lines.iter().any(|(op, _)| *op != Op::Keep)
    }

    /// Rewrite each run of added lines as one text. True when `rewrite`
    /// changed any.
    pub(super) fn rewrite_added(&mut self, rewrite: impl Fn(&str) -> String) -> bool {
        let mut changed = false;
        let mut lines = Vec::with_capacity(self.lines.len());
        for run in self.lines.chunk_by(|a, b| a.0 == b.0) {
            if run[0].0 != Op::Add {
                lines.extend_from_slice(run);
                continue;
            }
            let added: Vec<&str> = run.iter().map(|(_, text)| text.as_str()).collect();
            let added = added.join("\n");
            let kept = rewrite(&added);
            changed |= kept != added;
            lines.extend(kept.split('\n').map(|line| (Op::Add, line.to_string())));
        }
        self.lines = lines;
        changed
    }

    /// Blank lines written with no leading space are context, but at the end
    /// of a hunk they are only spacing before the next part of the patch.
    fn drop_blank_tail(&mut self, bare: usize) {
        let keep = self.lines.len().saturating_sub(bare);
        self.lines.truncate(keep);
    }
}

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const END_OF_FILE: &str = "*** End of File";
const NO_FORMAT: &str = "the patch is in neither format: start with `*** Begin Patch`, or write a unified diff with `--- a/file` and `+++ b/file` lines";

pub(super) fn parse(patch: &str) -> Result<Vec<Section>, String> {
    if mixes_endings(patch) {
        return Err("the patch removes and adds lines with different line endings, and apply_patch keeps a file's own; change those with the shell".into());
    }
    let lines: Vec<&str> = patch.lines().collect();
    let first = lines.iter().position(|line| !line.trim().is_empty());
    let sections = match first {
        None => return Err("the patch is empty".into()),
        Some(at) if lines[at].trim() == BEGIN => parse_begin_patch(&lines[at + 1..])?,
        Some(_) => parse_unified(&lines)?,
    };
    if sections.is_empty() {
        return Err("the patch changes no file".into());
    }
    Ok(sections)
}

/// Whether a file's removed and added lines end differently, as in a diff
/// that turns CRLF into LF.
fn mixes_endings(patch: &str) -> bool {
    let (mut removed, mut added) = ([false; 2], [false; 2]);
    let mixed = |removed: [bool; 2], added: [bool; 2]| {
        removed != [false; 2] && (0..2).any(|end| added[end] && !removed[end])
    };
    for line in patch.split_inclusive('\n').filter(|l| l.ends_with('\n')) {
        let end = usize::from(line.ends_with("\r\n"));
        // Each file, in either format, starts with one of these.
        if ["--- ", "*** ", "diff "]
            .iter()
            .any(|h| line.starts_with(h))
        {
            if mixed(removed, added) {
                return true;
            }
            (removed, added) = ([false; 2], [false; 2]);
        } else if line.starts_with('-') {
            removed[end] = true;
        } else if line.starts_with('+') && !line.starts_with("+++ ") {
            added[end] = true;
        }
    }
    mixed(removed, added)
}

fn parse_begin_patch(lines: &[&str]) -> Result<Vec<Section>, String> {
    let mut sections = Vec::new();
    let mut at = 0;
    loop {
        let Some(line) = lines.get(at) else {
            return Err(format!(
                "the patch has no `{END}` line, so it may be cut off"
            ));
        };
        let line = line.trim_end();
        at += 1;
        if line.is_empty() {
            continue;
        }
        if line == END {
            let rest = lines[at..].iter().any(|line| !line.trim().is_empty());
            if rest {
                return Err(format!("there is text after `{END}`"));
            }
            return Ok(sections);
        }
        if let Some(path) = directive(line, "*** Add File:")? {
            let mut text = String::new();
            while let Some(added) = lines.get(at).and_then(|line| line.strip_prefix('+')) {
                text.push_str(added);
                text.push('\n');
                at += 1;
            }
            sections.push(Section::Add { path, text });
        } else if let Some(path) = directive(line, "*** Delete File:")? {
            let hunks = Vec::new();
            sections.push(Section::Delete { path, hunks });
        } else if let Some(path) = directive(line, "*** Update File:")? {
            let to = match lines.get(at) {
                Some(line) => directive(line.trim_end(), "*** Move to:")?,
                None => None,
            };
            at += usize::from(to.is_some());
            let (hunks, used) = loose_hunks(&lines[at..], |rest| {
                rest[0].starts_with("*** ") && rest[0].trim_end() != END_OF_FILE
            })?;
            at += used;
            if hunks.is_empty() && to.is_none() {
                return Err(format!("the update of {path} has no changes"));
            }
            sections.push(Section::Update { path, to, hunks });
        } else {
            return Err(format!(
                "`{line}` is not a patch line here. Added lines start with `+`, and each file starts with `*** Add File:`, `*** Update File:` or `*** Delete File:`"
            ));
        }
    }
}

/// The path after `name`, when `line` is that directive.
fn directive(line: &str, name: &str) -> Result<Option<String>, String> {
    let Some(path) = line.strip_prefix(name) else {
        return Ok(None);
    };
    let path = path.trim();
    if path.is_empty() {
        return Err(format!("`{name}` names no file"));
    }
    Ok(Some(path.to_string()))
}

/// Hunks with no line counts, up to the line where `stop` is true (it gets
/// the lines from there on, never none). Also how many lines were read.
fn loose_hunks(
    lines: &[&str],
    stop: impl Fn(&[&str]) -> bool,
) -> Result<(Vec<Hunk>, usize), String> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut open: Option<Hunk> = None;
    // Bare blank lines at the end of the open hunk.
    let mut bare = 0;
    let mut at = 0;
    while at < lines.len() && !stop(&lines[at..]) {
        let line = lines[at];
        at += 1;
        if let Some(header) = line.strip_prefix("@@") {
            // Headers in a row name nested places: a class, then its method.
            if open.as_ref().is_none_or(|hunk| !hunk.lines.is_empty()) {
                close(&mut hunks, open.take(), bare)?;
                open = Some(Hunk::default());
            }
            bare = 0;
            let hunk = open.get_or_insert_default();
            match numbers(header) {
                Some((old, _)) => hunk.start = Some(old.0.saturating_sub(1)),
                None => {
                    let anchor = header.trim();
                    let anchor = anchor.strip_suffix("@@").unwrap_or(anchor).trim();
                    if !anchor.is_empty() {
                        hunk.anchors.push(anchor.to_string());
                    }
                }
            }
            continue;
        }
        if line.trim_end() == END_OF_FILE {
            let mut hunk = open.take().unwrap_or_default();
            hunk.at_end = true;
            close(&mut hunks, Some(hunk), bare)?;
            bare = 0;
            continue;
        }
        if line.is_empty() && open.is_none() {
            continue;
        }
        push_line(open.get_or_insert_default(), line)?;
        bare = if line.is_empty() { bare + 1 } else { 0 };
    }
    close(&mut hunks, open, bare)?;
    Ok((hunks, at))
}

fn close(hunks: &mut Vec<Hunk>, hunk: Option<Hunk>, bare: usize) -> Result<(), String> {
    let Some(mut hunk) = hunk else {
        return Ok(());
    };
    hunk.drop_blank_tail(bare);
    if !hunk.changes() {
        return Err(format!(
            "hunk {} has no `+` or `-` line, so it changes nothing",
            hunks.len() + 1
        ));
    }
    hunks.push(hunk);
    Ok(())
}

fn push_line(hunk: &mut Hunk, line: &str) -> Result<(), String> {
    let (op, text) = match line.chars().next() {
        None => (Op::Keep, ""),
        Some(' ') => (Op::Keep, &line[1..]),
        Some('-') => (Op::Remove, &line[1..]),
        Some('+') => (Op::Add, &line[1..]),
        // Git translates the words, not the start.
        Some('\\') if line.starts_with("\\ ") => {
            no_newline(hunk);
            return Ok(());
        }
        Some(_) => {
            return Err(format!(
                "`{line}` starts with none of a space, `-` or `+`. A line that stays the same starts with a space"
            ))
        }
    };
    // After a "no newline" mark only the other side's last lines may follow.
    let over = match hunk.newline_at_end {
        None => false,
        Some(false) => true,
        Some(true) => op != Op::Add,
    };
    if over && !line.is_empty() {
        return Err(format!("`{line}` comes after the end of the file"));
    }
    hunk.lines.push((op, text.to_string()));
    Ok(())
}

/// `\ No newline at end of file`: about the line just before it.
fn no_newline(hunk: &mut Hunk) {
    // Added lines alone still don't say where in the file they go.
    hunk.at_end = hunk.lines.iter().any(|(op, _)| *op != Op::Add);
    let last = hunk.lines.last().map(|(op, _)| *op);
    hunk.old_unended |= matches!(last, Some(Op::Keep | Op::Remove));
    // After a removed line, the new side may still end in one, unless it gets
    // its own marker.
    hunk.newline_at_end = Some(last == Some(Op::Remove));
}

/// A start line and a line count.
type Span = (usize, usize);

/// The old and new `(start, count)` of a ` -a,b +c,d @@` header. A count of 1
/// may be left out.
fn numbers(header: &str) -> Option<(Span, Span)> {
    let mut words = header.split_whitespace();
    let mut range = |sign: char| {
        let text = words.next()?.strip_prefix(sign)?;
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    Some((range('-')?, range('+')?))
}

const DEV_NULL: &str = "/dev/null";

/// The part of a git diff between `diff --git` and its `---` line.
#[derive(Default)]
struct GitHeader {
    /// The path, when both sides of `diff --git` name the same one.
    path: Option<String>,
    from: Option<String>,
    to: Option<String>,
    added: bool,
    deleted: bool,
}

fn parse_unified(lines: &[&str]) -> Result<Vec<Section>, String> {
    let mut sections = Vec::new();
    // Every line is read as part of a file or refused: a skipped one could be
    // a change that is then silently missing.
    let (mail, mut at) = preamble(lines)?;
    while at < lines.len() {
        let line = lines[at];
        if let Some(names) = line.strip_prefix("diff --git ") {
            let (git, used) = git_header(names, &lines[at + 1..])?;
            at += 1 + used;
            let (names, hunks) = if file_header(&lines[at..]) {
                let (names, hunks, used) = file_diff(&lines[at..])?;
                at += used;
                (Some(names), hunks)
            } else {
                (None, Vec::new())
            };
            sections.push(git_section(git, names, hunks)?);
        } else if file_header(&lines[at..]) {
            let (names, hunks, used) = file_diff(&lines[at..])?;
            at += used;
            sections.push(plain_section(names, hunks)?);
        } else if line.trim().is_empty() || above_file(&lines[at..]) {
            at += 1;
        } else if mail && line == "-- " {
            signature(&lines[at + 1..])?;
            break;
        } else if sections.is_empty() {
            return Err(format!("{NO_FORMAT}. This line fits neither: `{line}`"));
        } else if line.starts_with(['+', '-', ' ']) {
            // Past the counted lines: the header's numbers are wrong.
            return Err(format!(
                "`{line}` is past the end of its hunk, so the line counts in the `@@` header are wrong. Fix them, or write a bare `@@`"
            ));
        } else {
            return Err(format!(
                "`{line}` is not a unified diff line apply_patch can use. Write the whole patch in one format, with nothing around it"
            ));
        }
    }
    if sections.is_empty() {
        return Err(NO_FORMAT.into());
    }
    Ok(sections)
}

/// Whether the patch is a mail from `git format-patch`, and the line its
/// files start at. That mail and `git show` put a commit message first.
fn preamble(lines: &[&str]) -> Result<(bool, usize), String> {
    let first = lines.iter().position(|line| !line.trim().is_empty());
    let first = first.unwrap_or(0);
    let commit = |name: &str| {
        lines[first].strip_prefix(name).is_some_and(|rest| {
            let id = rest.split(' ').next().unwrap_or("");
            id.len() >= 40 && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
    };
    let mail = commit("From ");
    if !mail && !commit("commit ") {
        return Ok((false, first));
    }
    let files = lines
        .iter()
        .position(|line| line.starts_with("diff --git "))
        .ok_or("the patch changes no file")?;
    if (first..files).any(|at| file_header(&lines[at..])) {
        return Err("there is a file's diff above the first `diff --git` line".into());
    }
    Ok((mail, files))
}

/// What a mail holds after its `-- ` line: git's version, then nothing.
fn signature(lines: &[&str]) -> Result<(), String> {
    let mut rest = lines.iter().filter(|line| !line.trim().is_empty());
    let version = rest
        .next()
        .is_some_and(|line| line.starts_with(|c: char| c.is_ascii_digit()));
    match rest.next() {
        None if version => Ok(()),
        Some(next) if version && next.starts_with("From ") => {
            Err("the patch holds more than one commit; send them one at a time".into())
        }
        _ => Err("the lines after `-- ` are not git's signature, and may be lost changes".into()),
    }
}

/// A line that `diff -r` or svn writes above a file's `---` line.
fn above_file(lines: &[&str]) -> bool {
    let after = |at: usize| lines.get(at..).is_some_and(file_header);
    // It must name that very file: a new empty one gets a `diff` line only.
    let named = |header: &str| {
        let path = header["+++ ".len()..].split('\t').next().unwrap_or("");
        lines[0]
            .trim_end()
            .ends_with(&format!(" {}", path.trim_end()))
    };
    (lines[0].starts_with("diff ") && after(1) && named(lines[2]))
        || (lines[0].starts_with("Index: ") && after(2))
        || (lines[0].starts_with("=====") && after(1))
}

fn file_header(lines: &[&str]) -> bool {
    matches!(lines, [old, new, ..] if old.starts_with("--- ") && new.starts_with("+++ "))
}

fn git_header(names: &str, lines: &[&str]) -> Result<(GitHeader, usize), String> {
    let mut git = GitHeader {
        path: same_name(names),
        ..GitHeader::default()
    };
    let once = |had: Option<String>| match had {
        Some(had) => Err(format!("the patch gives a second name for {had}")),
        None => Ok(()),
    };
    let mut at = 0;
    while let Some(line) = lines.get(at) {
        if line.starts_with("diff --git ") || file_header(&lines[at..]) {
            break;
        }
        if let Some(path) = line.strip_prefix("rename from ") {
            once(git.from.replace(unquoted(path)?))?;
        } else if let Some(path) = line.strip_prefix("rename to ") {
            once(git.to.replace(unquoted(path)?))?;
        } else if let Some(mode) = line.strip_prefix("new file mode ") {
            regular(mode)?;
            git.added = true;
        } else if let Some(mode) = line.strip_prefix("deleted file mode ") {
            regular(mode)?;
            git.deleted = true;
        } else if line.starts_with("old mode ") || line.starts_with("new mode ") {
            return Err("apply_patch doesn't change file modes; use chmod for that part".into());
        } else if line.starts_with("copy from ") || line.starts_with("copy to ") {
            return Err("apply_patch doesn't copy files; add the new file instead".into());
        } else if line.starts_with("GIT binary patch") || line.starts_with("Binary files ") {
            return Err("apply_patch only takes text, and this patch has a binary file".into());
        } else if !(line.is_empty()
            || line.starts_with("index ")
            || line.starts_with("similarity index ")
            || line.starts_with("dissimilarity index "))
        {
            break;
        }
        at += 1;
    }
    Ok((git, at))
}

fn regular(mode: &str) -> Result<(), String> {
    match mode.trim() {
        "100644" | "100664" => Ok(()),
        "100755" => Err(
            "apply_patch doesn't set the executable bit; leave the mode line out and use chmod"
                .into(),
        ),
        _ => Err("apply_patch only takes regular files, not links or submodules".into()),
    }
}

/// The path in `a/x b/x`. The two halves are the same length, so a space in
/// the name is no problem.
fn same_name(names: &str) -> Option<String> {
    let half = names.len().checked_sub(1)? / 2;
    let old = names.get(..half)?.strip_prefix("a/")?;
    let new = names.get(half..)?.strip_prefix(" b/")?;
    (old == new).then(|| old.to_string())
}

/// A file name as `diff` prints it: maybe quoted, maybe followed by a tab
/// and a time.
fn unquoted(name: &str) -> Result<String, String> {
    let name = name.split('\t').next().unwrap_or(name).trim_end();
    let Some(quoted) = name.strip_prefix('"') else {
        return Ok(name.to_string());
    };
    match quoted.strip_suffix('"') {
        Some(plain) if !plain.contains('\\') => Ok(plain.to_string()),
        _ => Err(format!("write {name} with no quotes or escapes")),
    }
}

/// Old and new path; `None` for `/dev/null`.
type Names = (Option<String>, Option<String>);

/// One file's `---`, `+++` and hunks, and how many lines they take.
fn file_diff(lines: &[&str]) -> Result<(Names, Vec<Hunk>, usize), String> {
    let old = unquoted(&lines[0]["--- ".len()..])?;
    let new = unquoted(&lines[1]["+++ ".len()..])?;
    let names = match (old.as_str(), new.as_str()) {
        (DEV_NULL, DEV_NULL) => return Err("both sides of a file are /dev/null".into()),
        (DEV_NULL, new) => (
            None,
            Some(new.strip_prefix("b/").unwrap_or(new).to_string()),
        ),
        (old, DEV_NULL) => (
            Some(old.strip_prefix("a/").unwrap_or(old).to_string()),
            None,
        ),
        // `a/` and `b/` are git's prefixes only as a pair.
        (old, new) => match (old.strip_prefix("a/"), new.strip_prefix("b/")) {
            (Some(old), Some(new)) => (Some(old.to_string()), Some(new.to_string())),
            _ => (Some(old.to_string()), Some(new.to_string())),
        },
    };
    let mut at = 2;
    let mut hunks = Vec::new();
    while let Some(line) = lines.get(at) {
        let Some(header) = line.strip_prefix("@@") else {
            break;
        };
        if let Some(counts) = numbers(header) {
            let (hunk, used) = counted_hunk(counts, &lines[at + 1..], hunks.len() + 1)?;
            hunks.push(hunk);
            at += 1 + used;
        } else {
            let (loose, used) = loose_hunks(&lines[at..], |rest| {
                let counted = rest[0].strip_prefix("@@").and_then(numbers).is_some();
                counted || file_header(rest) || rest[0].starts_with("diff --git ")
            })?;
            hunks.extend(loose);
            at += used;
        }
    }
    let all = |op: Op| {
        !hunks.is_empty()
            && hunks
                .iter()
                .all(|hunk: &Hunk| hunk.lines.iter().all(|line| line.0 == op))
    };
    let names = match names {
        (Some(_), new) if unborn(lines[0]) && all(Op::Add) => (None, new),
        (old, Some(_)) if unborn(lines[1]) && all(Op::Remove) => (old, None),
        names => names,
    };
    Ok((names, hunks, at))
}

/// `diff -N` dates a file that isn't there to the start of 1970, in local time.
fn unborn(header: &str) -> bool {
    header
        .split_once('\t')
        .is_some_and(|(_, date)| date.starts_with("1970-01-01 ") || date.starts_with("1969-12-31 "))
}

/// The hunk whose header gave `counts`: exactly that many lines.
fn counted_hunk(
    ((start, old), (_, new)): (Span, Span),
    lines: &[&str],
    number: usize,
) -> Result<(Hunk, usize), String> {
    let mut hunk = Hunk {
        start: Some(start.saturating_sub(1)),
        ..Hunk::default()
    };
    let (mut old_left, mut new_left) = (old, new);
    let mut at = 0;
    while old_left > 0 || new_left > 0 {
        let wrong = || {
            format!(
                "hunk {number} says {old} old and {new} new lines, but its lines don't add up to that. Fix the `@@` header, or write a bare `@@`"
            )
        };
        let line = lines.get(at).ok_or_else(wrong)?;
        push_line(&mut hunk, line).map_err(|_| wrong())?;
        at += 1;
        if line.starts_with("\\ ") {
            continue;
        }
        let (op, _) = hunk.lines.last().ok_or_else(wrong)?;
        if *op != Op::Add {
            old_left = old_left.checked_sub(1).ok_or_else(wrong)?;
        }
        if *op != Op::Remove {
            new_left = new_left.checked_sub(1).ok_or_else(wrong)?;
        }
    }
    if lines.get(at).is_some_and(|line| line.starts_with("\\ ")) {
        no_newline(&mut hunk);
        at += 1;
    }
    if !hunk.changes() {
        return Err(format!(
            "hunk {number} has no `+` or `-` line, so it changes nothing"
        ));
    }
    Ok((hunk, at))
}

fn plain_section(names: Names, hunks: Vec<Hunk>) -> Result<Section, String> {
    match names {
        (None, Some(path)) => added(path, hunks),
        (Some(path), None) => Ok(Section::Delete { path, hunks }),
        (Some(old), Some(path)) if old == path => {
            if hunks.is_empty() {
                return Err(format!("the update of {path} has no changes"));
            }
            let to = None;
            Ok(Section::Update { path, to, hunks })
        }
        (old, new) => Err(format!(
            "the patch names {} and {} for one file. Use the same path twice, or git's `rename from` and `rename to` lines",
            old.unwrap_or_default(),
            new.unwrap_or_default()
        )),
    }
}

fn git_section(git: GitHeader, names: Option<Names>, hunks: Vec<Hunk>) -> Result<Section, String> {
    let agree = |path: &String, to: &String| match &names {
        Some((old, new)) => {
            old.as_ref().is_none_or(|old| old == path) && new.as_ref().is_none_or(|new| new == to)
        }
        None => true,
    };
    let clash = "the patch names two different files for one part";
    match (git.from, git.to) {
        (Some(path), Some(to)) => {
            if !agree(&path, &to) {
                return Err(clash.into());
            }
            let to = Some(to);
            return Ok(Section::Update { path, to, hunks });
        }
        (None, None) => {
            if git.path.as_ref().is_some_and(|path| !agree(path, path)) {
                return Err(clash.into());
            }
        }
        _ => return Err("a rename needs both `rename from` and `rename to`".into()),
    }
    if git.deleted && matches!(names, Some((_, Some(_)))) {
        return Err("the patch both deletes a file and gives its new text".into());
    }
    match (names, git.path) {
        (Some(names), _) => plain_section(names, hunks),
        // An empty file has no `---` line.
        (None, Some(path)) if git.added => added(path, hunks),
        (None, Some(path)) if git.deleted => Ok(Section::Delete { path, hunks }),
        _ => Err("a `diff --git` part changes nothing".into()),
    }
}

fn added(path: String, hunks: Vec<Hunk>) -> Result<Section, String> {
    let mut text = String::new();
    let mut newline = true;
    for hunk in &hunks {
        for (op, line) in &hunk.lines {
            if *op != Op::Add {
                return Err(format!(
                    "{path} is a new file, so every line of it starts with `+`"
                ));
            }
            text.push_str(line);
            text.push('\n');
        }
        newline = hunk.newline_at_end != Some(false);
    }
    if !newline {
        text.pop();
    }
    Ok(Section::Add { path, text })
}

/// A run of lines that a hunk or an edit replaced: which lines it was, and
/// which it is now. Lines are 0-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Site {
    pub(super) old: Range<usize>,
    pub(super) new: Range<usize>,
}

/// Where `line` of a text is after `sites` (in order) changed it.
pub(super) fn carry(line: usize, sites: &[Site]) -> usize {
    let mut moved = line;
    for site in sites.iter().take_while(|site| site.old.start <= line) {
        moved = if line < site.old.end {
            let last = site.new.end.saturating_sub(1).max(site.new.start);
            (site.new.start + line - site.old.start).min(last)
        } else {
            site.new.end + line - site.old.end
        };
    }
    moved
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Patched {
    pub(super) text: String,
    pub(super) sites: Vec<Site>,
    /// 1-based hunks that only fit with fuzz, and how much each took.
    pub(super) fuzzed: Vec<(usize, usize)>,
}

/// Why a hunk has no place, and the lines it looked for when none matched.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unplaced {
    pub(super) why: String,
    pub(super) wanted: Option<String>,
}

/// One line of a file and the bytes that end it (none on a last line).
#[derive(Clone, Copy)]
struct Line<'a> {
    text: &'a str,
    end: &'a str,
    /// Copied from the file, not written by the patch.
    kept: bool,
}

fn split(text: &str) -> Vec<Line<'_>> {
    text.split_inclusive('\n')
        .map(|line| {
            let body = line
                .strip_suffix('\n')
                .map_or(line, |body| body.strip_suffix('\r').unwrap_or(body));
            Line {
                text: body,
                end: &line[body.len()..],
                kept: true,
            }
        })
        .collect()
}

/// `text` with every hunk applied, or why one didn't fit. A BOM, each kept
/// line's own ending and the final newline stay as they were; an added line
/// takes the ending of the line it replaces or follows.
pub(super) fn apply(text: &str, hunks: &[Hunk], fuzz: usize) -> Result<Patched, Unplaced> {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bom = &text[..text.len() - body.len()];
    let file = split(body);
    let crlf = file.iter().filter(|line| line.end == "\r\n").count();
    let usual = if crlf * 2 > file.len() { "\r\n" } else { "\n" };
    let mut out: Vec<Line<'_>> = Vec::with_capacity(file.len());
    let mut sites = Vec::new();
    let mut fuzzed = Vec::new();
    let mut newline = None;
    // First line no hunk has used, and how far the last one was from its
    // header's line number.
    let mut from = 0;
    let mut drift = 0;
    for (i, hunk) in hunks.iter().enumerate() {
        let place = place(&file, hunk, from, drift, fuzz).map_err(|mut err| {
            err.why = format!("hunk {} {}", i + 1, err.why);
            err
        })?;
        if hunk.old_unended && file.last().is_some_and(|line| !line.end.is_empty()) {
            return Err(unplaced(format!(
                "hunk {} doesn't fit: it says the file has no newline at its end, but the file has one.",
                i + 1
            )));
        }
        if place.fuzz > 0 {
            fuzzed.push((i + 1, place.fuzz));
        }
        if let Some(start) = hunk.start {
            drift = place.at as isize - (start + place.lines.start) as isize;
        }
        out.extend(&file[from..place.at]);
        from = place.at;
        let mut ends = VecDeque::new();
        // The open run of changes: its first old and new line.
        let mut open: Option<(usize, usize)> = None;
        let run = |(old, new): (usize, usize), from, now| Site {
            old: old..from,
            new: new..now,
        };
        for (op, text) in &hunk.lines[place.lines] {
            if *op == Op::Keep {
                sites.extend(open.take().map(|start| run(start, from, out.len())));
                ends.clear();
            } else {
                open.get_or_insert((from, out.len()));
            }
            match op {
                Op::Keep => {
                    out.push(file[from]);
                    from += 1;
                }
                Op::Remove => {
                    ends.push_back(file[from].end);
                    from += 1;
                }
                Op::Add => {
                    let near = [
                        ends.pop_front(),
                        out.last().map(|line| line.end),
                        file.get(from).map(|line| line.end),
                    ];
                    let end = near.into_iter().flatten().find(|end| !end.is_empty());
                    out.push(Line {
                        text,
                        end: end.unwrap_or(usual),
                        kept: false,
                    });
                }
            }
        }
        sites.extend(open.map(|start| run(start, from, out.len())));
        if hunk.newline_at_end.is_some() && from != file.len() {
            return Err(unplaced(format!(
                "hunk {} says the file ends there, but the file goes on.",
                i + 1
            )));
        }
        newline = hunk.newline_at_end.or(newline);
    }
    out.extend(&file[from..]);
    let ended = file.last().is_none_or(|line| !line.end.is_empty());
    if let Some((last, rest)) = out.split_last_mut() {
        for line in rest.iter_mut().filter(|line| line.end.is_empty()) {
            line.end = usual;
        }
        let newline = newline.or((!last.kept).then_some(ended));
        match newline {
            Some(true) if last.end.is_empty() => last.end = usual,
            Some(false) => last.end = "",
            _ => {}
        }
    }
    let mut text = bom.to_string();
    for line in &out {
        text.push_str(line.text);
        text.push_str(line.end);
    }
    Ok(Patched {
        text,
        sites,
        fuzzed,
    })
}

struct Place {
    /// The file line the hunk's first used line sits on.
    at: usize,
    /// The hunk lines used: all of them, less what fuzz left out.
    lines: Range<usize>,
    fuzz: usize,
}

fn place(
    file: &[Line<'_>],
    hunk: &Hunk,
    from: usize,
    drift: isize,
    fuzz: usize,
) -> Result<Place, Unplaced> {
    let kept = |line: &&(Op, String)| line.0 == Op::Keep;
    let head = hunk.lines.iter().take_while(kept).count();
    let tail = hunk.lines.iter().rev().take_while(kept).count();
    let mut first_miss = None;
    for used in 0..=fuzz {
        let lines = used.min(head)..hunk.lines.len() - used.min(tail);
        let old: Vec<&str> = hunk.lines[lines.clone()]
            .iter()
            .filter(|(op, _)| *op != Op::Add)
            .map(|(_, text)| text.as_str())
            .collect();
        if used > 0 && old.is_empty() {
            break;
        }
        let hint = hunk
            .start
            .and_then(|start| (start + lines.start).checked_add_signed(drift));
        let below = hunk.lines.len() - lines.end;
        match find(file, hunk, &old, from, hint, below) {
            Ok(at) => {
                return Ok(Place {
                    at,
                    lines,
                    fuzz: used,
                })
            }
            // Fewer lines can only match in more places.
            Err(miss) if miss.wanted.is_none() => return Err(first_miss.unwrap_or(miss)),
            Err(miss) => {
                first_miss.get_or_insert(miss);
            }
        }
    }
    Err(first_miss.unwrap_or_else(|| missing(hunk, from)))
}

fn missing(hunk: &Hunk, from: usize) -> Unplaced {
    let below = if from > 0 {
        " below the hunk before it"
    } else {
        ""
    };
    Unplaced {
        why: format!("doesn't fit: its context and `-` lines are not in the file{below}."),
        wanted: Some(hunk.old().collect::<Vec<_>>().join("\n")),
    }
}

fn unplaced(why: String) -> Unplaced {
    Unplaced { why, wanted: None }
}

/// Line numbers named at most when a hunk fits in several places.
const MAX_PLACES_NAMED: usize = 10;

/// The one place at or below `from` where the file holds `old`. Fuzz left out
/// `below` lines after it.
fn find(
    file: &[Line<'_>],
    hunk: &Hunk,
    old: &[&str],
    from: usize,
    hint: Option<usize>,
    below: usize,
) -> Result<usize, Unplaced> {
    let fits = |at: usize| {
        at >= from
            && file
                .get(at..at.saturating_add(old.len()))
                .is_some_and(|have| have.iter().zip(old).all(|(line, old)| line.text == *old))
    };
    let anchor = anchor(file, hunk, from)?;
    if old.is_empty() {
        // Added lines alone say nothing about where they go.
        return if hunk.at_end || file.is_empty() {
            Ok(file.len())
        } else if let Anchor::At(at) = anchor {
            Ok(at + 1)
        } else {
            Err(unplaced(
                "has only `+` lines, so it doesn't say where they go. Add the lines around them, an `@@` line to add below, or `*** End of File`.".into(),
            ))
        };
    }
    if hunk.at_end {
        let at = file
            .len()
            .checked_sub(old.len() + below)
            .filter(|at| fits(*at));
        return at.ok_or_else(|| missing(hunk, from));
    }
    if let Some(at) = hint.filter(|at| fits(*at)) {
        return Ok(at);
    }
    if let Anchor::At(anchor) = anchor {
        return (anchor..file.len())
            .find(|at| fits(*at))
            .ok_or_else(|| missing(hunk, from));
    }
    let places: Vec<usize> = (from..file.len())
        .filter(|at| fits(*at))
        .take(MAX_PLACES_NAMED + 1)
        .collect();
    match places.as_slice() {
        [] => Err(missing(hunk, from)),
        [at] => Ok(*at),
        many => {
            let named: Vec<String> = many
                .iter()
                .take(MAX_PLACES_NAMED)
                .map(|at| (at + 1).to_string())
                .collect();
            let more = if many.len() > MAX_PLACES_NAMED {
                ", …"
            } else {
                ""
            };
            Err(unplaced(format!(
                "fits in more than one place (lines {}{more}). Add more context lines, or an `@@` line that names the function around it.",
                named.join(", ")
            )))
        }
    }
}

enum Anchor {
    /// The hunk goes at or below this line.
    At(usize),
    /// There is none, or it picks no single line below the hunk before.
    Open,
}

/// The line that the hunk's `@@` texts lead to, spacing at the ends aside.
fn anchor(file: &[Line<'_>], hunk: &Hunk, from: usize) -> Result<Anchor, Unplaced> {
    let mut at = from;
    let mut sure = !hunk.anchors.is_empty();
    for (i, name) in hunk.anchors.iter().enumerate() {
        let is = |at: &usize| file[*at].text.trim() == name;
        let mut hits = (at..file.len()).filter(is);
        match hits.next() {
            Some(hit) if i > 0 || hits.next().is_none() => at = hit,
            Some(_) => sure = false,
            // Two hunks in one function may both name it.
            None if i == 0 && (0..from).any(|at| is(&at)) => sure = false,
            None => {
                return Err(unplaced(format!(
                    "has `@@ {name}`, and no line there is exactly that."
                )))
            }
        }
    }
    Ok(if sure { Anchor::At(at) } else { Anchor::Open })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hunks(patch: &str) -> Vec<Hunk> {
        match parse(patch).unwrap().pop().unwrap() {
            Section::Update { hunks, .. } | Section::Delete { hunks, .. } => hunks,
            Section::Add { .. } => panic!("an added file has no hunks"),
        }
    }

    /// `body` as the hunks of one update, applied to `text`.
    fn update(text: &str, body: &str, fuzz: usize) -> Result<Patched, String> {
        let patch = format!("*** Begin Patch\n*** Update File: f\n{body}\n*** End Patch");
        apply(text, &hunks(&patch), fuzz).map_err(|err| err.why)
    }

    fn text(done: Result<Patched, String>) -> String {
        done.unwrap().text
    }

    #[test]
    fn reads_every_part_of_the_begin_patch_format() {
        let sections = parse(
            "*** Begin Patch\n*** Add File: a.txt\n+one\n+\n*** Delete File: b.txt\n*** Update File: c.txt\n*** Move to: d/c.txt\n@@ fn x() {\n-old\n+new\n*** End Patch\n",
        )
        .unwrap();
        assert_eq!(
            sections,
            [
                Section::Add {
                    path: "a.txt".into(),
                    text: "one\n\n".into()
                },
                Section::Delete {
                    path: "b.txt".into(),
                    hunks: vec![]
                },
                Section::Update {
                    path: "c.txt".into(),
                    to: Some("d/c.txt".into()),
                    hunks: vec![Hunk {
                        anchors: vec!["fn x() {".into()],
                        lines: vec![(Op::Remove, "old".into()), (Op::Add, "new".into())],
                        ..Hunk::default()
                    }]
                },
            ]
        );
    }

    #[test]
    fn reads_a_git_diff_with_an_added_a_deleted_and_a_renamed_file() {
        let sections = parse(
            "diff --git a/new.txt b/new.txt\nnew file mode 100644\nindex 0000000..5626abf\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+one\n\\ No newline at end of file\ndiff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\ndiff --git a/a b.txt b/a b.txt\nnew file mode 100644\ndiff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n",
        )
        .unwrap();
        assert_eq!(
            sections[0],
            Section::Add {
                path: "new.txt".into(),
                text: "one".into()
            }
        );
        assert!(matches!(
            &sections[1],
            Section::Delete { path, hunks } if path == "gone.txt" && hunks.len() == 1
        ));
        assert_eq!(
            sections[2..],
            [
                Section::Add {
                    path: "a b.txt".into(),
                    text: String::new()
                },
                Section::Update {
                    path: "old.rs".into(),
                    to: Some("new.rs".into()),
                    hunks: vec![]
                },
            ]
        );
    }

    #[test]
    fn a_prefix_is_stripped_only_as_a_pair() {
        let path = |patch: &str| match parse(patch).unwrap().remove(0) {
            Section::Update { path, .. } => path,
            other => panic!("not an update: {other:?}"),
        };
        assert_eq!(path("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n"), "x");
        assert_eq!(path("--- a/x\n+++ a/x\n@@ -1 +1 @@\n-a\n+b\n"), "a/x");
        assert_eq!(
            path("--- x\t2026-01-01\n+++ x\t2026-01-02\n@@ -1 +1 @@\n-a\n+b\n"),
            "x"
        );
    }

    #[test]
    fn refuses_what_it_cannot_do_and_says_why() {
        for (patch, why) in [
            ("", "the patch is empty"),
            ("hello\n", "neither format"),
            ("*** Begin Patch\n*** End Patch", "changes no file"),
            ("*** Begin Patch\n*** Delete File: a", "may be cut off"),
            ("*** Begin Patch\n*** Update File: a\n*** End Patch", "no changes"),
            ("*** Begin Patch\n*** Update File: a\n same\n*** End Patch", "changes nothing"),
            ("*** Begin Patch\n*** Update File: a\n-x\n?y\n*** End Patch", "starts with none of"),
            ("*** Begin Patch\n*** Add File: a\nx\n*** End Patch", "is not a patch line"),
            ("*** Begin Patch\n*** Add File:\n+x\n*** End Patch", "names no file"),
            ("--- a/x\n+++ b/x\n@@ -1,2 +1,1 @@\n-a\n+b\n", "don't add up"),
            ("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n+c\n", "line counts"),
            ("--- a/x\n+++ b/y\n@@ -1 +1 @@\n-a\n+b\n", "names x and y"),
            ("diff --git a/x b/x\nold mode 100644\nnew mode 100755\n", "file modes"),
            ("diff --git a/x b/x\nnew file mode 120000\n--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+y\n", "not links"),
            ("diff --git a/x b/x\nindex 1..2\nBinary files a/x and b/x differ\n", "binary"),
            ("diff --git a/x b/y\ncopy from x\ncopy to y\n", "doesn't copy"),
        ] {
            let err = parse(patch).unwrap_err();
            assert!(err.contains(why), "{patch:?} gave {err:?}, not {why:?}");
        }
    }

    #[test]
    fn a_hunk_lands_where_its_lines_match_exactly() {
        assert_eq!(
            text(update("a\nb\nc\n", " a\n-b\n+B\n+B2\n c", 0)),
            "a\nB\nB2\nc\n"
        );
        // Spacing counts.
        assert!(update("a\n  b\nc\n", " a\n-b\n+B\n c", 0).is_err());
        // The second hunk looks below the first.
        assert_eq!(
            text(update("x\n1\nx\n2\n", "@@\n-x\n+y\n 1\n@@\n-x\n+z\n 2", 0)),
            "y\n1\nz\n2\n"
        );
        assert_eq!(
            update("1\n2\n", "@@\n-2\n+b\n@@\n-1\n+a", 0).unwrap_err(),
            "hunk 2 doesn't fit: its context and `-` lines are not in the file below the hunk before it."
        );
    }

    #[test]
    fn a_hunk_that_fits_twice_is_refused_until_something_picks_one() {
        let file = "fn a() {\n  x\n}\nfn b() {\n  x\n}\n";
        let err = update(file, "-  x\n+  y", 0).unwrap_err();
        assert!(err.contains("more than one place (lines 2, 5)"), "{err}");
        assert_eq!(
            text(update(file, "@@ fn b() {\n-  x\n+  y", 0)),
            "fn a() {\n  x\n}\nfn b() {\n  y\n}\n"
        );
        assert_eq!(
            text(update(file, "@@ -5,1 +5,1 @@\n-  x\n+  y", 0)),
            "fn a() {\n  x\n}\nfn b() {\n  y\n}\n"
        );
        let err = update(file, "@@ fn c() {\n-  x\n+  y", 0).unwrap_err();
        assert!(err.contains("`@@ fn c() {`"), "{err}");
        // An anchor that is there twice picks nothing.
        let twice = "t\n1\nt\n1\n";
        let err = update(twice, "@@ t\n-1\n+2", 0).unwrap_err();
        assert!(err.contains("lines 2, 4"), "{err}");
    }

    #[test]
    fn two_hunks_may_name_the_same_function() {
        assert_eq!(
            text(update(
                "fn a() {\n1\n2\n3\n}\n",
                "@@ fn a() {\n-1\n+one\n@@ fn a() {\n-3\n+three",
                0
            )),
            "fn a() {\none\n2\nthree\n}\n"
        );
    }

    #[test]
    fn added_lines_alone_need_a_place() {
        let err = update("a\nb\n", "+x", 0).unwrap_err();
        assert!(err.contains("only `+` lines"), "{err}");
        assert_eq!(text(update("a\nb\n", "@@ a\n+x", 0)), "a\nx\nb\n");
        assert_eq!(
            text(update("a\nb\n", "+x\n*** End of File", 0)),
            "a\nb\nx\n"
        );
        assert_eq!(text(update("", "+x", 0)), "x\n");
    }

    #[test]
    fn end_of_file_only_matches_the_last_lines() {
        assert_eq!(
            text(update("a\nb\na\n", "-a\n+z\n*** End of File", 0)),
            "a\nb\nz\n"
        );
        assert!(update("a\nb\n", "-a\n+z\n*** End of File", 0).is_err());
    }

    #[test]
    fn fuzz_only_works_when_asked_for_and_is_reported() {
        let file = "one\ntwo\nthree\nfour\n";
        let patch = " ONE\n two\n-three\n+3\n four";
        assert!(update(file, patch, 0).is_err());
        let done = update(file, patch, 1).unwrap();
        assert_eq!(done.text, "one\ntwo\n3\nfour\n");
        assert_eq!(done.fuzzed, [(1, 1)]);
        // An exact fit uses none, whatever is allowed.
        let done = update(file, " two\n-three\n+3", 3).unwrap();
        assert_eq!(done.fuzzed, []);
        // A line to remove is never fuzzed away.
        assert!(update(file, " two\n-THREE\n+3\n four", 3).is_err());
        // Nor are all the lines around added ones.
        assert!(update(file, " ONE\n+new\n TWO", 3).is_err());
    }

    #[test]
    fn fuzz_that_leaves_two_places_is_refused() {
        let err = update("a\nx\nb\nx\n", " c\n-x\n+y", 1).unwrap_err();
        assert!(err.contains("doesn't fit"), "{err}");
    }

    #[test]
    fn line_endings_bom_and_the_final_newline_stay() {
        assert_eq!(
            text(update("\u{feff}a\r\nb\r\nc\r\n", "-a\n+A\n+A2\n b", 0)),
            "\u{feff}A\r\nA2\r\nb\r\nc\r\n"
        );
        // Mixed endings: only the changed line is written, with its own ending.
        assert_eq!(text(update("a\nb\r\nc\n", "-b\n+B", 0)), "a\nB\r\nc\n");
        assert_eq!(text(update("a\nb", "-b\n+B", 0)), "a\nB");
        assert_eq!(text(update("a\nb", " b\n+c", 0)), "a\nb\nc");
        assert_eq!(text(update("a\nb", "-b", 0)), "a\n");
    }

    #[test]
    fn no_newline_marks_are_followed() {
        let patch = |body: &str| hunks(&format!("--- a/f\n+++ b/f\n{body}"));
        let adds = patch("@@ -1 +1 @@\n-a\n\\ No newline at end of file\n+a\n");
        assert_eq!(apply("a", &adds, 0).unwrap().text, "a\n");
        let drops = patch("@@ -1 +1 @@\n-a\n+a\n\\ No newline at end of file\n");
        assert_eq!(apply("a\n", &drops, 0).unwrap().text, "a");
    }

    #[test]
    fn a_shifted_hunk_moves_the_ones_after_it() {
        let file = "new\nnew\na\nb\na\nb\n";
        // Written for a file without the two new lines.
        let diff = "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n-a\n+A\n b\n@@ -3,2 +3,2 @@\n a\n-b\n+B\n";
        let err = apply(file, &hunks(diff), 0).unwrap_err().why;
        assert!(err.contains("lines 3, 5"), "{err}");
        let file = "new\nnew\na\nc\na\nb\na\nb\n";
        let diff = "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n-a\n+A\n c\n@@ -5,2 +5,2 @@\n a\n-b\n+B\n";
        assert_eq!(
            apply(file, &hunks(diff), 0).unwrap().text,
            "new\nnew\nA\nc\na\nb\na\nB\n"
        );
    }

    #[test]
    fn carry_follows_lines_through_later_changes() {
        // Line 2 became three lines; line 5 was removed.
        let sites = [
            Site {
                old: 2..3,
                new: 2..5,
            },
            Site {
                old: 5..6,
                new: 7..7,
            },
        ];
        let moved: Vec<usize> = [0, 2, 3, 5, 6].map(|line| carry(line, &sites)).into();
        assert_eq!(moved, [0, 2, 5, 7, 7]);
    }

    #[test]
    fn a_unified_diff_never_drops_a_line_it_does_not_know() {
        let file = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(parse(file).unwrap().len(), 1);
        for line in [
            "*** Delete File: z",
            " *** Delete File: z",
            "and z too",
            "-- ",
            "-- \n*** Delete File: z",
            "-- \n+- new",
            "-- \n2.43.0",
            "-c",
            "\\section{New}",
            "Only in new: n.txt",
            "Binary files a/b.bin and b/b.bin differ",
            "rename from z\nrename to y",
            "diff -ruN a/new b/new",
        ] {
            for patch in [format!("{file}{line}\n"), format!("{line}\n{file}")] {
                assert!(parse(&patch).is_err(), "{patch}");
            }
        }
        let two = format!(
            "diff -u a/g b/g\n{}\ndiff -u a/x b/x\n{file}",
            file.replace('x', "g")
        );
        assert_eq!(parse(&two).unwrap().len(), 2);
    }

    #[test]
    fn a_mail_or_a_shown_commit_may_have_its_message_first() {
        let id = "0123456789012345678901234567890123456789";
        let git = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
        let mail =
            format!("From {id} Mon Sep 17 00:00:00 2001\nSubject: x\n\n---\n x | 2 +-\n\n{git}");
        assert_eq!(parse(&format!("{mail}-- \n2.43.0\n\n")).unwrap().len(), 1);
        assert_eq!(
            parse(&format!("commit {id}\n\n    x\n\n{git}"))
                .unwrap()
                .len(),
            1
        );
        assert!(parse(&format!("{mail}-- \n*** Delete File: z\n")).is_err());
        let err = parse(&format!("{mail}-- \n2.43.0\n\n{mail}")).unwrap_err();
        assert_eq!(
            err,
            "the patch holds more than one commit; send them one at a time"
        );
    }

    #[test]
    fn diff_n_adds_and_deletes_whole_files() {
        let gone = "1970-01-01 00:00:00.000000000 +0000";
        let patch = format!("--- a/x\t2026-01-02 03:04:05.000000000 +0000\n+++ b/x\t{gone}\n@@ -1 +0,0 @@\n-a\n--- a/y\t{gone}\n+++ b/y\t2026-01-02 03:04:05.000000000 +0000\n@@ -0,0 +1 @@\n+b\n");
        let sections = parse(&patch).unwrap();
        assert!(matches!(&sections[0], Section::Delete { path, .. } if path == "x"));
        assert_eq!(
            sections[1],
            Section::Add {
                path: "y".into(),
                text: "b\n".into()
            }
        );
    }

    #[test]
    fn names_that_disagree_and_changed_line_endings_are_refused() {
        let err = parse("diff --git a/x b/y\nrename from x\nrename to y\n--- a/p\n+++ b/y\n@@ -1 +1 @@\n-a\n+b\n").unwrap_err();
        assert_eq!(err, "the patch names two different files for one part");
        let err =
            parse("diff --git a/x b/y\nrename from z\nrename from x\nrename to y\n").unwrap_err();
        assert_eq!(err, "the patch gives a second name for z");
        let err = parse("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\r\n+a\n").unwrap_err();
        assert!(err.contains("different line endings"), "{err}");
        // Each file has its own endings.
        let two =
            "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n--- a/w\n+++ b/w\n@@ -1 +1,2 @@\n w\r\n+v\r\n";
        assert_eq!(parse(two).unwrap().len(), 2);
        let hidden =
            "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n--- a/w\n+++ b/w\n@@ -1 +1 @@\n-w\r\n+w\n";
        assert!(parse(hidden).is_err());
        let both =
            "diff --git a/x b/x\ndeleted file mode 100644\n--- a/x\n+++ b/x\n@@ -1 +0,0 @@\n-a\n";
        assert!(parse(both).unwrap_err().contains("both deletes"));
        let early = "--- a/x\n+++ b/x\n@@\n-k\n+K\n\\ No newline at end of file\n l\n";
        assert!(parse(early)
            .unwrap_err()
            .contains("after the end of the file"));
        // A cut-off hunk is refused after a bare `@@` too.
        let cut = "--- a/x\n+++ b/x\n@@\n-a\n+b\n@@ -5,2 +5,2 @@\n-c\n+d\n";
        assert!(parse(cut).unwrap_err().contains("don't add up"));
    }

    #[test]
    fn a_removed_dash_line_is_not_a_signature() {
        let mut sections = parse("--- a/f\n+++ b/f\n@@\n-x\n+X\n-- \n").unwrap();
        let Section::Update { hunks, .. } = sections.remove(0) else {
            panic!("not an update");
        };
        assert!(apply("X\n", &hunks, 0).is_err());
        let mut sections = parse("--- a/f\n+++ b/f\n@@\n-x\n-- \n+X\n").unwrap();
        let Section::Update { hunks, .. } = sections.remove(0) else {
            panic!("not an update");
        };
        assert_eq!(apply("x\n- \ny\n", &hunks, 0).unwrap().text, "X\ny\n");
    }

    #[test]
    fn a_no_newline_mark_the_file_does_not_bear_out_is_a_miss() {
        let mark = "\\ No newline at end of file";
        let err = update("a\nb\n", &format!("-a\n+A\n b\n{mark}"), 0).unwrap_err();
        assert!(err.contains("the file has one"), "{err}");
        let err = update("x\n", &format!("+a\n{mark}"), 0).unwrap_err();
        assert!(err.contains("only `+` lines"), "{err}");
        let err = update("k\nl\n", &format!("@@ k\n+m\n{mark}"), 0).unwrap_err();
        assert!(err.contains("the file goes on"), "{err}");
        assert_eq!(
            text(update("a\nb", &format!("-a\n+A\n b\n{mark}"), 0)),
            "A\nb"
        );
    }
}
