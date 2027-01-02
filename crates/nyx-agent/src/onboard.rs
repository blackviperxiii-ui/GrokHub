//! Get to know you, on disk: the progress file, the three memory files and,
//! when AMR is on, the Personal rows. The desktop app and the cabin both call
//! this, so the two stay in sync. Drafts come from
//! `nyx_core::onboard_identity`; nothing here guesses at the person.

use std::path::{Path, PathBuf};

use nyx_core::amr::PersonalGroup;
use nyx_core::onboard_identity::{self as oi, Answers, Drafts, Existing, Progress, Stage, Step};
use nyx_core::openclaw::{
    default_ide_roots, default_openclaw_paths, import_dest, import_memory_file, is_core,
    is_ide_importable, is_openclaw_workspace, merge_imported_memory, preview_mcp_json,
    preview_skill_md, ImportedMcpPreview, ImportedSkillPreview,
};
use serde::Serialize;

use crate::identity;

/// The three files, in the order Review shows them.
pub const FILES: [&str; 3] = ["USER.md", "SOUL.md", "MEMORY.md"];

/// Bigger than this is not a notes file; it is neither read nor replaced.
const FILE_CAP: u64 = 1024 * 1024;

/// The most workspace files one import reads.
pub const IMPORT_MAX: usize = 64;

/// What Save did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    /// The files whose text changed, by name.
    pub files: Vec<String>,
    /// The files left alone because their text could not be read: too big,
    /// not text, not a file, or no access. [`saved_note`] says why.
    pub skipped: Vec<String>,
    /// Personal rows added (0 with AMR off).
    pub rows: usize,
    pub amr: bool,
}

fn memory_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("memory")
}

fn progress_path(config_dir: &Path) -> PathBuf {
    config_dir.join(oi::PROGRESS_FILE)
}

/// Why a notes file's text can't be read. Review shows such a file empty,
/// and Save never replaces text it could not show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    TooBig,
    NotText,
    NoAccess,
    Link,
    NotAFile,
}

impl Why {
    /// What follows the file's name in the note.
    fn says(self) -> &'static str {
        match self {
            Why::TooBig => "is too big to change here",
            Why::NotText => "is not plain text (UTF-8)",
            Why::NoAccess => "can't be opened",
            Why::Link => "is a link to another file",
            Why::NotAFile => "is not a file",
        }
    }
}

/// What is at a notes file's path.
enum Read {
    Missing,
    Text(String),
    Held(Why),
}

fn read_file(path: &Path) -> Read {
    use std::io::ErrorKind;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Read::Missing,
        Err(_) => return Read::Held(Why::NoAccess),
    };
    if meta.file_type().is_symlink() {
        return Read::Held(Why::Link);
    }
    if !meta.is_file() {
        return Read::Held(Why::NotAFile);
    }
    if meta.len() > FILE_CAP {
        return Read::Held(Why::TooBig);
    }
    match std::fs::read_to_string(path) {
        Ok(text) => Read::Text(text),
        Err(e) if e.kind() == ErrorKind::InvalidData => Read::Held(Why::NotText),
        Err(e) if e.kind() == ErrorKind::NotFound => Read::Missing,
        Err(_) => Read::Held(Why::NoAccess),
    }
}

/// A file's text, or empty when it is missing or can't be read.
fn text_of(path: &Path) -> String {
    match read_file(path) {
        Read::Text(text) => text,
        Read::Missing | Read::Held(_) => String::new(),
    }
}

/// The files whose text can't be read, by name, and why.
fn held(config_dir: &Path) -> Vec<(&'static str, Why)> {
    let dir = memory_dir(config_dir);
    FILES
        .iter()
        .filter_map(|name| match read_file(&dir.join(name)) {
            Read::Held(why) => Some((*name, why)),
            Read::Missing | Read::Text(_) => None,
        })
        .collect()
}

