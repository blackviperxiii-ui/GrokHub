//! Memory (cross-platform recode, Phase 3c): the same `MEMORY.md` notes the
//! cabin and the agent loop use. Global notes live in the GrokHub config
//! folder, project notes in the work folder. Secrets never reach the files.

use std::path::Path;

use nyx_core::amr::PersonalGroup;
use serde::Serialize;

/// Bigger than this is not a notes file; the editor refuses it.
const NOTES_CAP: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notes {
    pub global: String,
    pub workspace: String,
    pub global_path: String,
    pub workspace_path: String,
    /// The cabin's AMR store is on, so these files are not what recall reads.
    pub amr: bool,
    /// Learned-memory writes. Off stops notes, guesses and edits.
    pub writes_on: bool,
    /// User-model rows, newest first. A guess an older build left
    /// unapproved is one, marked `proposed`.
    pub rows: Vec<Row>,
    /// The one-time "About you" cleanup, while its Undo lasts.
    pub cleanup: Option<Cleanup>,
    /// Legacy raw chat/command/chitchat cards still in Personal memory.
    pub noise_count: usize,
    /// Active Undo window for the most recent raw chat noise cleanup.
    pub noise_cleanup: Option<Cleanup>,
}

/// "Cleaned up N old entries. Undo" on About you, for 30 days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cleanup {
    /// Old file, browsing and machine lines the cleanup took out.
    pub cleaned: usize,
    /// The last day Undo works, `YYYY-MM-DD` (UTC).
    pub undo_until: String,
}

/// Outcome of archiving legacy raw chat noise cards from Personal memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoiseCleanupResult {
    pub cleaned: usize,
    pub locked: usize,
    pub message: String,
    pub notes: Notes,
}

/// One learned line for the memory panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub id: String,
    pub text: String,
    /// Why this line is here, including the chat turn when it has one.
    pub source: String,
    /// When the line was written or last changed.
    pub updated: String,
    /// A guess an older build left unapproved: not used until "Use it".
    pub proposed: bool,
    /// Kept, but chat, the profile block and the nightly review skip it.
    pub paused: bool,
    /// Which Personal group it shows under, by its plain name.
    pub group: String,
    /// Claims this line corrects, joined for the panel.
    pub corrects: String,
    /// What the fact is about: `games`, `hardware`, … `about`.
    pub category: String,
    /// Other names search finds it by ("wow").
    pub aliases: Vec<String>,
    /// Why this contextual card was saved (outside SOUL.md, MEMORY.md, USER.md).
    pub why_saved: String,
    /// What was learned about the user, workflow, or environment.
    pub learned: String,
    /// What to keep watching, validating, or improving going forward.
    pub continue_learning: String,
    /// User pinned this card so auto-reflection must leave it alone.
    pub pinned: bool,
    /// Typed or edited by the user.
    pub user_edited: bool,
    /// Rolling summary slot key when present.
    pub slot_key: Option<String>,
    /// True when the memory is Tier B sensitive and must stay off ambient surfaces.
    pub private_sensitive: bool,
}

/// The groups a line can be added to, as (key the page sends, name it shows).
pub const ADD_GROUPS: [(&str, PersonalGroup); 5] = [
    ("about", PersonalGroup::About),
    ("likes", PersonalGroup::Likes),
    ("routines", PersonalGroup::Routines),
    ("needs", PersonalGroup::Needs),
    ("thinking", PersonalGroup::Thinking),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub scope: String,
    pub body: String,
}

fn linked() -> String {
    format!(
        "This MEMORY.md is a link to another file. {} does not follow it.",
        nyx_core::brand::product_name()
    )
}

/// A link is refused both ways, as `remember` refuses to write through one,
/// so the editor never shows or replaces the file it points at.
fn read(path: &Path) -> Result<String, String> {
    match std::fs::symlink_metadata(path) {
        Err(_) => Ok(String::new()),
        Ok(meta) if meta.file_type().is_symlink() => Err(linked()),
        Ok(meta) if meta.len() > NOTES_CAP => {
            Err(format!("{} is too large to edit here.", path.display()))
        }
        Ok(_) => std::fs::read_to_string(path).map_err(|e| e.to_string()),
    }
}

pub fn load(workspace: &Path) -> Result<Notes, String> {
    // Every Personal change ends here: USER.md follows the facts.
    let _ = nyx_agent::write_user_md(&nyx_agent::perm::config_dir());
    let global = nyx_agent::global_memory_path();
    let local = nyx_agent::workspace_memory_path(workspace);
    Ok(Notes {
        global: read(&global)?,
        workspace: read(&local)?,
        global_path: global.display().to_string(),
        workspace_path: local.display().to_string(),
        amr: nyx_agent::amr_enabled(),
        writes_on: nyx_agent::memory_writes_enabled(),
        rows: learned_rows(),
        cleanup: cleanup_notice(),
        noise_count: raw_chat_noise_count(),
        noise_cleanup: noise_cleanup_notice(),
    })
}

