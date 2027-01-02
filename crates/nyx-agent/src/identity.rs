//! SOUL and USER for the volatile prompt tail.
//!
//! The stable cabin rules stay byte-stable for the prefix cache. These blocks
//! sit after voice and notes and before the safety closer. USER is the best
//! active user-model rows per category when AMR is on, counting the lines of
//! a manual USER.md that are not imported yet, otherwise the manual USER.md. Generated USER.md is only a display copy, never a recall fallback.
//! Proposed, paused and superseded rows stay out. Every byte is redacted before the cap.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use nyx_core::amr::{
    best_per_category, line_id, memory_rows, user_md_view, AmrError, AmrStore, Node, NodeDraft,
    NodeType, USER_MD_HEAD, USER_PER_CATEGORY,
};

/// SOUL.md after redaction, about 1.5 KB.
pub const SOUL_BYTE_CAP: usize = 1_536;

/// USER block after redaction, inside the 2–4 KB band.
pub const USER_BYTE_CAP: usize = 3_072;

/// Capped, redacted SOUL and USER blocks. Empty when both files are missing
/// and AMR has no active user-model row.
pub fn identity_blocks(config_dir: &Path) -> String {
    let soul = soul_block(config_dir);
    let user = user_block(config_dir);
    let mut parts = Vec::new();
    if !soul.is_empty() {
        parts.push(format!("<soul>\n{soul}\n</soul>"));
    }
    if !user.is_empty() {
        parts.push(format!("<user>\n{user}\n</user>"));
    }
    parts.join("\n\n")
}

fn soul_block(config_dir: &Path) -> String {
    let path = config_dir.join("memory").join("SOUL.md");
    let raw = read_capped(&path, SOUL_BYTE_CAP.saturating_mul(4).max(SOUL_BYTE_CAP));
    let sanitized = nyx_core::learn_notes::sanitize_soul_markdown(&raw);
    prepare(&sanitized, SOUL_BYTE_CAP)
}

fn user_block(config_dir: &Path) -> String {
    let path = config_dir.join("memory").join("USER.md");
    let raw = read_capped(&path, USER_BYTE_CAP.saturating_mul(4));
    if crate::memory::amr_enabled_at(config_dir) {
        let lines = active_user_lines(config_dir, &raw);
        if !lines.is_empty() {
            return prepare(&lines.join("\n"), USER_BYTE_CAP);
        }
    }
    // The generated file may lag the live store (including while Personal is
    // closed). If the last usable row was paused or forgotten, there are no
    // current lines; a stale display copy must not put that fact back in Chat.
    if raw.starts_with(USER_MD_HEAD) {
        return String::new();
    }
    prepare(&raw, USER_BYTE_CAP)
}

/// The best facts per category ([`best_per_category`]: confidence ×
/// recency, at most [`USER_PER_CATEGORY`] each, round robin), whole lines
/// only, until the next would pass [`USER_BYTE_CAP`], then listed under
/// their Personal group headings. Not every row. Lines of a hand-written
/// `user_md` count as if [`write_user_md`] had imported them, so they reach
/// Chat before that import and while memory writes are off.
fn active_user_lines(config_dir: &Path, user_md: &str) -> Vec<String> {
    let store = user_store(config_dir);
    let (mut rows, _) = memory_rows(&store);
    let path = config_dir.join("memory").join("USER.md");
    if !user_md.trim().is_empty()
        && !user_md.starts_with(USER_MD_HEAD)
        && rows.iter().any(|r| r.in_use() && !r.sensitivity.sealed())
        && !fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
    {
        let notes = crate::onboard::readable_notes(&path.with_file_name("MEMORY.md"));
        let pending = import_user_lines(
            &store,
            &user_lines(user_md),
            notes.as_deref().unwrap_or_default(),
            &[],
            nyx_core::now_ms(),
            true,
        );
        rows.extend(pending.map(|p| p.pending).unwrap_or_default());
    }
    let best = best_per_category(
        rows,
        nyx_core::now_ms(),
        crate::memory::HALF_LIFE_SECS,
        USER_PER_CATEGORY,
    );
    let mut used = 0usize;
    let mut picked: Vec<(nyx_core::amr::PersonalGroup, String)> = Vec::new();
    for row in best {
        let text = row.text.trim().to_string();
        // Private/sensitive rows stay out of the ambient <user> block. Chat may
        // still recall them only on an explicit ask via the injection path.
        if text.is_empty()
            || row.private_sensitive
            || nyx_core::learn_notes::is_imperative_task_prompt(&text)
            || nyx_core::learn_notes::is_noisy_chat_chatter(&text)
            || picked.iter().any(|(_, t)| *t == text)
        {
            continue;
        }
        let cost = text.len() + 3;
        if used + cost > USER_BYTE_CAP {
            continue;
        }
        used += cost;
        picked.push((row.group(), text));
    }
    let mut out = Vec::new();
    for group in nyx_core::amr::PersonalGroup::ALL {
        let items: Vec<&str> = picked
            .iter()
            .filter(|(g, _)| *g == group)
            .map(|(_, t)| t.as_str())
            .collect();
        if items.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(format!("{}:", group.label()));
        for item in items {
            out.push(format!("- {item}"));
        }
    }
    out
}