/// What Review says under the drafts: one sentence per file it shows empty
/// because the text can't be read, and what Save does about it. `None` when
/// every file could be read.
pub fn review_note(config_dir: &Path) -> Option<String> {
    let lines: Vec<String> = held(config_dir)
        .into_iter()
        .map(|(name, why)| match why {
            Why::Link => format!(
                "{name} {}; Save won't run until its box is empty.",
                why.says()
            ),
            _ => format!("{name} {}; Save leaves it alone.", why.says()),
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// What to say after Save: one sentence per file it left alone, with why.
/// `None` when it skipped none.
pub fn saved_note(config_dir: &Path, saved: &Saved) -> Option<String> {
    let lines: Vec<String> = held(config_dir)
        .into_iter()
        .filter(|(name, _)| saved.skipped.iter().any(|s| s == name))
        .map(|(name, why)| format!("{name} {}; it was left alone.", why.says()))
        .collect();
    (!lines.is_empty()).then(|| lines.join(" "))
}

/// The three files as they are now.
pub fn existing(config_dir: &Path) -> Existing {
    let dir = memory_dir(config_dir);
    Existing {
        user: text_of(&dir.join("USER.md")),
        soul: text_of(&dir.join("SOUL.md")),
        memory: text_of(&dir.join("MEMORY.md")),
    }
}

/// Where the person is. A missing or broken file starts over.
pub fn load(config_dir: &Path) -> Progress {
    std::fs::read_to_string(progress_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Keep where the person is and what they typed, so a quit resumes there.
pub fn keep(config_dir: &Path, step: Step, answers: &Answers) -> Result<Progress, String> {
    let mut p = load(config_dir);
    p.step = step;
    p.answers = answers.clone();
    save_progress(config_dir, &p)?;
    Ok(p)
}

fn save_progress(config_dir: &Path, p: &Progress) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    nyx_core::pulse_writer::write_atomic(&progress_path(config_dir), &raw)
}

/// AMR is on, so Save adds Personal rows too.
pub fn amr_on(config_dir: &Path) -> bool {
    crate::memory::amr_enabled_at(config_dir)
}

/// Whether the stage shows.
pub fn pending(config_dir: &Path) -> bool {
    oi::pending(&load(config_dir), &existing(config_dir))
}

/// The drafts Review shows for `answers`, from the files as they are now.
pub fn draft(config_dir: &Path, answers: &Answers, now_ms: u64) -> Drafts {
    oi::drafts(answers, &existing(config_dir), &day(now_ms))
}

fn day(now_ms: u64) -> String {
    nyx_core::oauth::unix_ms_to_rfc3339(now_ms)
        .chars()
        .take(10)
        .collect()
}

fn group(key: &str) -> Option<PersonalGroup> {
    Some(match key {
        "about" => PersonalGroup::About,
        "likes" => PersonalGroup::Likes,
        "routines" => PersonalGroup::Routines,
        "needs" => PersonalGroup::Needs,
        "thinking" => PersonalGroup::Thinking,
        _ => return None,
    })
}

/// What [`write_file`] did with one file.
#[derive(PartialEq, Eq)]
enum Wrote {
    Changed,
    Same,
    /// The file's text could not be read, so it is not replaced.
    Held,
}

fn link_error(name: &str) -> String {
    format!("{name} {}; it was left alone.", Why::Link.says())
}

/// Write one memory file: never through a link, never over a file whose
/// text could not be read, the old text kept as `{name}.prev`, and only when
/// the text changed.
fn write_file(dir: &Path, name: &str, body: &str) -> Result<Wrote, String> {
    let path = dir.join(name);
    let before = match read_file(&path) {
        Read::Held(Why::Link) => return Err(link_error(name)),
        Read::Held(_) => return Ok(Wrote::Held),
        Read::Text(text) => Some(text),
        Read::Missing => None,
    };
    if before.as_deref() == Some(body) {
        return Ok(Wrote::Same);
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if before.is_some() {
        let _ = std::fs::copy(&path, dir.join(format!("{name}.prev")));
    }
    nyx_core::pulse_writer::write_atomic(&path, body)?;
    Ok(Wrote::Changed)
}

/// A notes file's text (empty when missing), or `None` when it can't be read.
pub(crate) fn readable_notes(path: &Path) -> Option<String> {
    match read_file(path) {
        Read::Text(text) => Some(text),
        Read::Missing => Some(String::new()),
        Read::Held(_) => None,
    }
}

/// Write MEMORY.md the way Save does. False when it can't hold `body`.
pub(crate) fn keep_notes(dir: &Path, body: &str) -> Result<bool, String> {
    if body.len() as u64 > FILE_CAP {
        return Ok(false);
    }
    Ok(write_file(dir, "MEMORY.md", body)? != Wrote::Held)
}

/// Rows Get to know you offered for `answers` that the person removed in Review.
fn declined_rows(answers: &Answers, kept: &[oi::Row]) -> Vec<String> {
    let offered = oi::reviewed(&Drafts {
        rows: oi::rows(answers),
        ..Drafts::default()
    });
    offered
        .rows
        .into_iter()
        .map(|r| r.text)
        .filter(|text| !kept.iter().any(|r| &r.text == text))
        .collect()
}

/// Save what the person reviewed: the three files always, and the Personal
/// rows too when AMR is on. With AMR on, each new USER.md line (imported or
/// typed in Review) also becomes a row, or a MEMORY.md note when it can't be
/// one, so the generated USER.md loses none of it. Then the stage is done,
/// the typed answers are cleared from the progress file, and the engine
/// hears ids only.
pub fn commit(config_dir: &Path, drafts: &Drafts, now_ms: u64) -> Result<Saved, String> {
    let mut d = oi::reviewed(drafts);
    let dir = memory_dir(config_dir);
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    // A link stops Save, so it is looked for before any file is written:
    // the files before it are not saved without it.
    for (name, body) in FILES.into_iter().zip([&d.user, &d.soul, &d.memory]) {
        if !body.trim().is_empty() && matches!(read_file(&dir.join(name)), Read::Held(Why::Link)) {
            return Err(link_error(name));
        }
    }
    let answers = load(config_dir).answers;
    let amr = crate::memory::amr_enabled_at(config_dir);
    let mut rows = 0;
    if amr {
        let store = crate::memory::amr_store_at(config_dir);
        let mut declined = declined_rows(&answers, &d.rows);
        if !d.rows.is_empty() && store.memory_writes() {
            store.init().map_err(|e| e.to_string())?;
            for row in &d.rows {
                let Some(g) = group(&row.group) else { continue };
                nyx_core::amr::add_fact(&store, &row.text, g, now_ms).map_err(|e| e.to_string())?;
                rows += 1;
            }
        }
        let before = readable_notes(&dir.join("USER.md"));
        let mut lines = match &before {
            Some(_) if !d.user.trim().is_empty() => identity::user_lines(&d.user),
            _ => Vec::new(),
        };
        // Lines of the generated view are the store's own, some of them stale.
        if let Some(before) = before.filter(|b| b.starts_with(nyx_core::amr::USER_MD_HEAD)) {
            let shown = oi::reviewed(&Drafts {
                user: before,
                ..Drafts::default()
            });
            let shown = identity::user_lines(&shown.user);
            lines.retain(|l| !shown.contains(l));
        }
        let base = readable_notes(&dir.join("MEMORY.md")).map(|now| {
            if d.memory.trim().is_empty() {
                now
            } else {
                d.memory.clone()
            }
        });
        if !store.memory_writes() {
            // Writes off: every line stays a note, as it did with AMR off.
            declined = lines.iter().map(|l| l.text().to_string()).collect();
        }
        let adopted = identity::adopt_user_lines(
            &store,
            &lines,
            base.as_deref().unwrap_or_default(),
            &declined,
            now_ms,
        )?;
        rows += adopted.rows;
        if !adopted.notes.is_empty() {
            let next = base
                .map(|b| identity::with_user_notes(&b, &adopted.notes))
                .filter(|next| next.len() as u64 <= FILE_CAP);
            match next {
                Some(next) => d.memory = next,
                // Nowhere to keep them: leave USER.md as a hand-written file,
                // which is not replaced until its lines have a home.
                None => {
                    if let Some(rest) = d.user.strip_prefix(nyx_core::amr::USER_MD_HEAD) {
                        d.user = rest.trim_start().to_string();
                    }
                }
            }
        }
    }
    let bodies = FILES
        .into_iter()
        .zip([&d.user, &d.soul, &d.memory])
        .filter(|(_, body)| !body.trim().is_empty());
    for (name, body) in bodies {
        match write_file(&dir, name, body)? {
            Wrote::Changed => files.push(name.to_string()),
            Wrote::Held => skipped.push(name.to_string()),
            Wrote::Same => {}
        }
    }
    save_progress(
        config_dir,
        &Progress {
            stage: Stage::Done,
            step: Step::Done,
            ..Progress::default()
        },
    )?;
    let interests: Vec<&str> = answers.interests.split([',', ';']).collect();
    nyx_core::learn::hub::note_all(nyx_core::learn::sources::onboard_saved(
        &answers.tone,
        interests,
        now_ms,
    ));
    Ok(Saved {
        files,
        skipped,
        rows,
        amr,
    })
}

/// Skip for now: the stage stays closed until Settings opens it again.
pub fn skip(config_dir: &Path, now_ms: u64) -> Result<Progress, String> {
    let p = Progress {
        stage: Stage::Skipped,
        ..Progress::default()
    };
    save_progress(config_dir, &p)?;
    nyx_core::learn::hub::note_all(nyx_core::learn::sources::onboard_skipped(now_ms));
    Ok(p)
}

/// Settings → Personal → Get to know you: start again from the welcome. The
/// drafts start from the files as they are, so nothing already written goes.
pub fn reopen(config_dir: &Path) -> Result<Progress, String> {
    let p = Progress {
        reopened: true,
        ..Progress::default()
    };
    save_progress(config_dir, &p)?;
    Ok(p)
}

/// One place notes can be imported from (OpenClaw, Hermes, Claude Code, Cursor, Codex).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSource {
    pub id: String,
    pub label: String,
}

fn dir_names(path: &Path) -> Vec<String> {
    std::fs::read_dir(path)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The first OpenClaw or Hermes workspace under `home`, if there is one.
pub fn openclaw_workspace(home: &Path) -> Option<PathBuf> {
    default_openclaw_paths(&home.to_string_lossy())
        .into_iter()
        .map(PathBuf::from)
        .find(|p| {
            let names = dir_names(p);
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            if is_openclaw_workspace(&refs) {
                return true;
            }
            if p.file_name().and_then(|n| n.to_str()) == Some(".hermes") {
                let has_extras = p.join("skills").is_dir() || p.join("mcp.json").is_file();
                if has_extras {
                    return true;
                }
            }
            false
        })
}

fn ide_root_ready(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let names = dir_names(path);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    if is_ide_importable(&refs) {
        return true;
    }
    // Nested project notes (Claude Code stores projects under ~/.claude/projects).
    path.join("projects").is_dir()
        && std::fs::read_dir(path.join("projects"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let child = e.path();
                if !child.is_dir() {
                    return false;
                }
                let child_names = dir_names(&child);
                let child_refs: Vec<&str> = child_names.iter().map(String::as_str).collect();
                is_ide_importable(&child_refs)
            })
}

/// Every importable workspace found under `home`, OpenClaw/Hermes first.
pub fn import_sources(home: &Path) -> Vec<ImportSource> {
    let mut out = Vec::new();
    if let Some(root) = openclaw_workspace(home) {
        let hermes = is_hermes_root(&root);
        out.push(ImportSource {
            id: if hermes {
                "hermes".into()
            } else {
                "openclaw".into()
            },
            label: if hermes {
                "Hermes".into()
            } else {
                "OpenClaw".into()
            },
        });
    }
    for (id, label, path) in default_ide_roots(&home.to_string_lossy()) {
        if ide_root_ready(Path::new(&path)) {
            out.push(ImportSource {
                id: id.into(),
                label: label.into(),
            });
        }
    }
    out
}

fn is_hermes_root(root: &Path) -> bool {
    root.components()
        .any(|c| c.as_os_str().to_string_lossy() == ".hermes")
}

/// Dry-run scan of skills (`skills/*/SKILL.md`) and `mcp.json` associated with
/// an OpenClaw or Hermes workspace. Skills are scanned with the static threat
/// scanner; raw credentials in `mcp.json` are never copied.
pub fn scan_workspace_extras(
    home: &Path,
    root: &Path,
) -> (Vec<ImportedSkillPreview>, Vec<ImportedMcpPreview>) {
    let hermes = is_hermes_root(root);
    let mut skill_dirs: Vec<PathBuf> = vec![root.join("skills")];
    let mut mcp_paths: Vec<PathBuf> = vec![root.join("mcp.json")];
    if let Some(parent) = root.parent() {
        skill_dirs.push(parent.join("skills"));
        mcp_paths.push(parent.join("mcp.json"));
    }
    if hermes {
        skill_dirs.push(home.join(".hermes").join("skills"));
        mcp_paths.push(home.join(".hermes").join("mcp.json"));
    } else {
        skill_dirs.push(home.join(".openclaw").join("skills"));
        mcp_paths.push(home.join(".openclaw").join("mcp.json"));
    }

    let mut seen_dirs = std::collections::BTreeSet::new();
    let mut seen_skills = std::collections::BTreeSet::new();
    let mut skills = Vec::new();
    for dir in skill_dirs {
        let key = dir.canonicalize().unwrap_or(dir);
        if !seen_dirs.insert(key.clone()) || !key.is_dir() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&key) else {
            continue;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for ent in entries {
            let folder = ent.path();
            if !folder.is_dir() {
                continue;
            }
            let skill_md = folder.join("SKILL.md");
            let text = text_of(&skill_md);
            if text.is_empty() {
                continue;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            if seen_skills.insert(name.clone()) {
                skills.push(preview_skill_md(&name, &text));
            }
        }
    }

    let mut seen_mcp = std::collections::BTreeSet::new();
    let mut seen_servers = std::collections::BTreeSet::new();
    let mut mcps = Vec::new();
    for path in mcp_paths {
        let key = path.canonicalize().unwrap_or(path);
        if !seen_mcp.insert(key.clone()) || !key.is_file() {
            continue;
        }
        let raw = text_of(&key);
        if raw.is_empty() {
            continue;
        }
        for srv in preview_mcp_json(&raw) {
            if seen_servers.insert(srv.name.clone()) {
                mcps.push(srv);
            }
        }
    }

    (skills, mcps)
}

/// What an import added, and what it could not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub drafts: Drafts,
    /// What was left out and why, for the person.
    pub note: Option<String>,
}

/// Whether `slot` already holds `block` as whole lines.
fn has_block(slot: &str, block: &str) -> bool {
    let (slot, block) = (slot.trim(), block.trim());
    let line_end = |at: usize| slot.as_bytes().get(at).is_none_or(|b| *b == b'\n');
    slot.match_indices(block)
        .any(|(at, _)| (at == 0 || slot.as_bytes()[at - 1] == b'\n') && line_end(at + block.len()))
}

/// Collect markdown note files under `dirs` (and one level of project
/// subfolders when `nested` is true).
fn collect_note_files(dirs: &[PathBuf], nested: bool) -> Vec<(String, PathBuf)> {
    let mut seen_names = std::collections::BTreeSet::new();
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    let mut walk = dirs.to_vec();
    if nested {
        for dir in dirs {
            let projects = dir.join("projects");
            if let Ok(rd) = std::fs::read_dir(projects) {
                for e in rd.flatten() {
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        walk.push(e.path());
                    }
                }
            }
        }
    }
    for dir in walk {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if import_dest(&name).is_some() && seen_names.insert(name.clone()) {
                names.push((name, e.path()));
            }
        }
    }
    names.sort();
    names
}

/// `drafts` with files from `root` added for Review under `source_label`.
fn import_from_root(
    home: &Path,
    root: &Path,
    source_label: &str,
    drafts: &Drafts,
    scan_extras: bool,
    nested: bool,
) -> Import {
    let mut scan_dirs = vec![root.to_path_buf()];
    if is_hermes_root(root) {
        if root.file_name().and_then(|n| n.to_str()) == Some("memories") {
            if let Some(parent) = root.parent() {
                scan_dirs.push(parent.to_path_buf());
            }
        } else {
            let mem = root.join("memories");
            if mem.is_dir() {
                scan_dirs.push(mem);
            }
        }
    }
    let mut names = collect_note_files(&scan_dirs, nested);
    let found = names.len();
    let mut room = IMPORT_MAX.saturating_sub(names.iter().filter(|(n, _)| is_core(n)).count());
    names.retain(|(name, _)| {
        is_core(name) || {
            let fits = room > 0;
            room = room.saturating_sub(1);
            fits
        }
    });
    names.truncate(IMPORT_MAX);
    let mut out = drafts.clone();
    let mut added = 0;
    let mut already = 0;
    let mut full: Vec<(&str, usize)> = Vec::new();
    for (name, path) in &names {
        let Some((dest, content)) = import_memory_file(name, &text_of(path)) else {
            continue;
        };
        if content.is_empty() {
            continue;
        }
        let heading = format!("From {source_label} {name}");
        let (slot, title, file) = match dest.as_str() {
            "USER.md" => (&mut out.user, "# User", FILES[0]),
            "SOUL.md" => (&mut out.soul, "# Soul", FILES[1]),
            _ => (&mut out.memory, "# Memory", FILES[2]),
        };
        let block = merge_imported_memory("", &content, &heading);
        let as_saved = oi::reviewed(&Drafts {
            memory: block.clone(),
            ..Drafts::default()
        })
        .memory;
        if has_block(slot, &block) || has_block(slot, &as_saved) {
            already += 1;
            continue;
        }
        // A tone-only SOUL.md is a seed for deciding whether onboarding
        // remains pending, but its chosen tone is not placeholder text.
        let base = if oi::is_seed(slot)
            && (dest != "SOUL.md" || nyx_core::learn_notes::is_placeholder(slot))
        {
            title
        } else {
            slot.as_str()
        };
        let next = format!(
            "{}\n",
            merge_imported_memory(base, &content, &heading).trim_end()
        );
        if next.len() as u64 > FILE_CAP {
            match full.iter_mut().find(|(f, _)| *f == file) {
                Some((_, n)) => *n += 1,
                None => full.push((file, 1)),
            }
            continue;
        }
        *slot = next;
        added += 1;
    }
    let mut notes = Vec::new();
    if found > names.len() {
        notes.push(format!(
            "Only the first {IMPORT_MAX} notes files were read; {} were left out.",
            found - names.len()
        ));
    }
    for (file, n) in full {
        let files = match n {
            1 => "1 file was".to_string(),
            n => format!("{n} files were"),
        };
        notes.push(format!("{file} is nearly full; {files} left out."));
    }
    if scan_extras {
        let (skills, mcps) = scan_workspace_extras(home, root);
        if !skills.is_empty() {
            let quarantined: Vec<&str> = skills
                .iter()
                .filter(|s| s.quarantined.is_some())
                .map(|s| s.name.as_str())
                .collect();
            if quarantined.is_empty() {
                notes.push(format!(
                    "Skills preview: {} skill(s) passed static scan.",
                    skills.len()
                ));
            } else {
                let safe = skills.len().saturating_sub(quarantined.len());
                notes.push(format!(
                    "Skills preview: {safe} safe, {} quarantined ({}).",
                    quarantined.len(),
                    quarantined.join(", ")
                ));
            }
        }
        if !mcps.is_empty() {
            notes.push(format!(
                "MCP preview: {} server(s) in mcp.json (credentials omitted).",
                mcps.len()
            ));
        }
    }
    if notes.is_empty() && added == 0 {
        notes.push(if already > 0 {
            format!("The {source_label} notes are already in these files; nothing was added.")
        } else {
            format!("The {source_label} workspace has no notes to add.")
        });
    }
    Import {
        drafts: out,
        note: (!notes.is_empty()).then(|| notes.join(" ")),
    }
}

/// `drafts` with an OpenClaw or Hermes workspace's files added for Review: each
/// lands under its own heading below what is there, so nothing is replaced, and
/// a block that is already there (as read, or as Save wrote it) is not added
/// again. `TOOLS.md` and files with secrets stay out. Only files whose name
/// can be imported are read, at most [`IMPORT_MAX`] of them (the workspace's
/// own files first), and a file that would take its slot past the size cap
/// is left out. `None` without a workspace.
pub fn openclaw_import(home: &Path, drafts: &Drafts) -> Option<Import> {
    let root = openclaw_workspace(home)?;
    let hermes = is_hermes_root(&root);
    let source_label = if hermes { "Hermes" } else { "OpenClaw" };
    Some(import_from_root(
        home,
        &root,
        source_label,
        drafts,
        true,
        false,
    ))
}

/// Import notes from a source id (`openclaw`, `hermes`, `claude`, `cursor`,
/// `codex`). Empty id picks the first OpenClaw/Hermes workspace. `None` when
/// that source is not on this computer.
pub fn import_by_id(home: &Path, id: &str, drafts: &Drafts) -> Option<Import> {
    let id = id.trim();
    if id.is_empty() || id == "openclaw" || id == "hermes" {
        return openclaw_import(home, drafts);
    }
    for (sid, label, path) in default_ide_roots(&home.to_string_lossy()) {
        if sid != id {
            continue;
        }
        let root = PathBuf::from(path);
        if !ide_root_ready(&root) {
            return None;
        }
        return Some(import_from_root(home, &root, label, drafts, false, true));
    }
    None
}

#[cfg(test)]
#[path = "onboard_tests.rs"]
mod tests;