fn cleanup_notice() -> Option<Cleanup> {
    let notice = nyx_core::amr::migration_notice(&nyx_agent::amr_store(), nyx_core::now_ms())?;
    Some(Cleanup {
        cleaned: notice.cleaned,
        undo_until: nyx_core::oauth::unix_ms_to_rfc3339(notice.undo_until_ms)
            .chars()
            .take(10)
            .collect(),
    })
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
struct NoiseCleanupState {
    done_ms: Option<u64>,
    archived_ids: Vec<String>,
    undone_ms: Option<u64>,
}

fn raw_chat_noise_count() -> usize {
    let store = nyx_agent::amr_store();
    if !store.is_initialized() {
        return 0;
    }
    let (rows, _) = nyx_core::amr::memory_rows(&store);
    rows.iter()
        .filter_map(|row| store.live_node(&row.id))
        .filter(nyx_core::amr::is_raw_chat_noise_node)
        .count()
}

fn noise_cleanup_notice() -> Option<Cleanup> {
    let store = nyx_agent::amr_store();
    let text = std::fs::read_to_string(store.root().join("noise_cleanup.json")).ok()?;
    let state: NoiseCleanupState = serde_json::from_str(&text).ok()?;
    let done_ms = state.done_ms?;
    if state.undone_ms.is_some() || state.archived_ids.is_empty() {
        return None;
    }
    let undo_until_ms =
        done_ms.saturating_add(nyx_core::amr::BACKUP_KEEP_DAYS * 24 * 60 * 60 * 1000);
    if nyx_core::now_ms() >= undo_until_ms {
        return None;
    }
    Some(Cleanup {
        cleaned: state.archived_ids.len(),
        undo_until: nyx_core::oauth::unix_ms_to_rfc3339(undo_until_ms)
            .chars()
            .take(10)
            .collect(),
    })
}

/// Archive legacy raw chat quotes, chitchat, QA checks, and imperative command
/// cards from Personal contextual memory without modifying `SOUL.md`,
/// `MEMORY.md`, or `USER.md`.
pub fn clean_raw_chat_noise(workspace: &Path) -> Result<NoiseCleanupResult, String> {
    let store = open_store()?;
    let report = nyx_core::amr::purge_raw_chat_noise(&store, nyx_core::now_ms())
        .map_err(|err| err.to_string())?;
    let message = match (report.cleaned, report.locked) {
        (0, 0) => "No raw chat quote cards found in Personal contextual memory. SOUL.md, MEMORY.md, and USER.md were not touched.".into(),
        (0, locked) => format!(
            "No unlocked raw chat quote cards found in Personal contextual memory ({locked} private cards stayed locked). SOUL.md, MEMORY.md, and USER.md were not touched."
        ),
        (cleaned, 0) => {
            let cards = if cleaned == 1 { "card" } else { "cards" };
            format!(
                "Archived {cleaned} raw chat quote {cards} from Personal contextual memory. SOUL.md, MEMORY.md, and USER.md were not touched."
            )
        }
        (cleaned, locked) => {
            let cards = if cleaned == 1 { "card" } else { "cards" };
            format!(
                "Archived {cleaned} raw chat quote {cards} from Personal contextual memory ({locked} private cards stayed locked). SOUL.md, MEMORY.md, and USER.md were not touched."
            )
        }
    };
    Ok(NoiseCleanupResult {
        cleaned: report.cleaned,
        locked: report.locked,
        message,
        notes: load(workspace)?,
    })
}

/// Undo the most recent raw chat noise cleanup, restoring archived Personal
/// contextual cards without altering `SOUL.md`, `MEMORY.md`, or `USER.md`.
pub fn restore_raw_chat_noise(workspace: &Path) -> Result<Notes, String> {
    let store = open_store()?;
    if !nyx_core::amr::undo_raw_chat_noise_cleanup(&store, nyx_core::now_ms())
        .map_err(|err| err.to_string())?
    {
        return Err("The raw chat cleanup can't be undone any more.".into());
    }
    load(workspace)
}

/// Undo the one-time "About you" cleanup: every old line comes back byte
/// for byte and its summaries go. Only this click undoes it; it is not a web
/// command.
#[tauri::command]
pub(crate) async fn undo_profile_cleanup(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<Notes, String> {
    let work = crate::workspace(&state);
    crate::off_main(move || {
        let store = open_store()?;
        if !nyx_core::amr::undo_profile_migration(&store, nyx_core::now_ms())
            .map_err(|err| err.to_string())?
        {
            return Err("The cleanup can't be undone any more.".into());
        }
        load(&work)
    })
    .await?
}

/// Archive legacy raw chat quote cards from Personal contextual memory without
/// touching `SOUL.md`, `MEMORY.md`, or `USER.md`. Desktop only.
#[tauri::command]
pub(crate) async fn cleanup_raw_chat_noise(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<NoiseCleanupResult, String> {
    let work = crate::workspace(&state);
    crate::off_main(move || clean_raw_chat_noise(&work)).await?
}

/// Restore raw chat quote cards archived by the most recent noise cleanup.
/// Desktop only.
#[tauri::command]
pub(crate) async fn undo_raw_chat_noise(
    state: tauri::State<'_, crate::ShellState>,
) -> Result<Notes, String> {
    let work = crate::workspace(&state);
    crate::off_main(move || restore_raw_chat_noise(&work)).await?
}

fn learned_rows() -> Vec<Row> {
    let store = nyx_agent::amr_store();
    let (rows, _) = nyx_core::amr::memory_rows(&store);
    rows.into_iter()
        .map(|row| Row {
            group: row.group().label().to_string(),
            paused: row.paused,
            id: row.id,
            text: row.text,
            source: row.source.label(),
            updated: row.updated,
            proposed: row.proposed,
            corrects: row.beside.join("; "),
            category: if row.category_label.is_empty() {
                row.category.as_str().to_string()
            } else {
                row.category_label
            },
            aliases: row.aliases,
            why_saved: row.why_saved,
            learned: row.learned,
            continue_learning: row.continue_learning,
            pinned: row.pinned,
            user_edited: row.user_edited,
            slot_key: row.slot_key,
            private_sensitive: row.private_sensitive,
        })
        .collect()
}

fn open_store() -> Result<nyx_core::amr::AmrStore, String> {
    let store = nyx_agent::amr_store();
    store.init().map_err(|err| err.to_string())?;
    Ok(store)
}

/// Replace a learned line, and its copy in chat memory, with the user's words.
pub fn edit_row(workspace: &Path, id: &str, text: &str) -> Result<Notes, String> {
    let store = open_store()?;
    let now = nyx_core::now_ms();
    let old = store.live_node(id);
    nyx_core::amr::edit_node(&store, id, text, now).map_err(|err| err.to_string())?;
    if let Some(old) = old {
        let dir = nyx_agent::perm::config_dir();
        // The card holds the edit and its old copy stays hidden either way.
        let _ = nyx_agent::temporal_memory::edit_card(&dir, &old, text.trim(), now);
    }
    load(workspace)
}

/// Forget a learned line because the user asked.
pub fn forget_row(workspace: &Path, id: &str) -> Result<Notes, String> {
    let store = open_store()?;
    nyx_core::amr::forget_node(
        &store,
        id,
        nyx_core::amr::UserForget::from_click(),
        nyx_core::now_ms(),
    )
    .map_err(|err| err.to_string())?;
    load(workspace)
}

/// Undo forgetting a learned line, restoring it and its search index entry.
pub fn undo_forget_row(workspace: &Path, id: &str) -> Result<Notes, String> {
    let store = open_store()?;
    nyx_core::amr::undo_forget_node(&store, id).map_err(|err| err.to_string())?;
    load(workspace)
}

/// Activate a proposed line.
pub fn approve_row(workspace: &Path, id: &str) -> Result<Notes, String> {
    let store = open_store()?;
    nyx_core::amr::approve_node(&store, id, nyx_core::now_ms()).map_err(|err| err.to_string())?;
    load(workspace)
}

/// Keep a line but stop using it (`paused`), or use it again. A paused line
/// also leaves a Pulse card an earlier build's nightly dream posted quoting
/// it.
pub fn pause_row(workspace: &Path, id: &str, paused: bool) -> Result<Notes, String> {
    let store = open_store()?;
    let text = paused
        .then(|| learned_rows().into_iter().find(|row| row.id == id))
        .flatten()
        .map(|row| row.text);
    nyx_core::amr::pause_node(&store, id, paused).map_err(|err| err.to_string())?;
    if let Some(text) = text {
        drop_dream_cards(Some(&text))?;
    }
    load(workspace)
}

/// Pin or unpin a Personal card so dialogue reflection cannot overwrite it.
pub fn pin_row(workspace: &Path, id: &str, pinned: bool) -> Result<Notes, String> {
    let store = open_store()?;
    nyx_core::amr::pin_node(&store, id, pinned).map_err(|err| err.to_string())?;
    load(workspace)
}

/// Take the nightly model dream's morning cards off Pulse: every one
/// (`quoting` is `None`, for Wipe), or each that quotes `quoting` (for
/// Pause). Those cards count what the dream proposed; one an earlier build
/// posted quoted the line it proposed, maybe cut short.
fn drop_dream_cards(quoting: Option<&str>) -> Result<(), String> {
    let quotes = |body: &str, line: &str| {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        let Some(rest) = body.strip_prefix("Proposed ") else {
            return false;
        };
        let rest = rest.strip_suffix('…').unwrap_or(rest);
        !line.is_empty() && !rest.is_empty() && (rest.starts_with(&line) || line.starts_with(rest))
    };
    crate::pulse::edit_cards(&nyx_agent::perm::config_dir(), &mut |cards| {
        let before = cards.len();
        cards.retain(|card| {
            card.source_id != nyx_core::amr::MORNING_CARD_SOURCE
                || quoting.is_some_and(|line| {
                    !card.body.as_deref().is_some_and(|body| quotes(body, line))
                })
        });
        // Saved when a card went: the count is the number removed.
        before - cards.len()
    })
    .map(|_| ())
}

/// Add a line about the user in their own words, under one group.
pub fn add_fact(workspace: &Path, text: &str, group: &str) -> Result<Notes, String> {
    let Some((_, group)) = ADD_GROUPS.iter().find(|(key, _)| *key == group) else {
        return Err("Pick a group for the line.".into());
    };
    if text.trim().is_empty() {
        return Err("Write the line first.".into());
    }
    let store = open_store()?;
    nyx_core::amr::add_fact(&store, text, *group, nyx_core::now_ms())
        .map_err(|err| err.to_string())?;
    load(workspace)
}

/// The export file's name: dated, so a second export never replaces the first.
fn export_name(now_ms: u64) -> String {
    let day: String = nyx_core::oauth::unix_ms_to_rfc3339(now_ms)
        .chars()
        .take(10)
        .collect();
    format!(
        "{} - what it knows about you {day}.md",
        nyx_core::brand::product_name()
    )
}

/// Everything learned about the user, as one readable file in `dir`.
/// Returns where it went.
pub fn export_to(dir: &Path) -> Result<String, String> {
    let store = nyx_agent::amr_store();
    let now = nyx_core::now_ms();
    let mut text = nyx_core::amr::personal_export(&store, now);
    let (rows, _) = nyx_core::amr::memory_rows(&store);
    let listed: Vec<String> = rows
        .iter()
        .map(|r| nyx_core::temporal_memory::normalize(&r.text))
        .collect();
    let saved: String =
        nyx_agent::temporal_memory::saved_facts(&nyx_agent::perm::config_dir(), "", now)
            .unwrap_or_default()
            .into_iter()
            .filter(|(fact, _)| !listed.contains(&nyx_core::temporal_memory::normalize(fact)))
            .map(|(fact, at)| format!("- {fact} · {at}\n"))
            .collect();
    if !saved.is_empty() {
        if rows.is_empty() {
            text = text.replacen("\nNothing learned yet.\n", "", 1);
        }
        text.push_str(&format!("\n## Saved from chat\n\n{saved}"));
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(export_name(now));
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(path.display().to_string())
}

/// Bring the Obsidian-friendly wiki of the plain memory up to date
/// (`amr/wiki/`). Returns the page's line. Private lines never get a page.
pub fn export_wiki() -> Result<String, String> {
    wiki_line(&nyx_agent::amr_store())
}

/// The memory as a graph for the Memory page's map: live nodes, newest
/// first, with their edges. A private line comes back with no words.
pub fn graph() -> Result<nyx_core::amr::MemoryGraph, String> {
    nyx_agent::amr_store()
        .graph(nyx_core::amr::GRAPH_NODE_CAP)
        .map_err(|e| format!("{e:?}"))
}

fn wiki_line(store: &nyx_core::amr::AmrStore) -> Result<String, String> {
    let done = store.export_wiki().map_err(|e| format!("{e:?}"))?;
    let pages = match done.pages {
        1 => "1 page".to_string(),
        n => format!("{n} pages"),
    };
    let mut line = format!(
        "The wiki in {} has {pages} ({} changed, {} removed).",
        store.wiki_dir().display(),
        done.written,
        done.removed
    );
    match done.private {
        0 => {}
        1 => line.push_str(" 1 private line stays out of it."),
        n => line.push_str(&format!(" {n} private lines stay out of it.")),
    }
    Ok(line)
}

/// What Wipe did, for the page's line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wiped {
    pub removed: usize,
    pub locked: usize,
    pub notes: Notes,
}

const WIPE_WHILE_DREAMING: &str =
    "A memory dream is running. Nothing was wiped; try Wipe again when it's done.";

/// The notes files about the user that Wipe empties, beside the learned lines.
/// SOUL.md is how the app talks, not about the user, so it stays.
const WIPED_NOTES: [&str; 2] = ["USER.md", "MEMORY.md"];

/// Delete every learned line about the user for good, and empty the global
/// USER.md and MEMORY.md, leaving no copy of them: not the `.prev` copy a
/// save keeps, dream's backup, the recall index, the wiki's pages, the
/// nightly dream's Pulse cards or Pulse's "From memory" topics. Project notes in the work folder are the
/// project's, so they stay, and so does session memory, the chats' own words;
/// `/forget <topic>` takes lines out of both. A running memory dream holds
/// lines it read before the Wipe and would write them back after it (its
/// report, its proposals), so Wipe doesn't run beside one: while a dream runs
/// it says so and changes nothing. A dream of MEMORY.md (`/dream` reaching
/// the engine) that read the notes before the Wipe finds them changed when it
/// is done and leaves them as the Wipe left them.
pub fn wipe(workspace: &Path) -> Result<Wiped, String> {
    let _one = match DREAM.try_lock() {
        Ok(one) => one,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Err(WIPE_WHILE_DREAMING.into()),
    };
    // Held through emptying the notes and deleting their copies.
    let held = nyx_agent::lock_notes()?;
    let store = open_store()?;
    let report = nyx_core::amr::wipe_user_model(&store, nyx_core::amr::UserForget::from_click())
        .map_err(|err| err.to_string())?;
    let dir = nyx_agent::global_memory_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    for name in WIPED_NOTES {
        let _ = std::fs::remove_file(dir.join(format!("{name}.prev")));
        let path = dir.join(name);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            std::fs::write(&path, format!("# {name}\n")).map_err(|e| e.to_string())?;
        }
    }
    let temporal_removed = nyx_agent::temporal_memory::wipe(&nyx_agent::perm::config_dir())?;
    #[cfg(desktop)]
    crate::proactive::conversations::clear_pending(&nyx_agent::perm::config_dir())?;
    #[cfg(desktop)]
    crate::creative_moments::clear(&nyx_agent::perm::config_dir())?;
    nyx_agent::drop_global_copies(&held)?;
    drop(held);
    drop_dream_cards(None)?;
    // Pulse's "From memory" topics were copied out of the notes just emptied.
    crate::interests::update(&nyx_agent::perm::config_dir(), |p| {
        p.drop_source(nyx_core::interests::InterestSource::Memory)
    })?;
    Ok(Wiped {
        removed: report.removed + temporal_removed,
        locked: report.locked,
        notes: load(workspace)?,
    })
}

/// The memory off switch. On removes the key. Returns the notes as they read now.
pub fn set_writes(workspace: &Path, on: bool) -> Result<Notes, String> {
    nyx_agent::set_memory_writes(on)?;
    load(workspace)
}

/// A save over the generated USER.md is refused: it follows the facts.
pub const GENERATED: &str =
    "USER.md is generated from About you. Change a fact on Personal instead.";

pub const CHANGED: &str =
    "This file changed since you opened it, maybe from chat. Your edit was not saved; the page now shows the new text.";

/// Saves one file as edited. `base` is the text the editor started from; if
/// the file no longer holds it (chat remembered something meanwhile), nothing
/// is written. Secrets are redacted first; the bool says so.
pub fn save(
    workspace: &Path,
    global: bool,
    text: &str,
    base: &str,
) -> Result<(Notes, bool), String> {
    let path = if global {
        nyx_agent::global_memory_path()
    } else {
        nyx_agent::workspace_memory_path(workspace)
    };
    // Held from the stale-edit check through the write, so a dream's
    // write-back can't land between them.
    let _held = nyx_agent::lock_notes()?;
    if read(&path)? != base {
        return Err(CHANGED.into());
    }
    let stored = nyx_core::redact_secrets(text);
    if !stored.is_empty() && !nyx_core::is_plain_text(&stored) {
        return Err("Notes must be plain text.".into());
    }
    let redacted = stored != text;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut body = stored.trim_end().to_string();
    if !body.is_empty() {
        body.push('\n');
    }
    if body.len() as u64 > NOTES_CAP {
        return Err("Notes are limited to 1 MB. Nothing was saved.".into());
    }
    write_notes_file(&path, &body)?;
    Ok((load(workspace)?, redacted))
}

/// Write `body` to `path`, keeping `{name}.prev` when the current file fits the
/// notes cap — same safety as the cabin's `write_memory` (plain text already
/// checked by the caller; no symlink follow on the replace).
fn write_notes_file(path: &Path, body: &str) -> Result<(), String> {
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return Err(linked());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let prev = path.with_file_name(format!("{name}.prev"));
        if path.exists()
            && std::fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX) <= NOTES_CAP
        {
            let _ = std::fs::copy(path, &prev);
        }
    }
    std::fs::write(path, body).map_err(|e| e.to_string())
}

/// Adds one line, like `/remember`. `global` files it in the global notes.
pub fn add(workspace: &Path, text: &str, global: bool) -> Result<String, String> {
    let line = if global {
        format!("global: {}", text.trim())
    } else {
        text.trim().to_string()
    };
    nyx_agent::remember(workspace, &line)
}

pub fn search(workspace: &Path, query: &str) -> Result<Vec<Hit>, String> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut hits: Vec<Hit> = nyx_agent::search_memory(workspace, query)?
        .into_iter()
        .map(|hit| Hit {
            scope: hit.scope,
            body: hit.body,
        })
        .collect();
    let dir = nyx_agent::perm::config_dir();
    let saved = nyx_agent::temporal_memory::saved_facts(&dir, query, nyx_core::now_ms())
        .unwrap_or_default();
    for (fact, _) in saved {
        let body = nyx_core::redact_recall(&fact).0;
        if !hits.iter().any(|hit| hit.body.trim() == body) {
            hits.push(Hit {
                scope: CHAT_MEMORY.into(),
                body,
            });
        }
    }
    Ok(hits)
}

/// What `/recall` and `/forget` call the facts chat saved with `remember`.
const CHAT_MEMORY: &str = "chat memory";

/// The learned cards behind `ids`, read before they are forgotten.
fn cards(store: &nyx_core::amr::AmrStore, ids: &[String]) -> Vec<nyx_core::amr::Node> {
    ids.iter().filter_map(|id| store.live_node(id)).collect()
}

/// How many lines a recall or a preview shows before it says "and N more".
const SHOWN: usize = 8;

fn clip(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= 100 {
        return flat;
    }
    let cut: String = flat.chars().take(99).collect();
    format!("{}…", cut.trim_end())
}

fn listed(lines: &[String]) -> String {
    let mut out: Vec<String> = lines.iter().take(SHOWN).map(|l| format!("- {l}")).collect();
    if lines.len() > SHOWN {
        out.push(format!("…and {} more", lines.len() - SHOWN));
    }
    out.join("\n")
}

/// `/recall <query>`: what the notes and the learned lines say about it,
/// through the same search the agent's own recall uses.
pub fn recall(workspace: &Path, query: &str) -> Result<String, String> {
    let query = query.trim();
    if query.is_empty() {
        return Err("Type what to recall after /recall.".into());
    }
    let hits = search(workspace, query)?;
    if hits.is_empty() {
        return Ok(format!("Nothing in memory matches {query}."));
    }
    let lines: Vec<String> = hits
        .iter()
        .map(|h| format!("{}: {}", h.scope, clip(&h.body)))
        .collect();
    Ok(format!("Recalled for {query}\n{}", listed(&lines)))
}

/// A throwaway copy of the learned-notes store, so a command can show what it
/// would remove by running for real on the copy. Gone when dropped.
struct Trial {
    root: std::path::PathBuf,
    store: nyx_core::amr::AmrStore,
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// A trial folder's name starts with this. It sits beside `amr` in the
/// config folder, never inside it and never in the shared temp folder.
const TRIAL_PREFIX: &str = "amr-trial-";
/// A trial lives for milliseconds. One older than this was left by a run
/// that was killed mid-command.
const TRIAL_STALE: std::time::Duration = std::time::Duration::from_secs(600);

/// Removes the trial folders a killed run left in `config`.
fn sweep_trials(config: &Path, now: std::time::SystemTime) {
    let Ok(entries) = std::fs::read_dir(config) else {
        return;
    };
    for entry in entries.flatten() {
        let ours = entry
            .file_name()
            .to_string_lossy()
            .starts_with(TRIAL_PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        let stale = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age > TRIAL_STALE);
        if ours && stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn trial() -> Result<Trial, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let config = nyx_agent::perm::config_dir();
    std::fs::create_dir_all(&config).map_err(|e| e.to_string())?;
    sweep_trials(&config, std::time::SystemTime::now());
    let root = config.join(format!(
        "{TRIAL_PREFIX}{}-{}-{}",
        std::process::id(),
        nyx_core::now_ms(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    // A new folder only the owner can open; a name already taken is an error.
    #[cfg(unix)]
    let folder = {
        let mut folder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder
    };
    #[cfg(not(unix))]
    let folder = std::fs::DirBuilder::new();
    folder.create(&root).map_err(|e| e.to_string())?;
    let amr = root.join("amr");
    let source = config.join("amr");
    let filled = if source.is_dir() {
        copy_tree(&source, &amr)
    } else {
        std::fs::create_dir_all(&amr)
    };
    if let Err(err) = filled {
        let _ = std::fs::remove_dir_all(&root);
        return Err(err.to_string());
    }
    let vault = nyx_agent::harness::LearnedVault::new(&config);
    let store = nyx_core::amr::AmrStore::at(amr).with_sealer(std::sync::Arc::new(vault));
    Ok(Trial { root, store })
}

/// What a destructive memory command answers before it changes anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// Nothing would change; say so.
    Nothing(String),
    /// Ask with this text, listing what goes.
    Ask(String),
}

fn global_notes() -> Result<String, String> {
    read(&nyx_agent::global_memory_path())
}

/// The project's own notes, where `/remember` files a line.
fn project_notes(workspace: &Path) -> Result<String, String> {
    read(&nyx_agent::workspace_memory_path(workspace))
}

fn count_lines(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty()).count()
}

fn lines_word(n: usize) -> &'static str {
    if n == 1 {
        "line"
    } else {
        "lines"
    }
}

/// `text` without the lines a forget on `topic` drops, and those lines.
/// Every other byte stays as it was (line endings, blank lines): the project
/// file is one the person also edits by hand.
fn without_topic(text: &str, topic: &str) -> (String, Vec<String>) {
    let mut kept = String::new();
    let mut gone = Vec::new();
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if !bare.trim().is_empty() && nyx_core::forget_topic(bare, topic).is_empty() {
            gone.push(clip(bare));
        } else {
            kept.push_str(line);
        }
    }
    (kept, gone)
}

/// The non-blank lines of `before` that `after` no longer holds, whole.
fn dropped_lines(before: &str, after: &str) -> Vec<String> {
    let kept: std::collections::BTreeSet<&str> = after.lines().map(str::trim).collect();
    before
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !kept.contains(l))
        .map(str::to_string)
        .collect()
}