/// Bring `{config}/memory/USER.md` up to date as the generated, read-only
/// view of the facts ([`user_md_view`]) while AMR is on. Call it after a
/// batch of writes. A hand-written (or missing) USER.md is left alone while
/// no fact would go in. Before it is first replaced its lines become facts
/// ([`adopt_user_lines`]) and it is copied to `USER.md.prev` (the tab's
/// Restore copy); while memory writes are off it waits. With AMR off, or a
/// USER.md that is a link, nothing is written. True when the file changed.
pub fn write_user_md(config_dir: &Path) -> Result<bool, String> {
    if !crate::memory::amr_enabled_at(config_dir) {
        return Ok(false);
    }
    let dir = config_dir.join("memory");
    let path = dir.join("USER.md");
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(false);
    }
    let store = user_store(config_dir);
    let (mut rows, _) = memory_rows(&store);
    let mut view = user_md_view(&rows);
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current == view {
        return Ok(false);
    }
    let generated = current.starts_with(USER_MD_HEAD);
    if !generated && !rows.iter().any(|r| r.in_use() && !r.sensitivity.sealed()) {
        return Ok(false);
    }
    if !generated && !current.trim().is_empty() {
        let notes = crate::onboard::readable_notes(&dir.join("MEMORY.md"));
        let adopted = adopt_user_lines(
            &store,
            &user_lines(&current),
            notes.as_deref().unwrap_or_default(),
            &[],
            nyx_core::now_ms(),
        )?;
        if adopted.waiting {
            return Ok(false);
        }
        if !adopted.notes.is_empty() {
            let notes = notes.ok_or("MEMORY.md can't take the USER.md lines that are not facts")?;
            let next = with_user_notes(&notes, &adopted.notes);
            if !crate::onboard::keep_notes(&dir, &next)? {
                return Err("MEMORY.md can't take the USER.md lines that are not facts".into());
            }
        }
        if adopted.rows > 0 {
            rows = memory_rows(&store).0;
            view = user_md_view(&rows);
        }
        fs::write(dir.join("USER.md.prev"), &current).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join("USER.md.tmp");
    fs::write(&tmp, &view).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(true)
}

/// The heading in MEMORY.md over USER.md lines that could not be facts.
const MOVED_HEADING: &str = "## From USER.md";

/// The most facts one USER.md import adds; later lines go to MEMORY.md.
const ADOPT_MAX: usize = 100;

/// One line of a USER.md that says something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserLine {
    /// The words, without bullet or bold marks.
    text: String,
    /// Code, a table or a cut-off import: never a fact.
    verbatim: bool,
}

/// What [`adopt_user_lines`] did.
#[derive(Debug, Default)]
pub(crate) struct Adopted {
    pub rows: usize,
    /// Lines for MEMORY.md.
    pub notes: Vec<String>,
    /// Memory writes are off and some line would have become a fact.
    pub waiting: bool,
    /// The rows a preview found that an import would add.
    pending: Vec<nyx_core::amr::MemoryRow>,
}

fn unbullet(line: &str) -> &str {
    let line = line.trim();
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let rest = if digits > 0 && digits <= 3 {
        line[digits..].strip_prefix(['.', ')'])
    } else {
        line.strip_prefix(['-', '*', '+', '•'])
    };
    match rest {
        Some(rest) if rest.starts_with(char::is_whitespace) => rest.trim(),
        _ => line,
    }
}

/// The lines of a USER.md worth keeping: headings, rules, comments, empty
/// fields and first-run placeholders are left out.
pub(crate) fn user_lines(doc: &str) -> Vec<UserLine> {
    let mut out = Vec::new();
    let (mut fenced, mut comment) = (false, false);
    for raw in doc.lines() {
        let line = raw.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            if !line.is_empty() {
                out.push(UserLine {
                    text: line.to_string(),
                    verbatim: true,
                });
            }
            continue;
        }
        if comment || line.starts_with("<!--") {
            comment = !line.contains("-->");
            continue;
        }
        if line.starts_with('#') || line == USER_MD_HEAD {
            continue;
        }
        let text = unbullet(line)
            .replace("**", "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let empty_field = text.ends_with(':') && text.chars().count() <= 40;
        if !text.chars().any(char::is_alphanumeric)
            || empty_field
            || text == "Nothing learned yet."
            || text.ends_with("Edit this.")
        {
            continue;
        }
        let verbatim = text.starts_with('|') || text.contains("… [truncated ");
        out.push(UserLine { text, verbatim });
    }
    out
}

/// The Personal row Get to know you makes from one of its own USER.md lines.
fn onboard_row(text: &str) -> Option<String> {
    let (label, value) = text.split_once(": ")?;
    Some(match label {
        "Name" => format!("My name is {value}"),
        "Call me" => format!("Call me {value}"),
        "About me" | "I like things done" => value.to_string(),
        _ => return None,
    })
}

/// The ids a USER.md line may already be stored under.
fn line_ids(text: &str) -> Vec<String> {
    let mut ids = vec![line_id(text)];
    ids.extend(onboard_row(text).map(|row| line_id(&row)));
    ids
}

impl UserLine {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Whether this line stands for one of `rows`.
    pub(crate) fn is_one_of(&self, rows: &[String]) -> bool {
        let ids = line_ids(&self.text);
        rows.iter().any(|row| ids.contains(&line_id(row)))
    }
}

fn same_fact_key(text: &str) -> Option<String> {
    (!nyx_core::amr::canonical_topic(text).is_empty())
        .then(|| nyx_core::text_quality::dedup_key(text))
}

/// The lines under [`MOVED_HEADING`] in a MEMORY.md.
fn moved_notes(memory: &str) -> BTreeSet<String> {
    let mut inside = false;
    let mut out = BTreeSet::new();
    for line in memory.lines().map(str::trim) {
        if line.starts_with('#') {
            inside = line == MOVED_HEADING;
        } else if inside && !line.is_empty() {
            out.insert(line_id(unbullet(line)));
        }
    }
    out
}

