//! `apply_patch`: a whole patch, across files, or nothing. The parsing and
//! matching is in [`super::patch`]; this plans the change of each file and
//! hands them to [`super::file_ops::commit`].

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::file_ops::{self, Change, APPLY_PATCH};
use super::lock::with_file_locks;
use super::patch::{self, carry, Hunk, Section, Site};
use super::read_file::check_edit_size;
use super::search_replace::{changed_lines, closest, file_lines, load, utf8, Missed};
use super::{ToolErrorKind, ToolOutput};

/// Most outer context lines a call may let differ, as `patch` allows.
const MAX_FUZZ: u64 = 3;
/// Files whose changed lines the answer shows.
const MAX_SHOWN: usize = 3;

pub(super) fn schema() -> Value {
    json!({
        "type": "function",
        "name": APPLY_PATCH,
        "description": "Apply a patch to one or more files: change, add, delete or move them. All of it applies or none does. Takes a unified diff, or this format:\n*** Begin Patch\n*** Update File: src/a.rs\n*** Move to: src/b.rs\n@@ fn main() {\n context line\n-old line\n+new line\n*** Add File: notes.txt\n+first line\n*** Delete File: old.txt\n*** End Patch\n`*** Move to:` and the text after `@@` are optional. Context and `-` lines must match the file exactly and fit in one place; below an `@@` line with text, the first place that fits is used.",
        "parameters": {
            "type": "object",
            "properties": {
                "patch": {"type": "string", "description": "The whole patch."},
                "fuzz": {"type": "integer", "minimum": 0, "maximum": MAX_FUZZ, "description": "How many of the first and last context lines of a hunk may differ from the file. Default 0: every line must match."}
            },
            "required": ["patch"],
            "additionalProperties": false
        }
    })
}

pub(super) fn run(workspace: &Path, session: Option<&str>, args: &Value) -> ToolOutput {
    match apply(workspace, session, args) {
        Ok(text) => ToolOutput::ok(text),
        Err(missed) => missed.into_output(),
    }
}

fn bad(why: String) -> Missed {
    Missed::kind(
        why,
        ToolErrorKind::BadArguments,
        "Nothing was changed. Fix the patch and send it again.",
    )
}

/// `fuzz` as the call gives it. Anything but a whole number in range is
/// refused, so a typo never loosens the match.
fn fuzz(args: &Value) -> Result<usize, Missed> {
    match args.get("fuzz") {
        None | Some(Value::Null) => Ok(0),
        Some(value) => value
            .as_u64()
            .filter(|fuzz| *fuzz <= MAX_FUZZ)
            .map(|fuzz| fuzz as usize)
            .ok_or_else(|| bad(format!("fuzz must be a whole number from 0 to {MAX_FUZZ}"))),
    }
}

/// A [`Section`] with its paths resolved.
struct Part {
    raw: String,
    path: PathBuf,
    /// The new path of a move, as written and resolved.
    to: Option<(String, PathBuf)>,
    what: What,
}

enum What {
    Add(String),
    Delete(Vec<Hunk>),
    Update(Vec<Hunk>),
}

fn resolve(workspace: &Path, section: Section) -> Result<Part, Missed> {
    let at = |raw: &str, missed: Missed| missed.because(&format!("{raw}: "));
    let named = |raw: &str| file_ops::named(workspace, raw).map_err(|missed| at(raw, missed));
    Ok(match section {
        Section::Add { path: raw, text } => Part {
            path: named(&raw)?,
            raw,
            to: None,
            what: What::Add(text),
        },
        Section::Delete { path: raw, hunks } => Part {
            path: named(&raw)?,
            raw,
            to: None,
            what: What::Delete(hunks),
        },
        Section::Update {
            path: raw,
            to: Some(to),
            hunks,
        } => Part {
            path: named(&raw)?,
            to: Some((to.clone(), named(&to)?)),
            raw,
            what: What::Update(hunks),
        },
        Section::Update {
            path: raw,
            to: None,
            hunks,
        } => Part {
            path: file_ops::target(workspace, &raw).map_err(|missed| at(&raw, missed))?,
            raw,
            to: None,
            what: What::Update(hunks),
        },
    })
}

/// What happened to one file, for the answer.
struct Report {
    line: String,
    /// The file and its changed places, when it was edited.
    edited: Option<(PathBuf, Vec<Site>)>,
}