/// What a forget on a topic would remove.
struct ForgetHits {
    /// Learned lines it would tombstone.
    learned: Vec<String>,
    /// Facts in chat memory it would delete.
    chat: Vec<String>,
    /// Lines it would drop from the global MEMORY.md.
    global: Vec<String>,
    /// Lines it would drop from the project's MEMORY.md.
    project: Vec<String>,
    /// Chat lines it would drop from session memory (the pre-compaction flush).
    session: Vec<String>,
}

/// Reads what `/forget <topic>` would remove without changing anything: the
/// learned lines come from running the forget on a throwaway copy.
fn forget_hits(workspace: &Path, topic: &str) -> Result<ForgetHits, String> {
    let mut learned = Vec::new();
    let mut going = Vec::new();
    if nyx_agent::amr_enabled() {
        let trial = trial()?;
        let gone = trial
            .store
            .forget_matching(topic)
            .map_err(|e| e.to_string())?;
        let store = nyx_agent::amr_store();
        going = cards(&store, &gone.forgotten);
        let (rows, _) = nyx_core::amr::memory_rows(&store);
        for id in &gone.forgotten {
            if let Some(row) = rows.iter().find(|r| &r.id == id) {
                learned.push(clip(&row.text));
            }
        }
    }
    let chat =
        nyx_agent::temporal_memory::facts_about(&nyx_agent::perm::config_dir(), topic, &going)?
            .iter()
            .map(|fact| clip(&nyx_core::redact_recall(fact).0))
            .collect();
    let before = global_notes()?;
    let after = nyx_core::forget_topic(&before, topic);
    let global = before
        .lines()
        .filter(|l| !l.trim().is_empty() && !after.lines().any(|k| k == *l))
        .map(clip)
        .collect();
    let (_, project) = without_topic(&project_notes(workspace)?, topic);
    let session = nyx_agent::session_lines_about(topic)
        .iter()
        .map(|line| clip(line))
        .collect();
    Ok(ForgetHits {
        learned,
        chat,
        global,
        project,
        session,
    })
}

/// `/forget [topic]` without a yes: what would go. With no topic only the
/// global MEMORY.md is emptied, as in the cabin, and the ask says the
/// project's notes stay.
pub fn forget_plan(workspace: &Path, topic: Option<&str>) -> Result<Plan, String> {
    let Some(topic) = topic.map(str::trim).filter(|t| !t.is_empty()) else {
        let lines = count_lines(&global_notes()?);
        let project = project_notes(workspace).map_or(0, |text| count_lines(&text));
        let stays = format!(
            "The project MEMORY.md ({project} {}) stays",
            lines_word(project)
        );
        if lines == 0 {
            let mut text = "MEMORY.md is already empty.".to_string();
            if project > 0 {
                text.push_str(&format!(" {stays}; /forget <topic> removes lines from it."));
            }
            return Ok(Plan::Nothing(text));
        }
        let mut ask = format!(
            "Empty MEMORY.md? All {lines} {} go. Learned lines stay; /forget <topic> removes those.",
            lines_word(lines)
        );
        if project > 0 {
            ask.push_str(&format!(" {stays} too."));
        }
        return Ok(Plan::Ask(ask));
    };
    let hits = forget_hits(workspace, topic)?;
    if hits.learned.is_empty()
        && hits.chat.is_empty()
        && hits.global.is_empty()
        && hits.project.is_empty()
        && hits.session.is_empty()
    {
        return Ok(Plan::Nothing(format!(
            "Nothing in memory mentions {topic}."
        )));
    }
    let mut all: Vec<String> = hits
        .learned
        .iter()
        .map(|l| format!("learned: {l}"))
        .collect();
    all.extend(hits.chat.iter().map(|l| format!("{CHAT_MEMORY}: {l}")));
    all.extend(hits.global.iter().map(|l| format!("MEMORY.md: {l}")));
    all.extend(
        hits.project
            .iter()
            .map(|l| format!("project MEMORY.md: {l}")),
    );
    all.extend(hits.session.iter().map(|l| format!("session memory: {l}")));
    Ok(Plan::Ask(format!(
        "Forget {topic}? These go:\n{}",
        listed(&all)
    )))
}

/// `/forget [topic] --yes`. Learned lines get a tombstone and the topic's
/// lines leave the global MEMORY.md, the cabin's own pair of steps, and they
/// leave the project's MEMORY.md too, where `/remember` files a line, and
/// session memory, where a chat's own words go before it compacts. Facts in
/// chat memory on the topic, or copied from those lines, are deleted. With no
/// topic the global file is emptied.
pub fn forget(workspace: &Path, topic: Option<&str>) -> Result<String, String> {
    let path = nyx_agent::global_memory_path();
    // Held from the first read of the notes through the last write, so a
    // dream of MEMORY.md that read them before writes its rewrite first (and
    // this reads that), or finds them changed and leaves them be.
    let held = nyx_agent::lock_notes()?;
    let Some(topic) = topic.map(str::trim).filter(|t| !t.is_empty()) else {
        let before = read(&path)?;
        nyx_agent::note_forgotten_lines(&held, &dropped_lines(&before, ""))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, "").map_err(|e| e.to_string())?;
        return Ok("Forgot MEMORY.md".into());
    };
    // Both files are read before anything changes: one this can't read (a
    // link, not text) stops the command with nothing half done.
    let before = read(&path)?;
    let local = nyx_agent::workspace_memory_path(workspace);
    let local_before = read(&local)?;
    let (local_after, local_gone) = without_topic(&local_before, topic);
    let dir = nyx_agent::perm::config_dir();
    nyx_agent::temporal_memory::facts_about(&dir, topic, &[])?;
    // Session memory reads all its files before it writes any, so one it
    // can't read also stops the command here with nothing changed.
    let session_gone = nyx_agent::forget_session_topic(&held, topic)?;
    let mut parts = Vec::new();
    let mut going = Vec::new();
    if nyx_agent::amr_enabled() {
        let store = open_store()?;
        let mut live = store.live_from_source("").0;
        let done = store.forget_matching(topic).map_err(|e| e.to_string())?;
        live.retain(|node| done.forgotten.contains(&node.id));
        going = live;
        let n = done.forgotten.len();
        parts.push(format!(
            "{n} {} in the memory repo",
            if n == 1 { "note" } else { "notes" }
        ));
        if done.locked > 0 {
            parts.push(format!("{} private not checked", done.locked));
        }
    }
    let chat_gone = nyx_agent::temporal_memory::forget_topic(&dir, topic, &going)?;
    if chat_gone > 0 {
        let noun = if chat_gone == 1 { "fact" } else { "facts" };
        parts.push(format!("{chat_gone} {noun} in {CHAT_MEMORY}"));
    }
    let after = nyx_core::forget_topic(&before, topic);
    // Kept in the same record session memory keeps, before the lines leave:
    // a Restore of an older copy (`MEMORY.md.prev`) then leaves them out.
    let mut gone = dropped_lines(&before, &after);
    gone.extend(dropped_lines(&local_before, &local_after));
    nyx_agent::note_forgotten_lines(&held, &gone)?;
    #[cfg(test)]
    tests::forget_step();
    if after != before {
        std::fs::write(&path, after).map_err(|e| e.to_string())?;
    }
    if !local_gone.is_empty() {
        std::fs::write(&local, local_after).map_err(|e| e.to_string())?;
        parts.push(format!(
            "{} {} in the project MEMORY.md",
            local_gone.len(),
            lines_word(local_gone.len())
        ));
    }
    if !session_gone.is_empty() {
        parts.push(format!(
            "{} {} in session memory",
            session_gone.len(),
            lines_word(session_gone.len())
        ));
    }
    Ok(if parts.is_empty() {
        format!("Forgot {topic}")
    } else {
        format!("Forgot {topic}: {}", parts.join(", "))
    })
}

/// Memory retention in days, from `app.json` (the cabin's setting). 0 keeps
/// everything; the default is 90. The cabin writes camelCase `amrRetentionDays`.
pub fn retention_days() -> u64 {
    retention_setting().days as u64
}

/// The cabin's Settings → Memory retention choices (days; 0 keeps everything).
pub const RETENTION_CHOICES: [u32; 6] = [30, 60, 90, 180, 365, 0];
/// The cabin's Settings → Auto-archive idle chats choices.
pub const ARCHIVE_CHOICES: [u32; 5] = [0, 7, 14, 30, 90];
const RETENTION_KEY: &str = "amrRetentionDays";
const ARCHIVE_KEY: &str = "chatArchiveDays";
const RAW_TIDY_KEY: &str = "memoryRawTidyDone";
const MEMORY_SEED: &str = "# Memory\n\nLong-term notes.\n";
const DEFAULT_RETENTION: u32 = 90;
const DEFAULT_ARCHIVE: u32 = 14;

fn app_u32(key: &str, snake: &str, default: u32) -> u32 {
    let path = nyx_agent::perm::config_dir().join("app.json");
    let Ok(text) = std::fs::read_to_string(path) else {
        return default;
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return default;
    };
    v.get(key)
        .or_else(|| v.get(snake))
        .and_then(|n| n.as_i64())
        .map(|n| n.clamp(0, 3650) as u32)
        .unwrap_or(default)
}

fn app_bool(key: &str, default: bool) -> bool {
    let path = nyx_agent::perm::config_dir().join("app.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get(key).and_then(|n| n.as_bool()))
        .unwrap_or(default)
}

fn patch_app(pairs: &[(&str, serde_json::Value)]) -> Result<(), String> {
    nyx_core::app_json::patch(&nyx_agent::perm::config_dir(), pairs)
}

fn retention_label(days: u32) -> String {
    if days == 0 {
        "Keep everything".into()
    } else {
        format!("{days} days")
    }
}

fn archive_label(days: u32) -> String {
    if days == 0 {
        "Off".into()
    } else {
        format!("{days} days")
    }
}

/// Settings → Behavior → Memory retention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionSetting {
    pub days: u32,
    pub label: String,
    pub choices: Vec<RetentionChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionChoice {
    pub days: u32,
    pub label: String,
}

pub fn retention_setting() -> RetentionSetting {
    let days = app_u32(RETENTION_KEY, "amr_retention_days", DEFAULT_RETENTION);
    RetentionSetting {
        days,
        label: retention_label(days),
        choices: RETENTION_CHOICES
            .iter()
            .map(|&d| RetentionChoice {
                days: d,
                label: retention_label(d),
            })
            .collect(),
    }
}

pub fn set_retention(days: u32) -> Result<RetentionSetting, String> {
    if !RETENTION_CHOICES.contains(&days) {
        return Err("Pick a Memory retention choice.".into());
    }
    patch_app(&[(RETENTION_KEY, days.into())])?;
    Ok(retention_setting())
}

/// Settings → Behavior → Auto-archive idle chats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveSetting {
    pub days: u32,
    pub label: String,
    pub choices: Vec<RetentionChoice>,
}

pub fn archive_setting() -> ArchiveSetting {
    let days = app_u32(ARCHIVE_KEY, "chat_archive_days", DEFAULT_ARCHIVE);
    ArchiveSetting {
        days,
        label: archive_label(days),
        choices: ARCHIVE_CHOICES
            .iter()
            .map(|&d| RetentionChoice {
                days: d,
                label: archive_label(d),
            })
            .collect(),
    }
}

pub fn set_archive(days: u32) -> Result<ArchiveSetting, String> {
    if !ARCHIVE_CHOICES.contains(&days) {
        return Err("Pick an auto-archive choice.".into());
    }
    patch_app(&[(ARCHIVE_KEY, days.into())])?;
    Ok(archive_setting())
}

fn memory_dir() -> std::path::PathBuf {
    nyx_agent::global_memory_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| nyx_agent::perm::config_dir().join("memory"))
}

fn tab_path(name: &str) -> Result<std::path::PathBuf, String> {
    match name {
        "SOUL.md" | "USER.md" | "MEMORY.md" => Ok(memory_dir().join(name)),
        _ => Err("Pick SOUL.md, USER.md or MEMORY.md.".into()),
    }
}

/// SOUL.md, USER.md and MEMORY.md as they are on disk, each with when it
/// last changed (Unix ms, 0 when it isn't there), for what `/sync` hands to
/// a paired computer. A link or an oversized file is refused, as the Memory
/// page refuses it.
pub fn tab_files() -> Result<Vec<(&'static str, String, u64)>, String> {
    ["SOUL.md", "USER.md", "MEMORY.md"]
        .into_iter()
        .map(|name| tab_file(name).map(|(body, at)| (name, body, at)))
        .collect()
}