/// `memory` with `notes` added under [`MOVED_HEADING`].
pub(crate) fn with_user_notes(memory: &str, notes: &[String]) -> String {
    let bullets: String = notes.iter().map(|n| format!("- {n}\n")).collect();
    let base = if nyx_core::learn_notes::is_placeholder(memory) {
        "# Memory"
    } else {
        memory.trim_end()
    };
    let last_heading = base.lines().map(str::trim).rfind(|l| l.starts_with('#'));
    if last_heading == Some(MOVED_HEADING) {
        format!("{base}\n{bullets}")
    } else {
        format!("{base}\n\n{MOVED_HEADING}\n\n{bullets}")
    }
}

/// Whether a USER.md line can stand alone as a Personal fact.
fn fits_as_fact(text: &str) -> bool {
    use nyx_core::learn_notes::{is_imperative_task_prompt, is_noisy_chat_chatter};
    text.chars().count() <= nyx_core::onboard_identity::ANSWER_MAX
        && !nyx_core::text_quality::contains_tier_a_secret(text)
        && nyx_core::adult_guard::check(text) == nyx_core::adult_guard::Risk::Clean
        && !is_imperative_task_prompt(text)
        && !is_noisy_chat_chatter(text)
        // The same test that keeps directives and chat noise off Personal.
        && !nyx_core::amr::is_raw_chat_noise_node(&Node {
            node_type: NodeType::Fact,
            source: "import".into(),
            body: text.to_string(),
            ..Node::default()
        })
}

/// Keep the lines of a USER.md before the generated view replaces it. Each
/// new line becomes a fact in the person's words; one the store already
/// holds, or that was forgotten, is skipped, and no existing fact is
/// replaced. Lines that can't be facts, and the `declined` ones, come back
/// as notes for MEMORY.md. With memory writes off nothing is written.
pub(crate) fn adopt_user_lines(
    store: &AmrStore,
    lines: &[UserLine],
    memory: &str,
    declined: &[String],
    now_ms: u64,
) -> Result<Adopted, String> {
    import_user_lines(store, lines, memory, declined, now_ms, false)
}

/// [`adopt_user_lines`], or with `preview` the rows it would add, written
/// nowhere and whatever the memory writes switch says.
fn import_user_lines(
    store: &AmrStore,
    lines: &[UserLine],
    memory: &str,
    declined: &[String],
    now_ms: u64,
    preview: bool,
) -> Result<Adopted, String> {
    let mut out = Adopted::default();
    if lines.is_empty() {
        return Ok(out);
    }
    let mut known = moved_notes(memory);
    let mut alike = BTreeSet::new();
    for node in store.live_from_source("").0 {
        if !node.node_type.is_user_model()
            || nyx_core::amr::is_profile_excluded_source(&node.source)
        {
            continue;
        }
        let body = node.body.lines().map(str::trim).find(|l| !l.is_empty());
        let body = body.unwrap_or_default();
        known.insert(line_id(body));
        // The form the old notes backend copied a reflected fact in.
        if let Some(note) = nyx_core::learn_notes::note_from_message(body) {
            known.insert(line_id(&note.text));
        }
        alike.extend(same_fact_key(body));
    }
    let declined: BTreeSet<String> = declined.iter().map(|t| line_id(t)).collect();
    let candidates: String = lines
        .iter()
        .flat_map(|l| [Some(l.text.clone()), onboard_row(&l.text)])
        .flatten()
        .map(|t| format!("{t}\n"))
        .collect();
    let kept: BTreeSet<String> = nyx_core::amr::strip_forgotten(store, &candidates)
        .lines()
        .map(line_id)
        .collect();
    known.extend(
        candidates
            .lines()
            .map(line_id)
            .filter(|id| !kept.contains(id)),
    );

    let stamp = nyx_core::oauth::unix_ms_to_rfc3339(now_ms);
    for line in lines {
        let text = line.text.as_str();
        let ids = line_ids(text);
        let note = nyx_core::redact_secrets(text);
        if ids
            .iter()
            .any(|id| known.contains(id) || store.has_node(id) || store.is_forgotten(id))
            || known.contains(&line_id(&note))
            || matches!(
                nyx_core::adult_guard::check(text),
                nyx_core::adult_guard::Risk::Banned(_)
            )
        {
            continue;
        }
        let refused = ids.iter().any(|id| declined.contains(id));
        known.extend(ids);
        if !refused && !line.verbatim && fits_as_fact(text) {
            if same_fact_key(text).is_some_and(|k| alike.contains(&k)) {
                continue;
            }
            if !preview && !store.memory_writes() {
                out.waiting = true;
                continue;
            }
            if out.rows < ADOPT_MAX {
                let mut tags = vec!["added".to_string()];
                if nyx_core::text_quality::classify_sensitivity(text)
                    == nyx_core::text_quality::Sensitivity::PersonalSensitive
                {
                    tags.push(nyx_core::amr::PRIVATE_SENSITIVE_TAG.into());
                }
                let draft = NodeDraft {
                    id: line_id(text),
                    node_type: nyx_core::amr::user_model_type(text),
                    created: stamp.clone(),
                    updated: stamp.clone(),
                    source: "user".into(),
                    confidence: 1.0,
                    tags,
                    body: format!("{text}\n"),
                    sensitivity: nyx_core::amr::sensitivity_for(text),
                    consent_ref: String::new(),
                };
                if preview {
                    if let Some(row) = store.preview_row(&draft) {
                        out.rows += 1;
                        out.pending.push(row);
                        continue;
                    }
                    known.insert(line_id(&note));
                    out.notes.push(note);
                    continue;
                }
                match store.remember(&draft) {
                    Ok(_) => {
                        out.rows += 1;
                        continue;
                    }
                    Err(AmrError::DuplicateId(_)) => continue,
                    Err(err @ AmrError::Io(_)) => return Err(err.to_string()),
                    Err(_) => {}
                }
            }
        }
        known.insert(line_id(&note));
        out.notes.push(note);
    }
    Ok(out)
}