fn apply(workspace: &Path, session: Option<&str>, args: &Value) -> Result<String, Missed> {
    let fuzz = fuzz(args)?;
    let sections = patch::parse(file_ops::patch_text(args)).map_err(bad)?;
    let parts = sections
        .into_iter()
        .map(|section| resolve(workspace, section))
        .collect::<Result<Vec<_>, _>>()?;
    let paths = parts
        .iter()
        .flat_map(|part| std::iter::once(&part.path).chain(part.to.as_ref().map(|(_, to)| to)))
        .map(PathBuf::as_path);
    let (changes, reports) = with_file_locks(paths, || {
        let (changes, reports) = plan(workspace, session, &parts, fuzz)?;
        file_ops::commit(workspace, session, &changes)?;
        Ok::<_, Missed>((changes, reports))
    })?;
    file_ops::after_commit(workspace, &changes);
    let mut out = String::from("patch applied\n");
    let mut left = 0;
    for (change, report) in changes.iter().zip(&reports) {
        out.push_str(&report.line);
        out.push('\n');
        let (Change::Write { new, .. } | Change::Move { new: Some(new), .. }) = change else {
            continue;
        };
        let Some((path, sites)) = &report.edited else {
            continue;
        };
        if left < MAX_SHOWN {
            let shown = changed_lines(&String::from_utf8_lossy(new), sites);
            out.push_str(&file_lines(workspace, path, &shown));
        }
        left += 1;
    }
    Ok(out)
}

/// Work out every file's change in memory, in the patch's order.
fn plan(
    workspace: &Path,
    session: Option<&str>,
    parts: &[Part],
    fuzz: usize,
) -> Result<(Vec<Change>, Vec<Report>), Missed> {
    let mut changes: Vec<Change> = Vec::new();
    let mut reports: Vec<Report> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        // Several updates of one file add up. Any other mix is ambiguous.
        let plain = |part: &Part| part.to.is_none() && matches!(part.what, What::Update(_));
        let touches = |other: &&Part| {
            let ends = |part: &Part| [Some(part.path.clone()), part.to.clone().map(|(_, to)| to)];
            let mine = ends(part);
            ends(other)
                .iter()
                .flatten()
                .any(|path| mine.contains(&Some(path.clone())))
        };
        let same_file = part.to.as_ref().is_some_and(|(_, to)| *to == part.path);
        let clash = parts[..i]
            .iter()
            .filter(touches)
            .any(|other| !(plain(other) && plain(part)));
        if same_file {
            return Err(file_ops::same_file(&part.raw));
        }
        if clash {
            return Err(bad(format!(
                "{}: the patch names this file in two parts that don't go together",
                part.raw
            )));
        }
        // Some refusals already start with the file's name.
        let at = |missed: Missed| match missed.why.starts_with(&part.raw) {
            true => missed,
            false => missed.because(&format!("{}: ", part.raw)),
        };
        plan_part(workspace, session, part, fuzz, &mut changes, &mut reports).map_err(at)?;
    }
    Ok((changes, reports))
}