/// One memory tab as [`tab_files`] reads it: its text, and when it last
/// changed.
pub fn tab_file(name: &str) -> Result<(String, u64), String> {
    let path = tab_path(name)?;
    let body = read(&path)?;
    let at = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Ok((body, at))
}

/// Pending SelfManage SOUL.md change the Memory page can roll back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoulRollback {
    pub reason: String,
    pub seq: u64,
    pub can_rollback: bool,
}

/// The three Memory page tabs (global config folder), plus the one-time tidy offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFiles {
    pub soul: String,
    pub user: String,
    pub memory: String,
    pub soul_path: String,
    pub user_path: String,
    pub memory_path: String,
    pub soul_prev: bool,
    pub user_prev: bool,
    pub memory_prev: bool,
    /// Old chat lines still in MEMORY.md, offered once for removal.
    pub raw_lines: Vec<String>,
    pub raw_tidy_done: bool,
    /// Auto SOUL.md change waiting for a one-click Rollback, when any.
    pub soul_rollback: Option<SoulRollback>,
}

fn prev_exists(name: &str) -> bool {
    let path = memory_dir().join(format!("{name}.prev"));
    std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

pub fn load_files() -> Result<MemoryFiles, String> {
    // The USER.md tab shows the facts as they are now.
    let _ = nyx_agent::write_user_md(&nyx_agent::perm::config_dir());
    let soul = tab_path("SOUL.md")?;
    let user = tab_path("USER.md")?;
    let memory = tab_path("MEMORY.md")?;
    let memory_body = read(&memory)?;
    let mut raw_tidy_done = app_bool(RAW_TIDY_KEY, false);
    let raw_lines = if raw_tidy_done {
        Vec::new()
    } else {
        nyx_core::learn_notes::raw_chat_lines(&memory_body, MEMORY_SEED)
    };
    // Nothing from the old reflect: never offer again for lines the user writes.
    if raw_lines.is_empty() && !raw_tidy_done {
        let _ = patch_app(&[(RAW_TIDY_KEY, true.into())]);
        raw_tidy_done = true;
    }
    let soul_rollback = nyx_agent::personal_evolve::soul_rollback_info(
        &nyx_agent::perm::config_dir(),
    )
    .map(|info| SoulRollback {
        reason: info.reason,
        seq: info.seq,
        can_rollback: info.can_rollback,
    });
    Ok(MemoryFiles {
        soul: read(&soul)?,
        user: read(&user)?,
        memory: memory_body,
        soul_path: soul.display().to_string(),
        user_path: user.display().to_string(),
        memory_path: memory.display().to_string(),
        soul_prev: prev_exists("SOUL.md"),
        user_prev: prev_exists("USER.md"),
        memory_prev: prev_exists("MEMORY.md"),
        raw_lines,
        raw_tidy_done,
        soul_rollback,
    })
}

/// Roll back the latest SelfManage SOUL.md ChangeLedger write.
pub fn rollback_soul() -> Result<MemoryFiles, String> {
    let cfg = nyx_agent::perm::config_dir();
    nyx_agent::personal_evolve::undo_soul_change(&cfg).map_err(|err| err.to_string())?;
    load_files()
}

/// Save one Memory tab. `base` is the editor's starting text (stale-edit check).
pub fn save_file(name: &str, text: &str, base: &str) -> Result<(MemoryFiles, bool), String> {
    let path = tab_path(name)?;
    let _held = nyx_agent::lock_notes()?;
    let now = read(&path)?;
    if name == "USER.md" && now.starts_with(nyx_core::amr::USER_MD_HEAD) {
        return Err(GENERATED.into());
    }
    if now != base {
        return Err(CHANGED.into());
    }
    let stored = nyx_core::redact_secrets(text);
    if !stored.is_empty() && !nyx_core::is_plain_text(&stored) {
        return Err("Notes must be plain text.".into());
    }
    let redacted = stored != text;
    let mut body = stored.trim_end().to_string();
    if !body.is_empty() {
        body.push('\n');
    }
    if body.len() as u64 > NOTES_CAP {
        return Err("Notes are limited to 1 MB. Nothing was saved.".into());
    }
    write_notes_file(&path, &body)?;
    Ok((load_files()?, redacted))
}

/// Restore `{name}.prev` over the current tab file. The copy can be older
/// than a `/forget`: a line that forget took out stays out.
pub fn restore_file(name: &str) -> Result<MemoryFiles, String> {
    let path = tab_path(name)?;
    let prev_path = memory_dir().join(format!("{name}.prev"));
    let held = nyx_agent::lock_notes()?;
    let prev = read(&prev_path)?;
    if prev.is_empty() {
        return Err(format!("no {name}.prev"));
    }
    let prev = nyx_agent::without_forgotten_lines(&held, &prev, &read(&path)?)?;
    // Restore replaces the current body; keep a .prev of what was open first.
    write_notes_file(&path, &prev)?;
    load_files()
}

/// Move `pulse:` ledger lines still in MEMORY.md into `memory/pulse-ledger.md`.
pub fn tidy_ledger() -> Result<MemoryFiles, String> {
    use nyx_core::pulse::{merge_ledger, split_ledger, LEDGER_FILE};
    let memory_path = tab_path("MEMORY.md")?;
    let ledger_path = memory_dir().join(LEDGER_FILE);
    if memory_path
        .symlink_metadata()
        .ok()
        .is_some_and(|m| m.len() > NOTES_CAP)
        || ledger_path
            .symlink_metadata()
            .ok()
            .is_some_and(|m| m.len() > NOTES_CAP)
    {
        return load_files();
    }
    let _held = nyx_agent::lock_notes()?;
    let memory = read(&memory_path)?;
    if !memory.contains("pulse:") {
        return load_files();
    }
    let (kept, moved) = split_ledger(&memory);
    if moved.is_empty() {
        return load_files();
    }
    let ledger = read(&ledger_path).unwrap_or_default();
    let mut merged = merge_ledger(&ledger, &moved);
    while merged.len() as u64 > NOTES_CAP {
        match merged.find('\n') {
            Some(i) => {
                merged.drain(..=i);
            }
            None => merged.clear(),
        }
    }
    write_notes_file(&ledger_path, &merged)?;
    write_notes_file(&memory_path, &kept)?;
    load_files()
}

/// Drop the one-time raw-chat tidy offer without changing MEMORY.md.
pub fn dismiss_raw_tidy() -> Result<MemoryFiles, String> {
    patch_app(&[(RAW_TIDY_KEY, true.into())])?;
    load_files()
}

/// Remove the offered raw chat lines from MEMORY.md (keeps `.prev`).
pub fn apply_raw_tidy() -> Result<MemoryFiles, String> {
    let path = tab_path("MEMORY.md")?;
    if path
        .symlink_metadata()
        .ok()
        .is_some_and(|m| m.len() > NOTES_CAP)
    {
        return Err("MEMORY.md is too large to tidy here. Nothing was changed.".into());
    }
    let _held = nyx_agent::lock_notes()?;
    let body = read(&path)?;
    let lines = nyx_core::learn_notes::raw_chat_lines(&body, MEMORY_SEED);
    patch_app(&[(RAW_TIDY_KEY, true.into())])?;
    if lines.is_empty() {
        return load_files();
    }
    let next = nyx_core::learn_notes::without_lines(&body, &lines);
    write_notes_file(&path, &next)?;
    load_files()
}

/// What Reflect wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReflectResult {
    pub status: String,
    pub diff: String,
    pub boundary_note: String,
    pub files: MemoryFiles,
}

fn reflect_boundary_note() -> String {
    if nyx_agent::amr_enabled() {
        "Saved details stay in your Personal cards, separate from SOUL.md (how Nyx responds), MEMORY.md (manual notes), and USER.md (your generated profile).".into()
    } else {
        "Reflect updated notes without changing SOUL.md voice rules.".into()
    }
}

/// Reflect over every saved chat, oldest first: each durable fact the user
/// stated is written, a later line corrects an earlier one (forgetting the
/// new line undoes it), and scratch chats are skipped. The signed-in model
/// reads the chats, else Local AI, else the rules. Run from a scratch chat
/// (`chat_id`), it refuses. With the notes backend on, the facts also go into
/// the note files, as before.
pub fn reflect(config_dir: &Path, chat_id: Option<&str>) -> Result<ReflectResult, String> {
    reflect_with(config_dir, chat_id, || reflect_client(config_dir))
}

/// The model Reflect asks first: the signed-in one online, else Local AI when
/// it runs. `None` leaves the chats to the rules.
pub(crate) fn reflect_client(config_dir: &Path) -> Option<(nyx_agent::XaiClient, &'static str)> {
    if let Ok((client, _)) = crate::model_client() {
        let client = crate::with_service_tier(client, config_dir);
        return Some((client, nyx_agent::DEFAULT_MODEL));
    }
    nyx_agent::route::local::available().then(|| {
        // No xAI bearer, so the router answers on the local route.
        let idle = std::time::Duration::from_secs(120);
        let client = nyx_agent::XaiClient::new(String::new(), nyx_agent::AuthKind::ApiKey, idle);
        (client, "Local AI")
    })
}