fn user_store(config_dir: &Path) -> AmrStore {
    crate::memory::amr_store_at(config_dir)
}

fn prepare(text: &str, cap: usize) -> String {
    let (redacted, _) = nyx_core::redact_recall(text);
    clip_str(redacted.trim(), cap).trim().to_string()
}

fn read_capped(path: &Path, cap: usize) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    let mut buf = Vec::new();
    if file.take(cap as u64).read_to_end(&mut buf).is_err() {
        return String::new();
    }
    while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
        buf.pop();
    }
    String::from_utf8(buf).unwrap_or_default()
}

fn clip_str(text: &str, max_bytes: usize) -> String {
    crate::episode::clip_bytes(text, max_bytes).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::perm::ConfigGuard;
    use nyx_core::amr::{propose_line, remember_line, EdgeRel, LineWrite, Noted};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_cfg(tag: &str) -> (std::path::PathBuf, ConfigGuard) {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("gh-id-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("memory")).unwrap();
        let guard = ConfigGuard::set(&dir);
        (dir, guard)
    }

    /// A node file as an older build left it on disk, written straight to
    /// `nodes/` (the collection gate refuses these lines today). `extra` is
    /// more frontmatter, each line ending in a newline.
    fn raw_node(dir: &Path, id: &str, source: &str, tags: &str, extra: &str, body: &str) {
        let text = format!(
            "---\nid: {id}\ntype: fact\ncreated: 2026-12-01T00:00:00Z\nupdated: 2026-12-01T00:00:00Z\nsource: {source}\nconfidence: 0.9\ntags: [{tags}]\n{extra}---\n{body}\n"
        );
        fs::write(dir.join("amr").join("nodes").join(format!("{id}.md")), text).unwrap();
    }

    /// A row an older build left `proposed`; and a guess under the bar now
    /// writes nothing.
    fn legacy_proposed(dir: &Path, store: &AmrStore, text: &str) {
        assert_eq!(
            propose_line(store, text, "chat:t", 1),
            Ok(Noted::Skipped("below the confidence bar"))
        );
        raw_node(dir, "fact-legacy-proposed", "chat:t", "proposed", "", text);
    }

    fn line<'a>(text: &'a str) -> LineWrite<'a> {
        LineWrite {
            text,
            source: "user",
            tags: Vec::new(),
            confidence: 0.9,
            revive: false,
        }
    }

    #[test]
    fn caps_bound_soul_and_user_and_redact_the_block() {
        let (dir, _guard) = temp_cfg("caps");
        fs::write(dir.join("memory").join("SOUL.md"), "S".repeat(8_000)).unwrap();
        let user = format!(
            "keeps a paper chart and mail harbor.keeper@example.com\n{}",
            "U".repeat(8_000)
        );
        fs::write(dir.join("memory").join("USER.md"), user).unwrap();
        fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        let block = identity_blocks(&dir);
        let soul = block
            .split("<soul>\n")
            .nth(1)
            .unwrap()
            .split("\n</soul>")
            .next()
            .unwrap();
        let user = block
            .split("<user>\n")
            .nth(1)
            .unwrap()
            .split("\n</user>")
            .next()
            .unwrap();
        assert!(soul.len() <= SOUL_BYTE_CAP, "{}", soul.len());
        assert_eq!(soul.len(), SOUL_BYTE_CAP);
        assert!(user.len() <= USER_BYTE_CAP, "{}", user.len());
        assert!(user.contains("[email]"), "{user}");
        assert!(!user.contains("harbor.keeper@example.com"), "{user}");
    }

    #[test]
    fn proposed_and_superseded_rows_stay_out_and_hand_written_lines_join_amr() {
        let (dir, _guard) = temp_cfg("rows");
        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        fs::write(
            dir.join("memory").join("USER.md"),
            "from the markdown file only\n- keeps a paper notebook\n",
        )
        .unwrap();
        fs::write(
            dir.join("memory").join("SOUL.md"),
            "HARBOR_SOUL_MARK speaks plainly\n",
        )
        .unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        legacy_proposed(&dir, &store, "prefers secret triangles");
        let old = remember_line(&store, &line("keeps a paper notebook"), 1).unwrap();
        let new = remember_line(&store, &line("keeps a slate board"), 2).unwrap();
        store.link(new.id(), old.id(), EdgeRel::Supersedes).unwrap();
        let block = identity_blocks(&dir);
        assert!(block.contains("HARBOR_SOUL_MARK"), "{block}");
        assert!(block.contains("keeps a slate board"), "{block}");
        assert!(!block.contains("paper notebook"), "{block}");
        assert!(!block.contains("secret triangles"), "{block}");
        assert!(block.contains("from the markdown file only"), "{block}");
        assert!(!block.contains("a guess, not used"), "{block}");
        // A line paused on Personal leaves the block until it is used again.
        let paused = remember_line(&store, &line("rides a blue bike"), 3).unwrap();
        assert!(identity_blocks(&dir).contains("rides a blue bike"));
        nyx_core::amr::pause_node(&store, paused.id(), true).unwrap();
        let block = identity_blocks(&dir);
        assert!(!block.contains("rides a blue bike"), "{block}");
        nyx_core::amr::pause_node(&store, paused.id(), false).unwrap();
        assert!(identity_blocks(&dir).contains("rides a blue bike"));
    }

    #[test]
    fn stale_generated_user_file_cannot_restore_the_last_paused_or_forgotten_fact() {
        let (dir, _guard) = temp_cfg("stale-generated-user");
        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        let fact = remember_line(&store, &line("keeps a slate board"), 1).unwrap();
        assert_eq!(write_user_md(&dir), Ok(true));
        let user_md = dir.join("memory").join("USER.md");
        let before = fs::read_to_string(&user_md).unwrap();
        assert!(before.starts_with(USER_MD_HEAD));
        assert!(before.contains("keeps a slate board"));

        nyx_core::amr::pause_node(&store, fact.id(), true).unwrap();
        assert!(!identity_blocks(&dir).contains("keeps a slate board"));
        nyx_core::amr::pause_node(&store, fact.id(), false).unwrap();
        assert!(identity_blocks(&dir).contains("keeps a slate board"));
        nyx_core::amr::forget_node(
            &store,
            fact.id(),
            nyx_core::amr::UserForget::from_click(),
            2,
        )
        .unwrap();
        assert!(!identity_blocks(&dir).contains("keeps a slate board"));
        assert_eq!(
            fs::read_to_string(&user_md).unwrap(),
            before,
            "display copy still stale"
        );

        fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        assert!(!identity_blocks(&dir).contains("keeps a slate board"));
        fs::write(user_md, "keeps a paper chart\n").unwrap();
        assert!(identity_blocks(&dir).contains("keeps a paper chart"));
    }

    #[test]
    fn legacy_backend_uses_user_md_and_writes_off_keeps_an_approved_line() {
        let (dir, _guard) = temp_cfg("legacy-user");
        fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        fs::write(dir.join("memory").join("USER.md"), "keeps a paper chart\n").unwrap();
        let block = identity_blocks(&dir);
        assert!(block.contains("keeps a paper chart"), "{block}");
        assert!(!block.contains("<soul>"), "{block}");

        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        remember_line(&store, &line("keeps a slate board"), 1).unwrap();
        legacy_proposed(&dir, &store, "prefers secret triangles");
        crate::memory::set_memory_writes(false).unwrap();
        let block = identity_blocks(&dir);
        assert!(block.contains("keeps a slate board"), "{block}");
        assert!(!block.contains("secret triangles"), "{block}");
        assert!(block.contains("paper chart"), "{block}");
    }

    #[test]
    fn added_identity_tokens_stay_under_1500_at_p95() {
        let (dir, _guard) = temp_cfg("budget");
        fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        let mut tokens = Vec::new();
        for n in 0..20 {
            let (soul, user) = if n == 0 {
                ("speaks plainly".to_string(), "keeps a chart\n".to_string())
            } else {
                (
                    "S".repeat(8_000),
                    format!("keeps a chart {}\n", "U".repeat(8_000)),
                )
            };
            fs::write(dir.join("memory").join("SOUL.md"), soul).unwrap();
            fs::write(dir.join("memory").join("USER.md"), user).unwrap();
            let block = std::hint::black_box(identity_blocks(&dir));
            tokens.push(crate::tokens::estimate_tokens(&block));
        }
        tokens.sort();
        let p50 = tokens[tokens.len() / 2];
        let p95_idx = ((tokens.len() as f64) * 0.95).ceil() as usize - 1;
        let p95 = tokens[p95_idx];
        let max = *tokens.last().unwrap();
        assert!(
            p95 < 1_500 && max < 1_500,
            "p50 {p50} p95 {p95} max {max} samples {}",
            tokens.len()
        );
        println!(
            "identity_tokens p50 {p50} p95 {p95} max {max} samples {}",
            tokens.len()
        );
    }

    #[test]
    fn identity_read_stays_within_ten_percent_or_the_noise_floor() {
        let (full, _guard) = temp_cfg("lat-full");
        // The baseline is a small identity, not an empty one, so both sides
        // open the same files and only the amount read differs. An empty dir
        // skipped every file open, which alone costs milliseconds on Windows.
        let small = full
            .parent()
            .unwrap()
            .join(format!("gh-id-lat-small-{}", std::process::id()));
        fs::create_dir_all(small.join("memory")).unwrap();
        for dir in [&full, &small] {
            fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        }
        fs::write(full.join("memory").join("SOUL.md"), "S".repeat(8_000)).unwrap();
        fs::write(
            full.join("memory").join("USER.md"),
            format!("keeps a chart\n{}", "U".repeat(8_000)),
        )
        .unwrap();
        fs::write(small.join("memory").join("SOUL.md"), "S".repeat(40)).unwrap();
        fs::write(small.join("memory").join("USER.md"), "keeps a chart\n").unwrap();
        let grown_check = identity_blocks(&full);
        let base_check = identity_blocks(&small);
        assert!(grown_check.contains("<soul>"), "{grown_check}");
        assert!(base_check.contains("<soul>"), "{base_check}");
        assert!(grown_check.len() > base_check.len());
        const SAMPLES: usize = 31;
        let mut base_ms = f64::INFINITY;
        let mut grown_ms = f64::INFINITY;
        // The fastest of many runs is the read itself; slower runs are the
        // machine doing something else.
        for _ in 0..SAMPLES {
            let start = std::time::Instant::now();
            std::hint::black_box(identity_blocks(&small));
            base_ms = base_ms.min(start.elapsed().as_secs_f64() * 1000.0);
            let start = std::time::Instant::now();
            std::hint::black_box(identity_blocks(&full));
            grown_ms = grown_ms.min(start.elapsed().as_secs_f64() * 1000.0);
        }
        let _ = fs::remove_dir_all(&small);
        let ratio = if base_ms == 0.0 {
            1.0
        } else {
            grown_ms / base_ms
        };
        let gap = grown_ms - base_ms;
        assert!(
            ratio <= 1.10 || gap <= 5.0,
            "fastest {grown_ms:.3} ms vs {base_ms:.3} ms ratio {ratio:.3} gap {gap:.3} ms"
        );
        println!(
            "identity_latency fastest {grown_ms:.3} ms vs baseline {base_ms:.3} ms ratio {ratio:.3} gap {gap:.3} ms samples {SAMPLES}"
        );
    }
    #[test]
    fn file_history_and_system_lines_never_reach_the_user_block() {
        let (dir, _guard) = temp_cfg("file-grant");
        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        // Lines an older build wrote: the gate refuses them now, so they go
        // straight to disk, as a store from before the cleanup holds them.
        for (id, source, body) in [
            (
                "scope-file-1",
                "scope:files:/x",
                "File SteamLibrary/steamapps/common/Call of Duty HQ/zone/a.ff · 42 KB · modified 2026-11-24",
            ),
            (
                "scope-file-2",
                "scope:files:/x",
                "File Games/World of Warcraft/Data/0001.idx · 8 KB · modified 2026-11-24",
            ),
            (
                "scope-file-3",
                "scope:files:/x",
                "File Games/World of Warcraft/Data/0002.idx · 8 KB · modified 2026-11-24",
            ),
            (
                "scope-system-1",
                "scope:system_state",
                "System on 2026-12-01: disk C: is 16% used, 1.6 TB free",
            ),
            (
                "scope-history-1",
                "scope:browser_history:firefox",
                "Visited fixture-docs.test 10 times in Firefox, last on 2026-10-06",
            ),
            (
                "scope-history-2",
                "scope:browser_history:firefox",
                "Visited fixture-news.test 2 times in Firefox, last on 2026-10-04",
            ),
            ("scope-apps-1", "scope:apps", "Installed app: Steam"),
        ] {
            raw_node(&dir, id, source, "", "", body);
        }
        // A games fact now, not at the epoch: games go stale a year unseen.
        let now = nyx_core::now_ms();
        remember_line(&store, &line("Plays World of Warcraft"), now).unwrap();
        let block = identity_blocks(&dir);
        assert!(
            block.contains("About you:\n- Plays World of Warcraft"),
            "{block}"
        );
        for never in [
            "SteamLibrary",
            "Installed app: Steam",
            ".idx",
            "disk C:",
            "Visited",
            "fixture-docs.test",
        ] {
            assert!(!block.contains(never), "{never} in {block}");
        }
        assert_eq!(store.node_file_count(), 8, "hidden, never deleted");
        let ids: Vec<String> = ["scope-file-1", "scope-file-2", "scope-file-3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(crate::indexers::forget_facts(&dir, &ids), Ok(3));
        let history: Vec<String> = ["scope-history-1", "scope-history-2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(crate::indexers::forget_facts(&dir, &history), Ok(2));
    }

    /// The USER block holds the best facts per category by confidence ×
    /// recency, not every row: eight facts about the user give their five
    /// most confident, and the one games fact still gets its place.
    #[test]
    fn the_user_block_keeps_the_best_facts_per_category_not_every_row() {
        let (dir, _guard) = temp_cfg("best");
        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        let now = nyx_core::now_ms();
        let facts = [
            ("Keeps a slate board", 0.95),
            ("Rides a blue bike", 0.9),
            ("Drinks oolong tea", 0.85),
            ("Bakes sourdough bread", 0.8),
            ("Grows basil indoors", 0.75),
            ("Collects brass compasses", 0.6),
            ("Sketches lighthouses", 0.55),
            ("Knits wool scarves", 0.5),
        ];
        for (text, confidence) in facts {
            let w = LineWrite {
                confidence,
                ..line(text)
            };
            remember_line(&store, &w, now).unwrap();
        }
        let low = LineWrite {
            confidence: 0.5,
            ..line("Plays World of Warcraft")
        };
        remember_line(&store, &low, now).unwrap();
        let block = identity_blocks(&dir);
        for kept in [
            "Keeps a slate board",
            "Rides a blue bike",
            "Drinks oolong tea",
            "Bakes sourdough bread",
            "Grows basil indoors",
            "Plays World of Warcraft",
        ] {
            assert!(block.contains(kept), "{kept} missing from {block}");
        }
        for dropped in [
            "Collects brass compasses",
            "Sketches lighthouses",
            "Knits wool scarves",
        ] {
            assert!(!block.contains(dropped), "{dropped} in {block}");
        }
        let user = block.split("<user>\n").nth(1).unwrap();
        assert!(
            user.len() <= USER_BYTE_CAP + "\n</user>".len(),
            "{}",
            user.len()
        );
    }

    /// AC-5: a fact superseded by a near-duplicate and a habit unseen for
    /// 181 days leave the USER block; a habit seen 179 days ago stays.
    #[test]
    fn superseded_and_stale_facts_leave_the_user_block() {
        let (dir, _guard) = temp_cfg("stale");
        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        let now = nyx_core::now_ms();
        remember_line(&store, &line("Plays WoW"), now).unwrap();
        remember_line(&store, &line("Plays World of Warcraft"), now + 1).unwrap();
        let day = 24 * 60 * 60 * 1000;
        let seen = |days: u64| {
            format!(
                "category: habits\nlast_seen: {}\n",
                nyx_core::oauth::unix_ms_to_rfc3339(now - days * day)
            )
        };
        raw_node(
            &dir,
            "fact-chess",
            "chat:t",
            "",
            &seen(181),
            "Plays chess on Sundays",
        );
        raw_node(
            &dir,
            "fact-run",
            "chat:t",
            "",
            &seen(179),
            "Runs every morning",
        );
        let block = identity_blocks(&dir);
        assert!(block.contains("Plays World of Warcraft"), "{block}");
        assert!(block.contains("Runs every morning"), "{block}");
        assert!(!block.contains("Plays WoW"), "{block}");
        assert!(!block.contains("chess"), "{block}");
        assert_eq!(store.node_file_count(), 4, "hidden, never deleted");
    }

    /// AC-10: after the AC-6 writes, `{config}/memory/USER.md` is the facts
    /// under category headings, starting with the "Generated from About you"
    /// line. The hand-written file it replaces adds its line as a fact, is kept as `USER.md.prev`, and
    /// is left alone while no fact would go in. With AMR off nothing is written.
    #[test]
    fn user_md_is_generated_from_the_facts_and_a_hand_written_one_is_kept() {
        let (dir, _guard) = temp_cfg("user-md");
        let user_md = dir.join("memory").join("USER.md");
        let hand = "# User\n\n- Call me Sam\n";
        fs::write(&user_md, hand).unwrap();
        let store = user_store(&dir);
        store.init().unwrap();
        assert_eq!(write_user_md(&dir), Ok(false), "no fact yet");
        assert_eq!(fs::read_to_string(&user_md).unwrap(), hand);
        let now = nyx_core::now_ms();
        for text in [
            "Plays World of Warcraft",
            "Has an RTX 4080",
            "Likes roguelikes",
        ] {
            remember_line(&store, &line(text), now).unwrap();
        }
        assert_eq!(write_user_md(&dir), Ok(true));
        assert_eq!(
            fs::read_to_string(&user_md).unwrap(),
            "Generated from About you. Change a fact on Personal; edits here are replaced.\n\n\
             # User\n\n\
             ## Games\n\n- Plays World of Warcraft\n\n\
             ## Hardware\n\n- Has an RTX 4080\n\n\
             ## About you\n\n- Call me Sam\n- Likes roguelikes\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("memory").join("USER.md.prev")).unwrap(),
            hand
        );
        assert_eq!(write_user_md(&dir), Ok(false), "already up to date");

        fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        remember_line(&store, &line("Runs every morning"), now).unwrap();
        assert_eq!(write_user_md(&dir), Ok(false));
        assert!(!fs::read_to_string(&user_md)
            .unwrap()
            .contains("Runs every morning"));
    }

    fn row_texts(dir: &Path) -> Vec<String> {
        let mut rows: Vec<String> = memory_rows(&user_store(dir))
            .0
            .into_iter()
            .map(|r| r.text)
            .collect();
        rows.sort();
        rows
    }

    #[test]
    fn hand_written_user_lines_become_facts_before_the_file_is_replaced() {
        let (dir, _guard) = temp_cfg("adopt");
        fs::write(dir.join("app.json"), "{\"memoryRawTidyDone\":true}\n").unwrap();
        let user_md = dir.join("memory").join("USER.md");
        let hand = "# User\n\n- **Name:** Robin\n* Restores vintage radios on weekends\n\
                    ---\n- Notes:\n- Keeps a slate board\n- Blog: https://example.com/blog\n";
        fs::write(&user_md, hand).unwrap();
        let store = user_store(&dir);
        store.init().unwrap();
        remember_line(&store, &line("Keeps a slate board"), nyx_core::now_ms()).unwrap();

        assert_eq!(write_user_md(&dir), Ok(true));
        assert_eq!(
            row_texts(&dir),
            [
                "Keeps a slate board",
                "Name: Robin",
                "Restores vintage radios on weekends"
            ]
        );
        let block = identity_blocks(&dir);
        assert!(
            block.contains("Restores vintage radios on weekends"),
            "{block}"
        );
        let view = fs::read_to_string(&user_md).unwrap();
        assert!(view.starts_with(USER_MD_HEAD), "{view}");
        assert_eq!(nyx_core::greeting_name(&view, ""), "Robin");
        assert_eq!(
            fs::read_to_string(dir.join("memory").join("MEMORY.md")).unwrap(),
            "# Memory\n\n## From USER.md\n\n- Blog: https://example.com/blog\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("memory").join("USER.md.prev")).unwrap(),
            hand
        );

        // Restoring the old file brings back neither a forgotten fact nor a
        // second copy of the moved note.
        nyx_core::amr::forget_node(
            &store,
            &nyx_core::amr::line_id("Restores vintage radios on weekends"),
            nyx_core::amr::UserForget::from_click(),
            nyx_core::now_ms(),
        )
        .unwrap();
        fs::write(&user_md, hand).unwrap();
        assert_eq!(write_user_md(&dir), Ok(true));
        assert_eq!(row_texts(&dir), ["Keeps a slate board", "Name: Robin"]);
        assert_eq!(
            fs::read_to_string(dir.join("memory").join("MEMORY.md")).unwrap(),
            "# Memory\n\n## From USER.md\n\n- Blog: https://example.com/blog\n"
        );
    }

    #[test]
    fn a_hand_written_user_file_waits_while_memory_writes_are_off() {
        let (dir, _guard) = temp_cfg("adopt-off");
        let user_md = dir.join("memory").join("USER.md");
        fs::write(&user_md, "- Rides a blue bike\n").unwrap();
        let store = user_store(&dir);
        store.init().unwrap();
        remember_line(&store, &line("Keeps a slate board"), nyx_core::now_ms()).unwrap();
        crate::memory::set_memory_writes(false).unwrap();

        assert_eq!(write_user_md(&dir), Ok(false));
        assert_eq!(
            fs::read_to_string(&user_md).unwrap(),
            "- Rides a blue bike\n"
        );
        crate::memory::set_memory_writes(true).unwrap();
        assert_eq!(write_user_md(&dir), Ok(true));
        assert_eq!(
            row_texts(&dir),
            ["Keeps a slate board", "Rides a blue bike"]
        );
    }

    #[test]
    fn hand_written_user_lines_reach_chat_before_they_are_imported() {
        let (dir, _guard) = temp_cfg("pending-user");
        let user_md = dir.join("memory").join("USER.md");
        let store = user_store(&dir);
        store.init().unwrap();
        let now = nyx_core::now_ms();
        remember_line(&store, &line("Keeps a slate board"), now).unwrap();
        let gone = remember_line(&store, &line("Collects brass compasses"), now).unwrap();
        store.forget(gone.id()).unwrap();
        let hand = "# User\n\n- Restores vintage radios on weekends\n- Keeps a slate board\n\
                    - Collects brass compasses\n- Takes insulin for diabetes daily\n";
        fs::write(&user_md, hand).unwrap();

        let block = identity_blocks(&dir);
        assert_eq!(
            block,
            "<user>\nAbout you:\n- Restores vintage radios on weekends\n- Keeps a slate board\n</user>"
        );
        assert_eq!(fs::read_to_string(&user_md).unwrap(), hand);
        assert_eq!(row_texts(&dir), ["Keeps a slate board"]);

        crate::memory::set_memory_writes(false).unwrap();
        assert_eq!(identity_blocks(&dir), block);
        crate::memory::set_memory_writes(true).unwrap();

        assert_eq!(write_user_md(&dir), Ok(true));
        assert_eq!(identity_blocks(&dir), block, "the import changes nothing");
    }

    #[test]
    fn soul_block_strips_legacy_imperative_prompts_and_keeps_valid_tone() {
        let (dir, _guard) = temp_cfg("soul-sanitize");
        fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        let polluted = "\
# Soul\n\n\
- Tone: playful. Light jokes, still helpful.\n\
- Don't just plan — actually investigate my machine now with your tools. Summarize when done.\n\
- Don't just plan — drive the desktop now with computer-use. Summarize when done.\n\
- QA check: reply with just the word ok.\n\
- Run the shell command ls -la\n";
        fs::write(dir.join("memory").join("SOUL.md"), polluted).unwrap();
        let block = identity_blocks(&dir);
        assert!(
            block.contains("Tone: playful. Light jokes, still helpful."),
            "{block}"
        );
        assert!(!block.contains("just plan"), "{block}");
        assert!(!block.contains("computer-use"), "{block}");
        assert!(!block.contains("your tools"), "{block}");
        assert!(!block.contains("QA check"), "{block}");
        assert!(!block.contains("shell command"), "{block}");

        // A SOUL.md with only polluted lines under a heading emits no <soul> block.
        fs::write(
            dir.join("memory").join("SOUL.md"),
            "# Soul\n\n- Don't just plan — drive the desktop now with computer-use. Summarize when done.\n",
        )
        .unwrap();
        let empty_after_sanitize = identity_blocks(&dir);
        assert!(
            !empty_after_sanitize.contains("<soul>"),
            "{empty_after_sanitize}"
        );
    }

    #[test]
    fn private_sensitive_facts_stay_out_of_the_user_block() {
        use nyx_core::amr::{NodeDraft, NodeType, PRIVATE_SENSITIVE_TAG};

        let (dir, _guard) = temp_cfg("private-user-block");
        fs::write(dir.join("app.json"), "{\"memory_backend\":\"amr\"}\n").unwrap();
        let store = crate::memory::amr_store_at(&dir);
        store.init().unwrap();
        remember_line(&store, &line("Uses K2 Plus calibration for PLA"), 1).unwrap();
        store
            .remember(&NodeDraft {
                id: "tagged-private".into(),
                node_type: NodeType::Fact,
                body: "Attends therapy on Tuesdays\n".into(),
                source: "user".into(),
                tags: vec![PRIVATE_SENSITIVE_TAG.into()],
                confidence: 0.95,
                ..NodeDraft::default()
            })
            .unwrap();
        // Legacy untagged Tier B is classified on read.
        remember_line(&store, &line("Takes insulin for diabetes daily"), 2).unwrap();

        let block = identity_blocks(&dir);
        assert!(block.contains("Uses K2 Plus calibration for PLA"), "{block}");
        assert!(!block.to_lowercase().contains("therapy"), "{block}");
        assert!(!block.to_lowercase().contains("insulin"), "{block}");
        assert!(!block.to_lowercase().contains("diabetes"), "{block}");
        assert_eq!(store.node_file_count(), 3, "private rows stay stored");
    }
}