fn plan_part(
    workspace: &Path,
    session: Option<&str>,
    part: &Part,
    fuzz: usize,
    changes: &mut Vec<Change>,
    reports: &mut Vec<Report>,
) -> Result<(), Missed> {
    let Part {
        raw,
        path,
        to,
        what,
    } = part;
    match what {
        What::Add(text) => {
            file_ops::check_free(path, raw)?;
            let stored = crate::memory::redact_model_text(path, text);
            check_edit_size(stored.len() as u64)?;
            let note = secrets_note(stored != *text);
            changes.push(Change::Write {
                path: path.clone(),
                old: None,
                new: stored.into_bytes(),
            });
            reports.push(Report {
                line: format!("added {raw}{note}"),
                edited: None,
            });
        }
        What::Delete(hunks) => {
            let old = load(session, path, raw)?;
            if !hunks.is_empty() {
                let text = utf8(old.clone())?;
                let rest = fit(workspace, path, &text, hunks, fuzz)?.text;
                if !rest.trim_start_matches('\u{feff}').is_empty() {
                    return Err(changed("the file holds more than the patch deletes"));
                }
            }
            changes.push(Change::Remove {
                path: path.clone(),
                old,
            });
            reports.push(Report {
                line: format!("deleted {raw}"),
                edited: None,
            });
        }
        What::Update(hunks) => {
            let home = to.as_ref().map_or(path, |(_, to)| to);
            let mut hunks = hunks.clone();
            let redacted = redact(home, &mut hunks);
            let earlier = changes.iter().position(
                |change| matches!(change, Change::Write { path: had, .. } if had == path),
            );
            let (old, text) = match earlier.map(|at| &changes[at]) {
                Some(Change::Write { old, new, .. }) => (old.clone(), utf8(new.clone())?),
                _ => {
                    let old = load(session, path, raw)?;
                    // A move alone takes any file, text or not.
                    let text = if hunks.is_empty() {
                        String::new()
                    } else {
                        utf8(old.clone())?
                    };
                    (Some(old), text)
                }
            };
            let done = fit(workspace, path, &text, &hunks, fuzz)?;
            check_edit_size(done.text.len() as u64)?;
            let mut note = secrets_note(redacted).to_string();
            for (hunk, used) in &done.fuzzed {
                note.push_str(&format!(" (hunk {hunk} used fuzz {used})"));
            }
            let mut sites = done.sites;
            if let Some(at) = earlier {
                let Some((_, had)) = reports[at].edited.take() else {
                    return Err(Missed::from("the file changed twice".to_string()));
                };
                let moved = had.into_iter().map(|site| Site {
                    new: carry(site.new.start, &sites)
                        ..carry(site.new.end.saturating_sub(1), &sites).saturating_add(1),
                    ..site
                });
                let mut all: Vec<Site> = moved.collect();
                all.append(&mut sites);
                all.sort_by_key(|site| site.new.start);
                reports[at].line.push_str(&note);
                reports[at].edited = Some((path.clone(), all));
                changes[at] = Change::Write {
                    path: path.clone(),
                    old,
                    new: done.text.into_bytes(),
                };
                return Ok(());
            }
            let old = old.unwrap_or_default();
            let edited = (!hunks.is_empty()).then(|| (home.clone(), sites));
            let new = done.text.into_bytes();
            let (line, change) = match to {
                Some((to_raw, to)) => {
                    file_ops::check_free(to, to_raw)?;
                    let new = (!hunks.is_empty()).then_some(new);
                    file_ops::check_no_secrets(to, to_raw, new.as_ref().unwrap_or(&old))?;
                    let change = Change::Move {
                        from: path.clone(),
                        to: to.clone(),
                        old,
                        new,
                    };
                    (format!("renamed {raw} to {to_raw}{note}"), change)
                }
                None => {
                    let change = Change::Write {
                        path: path.clone(),
                        old: Some(old),
                        new,
                    };
                    (format!("updated {raw}{note}"), change)
                }
            };
            changes.push(change);
            reports.push(Report { line, edited });
        }
    }
    Ok(())
}

fn secrets_note(redacted: bool) -> &'static str {
    if redacted {
        " (secrets redacted)"
    } else {
        ""
    }
}

fn changed(why: impl Into<String>) -> Missed {
    Missed::kind(
        why,
        ToolErrorKind::StaleOrConflict,
        "Nothing was changed. Read the file again with read_file, then write the patch from what is there now.",
    )
}

/// `text` with `hunks` applied; a miss shows the closest lines.
fn fit(
    workspace: &Path,
    path: &Path,
    text: &str,
    hunks: &[Hunk],
    fuzz: usize,
) -> Result<patch::Patched, Missed> {
    patch::apply(text, hunks, fuzz).map_err(|unplaced| {
        let mut missed = changed(unplaced.why);
        if let Some(wanted) = unplaced.wanted {
            let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().collect();
            let (head, near) = closest(&lines, &wanted).unwrap_or_default();
            missed.why.push_str(&head);
            missed.near = near;
        }
        missed.fenced(workspace, path)
    })
}

/// Take secrets out of the lines a patch adds to a `MEMORY.md`. True when
/// there were some.
fn redact(path: &Path, hunks: &mut [Hunk]) -> bool {
    let mut held = false;
    for hunk in hunks {
        held |= hunk.rewrite_added(|text| crate::memory::redact_model_text(path, text));
    }
    held
}