/// [`reflect`] with the model to ask. `client` is only called when there is
/// a chat to read.
fn reflect_with(
    config_dir: &Path,
    chat_id: Option<&str>,
    client: impl FnOnce() -> Option<(nyx_agent::XaiClient, &'static str)>,
) -> Result<ReflectResult, String> {
    if !nyx_agent::memory_writes_enabled() {
        return Ok(ReflectResult {
            status: "Not learning from chats. Nothing new is saved.".into(),
            diff: String::new(),
            boundary_note: reflect_boundary_note(),
            files: load_files()?,
        });
    }
    if chat_id.is_some_and(nyx_agent::scratch::is_scratch) {
        return Ok(ReflectResult {
            status: "Scratch — no reflect".into(),
            diff: String::new(),
            boundary_note: reflect_boundary_note(),
            files: load_files()?,
        });
    }
    let sessions = crate::history::all_saved(config_dir);
    let store = open_store()?;
    let has_chats = sessions
        .iter()
        .any(|info| !nyx_agent::scratch::is_scratch(&info.id));
    let reader = if has_chats { client() } else { None };
    let cancel = nyx_agent::CancelToken::new();
    let model = reader
        .as_ref()
        .map(|(client, label)| nyx_agent::ReflectModel {
            client,
            cancel: &cancel,
            model: nyx_agent::DEFAULT_MODEL,
            label,
        });
    let pass = nyx_agent::reflect_sessions(&store, &sessions, nyx_core::now_ms(), model)
        .map_err(|err| err.to_string())?;
    let mut diff = pass.diff();
    if !nyx_agent::amr_enabled() {
        let notes_diff = reflect_into_notes(&pass.facts)?;
        if !notes_diff.is_empty() {
            diff = [diff, notes_diff]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    Ok(ReflectResult {
        status: pass.status(),
        diff,
        boundary_note: reflect_boundary_note(),
        files: load_files()?,
    })
}

/// The notes backend's copy of Reflect: rule-matched `facts` into USER.md,
/// SOUL.md and MEMORY.md. Returns the files' diff.
fn reflect_into_notes(facts: &[String]) -> Result<String, String> {
    let day: String = nyx_core::oauth::unix_ms_to_rfc3339(nyx_core::now_ms())
        .chars()
        .take(10)
        .collect();
    let notes: Vec<_> = facts
        .iter()
        .filter_map(|m| nyx_core::learn_notes::note_from_message(m))
        .collect();
    if notes.is_empty() {
        return Ok(String::new());
    }
    let mut diffs = Vec::new();
    let held = nyx_agent::lock_notes()?;
    for file in [
        nyx_core::learn_notes::NoteFile::User,
        nyx_core::learn_notes::NoteFile::Soul,
        nyx_core::learn_notes::NoteFile::Memory,
    ] {
        if !notes.iter().any(|n| n.file == file) {
            continue;
        }
        let name = file.file_name();
        let path = tab_path(name)?;
        let current = read(&path)?;
        let edit = nyx_core::learn_notes::apply_notes(&current, file, &notes, &day);
        if edit.diff.is_empty() {
            continue;
        }
        write_notes_file(&path, &edit.next)?;
        diffs.push(edit.diff);
    }
    drop(held);
    Ok(diffs.join("\n"))
}

const PRUNE_OFF: &str = "Memory retention runs in memory repo mode only.";

/// `/memory prune` without a yes: the notes retention would retire.
pub fn prune_plan() -> Result<Plan, String> {
    if !nyx_agent::amr_enabled() {
        return Ok(Plan::Nothing(PRUNE_OFF.into()));
    }
    let trial = trial()?;
    let report = trial
        .store
        .prune_stale(
            nyx_core::now_ms(),
            retention_days(),
            nyx_core::amr::DREAM_STALE_BELOW,
        )
        .map_err(|e| e.to_string())?;
    if report.retired.is_empty() {
        return Ok(Plan::Nothing(report.status_line()));
    }
    let lines: Vec<String> = report
        .retired
        .iter()
        .map(|r| format!("{} ({})", clip(&r.quote), r.because))
        .collect();
    Ok(Plan::Ask(format!(
        "Retire {} unsure {}? They stay on disk, marked forgotten.\n{}",
        lines.len(),
        if lines.len() == 1 { "note" } else { "notes" },
        listed(&lines)
    )))
}

/// `/memory prune yes`: run retention now.
pub fn prune() -> Result<String, String> {
    if !nyx_agent::amr_enabled() {
        return Ok(PRUNE_OFF.into());
    }
    let store = open_store()?;
    store
        .prune_stale(
            nyx_core::now_ms(),
            retention_days(),
            nyx_core::amr::DREAM_STALE_BELOW,
        )
        .map(|report| report.status_line())
        .map_err(|e| format!("Memory retention didn't run: {e}"))
}

/// `/memory dream`: the newest dream report under a "What changed" block.
pub fn dream_report(config_dir: &Path) -> String {
    use nyx_core::what_changed as wc;
    match nyx_core::amr::latest_dream(&config_dir.join("amr")) {
        Some((_, text)) => wc::with_block(&wc::from_dream(&text), &text),
        None => format!(
            "No dream yet. {} dreams once a night after the review, in memory repo mode.",
            nyx_core::brand::product_name()
        ),
    }
}

/// One dream at a time: `/dream` and the nightly pass share the store.
pub(crate) static DREAM: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// USER.md read for the dream's preference proposals, at most this much.
const USER_MD_CAP: u64 = 1024 * 1024;

/// The dream's options for the pinned config folder: Memory retention as
/// the stale cutoff (0 keeps everything), USER.md as it is now (its first
/// 1 MiB; none yet reads as empty, so every confident preference is
/// proposed), and the report named `date` (`None` uses the UTC date).
pub(crate) fn dream_opts(date: Option<&str>) -> nyx_core::amr::DreamOpts {
    use std::io::Read;
    let days = retention_days();
    let user = nyx_agent::global_memory_path().with_file_name("USER.md");
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(&user) {
        let _ = file.take(USER_MD_CAP).read_to_end(&mut bytes);
    }
    nyx_core::amr::DreamOpts {
        date: date.map(str::to_string),
        ttl_days: if days == 0 { u64::MAX } else { days },
        user_md: Some(String::from_utf8_lossy(&bytes).into_owned()),
        ..Default::default()
    }
}

/// Your local day, once the window has reported its clock, so `/dream` and
/// the nightly pass name the same report.
#[cfg(desktop)]
fn local_today(config_dir: &Path, now: u64) -> Option<String> {
    crate::scheduler::utc_offset()
        .or_else(|| crate::pulse_feed::state(config_dir).utc_offset_min)
        .map(|offset| crate::self_review::local_day(now, offset))
}

#[cfg(not(desktop))]
fn local_today(_config_dir: &Path, _now: u64) -> Option<String> {
    None
}

/// `/dream`: one dream pass now over the learned notes (merge repeats, retire
/// unsure ones, propose missing preferences), then its report.
pub fn dream_now(config_dir: &Path) -> Result<String, String> {
    if !nyx_agent::amr_enabled() {
        return Ok("Dreaming runs in memory repo mode only.".into());
    }
    let store = open_store()?;
    // The nightly pass may be waiting on its model call: say so, don't wait.
    let _one = match DREAM.try_lock() {
        Ok(one) => one,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            return Ok("A dream is already running. Its report shows here when it's done.".into())
        }
    };
    let now = nyx_core::now_ms();
    let today = local_today(config_dir, now);
    let done = store
        .dream_once(now, &dream_opts(today.as_deref()))
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "{}\n\n{}",
        done.status_line(),
        dream_report(config_dir)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct Dirs {
        workspace: PathBuf,
        _guard: nyx_agent::perm::ConfigGuard,
    }

    fn dirs(name: &str) -> Dirs {
        let root = std::env::temp_dir().join(format!(
            "grokhub-shell-mem-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let (config, workspace) = (root.join("cfg"), root.join("ws"));
        std::fs::create_dir_all(&config).expect("cfg");
        std::fs::create_dir_all(&workspace).expect("ws");
        Dirs {
            workspace,
            _guard: nyx_agent::perm::ConfigGuard::set(&config),
        }
    }

    #[test]
    fn the_wiki_line_counts_pages_and_private_lines() {
        let root = std::env::temp_dir().join(format!("grokhub-shell-wiki-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = nyx_core::amr::AmrStore::at(root.join("amr"));
        store.init().unwrap();
        let draft = |id: &str, body: &str| nyx_core::amr::NodeDraft {
            id: id.into(),
            node_type: nyx_core::amr::NodeType::Fact,
            created: "2026-10-07T00:00:00Z".into(),
            updated: "2026-10-07T00:00:00Z".into(),
            source: "user".into(),
            confidence: 0.9,
            tags: Vec::new(),
            body: body.into(),
            sensitivity: nyx_core::amr::Sensitivity::Plain,
            consent_ref: String::new(),
        };
        store
            .remember(&draft("dock-layout", "Berth 4 is ours."))
            .unwrap();
        let dir = store.wiki_dir().display().to_string();
        assert_eq!(
            wiki_line(&store).unwrap(),
            format!("The wiki in {dir} has 1 page (1 changed, 0 removed).")
        );
        store
            .remember(&draft("boat-refit", "Refit this winter."))
            .unwrap();
        assert_eq!(
            wiki_line(&store).unwrap(),
            format!("The wiki in {dir} has 2 pages (1 changed, 0 removed).")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A preview (`/forget <topic>`, `/memory prune`) runs on a copy of the
    /// learned notes. The copy stays in the config folder, readable by the
    /// owner only, never in the temp folder every local account can list.
    #[cfg(unix)]
    #[test]
    fn a_preview_copies_the_learned_notes_inside_the_config_folder_for_the_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let _d = dirs("trial");
        let config = nyx_agent::perm::config_dir();
        let store = nyx_agent::amr_store();
        store.init().expect("init");
        nyx_core::amr::add_fact(
            &store,
            "likes jazz",
            PersonalGroup::Likes,
            nyx_core::now_ms(),
        )
        .expect("fact");

        let trial = trial().expect("trial");
        let root = trial.root.clone();
        assert_eq!(root.parent(), Some(config.as_path()));
        let name = root
            .file_name()
            .expect("name")
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("amr-trial-"), "{name}");
        let mode = std::fs::metadata(&root).expect("meta").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(root.join("amr").is_dir());
        drop(trial);
        assert!(!root.exists());
    }

    #[test]
    fn a_trial_folder_a_killed_run_left_is_swept_and_a_fresh_one_is_kept() {
        let _d = dirs("sweep");
        let config = nyx_agent::perm::config_dir();
        let left = config.join("amr-trial-1-1-0");
        std::fs::create_dir_all(left.join("amr")).expect("left");
        let learned = config.join("amr");
        std::fs::create_dir_all(&learned).expect("amr");

        // Another copy of the app may be mid-preview: a fresh folder stays.
        let now = std::time::SystemTime::now();
        sweep_trials(&config, now);
        assert!(left.is_dir());
        sweep_trials(&config, now + std::time::Duration::from_secs(601));
        assert!(!left.exists());
        assert!(learned.is_dir());
    }

    #[test]
    fn forgetting_a_topic_in_the_project_notes_keeps_every_other_byte() {
        assert_eq!(
            without_topic(
                "# Notes\r\n\r\nthe ferry leaves at nine\r\ntea at four",
                "ferry"
            ),
            (
                "# Notes\r\n\r\ntea at four".to_string(),
                vec!["the ferry leaves at nine".to_string()]
            )
        );
        assert_eq!(
            without_topic("tea at four\n", "ferry"),
            ("tea at four\n".to_string(), Vec::new())
        );
    }

    #[test]
    fn notes_added_here_show_in_the_files_and_in_search() {
        let d = dirs("add");
        assert_eq!(
            add(&d.workspace, "the build needs node 22", false),
            Ok("Remembered in workspace MEMORY.md".to_string())
        );
        assert_eq!(
            add(&d.workspace, "I like short answers", true),
            Ok("Remembered in global MEMORY.md".to_string())
        );
        let notes = load(&d.workspace).expect("load");
        assert_eq!(notes.workspace, "the build needs node 22\n");
        assert_eq!(notes.global, "I like short answers\n");
        assert!(notes.global_path.ends_with("MEMORY.md"));
        // Empty config dir (no app.json) is a new install: AMR on by default.
        assert!(notes.amr);

        let hits = search(&d.workspace, "node").expect("search");
        assert_eq!(
            hits,
            vec![Hit {
                scope: "workspace".into(),
                body: "the build needs node 22".into()
            }]
        );
        assert_eq!(search(&d.workspace, "  ").expect("blank"), Vec::new());
    }

    #[test]
    fn an_edit_is_saved_and_found_and_a_secret_is_redacted() {
        let d = dirs("edit");
        let (notes, redacted) = save(
            &d.workspace,
            false,
            "deploys go out on fridays\ntoken sk-abcdefghijklmnopqrstuv\n\n",
            "",
        )
        .expect("save");
        assert!(redacted);
        assert_eq!(
            notes.workspace,
            "deploys go out on fridays\ntoken [redacted]\n"
        );
        // The index keeps paragraphs, so the two lines come back as one hit.
        assert_eq!(
            search(&d.workspace, "fridays")
                .expect("search")
                .iter()
                .map(|h| h.body.as_str())
                .collect::<Vec<_>>(),
            vec!["deploys go out on fridays\ntoken [redacted]"]
        );

        let (cleared, redacted) = save(&d.workspace, false, "", &notes.workspace).expect("clear");
        assert!(!redacted);
        assert_eq!(cleared.workspace, "");
    }

    #[test]
    fn an_edit_over_a_note_chat_just_added_is_refused() {
        let d = dirs("stale");
        let opened = load(&d.workspace).expect("load").global;
        add(&d.workspace, "added from chat", true).expect("chat");
        assert_eq!(
            save(&d.workspace, true, "my edit\n", &opened)
                .err()
                .as_deref(),
            Some(CHANGED)
        );
        assert_eq!(
            load(&d.workspace).expect("reload").global,
            "added from chat\n"
        );
    }

    #[test]
    fn a_save_over_the_cap_writes_nothing() {
        let d = dirs("cap");
        let big = "a".repeat(NOTES_CAP as usize + 1);
        assert_eq!(
            save(&d.workspace, false, &big, "").err().as_deref(),
            Some("Notes are limited to 1 MB. Nothing was saved.")
        );
        assert!(!nyx_agent::workspace_memory_path(&d.workspace).exists());
    }

    /// A row shows its source, date and category. Nothing writes a proposal
    /// any more, so the guess an older build left unapproved is seeded as a
    /// node file; OK makes it a fact in use, and USER.md then lists it.
    #[test]
    fn a_learned_row_shows_source_date_and_category_and_ok_uses_an_old_guess() {
        let d = dirs("rows");
        let store = nyx_agent::amr_store();
        store.init().unwrap();
        let at = nyx_core::oauth::unix_ms_to_rfc3339(1_791_374_400_000);
        std::fs::write(
            store.root().join("nodes").join("fact-legacy-guess.md"),
            format!(
                "---\nid: fact-legacy-guess\ntype: fact\ncreated: {at}\nupdated: {at}\nsource: chat:t-standup#2\nconfidence: 0.4\ntags: [proposed]\n---\nLunch is at noon on Friday\n"
            ),
        )
        .unwrap();
        let id = "fact-legacy-guess";
        let notes = load(&d.workspace).unwrap();
        assert!(notes.writes_on);
        assert_eq!(notes.cleanup, None);
        assert_eq!(notes.rows.len(), 1);
        assert_eq!(notes.rows[0].text, "Lunch is at noon on Friday");
        assert_eq!(notes.rows[0].source, "you said it in chat (turn 2)");
        assert_eq!(notes.rows[0].updated, at);
        assert_eq!(notes.rows[0].group, "About you");
        assert_eq!(notes.rows[0].category, "about");
        assert!(notes.rows[0].proposed);
        let notes = approve_row(&d.workspace, id).unwrap();
        assert_eq!(notes.rows.len(), 1);
        assert!(!notes.rows[0].proposed);
        assert_eq!(notes.rows[0].text, "Lunch is at noon on Friday");
        let user_md = nyx_agent::global_memory_path().with_file_name("USER.md");
        assert_eq!(
            std::fs::read_to_string(&user_md).unwrap(),
            format!(
                "{}\n\n# User\n\n## About you\n\n- Lunch is at noon on Friday\n",
                nyx_core::amr::USER_MD_HEAD
            )
        );
        let notes = set_writes(&d.workspace, false).unwrap();
        assert!(!notes.writes_on);
        assert_eq!(
            edit_row(&d.workspace, id, "Lunch is at 1")
                .unwrap_err()
                .as_str(),
            "memory writes are off"
        );
        let notes = forget_row(&d.workspace, id).unwrap();
        assert!(notes.rows.is_empty());
        assert!(!notes.writes_on);
        let restored = undo_forget_row(&d.workspace, id).unwrap();
        assert_eq!(restored.rows.len(), 1);
        assert_eq!(restored.rows[0].text, "Lunch is at noon on Friday");
        assert!(!restored.writes_on);
    }

    #[test]
    fn personal_adds_pauses_exports_and_wipes_but_keeps_project_notes() {
        let d = dirs("personal");
        assert_eq!(
            add_fact(&d.workspace, "I play after the kids are in bed", "routines")
                .unwrap()
                .rows
                .iter()
                .map(|r| (r.text.as_str(), r.group.as_str(), r.paused))
                .collect::<Vec<_>>(),
            vec![("I play after the kids are in bed", "Your routines", false)]
        );
        assert!(add_fact(&d.workspace, "x", "waiting").is_err());
        assert!(add_fact(&d.workspace, "  ", "about").is_err());
        let id = load(&d.workspace).unwrap().rows[0].id.clone();
        assert!(pause_row(&d.workspace, &id, true).unwrap().rows[0].paused);

        let out = d.workspace.join("downloads");
        let path = export_to(&out).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("I play after the kids are in bed"), "{text}");
        assert!(path.ends_with(".md"), "{path}");

        save(&d.workspace, false, "the build needs node 22", "").unwrap();
        save(&d.workspace, true, "I like short answers", "").unwrap();
        let wiped = wipe(&d.workspace).unwrap();
        assert_eq!(wiped.removed, 1);
        assert!(wiped.notes.rows.is_empty());
        assert_eq!(wiped.notes.global, "# MEMORY.md\n");
        assert_eq!(wiped.notes.workspace, "the build needs node 22\n");
    }

    #[test]
    fn forget_topic_takes_the_line_out_of_session_memory() {
        let d = dirs("forget-flush");
        let history = vec![
            nyx_agent::InputItem::Message {
                role: "user".into(),
                content: vec![nyx_agent::ContentPart::InputText(
                    "I am quietly leaving Contoso for Fabrikam in March".into(),
                )],
            },
            nyx_agent::InputItem::Message {
                role: "assistant".into(),
                content: vec![nyx_agent::ContentPart::InputText(
                    "Noted. The harbor build still needs node 22".into(),
                )],
            },
        ];
        // The pre-compaction flush saves the chat's own words to session memory.
        assert!(nyx_agent::flush_pending(&d.workspace, &history).unwrap());
        let bodies = |q: &str| {
            nyx_agent::search_memory(&d.workspace, q)
                .unwrap()
                .into_iter()
                .map(|h| h.body)
                .collect::<Vec<_>>()
        };
        assert_eq!(bodies("Fabrikam Contoso").len(), 1);
        assert_eq!(
            forget_plan(&d.workspace, Some("Fabrikam")).unwrap(),
            Plan::Ask(
                "Forget Fabrikam? These go:\n- session memory: User: I am quietly leaving Contoso for Fabrikam in March"
                    .into()
            )
        );
        assert_eq!(
            forget(&d.workspace, Some("Fabrikam")).unwrap(),
            "Forgot Fabrikam: 0 notes in the memory repo, 1 line in session memory"
        );
        assert_eq!(bodies("Fabrikam Contoso"), Vec::<String>::new());
        assert_eq!(
            nyx_agent::first_turn_injection(&d.workspace, "when do I start at Fabrikam"),
            None
        );
        // The rest of that chat stays in session memory.
        let kept = bodies("harbor");
        assert_eq!(kept.len(), 1);
        assert!(
            kept[0].ends_with("Assistant: Noted. The harbor build still needs node 22"),
            "{kept:?}"
        );
        assert_eq!(
            forget_plan(&d.workspace, Some("Fabrikam")).unwrap(),
            Plan::Nothing("Nothing in memory mentions Fabrikam.".into())
        );
    }

    fn temporal_fact(text: &str, topic: Option<&str>, explicit: bool) {
        let mut draft = nyx_core::temporal_memory::Draft::new(text, vec!["chat:shell-t#1".into()]);
        draft.topic = topic.map(str::to_string);
        draft.explicit = explicit;
        nyx_core::temporal_memory::Store::at(&nyx_agent::perm::config_dir())
            .remember(draft, nyx_core::now_ms() as i64 - 60_000)
            .unwrap()
            .unwrap();
    }

    #[test]
    fn personal_changes_carry_over_to_the_chat_copy_of_a_card() {
        let d = dirs("temporal-card");
        let store = open_store().unwrap();
        nyx_core::amr::upsert_personal_slot(
            &store,
            PersonalGroup::Likes,
            "answer_style",
            "Prefers direct answers first.",
            0.85,
            "reflect:dialogue:shell-t",
            nyx_core::now_ms(),
        )
        .unwrap();
        temporal_fact(
            "Prefers direct answers first.",
            Some("user:answer_style"),
            false,
        );
        let id = nyx_core::amr::personal_slot_id("answer_style");
        let injected =
            |q: &str| nyx_agent::first_turn_injection(&d.workspace, q).unwrap_or_default();
        let old = "Prefers direct answers first.";
        assert!(injected("direct answers").contains(old));

        forget_row(&d.workspace, &id).unwrap();
        assert!(!injected("direct answers").contains(old));
        undo_forget_row(&d.workspace, &id).unwrap();
        assert!(injected("direct answers").contains(old));
        pause_row(&d.workspace, &id, true).unwrap();
        assert!(!injected("direct answers").contains(old));
        pause_row(&d.workspace, &id, false).unwrap();
        assert!(injected("direct answers").contains(old));

        let new = "Likes detailed answers with examples";
        edit_row(&d.workspace, &id, new).unwrap();
        let after = injected("answers");
        assert!(after.contains(&format!("]: {new}")), "{after}");
        assert!(!after.contains(old), "{after}");
    }

    #[test]
    fn remembered_chat_facts_are_recalled_exported_and_forgotten() {
        let d = dirs("temporal-slash");
        temporal_fact("The user grows orchids", None, true);
        temporal_fact("The user plays chess", None, true);

        assert_eq!(
            recall(&d.workspace, "orchids").unwrap(),
            "Recalled for orchids\n- chat memory: The user grows orchids"
        );
        let path = export_to(&d.workspace.join("downloads")).unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("\n## Saved from chat\n\n"), "{text}");
        assert!(text.contains("- The user grows orchids · "), "{text}");
        assert!(!text.contains("Nothing learned yet."), "{text}");

        assert_eq!(
            forget_plan(&d.workspace, Some("orchids")).unwrap(),
            Plan::Ask("Forget orchids? These go:\n- chat memory: The user grows orchids".into())
        );
        assert_eq!(
            forget(&d.workspace, Some("orchids")).unwrap(),
            "Forgot orchids: 0 notes in the memory repo, 1 fact in chat memory"
        );
        assert_eq!(
            recall(&d.workspace, "orchids").unwrap(),
            "Nothing in memory matches orchids."
        );
        assert_eq!(
            recall(&d.workspace, "chess").unwrap(),
            "Recalled for chess\n- chat memory: The user plays chess"
        );
    }

    #[test]
    fn personal_wipe_removes_temporal_memories_and_their_summaries() {
        use nyx_core::temporal_memory::{Draft, Query, Store};
        let d = dirs("wipe-temporal");
        let config = nyx_agent::perm::config_dir();
        let store = Store::at(&config);
        let now = nyx_core::now_ms() as i64;
        let first = store
            .remember(
                Draft::new("The user grows orchids", vec!["chat:wipe#1".into()]),
                now,
            )
            .unwrap()
            .unwrap();
        store
            .remember(
                Draft::new("The user plays chess", vec!["chat:wipe#2".into()]),
                now,
            )
            .unwrap();
        assert_eq!(store.consolidate(now).unwrap(), 1);
        assert_eq!(store.query(&Query::default(), now).unwrap().len(), 3);

        let wiped = wipe(&d.workspace).unwrap();
        assert_eq!(wiped.removed, 3);
        let remaining = Store::at(&config)
            .query(
                &Query {
                    include_history: true,
                    ..Query::default()
                },
                now,
            )
            .unwrap();
        assert!(remaining.is_empty(), "{remaining:?}");
        assert!(store
            .remember(
                Draft::new(first.content, vec!["chat:wipe#1".into()]),
                now + 1
            )
            .unwrap()
            .is_none());
    }

    struct RewriteGlobal;
    impl nyx_agent::ModelClient for RewriteGlobal {
        fn stream(
            &self,
            _req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            _sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            Ok(nyx_agent::TurnOutput {
                text: "<<<GH_WORKSPACE>>>\n<<<GH_GLOBAL>>>\nI like short answers\nMy daughter is called Ada\n<<<GH_END>>>\n".into(),
                ..Default::default()
            })
        }
    }

    #[test]
    fn wipe_leaves_no_copy_of_the_global_notes() {
        let d = dirs("wipe-bak");
        save(
            &d.workspace,
            true,
            "I like short answers\nI like short answers\nMy daughter is called Ada\n",
            "",
        )
        .unwrap();
        // The user runs /dream in a chat: it consolidates the global MEMORY.md.
        let mut spent = nyx_agent::Usage::default();
        let status = nyx_agent::dream(
            &RewriteGlobal,
            &nyx_agent::CancelToken::new(),
            "grok-4.7",
            &d.workspace,
            "conv",
            &mut spent,
        )
        .unwrap();
        assert!(status.contains("Consolidated"), "{status}");
        let dir = nyx_agent::global_memory_path()
            .parent()
            .unwrap()
            .to_path_buf();
        let holding = |needle: &[u8]| {
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if let Ok(bytes) = std::fs::read(&path) {
                    if bytes.windows(needle.len()).any(|w| w == needle) {
                        names.push(path.file_name().unwrap().to_string_lossy().to_string());
                    }
                }
            }
            names.sort();
            names
        };
        assert_eq!(
            holding(b"called Ada"),
            ["MEMORY.md", "MEMORY.md.dream.bak", "index.sqlite"]
        );
        // Then Wipe: "Delete every learned line about the user for good".
        let wiped = wipe(&d.workspace).unwrap();
        assert_eq!(wiped.notes.global, "# MEMORY.md\n");
        assert_eq!(holding(b"called Ada"), Vec::<String>::new());
        // Recall builds a new index from what is left.
        assert_eq!(
            nyx_agent::search_memory(&d.workspace, "Ada").unwrap(),
            Vec::new()
        );
        assert!(dir.join("index.sqlite").is_file());
    }

    /// Wipe deletes a learned line "for good": no byte of it is left anywhere
    /// in the config folder, the learned notes' own index included. Deleting
    /// an index row leaves its text in the file's free pages.
    #[test]
    fn wipe_leaves_no_byte_of_a_learned_line_anywhere_in_the_config_folder() {
        let d = dirs("wipe-amr-index");
        add_fact(
            &d.workspace,
            "My sister lives on Quillfeather Lane",
            "about",
        )
        .unwrap();
        let id = load(&d.workspace).unwrap().rows[0].id.clone();
        // An index an earlier version built; the store keeps it up to date.
        let store = nyx_agent::amr_store();
        store.rebuild_index().unwrap();
        save(&d.workspace, true, "My niece is called Brambleton\n", "").unwrap();
        assert_eq!(
            nyx_agent::search_memory(&d.workspace, "Brambleton")
                .unwrap()
                .len(),
            1
        );
        let config = nyx_agent::perm::config_dir();
        let holding = |needle: &str| -> Vec<String> {
            let needle = needle.to_ascii_lowercase().into_bytes();
            let mut found = Vec::new();
            let mut todo = vec![config.clone()];
            while let Some(dir) = todo.pop() {
                for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        todo.push(path);
                        continue;
                    }
                    let bytes = std::fs::read(&path).unwrap().to_ascii_lowercase();
                    if bytes.windows(needle.len()).any(|w| w == needle.as_slice()) {
                        let rel = path.strip_prefix(&config).unwrap();
                        let parts: Vec<String> = rel
                            .components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned())
                            .collect();
                        found.push(parts.join("/"));
                    }
                }
            }
            found.sort();
            found
        };
        // USER.md is the generated view of the facts.
        assert_eq!(
            holding("quillfeather"),
            [
                "amr/index.sqlite".to_string(),
                format!("amr/nodes/{id}.md"),
                "memory/USER.md".to_string()
            ]
        );
        assert_eq!(
            holding("brambleton"),
            ["memory/MEMORY.md", "memory/index.sqlite"]
        );
        let wiped = wipe(&d.workspace).unwrap();
        assert_eq!(wiped.removed, 1);
        assert_eq!(
            (holding("quillfeather"), holding("brambleton")),
            (Vec::<String>::new(), Vec::<String>::new())
        );
        // The learned notes' index is still there, rebuilt from what is left.
        assert!(store.index_path().is_file());
    }

    /// Every file under `root` holding `needle` (any case), as `/` paths
    /// relative to `root`, with a dream report's date spelled `<day>`.
    fn files_holding(root: &Path, needle: &str) -> Vec<String> {
        let needle = needle.to_ascii_lowercase().into_bytes();
        let mut found = Vec::new();
        let mut todo = vec![root.to_path_buf()];
        while let Some(dir) = todo.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    todo.push(path);
                    continue;
                }
                let bytes = std::fs::read(&path).unwrap().to_ascii_lowercase();
                if bytes.windows(needle.len()).any(|w| w == needle.as_slice()) {
                    let parts: Vec<String> = path
                        .strip_prefix(root)
                        .unwrap()
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect();
                    let mut rel = parts.join("/");
                    if let Some(name) = rel.strip_prefix("amr/dreams/") {
                        if name.len() == "2026-10-07.md".len() && name.ends_with(".md") {
                            rel = "amr/dreams/<day>.md".into();
                        }
                    }
                    found.push(rel);
                }
            }
        }
        found.sort();
        found
    }

    /// The real `/dream` merges two copies of a learned line and quotes both
    /// in `amr/dreams/<day>.md`; Wipe then leaves no byte of it there either.
    #[test]
    fn wipe_after_a_dream_leaves_no_byte_of_a_merged_line() {
        let d = dirs("wipe-dreamed");
        let config = nyx_agent::perm::config_dir();
        let store = open_store().unwrap();
        let stamp = nyx_core::oauth::unix_ms_to_rfc3339(nyx_core::now_ms());
        for (id, body, confidence) in [
            (
                "fact-tortoise-a",
                "I keep a pet tortoise named Quillfeather",
                0.8,
            ),
            (
                "fact-tortoise-b",
                "i keep a pet tortoise named Quillfeather.",
                0.6,
            ),
        ] {
            store
                .remember(&nyx_core::amr::NodeDraft {
                    id: id.into(),
                    node_type: nyx_core::amr::NodeType::Fact,
                    created: stamp.clone(),
                    updated: stamp.clone(),
                    source: "user".into(),
                    confidence,
                    tags: Vec::new(),
                    body: format!("{body}\n"),
                    sensitivity: nyx_core::amr::Sensitivity::Plain,
                    consent_ref: String::new(),
                })
                .unwrap();
        }
        let said = dream_now(&config).unwrap();
        assert!(said.starts_with("Memory dream "), "{said}");
        assert!(said.contains(": merged 1, retired 0,"), "{said}");
        assert_eq!(
            files_holding(&config, "quillfeather"),
            [
                "amr/dreams/<day>.md",
                "amr/nodes/fact-tortoise-a.md",
                "amr/nodes/fact-tortoise-b.md"
            ]
        );
        assert_eq!(wipe(&d.workspace).unwrap().removed, 2);
        assert_eq!(files_holding(&config, "quillfeather"), Vec::<String>::new());
        // The report itself stays, with its counts.
        let (_, report) = nyx_core::amr::latest_dream(&config.join("amr")).unwrap();
        assert!(report.contains("- Merged: 1\n"), "{report}");
    }

    /// A dream holds lines it read before a Wipe and writes after it, so
    /// Wipe does nothing while one runs and says so.
    #[test]
    fn wipe_while_a_dream_runs_changes_nothing() {
        let d = dirs("wipe-mid-dream");
        add_fact(
            &d.workspace,
            "My sister lives on Quillfeather Lane",
            "about",
        )
        .unwrap();
        let running = DREAM.lock().unwrap();
        assert_eq!(
            wipe(&d.workspace).unwrap_err(),
            "A memory dream is running. Nothing was wiped; try Wipe again when it's done."
        );
        assert_eq!(load(&d.workspace).unwrap().rows.len(), 1);
        drop(running);
        assert_eq!(wipe(&d.workspace).unwrap().removed, 1);
        assert_eq!(load(&d.workspace).unwrap().rows.len(), 0);
    }

    /// A model that calls Wipe while it is "thinking" about the notes, as a
    /// person on the Memory page can while a `/dream` the engine got (an
    /// automation's prompt) waits on its model, then answers with the notes
    /// as they were.
    struct WipeMidCall {
        workspace: PathBuf,
        said: std::sync::Mutex<Option<Result<String, String>>>,
    }

    impl nyx_agent::ModelClient for WipeMidCall {
        fn stream(
            &self,
            _req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            _sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            let wiped = wipe(&self.workspace).map(|w| w.notes.global);
            *self.said.lock().unwrap() = Some(wiped);
            Ok(nyx_agent::TurnOutput {
                text: "<<<GH_WORKSPACE>>>\n<<<GH_GLOBAL>>>\nI like short answers\nMy niece is called Brambleton\n<<<GH_END>>>\n".into(),
                ..Default::default()
            })
        }
    }

    /// Pulse's first run copies topics out of USER.md and MEMORY.md. Wipe
    /// takes those "From memory" topics off too, keeps a topic the person
    /// typed, and leaves no file in the config folder holding the wiped words.
    #[test]
    fn wipe_takes_the_topics_pulse_copied_from_the_notes() {
        let d = dirs("wipe-interests");
        let config = nyx_agent::perm::config_dir();
        save_file(
            "USER.md",
            "Interests: Quillfeather gardening, tortoise care\n",
            "",
        )
        .unwrap();
        save(
            &d.workspace,
            true,
            "I follow Brambleton rugby\nInterests: Brambleton rugby\n",
            "",
        )
        .unwrap();
        crate::interests::add(&config, "Formula 1").unwrap();
        assert_eq!(crate::interests::seed_once(&config, 7), Ok(3));
        let topics = || -> Vec<(String, String)> {
            let mut got: Vec<(String, String)> = crate::interests::load(&config)
                .topics
                .into_iter()
                .map(|t| (t.topic, t.source))
                .collect();
            got.sort();
            got
        };
        assert_eq!(
            topics(),
            vec![
                ("Brambleton rugby".to_string(), "From memory".to_string()),
                ("Formula 1".to_string(), "Added by you".to_string()),
                (
                    "Quillfeather gardening".to_string(),
                    "From memory".to_string()
                ),
                ("tortoise care".to_string(), "From memory".to_string()),
            ]
        );
        wipe(&d.workspace).unwrap();
        assert_eq!(
            topics(),
            vec![("Formula 1".to_string(), "Added by you".to_string())]
        );
        assert_eq!(files_holding(&config, "quillfeather"), Vec::<String>::new());
        assert_eq!(files_holding(&config, "brambleton"), Vec::<String>::new());
        // Seeding ran once, so the emptied notes don't seed again.
        assert_eq!(crate::interests::seed_once(&config, 8), Ok(0));
    }

    /// Wipe while the engine's own dream of MEMORY.md waits on its model: the
    /// dream finds the notes changed and leaves them as the Wipe left them,
    /// so no copy of a wiped line comes back, not in the notes, a backup or
    /// the recall index.
    #[test]
    fn wipe_beside_a_dream_of_memory_md_stays_wiped() {
        let d = dirs("wipe-mddream");
        let config = nyx_agent::perm::config_dir();
        save(
            &d.workspace,
            true,
            "I like short answers\nI like short answers\nMy niece is called Brambleton\n",
            "",
        )
        .unwrap();
        let model = WipeMidCall {
            workspace: d.workspace.clone(),
            said: std::sync::Mutex::new(None),
        };
        let dreamed = nyx_agent::dream(
            &model,
            &nyx_agent::CancelToken::new(),
            "grok-4.7",
            &d.workspace,
            "conv",
            &mut nyx_agent::Usage::default(),
        );
        assert_eq!(
            model.said.lock().unwrap().clone(),
            Some(Ok("# MEMORY.md\n".to_string()))
        );
        assert_eq!(
            dreamed,
            Err(
                "MEMORY.md was left unchanged. Global memory changed while the dream ran, so \
                 it was left as it is."
                    .to_string()
            )
        );
        assert_eq!(
            std::fs::read_to_string(nyx_agent::global_memory_path()).unwrap(),
            "# MEMORY.md\n"
        );
        assert_eq!(files_holding(&config, "brambleton"), Vec::<String>::new());
        assert_eq!(
            nyx_agent::search_memory(&d.workspace, "Brambleton").unwrap(),
            Vec::new()
        );
    }

    type ForgetHook = std::sync::Arc<dyn Fn() + Send + Sync>;

    /// One hook per config folder, so tests side by side never see each
    /// other's.
    static FORGET_HOOKS: std::sync::Mutex<Vec<(PathBuf, ForgetHook)>> =
        std::sync::Mutex::new(Vec::new());

    /// `/forget <topic>` has kept its lines in the record of forgotten lines
    /// and not yet written the notes without them.
    pub(super) fn forget_step() {
        let here = nyx_agent::perm::config_dir();
        let hook = FORGET_HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(at, _)| *at == here)
            .map(|(_, hook)| hook.clone());
        if let Some(hook) = hook {
            hook();
        }
    }

    struct ForgetHookGuard(PathBuf);

    impl Drop for ForgetHookGuard {
        fn drop(&mut self) {
            FORGET_HOOKS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|(at, _)| *at != self.0);
        }
    }

    /// A model that says it was asked, then answers with the notes as they
    /// were once the test says go.
    struct AnswerOnGo {
        asked: std::sync::Mutex<std::sync::mpsc::Sender<()>>,
        go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl nyx_agent::ModelClient for AnswerOnGo {
        fn stream(
            &self,
            _req: &nyx_agent::ResponsesRequest,
            _cancel: &nyx_agent::CancelToken,
            _sink: &mut dyn FnMut(nyx_agent::StreamEvent),
        ) -> Result<nyx_agent::TurnOutput, nyx_agent::ClientError> {
            self.asked.lock().unwrap().send(()).unwrap();
            self.go.lock().unwrap().recv().unwrap();
            Ok(nyx_agent::TurnOutput {
                text: "<<<GH_WORKSPACE>>>\n<<<GH_GLOBAL>>>\nuser likes quiet mornings\nuser is leaving Contoso for Fabrikam\n<<<GH_END>>>\n".into(),
                ..Default::default()
            })
        }
    }

    /// `/forget <topic>` part way through (the line kept in the record, the
    /// notes not yet written) when a dream of MEMORY.md that read the line
    /// gets its answer: the dream waits for the forget, finds the notes
    /// changed and leaves them be, so neither the notes nor a backup or the
    /// recall index keeps the line.
    #[test]
    fn forget_beside_a_dream_of_memory_md_leaves_no_copy_of_the_line() {
        use std::sync::mpsc;
        let d = dirs("forget-mddream");
        let config = nyx_agent::perm::config_dir();
        save(
            &d.workspace,
            true,
            "user likes quiet mornings\nuser likes quiet mornings\nuser is leaving Contoso for Fabrikam\n",
            "",
        )
        .unwrap();
        let (parked_tx, parked) = mpsc::channel::<()>();
        let (release_tx, release) = mpsc::channel::<()>();
        let (parked_tx, release) = (
            std::sync::Mutex::new(parked_tx),
            std::sync::Mutex::new(release),
        );
        FORGET_HOOKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((
                config.clone(),
                std::sync::Arc::new(move || {
                    parked_tx.lock().unwrap().send(()).unwrap();
                    release.lock().unwrap().recv().unwrap();
                }),
            ));
        let _hook = ForgetHookGuard(config.clone());
        let (asked_tx, asked) = mpsc::channel::<()>();
        let (go_tx, go) = mpsc::channel::<()>();
        let dream = {
            let (config, workspace) = (config.clone(), d.workspace.clone());
            std::thread::spawn(move || {
                let _config = nyx_agent::perm::ConfigGuard::set(&config);
                nyx_agent::dream(
                    &AnswerOnGo {
                        asked: std::sync::Mutex::new(asked_tx),
                        go: std::sync::Mutex::new(go),
                    },
                    &nyx_agent::CancelToken::new(),
                    "grok-4.7",
                    &workspace,
                    "conv",
                    &mut nyx_agent::Usage::default(),
                )
            })
        };
        asked.recv().unwrap();
        let forgot = {
            let (config, workspace) = (config.clone(), d.workspace.clone());
            std::thread::spawn(move || {
                let _config = nyx_agent::perm::ConfigGuard::set(&config);
                forget(&workspace, Some("Fabrikam"))
            })
        };
        parked.recv().unwrap();
        go_tx.send(()).unwrap();
        // With nothing holding the dream back, it writes its answer here,
        // with the line, while the forget is part way.
        std::thread::sleep(std::time::Duration::from_millis(300));
        release_tx.send(()).unwrap();
        assert_eq!(
            forgot.join().unwrap(),
            Ok("Forgot Fabrikam: 0 notes in the memory repo".to_string())
        );
        assert_eq!(
            dream.join().unwrap(),
            Err(
                "MEMORY.md was left unchanged. Global memory changed while the dream ran, so \
                 it was left as it is."
                    .to_string()
            )
        );
        assert_eq!(
            std::fs::read_to_string(nyx_agent::global_memory_path()).unwrap(),
            "user likes quiet mornings\nuser likes quiet mornings\n"
        );
        assert_eq!(files_holding(&config, "fabrikam"), Vec::<String>::new());
        assert_eq!(
            nyx_agent::search_memory(&d.workspace, "Fabrikam").unwrap(),
            Vec::new()
        );
    }

    /// The Memory page's "Update wiki" writes a page per line and an index
    /// into `amr/wiki/`. Pausing a line takes its page and index line out
    /// right then, and Wipe takes out the rest: no byte of either line stays
    /// in the config folder.
    #[test]
    fn pause_and_wipe_take_their_lines_out_of_the_wiki() {
        let d = dirs("wiki-wipe");
        let config = nyx_agent::perm::config_dir();
        add_fact(
            &d.workspace,
            "My sister lives on Quillfeather Lane",
            "about",
        )
        .unwrap();
        add_fact(&d.workspace, "I collect Brambleton stamps", "about").unwrap();
        let wiki = nyx_agent::amr_store().wiki_dir();
        assert_eq!(
            export_wiki().unwrap(),
            format!(
                "The wiki in {} has 2 pages (2 changed, 0 removed).",
                wiki.display()
            )
        );
        let rows = load(&d.workspace).unwrap().rows;
        let id_of = |needle: &str| {
            rows.iter()
                .find(|r| r.text.contains(needle))
                .map(|r| r.id.clone())
                .unwrap()
        };
        let (lane, stamps) = (id_of("Quillfeather"), id_of("Brambleton"));
        assert_eq!(
            files_holding(&config, "brambleton"),
            [
                format!("amr/nodes/{stamps}.md"),
                "amr/wiki/index.md".to_string(),
                format!("amr/wiki/{stamps}.md"),
                "memory/USER.md".to_string()
            ]
        );
        // A paused line also leaves the generated USER.md.
        pause_row(&d.workspace, &stamps, true).unwrap();
        assert_eq!(
            files_holding(&config, "brambleton"),
            [format!("amr/nodes/{stamps}.md")]
        );
        assert_eq!(
            std::fs::read_to_string(wiki.join("index.md")).unwrap(),
            format!(
                "---\namr_export: 1\n---\n\n# Memory\n\n## fact\n\n- [[{lane}]] My sister lives on Quillfeather Lane\n"
            )
        );
        assert_eq!(wipe(&d.workspace).unwrap().removed, 2);
        assert_eq!(
            (
                files_holding(&config, "quillfeather"),
                files_holding(&config, "brambleton")
            ),
            (Vec::<String>::new(), Vec::<String>::new())
        );
        assert_eq!(
            std::fs::read_to_string(wiki.join("index.md")).unwrap(),
            "---\namr_export: 1\n---\n\n# Memory\n"
        );
    }

    /// The nightly model dream's morning card as an earlier build wrote it,
    /// quoting the one line it proposed.
    fn quoting_card(line: &str, at: u64) -> nyx_core::UpdateCard {
        nyx_core::automation_done_card(
            nyx_core::amr::MORNING_CARD_SOURCE,
            "Memory dream",
            &format!("Proposed {line}. no lesson applied. reflect_min_confidence 0.70"),
            at,
        )
    }

    /// A card an earlier build posted quotes a proposed line. Pausing another
    /// line leaves it; pausing that line takes it off Pulse. Wipe takes every
    /// memory dream card off, and leaves the other cards.
    #[test]
    fn pause_and_wipe_take_the_dream_cards_that_quote_a_line_off_pulse() {
        let d = dirs("dream-cards");
        let config = nyx_agent::perm::config_dir();
        add_fact(
            &d.workspace,
            "I keep a pet tortoise named Quillfeather",
            "about",
        )
        .unwrap();
        add_fact(&d.workspace, "I collect Brambleton stamps", "about").unwrap();
        let rows = load(&d.workspace).unwrap().rows;
        let id_of = |needle: &str| {
            rows.iter()
                .find(|r| r.text.contains(needle))
                .map(|r| r.id.clone())
                .unwrap()
        };
        let (tortoise, stamps) = (id_of("Quillfeather"), id_of("Brambleton"));
        let now = nyx_core::now_ms();
        for card in [
            quoting_card("I collect Brambleton stamps", now),
            nyx_core::automation_done_card("night-review", "Night review", "All quiet", now),
        ] {
            assert!(crate::pulse::add_post(&config, card).unwrap());
        }
        let bodies = || -> Vec<String> {
            let mut bodies: Vec<String> = crate::pulse::cards(&config)
                .unwrap()
                .into_iter()
                .filter_map(|card| card.body)
                .collect();
            bodies.sort();
            bodies
        };
        pause_row(&d.workspace, &tortoise, true).unwrap();
        assert_eq!(
            bodies(),
            [
                "All quiet",
                "Proposed I collect Brambleton stamps. no lesson applied. reflect_min_confidence 0.70"
            ]
        );
        pause_row(&d.workspace, &stamps, true).unwrap();
        assert_eq!(bodies(), ["All quiet"]);
        assert_eq!(
            files_holding(&config, "brambleton"),
            [format!("amr/nodes/{stamps}.md")]
        );
        assert!(crate::pulse::add_post(
            &config,
            quoting_card("I keep a pet tortoise named Quillfeather", now + 1)
        )
        .unwrap());
        assert_eq!(wipe(&d.workspace).unwrap().removed, 2);
        assert_eq!(bodies(), ["All quiet"]);
        assert_eq!(files_holding(&config, "quillfeather"), Vec::<String>::new());
    }

    /// `/forget <topic>` takes a line out of MEMORY.md, but an older copy
    /// (`MEMORY.md.prev`, kept by an earlier save) still holds it. Restore
    /// brings that copy back without the forgotten line.
    #[test]
    fn restore_after_forget_leaves_the_forgotten_line_out() {
        let d = dirs("forget-restore");
        let first = "I like short answers\nI am quietly leaving Contoso for Fabrikam in March\n";
        save_file("MEMORY.md", first, "").unwrap();
        let second = format!("{first}The harbor build needs node 22\n");
        save_file("MEMORY.md", &second, first).unwrap();
        assert_eq!(
            std::fs::read_to_string(memory_dir().join("MEMORY.md.prev")).unwrap(),
            first
        );
        assert_eq!(
            forget(&d.workspace, Some("Fabrikam")).unwrap(),
            "Forgot Fabrikam: 0 notes in the memory repo"
        );
        assert_eq!(
            load_files().unwrap().memory,
            "I like short answers\nThe harbor build needs node 22\n"
        );
        let restored = restore_file("MEMORY.md").unwrap();
        assert_eq!(restored.memory, "I like short answers\n");
        assert_eq!(
            nyx_agent::search_memory(&d.workspace, "Fabrikam").unwrap(),
            Vec::new()
        );
        // A plain edit, then Restore: the line the edit took out comes back.
        save_file("MEMORY.md", "", "I like short answers\n").unwrap();
        assert_eq!(
            restore_file("MEMORY.md").unwrap().memory,
            "I like short answers\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_memory_file_is_not_shown_or_replaced() {
        let d = dirs("link");
        let target = d.workspace.join("secrets.json");
        std::fs::write(&target, "{\"token\":\"fake\"}").expect("target");
        std::os::unix::fs::symlink(&target, nyx_agent::workspace_memory_path(&d.workspace))
            .expect("link");
        assert_eq!(load(&d.workspace).err().as_deref(), Some(linked().as_str()));
        assert_eq!(
            save(&d.workspace, false, "overwritten\n", "")
                .err()
                .as_deref(),
            Some(linked().as_str())
        );
        assert_eq!(
            std::fs::read_to_string(&target).expect("target"),
            "{\"token\":\"fake\"}"
        );
    }

    #[test]
    fn a_blank_note_is_refused() {
        let d = dirs("blank");
        assert_eq!(
            add(&d.workspace, "   ", false),
            Err("Nothing to remember".to_string())
        );
    }

    #[test]
    fn each_tab_saves_its_own_file_with_the_stale_edit_check_and_a_prev_copy() {
        let _d = dirs("tabs");
        let (files, _) = save_file("SOUL.md", "Be brief.\n", "").unwrap();
        assert_eq!(files.soul, "Be brief.\n");
        let (files, _) = save_file("USER.md", "- Likes tea\n", "").unwrap();
        assert_eq!(files.user, "- Likes tea\n");
        let (files, _) = save_file("MEMORY.md", "- 2026-11-01: spare key\n", "").unwrap();
        assert_eq!(files.memory, "- 2026-11-01: spare key\n");
        // Second save of SOUL keeps a .prev of the first.
        let (files, _) = save_file("SOUL.md", "Be brief and kind.\n", "Be brief.\n").unwrap();
        assert_eq!(files.soul, "Be brief and kind.\n");
        assert!(files.soul_prev);
        assert_eq!(
            save_file("SOUL.md", "stale\n", "Be brief.\n")
                .unwrap_err()
                .as_str(),
            CHANGED
        );
        let restored = restore_file("SOUL.md").unwrap();
        assert_eq!(restored.soul, "Be brief.\n");
    }

    #[test]
    fn tidy_moves_fixture_ledger_lines_into_pulse_ledger() {
        let _d = dirs("tidy");
        let memory = "# Memory\n\nLong-term notes.\n- [2026-10-04] pulse: dismissed \"Standup\" reason=dismiss\n- 2026-10-05: the spare key is under the planter\n";
        save_file("MEMORY.md", memory, "").unwrap();
        let files = tidy_ledger().unwrap();
        assert_eq!(
            files.memory,
            "# Memory\n\nLong-term notes.\n- 2026-10-05: the spare key is under the planter\n"
        );
        let ledger = std::fs::read_to_string(memory_dir().join("pulse-ledger.md")).unwrap();
        assert!(
            ledger.contains("pulse: dismissed \"Standup\" reason=dismiss"),
            "{ledger}"
        );
        assert!(files.memory_prev, "the move keeps a copy");
    }

    #[test]
    fn retention_and_archive_round_trip_through_app_json() {
        let _d = dirs("retain");
        assert_eq!(retention_setting().days, 90);
        assert_eq!(archive_setting().days, 14);
        assert_eq!(set_retention(180).unwrap().days, 180);
        assert_eq!(set_archive(30).unwrap().days, 30);
        let text = std::fs::read_to_string(nyx_agent::perm::config_dir().join("app.json")).unwrap();
        assert!(text.contains("\"amrRetentionDays\": 180"), "{text}");
        assert!(text.contains("\"chatArchiveDays\": 30"), "{text}");
        assert_eq!(retention_days(), 180);
        assert!(set_retention(11).is_err());
        assert!(set_archive(11).is_err());
    }

    #[test]
    fn reflect_with_no_saved_chat_says_there_is_nothing_to_read() {
        let _d = dirs("reflect");
        let done = reflect_with(&nyx_agent::perm::config_dir(), None, || None).unwrap();
        assert_eq!(done.status, "Reflect: no saved chats to read yet");
        assert!(done.diff.is_empty());
    }

    fn said(id: &str, text: &str) {
        let item = |role: &str, text: &str| nyx_agent::InputItem::Message {
            role: role.into(),
            content: vec![nyx_agent::ContentPart::InputText(text.into())],
        };
        nyx_agent::record_turn(
            id,
            "/work",
            "grok-4.7",
            &[item("user", text), item("assistant", "Okay.")],
            &nyx_agent::Usage::default(),
            "pool",
            text,
        )
        .unwrap();
    }

    #[test]
    fn reflect_refuses_a_scratch_chat_and_skips_scratch_when_reading_every_chat() {
        let d = dirs("reflect-scratch");
        let dir = nyx_agent::perm::config_dir();
        let done = reflect_with(&dir, Some("shell-scratch-a-b"), || None).unwrap();
        assert_eq!(done.status, "Scratch — no reflect");
        assert!(done.diff.is_empty());
        // The notes backend (memory_backend "legacy") and a
        // scratch last chat: Reflect still reads every other chat, and the
        // fact shows on Personal.
        std::fs::write(dir.join("app.json"), r#"{"memory_backend":"legacy"}"#).unwrap();
        said("shell-scratch-c-d", "I live on Mars");
        said("shell-b", "I play after the kids are in bed");
        let mut saved = crate::settings::load(&dir);
        saved.last_chat = "shell-scratch-c-d".into();
        crate::settings::save(&dir, &saved).unwrap();
        let done = reflect_with(&dir, None, || None).unwrap();
        assert!(
            done.status.starts_with("Reflect: checked 1 chat"),
            "{done:?}"
        );
        assert!(done.boundary_note.contains("SOUL.md"));
        let rows: Vec<String> = load(&d.workspace)
            .unwrap()
            .rows
            .into_iter()
            .map(|row| row.text)
            .collect();
        assert!(!rows.iter().any(|r| r.contains("Mars")), "{rows:?}");
        if !rows.is_empty() {
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert!(rows[0].contains("kids are in bed"), "{rows:?}");
        }
    }

    #[test]
    fn row_exposes_contextual_fields_and_category_label() {
        let d = dirs("contextual-row");
        let store = open_store().unwrap();
        let card = nyx_core::amr::ContextCard {
            node_type: Some(nyx_core::amr::NodeType::MindPrior),
            summary: "Prefers autonomous tool execution and full test verification".into(),
            why_saved: "Repeatedly requested end-to-end verification instead of planning stops"
                .into(),
            learned: "Run edits and full verification suites in one pass".into(),
            continue_learning: "Track which checks uncover regressions fastest".into(),
            category: "workflow".into(),
            source: "chat:s1#4".into(),
            confidence: 0.85,
            tags: vec!["reflect".into()],
            ..Default::default()
        };
        nyx_core::amr::remember_context(&store, &card, nyx_core::now_ms()).unwrap();

        let notes = load(&d.workspace).unwrap();
        assert_eq!(notes.rows.len(), 1);
        let row = &notes.rows[0];
        assert_eq!(
            row.text,
            "Prefers autonomous tool execution and full test verification"
        );
        assert_eq!(
            row.why_saved,
            "Repeatedly requested end-to-end verification instead of planning stops"
        );
        assert_eq!(
            row.learned,
            "Run edits and full verification suites in one pass"
        );
        assert_eq!(
            row.continue_learning,
            "Track which checks uncover regressions fastest"
        );
        assert_eq!(row.category, "workflow");
        assert_eq!(row.group, "How you like things done");

        let json = serde_json::to_value(row).unwrap();
        assert_eq!(json["whySaved"], row.why_saved);
        assert_eq!(json["learned"], row.learned);
        assert_eq!(json["continueLearning"], row.continue_learning);
        assert_eq!(json["category"], "workflow");
    }

    #[test]
    fn raw_chat_noise_cleanup_and_undo_preserve_md_files() {
        let d = dirs("noise-cleanup");
        save_file("SOUL.md", "Stay concise.\n", "").unwrap();
        save_file("MEMORY.md", "- Manual note stays\n", "").unwrap();
        let store = open_store().unwrap();
        let now = nyx_core::now_ms();
        let stamp = nyx_core::oauth::unix_ms_to_rfc3339(now);

        let remembered = nyx_core::amr::remember_context(
            &store,
            &nyx_core::amr::ContextCard {
                node_type: Some(nyx_core::amr::NodeType::Preference),
                summary: "Prefers dark mode in desktop tools".into(),
                why_saved: "Stated workspace preference".into(),
                learned: "Use dark UI tokens by default".into(),
                continue_learning: "Check contrast across new settings panels".into(),
                category: "preferences".into(),
                source: "chat:s1#1".into(),
                confidence: 0.9,
                ..Default::default()
            },
            now,
        )
        .unwrap();

        for (id, body) in [
            ("fact-qa-noise", "QA check: run npm run lint"),
            ("fact-chitchat-noise", "lol ok"),
        ] {
            std::fs::write(
                store.root().join("nodes").join(format!("{id}.md")),
                format!(
                    "---\nid: {id}\ntype: fact\ncreated: {stamp}\nupdated: {stamp}\nsource: chat:s2#3\nconfidence: 0.7\ntags: [chat]\n---\n{body}\n"
                ),
            )
            .unwrap();
        }

        let before = load(&d.workspace).unwrap();
        assert_eq!(before.noise_count, 2);
        assert_eq!(before.noise_cleanup, None);

        let cleaned = clean_raw_chat_noise(&d.workspace).unwrap();
        assert_eq!(cleaned.cleaned, 2);
        assert!(cleaned.message.contains("SOUL.md, MEMORY.md, and USER.md"));
        assert_eq!(cleaned.notes.noise_count, 0);
        assert_eq!(
            cleaned.notes.noise_cleanup.as_ref().map(|c| c.cleaned),
            Some(2)
        );
        assert_eq!(
            cleaned
                .notes
                .rows
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            vec![remembered.id()]
        );
        assert_eq!(load_files().unwrap().soul, "Stay concise.\n");
        assert_eq!(load_files().unwrap().memory, "- Manual note stays\n");

        let restored = restore_raw_chat_noise(&d.workspace).unwrap();
        assert_eq!(restored.noise_count, 2);
        assert_eq!(restored.noise_cleanup, None);
        assert_eq!(restored.rows.len(), 3);
        assert!(restore_raw_chat_noise(&d.workspace).is_err());
    }

    #[test]
    fn wipe_without_a_confirm_is_the_ui_s_job_and_restore_needs_a_prev() {
        let _d = dirs("restore-miss");
        assert_eq!(
            restore_file("USER.md").unwrap_err().as_str(),
            "no USER.md.prev"
        );
    }
}
